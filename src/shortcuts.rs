//! Global keyboard shortcuts through the XDG GlobalShortcuts portal, so they
//! work on Wayland while another app has focus. The desktop owns the keys: it
//! asks the user for them and remembers them by shortcut id.
//!
//! A portal session can be bound only once, so every change of the list closes
//! the session and binds a new one. Ids the desktop already knows keep their
//! keys without a dialog.

use gtk::glib::variant::ToVariant;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const BUS: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL: &str = "org.freedesktop.portal.GlobalShortcuts";
const TIMEOUT_MS: i32 = 3000;
/// At login the portal may still be starting.
const START_TIMEOUT_MS: i32 = 10_000;

/// `(id, description)` of one shortcut.
pub type Binding = (String, String);
/// Handles one of the portal's signals.
type Handler = fn(&Portal, &glib::Variant, &dyn Fn(&str));
/// The `a(sa{sv})` of the portal.
type List = Vec<(String, HashMap<String, glib::Variant>)>;

#[derive(Default)]
struct State {
    wanted: Vec<Binding>,
    /// The list of the current or last bind.
    sent: Vec<Binding>,
    busy: bool,
    session: Option<String>,
    /// Id to the desktop's text for its keys.
    keys: HashMap<String, String>,
    /// Ids the user added that no bind has accepted yet.
    fresh: HashSet<String>,
    rejected: Vec<String>,
    changed: bool,
    requests: u32,
}

struct Portal {
    /// Not the shared connection: the app ID has to be registered before any
    /// other portal call, and GTK has made some on that one.
    bus: gio::DBusConnection,
    version: u32,
    state: RefCell<State>,
}

pub struct Shortcuts {
    portal: Rc<Portal>,
    _signals: [gio::SignalSubscription; 2],
}

fn options(entries: &[(&str, &str)]) -> HashMap<String, glib::Variant> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), glib::Variant::from(*v)))
        .collect()
}

fn triggers(list: List) -> HashMap<String, String> {
    list.into_iter()
        .filter_map(|(id, info)| {
            let text = info.get("trigger_description")?.get::<String>()?;
            (!text.is_empty()).then_some((id, text))
        })
        .collect()
}

impl Portal {
    /// A call whose answer comes as a `Response` signal on a request object.
    fn request(
        self: &Rc<Self>,
        method: &str,
        args: impl FnOnce(HashMap<String, glib::Variant>) -> glib::Variant,
        done: impl FnOnce(&Rc<Self>, Option<HashMap<String, glib::Variant>>) + 'static,
    ) {
        let token = {
            let mut state = self.state.borrow_mut();
            state.requests += 1;
            format!("pipeq{}", state.requests)
        };
        let sender = self.bus.unique_name().unwrap_or_default();
        let sender = sender.trim_start_matches(':').replace('.', "_");
        let path = format!("{PATH}/request/{sender}/{token}");
        // Subscribed before the call, or the answer could be missed.
        let done = Rc::new(RefCell::new(Some(done)));
        let subscription: Rc<RefCell<Option<gio::SignalSubscription>>> = Rc::default();
        let finish = {
            let (portal, subscription) = (Rc::downgrade(self), subscription.clone());
            Rc::new(move |results| {
                let done = done.borrow_mut().take();
                subscription.take();
                if let (Some(done), Some(portal)) = (done, portal.upgrade()) {
                    done(&portal, results);
                }
            })
        };
        let on_response = finish.clone();
        subscription.replace(Some(self.bus.subscribe_to_signal(
            Some(BUS),
            Some("org.freedesktop.portal.Request"),
            Some("Response"),
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                type Response = (u32, HashMap<String, glib::Variant>);
                let results = signal.parameters.get::<Response>();
                on_response(results.and_then(|(code, r)| (code == 0).then_some(r)));
            },
        )));
        let method_name = method.to_string();
        self.bus.call(
            Some(BUS),
            PATH,
            PORTAL,
            method,
            Some(&args(options(&[("handle_token", &token)]))),
            None,
            gio::DBusCallFlags::NONE,
            TIMEOUT_MS,
            gio::Cancellable::NONE,
            move |reply| {
                if let Err(e) = reply {
                    eprintln!("pipeq: shortcuts: {method_name}: {e}");
                    finish(None);
                }
            },
        );
    }

    fn call(&self, path: &str, interface: &str, method: &str, args: Option<&glib::Variant>) {
        let name = method.to_string();
        self.bus.call(
            Some(BUS),
            path,
            interface,
            method,
            args,
            None,
            gio::DBusCallFlags::NONE,
            TIMEOUT_MS,
            gio::Cancellable::NONE,
            move |reply| {
                if let Err(e) = reply {
                    eprintln!("pipeq: shortcuts: {name}: {e}");
                }
            },
        );
    }

    /// Binds `wanted` in a new session, unless a bind is under way.
    fn bind(self: &Rc<Self>) {
        let old = {
            let mut state = self.state.borrow_mut();
            if state.busy || state.wanted == state.sent {
                return;
            }
            state.sent = state.wanted.clone();
            state.busy = !state.sent.is_empty();
            state.keys.clear();
            state.changed = true;
            state.session.take()
        };
        if let Some(session) = old {
            self.call(&session, "org.freedesktop.portal.Session", "Close", None);
        }
        if !self.state.borrow().busy {
            return;
        }
        let token = format!("pipeq{}", self.state.borrow().requests);
        self.request(
            "CreateSession",
            move |mut o| {
                o.extend(options(&[("session_handle_token", &token)]));
                (o,).to_variant()
            },
            |portal, results| {
                let session = results
                    .and_then(|r| r.get("session_handle")?.get::<String>())
                    .and_then(|s| glib::variant::ObjectPath::try_from(s).ok());
                match session {
                    Some(session) => portal.bind_session(session),
                    None => portal.bound(None),
                }
            },
        );
    }

    fn bind_session(self: &Rc<Self>, session: glib::variant::ObjectPath) {
        self.state.borrow_mut().session = Some(session.as_str().to_string());
        let list: List = self
            .state
            .borrow()
            .sent
            .iter()
            .map(|(id, text)| (id.clone(), options(&[("description", text)])))
            .collect();
        self.request(
            "BindShortcuts",
            move |o| (session, list, "", o).to_variant(),
            |portal, results| {
                let keys = results.map(|r| {
                    let list = r.get("shortcuts").and_then(|v| v.get::<List>());
                    triggers(list.unwrap_or_default())
                });
                portal.bound(keys);
            },
        );
    }

    /// The end of a bind; `None` if it failed or the user cancelled.
    fn bound(self: &Rc<Self>, keys: Option<HashMap<String, String>>) {
        {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            state.busy = false;
            state.changed = true;
            let ok = keys.is_some();
            for (id, _) in &state.sent {
                if state.fresh.remove(id) && !ok {
                    state.rejected.push(id.clone());
                }
            }
            state.keys = keys.unwrap_or_default();
        }
        // The list may have changed while the dialog was open.
        self.bind();
    }
}

