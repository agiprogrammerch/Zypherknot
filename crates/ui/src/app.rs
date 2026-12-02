//! Application shell: the `Shared` model the pages talk to, and the daemon
//! bridge (background socket calls so the UI never blocks).
//!
//! Every UI action is exactly one daemon call followed by a refresh; the pages
//! themselves hold no state. That keeps the memory flat (docs/MEMORY_BUDGET.md):
//! one process, one 2-second poll, no per-action threads of its own.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gio::prelude::FileExt;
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
    /// Theme choice ("auto", "light", "dark").
    theme: String,
}

impl Shared {
    /// New shared state (no process-wide handle yet — call [`Self::install`]).
    pub fn new() -> Self {
        Self {
            pages: Rc::new(RefCell::new(HashMap::new())),
            stack: Rc::new(RefCell::new(None)),
            toasts: Rc::new(RefCell::new(None)),
            window: Rc::new(RefCell::new(None)),
            theme: std::env::var("ZYPHERKNOT_THEME").unwrap_or_else(|_| "auto".into()),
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

    /// Theme choice.
    pub fn theme(&self) -> &str {
        &self.theme
    }

    /// Human label for the theme choice (settings rows, about text).
    pub fn theme_label(&self) -> &'static str {
        match self.theme.as_str() {
            "light" => "Light",
            "dark" => "Dark",
            _ => "Auto (system)",
        }
    }

    /// Refresh every page slot from the daemon.
    pub fn refresh(&self) {
        for (name, page) in self.pages.borrow().iter() {
            for slot in &page.slots {
                let page_name = name.clone();
                let source = slot.source;
                let target = slot.target.clone();
                fetch(request_for(source), move |response| {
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

    /// Start an offer (pairing): the daemon answers with the code.
    pub fn offer(&self) {
        fetch(json!({"cmd": "offer"}), |response| {
            if response.get("ok") == Some(&Value::Bool(true)) {
                let code = response["code"].as_str().unwrap_or("?");
                shared().toast(&format!("Pairing code {code} — enter it on the phone"));
            } else {
                shared().toast("Could not start pairing");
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
}