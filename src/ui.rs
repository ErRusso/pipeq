//! The libadwaita settings window: one tab for outputs, one for microphones.

use crate::autoeq_ui;
use crate::autostart;
use crate::config::{Band, Kind, MAX_BANDS, Profile};
use crate::crossfeed::Crossfeed;
use crate::effects::{AutoLevel, Compressor, DeEsser, Denoise, Gate, Limiter, Plugins};
use crate::graph::{self, Area};
use crate::import;
use crate::preset;
use crate::soundboard_ui;
use crate::spectrum::{FLOOR_DB, FPS};
use crate::state::Shared;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct Window {
    shared: Shared,
    pub window: adw::ApplicationWindow,
    master: gtk::Switch,
    off: adw::Banner,
    pages: [Rc<Page>; 2],
    soundboard: Rc<soundboard_ui::Page>,
    /// Set while the master switch is filled from the config.
    loading: Cell<bool>,
    spectrum_running: Cell<bool>,
}

/// Everything about one kind of device.
struct Page {
    shared: Shared,
    input: bool,
    toasts: adw::ToastOverlay,
    root: adw::PreferencesPage,
    /// Shown instead of the settings when there is no such device.
    empty: adw::StatusPage,
    stack: gtk::Stack,
    device_row: adw::ComboRow,
    device_on: adw::SwitchRow,
    /// Saved presets, rebuilt whenever the popover opens.
    preset_list: gtk::Box,
    preset_name: gtk::Entry,
    preamp: adw::SpinRow,
    /// Bass boost and loudness; outputs only.
    bass: gtk::Scale,
    loudness: gtk::Scale,
    graph: gtk::DrawingArea,
    /// Live spectrum switch. Not saved: it starts off with each run.
    spectrum_row: adw::SwitchRow,
    /// Latest spectrum levels; empty when there is nothing to draw.
    levels: RefCell<Vec<f32>>,
    /// Device the analyzer is capturing for this page, if any.
    tapped: RefCell<Option<String>>,
    last_frame: Cell<Option<Instant>>,
    values: adw::ExpanderRow,
    band_rows: RefCell<Vec<BandRow>>,
    /// Microphone effects, or crossfeed for outputs.
    effects: Vec<Effect>,
    /// Room correction, outputs only.
    convolver: Option<Rc<crate::convolver_ui::Row>>,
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

/// One value of an effect: title, range, step, decimals, and how to reach it.
struct Param {
    title: &'static str,
    range: (f64, f64, f64, u32),
    get: fn(&Profile) -> f64,
    set: fn(&mut Profile, f64),
}

struct Effect {
    row: adw::ExpanderRow,
    on: fn(&Profile) -> bool,
    switch: fn(&mut Profile, bool),
    params: Vec<(adw::SpinRow, Param)>,
}

/// A value of an optional effect; shows the default while it is off.
macro_rules! param {
    ($title:literal, $range:expr, $effect:ident, $field:ident) => {
        Param {
            title: $title,
            range: $range,
            get: |p| p.$effect.unwrap_or_default().$field,
            set: |p, v| p.$effect.iter_mut().for_each(|e| e.$field = v),
        }
    };
}

macro_rules! effect {
    ($title:literal, $subtitle:literal, $effect:ident: $type:ty, [$($param:expr),+]) => {
        effect_row(
            $title,
            $subtitle,
            |p| p.$effect.is_some(),
            |p, on| p.$effect = on.then(|| p.$effect.unwrap_or_else(<$type>::default)),
            vec![$($param),+],
        )
    };
}

fn effect_row(
    title: &str,
    subtitle: &str,
    on: fn(&Profile) -> bool,
    switch: fn(&mut Profile, bool),
    params: Vec<Param>,
) -> Effect {
    let row = adw::ExpanderRow::builder()
        .title(title)
        .subtitle(subtitle)
        .show_enable_switch(true)
        .enable_expansion(false)
        .build();
    let params = params
        .into_iter()
        .map(|param| {
            let (min, max, step, digits) = param.range;
            let spin = adw::SpinRow::with_range(min, max, step);
            spin.set_title(param.title);
            spin.set_digits(digits);
            row.add_row(&spin);
            (spin, param)
        })
        .collect();
    Effect {
        row,
        on,
        switch,
        params,
    }
}

fn output_effects() -> Vec<Effect> {
    vec![
        effect!("Crossfeed", "Let each ear hear a little of the other channel, like speakers (stereo only)", crossfeed: Crossfeed, [
            param!("Crossfeed level below direct (dB)", (1.0, 15.0, 0.5, 1), crossfeed, level),
            param!("Cutoff (Hz)", (300.0, 2000.0, 50.0, 0), crossfeed, cutoff)
        ]),
    ]
}

fn effects_list() -> Vec<Effect> {
    vec![
        effect!("Noise removal", "Remove hiss and fans, also while you speak", denoise: Denoise, [
            param!("Mute below voice probability (%)", (0.0, 99.0, 5.0, 0), denoise, vad)
        ]),
        effect!("Noise gate", "Quieten the room between words", gate: Gate, [
            param!("Threshold (dB)", (-80.0, 0.0, 1.0, 0), gate, threshold),
            param!("Gain when closed (dB)", (-60.0, 0.0, 1.0, 0), gate, reduction)
        ]),
        effect!("Auto level", "Keep your voice at the same loudness when you move closer or further", autolevel: AutoLevel, [
            param!("Target loudness (LUFS)", (-40.0, -10.0, 1.0, 0), autolevel, target),
            param!("Maximum boost (dB)", (0.0, 36.0, 1.0, 0), autolevel, max_gain)
        ]),
        effect!("Compressor", "Even out loud and quiet speech", compressor: Compressor, [
            param!("Threshold (dB)", (-60.0, 0.0, 1.0, 0), compressor, threshold),
            param!("Ratio", (1.0, 20.0, 0.5, 1), compressor, ratio),
            param!("Makeup gain (dB)", (0.0, 24.0, 0.5, 1), compressor, makeup)
        ]),
        effect!("De-esser", "Tame harsh “s” sounds", deesser: DeEsser, [
            param!("Threshold (dB)", (-60.0, 0.0, 1.0, 0), deesser, threshold),
            param!("Frequency (Hz)", (2000.0, 10000.0, 100.0, 0), deesser, freq)
        ]),
        effect!("Limiter", "Stop peaks from clipping", limiter: Limiter, [
            param!("Ceiling (dB)", (-24.0, 0.0, 0.5, 1), limiter, ceiling)
        ]),
    ]
}

fn spin(min: f64, max: f64, step: f64, digits: u32, value: f64) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(min, max, step);
    s.set_digits(digits);
    s.set_value(value);
    s.set_valign(gtk::Align::Center);
    s
}

