mod audio;
mod autoeq;
mod autoeq_ui;
mod autostart;
mod config;
mod convolver;
mod convolver_ui;
mod crossfeed;
mod curve;
mod effects;
mod graph;
mod import;
mod preset;
mod shortcuts;
mod soundboard;
mod soundboard_ui;
mod spectrum;
mod state;
mod tray;
mod ui;

use adw::prelude::*;
use anyhow::{Context, Result, bail};
use config::{Config, Profile};
use effects::Plugins;
use gtk::{gio, glib};
use ksni::blocking::TrayMethods;
use state::Shared;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tray::{Tray, TrayEvent};

const APP_ID: &str = "io.github.errusso.PipeQ";

const HELP: &str = "PipeQ: per-device equalizer for PipeWire

Usage: pipeq [COMMAND]
  (none)                 run in the tray and apply the EQ
  settings               open the settings window
  devices                list hardware outputs and microphones
  import <device> <file> load a ParametricEQ.txt into a device's profile
  autoeq <device> <query> [n]
                         search AutoEq online and load a headphone profile
  studio <mic>           make a microphone sound like a studio mic
  preset save <device> <name>   save a device's sound as a preset
  preset load <name> <device>   put a preset on a device
  preset list | delete <name>   list or delete presets
  preset export <name> <file>   write a preset to share
  preset import <file> [name]   store a shared preset file
  convolver <device> <ir.wav> [gain-dB]
                         room correction with an impulse response
  convolver <device> off switch the convolver off
  sound add <file> [name]       put a sound on the soundboard
  sound remove <name>    take a sound off
  sound list             list the sounds
  play <name>            play a sound (PipeQ must be running)
  stop                   stop all sounds
  config-path            print the configuration file path";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => run(false),
        ["settings"] => run(true),
        ["devices"] => devices(),
        ["import", device, file] => import_file(device, file),
        ["autoeq", device, query] => autoeq_import(device, query, None),
        ["autoeq", device, query, n] => autoeq_import(device, query, Some(n)),
        ["studio", device] => studio(device),
        ["preset", rest @ ..] => preset_command(rest),
        ["convolver", device, file] => convolver_cmd(device, file, None),
        ["convolver", device, file, gain] => convolver_cmd(device, file, Some(gain)),
        ["sound", rest @ ..] => sound_command(rest),
        ["play", name] => {
            if Config::load(&config::path())?
                .soundboard
                .find(name)
                .is_none()
            {
                bail!("there is no sound called {name}; see `pipeq sound list`");
            }
            tell_running(&["pipeq", "play", name])
        }
        ["stop"] => tell_running(&["pipeq", "stop"]),
        ["config-path"] => {
            println!("{}", config::path().display());
            Ok(())
        }
        ["help" | "-h" | "--help"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("unknown command\n\n{HELP}"),
    }
}

/// Waits for the registry to go quiet.
fn connected_devices() -> Vec<audio::Device> {
    let audio = audio::Audio::start(Default::default(), false);
    let mut list = Vec::new();
    while let Ok(latest) = audio.devices.recv_timeout(Duration::from_millis(500)) {
        list = latest;
    }
    list
}

fn devices() -> Result<()> {
    let config = Config::load(&config::path())?;
    for d in connected_devices() {
        let kind = if d.input { "mic   " } else { "output" };
        let eq = match config.devices.get(&d.name) {
            Some(p) if p.enabled && config.enabled => "EQ",
            _ => "--",
        };
        println!("{kind} {eq}  {}\n          {}", d.description, d.name);
    }
    Ok(())
}

fn import_file(device: &str, file: &str) -> Result<()> {
    let text = std::fs::read_to_string(file).with_context(|| format!("could not read {file}"))?;
    let bands = edit_device(device, |p| {
        p.enabled = true;
        import::apply(p, &text)?;
        Ok(p.bands.len())
    })?;
    println!("imported {bands} bands into {device}");
    Ok(())
}

