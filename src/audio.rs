//! PipeWire side. Watches hardware sinks and sources and loads each one's EQ
//! into the device node itself (`audioconvert.filter-graph`). No virtual
//! sinks, no moved streams, the default device is never touched.

use crate::config::Graph;
use anyhow::{Result, anyhow};
use pipewire as pw;
use pw::spa::param::ParamType;
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{Object, Pod, Property, PropertyFlags, Value};
use pw::spa::utils::SpaTypes;
use pw::types::ObjectType;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

const GRAPH_KEY: &str = "audioconvert.filter-graph.0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub description: String,
    pub input: bool,
}

pub type Desired = BTreeMap<String, Option<Graph>>;

enum Cmd {
    Set(Desired),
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
}

impl State {
    fn publish(&self, tx: &mpsc::Sender<Vec<Device>>) {
        let mut list: Vec<Device> = self.nodes.values().map(|n| n.device.clone()).collect();
        list.sort_by(|a, b| (a.input, &a.description).cmp(&(b.input, &b.description)));
        let _ = tx.send(list);
    }
}

fn set_graph(proxy: &pw::node::Node, graph: &str) -> Result<()> {
    set_params(
        proxy,
        vec![Value::String(GRAPH_KEY.into()), Value::String(graph.into())],
    )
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
                _ => set_graph(&node.proxy, &graph.text),
            };
            sent.map(|()| node.applied = Some(graph.clone()))
        }
        // Explicitly flat: also clears a graph left by a killed instance.
        Some(None) => set_graph(&node.proxy, "").map(|()| node.applied = None),
        None if node.applied.is_some() => set_graph(&node.proxy, "").map(|()| node.applied = None),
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
) -> Result<bool> {
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;

    let state = Rc::new(RefCell::new(State {
        desired: desired.clone(),
        ..Default::default()
    }));
    let quitting = Rc::new(std::cell::Cell::new(false));

    let (added, removed) = (state.clone(), state.clone());
    let (tx_add, tx_rem) = (devices.clone(), devices.clone());
    let reg = registry.clone();
    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else { return };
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
            s.nodes.insert(global.id, node);
            s.publish(&tx_add);
        })
        .global_remove(move |id| {
            let mut s = removed.borrow_mut();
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
    let quit_flag = quitting.clone();
    let attached = rx
        .take()
        .ok_or_else(|| anyhow!("command channel lost"))?
        .attach(mainloop.loop_(), move |cmd| {
            let mut s = commands.borrow_mut();
            match cmd {
                Cmd::Set(new) => {
                    let State { nodes, desired } = &mut *s;
                    *desired = new;
                    nodes.values_mut().for_each(|n| sync(n, desired));
                }
                Cmd::Quit => {
                    s.desired.clear();
                    let State { nodes, desired } = &mut *s;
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
    state.borrow_mut().nodes.clear();
    Ok(quitting.get())
}

/// Handle to the PipeWire thread. Dropping it removes every EQ we loaded.
pub struct Audio {
    tx: pw::channel::Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
    pub devices: mpsc::Receiver<Vec<Device>>,
}

impl Audio {
    pub fn start(desired: Desired) -> Self {
        pw::init();
        let (tx, rx) = pw::channel::channel();
        let (device_tx, devices) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut rx = Some(rx);
            let mut desired = desired;
            loop {
                match connection(&mut rx, &mut desired, &device_tx) {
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
        }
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
