//! The libadwaita settings window.

use crate::autostart;
use crate::config::{Band, Kind, MAX_BANDS, Profile};
use crate::graph::{self, Area};
use crate::import;
use crate::state::Shared;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Window {
    shared: Shared,
    pub window: adw::PreferencesWindow,
    master: adw::SwitchRow,
    device_row: adw::ComboRow,
    device_on: adw::SwitchRow,
    preamp: adw::SpinRow,
    graph: gtk::DrawingArea,
    values: adw::ExpanderRow,
    band_rows: RefCell<Vec<BandRow>>,
    /// Band under the pointer or being dragged.
    active: Cell<Option<usize>>,
    /// `node.name` of each entry in the device list.
    names: RefCell<Vec<String>>,
    /// Set while widgets are filled from the config, so that is not an edit.
    loading: Cell<bool>,
}

struct BandRow {
    row: adw::ActionRow,
    freq: gtk::SpinButton,
    gain: gtk::SpinButton,
    q: gtk::SpinButton,
}

type Setter = fn(&mut Band, f64);

fn spin(min: f64, max: f64, step: f64, digits: u32, value: f64) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(min, max, step);
    s.set_digits(digits);
    s.set_value(value);
    s.set_valign(gtk::Align::Center);
    s
}

impl Window {
    pub fn new(app: &adw::Application, shared: Shared) -> Rc<Self> {
        let window = adw::PreferencesWindow::builder()
            .application(app)
            .title("PipeQ")
            .default_width(720)
            .default_height(760)
            .hide_on_close(true)
            .build();
        let page = adw::PreferencesPage::new();

        let general = adw::PreferencesGroup::new();
        let master = adw::SwitchRow::builder()
            .title("Equalizer")
            .subtitle("All devices")
            .build();
        let login = adw::SwitchRow::builder()
            .title("Start at login")
            .active(autostart::enabled())
            .build();
        general.add(&master);
        general.add(&login);

        let device = adw::PreferencesGroup::builder().title("Device").build();
        let device_row = adw::ComboRow::builder()
            .title("Headphones, speakers or microphone")
            .build();
        let device_on = adw::SwitchRow::builder()
            .title("Equalize this device")
            .build();
        let preamp = adw::SpinRow::with_range(-24.0, 20.0, 0.5);
        preamp.set_title("Preamp (dB)");
        preamp.set_subtitle("Lower it when boosting, to avoid clipping");
        preamp.set_digits(1);
        let import_row = adw::ActionRow::builder()
            .title("Import ParametricEQ.txt")
            .subtitle("AutoEq / EqualizerAPO format; replaces the bands")
            .build();
        let import_button = gtk::Button::builder()
            .label("Choose…")
            .valign(gtk::Align::Center)
            .build();
        import_row.add_suffix(&import_button);
        device.add(&device_row);
        device.add(&device_on);
        device.add(&preamp);
        device.add(&import_row);

        let bands = adw::PreferencesGroup::builder()
            .title("Bands")
            .description("Drag a point · scroll on it for width · double-click to add · right-click to remove")
            .build();
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("Add band")
            .build();
        bands.set_header_suffix(Some(&add));
        let graph = gtk::DrawingArea::builder()
            .content_height(300)
            .hexpand(true)
            .build();
        graph.update_property(&[gtk::accessible::Property::Label(
            "Frequency response. The same values can be edited under Exact values.",
        )]);
        let card = gtk::Frame::builder()
            .child(&graph)
            .css_classes(["card"])
            .margin_bottom(12)
            .build();
        bands.add(&card);
        let values = adw::ExpanderRow::builder()
            .title("Exact values")
            .subtitle("Type · Hz · dB · Q")
            .build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&values);
        bands.add(&list);

        page.add(&general);
        page.add(&device);
        page.add(&bands);
        window.add(&page);

        let ui = Rc::new(Window {
            shared,
            window,
            master,
            device_row,
            device_on,
            preamp,
            graph,
            values,
            band_rows: Default::default(),
            active: Cell::new(None),
            names: Default::default(),
            loading: Cell::new(false),
        });