/// Searches AutoEq. A single match, or the match chosen with `n` (1-based),
/// is loaded; several matches are listed.
fn autoeq_import(device: &str, query: &str, n: Option<&str>) -> Result<()> {
    let choice = match n {
        Some(n) => Some(
            n.parse::<usize>()
                .ok()
                .filter(|&n| n >= 1)
                .with_context(|| format!("{n} is not a result number"))?,
        ),
        None => None,
    };
    let entries = autoeq::index()?;
    let hits = autoeq::search(&entries, query, 20);
    let entry = match (hits.as_slice(), choice) {
        ([], _) => bail!("no AutoEq profile matches \"{query}\""),
        ([only], None) => only,
        (hits, None) => {
            for (i, e) in hits.iter().enumerate() {
                println!("{:>2}  {}  ({})", i + 1, e.name, e.source);
            }
            bail!("{} matches; add a result number to choose one", hits.len())
        }
        (hits, Some(n)) => hits
            .get(n - 1)
            .with_context(|| format!("there is no result {n}; there are {}", hits.len()))?,
    };
    let text = autoeq::profile(entry)?;
    let bands = edit_device(device, |p| {
        p.enabled = true;
        import::apply(p, &text)?;
        Ok(p.bands.len())
    })?;
    println!("imported {} ({bands} bands) into {device}", entry.name);
    Ok(())
}

fn studio(device: &str) -> Result<()> {
    edit_device(device, |p| {
        p.studio();
        Ok(())
    })?;
    println!("studio sound set on {device}");
    let plugins = Plugins::installed();
    if !plugins.rnnoise {
        println!("install noise-suppression-for-voice for noise removal");
    }
    if !plugins.lsp {
        println!("install lsp-plugins-lv2 for the gate, compressor, de-esser and limiter");
    }
    Ok(())
}

fn preset_command(args: &[&str]) -> Result<()> {
    match args {
        ["save", device, name] => {
            let config = Config::load(&config::path())?;
            let profile = config
                .devices
                .get(*device)
                .with_context(|| format!("{device} has no profile; see `pipeq devices`"))?;
            let saved = preset::save(name, profile)?;
            println!("saved preset {saved}");
        }
        ["load", name, device] => {
            let loaded = preset::load(name)?;
            edit_device(device, |p| {
                preset::apply(&loaded, p);
                Ok(())
            })?;
            println!("loaded preset {name} into {device}");
        }
        ["list"] => preset::list().iter().for_each(|n| println!("{n}")),
        ["delete", name] => {
            preset::delete(name)?;
            println!("deleted preset {name}");
        }
        ["export", name, file] => {
            preset::export(name, std::path::Path::new(file))?;
            println!("exported preset {name} to {file}");
        }
        ["import", file] | ["import", file, _] => {
            let saved = preset::import(std::path::Path::new(file), args.get(2).copied())?;
            println!("imported preset {saved}");
        }
        _ => bail!("unknown preset command\n\n{HELP}"),
    }
    Ok(())
}

/// `file` is an impulse response (WAV) or `off`. It is checked here, and the
/// profile is left alone when the file is not usable.
fn convolver_cmd(device: &str, file: &str, gain: Option<&str>) -> Result<()> {
    let gain = gain
        .map(|g| {
            g.parse::<f64>()
                .ok()
                .filter(|g| g.is_finite())
                .with_context(|| format!("{g} is not a gain in dB"))
        })
        .transpose()?;
    if file == "off" {
        edit_device(device, |p| {
            p.convolver = None;
            Ok(())
        })?;
        println!("convolver off on {device}");
        return Ok(());
    }
    let path = std::fs::canonicalize(file).with_context(|| format!("could not find {file}"))?;
    let info = convolver::probe(&path).map_err(|e| anyhow::anyhow!("{file}: {e}"))?;
    edit_device(device, |p| {
        p.enabled = true;
        let c = p.convolver.get_or_insert_with(Default::default);
        c.path = path.clone();
        if let Some(g) = gain {
            c.gain = g;
        }
        Ok(())
    })?;
    println!("convolver set on {device}: {}", info.describe());
    Ok(())
}