impl Shortcuts {
    /// `None` if the desktop has no global shortcuts portal. `activated` gets
    /// the id of each shortcut pressed.
    pub fn new(app_id: &str, activated: impl Fn(&str) + 'static) -> Option<Self> {
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        let address =
            gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE)
                .ok()?;
        let bus =
            gio::DBusConnection::for_address_sync(&address, flags, None, gio::Cancellable::NONE)
                .ok()?;
        let call = |interface: &str, method: &str, args: glib::Variant| {
            bus.call_sync(
                Some(BUS),
                PATH,
                interface,
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                START_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
        };
        // Without an app ID the desktop refuses the shortcuts. This fails in a
        // sandbox, which has an ID already, and on older portals.
        let _ = call(
            "org.freedesktop.host.portal.Registry",
            "Register",
            (app_id, options(&[])).to_variant(),
        );
        let version = call(
            "org.freedesktop.DBus.Properties",
            "Get",
            (PORTAL, "version").to_variant(),
        )
        .map_err(|e| eprintln!("pipeq: no global shortcuts: {e}"))
        .ok()?
        .child_value(0)
        .as_variant()?
        .get::<u32>()?;

        let portal = Rc::new(Portal {
            bus,
            version,
            state: Default::default(),
        });
        let subscribe = |member: &str, handle: Handler, activated: Rc<dyn Fn(&str)>| {
            let weak = Rc::downgrade(&portal);
            portal.bus.subscribe_to_signal(
                Some(BUS),
                Some(PORTAL),
                Some(member),
                Some(PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    if let Some(portal) = weak.upgrade() {
                        handle(&portal, signal.parameters, &*activated);
                    }
                },
            )
        };
        let activated: Rc<dyn Fn(&str)> = Rc::new(activated);
        let signals = [
            subscribe(
                "Activated",
                |portal, args, activated| {
                    let session = args.child_value(0);
                    if session.str() == portal.state.borrow().session.as_deref()
                        && let Some(id) = args.child_value(1).str()
                    {
                        activated(id);
                    }
                },
                activated.clone(),
            ),
            subscribe(
                "ShortcutsChanged",
                |portal, args, _| {
                    let mut state = portal.state.borrow_mut();
                    if args.child_value(0).str() == state.session.as_deref()
                        && let Some(list) = args.child_value(1).get::<List>()
                    {
                        state.keys = triggers(list);
                        state.changed = true;
                    }
                },
                activated,
            ),
        ];
        Some(Shortcuts {
            portal,
            _signals: signals,
        })
    }

    /// The shortcuts there should be. Cheap when nothing changed.
    pub fn set(&self, wanted: Vec<Binding>) {
        self.portal.state.borrow_mut().wanted = wanted;
        self.portal.bind();
    }

    /// Marks an id as just added, to report it if the user cancels.
    pub fn added(&self, id: &str) {
        self.portal.state.borrow_mut().fresh.insert(id.into());
    }

    /// Added ids the user or the desktop turned down.
    pub fn take_rejected(&self) -> Vec<String> {
        std::mem::take(&mut self.portal.state.borrow_mut().rejected)
    }

    pub fn take_changed(&self) -> bool {
        std::mem::take(&mut self.portal.state.borrow_mut().changed)
    }

    pub fn keys(&self, id: &str) -> Option<String> {
        self.portal.state.borrow().keys.get(id).cloned()
    }

    /// Whether the desktop can show its editor for the keys.
    pub fn can_configure(&self) -> bool {
        self.portal.version >= 2
    }

    pub fn configure(&self) {
        let session = self.portal.state.borrow().session.clone();
        let Some(session) = session.and_then(|s| glib::variant::ObjectPath::try_from(s).ok())
        else {
            return;
        };
        let args = (session, "", options(&[])).to_variant();
        self.portal
            .call(PATH, PORTAL, "ConfigureShortcuts", Some(&args));
    }
}