        let weak = Rc::downgrade(&ui);
        ui.master.connect_active_notify(move |row| {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.loading.get() {
                ui.shared.edit(|c| c.enabled = row.is_active());
            }
            ui.graph.queue_draw();
        });
        let weak = Rc::downgrade(&ui);
        login.connect_active_notify(move |row| {
            if let Err(e) = autostart::set(row.is_active())
                && let Some(ui) = weak.upgrade()
            {
                ui.toast(&format!("Could not change autostart: {e:#}"));
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.device_row.connect_selected_notify(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.loading.get() {
                ui.show_profile();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.device_on.connect_active_notify(move |row| {
            let Some(ui) = weak.upgrade() else { return };
            ui.edit_profile(|p| p.enabled = row.is_active());
        });
        let weak = Rc::downgrade(&ui);
        ui.preamp.connect_value_notify(move |row| {
            let Some(ui) = weak.upgrade() else { return };
            ui.edit_profile(|p| p.preamp = row.value());
        });
        let weak = Rc::downgrade(&ui);
        add.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.edit_profile(|p| {
                if p.bands.len() < MAX_BANDS {
                    p.bands.push(Band::default());
                }
            });
            ui.show_profile();
        });
        let weak = Rc::downgrade(&ui);
        import_button.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            let dialog = gtk::FileDialog::builder()
                .title("Import ParametricEQ.txt")
                .build();
            let parent = ui.window.clone();
            dialog.open(Some(&parent), gtk::gio::Cancellable::NONE, move |file| {
                let Some(path) = file.ok().and_then(|f| f.path()) else {
                    return;
                };
                let result = std::fs::read_to_string(path)
                    .map_err(anyhow::Error::from)
                    .and_then(|text| {
                        let (preamp, bands) = import::parse(&text)?;
                        ui.edit_profile(|p| {
                            p.preamp = preamp;
                            p.bands = bands;
                        });
                        Ok(())
                    });
                match result {
                    Ok(()) => ui.show_profile(),
                    Err(e) => ui.toast(&format!("Import failed: {e:#}")),
                }
            });
        });

        ui.connect_graph();
        ui.refresh();
        ui
    }

    fn toast(&self, message: &str) {
        self.window.add_toast(adw::Toast::new(message));
    }

    fn selected(&self) -> Option<String> {
        self.names
            .borrow()
            .get(self.device_row.selected() as usize)
            .cloned()
    }

    fn edit_profile(&self, change: impl FnOnce(&mut Profile)) {
        if self.loading.get() {
            return;
        }
        let Some(name) = self.selected() else { return };
        let label = self.shared.label(&name);
        let mut enabled = false;
        self.shared.edit(|c| {
            let p = c.devices.entry(name).or_default();
            p.label = label;
            change(p);
            p.normalize();
            enabled = p.enabled;
        });
        // The first edit of a device creates its profile, switched on.
        self.loading.set(true);
        self.device_on.set_active(enabled);
        self.loading.set(false);
        self.graph.queue_draw();
    }

    fn bands(&self) -> Vec<Band> {
        let config = self.shared.config();
        self.selected()
            .and_then(|n| config.devices.get(&n).map(|p| p.bands.clone()))
            .unwrap_or_default()
    }

    fn area(&self) -> Area {
        Area {
            width: self.graph.width().into(),
            height: self.graph.height().into(),
        }
    }

    /// Writes a band changed on the graph back into its number fields.
    fn show_band(&self, i: usize) {
        let Some(band) = self.bands().get(i).copied() else {
            return;
        };
        if let Some(r) = self.band_rows.borrow().get(i) {
            self.loading.set(true);
            r.freq.set_value(band.freq);
            r.gain.set_value(band.gain);
            r.q.set_value(band.q);
            self.loading.set(false);
        }
    }

    fn set_active(&self, band: Option<usize>) {
        if self.active.replace(band) != band {
            self.graph.set_cursor_from_name(band.map(|_| "grab"));
            self.graph.queue_draw();
        }
    }

    fn remove_band(self: &Rc<Self>, i: usize) {
        self.edit_profile(|p| {
            if i < p.bands.len() {
                p.bands.remove(i);
            }
        });
        self.active.set(None);
        self.show_profile();
    }

