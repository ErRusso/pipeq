//! PipeWire side. Watches hardware sinks and sources and loads each one's EQ
//! into the device node itself (`audioconvert.filter-graph`). No virtual
//! sinks, no moved streams, the default device is never touched.

use crate::config::{Graph, MAX_PARTS};
use crate::soundboard::{self, MIC_PREFIX};
use crate::spectrum::{Analyzer, BANDS};
use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::param::audio::{AudioFormat, AudioInfoRaw};
use pw::spa::param::format::{MediaSubtype, MediaType};
use pw::spa::param::format_utils;
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{Object, Pod, Property, PropertyFlags, Value};
use pw::spa::utils::SpaTypes;
use pw::types::ObjectType;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

const GRAPH_KEY: &str = "audioconvert.filter-graph";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub description: String,
    pub input: bool,
}

pub type Desired = BTreeMap<String, Option<Graph>>;

/// The device whose signal the spectrum shows: `(is a microphone, node.name)`.
pub type Tap = (bool, String);

enum Cmd {
    Set(Desired),
    /// Start, change or (with `None`) stop the spectrum capture. A stop only
    /// counts when it comes from the kind of device now being captured, so
    /// the two tabs cannot cancel each other.
    Spectrum(bool, Option<String>),
    Quit,
}

struct Node {
    device: Device,
    proxy: pw::node::Node,
    /// The graph this connection last loaded into the node.
    applied: Option<Graph>,
}

#[derive(Default)]
struct State {
    nodes: HashMap<u32, Node>,
    desired: Desired,
    tap: Option<Tap>,
    capture: Option<Capture>,
    mix: Mix,
    /// Only the running instance links clips; a one-off command must not.
    routes: bool,
}

/// What is needed to let apps that record a microphone hear the sound clips.
#[derive(Default)]
struct Mix {
    /// Clip streams that such apps should hear.
    clips: HashSet<u32>,
    /// Recording streams of other apps.
    recorders: HashSet<u32>,
    ports: HashMap<u32, Port>,
    /// Every link: id to (output node, input node).
    links: HashMap<u32, (u32, u32)>,
    /// Links we made, by (output port, input port). Dropping one removes it.
    made: HashMap<(u32, u32), pw::link::Link>,
}

struct Port {
    node: u32,
    input: bool,
    channel: String,
}

impl Mix {
    /// Links every clip into every recorder fed by one of the `mics`.
    fn route(&mut self, core: &pw::core::CoreRc, mics: &HashSet<u32>) {
        for &clip in &self.clips {
            let listening = self
                .links
                .values()
                .filter(|(from, to)| mics.contains(from) && self.recorders.contains(to))
                .map(|&(_, to)| to);
            for recorder in listening.collect::<HashSet<_>>() {
                for (&out, o) in &self.ports {
                    if o.node != clip || o.input {
                        continue;
                    }
                    for (&inp, i) in &self.ports {
                        if i.node != recorder
                            || !i.input
                            || !soundboard::channels_match(&o.channel, &i.channel)
                            || self.made.contains_key(&(out, inp))
                        {
                            continue;
                        }
                        let props = pw::properties::properties! {
                            "link.output.node" => clip.to_string(),
                            "link.output.port" => out.to_string(),
                            "link.input.node" => recorder.to_string(),
                            "link.input.port" => inp.to_string(),
                        };
                        match core.create_object::<pw::link::Link>("link-factory", &props) {
                            Ok(link) => {
                                self.made.insert((out, inp), link);
                            }
                            Err(e) => eprintln!("pipeq: soundboard: {e}"),
                        }
                    }
                }
            }
        }
    }

    fn remove(&mut self, id: u32) {
        self.clips.remove(&id);
        self.recorders.remove(&id);
        self.links.remove(&id);
        if self.ports.remove(&id).is_some() {
            self.made.retain(|&(o, i), _| o != id && i != id);
        }
    }
}

type Frames = mpsc::Sender<[f32; BANDS]>;

/// A read-only capture stream feeding the analyzer. It exists only while the
/// spectrum is shown. The listener is declared first so it drops first.
struct Capture {
    _listener: pw::stream::StreamListener<CaptureData>,
    _stream: pw::stream::StreamRc,
}

struct CaptureData {
    analyzer: Analyzer,
    channels: u32,
    rate: u32,
    frames: Frames,
}

