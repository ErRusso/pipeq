//! StatusNotifierItem tray icon.

use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{MenuItem, ToolTip};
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
    fn icon_name(&self) -> String {
        if self.enabled {
            "multimedia-equalizer-symbolic"
        } else {
            "audio-volume-muted-symbolic"
        }
        .into()
    }
    fn tool_tip(&self) -> ToolTip {
        let state = if self.enabled { "on" } else { "off" };
        ToolTip {
            title: format!("PipeQ: EQ {state}"),
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.events.send(TrayEvent::Settings);
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            CheckmarkItem {
                label: "Equalizer on".into(),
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
