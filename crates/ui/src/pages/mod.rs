//! The five Zypherknot pages, styled to match the Android client.
//!
//! Composition rule: no logic in the callbacks — every widget renders from the
//! pure functions in [`crate::state`], and every action is one daemon call
//! followed by a refresh.
//!
//! Layout rule: a page owns a `fixed` area (static chrome the user interacts
//! with — entries, buttons, sliders) and one or more `slots` (daemon-driven
//! boxes). The 2-second poll only rebuilds slots, so a send box or a volume
//! slider never disappears under the user's cursor.

pub mod clipboard;
pub mod devices;
pub mod files;
pub mod media;
pub mod notifications;

use std::rc::Rc;

use gtk::prelude::*;
use serde_json::Value;

use crate::app::Shared;

/// Sidebar labels, in stack order.
pub const NAV_LABELS: [&str; 5] = ["Devices", "Media", "Clipboard", "Files", "Notifications"];

/// Sidebar icon names, in stack order.
pub const NAV_ICONS: [&str; 5] = [
    "computer-symbolic",
    "audio-speakers-symbolic",
    "edit-paste-symbolic",
    "folder-symbolic",
    "dialog-information-symbolic",
];

/// Sidebar page names (stack child names), in order.
pub const NAV_NAMES: [&str; 5] = ["devices", "media", "clipboard", "files", "notifications"];

/// One daemon-backed region of a page.
pub struct Slot {
    /// Daemon request key that feeds this slot ("status", "players", ...).
    pub source: &'static str,
    /// The box this slot renders into.
    pub target: gtk::Box,
}

/// One built page.
pub struct Page {
    /// Widget added to the stack.
    pub root: gtk::Box,
    /// Static chrome (never rebuilt by the poll).
    pub fixed: gtk::Box,
    /// Daemon-backed regions.
    pub slots: Vec<Slot>,
}

/// Build all five pages, in sidebar order.
pub fn build_pages(shared: &Rc<Shared>) -> Vec<Page> {
    vec![
        devices::page(shared),
        media::page(shared),
        clipboard::page(shared),
        files::page(shared),
        notifications::page(shared),
    ]
}

/// A scrolled page with a title, split into fixed and dynamic areas.
pub fn page_container(title: &str) -> Page {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_vexpand(true);
    root.add_css_class("zk-page");

    let title_label = gtk::Label::new(Some(title));
    title_label.add_css_class("section-title");
    title_label.set_halign(gtk::Align::Start);
    title_label.set_margin_start(20);
    title_label.set_margin_end(20);
    title_label.set_margin_top(16);
    title_label.set_margin_bottom(4);
    root.append(&title_label);

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_vexpand(true);
    scroller.set_hexpand(true);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_start(20);
    content.set_margin_end(20);
    content.set_margin_top(4);
    content.set_margin_bottom(20);
    let fixed = gtk::Box::new(gtk::Orientation::Vertical, 12);
    fixed.set_hexpand(true);
    content.append(&fixed);
    scroller.set_child(Some(&content));
    root.append(&scroller);

    Page {
        root,
        fixed,
        slots: Vec::new(),
    }
}

/// A fresh slot box, ready to append to the fixed or content area.
pub fn slot_box() -> gtk::Box {
    let target = gtk::Box::new(gtk::Orientation::Vertical, 12);
    target.set_hexpand(true);
    target
}

/// Render one slot from its daemon response (clears the box first).
pub fn render(page: &str, source: &str, target: &gtk::Box, response: &Value) {
    while let Some(child) = target.first_child() {
        target.remove(&child);
    }
    // A missing daemon must read as a state, not as a page full of "?" — once
    // per page (the primary slot), so a page never repeats itself.
    if response.get("ok") == Some(&Value::Bool(false)) {
        if !primary(page, source) {
            return;
        }
        let message = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("cannot reach zkd");
        let short = message.lines().next().unwrap_or(message);
        target.append(&notice(&format!(
            "zkd is not running — start it with: systemctl --user start zypherknotd ({short})"
        )));
        return;
    }
    match (page, source) {
        ("devices", "status") => devices::status(target, response),
        ("devices", "battery") => devices::battery(target, response),
        ("devices", "pending") => devices::pending(target, response),
        ("media", "players") => media::players(target, response),
        ("clipboard", "clip") => clipboard::history(target, response),
        ("files", "transfers") => files::transfers(target, response),
        ("notifications", "caps") => notifications::caps(target, response),
        _ => {}
    }
}

/// The slot that speaks for its page when the daemon is unreachable.
fn primary(page: &str, source: &str) -> bool {
    matches!(
        (page, source),
        ("devices", "status")
            | ("media", "players")
            | ("clipboard", "clip")
            | ("files", "transfers")
            | ("notifications", "caps")
    )
}

/// A full-width card that carries a message (offline, empty, error).
pub fn notice(message: &str) -> gtk::Box {
    let card = card(Some("Zypherknot"), None);
    let label = gtk::Label::new(Some(message));
    label.set_halign(gtk::Align::Start);
    label.set_wrap(true);
    label.add_css_class("card-subtitle");
    label.set_margin_start(14);
    label.set_margin_end(14);
    label.set_margin_bottom(8);
    card.append(&label);
    card
}

/// A styled card (rounded, soft shadow) with a vertical body.
pub fn card(title: Option<&str>, subtitle: Option<&str>) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("card");
    card.set_hexpand(true);
    if let Some(title) = title {
        let label = gtk::Label::new(Some(title));
        label.add_css_class("card-title");
        label.set_halign(gtk::Align::Start);
        label.set_wrap(true);
        card.append(&label);
    }
    if let Some(subtitle) = subtitle {
        let label = gtk::Label::new(Some(subtitle));
        label.add_css_class("card-subtitle");
        label.set_halign(gtk::Align::Start);
        label.set_wrap(true);
        card.append(&label);
    }
    card
}

/// A compact "key — value" line inside a card.
pub fn info_line(key: &str, value: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(&format!("{key} — {value}")));
    label.set_halign(gtk::Align::Start);
    label.add_css_class("card-subtitle");
    label
}

/// Status dot + owner for the device dashboard.
pub fn device_line(name: &str, fingerprint: &str, status: &str) -> String {
    let dot = if status == "connected" { "🟢" } else { "⚪" };
    format!("{dot} {name} — {fingerprint} ({status})")
}

/// Clipboard row line.
pub fn clipboard_line(revision: u64, kind: &str, age: &str) -> String {
    format!("#{revision} · {kind} · {age}")
}

/// Transfer row line.
pub fn transfer_line(id: &str, name: &str, percent: u64, size: u64, direction: &str) -> String {
    format!(
        "{direction} · {name} · {percent}% · {} ({id})",
        crate::state::human_bytes(size)
    )
}

/// Media player line.
pub fn player_line(identity: &str, playing: bool) -> String {
    format!("{} {identity}", if playing { "▶" } else { "⏸" })
}

/// Pending-pairing line (approval card).
pub fn pairing_line(name: &str, code: &str, sas: &str) -> String {
    format!("{name} · code {code} · {sas}")
}

/// A row inside a card: a stretched label plus trailing buttons.
pub fn row(leading: &gtk::Label, buttons: &[gtk::Button]) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_hexpand(true);
    leading.set_hexpand(true);
    leading.set_halign(gtk::Align::Start);
    leading.set_wrap(true);
    row.append(leading);
    for button in buttons {
        button.add_css_class("smart-button");
        row.append(button);
    }
    row
}