/// Opens a capture on the device's own node (the monitor, for a sink). It
/// never moves and never follows the default device.
fn capture(core: &pw::core::CoreRc, tap: &Tap, frames: &Frames) -> Result<Capture> {
    let (input, name) = tap;
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "DSP",
        *pw::keys::NODE_DONT_RECONNECT => "true",
        "target.object" => name.as_str(),
        *pw::keys::NODE_NAME => "pipeq-spectrum",
    };
    if !input {
        props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
    }
    let stream = pw::stream::StreamRc::new(core.clone(), "PipeQ spectrum", props)?;
    let data = CaptureData {
        analyzer: Analyzer::default(),
        channels: 2,
        rate: 48000,
        frames: frames.clone(),
    };
    let listener = stream
        .add_local_listener_with_user_data(data)
        .param_changed(|_, data, id, param| {
            let Some(param) = param else { return };
            if id != ParamType::Format.as_raw() {
                return;
            }
            match format_utils::parse_format(param) {
                Ok((MediaType::Audio, MediaSubtype::Raw)) => {}
                _ => return,
            }
            let mut info = AudioInfoRaw::default();
            if info.parse(param).is_ok() {
                data.channels = info.channels().max(1);
                data.rate = info.rate().max(1);
            }
        })
        .process(|stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(first) = buffer.datas_mut().first_mut() else {
                return;
            };
            let (offset, size) = (
                first.chunk().offset() as usize,
                first.chunk().size() as usize,
            );
            let Some(bytes) = first.data().and_then(|b| b.get(offset..offset + size)) else {
                return;
            };
            let samples: Vec<f32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect();
            if let Some(frame) = data
                .analyzer
                .push(&samples, data.channels as usize, data.rate)
            {
                let _ = data.frames.send(frame);
            }
        })
        .register()?;

    let mut format = AudioInfoRaw::new();
    format.set_format(AudioFormat::F32LE);
    let object = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: format.into(),
    };
    let bytes = PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
        .map_err(|e| anyhow!("could not build the format: {e:?}"))?
        .0
        .into_inner();
    let mut params = [Pod::from_bytes(&bytes).ok_or_else(|| anyhow!("invalid format"))?];
    stream.connect(
        pw::spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    Ok(Capture {
        _listener: listener,
        _stream: stream,
    })
}

impl State {
    fn publish(&self, tx: &mpsc::Sender<Vec<Device>>) {
        let mut list: Vec<Device> = self.nodes.values().map(|n| n.device.clone()).collect();
        list.sort_by(|a, b| (a.input, &a.description).cmp(&(b.input, &b.description)));
        let _ = tx.send(list);
    }
}

impl State {
    fn route(&mut self, core: &pw::core::CoreRc) {
        if !self.routes || self.mix.clips.is_empty() {
            return;
        }
        let mics = self
            .nodes
            .iter()
            .filter(|(_, n)| n.device.input)
            .map(|(&id, _)| id)
            .collect();
        self.mix.route(core, &mics);
    }

    /// Notes the streams, ports and links the soundboard works with.
    fn observe(&mut self, id: u32, type_: &ObjectType, props: &pw::spa::utils::dict::DictRef) {
        let number = |key| props.get(key).and_then(|v| v.parse::<u32>().ok());
        match type_ {
            ObjectType::Node => {
                let name = props.get("node.name").unwrap_or_default();
                if name.starts_with(MIC_PREFIX) {
                    self.mix.clips.insert(id);
                } else if props.get("media.class") == Some("Stream/Input/Audio")
                    // Neither our spectrum nor PipeDuck's voice detector.
                    && !name.starts_with("pipeq")
                    && !name.starts_with("pipeduck")
                {
                    self.mix.recorders.insert(id);
                }
            }
            ObjectType::Port => {
                if let Some(node) = number("node.id") {
                    let port = Port {
                        node,
                        input: props.get("port.direction") == Some("in"),
                        channel: props.get("audio.channel").unwrap_or_default().to_string(),
                    };
                    self.mix.ports.insert(id, port);
                }
            }
            ObjectType::Link => {
                if let (Some(from), Some(to)) =
                    (number("link.output.node"), number("link.input.node"))
                {
                    self.mix.links.insert(id, (from, to));
                }
            }
            _ => {}
        }
    }

    /// (Re)opens the capture for the current target, or closes it.
    fn retap(&mut self, core: &pw::core::CoreRc, frames: &Frames) {
        self.capture = None;
        if let Some(tap) = &self.tap {
            match capture(core, tap, frames) {
                Ok(c) => self.capture = Some(c),
                Err(e) => eprintln!("pipeq: spectrum: {e:#}"),
            }
        }
    }
}

