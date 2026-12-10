//! StatusNotifierItem tray icon.

use gtk::cairo::{Context, Error, Format, ImageSurface, LineCap};
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Icon, MenuItem, ToolTip};
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy)]
pub enum TrayEvent {
    Toggle,
    Settings,
    Quit,
}

pub struct Tray {
    pub enabled: bool,
    pub events: Sender<TrayEvent>,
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
        ToolTip {
            title: format!("PipeQ: {state}"),
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.events.send(TrayEvent::Settings);
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            CheckmarkItem {
                label: "Enabled".into(),
                checked: self.enabled,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.events.send(TrayEvent::Toggle);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open settings…".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.events.send(TrayEvent::Settings);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.events.send(TrayEvent::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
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
