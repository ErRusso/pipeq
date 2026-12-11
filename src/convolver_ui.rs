//! The "Room correction" group of an output page: a switch, the impulse
//! response file and its level. Files are checked on a worker thread (see
//! `convolver`), so choosing one never blocks the window.

use crate::config::Profile;
use crate::convolver::{self, Convolver, Status};
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Edit = Rc<dyn Fn(Box<dyn FnOnce(&mut Profile)>)>;

pub struct Row {
    pub group: adw::PreferencesGroup,
    expander: adw::ExpanderRow,
    file: adw::ActionRow,
    gain: adw::SpinRow,
    /// Set while widgets are filled from the config, so that is not an edit.
    loading: Cell<bool>,
    edit: RefCell<Option<Edit>>,
}

impl Row {
    pub fn new() -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title("Room correction")
            .description("Convolve the sound with an impulse response (WAV) to correct a room or simulate speakers.")
            .build();
        let expander = adw::ExpanderRow::builder()
            .title("Impulse response")
            .subtitle("Off")
            .show_enable_switch(true)
            .enable_expansion(false)
            .build();
        let file = adw::ActionRow::builder()
            .title("File")
            .subtitle("No file chosen")
            .subtitle_lines(3)
            .build();
        let choose = gtk::Button::builder()
            .label("Choose…")
            .valign(gtk::Align::Center)
            .build();
        file.add_suffix(&choose);
        let gain = adw::SpinRow::with_range(-24.0, 20.0, 0.5);
        gain.set_title("Gain (dB)");
        gain.set_subtitle("Lower it if the result clips");
        gain.set_digits(1);
        expander.add_row(&file);
        expander.add_row(&gain);
        group.add(&expander);

        let row = Rc::new(Self {
            group,
            expander,
            file,
            gain,
            loading: Cell::new(false),
            edit: RefCell::new(None),
        });

        let weak = Rc::downgrade(&row);
        row.expander.connect_enable_expansion_notify(move |e| {
            let Some(row) = weak.upgrade() else { return };
            let on = e.enables_expansion();
            row.change(move |p| {
                p.convolver = on.then(|| p.convolver.take().unwrap_or_default());
            });
        });
        let weak = Rc::downgrade(&row);
        row.gain.connect_value_notify(move |s| {
            let Some(row) = weak.upgrade() else { return };
            let value = s.value();
            row.change(move |p| p.convolver.iter_mut().for_each(|c| c.gain = value));
        });
        let weak = Rc::downgrade(&row);
        choose.connect_clicked(move |button| {
            let Some(row) = weak.upgrade() else { return };
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("WAV files"));
            filter.add_suffix("wav");
            filter.add_mime_type("audio/x-wav");
            filter.add_mime_type("audio/wav");
            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let dialog = gtk::FileDialog::builder()
                .title("Choose an impulse response")
                .filters(&filters)
                .build();
            let parent = button.root().and_downcast::<gtk::Window>();
            dialog.open(parent.as_ref(), gtk::gio::Cancellable::NONE, move |file| {
                let Some(path) = file.ok().and_then(|f| f.path()) else {
                    return;
                };
                convolver::recheck(&path);
                let shown = Convolver {
                    path: path.clone(),
                    gain: row.gain.value(),
                };
                row.change(move |p| {
                    let c = p.convolver.get_or_insert_with(Convolver::default);
                    c.path = path;
                });
                // Choosing a file switches the convolver on; that is not a second edit.
                row.loading.set(true);
                row.expander.set_enable_expansion(true);
                row.update(&shown);
                row.loading.set(false);
            });
        });
        row
    }

    /// Where an edit goes: the page sends it to the profile of the selected device.
    pub fn connect_edit(&self, edit: impl Fn(Box<dyn FnOnce(&mut Profile)>) + 'static) {
        self.edit.replace(Some(Rc::new(edit)));
    }

    fn change(&self, change: impl FnOnce(&mut Profile) + 'static) {
        if self.loading.get() {
            return;
        }
        let edit = self.edit.borrow().clone();
        if let Some(edit) = edit {
            edit(Box::new(change));
        }
    }

    /// Fills the widgets from a profile.
    pub fn show(&self, profile: &Profile) {
        self.loading.set(true);
        let c = profile.convolver.clone();
        self.expander.set_enable_expansion(c.is_some());
        self.gain.set_value(c.as_ref().map_or(0.0, |c| c.gain));
        self.update(&c.unwrap_or_default());
        self.loading.set(false);
    }

    fn update(&self, c: &Convolver) {
        let on = self.expander.enables_expansion();
        let (text, bad) = if c.path.as_os_str().is_empty() {
            ("No file chosen".to_string(), false)
        } else {
            let name = c
                .path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            match convolver::status(&c.path) {
                Status::Checking => (format!("{name}\nChecking…"), false),
                Status::Ready(info) => (format!("{name}\n{}", info.describe()), false),
                Status::Invalid(e) => (format!("{name}\nNot applied: {e}"), true),
            }
        };
        self.file.set_subtitle(&glib_escape(&text));
        self.file.set_tooltip_text(
            (!c.path.as_os_str().is_empty())
                .then(|| c.path.to_string_lossy().into_owned())
                .as_deref(),
        );
        if bad {
            self.file.add_css_class("error");
        } else {
            self.file.remove_css_class("error");
        }
        self.expander.set_subtitle(if !on {
            "Off"
        } else if bad {
            "Not applied"
        } else {
            "On"
        });
    }
}

/// Subtitles are Pango markup.
fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}
