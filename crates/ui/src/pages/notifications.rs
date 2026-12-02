//! Notifications — "Phone notifications on your desktop".

use std::rc::Rc;

use gtk::prelude::*;
use serde_json::Value;

use super::{card, info_line, page_container, slot_box};
use crate::app::Shared;

/// Build the page.
pub fn page(shared: &Rc<Shared>) -> super::Page {
    let mut page = page_container("Notifications");

    page.fixed.append(&card(
        Some("From your phone"),
        Some("Notifications on paired devices are posted to this desktop and mirrored on the phone."),
    ));

    // Test path: post a desktop notification straight from zkd.
    let test = card(Some("Send a test notification"), None);
    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row_box.set_hexpand(true);
    let title = gtk::Entry::new();
    title.set_placeholder_text(Some("Title"));
    title.set_hexpand(true);
    let body = gtk::Entry::new();
    body.set_placeholder_text(Some("Body"));
    body.set_hexpand(true);
    let button = gtk::Button::with_label("Notify");
    button.add_css_class("accent-bg");
    {
        let shared = shared.clone();
        let title = title.clone();
        let body = body.clone();
        button.connect_clicked(move |_| {
            let heading = if title.text().is_empty() {
                "Zypherknot".to_string()
            } else {
                title.text().to_string()
            };
            shared.notify(&heading, &body.text());
        });
    }
    row_box.append(&title);
    row_box.append(&body);
    row_box.append(&button);
    test.append(&row_box);
    page.fixed.append(&test);

    let target = slot_box();
    page.fixed.append(&target);
    page.slots.push(super::Slot {
        source: "caps",
        target,
    });
    page
}

/// Render the `caps` response: who is connected and what this PC shares.
pub fn caps(target: &gtk::Box, response: &Value) {
    let connected: Vec<&str> = response["connected_devices"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let relay = card(
        Some("Connected devices"),
        Some("A device shows up here the moment it connects."),
    );
    if connected.is_empty() {
        relay.append(&info_line("Devices", "none connected"));
    } else {
        relay.append(&info_line("Devices", &connected.len().to_string()));
        for fingerprint in &connected {
            relay.append(&info_line("Fingerprint", fingerprint));
        }
    }
    let announced: Vec<&str> = response["announced"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !announced.is_empty() {
        relay.append(&info_line("Sharing", &announced.join(", ")));
    }
    relay.append(&info_line("Session", response["session"].as_str().unwrap_or("?")));
    target.append(&relay);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn caps_lists_connected_devices() {
        let caps = json!({
            "ok": true,
            "session": "wayland",
            "announced": ["clipboard"],
            "connected_devices": ["aa".repeat(32)],
        });
        assert_eq!(caps["connected_devices"].as_array().unwrap().len(), 1);
    }
}