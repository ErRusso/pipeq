//! StatusNotifierItem tray icon.

use gtk::cairo::{Context, Error, Format, ImageSurface, LineCap};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{Icon, MenuItem, ToolTip};
use std::sync::mpsc::Sender;

#[derive(Debug, Clone)]
pub enum TrayEvent {
    Toggle,
    /// Turn the EQ of one device (by `node.name`) on or off.
    Device(String),
    Settings,
    OpenConfig,
    Autostart,
    /// Play the sound of that name.
    Play(String),
    StopSounds,
    Quit,
}

/// A device as the menu shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayDevice {
    pub name: String,
    pub title: String,
    pub input: bool,
    pub on: bool,
}

pub struct Tray {
    pub enabled: bool,
    pub devices: Vec<TrayDevice>,
    pub autostart: bool,
    pub sounds: Vec<String>,
    pub events: Sender<TrayEvent>,
}

fn send(t: &Tray, event: TrayEvent) {
    let _ = t.events.send(event);
}

fn heading(label: &str) -> MenuItem<Tray> {
    StandardItem {
        label: label.into(),
        enabled: false,
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "pipeq".into()
    }
    fn title(&self) -> String {
        "PipeQ".into()
    }
    // Drawn here rather than named: the theme may lack the name, and the app's
    // own icon is only there after `make install`.
    fn icon_pixmap(&self) -> Vec<Icon> {
        [22, 32, 48, 64]
            .into_iter()
            .filter_map(|size| {
                icon(size, self.enabled)
                    .map_err(|e| eprintln!("pipeq: tray icon: {e}"))
                    .ok()
            })
            .collect()
    }
    fn tool_tip(&self) -> ToolTip {
        let state = if self.enabled { "on" } else { "off" };
        let active = self.devices.iter().filter(|d| d.on).count();
        let description = match (self.enabled, active) {
            (false, _) => "Equalizer off".to_string(),
            (true, 0) => "No device has an EQ".to_string(),
            (true, 1) => "1 device equalized".to_string(),
            (true, n) => format!("{n} devices equalized"),
        };
        ToolTip {
            title: format!("PipeQ: {state}"),
            description,
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.events.send(TrayEvent::Settings);
    }
    // Middle click flips the master switch.
    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        send(self, TrayEvent::Toggle);
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        let status = if self.enabled {
            "PipeQ is on"
        } else {
            "PipeQ is off"
        };
        let mut menu = vec![
            heading(status),
            CheckmarkItem {
                label: "Equalizer enabled".into(),
                checked: self.enabled,
                activate: Box::new(|t: &mut Self| send(t, TrayEvent::Toggle)),
                ..Default::default()
            }
            .into(),
        ];
        for (title, input) in [("Outputs", false), ("Microphones", true)] {
            let group: Vec<&TrayDevice> =
                self.devices.iter().filter(|d| d.input == input).collect();
            if group.is_empty() {
                continue;
            }
            menu.push(MenuItem::Separator);
            menu.push(heading(title));
            for d in group {
                let name = d.name.clone();
                menu.push(
                    CheckmarkItem {
                        label: d.title.clone(),
                        checked: d.on,
                        enabled: self.enabled,
                        icon_name: if input {
                            "audio-input-microphone-symbolic"
                        } else {
                            "audio-headphones-symbolic"
                        }
                        .into(),
                        activate: Box::new(move |t: &mut Self| {
                            send(t, TrayEvent::Device(name.clone()));
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }
        if !self.sounds.is_empty() {
            let mut sounds: Vec<MenuItem<Self>> = self
                .sounds
                .iter()
                .map(|name| {
                    let play = name.clone();
                    StandardItem {
                        // A single underscore would mark a shortcut letter.
                        label: name.replace('_', "__"),
                        activate: Box::new(move |t: &mut Self| {
                            send(t, TrayEvent::Play(play.clone()));
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect();
            sounds.push(MenuItem::Separator);
            sounds.push(
                StandardItem {
                    label: "Stop all".into(),
                    activate: Box::new(|t: &mut Self| send(t, TrayEvent::StopSounds)),
                    ..Default::default()
                }
                .into(),
            );
            menu.push(MenuItem::Separator);
            menu.push(
                SubMenu {
                    label: "Soundboard".into(),
                    submenu: sounds,
                    ..Default::default()
                }
                .into(),
            );
        }
        menu.push(MenuItem::Separator);
        menu.push(
            StandardItem {
                label: "Open settings…".into(),
                icon_name: "preferences-system-symbolic".into(),
                activate: Box::new(|t: &mut Self| send(t, TrayEvent::Settings)),
                ..Default::default()
            }
            .into(),
        );
        menu.push(
            StandardItem {
                label: "Open config folder".into(),
                icon_name: "folder-symbolic".into(),
                activate: Box::new(|t: &mut Self| send(t, TrayEvent::OpenConfig)),
                ..Default::default()
            }
            .into(),
        );
        menu.push(
            CheckmarkItem {
                label: "Start at login".into(),
                checked: self.autostart,
                activate: Box::new(|t: &mut Self| send(t, TrayEvent::Autostart)),
                ..Default::default()
            }
            .into(),
        );
        menu.push(MenuItem::Separator);
        menu.push(
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit-symbolic".into(),
                activate: Box::new(|t: &mut Self| send(t, TrayEvent::Quit)),
                ..Default::default()
            }
            .into(),
        );
        menu
    }
}

/// Three equalizer sliders, light for the dark panel; dimmed when off.
fn icon(size: i32, on: bool) -> Result<Icon, Error> {
    let mut surface = ImageSurface::create(Format::ARgb32, size, size)?;
    {
        let cr = Context::new(&surface)?;
        let unit = f64::from(size) / 16.0;
        cr.scale(unit, unit);
        let alpha = if on { 1.0 } else { 0.4 };
        cr.set_line_cap(LineCap::Round);
        for (x, knob) in [(3.0, 5.0), (8.0, 11.0), (13.0, 7.0)] {
            cr.set_source_rgba(0.95, 0.95, 0.95, alpha);
            cr.set_line_width(1.5);
            cr.move_to(x, 2.0);
            cr.line_to(x, 14.0);
            cr.stroke()?;
            cr.arc(x, knob, 2.4, 0.0, std::f64::consts::TAU);
            cr.fill()?;
        }
    }
    surface.flush();
    // Cairo stores premultiplied native-endian ARGB; the tray wants straight
    // alpha, big-endian.
    let data = surface
        .data()
        .map_err(|_| Error::SurfaceFinished)?
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| straight(u32::from_ne_bytes(*p).to_be_bytes()))
        .collect();
    Ok(Icon {
        width: size,
        height: size,
        data,
    })
}

/// Undoes alpha premultiplication of an `[a, r, g, b]` pixel.
fn straight([a, r, g, b]: [u8; 4]) -> [u8; 4] {
    let channel = |c: u8| (u32::from(c) * 255 / u32::from(a.max(1))).min(255) as u8;
    [a, channel(r), channel(g), channel(b)]
}