impl Window {
    pub fn new(app: &adw::Application, shared: Shared) -> Rc<Self> {
        let toasts = adw::ToastOverlay::new();
        let pages = [false, true].map(|input| Page::new(input, shared.clone(), toasts.clone()));

        let views = adw::ViewStack::new();
        for (page, title, icon) in [
            (&pages[0], "Output", "audio-headphones-symbolic"),
            (&pages[1], "Microphone", "audio-input-microphone-symbolic"),
        ] {
            views.add_titled_with_icon(&page.stack, Some(title), title, icon);
        }
        let soundboard = soundboard_ui::Page::new(shared.clone(), toasts.clone());
        views.add_titled_with_icon(
            &soundboard.root,
            Some("Soundboard"),
            "Soundboard",
            "media-playback-start-symbolic",
        );

        let master = gtk::Switch::builder()
            .valign(gtk::Align::Center)
            .tooltip_text("Turn PipeQ on or off for all devices")
            .build();
        master.update_property(&[gtk::accessible::Property::Label("PipeQ on")]);
        let login = gtk::CheckButton::builder()
            .label("Start at login")
            .active(autostart::enabled())
            .build();
        let popover = gtk::Popover::builder().child(&login).build();
        let menu = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .tooltip_text("Options")
            .popover(&popover)
            .build();
        let header = adw::HeaderBar::builder()
            .title_widget(
                &adw::ViewSwitcher::builder()
                    .stack(&views)
                    .policy(adw::ViewSwitcherPolicy::Wide)
                    .build(),
            )
            .build();
        header.pack_start(&master);
        header.pack_end(&menu);

        let off = adw::Banner::builder()
            .title("PipeQ is off: all devices sound unprocessed")
            .button_label("Turn on")
            .build();

        toasts.set_child(Some(&views));
        let body = adw::ToolbarView::new();
        body.add_top_bar(&header);
        body.add_top_bar(&off);
        body.set_content(Some(&toasts));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("PipeQ")
            .content(&body)
            .default_width(760)
            .default_height(820)
            .hide_on_close(true)
            .build();

        let ui = Rc::new(Window {
            shared,
            window,
            master,
            off,
            pages,
            soundboard,
            loading: Cell::new(false),
            spectrum_running: Cell::new(false),
        });

        let weak = Rc::downgrade(&ui);
        ui.master.connect_active_notify(move |switch| {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.loading.get() {
                ui.shared.edit(|c| c.enabled = switch.is_active());
            }
            ui.off.set_revealed(!switch.is_active());
            ui.pages.iter().for_each(|p| p.graph.queue_draw());
        });
        let master = ui.master.clone();
        ui.off
            .connect_button_clicked(move |_| master.set_active(true));
        let weak = Rc::downgrade(&ui);
        login.connect_toggled(move |button| {
            if let Err(e) = autostart::set(button.is_active())
                && let Some(ui) = weak.upgrade()
            {
                ui.pages[0].toast(&format!("Could not change autostart: {e:#}"));
            }
        });

        for page in &ui.pages {
            let (weak_a, weak_b) = (Rc::downgrade(&ui), Rc::downgrade(&ui));
            let start = move || {
                if let Some(ui) = weak_a.upgrade() {
                    ui.start_spectrum();
                }
            };
            page.spectrum_row.connect_active_notify({
                let start = start.clone();
                move |_| start()
            });
            // The window was shown again, or the tab was switched to.
            page.graph.connect_map(move |_| {
                if let Some(ui) = weak_b.upgrade() {
                    ui.start_spectrum();
                }
            });
        }

        ui.refresh();
        ui
    }