/// Sets every graph slot, empty ones included, so a shorter graph leaves
/// nothing of the longer one behind.
fn set_graph(proxy: &pw::node::Node, parts: &[String]) -> Result<()> {
    let params = (0..MAX_PARTS)
        .flat_map(|i| {
            [
                Value::String(format!("{GRAPH_KEY}.{i}")),
                Value::String(parts.get(i).cloned().unwrap_or_default()),
            ]
        })
        .collect();
    set_params(proxy, params)
}

/// `params` alternates names and values.
fn set_params(proxy: &pw::node::Node, params: Vec<Value>) -> Result<()> {
    let value = Value::Object(Object {
        type_: SpaTypes::ObjectParamProps.as_raw(),
        id: ParamType::Props.as_raw(),
        properties: vec![Property {
            key: pw::spa::sys::SPA_PROP_params,
            flags: PropertyFlags::empty(),
            value: Value::Struct(params),
        }],
    });
    let bytes = PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &value)
        .map_err(|e| anyhow!("could not build the parameter: {e:?}"))?
        .0
        .into_inner();
    let pod = Pod::from_bytes(&bytes).ok_or_else(|| anyhow!("invalid parameter"))?;
    proxy.set_param(ParamType::Props, 0, pod);
    Ok(())
}

/// Brings one node in line with the configuration. Devices without a profile
/// are left alone, unless we had loaded something into them.
fn sync(node: &mut Node, desired: &Desired) {
    let want = desired.get(&node.device.name);
    let result = match want {
        Some(Some(graph)) if node.applied.as_ref() != Some(graph) => {
            let sent = match &node.applied {
                // Retune the running filters: no reload, so no click.
                Some(old) if old.shape == graph.shape => {
                    let changed = graph
                        .controls
                        .iter()
                        .filter(|c| !old.controls.contains(c))
                        .flat_map(|(name, value)| {
                            [Value::String(name.clone()), Value::Float(*value)]
                        });
                    set_params(&node.proxy, changed.collect())
                }
                _ if !graph.fits() => Err(anyhow!(
                    "the sound is too long for PipeWire: use fewer bands or effects"
                )),
                _ => set_graph(&node.proxy, &graph.parts),
            };
            sent.map(|()| node.applied = Some(graph.clone()))
        }
        // Explicitly flat: also clears a graph left by a killed instance.
        Some(None) => set_graph(&node.proxy, &[]).map(|()| node.applied = None),
        None if node.applied.is_some() => set_graph(&node.proxy, &[]).map(|()| node.applied = None),
        _ => Ok(()),
    };
    if let Err(e) = result {
        eprintln!("pipeq: {}: {e:#}", node.device.name);
    }
}