    fn connect_graph(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.graph.set_draw_func(move |widget, cr, width, height| {
            let Some(ui) = weak.upgrade() else { return };
            let ink = widget.color();
            let bands = ui.bands();
            let view = graph::View {
                bands: &bands,
                active: ui.active.get(),
                on: ui.master.is_active() && ui.device_on.is_active(),
                ink: (ink.red().into(), ink.green().into(), ink.blue().into()),
            };
            graph::draw(
                cr,
                Area {
                    width: width.into(),
                    height: height.into(),
                },
                &view,
            );
        });

        let pointer = Rc::new(Cell::new((0.0, 0.0)));
        let dragging = Rc::new(Cell::new(None::<(usize, f64, f64)>));

        let motion = gtk::EventControllerMotion::new();
        let (weak, at, held) = (Rc::downgrade(self), pointer.clone(), dragging.clone());
        motion.connect_motion(move |_, x, y| {
            let Some(ui) = weak.upgrade() else { return };
            at.set((x, y));
            if held.get().is_none() {
                ui.set_active(ui.area().hit(&ui.bands(), x, y));
            }
        });
        let (weak, held) = (Rc::downgrade(self), dragging.clone());
        motion.connect_leave(move |_| {
            if let (Some(ui), None) = (weak.upgrade(), held.get()) {
                ui.set_active(None);
            }
        });
        self.graph.add_controller(motion);

        let drag = gtk::GestureDrag::new();
        let (weak, held) = (Rc::downgrade(self), dragging.clone());
        drag.connect_drag_begin(move |gesture, x, y| {
            let Some(ui) = weak.upgrade() else { return };
            let bands = ui.bands();
            if let Some(i) = ui.area().hit(&bands, x, y) {
                // Keep the page from scrolling under the drag.
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let (hx, hy) = ui.area().handle(&bands[i]);
                held.set(Some((i, hx - x, hy - y)));
                ui.set_active(Some(i));
            }
        });
        let (weak, held) = (Rc::downgrade(self), dragging.clone());
        drag.connect_drag_update(move |gesture, dx, dy| {
            let (Some(ui), Some((i, off_x, off_y)), Some((x, y))) =
                (weak.upgrade(), held.get(), gesture.start_point())
            else {
                return;
            };
            // A click without movement must not nudge the values.
            if dx.hypot(dy) < 2.0 {
                return;
            }
            let area = ui.area();
            let freq = area.freq(x + dx + off_x).round();
            let gain = (area.db(y + dy + off_y) * 10.0).round() / 10.0;
            ui.edit_profile(|p| {
                if let Some(b) = p.bands.get_mut(i) {
                    b.freq = freq;
                    if graph::has_gain(b.kind) {
                        b.gain = gain;
                    }
                }
            });
            ui.show_band(i);
        });
        let held = dragging.clone();
        drag.connect_drag_end(move |_, _, _| held.set(None));
        self.graph.add_controller(drag);

        let click = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, presses, x, y| {
            let Some(ui) = weak.upgrade() else { return };
            let area = ui.area();
            let hit = area.hit(&ui.bands(), x, y);
            match (gesture.current_button(), presses, hit) {
                (gtk::gdk::BUTTON_SECONDARY, _, Some(i)) => ui.remove_band(i),
                (gtk::gdk::BUTTON_PRIMARY, 2, None) => {
                    let band = Band {
                        freq: area.freq(x).round(),
                        gain: (area.db(y) * 10.0).round() / 10.0,
                        ..Band::default()
                    };
                    ui.edit_profile(|p| {
                        if p.bands.len() < MAX_BANDS {
                            p.bands.push(band);
                        }
                    });
                    ui.show_profile();
                }
                _ => {}
            }
        });
        self.graph.add_controller(click);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let (weak, at) = (Rc::downgrade(self), pointer);
        scroll.connect_scroll(move |_, _, dy| {
            let Some(ui) = weak.upgrade() else {
                return gtk::glib::Propagation::Proceed;
            };
            let (x, y) = at.get();
            let Some(i) = ui.area().hit(&ui.bands(), x, y) else {
                return gtk::glib::Propagation::Proceed;
            };
            ui.edit_profile(|p| {
                if let Some(b) = p.bands.get_mut(i) {
                    // Scrolling up narrows the band.
                    b.q = (b.q * 1.15f64.powf(-dy) * 100.0).round() / 100.0;
                }
            });
            ui.show_band(i);
            gtk::glib::Propagation::Stop
        });
        self.graph.add_controller(scroll);
    }

    /// Re-reads the device list and the configuration.
    pub fn refresh(self: &Rc<Self>) {
        let previous = self.selected();
        let entries = self.shared.entries();
        self.loading.set(true);
        self.master.set_active(self.shared.config().enabled);
        let titles: Vec<&str> = entries.iter().map(|e| e.1.as_str()).collect();
        self.names
            .replace(entries.iter().map(|e| e.0.clone()).collect());
        self.device_row
            .set_model(Some(&gtk::StringList::new(&titles)));
        if let Some(i) = previous.and_then(|p| entries.iter().position(|e| e.0 == p)) {
            self.device_row.set_selected(i as u32);
        }
        self.loading.set(false);
        self.show_profile();
    }

    fn show_profile(self: &Rc<Self>) {
        self.loading.set(true);
        let name = self.selected();
        let config = self.shared.config();
        let saved = name.as_ref().and_then(|n| config.devices.get(n));
        // A device without a profile is untouched: show it as off.
        self.device_on.set_active(saved.is_some_and(|p| p.enabled));
        let profile = saved.cloned().unwrap_or_default();
        self.preamp.set_value(profile.preamp);
        for r in self.band_rows.take() {
            self.values.remove(&r.row);
        }
        for (i, band) in profile.bands.iter().enumerate() {
            let r = self.band_row(i, *band);
            self.values.add_row(&r.row);
            self.band_rows.borrow_mut().push(r);
        }
        self.loading.set(false);
        self.graph.queue_draw();
    }

    fn band_row(self: &Rc<Self>, i: usize, band: Band) -> BandRow {
        let row = adw::ActionRow::builder()
            .title(format!("{}", i + 1))
            .build();
        let labels: Vec<&str> = Kind::ALL.iter().map(|k| k.label()).collect();
        let kind = gtk::DropDown::from_strings(&labels);
        kind.set_selected(Kind::ALL.iter().position(|k| *k == band.kind).unwrap_or(0) as u32);
        kind.set_valign(gtk::Align::Center);
        let freq = spin(10.0, 22000.0, 10.0, 0, band.freq);
        let gain = spin(-24.0, 20.0, 0.5, 1, band.gain);
        let q = spin(0.1, 20.0, 0.1, 2, band.q);
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Remove band")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        row.add_suffix(&kind);
        row.add_suffix(&freq);
        row.add_suffix(&gain);
        row.add_suffix(&q);
        row.add_suffix(&remove);

        let weak = Rc::downgrade(self);
        kind.connect_selected_notify(move |d| {
            let (Some(ui), Some(k)) = (weak.upgrade(), Kind::ALL.get(d.selected() as usize)) else {
                return;
            };
            ui.edit_profile(|p| p.bands.get_mut(i).into_iter().for_each(|b| b.kind = *k));
        });
        let fields: [(&gtk::SpinButton, Setter); 3] = [
            (&freq, |b, v| b.freq = v),
            (&gain, |b, v| b.gain = v),
            (&q, |b, v| b.q = v),
        ];
        for (widget, set) in fields {
            let weak = Rc::downgrade(self);
            widget.connect_value_changed(move |s| {
                let Some(ui) = weak.upgrade() else { return };
                ui.edit_profile(|p| {
                    p.bands
                        .get_mut(i)
                        .into_iter()
                        .for_each(|b| set(b, s.value()))
                });
            });
        }
        let weak = Rc::downgrade(self);
        remove.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            // Rebuilding destroys this button, so do it after the signal returns.
            gtk::glib::idle_add_local_once(move || ui.remove_band(i));
        });
        BandRow { row, freq, gain, q }
    }
}