    /// Runs the spectrum timer. It lives only while a visible page has the
    /// switch on; otherwise it stops the capture and ends itself.
    fn start_spectrum(self: &Rc<Self>) {
        if self.spectrum_running.replace(true) {
            return;
        }
        let ui = self.clone();
        gtk::glib::timeout_add_local(Duration::from_millis(1000 / u64::from(FPS)), move || {
            let live = ui.pages.iter().position(|p| p.spectrum_wanted());
            for (i, page) in ui.pages.iter().enumerate() {
                if Some(i) == live {
                    page.pump_spectrum();
                } else {
                    page.stop_spectrum();
                }
            }
            if live.is_none() {
                ui.spectrum_running.set(false);
                return gtk::glib::ControlFlow::Break;
            }
            gtk::glib::ControlFlow::Continue
        });
    }

    /// Re-reads the device list and the configuration.
    pub fn refresh(&self) {
        let enabled = self.shared.config().enabled;
        self.loading.set(true);
        self.master.set_active(enabled);
        self.loading.set(false);
        self.off.set_revealed(!enabled);
        self.pages.iter().for_each(Page::refresh);
        self.soundboard.refresh();
    }
}

impl Page {
    fn new(input: bool, shared: Shared, toasts: adw::ToastOverlay) -> Rc<Self> {
        let root = adw::PreferencesPage::new();

        let device = adw::PreferencesGroup::new();
        let device_row = adw::ComboRow::builder()
            .title(if input {
                "Microphone"
            } else {
                "Headphones or speakers"
            })
            .build();
        let device_on = adw::SwitchRow::builder()
            .title(if input {
                "Process this microphone"
            } else {
                "Equalize this device"
            })
            .build();
        device_row.set_use_subtitle(true);
        device.add(&device_row);
        device.add(&device_on);
        let preset_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let preset_name = gtk::Entry::builder()
            .placeholder_text("Name for the current sound")
            .hexpand(true)
            .build();
        let preset_save = gtk::Button::with_label("Save");
        let preset_import = gtk::Button::with_label("Import file…");
        let save_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        save_box.append(&preset_name);
        save_box.append(&preset_save);
        let popover_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        popover_box.set_width_request(320);
        popover_box.append(&preset_list);
        popover_box.append(&save_box);
        popover_box.append(&preset_import);
        let preset_popover = gtk::Popover::builder().child(&popover_box).build();
        let preset_menu = gtk::MenuButton::builder()
            .label("Presets")
            .popover(&preset_popover)
            .valign(gtk::Align::Center)
            .build();
        let preset_row = adw::ActionRow::builder()
            .title("Presets")
            .subtitle("Save this sound under a name, or put a saved one on this device")
            .build();
        preset_row.add_suffix(&preset_menu);
        device.add(&preset_row);
        root.add(&device);

        let slider = |title: &str, subtitle: &str, max: f64, step: f64| {
            let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, max, step);
            scale.set_width_request(220);
            scale.set_valign(gtk::Align::Center);
            scale.set_draw_value(true);
            scale.set_value_pos(gtk::PositionType::Right);
            scale.update_property(&[gtk::accessible::Property::Label(title)]);
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(subtitle)
                .build();
            row.add_suffix(&scale);
            (row, scale)
        };
        let (bass_row, bass) = slider(
            "Bass boost (dB)",
            "Low shelf at 80 Hz",
            crate::config::MAX_BASS_BOOST,
            0.5,
        );
        bass.set_format_value_func(|_, v| format!("{v:.1}"));
        let (loudness_row, loudness) = slider(
            "Loudness (%)",
            "More bass and treble, for quiet listening",
            100.0,
            1.0,
        );
        loudness.set_format_value_func(|_, v| format!("{v:.0}"));
        if !input {
            let sound = adw::PreferencesGroup::builder().title("Sound").build();
            sound.add(&bass_row);
            sound.add(&loudness_row);
            root.add(&sound);
        }
        let convolver = (!input).then(crate::convolver_ui::Row::new);
        if let Some(c) = &convolver {
            root.add(&c.group);
        }

