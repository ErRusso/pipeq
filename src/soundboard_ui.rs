//! The soundboard tab: one row per sound.

use crate::soundboard::{MAX_VOLUME, Sound, Soundboard};
use crate::state::Shared;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Name, file, and the keys text if the sound has a shortcut.
type Shown = (String, std::path::PathBuf, Option<String>);

pub struct Page {
    shared: Shared,
    toasts: adw::ToastOverlay,
    pub root: adw::PreferencesPage,
    to_mic: adw::SwitchRow,
    list: adw::PreferencesGroup,
    rows: RefCell<Vec<gtk::Widget>>,
    edit_keys: gtk::Button,
    /// What the rows show, apart from volume; they are rebuilt only when it
    /// changes, so that typing and dragging are not interrupted.
    shown: RefCell<Option<Vec<Shown>>>,
    /// Set while widgets are filled from the config, so that is not an edit.
    loading: Cell<bool>,
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    button
}

impl Page {
    pub fn new(shared: Shared, toasts: adw::ToastOverlay) -> Rc<Self> {
        let root = adw::PreferencesPage::new();
        let to_mic = adw::SwitchRow::builder()
            .title("Others hear the sounds")
            .subtitle("Mix them into apps that are recording your microphone")
            .build();
        let options = adw::PreferencesGroup::new();
        options.add(&to_mic);
        root.add(&options);

        let add = gtk::Button::builder()
            .label("Add sounds…")
            .css_classes(["flat"])
            .build();
        let stop = gtk::Button::builder()
            .label("Stop all")
            .css_classes(["flat"])
            .build();
        let edit_keys = gtk::Button::builder()
            .label("Edit shortcuts…")
            .css_classes(["flat"])
            .build();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.append(&edit_keys);
        buttons.append(&stop);
        buttons.append(&add);
        let list = adw::PreferencesGroup::builder()
            .title("Sounds")
            .header_suffix(&buttons)
            .build();
        root.add(&list);

        let page = Rc::new(Page {
            shared,
            toasts,
            root,
            to_mic,
            list,
            edit_keys,
            rows: Default::default(),
            shown: Default::default(),
            loading: Cell::new(false),
        });

        let weak = Rc::downgrade(&page);
        page.to_mic.connect_active_notify(move |row| {
            let Some(page) = weak.upgrade() else { return };
            if !page.loading.get() {
                let on = row.is_active();
                page.shared.edit(|c| c.soundboard.to_mic = on);
            }
        });
        let shared = page.shared.clone();
        page.edit_keys
            .connect_clicked(move |_| shared.configure_shortcuts());
        let shared = page.shared.clone();
        stop.connect_clicked(move |_| shared.stop_sounds());
        let weak = Rc::downgrade(&page);
        add.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.choose_files();
            }
        });
        page.refresh();
        page
    }

    pub fn refresh(self: &Rc<Self>) {
        let board = self.shared.config().soundboard;
        self.loading.set(true);
        self.to_mic.set_active(board.to_mic);
        self.loading.set(false);
        self.edit_keys.set_visible(
            self.shared.can_configure_shortcuts()
                && board.sounds.iter().any(|s| s.shortcut.is_some()),
        );
        let now: Vec<Shown> = board
            .sounds
            .iter()
            .map(|s| (s.name.clone(), s.path.clone(), self.keys_text(s)))
            .collect();
        if self.shown.borrow().as_ref() != Some(&now) {
            self.rebuild(&board);
            self.shown.replace(Some(now));
        }
    }

    fn keys_text(&self, sound: &Sound) -> Option<String> {
        let id = sound.shortcut.as_deref()?;
        Some(match self.shared.shortcut_keys(id) {
            Some(text) => readable(&text),
            None => "No key".into(),
        })
    }

    /// Rebuilds after an edit made by a row, once its handler has returned.
    fn refresh_later(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        gtk::glib::idle_add_local_once(move || {
            if let Some(page) = weak.upgrade() {
                page.refresh();
            }
        });
    }

    fn rebuild(self: &Rc<Self>, board: &Soundboard) {
        for row in self.rows.take() {
            self.list.remove(&row);
        }
        self.list.set_description(
            board
                .sounds
                .is_empty()
                .then_some("No sounds yet. Add WAV, FLAC, OGG or MP3 files."),
        );
        let rows = board
            .sounds
            .iter()
            .map(|s| {
                let row = self.row(s);
                self.list.add(&row);
                row.upcast()
            })
            .collect();
        self.rows.replace(rows);
    }

    /// Rows find their sound by name, which is unique and fixed for the row.
    fn row(self: &Rc<Self>, sound: &Sound) -> adw::EntryRow {
        let row = adw::EntryRow::builder()
            .title("Name")
            .text(&sound.name)
            .use_markup(false)
            .show_apply_button(true)
            .tooltip_text(sound.path.to_string_lossy())
            .build();

        let play = icon_button("media-playback-start-symbolic", "Play");
        let (weak, name) = (Rc::downgrade(self), sound.name.clone());
        play.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            if let Err(e) = page.shared.play(&name) {
                page.toast(&format!("{e:#}"));
            }
        });
        row.add_prefix(&play);

        let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, MAX_VOLUME, 5.0);
        volume.set_value(sound.volume);
        volume.set_size_request(160, -1);
        volume.set_valign(gtk::Align::Center);
        volume.set_tooltip_text(Some("Volume (%)"));
        volume.update_property(&[gtk::accessible::Property::Label("Volume")]);
        volume.add_mark(100.0, gtk::PositionType::Bottom, None);
        let (weak, name) = (Rc::downgrade(self), sound.name.clone());
        volume.connect_value_changed(move |scale| {
            let Some(page) = weak.upgrade() else { return };
            let v = scale.value().round();
            page.shared.edit(|c| {
                if let Some(s) = c.soundboard.sounds.iter_mut().find(|s| s.name == name) {
                    s.volume = v;
                }
            });
        });
        row.add_suffix(&volume);

        if self.shared.has_shortcuts() {
            if let Some(text) = self.keys_text(sound) {
                let label = gtk::Label::new(Some(&text));
                label.add_css_class("dim-label");
                row.add_suffix(&label);
            }
            let key = gtk::ToggleButton::builder()
                .icon_name("input-keyboard-symbolic")
                .tooltip_text("Global keyboard shortcut")
                .active(sound.shortcut.is_some())
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            key.update_property(&[gtk::accessible::Property::Label("Keyboard shortcut")]);
            let (weak, name) = (Rc::downgrade(self), sound.name.clone());
            key.connect_toggled(move |key| {
                let Some(page) = weak.upgrade() else { return };
                page.shared.set_shortcut(&name, key.is_active());
                page.refresh_later();
            });
            row.add_suffix(&key);
        }

        let remove = icon_button("user-trash-symbolic", "Remove from the soundboard");
        let (weak, name) = (Rc::downgrade(self), sound.name.clone());
        remove.connect_clicked(move |_| {
            let Some(page) = weak.upgrade() else { return };
            page.shared
                .edit(|c| c.soundboard.sounds.retain(|s| s.name != name));
            page.refresh_later();
        });
        row.add_suffix(&remove);

        let (weak, name) = (Rc::downgrade(self), sound.name.clone());
        row.connect_apply(move |row| {
            let Some(page) = weak.upgrade() else { return };
            let wanted = row.text().trim().to_string();
            if wanted.is_empty() || wanted == name {
                row.set_text(&name);
                return;
            }
            page.shared.edit(|c| {
                let free = c.soundboard.free_name(&wanted);
                if let Some(s) = c.soundboard.sounds.iter_mut().find(|s| s.name == name) {
                    s.name = free;
                }
            });
            page.refresh_later();
        });
        row
    }

    fn choose_files(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Sound files"));
        for suffix in ["wav", "flac", "ogg", "oga", "opus", "mp3", "aiff"] {
            filter.add_suffix(suffix);
        }
        let dialog = gtk::FileDialog::builder()
            .title("Add sounds")
            .default_filter(&filter)
            .build();
        let window = self.root.root().and_downcast::<gtk::Window>();
        let weak = Rc::downgrade(self);
        dialog.open_multiple(
            window.as_ref(),
            gtk::gio::Cancellable::NONE,
            move |result| {
                let Some(page) = weak.upgrade() else { return };
                let Ok(files) = result else { return };
                let paths: Vec<_> = files
                    .iter::<gtk::gio::File>()
                    .filter_map(|f| f.ok()?.path())
                    .collect();
                page.shared.edit(|c| {
                    for path in paths {
                        c.soundboard.add(path, None);
                    }
                });
                page.refresh();
            },
        );
    }

    fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }
}

/// GNOME writes keys as `Press <Control><Alt>1`; show them as `Ctrl+Alt+1`.
/// Other text is left as it is.
fn readable(text: &str) -> String {
    text.split(' ')
        .map(|word| match gtk::accelerator_parse(word) {
            Some((key, mods)) if word.starts_with('<') => {
                gtk::accelerator_get_label(key, mods).to_string()
            }
            _ => word.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}
