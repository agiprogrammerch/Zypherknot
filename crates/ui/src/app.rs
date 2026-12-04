//! Application shell: the `Shared` model the pages talk to, and the daemon
//! bridge (background socket calls so the UI never blocks).
//!
//! Every UI action is exactly one daemon call followed by a refresh; the pages
//! themselves hold no state. That keeps the memory flat (docs/MEMORY_BUDGET.md):
//! one process, one 2-second poll, no per-action threads of its own.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gio::prelude::FileExt;
use gtk::prelude::*;
use libadwaita as adw;
use serde_json::{json, Value};

use crate::pages::Page;
use zk_core::client;

thread_local! {
    /// The one live [`Shared`] (pages' callbacks reach it through [`shared`]).
    static CURRENT: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

/// The shared state, for callbacks built outside a `Shared` method.
pub fn shared() -> Rc<Shared> {
    CURRENT
        .with(|current| current.borrow().clone())
        .expect("Shared::new() must run first")
}

/// Builds the pairing card whenever a fresh offer arrives.
type PairCardBuilder = Rc<dyn Fn(&Value)>;

/// Shared UI state: bound pages + daemon access + refresh plumbing.
pub struct Shared {
    /// Page containers by name (their slots are rebuilt on refresh).
    pages: Rc<RefCell<HashMap<String, Page>>>,
    /// The page stack (for tile-driven page switches).
    stack: Rc<RefCell<Option<gtk::Stack>>>,
    /// The toast overlay (action feedback).
    toasts: Rc<RefCell<Option<adw::ToastOverlay>>>,
    /// The main window (parent for the file chooser).
    window: Rc<RefCell<Option<gtk::Window>>>,
    /// Theme choice ("auto", "light", "dark") — the header can change it.
    theme: Rc<RefCell<String>>,
    /// The header's theme label (kept in sync with the choice).
    theme_label: Rc<RefCell<Option<gtk::Label>>>,
    /// The header's daemon badge ("● Running" / "● Stopped").
    daemon_label: Rc<RefCell<Option<gtk::Label>>>,
    /// Whether the last daemon call answered.
    daemon_running: Rc<Cell<bool>>,
    /// The last `status` response (the badge's detail toast).
    last_status: Rc<RefCell<Option<Value>>>,
    /// Builds the pairing card whenever a fresh offer arrives.
    pair_card: Rc<RefCell<Option<PairCardBuilder>>>,
    /// (page, source) pairs with a request in flight, so a daemon that hangs
    /// cannot pile up one blocked thread per slot per tick. Main-thread only.
    in_flight: Rc<RefCell<std::collections::HashSet<(String, &'static str)>>>,
}

impl Shared {
    /// New shared state (no process-wide handle yet — call [`Self::install`]).
    pub fn new() -> Self {
        Self {
            pages: Rc::new(RefCell::new(HashMap::new())),
            stack: Rc::new(RefCell::new(None)),
            toasts: Rc::new(RefCell::new(None)),
            window: Rc::new(RefCell::new(None)),
            theme: Rc::new(RefCell::new(
                std::env::var("ZYPHERKNOT_THEME").unwrap_or_else(|_| "auto".into()),
            )),
            theme_label: Rc::new(RefCell::new(None)),
            daemon_label: Rc::new(RefCell::new(None)),
            daemon_running: Rc::new(Cell::new(false)),
            last_status: Rc::new(RefCell::new(None)),
            pair_card: Rc::new(RefCell::new(None)),
            in_flight: Rc::new(RefCell::new(std::collections::HashSet::new())),
        }
    }

    /// Install the process-wide handle so page callbacks can reach the state.
    pub fn install(shared: Rc<Shared>) {
        CURRENT.with(|current| *current.borrow_mut() = Some(shared));
    }

    /// Register a built page.
    pub fn bind_page(&self, name: &str, page: Page) {
        self.pages.borrow_mut().insert(name.to_string(), page);
    }

    /// Remember the page stack (tiles switch pages).
    pub fn set_stack(&self, stack: &gtk::Stack) {
        *self.stack.borrow_mut() = Some(stack.clone());
    }

    /// Remember the toast overlay (action feedback).
    pub fn set_toast_overlay(&self, overlay: &adw::ToastOverlay) {
        *self.toasts.borrow_mut() = Some(overlay.clone());
    }

    /// Remember the main window (parent for the file chooser).
    pub fn set_window(&self, window: &gtk::Window) {
        *self.window.borrow_mut() = Some(window.clone());
    }

    /// Remember the header's theme label.
    pub fn set_theme_label(&self, label: &gtk::Label) {
        *self.theme_label.borrow_mut() = Some(label.clone());
    }

    /// Remember the header's daemon badge.
    pub fn set_daemon_label(&self, label: &gtk::Label) {
        *self.daemon_label.borrow_mut() = Some(label.clone());
        self.paint_daemon_label();
    }

    /// Install the pairing-card builder (the Devices page shows the QR).
    pub fn set_pair_card<F: Fn(&Value) + 'static>(&self, build: F) {
        *self.pair_card.borrow_mut() = Some(Rc::new(build));
    }

    /// Show a page by stack name ("devices", "media", ...).
    pub fn show_page(&self, name: &str) {
        if let Some(stack) = self.stack.borrow().as_ref() {
            stack.set_visible_child_name(name);
        }
    }

    /// Show a short message.
    pub fn toast(&self, message: &str) {
        if let Some(overlay) = self.toasts.borrow().as_ref() {
            overlay.add_toast(adw::Toast::new(message));
        }
    }

    // --- theme ---------------------------------------------------------------

    /// Theme choice.
    pub fn theme(&self) -> String {
        self.theme.borrow().clone()
    }

    /// Human label for the theme choice (settings rows, about text).
    pub fn theme_label(&self) -> &'static str {
        Self::theme_label_of(&self.theme.borrow())
    }

    /// Human label for a theme choice.
    fn theme_label_of(theme: &str) -> &'static str {
        match theme {
            "light" => "Light",
            "dark" => "Dark",
            _ => "Auto (system)",
        }
    }

    /// Choose the theme. The client is always light (the canvas and ink are
    /// drawn for it), so this records the wish and reports it honestly rather
    /// than pretending a dark scheme could work.
    pub fn set_theme(&self, theme: &str) {
        *self.theme.borrow_mut() = theme.to_string();
        let style_manager = adw::StyleManager::default();
        // Always light: the design language is drawn for the light canvas.
        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
        if let Some(label) = self.theme_label.borrow().as_ref() {
            label.set_text("Light");
        }
        self.toast("Zypherknot runs in light, on every system");
    }

    // --- daemon badge --------------------------------------------------------

    /// Record a daemon response (every poll and every action reports here).
    fn note_daemon(&self, response: &Value) {
        let ok = response.get("ok") == Some(&Value::Bool(true));
        self.daemon_running.set(ok);
        if response.get("listen_port").is_some() {
            *self.last_status.borrow_mut() = Some(response.clone());
        }
        self.paint_daemon_label();
    }

    /// Paint the badge from the last known state.
    fn paint_daemon_label(&self) {
        if let Some(label) = self.daemon_label.borrow().as_ref() {
            let running = self.daemon_running.get();
            label.set_text(if running { "●  Running" } else { "●  Stopped" });
            label.remove_css_class("pill-on");
            label.remove_css_class("pill-off");
            label.add_css_class(if running { "pill-on" } else { "pill-off" });
        }
    }

    /// Detail line for the badge's toast.
    pub fn daemon_details(&self) -> String {
        match self.last_status.borrow().as_ref() {
            Some(status) => format!(
                "zkd {} · protocol {} · port {} · session {}",
                status["version"].as_str().unwrap_or("?"),
                status["protocol"].as_u64().unwrap_or(0),
                status["listen_port"].as_u64().unwrap_or(0),
                status["session"].as_str().unwrap_or("?"),
            ),
            None => "zkd is not running — start it with: systemctl --user start zypherknotd".into(),
        }
    }

    /// Refresh every page slot from the daemon.
    ///
    /// A slot with a request still in flight is skipped: the UDS client allows a
    /// 5 s read timeout (`crates/core/src/client.rs`), so a daemon that stops
    /// answering would otherwise have every tick fire a fresh request per slot
    /// and churn a blocked thread each until it recovered.
    pub fn refresh(&self) {
        for (name, page) in self.pages.borrow().iter() {
            for slot in &page.slots {
                let key = (name.clone(), slot.source);
                if !self.in_flight.borrow_mut().insert(key.clone()) {
                    continue; // this slot is still waiting on the daemon
                }
                let page_name = name.clone();
                let source = slot.source;
                let target = slot.target.clone();
                let in_flight = self.in_flight.clone();
                fetch(request_for(source), move |response| {
                    in_flight.borrow_mut().remove(&(page_name.clone(), source));
                    shared().note_daemon(&response);
                    crate::pages::render(&page_name, source, &target, &response);
                });
            }
        }
    }

    // --- actions (each is one daemon call) ---------------------------------

    /// Send clipboard text to paired devices.
    pub fn send_clipboard(&self, text: &str) {
        self.act(json!({"cmd": "clip", "action": "set", "text": text}));
    }

    /// Offer a host file to a device ("" = every paired device).
    pub fn send_file(&self, fingerprint: &str) {
        let window = self.window.borrow().clone();
        let fingerprint = fingerprint.to_string();
        let dialog = gtk::FileDialog::new();
        let Some(window) = window else {
            self.toast("Open the window first");
            return;
        };
        dialog.open(Some(&window), None::<&gio::Cancellable>, move |result| {
            match result {
                Ok(file) => {
                    let Some(path) = file.path() else {
                        return;
                    };
                    let Some(shared) = CURRENT.with(|c| c.borrow().clone()) else {
                        return;
                    };
                    shared.act(json!({"cmd": "send", "path": path.to_string_lossy(),
                                      "fingerprint": fingerprint}));
                }
                Err(error) => {
                    if let Some(shared) = CURRENT.with(|c| c.borrow().clone()) {
                        shared.toast(&format!("No file chosen ({error})"));
                    }
                }
            }
        });
    }

    /// Start a pairing offer: the daemon answers with the code + QR payload,
    /// and the Devices page renders the QR card from it.
    pub fn offer(&self) {
        fetch(json!({"cmd": "offer"}), |response| {
            let me = shared();
            me.note_daemon(&response);
            if response.get("ok") == Some(&Value::Bool(true)) {
                let code = response["code"].as_str().unwrap_or("?");
                me.toast(&format!("Pairing code {code} — scan it with the phone app"));
                if let Some(build) = me.pair_card.borrow().as_ref().cloned() {
                    build(&response);
                }
            } else {
                me.toast("Could not start pairing");
            }
        });
    }

    /// Offer a pairing link and put it on the host clipboard (the "link"
    /// header button): the same URI the QR encodes, for people who would
    /// rather paste than scan.
    pub fn copy_pairing_link(&self) {
        fetch(json!({"cmd": "offer"}), |response| {
            let me = shared();
            me.note_daemon(&response);
            match response["uri"].as_str() {
                Some(uri) if response.get("ok") == Some(&Value::Bool(true)) => {
                    me.act(json!({"cmd": "clip", "action": "set", "text": uri}));
                    me.toast("Pairing link copied to this PC's clipboard");
                }
                _ => me.toast("Could not mint a pairing link"),
            }
        });
    }

    /// Approve a pending pairing.
    pub fn approve(&self, fingerprint: &str) {
        self.act(json!({"cmd": "approve", "fp": fingerprint}));
    }

    /// Reject a pending pairing.
    pub fn reject(&self, fingerprint: &str) {
        self.act(json!({"cmd": "reject", "fp": fingerprint}));
    }

    /// Revoke a paired device.
    pub fn revoke(&self, fingerprint: &str) {
        self.act(json!({"cmd": "revoke", "fp": fingerprint}));
    }

    /// Media transport command ("play-pause", "next", "previous", "stop").
    pub fn media(&self, action: &str) {
        self.act(json!({"cmd": "media", "action": action}));
    }

    /// Set the host output volume (percent).
    pub fn volume(&self, percent: i64) {
        self.act(json!({"cmd": "volume", "percent": percent}));
    }

    /// Virtual second screen: "create" or "destroy".
    pub fn vdisplay(&self, action: &str) {
        self.act(json!({"cmd": "vdisplay", "action": action}));
    }

    /// Beep on this PC (a phone can ask for this to find it).
    pub fn ring(&self) {
        self.act(json!({"cmd": "ring", "seconds": 3}));
    }

    /// Post a desktop notification through zkd.
    pub fn notify(&self, title: &str, body: &str) {
        self.act(json!({"cmd": "notify", "title": title, "body": body}));
    }

    /// What this PC can do (the keyboard icon's toast).
    pub fn show_capabilities(&self) {
        fetch(json!({"cmd": "caps"}), |response| {
            let me = shared();
            me.note_daemon(&response);
            if response.get("ok") != Some(&Value::Bool(true)) {
                me.toast("zkd is not running — cannot read capabilities");
                return;
            }
            let platform = response["platform"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let session = response["session"].as_str().unwrap_or("?");
            me.toast(&format!("{session} · {platform}"));
        });
    }

    /// One daemon call, then refresh the pages.
    fn act(&self, request: Value) {
        call_async(request);
        self.refresh();
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

/// Daemon request for a slot source.
fn request_for(source: &str) -> Value {
    match source {
        "status" => json!({"cmd": "status"}),
        "pending" => json!({"cmd": "pending"}),
        "players" => json!({"cmd": "players"}),
        "clip" => json!({"cmd": "clip", "action": "history"}),
        "transfers" => json!({"cmd": "transfers"}),
        "battery" => json!({"cmd": "battery"}),
        "caps" => json!({"cmd": "caps"}),
        _ => json!({"cmd": "status"}),
    }
}

/// Call the daemon off the UI thread and hand the result back to the main loop.
fn fetch<F>(request: Value, then: F)
where
    F: FnOnce(Value) + 'static,
{
    let handle = gio::spawn_blocking(move || call_or_empty(&request));
    glib::spawn_future_local(async move {
        if let Ok(value) = handle.await {
            then(value);
        }
    });
}

/// Fire-and-forget daemon call.
fn call_async(request: Value) {
    gio::spawn_blocking(move || {
        let _ = call_or_empty(&request);
    });
}

/// Daemon call that maps failures to a readable JSON error.
fn call_or_empty(request: &Value) -> Value {
    match client::call(request) {
        Ok(response) => response,
        Err(e) => json!({"ok": false, "error": e.to_string()}),
    }
}

/// Unix epoch milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_slot_source_maps_to_a_request() {
        for source in [
            "status", "pending", "players", "clip", "transfers", "caps", "battery",
        ] {
            let request = request_for(source);
            assert!(request.get("cmd").is_some(), "{source} needs a daemon cmd");
        }
    }

    #[test]
    fn unknown_source_degrades_to_status() {
        assert_eq!(request_for("nonsense")["cmd"], "status");
    }

    #[test]
    fn theme_labels_read_like_settings() {
        assert_eq!(Shared::theme_label_of("light"), "Light");
        assert_eq!(Shared::theme_label_of("dark"), "Dark");
        assert_eq!(Shared::theme_label_of("auto"), "Auto (system)");
    }
}
#[cfg(test)]
mod in_flight_tests {
    use super::*;

    /// The guard is a plain set: inserting twice is the signal "already waiting".
    #[test]
    fn a_busy_slot_is_not_refired() {
        let in_flight: Rc<RefCell<std::collections::HashSet<(String, &'static str)>>> =
            Rc::new(RefCell::new(std::collections::HashSet::new()));
        let key = ("devices".to_string(), "status");

        assert!(in_flight.borrow_mut().insert(key.clone()), "first insert is new");
        assert!(!in_flight.borrow_mut().insert(key.clone()), "second insert means busy");

        // After the answer arrives the slot may fire again.
        in_flight.borrow_mut().remove(&key);
        assert!(in_flight.borrow_mut().insert(key), "the slot is free again");
    }

    #[test]
    fn slots_are_tracked_independently() {
        let in_flight: Rc<RefCell<std::collections::HashSet<(String, &'static str)>>> =
            Rc::new(RefCell::new(std::collections::HashSet::new()));
        assert!(in_flight.borrow_mut().insert(("devices".into(), "status")));
        assert!(in_flight.borrow_mut().insert(("devices".into(), "battery")));
        assert!(in_flight.borrow_mut().insert(("media".into(), "players")));
        assert_eq!(in_flight.borrow().len(), 3, "one entry per slot, not per page");
    }
}