        let effects = if input {
            effects_list()
        } else {
            output_effects()
        };
        let studio_button = gtk::Button::builder()
            .label("Apply")
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action"])
            .build();
        if input {
            let preset = adw::PreferencesGroup::new();
            let row = adw::ActionRow::builder()
                .title("Studio sound")
                .subtitle("One click: clean, clear and even, like a studio microphone")
                .build();
            row.add_prefix(&gtk::Image::from_icon_name("starred-symbolic"));
            row.add_suffix(&studio_button);
            preset.add(&row);
            root.add(&preset);

            let group = adw::PreferencesGroup::builder().title("Effects").build();
            let plugins = Plugins::installed();
            for (i, e) in effects.iter().enumerate() {
                // The first is noise removal, the rest come from LSP.
                e.row
                    .set_sensitive(if i == 0 { plugins.rnnoise } else { plugins.lsp });
                group.add(&e.row);
            }
            let missing: Vec<&str> = [
                (!plugins.rnnoise).then_some("noise-suppression-for-voice"),
                (!plugins.lsp).then_some("lsp-plugins-lv2"),
            ]
            .into_iter()
            .flatten()
            .collect();
            if !missing.is_empty() {
                let text = format!("For all effects, install {}", missing.join(" and "));
                group.set_description(Some(&text));
            }
            root.add(&group);
        } else {
            let group = adw::PreferencesGroup::builder().title("Effects").build();
            effects.iter().for_each(|e| group.add(&e.row));
            root.add(&group);
        }