/// Changes one device's profile in the file; a running instance picks it up.
fn edit_device<T>(device: &str, change: impl FnOnce(&mut Profile) -> Result<T>) -> Result<T> {
    let path = config::path();
    let mut config = Config::load(&path)?;
    let found = connected_devices().into_iter().find(|d| d.name == device);
    if found.is_none() && !config.devices.contains_key(device) {
        bail!("unknown device {device}; see `pipeq devices`");
    }
    let profile = config.devices.entry(device.to_string()).or_default();
    if let Some(d) = found {
        profile.label = d.description;
    }
    let out = change(profile)?;
    config.save(&path)?;
    Ok(out)
}

fn sound_command(args: &[&str]) -> Result<()> {
    let path = config::path();
    let mut config = Config::load(&path)?;
    match args {
        ["list"] => {
            for s in &config.soundboard.sounds {
                println!("{}\n          {}", s.name, s.path.display());
            }
            return Ok(());
        }
        ["add", file] | ["add", file, _] => {
            let file =
                std::fs::canonicalize(file).with_context(|| format!("could not find {file}"))?;
            soundboard::check(&file)?;
            let name = config.soundboard.add(file, args.get(2).copied());
            println!("added sound {name}");
        }
        ["remove", name] => {
            if config.soundboard.find(name).is_none() {
                bail!("there is no sound called {name}");
            }
            config.soundboard.sounds.retain(|s| s.name != *name);
            println!("removed sound {name}");
        }
        _ => bail!("unknown sound command\n\n{HELP}"),
    }
    config.save(&path)
}

/// Hands a command to the instance that is already running.
fn tell_running(args: &[&str]) -> Result<()> {
    let app = gio::Application::new(Some(APP_ID), gio::ApplicationFlags::HANDLES_COMMAND_LINE);
    app.register(None::<&gio::Cancellable>)?;
    if !app.is_remote() {
        bail!("PipeQ is not running; start it with `pipeq`");
    }
    app.run_with_args(args);
    Ok(())
}

struct Running {
    shared: Shared,
    window: Option<Rc<ui::Window>>,
}

fn run(settings: bool) -> Result<()> {
    // A broken config must not be overwritten by an empty one.
    let config = Config::load(&config::path())?;
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    app.connect_startup(|_| gtk::Window::set_default_icon_name(APP_ID));

    let signal = Arc::new(AtomicBool::new(false));
    let flag = signal.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))?;

    let running: Rc<RefCell<Option<Running>>> = Rc::default();
    let initial = RefCell::new(Some(config));

    let slot = running.clone();
    // Runs in the first instance, also on behalf of later `pipeq settings`.
    app.connect_command_line(move |app, line| {
        let args = line.arguments();
        let wants_settings = args.get(1).is_some_and(|a| a == "settings");
        if let Some(config) = initial.borrow_mut().take() {
            start(app, config, &slot, signal.clone());
        }
        if wants_settings {
            show_settings(app, &slot);
        }
        if let Some(r) = slot.borrow().as_ref() {
            match args.get(1).and_then(|a| a.to_str()) {
                Some("play") => {
                    // The sound may have been added a moment ago.
                    r.shared.reload();
                    if let Some(name) = args.get(2).and_then(|a| a.to_str())
                        && let Err(e) = r.shared.play(name)
                    {
                        eprintln!("pipeq: {e:#}");
                    }
                }
                Some("stop") => r.shared.stop_sounds(),
                _ => {}
            }
        }
        glib::ExitCode::SUCCESS
    });

    let argv: &[&str] = if settings {
        &["pipeq", "settings"]
    } else {
        &["pipeq"]
    };
    let code = app.run_with_args(argv);
    if let Some(r) = running.borrow().as_ref() {
        r.shared.stop_sounds();
    }
    // Dropping the audio handle removes the EQ from every device.
    running.borrow_mut().take();
    if code != glib::ExitCode::SUCCESS {
        bail!("PipeQ could not start");
    }
    Ok(())
}

