//! The "Search AutoEq" dialog. Network work runs on worker threads; the GTK
//! thread only polls for their results.

use crate::autoeq::{self, Entry};
use crate::config::Band;
use crate::import;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

const MAX_RESULTS: usize = 50;

/// Runs `work` on a thread and `done` on the GTK thread with its result.
fn background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    let mut done = Some(done);
    glib::timeout_add_local(Duration::from_millis(50), move || match rx.try_recv() {
        Ok(value) => {
            if let Some(done) = done.take() {
                done(value);
            }
            glib::ControlFlow::Break
        }
        Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(TryRecvError::Disconnected) => glib::ControlFlow::Break,
    });
}

type Pick = Box<dyn Fn(f64, Vec<Band>, &str)>;

struct Dialog {
    window: adw::Window,
    search: gtk::SearchEntry,
    status: gtk::Label,
    list: gtk::ListBox,
    /// All profiles; empty until the index is loaded.
    entries: RefCell<Vec<Entry>>,
    /// What the list rows show, in order.
    shown: RefCell<Vec<Entry>>,
    /// A download is running.
    busy: Cell<bool>,
    on_pick: Pick,
}

/// Opens the dialog. `on_pick` gets the preamp, bands and name of the profile
/// the user chose.
pub fn open(parent: Option<&gtk::Window>, on_pick: impl Fn(f64, Vec<Band>, &str) + 'static) {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Headphone model, for example HD 600")
        .build();
    let status = gtk::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label"])
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    body.append(&search);
    body.append(&status);
    body.append(&scroll);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&body));
    let window = adw::Window::builder()
        .title("Search AutoEq")
        .modal(true)
        .default_width(480)
        .default_height(560)
        .content(&view)
        .build();
    window.set_transient_for(parent);

    let dialog = Rc::new(Dialog {
        window,
        search,
        status,
        list,
        entries: Default::default(),
        shown: Default::default(),
        busy: Cell::new(false),
        on_pick: Box::new(on_pick),
    });
    dialog.status.set_label("Loading the AutoEq index…");

    let d = dialog.clone();
    dialog.search.connect_search_changed(move |_| d.refill());
    let d = dialog.clone();
    dialog.list.connect_row_activated(move |_, row| {
        let entry = usize::try_from(row.index())
            .ok()
            .and_then(|i| d.shown.borrow().get(i).cloned());
        if let Some(entry) = entry {
            d.pick(entry);
        }
    });

    dialog.window.present();
    dialog.search.grab_focus();
    let d = dialog.clone();
    background(autoeq::index, move |result| match result {
        Ok(entries) => {
            d.entries.replace(entries);
            d.refill();
        }
        Err(e) => d.status.set_label(&format!("{e:#}. Check the connection.")),
    });
}

impl Dialog {
    fn refill(&self) {
        while let Some(row) = self.list.first_child() {
            self.list.remove(&row);
        }
        let query = self.search.text();
        let entries = self.entries.borrow();
        if entries.is_empty() {
            return; // the index is still loading, or failed: keep that message
        }
        let hits: Vec<Entry> = autoeq::search(&entries, &query, MAX_RESULTS)
            .into_iter()
            .cloned()
            .collect();
        for hit in &hits {
            let row = adw::ActionRow::builder()
                .title(&hit.name)
                .subtitle(&hit.source)
                .use_markup(false)
                .activatable(true)
                .build();
            self.list.append(&row);
        }
        self.status.set_label(&if query.trim().is_empty() {
            format!("{} profiles. Type a model name.", entries.len())
        } else if hits.is_empty() {
            "No profile matches. Try fewer words.".to_string()
        } else if hits.len() == MAX_RESULTS {
            format!("First {MAX_RESULTS} matches. Type more to narrow them.")
        } else {
            "Choose a profile to import it.".to_string()
        });
        self.shown.replace(hits);
    }

    fn pick(self: &Rc<Self>, entry: Entry) {
        if self.busy.replace(true) {
            return;
        }
        self.list.set_sensitive(false);
        self.status
            .set_label(&format!("Downloading {}…", entry.name));
        let d = self.clone();
        let name = entry.name.clone();
        background(
            move || autoeq::profile(&entry).and_then(|text| import::parse(&text)),
            move |result| {
                d.busy.set(false);
                d.list.set_sensitive(true);
                match result {
                    Ok((preamp, bands)) => {
                        (d.on_pick)(preamp, bands, &name);
                        d.window.close();
                    }
                    Err(e) => d.status.set_label(&format!("{e:#}")),
                }
            },
        );
    }
}