/// One connection. Returns `true` when asked to quit.
fn connection(
    rx: &mut Option<pw::channel::Receiver<Cmd>>,
    desired: &mut Desired,
    devices: &mpsc::Sender<Vec<Device>>,
    tap: &mut Option<Tap>,
    frames: &Frames,
    routes: bool,
) -> Result<bool> {
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let state = Rc::new(RefCell::new(State {
        desired: desired.clone(),
        tap: tap.clone(),
        routes,
        ..Default::default()
    }));
    state.borrow_mut().retap(&core, frames);
    let quitting = Rc::new(std::cell::Cell::new(false));

    let (added, removed) = (state.clone(), state.clone());
    let (tx_add, tx_rem) = (devices.clone(), devices.clone());
    let reg = registry.clone();
    let (core_add, frames_add) = (core.clone(), frames.clone());
    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else { return };
            {
                let mut s = added.borrow_mut();
                s.observe(global.id, &global.type_, props);
                s.route(&core_add);
            }
            if global.type_ != ObjectType::Node || props.get("device.id").is_none() {
                return;
            }
            let input = match props.get("media.class") {
                Some("Audio/Sink") => false,
                Some("Audio/Source") => true,
                _ => return,
            };
            let Some(name) = props.get("node.name") else {
                return;
            };
            let Ok(proxy) = reg.bind::<pw::node::Node, _>(global) else {
                return;
            };
            let description = props.get("node.description").unwrap_or(name).to_string();
            let device = Device {
                name: name.to_string(),
                description,
                input,
            };
            let mut s = added.borrow_mut();
            let mut node = Node {
                device,
                proxy,
                applied: None,
            };
            sync(&mut node, &s.desired);
            let wanted = s.tap.as_ref().is_some_and(|t| t.1 == node.device.name);
            s.nodes.insert(global.id, node);
            s.route(&core_add);
            // The device we were waiting to capture has appeared.
            if wanted {
                s.retap(&core_add, &frames_add);
            }
            s.publish(&tx_add);
        })
        .global_remove(move |id| {
            let mut s = removed.borrow_mut();
            s.mix.remove(id);
            if s.nodes.remove(&id).is_some() {
                s.publish(&tx_rem);
            }
        })
        .register();

    // Quit once the server has processed everything sent before `sync`.
    let loop_done = mainloop.clone();
    let loop_lost = mainloop.clone();
    let quit_flag = quitting.clone();
    let _core_listener = core
        .add_listener_local()
        .done(move |_, _| {
            if quit_flag.get() {
                loop_done.quit();
            }
        })
        .error(move |id, _, res, message| {
            if id == pw::core::PW_ID_CORE && res == -libc::EPIPE {
                eprintln!("pipeq: PipeWire connection lost: {message}");
                loop_lost.quit();
            }
        })
        .register();

    let commands = state.clone();
    let core_sync = core.clone();
    let (core_tap, frames_tap) = (core.clone(), frames.clone());
    let quit_flag = quitting.clone();
    let attached = rx
        .take()
        .ok_or_else(|| anyhow!("command channel lost"))?
        .attach(mainloop.loop_(), move |cmd| {
            let mut s = commands.borrow_mut();
            match cmd {
                Cmd::Set(new) => {
                    let State { nodes, desired, .. } = &mut *s;
                    *desired = new;
                    nodes.values_mut().for_each(|n| sync(n, desired));
                }
                Cmd::Spectrum(input, device) => {
                    let new = device.map(|name| (input, name));
                    let mine = s.tap.as_ref().is_some_and(|t| t.0 == input);
                    if (new.is_some() || mine) && s.tap != new {
                        s.tap = new;
                        s.retap(&core_tap, &frames_tap);
                    }
                }
                Cmd::Quit => {
                    s.desired.clear();
                    s.tap = None;
                    s.capture = None;
                    let State { nodes, desired, .. } = &mut *s;
                    nodes.values_mut().for_each(|n| sync(n, desired));
                    quit_flag.set(true);
                    if core_sync.sync(0).is_err() {
                        eprintln!("pipeq: could not flush on quit");
                    }
                }
            }
        });

    mainloop.run();

    *rx = Some(attached.deattach());
    *desired = state.borrow().desired.clone();
    *tap = state.borrow().tap.clone();
    state.borrow_mut().nodes.clear();
    state.borrow_mut().mix = Mix::default();
    Ok(quitting.get())
}

/// Handle to the PipeWire thread. Dropping it removes every EQ we loaded.
pub struct Audio {
    tx: pw::channel::Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
    pub devices: mpsc::Receiver<Vec<Device>>,
    /// Smoothed band levels in dB, `spectrum::FPS` a second, while capturing.
    pub spectrum: mpsc::Receiver<[f32; BANDS]>,
}

impl Audio {
    /// `routes`: whether to link soundboard clips into recording apps.
    pub fn start(desired: Desired, routes: bool) -> Self {
        pw::init();
        let (tx, rx) = pw::channel::channel();
        let (device_tx, devices) = mpsc::channel();
        let (frame_tx, spectrum) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut rx = Some(rx);
            let mut desired = desired;
            let mut tap = None;
            loop {
                match connection(
                    &mut rx,
                    &mut desired,
                    &device_tx,
                    &mut tap,
                    &frame_tx,
                    routes,
                ) {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(e) => eprintln!("pipeq: {e:#}"),
                }
                let _ = device_tx.send(Vec::new());
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        Self {
            tx,
            thread: Some(thread),
            devices,
            spectrum,
        }
    }

    /// Shows the signal of `device`, or with `None` stops the capture. `input`
    /// says whether the caller means a microphone; see `Cmd::Spectrum`.
    pub fn analyze(&self, input: bool, device: Option<String>) {
        let _ = self.tx.send(Cmd::Spectrum(input, device));
    }

    pub fn set(&self, desired: Desired) {
        let _ = self.tx.send(Cmd::Set(desired));
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if self.tx.send(Cmd::Quit).is_ok() {
            // Do not hang on exit if PipeWire is gone and the thread is retrying.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            if let Some(thread) = self.thread.take() {
                while !thread.is_finished() && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}