fn show_settings(app: &adw::Application, slot: &Rc<RefCell<Option<Running>>>) {
    let mut guard = slot.borrow_mut();
    let Some(r) = guard.as_mut() else { return };
    let shared = r.shared.clone();
    let window = r
        .window
        .get_or_insert_with(|| ui::Window::new(app, shared))
        .clone();
    drop(guard);
    window.refresh();
    window.window.present();
}

fn start(
    app: &adw::Application,
    config: Config,
    slot: &Rc<RefCell<Option<Running>>>,
    signal: Arc<AtomicBool>,
) {
    std::mem::forget(app.hold());
    let (tx, events) = mpsc::channel();
    let tray = Tray {
        enabled: config.enabled,
        devices: Vec::new(),
        autostart: autostart::enabled(),
        sounds: config
            .soundboard
            .sounds
            .iter()
            .map(|s| s.name.clone())
            .collect(),
        events: tx,
    };
    let tray = tray
        .spawn()
        .map_err(|e| eprintln!("pipeq: no tray icon: {e}"))
        .ok();
    let shared = Shared::new(config);
    shared.start_shortcuts(APP_ID);
    slot.replace(Some(Running {
        shared: shared.clone(),
        window: None,
    }));

    let app = app.clone();
    let slot = slot.clone();
    let mut shown = shared.config().enabled;
    let mut menu_devices: Vec<tray::TrayDevice> = Vec::new();
    let mut menu_autostart = autostart::enabled();
    let mut menu_sounds = shared.sound_names();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let mut quit = signal.load(Ordering::SeqCst);
        let mut stale = false;
        for event in events.try_iter() {
            match event {
                TrayEvent::Toggle => {
                    shared.edit(|c| c.enabled = !c.enabled);
                    shared.flush();
                    stale = true;
                }
                TrayEvent::Device(name) => {
                    let label = shared.label(&name);
                    shared.edit(|c| {
                        let p = c.devices.entry(name).or_default();
                        p.enabled = !p.enabled;
                        if p.label.is_empty() {
                            p.label = label;
                        }
                    });
                    shared.flush();
                    stale = true;
                }
                TrayEvent::Settings => show_settings(&app, &slot),
                TrayEvent::OpenConfig => {
                    let dir = config::path().parent().map(|p| p.to_path_buf());
                    if let Some(dir) = dir {
                        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
                    }
                }
                TrayEvent::Autostart => {
                    if let Err(e) = autostart::set(!autostart::enabled()) {
                        eprintln!("pipeq: autostart: {e:#}");
                    }
                }
                TrayEvent::Play(name) => {
                    if let Err(e) = shared.play(&name) {
                        eprintln!("pipeq: {e:#}");
                    }
                }
                TrayEvent::StopSounds => shared.stop_sounds(),
                TrayEvent::Quit => quit = true,
            }
        }
        shared.flush_if_settled();
        shared.reap_sounds();
        stale |= shared.reload();
        stale |= shared.poll_devices();
        stale |= shared.convolver_checked();
        stale |= shared.sync_shortcuts();
        if stale {
            let window = slot.borrow().as_ref().and_then(|r| r.window.clone());
            if let Some(w) = window {
                w.refresh();
            }
        }
        let enabled = shared.config().enabled;
        let devices = shared.tray_devices();
        let at_login = autostart::enabled();
        let sounds = shared.sound_names();
        if enabled != shown
            || devices != menu_devices
            || at_login != menu_autostart
            || sounds != menu_sounds
        {
            shown = enabled;
            menu_autostart = at_login;
            if let Some(t) = &tray {
                let devices = devices.clone();
                let sounds = sounds.clone();
                t.update(move |t| {
                    t.enabled = enabled;
                    t.devices = devices;
                    t.autostart = at_login;
                    t.sounds = sounds;
                });
            }
            menu_devices = devices;
            menu_sounds = sounds;
        }
        if quit {
            shared.flush();
            app.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}
