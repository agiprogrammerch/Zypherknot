//! Application shell: the `Shared` model the pages talk to, and the daemon
//! bridge (background socket calls so the UI never blocks).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Value};
use zk_core::client;

use gtk::prelude::*;
use libadwaita::prelude::*;

use crate::state;

/// Shared UI state: bound widgets + daemon access + refresh plumbing.
pub struct Shared {
    /// Page containers by name (rebuilt on refresh).
    pages: Rc<RefCell<HashMap<String, gtk::Box>>>,
    /// The pairing URI row on the pairing page.
    offer_row: Rc<RefCell<Option<libadwaita::ActionRow>>>,
}

impl Shared {
    /// New shared state.
    pub fn new() -> Self {
        Self {
            pages: Rc::new(RefCell::new(HashMap::new())),
            offer_row: Rc::new(RefCell::new(None)),
        }
    }

    /// Human label for the current theme mode.
    pub fn theme_label(&self) -> &'static str {
        match self.theme_choice().as_str() {
            "light" => "Light",
            "dark" => "Dark",
            _ => "Auto (system)",
        }
    }

    /// Accent label for status lines.
    pub fn accent_label(&self) -> &'static str {
        Box::leak(self.accent().into_boxed_str())
    }

    /// Current theme choice ("auto", "light", "dark").
    fn theme_choice(&self) -> String {
        std::env::var("VISHWA_THEME").unwrap_or_else(|_| "auto".into())
    }

    /// Accent color name.
    fn accent(&self) -> String {
        std::env::var("VISHWA_ACCENT").unwrap_or_else(|_| "blue".into())
    }

    /// Register a page container for later refreshes.
    pub fn bind_page(&self, name: &str, container: gtk::Box) {
        self.pages.borrow_mut().insert(name.to_string(), container);
    }

    /// Remember the pairing-link row so offers can update it.
    pub fn set_offer_row(&self, row: libadwaita::ActionRow) {
        *self.offer_row.borrow_mut() = Some(row);
    }

    // --- actions (each is one daemon call + a refresh) ----------------------

    /// Send clipboard text to paired devices.
    pub fn send_clipboard(&self, text: &str) {
        self.call_async(
            json!({"cmd": "clip", "action": "set", "text": text}),
            "clipboard set",
        );
    }

    /// Offer a file to paired devices.
    pub fn send_file(&self, path: std::path::PathBuf) {
        self.call_async(
            json!({"cmd": "send", "path": path.to_string_lossy()}),
            "file offered",
        );
    }

    /// Start a pairing offer (QR) and show the URI.
    pub fn start_offer(&self) {
        let offer_row = self.offer_row.borrow().clone();
        fetch(json!({"cmd": "offer"}), move |result| {
            if let Some(uri) = result.get("uri").and_then(|v| v.as_str()) {
                if let Some(row) = offer_row.as_ref() {
                    row.set_subtitle(uri);
                    row.set_visible(true);
                }
            }
        });
    }

    /// Approve or reject a pending pairing.
    #[allow(dead_code)] // used by the pairing page's approve/reject buttons
    pub fn decide(&self, fingerprint: &str, approve: bool) {
        let cmd = if approve { "approve" } else { "reject" };
        self.call_async(
            json!({"cmd": cmd, "fp": fingerprint}),
            "pairing updated",
        );
    }

    // --- refresh -------------------------------------------------------------

    /// Refresh every page from the daemon.
    pub fn refresh(&self) {
        for page in ["overview", "clipboard", "files", "battery", "pairing"] {
            let request = match page {
                "overview" => json!({"cmd": "status"}),
                "clipboard" => json!({"cmd": "clip", "action": "history"}),
                "files" => json!({"cmd": "transfers"}),
                "battery" => json!({"cmd": "battery"}),
                "pairing" => json!({"cmd": "pending"}),
                _ => continue,
            };
            self.refresh_page(page, request);
        }
    }

    /// Refresh one page.
    fn refresh_page(&self, page: &'static str, request: Value) {
        let pages = self.pages.clone();
        fetch(request, move |result| {
            if let Some(container) = pages.borrow().get(page) {
                render(page, container, &result);
            }
        });
    }

    /// Fire-and-forget daemon call with a log line.
    fn call_async(&self, request: Value, what: &'static str) {
        fetch(request, move |_| eprintln!("zypherknot-ui: {what}"));
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

/// Call the daemon off the UI thread and hand the result back to the main
/// loop (glib 0.20: `MainContext::channel` is gone — join handle + future).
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

/// Daemon call that maps failures to a readable JSON error.
fn call_or_empty(request: &Value) -> Value {
    match client::call(request) {
        Ok(response) => response,
        Err(e) => json!({"ok": false, "error": e.to_string()}),
    }
}

/// Render one page from its daemon response.
fn render(page: &str, container: &gtk::Box, response: &Value) {
    // A missing daemon must read as a state, not as a page full of "?".
    if response.get("ok") == Some(&Value::Bool(false)) {
        let message = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("cannot reach zkd");
        let short = message.lines().next().unwrap_or(message);
        if let Some(list) = first_list_box(container.upcast_ref()) {
            let label = gtk::Label::new(Some(&format!(
                "zkd is not running — start it with: systemctl --user start zypherknotd\n({short})"
            )));
            label.add_css_class("dim-label");
            label.set_wrap(true);
            fill_list_box(&list, &[], &format!("{short}"));
        }
        return;
    }
    let now = state_now_ms();
    match page {
        "overview" => {
            let mut lines: Vec<String> = Vec::new();
            for row in state::status_rows(response, now) {
                lines.push(crate::pages::info_line(&row));
            }
            let devices: Vec<String> = state::device_rows(response)
                .into_iter()
                .map(|d| {
                    let status = if d.revoked {
                        "revoked"
                    } else if d.connected {
                        "connected"
                    } else {
                        "paired"
                    };
                    crate::pages::device_line(&d.name, &d.fingerprint, status)
                })
                .collect();
            if devices.is_empty() {
                lines.push("No paired devices".into());
            } else {
                lines.extend(devices);
            }
            fill_first_list(container, &lines);
        }
        "clipboard" => {
            let lines: Vec<String> = state::clip_rows(response, now)
                .into_iter()
                .map(|r| crate::pages::clipboard_line(r.revision, &r.kind, &r.age))
                .collect();
            fill_first_list(container, &lines);
        }
        "files" => {
            let lines: Vec<String> = state::transfer_rows(response)
                .into_iter()
                .map(|t| {
                    crate::pages::transfer_line(&t.id, &t.name, t.percent, t.size, &t.direction)
                })
                .collect();
            fill_first_list(container, &lines);
        }
        "battery" => {
            let lines: Vec<String> = state::battery_rows(response)
                .into_iter()
                .map(|b| {
                    crate::pages::battery_line(&b.owner, &state::format_battery(&b))
                })
                .collect();
            fill_first_list(container, &lines);
        }
        "pairing" => {
            let lines: Vec<String> = state::pending_rows(response)
                .into_iter()
                .map(|p| crate::pages::pending_line(&p.name, &p.code, &p.sas))
                .collect();
            fill_first_list(container, &lines);
        }
        _ => {}
    }
}

/// Fill the first ListBox inside a page container.
fn fill_first_list(container: &gtk::Box, lines: &[String]) {
    if let Some(list) = first_list_box(container.upcast_ref()) {
        crate::pages::fill_list(&list, lines, if lines.is_empty() { "—" } else { "" });
    }
}

/// Fill a list box directly (used by the daemon-down state).
fn fill_list_box(list: &gtk::ListBox, lines: &[String], empty: &str) {
    crate::pages::fill_list(list, lines, empty);
}

/// Depth-first search for the first ListBox in the widget tree.
fn first_list_box(widget: &gtk::Widget) -> Option<gtk::ListBox> {
    if let Some(list) = widget.downcast_ref::<gtk::ListBox>() {
        return Some(list.clone());
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(found) = first_list_box(&current) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}

/// Current unix time in ms (for relative ages).
pub fn state_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}


/// Silence unused-import lint for the pages module import.
#[allow(unused_imports)]
use crate::state as _state;