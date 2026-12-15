//! Configuration and device list shared by the window, tray and main loop.

use crate::audio::{Audio, Device};
use crate::config::{self, Config};
use crate::soundboard::Players;
use crate::tray::TrayDevice;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Instant, SystemTime};

pub struct State {
    config: RefCell<Config>,
    devices: RefCell<Vec<Device>>,
    pub audio: Audio,
    /// An edit waiting to be applied and saved (spin buttons fire rapidly).
    pending: Cell<Option<Instant>>,
    seen: Cell<Option<SystemTime>>,
    /// Impulse-response checks seen so far.
    checks: Cell<u64>,
    players: RefCell<Players>,
}

#[derive(Clone)]
pub struct Shared(pub Rc<State>);

fn modified() -> Option<SystemTime> {
    std::fs::metadata(config::path())
        .and_then(|m| m.modified())
        .ok()
}

impl Shared {
    pub fn new(config: Config) -> Self {
        let audio = Audio::start(config.desired(), true);
        Shared(Rc::new(State {
            config: RefCell::new(config),
            devices: Default::default(),
            audio,
            pending: Cell::new(None),
            seen: Cell::new(modified()),
            checks: Cell::new(0),
            players: Default::default(),
        }))
    }

    /// An impulse-response file was checked on its worker thread: apply the
    /// graphs again, now that it is known whether the convolver can load.
    pub fn convolver_checked(&self) -> bool {
        let now = crate::convolver::generation();
        if now == self.0.checks.replace(now) {
            return false;
        }
        self.0.audio.set(self.config().desired());
        true
    }

    pub fn config(&self) -> Config {
        self.0.config.borrow().clone()
    }

    /// Plays the sound of that name.
    pub fn play(&self, name: &str) -> anyhow::Result<()> {
        let board = self.0.config.borrow().soundboard.clone();
        let sound = board
            .find(name)
            .ok_or_else(|| anyhow::anyhow!("there is no sound called {name}"))?;
        self.0.players.borrow_mut().play(sound, board.to_mic)
    }

    pub fn stop_sounds(&self) {
        self.0.players.borrow_mut().stop();
    }

    pub fn reap_sounds(&self) {
        self.0.players.borrow_mut().reap();
    }

    pub fn sound_names(&self) -> Vec<String> {
        let config = self.0.config.borrow();
        config
            .soundboard
            .sounds
            .iter()
            .map(|s| s.name.clone())
            .collect()
    }

    pub fn edit(&self, change: impl FnOnce(&mut Config)) {
        change(&mut self.0.config.borrow_mut());
        self.0
            .pending
            .set(self.0.pending.get().or_else(|| Some(Instant::now())));
    }

    /// Applies and saves a settled edit.
    pub fn flush(&self) {
        if self.0.pending.take().is_none() {
            return;
        }
        let config = self.config();
        self.0.audio.set(config.desired());
        if let Err(e) = config.save(&config::path()) {
            eprintln!("pipeq: could not save the configuration: {e:#}");
        }
        self.0.seen.set(modified());
    }

    pub fn flush_if_settled(&self) {
        if self
            .0
            .pending
            .get()
            .is_some_and(|t| t.elapsed().as_millis() >= 150)
        {
            self.flush();
        }
    }

    /// Picks up changes made by the CLI or an editor. True if anything changed.
    pub fn reload(&self) -> bool {
        let now = modified();
        if now == self.0.seen.get() || self.0.pending.get().is_some() {
            return false;
        }
        self.0.seen.set(now);
        match Config::load(&config::path()) {
            Ok(new) if new != *self.0.config.borrow() => {
                self.0.audio.set(new.desired());
                self.0.config.replace(new);
                true
            }
            Ok(_) => false,
            Err(e) => {
                eprintln!("pipeq: {e:#}");
                false
            }
        }
    }

    pub fn poll_devices(&self) -> bool {
        let Some(latest) = self.0.audio.devices.try_iter().last() else {
            return false;
        };
        let changed = *self.0.devices.borrow() != latest;
        self.0.devices.replace(latest);
        changed
    }

    /// Whether a device is a microphone. An unplugged one is told by its name.
    pub fn is_input(&self, name: &str) -> bool {
        let devices = self.0.devices.borrow();
        match devices.iter().find(|d| d.name == name) {
            Some(d) => d.input,
            None => name.starts_with("alsa_input.") || name.starts_with("bluez_input."),
        }
    }

    /// Devices for the tray menu, with whether each has an EQ on.
    pub fn tray_devices(&self) -> Vec<TrayDevice> {
        let config = self.0.config.borrow();
        let on = |name: &str| config.devices.get(name).is_some_and(|p| p.enabled);
        self.0
            .devices
            .borrow()
            .iter()
            .map(|d| TrayDevice {
                name: d.name.clone(),
                title: d.description.clone(),
                input: d.input,
                on: on(&d.name),
            })
            .collect()
    }

    pub fn label(&self, name: &str) -> String {
        let devices = self.0.devices.borrow();
        match devices.iter().find(|d| d.name == name) {
            Some(d) => d.description.clone(),
            None => self
                .0
                .config
                .borrow()
                .devices
                .get(name)
                .map(|p| p.label.clone())
                .unwrap_or_default(),
        }
    }

    /// `(node.name, title)` for connected devices and saved unplugged ones.
    pub fn entries(&self) -> Vec<(String, String)> {
        let devices = self.0.devices.borrow();
        let mut out: Vec<(String, String)> = devices
            .iter()
            .map(|d| (d.name.clone(), d.description.clone()))
            .collect();
        for (name, p) in &self.0.config.borrow().devices {
            if !devices.iter().any(|d| &d.name == name) {
                let label = if p.label.is_empty() { name } else { &p.label };
                out.push((name.clone(), format!("{label} (not connected)")));
            }
        }
        out
    }
}