        let bands = adw::PreferencesGroup::builder()
            .title(if input { "Tone" } else { "Equalizer" })
            .description("Drag a point to shape the sound. Double-click to add, right-click to remove, scroll for width.")
            .build();
        let add = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("list-add-symbolic")
                    .label("Add band")
                    .build(),
            )
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .build();
        bands.set_header_suffix(Some(&add));
        let graph = gtk::DrawingArea::builder()
            .content_height(280)
            .hexpand(true)
            .build();
        graph.update_property(&[gtk::accessible::Property::Label(
            "Frequency response. The same values can be edited under Bands.",
        )]);
        let card = gtk::Frame::builder()
            .child(&graph)
            .css_classes(["card"])
            .margin_bottom(12)
            .build();
        bands.add(&card);

        let preamp = adw::SpinRow::with_range(-24.0, 20.0, 0.5);
        preamp.set_title("Preamp (dB)");
        preamp.set_subtitle("Lower it when boosting, to avoid clipping");
        preamp.set_digits(1);
        let spectrum_row = adw::SwitchRow::builder()
            .title("Live spectrum")
            .subtitle(if input {
                "Draws the microphone signal behind the graph"
            } else {
                "Draws the sound before the EQ behind the graph, with an estimate after it"
            })
            .build();
        let values = adw::ExpanderRow::builder()
            .title("Bands")
            .subtitle("Type · Hz · dB · Q")
            .build();
        let import_row = adw::ActionRow::builder()
            .title("Import ParametricEQ.txt")
            .subtitle("AutoEq / EqualizerAPO format; replaces the bands")
            .build();
        let import_button = gtk::Button::builder()
            .label("Choose…")
            .valign(gtk::Align::Center)
            .build();
        import_row.add_suffix(&import_button);
        let autoeq_row = adw::ActionRow::builder()
            .title("Search AutoEq")
            .subtitle("Find a headphone model online and import its profile")
            .build();
        let autoeq_button = gtk::Button::builder()
            .label("Search…")
            .valign(gtk::Align::Center)
            .build();
        autoeq_row.add_suffix(&autoeq_button);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        list.append(&spectrum_row);
        list.append(&preamp);
        list.append(&values);
        // AutoEq measures headphones, so importing is for outputs.
        if !input {
            list.append(&autoeq_row);
            list.append(&import_row);
        }
        bands.add(&list);
        root.add(&bands);

        let empty = adw::StatusPage::builder()
            .icon_name(if input {
                "audio-input-microphone-symbolic"
            } else {
                "audio-headphones-symbolic"
            })
            .title(if input {
                "No microphone"
            } else {
                "No headphones or speakers"
            })
            .description("Plug one in and it shows up here.")
            .build();
        let stack = gtk::Stack::new();
        stack.add_child(&root);
        stack.add_child(&empty);

        let ui = Rc::new(Page {
            shared,
            input,
            toasts,
            root,
            empty,
            stack,
            device_row,
            device_on,
            preset_list,
            preset_name,
            preamp,
            bass,
            loudness,
            graph,
            spectrum_row,
            levels: Default::default(),
            tapped: Default::default(),
            last_frame: Cell::new(None),
            values,
            band_rows: Default::default(),
            effects,
            convolver,
            active: Cell::new(None),
            names: Default::default(),
            loading: Cell::new(false),
        });

        if let Some(c) = &ui.convolver {
            let weak = Rc::downgrade(&ui);
            c.connect_edit(move |change| {
                if let Some(ui) = weak.upgrade() {
                    ui.edit_profile(change);
                }
            });
        }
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
        preset_popover.connect_show(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.fill_presets();
            }
        });
        let weak = Rc::downgrade(&ui);
        let save = move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.save_preset();
        };
        let again = save.clone();
        preset_save.connect_clicked(move |_| save());
        ui.preset_name.connect_activate(move |_| again());
        let weak = Rc::downgrade(&ui);
        preset_import.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.import_preset_file();
        });
        let weak = Rc::downgrade(&ui);
        ui.preamp.connect_value_notify(move |row| {
            let Some(ui) = weak.upgrade() else { return };
            ui.edit_profile(|p| p.preamp = row.value());
        });
        let weak = Rc::downgrade(&ui);
        ui.bass.connect_value_changed(move |s| {
            let Some(ui) = weak.upgrade() else { return };
            ui.edit_profile(|p| p.bass_boost = Some(s.value()));
        });
        let weak = Rc::downgrade(&ui);
        ui.loudness.connect_value_changed(move |s| {
            let Some(ui) = weak.upgrade() else { return };
            ui.edit_profile(|p| p.loudness = Some(s.value()));
        });
        let weak = Rc::downgrade(&ui);
        studio_button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.apply_studio();
            }
        });
        for (i, effect) in ui.effects.iter().enumerate() {
            let weak = Rc::downgrade(&ui);
            effect.row.connect_enable_expansion_notify(move |row| {
                let Some(ui) = weak.upgrade() else { return };
                let on = row.enables_expansion();
                ui.edit_profile(|p| (ui.effects[i].switch)(p, on));
            });
            for (j, (spin, _)) in effect.params.iter().enumerate() {
                let weak = Rc::downgrade(&ui);
                spin.connect_value_notify(move |s| {
                    let Some(ui) = weak.upgrade() else { return };
                    let set = ui.effects[i].params[j].1.set;
                    ui.edit_profile(|p| set(p, s.value()));
                });
            }
        }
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
            let parent = ui.root.root().and_downcast::<gtk::Window>();
            dialog.open(parent.as_ref(), gtk::gio::Cancellable::NONE, move |file| {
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

        let weak = Rc::downgrade(&ui);
        autoeq_button.connect_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            let parent = ui.root.root().and_downcast::<gtk::Window>();
            let target = ui.clone();
            autoeq_ui::open(parent.as_ref(), move |preamp, bands, name| {
                target.edit_profile(|p| {
                    p.preamp = preamp;
                    p.bands = bands;
                });
                target.show_profile();
                target.toast(&format!("Imported {name}"));
            });
        });

        ui.connect_graph();
        ui
    }

    fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }

    /// The preset replaces the sound, so offer the way back.
    fn apply_studio(self: &Rc<Self>) {
        let Some(name) = self.selected() else { return };
        let before = self
            .shared
            .config()
            .devices
            .get(&name)
            .cloned()
            .unwrap_or_else(|| Profile {
                enabled: false,
                ..Profile::default()
            });
        self.edit_profile(Profile::studio);
        self.show_profile();
        let toast = adw::Toast::builder()
            .title("Studio sound applied")
            .button_label("Undo")
            .build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.shared.edit(|c| {
                c.devices.insert(name.clone(), before.clone());
            });
            ui.show_profile();
        });
        self.toasts.add_toast(toast);
    }

    /// Lists the saved presets: click a name to load it, with export and delete beside it.
    fn fill_presets(self: &Rc<Self>) {
        while let Some(child) = self.preset_list.first_child() {
            self.preset_list.remove(&child);
        }
        let names = preset::list();
        if names.is_empty() {
            let none = gtk::Label::new(Some("No presets saved yet"));
            none.add_css_class("dim-label");
            self.preset_list.append(&none);
        }
        for name in names {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            let load = gtk::Button::builder()
                .label(&name)
                .hexpand(true)
                .css_classes(["flat"])
                .tooltip_text("Load onto the selected device")
                .build();
            if let Some(label) = load.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            }
            let export = gtk::Button::builder()
                .icon_name("document-save-symbolic")
                .css_classes(["flat"])
                .tooltip_text("Export to a file")
                .build();
            let delete = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .css_classes(["flat"])
                .tooltip_text("Delete")
                .build();
            row.append(&load);
            row.append(&export);
            row.append(&delete);
            self.preset_list.append(&row);

            let (weak, n) = (Rc::downgrade(self), name.clone());
            load.connect_clicked(move |b| {
                let Some(ui) = weak.upgrade() else { return };
                if let Some(pop) = b.ancestor(gtk::Popover::static_type())
                    && let Some(pop) = pop.downcast_ref::<gtk::Popover>()
                {
                    pop.popdown();
                }
                ui.load_preset(&n);
            });
            let (weak, n) = (Rc::downgrade(self), name.clone());
            export.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.export_preset(&n);
                }
            });
            let (weak, n) = (Rc::downgrade(self), name);
            delete.connect_clicked(move |_| {
                // Rebuilding the list removes this very button, so do it later.
                let Some(ui) = weak.upgrade() else { return };
                match preset::delete(&n) {
                    Ok(()) => {
                        gtk::glib::idle_add_local_once(move || ui.fill_presets());
                    }
                    Err(e) => ui.toast(&format!("{e:#}")),
                }
            });
        }
    }

    fn save_preset(self: &Rc<Self>) {
        let Some(device) = self.selected() else {
            return;
        };
        let profile = self.shared.config().devices.get(&device).cloned();
        let Some(profile) = profile else {
            self.toast("Change something on this device first");
            return;
        };
        match preset::save(self.preset_name.text().as_str(), &profile) {
            Ok(name) => {
                self.preset_name.set_text("");
                self.toast(&format!("Saved preset {name}"));
                self.fill_presets();
            }
            Err(e) => self.toast(&format!("{e:#}")),
        }
    }

    /// Loads through `edit_profile`, so the sound changes live. The old sound can be restored.
    fn load_preset(self: &Rc<Self>, name: &str) {
        let Some(device) = self.selected() else {
            return;
        };
        let loaded = match preset::load(name) {
            Ok(p) => p,
            Err(e) => return self.toast(&format!("{e:#}")),
        };
        let before = self.shared.config().devices.get(&device).cloned();
        self.edit_profile(|p| preset::apply(&loaded, p));
        self.show_profile();
        let toast = adw::Toast::builder()
            .title(format!("Loaded preset {name}"))
            .button_label("Undo")
            .build();
        let weak = Rc::downgrade(self);
        toast.connect_button_clicked(move |_| {
            let Some(ui) = weak.upgrade() else { return };
            ui.shared.edit(|c| match &before {
                Some(p) => {
                    c.devices.insert(device.clone(), p.clone());
                }
                None => {
                    c.devices.remove(&device);
                }
            });
            ui.show_profile();
        });
        self.toasts.add_toast(toast);
    }

    fn export_preset(self: &Rc<Self>, name: &str) {
        let dialog = gtk::FileDialog::builder()
            .title("Export preset")
            .initial_name(format!("{name}.toml"))
            .build();
        let parent = self.root.root().and_downcast::<gtk::Window>();
        let (ui, name) = (self.clone(), name.to_string());
        dialog.save(parent.as_ref(), gtk::gio::Cancellable::NONE, move |file| {
            let Some(path) = file.ok().and_then(|f| f.path()) else {
                return;
            };
            match preset::export(&name, &path) {
                Ok(()) => ui.toast(&format!("Exported preset {name}")),
                Err(e) => ui.toast(&format!("Export failed: {e:#}")),
            }
        });
    }

    fn import_preset_file(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder()
            .title("Import preset file")
            .build();
        let parent = self.root.root().and_downcast::<gtk::Window>();
        let ui = self.clone();
        dialog.open(parent.as_ref(), gtk::gio::Cancellable::NONE, move |file| {
            let Some(path) = file.ok().and_then(|f| f.path()) else {
                return;
            };
            match preset::import(&path, None) {
                Ok(name) => {
                    ui.toast(&format!("Imported preset {name}"));
                    ui.fill_presets();
                }
                Err(e) => ui.toast(&format!("Import failed: {e:#}")),
            }
        });
    }

    /// The switch is on and the graph can be seen.
    fn spectrum_wanted(&self) -> bool {
        self.spectrum_row.is_active() && self.graph.is_mapped() && self.selected().is_some()
    }

    /// Points the capture at the selected device and takes in new frames.
    fn pump_spectrum(&self) {
        let audio = &self.shared.0.audio;
        let device = self.selected();
        if *self.tapped.borrow() != device {
            audio.analyze(self.input, device.clone());
            self.tapped.replace(device);
            self.levels.borrow_mut().clear();
            // Frames of the previous device may still be queued.
            audio.spectrum.try_iter().for_each(drop);
        }
        if let Some(frame) = audio.spectrum.try_iter().last() {
            self.levels.replace(frame.to_vec());
            self.last_frame.set(Some(Instant::now()));
        } else if self
            .last_frame
            .get()
            .is_some_and(|t| t.elapsed() > Duration::from_millis(300))
        {
            // No audio is playing: let the picture sink instead of freezing.
            let mut levels = self.levels.borrow_mut();
            levels
                .iter_mut()
                .for_each(|l| *l = (*l - 3.0).max(FLOOR_DB));
        }
        self.graph.queue_draw();
    }

    fn stop_spectrum(&self) {
        if self.tapped.take().is_some() {
            self.shared.0.audio.analyze(self.input, None);
            self.levels.borrow_mut().clear();
            self.last_frame.set(None);
            self.graph.queue_draw();
        }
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

    fn tone(&self) -> Vec<Band> {
        let config = self.shared.config();
        self.selected()
            .and_then(|n| config.devices.get(&n).map(|p| p.tone()))
            .unwrap_or_default()
            .into_iter()
            .map(|(_, b)| b)
            .collect()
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
            let tone = ui.tone();
            let levels = ui.levels.borrow();
            let spectrum = (!levels.is_empty()).then(|| graph::Spectrum {
                levels: &levels,
                label: if ui.input {
                    "Spectrum of the microphone signal"
                } else {
                    "Spectrum before EQ"
                },
                estimate: (!ui.input).then(|| ui.preamp.value()),
            });
            let view = graph::View {
                spectrum,
                bands: &bands,
                tone: &tone,
                active: ui.active.get(),
                on: ui.shared.config().enabled && ui.device_on.is_active(),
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

    fn refresh(self: &Rc<Self>) {
        let previous = self.selected();
        let entries: Vec<(String, String)> = self
            .shared
            .entries()
            .into_iter()
            .filter(|e| self.shared.is_input(&e.0) == self.input)
            .collect();
        // Start on a device that has been set up.
        let config = self.shared.config();
        let selected = previous
            .and_then(|p| entries.iter().position(|e| e.0 == p))
            .or_else(|| {
                entries
                    .iter()
                    .position(|e| config.devices.contains_key(&e.0))
            })
            .unwrap_or(0);
        self.loading.set(true);
        let titles: Vec<&str> = entries.iter().map(|e| e.1.as_str()).collect();
        self.names
            .replace(entries.iter().map(|e| e.0.clone()).collect());
        self.device_row
            .set_model(Some(&gtk::StringList::new(&titles)));
        self.device_row.set_selected(selected as u32);
        self.loading.set(false);
        if entries.is_empty() {
            self.stack.set_visible_child(&self.empty);
        } else {
            self.stack.set_visible_child(&self.root);
        }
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
        self.bass.set_value(profile.bass_boost.unwrap_or(0.0));
        self.loudness.set_value(profile.loudness.unwrap_or(0.0));
        if let Some(c) = &self.convolver {
            c.show(&profile);
        }
        for e in &self.effects {
            // Switching one on opens it; keep that to the user's own clicks.
            let open = e.row.is_expanded();
            e.row.set_enable_expansion((e.on)(&profile));
            e.row.set_expanded(open);
            for (spin, param) in &e.params {
                spin.set_value((param.get)(&profile));
            }
        }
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
