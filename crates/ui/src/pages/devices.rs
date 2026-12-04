//! Devices dashboard — "All your devices in one dashboard".

use std::rc::Rc;

use gtk::prelude::*;
use serde_json::Value;

use super::{card, device_line, info_line, page_container, pairing_line, row, slot_box};
use crate::app::Shared;
use crate::state;

/// Build the page.
pub fn page(shared: &Rc<Shared>) -> super::Page {
    let mut page = page_container("Devices");

    // Static chrome: the pairing entry point (this PC advertises; the phone
    // scans and shows a 6-digit code to compare).
    let pair_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    pair_row.set_hexpand(true);
    let pair_button = gtk::Button::with_label("Pair a new device");
    pair_button.add_css_class("accent-bg");
    {
        let shared = shared.clone();
        pair_button.connect_clicked(move |_| shared.offer());
    }
    pair_row.append(&pair_button);
    let hint = gtk::Label::new(Some("Shows a code the phone compares against."));
    hint.add_css_class("dim-label");
    hint.set_hexpand(true);
    hint.set_halign(gtk::Align::Start);
    pair_row.append(&hint);
    page.fixed.append(&pair_row);

    // Daemon-backed regions (bottom: approvals, dashboard, batteries).
    let pending_target = slot_box();
    let status_target = slot_box();
    let battery_target = slot_box();
    // The pairing card (QR) lives in the fixed area: it appears when an offer
    // is minted and stays until the next one replaces it, so the phone has
    // time to scan it.
    let pair_target = slot_box();
    // Pairing first: a minted QR must be visible without scrolling.
    page.fixed.append(&pair_target);
    page.fixed.append(&pending_target);
    page.fixed.append(&status_target);
    page.fixed.append(&battery_target);
    page.slots.push(super::Slot {
        source: "pending",
        target: pending_target,
    });
    page.slots.push(super::Slot {
        source: "status",
        target: status_target,
    });
    page.slots.push(super::Slot {
        source: "battery",
        target: battery_target,
    });
    {
        let pair_target = pair_target.clone();
        shared.set_pair_card(move |response| fill_pair_card(&pair_target, response));
    }
    page
}

/// Render a fresh pairing offer: the QR the phone scans, the code to compare,
/// and the URI as text for anyone who would rather paste it.
fn fill_pair_card(container: &gtk::Box, response: &Value) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
    if response.get("ok") != Some(&Value::Bool(true)) {
        return;
    }
    let uri = response["uri"].as_str().unwrap_or("");
    if uri.is_empty() {
        return;
    }

    let expires = response["expires_in_s"].as_u64().unwrap_or(0);
    let card_box = card(
        Some("Scan to pair"),
        Some(&format!(
            "Valid for {expires}s — scan it with the Zypherknot app on your phone."
        )),
    );

    // The daemon offers one link per LAN address: a host with two Wi-Fi
    // adapters (or Wi-Fi plus Ethernet) has one address per network, and the
    // phone is on exactly one of them.
    let uris: Vec<String> = response["uris"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_else(|| vec![uri.to_string()]);
    let uris = if uris.is_empty() {
        vec![uri.to_string()]
    } else {
        uris
    };

    let primary = qr_for(&uris[0], 6);
    if let Some(picture) = primary {
        picture.set_halign(gtk::Align::Center);
        picture.add_css_class("qr-frame");
        card_box.append(&picture);
    } else {
        // A QR the URI cannot fit would be a daemon bug; show the link anyway.
        card_box.append(&gtk::Label::new(Some(&uris[0])));
    }

    if let Some(host) = uri_host(&uris[0]) {
        let where_to = gtk::Label::new(Some(&format!("Connect to {host}")));
        where_to.add_css_class("dim-label");
        where_to.set_halign(gtk::Align::Center);
        card_box.append(&where_to);
    }

    // Every other network gets its own QR, behind an expander so the pairing
    // card still fits on screen: a phone on a different network than the
    // default route opens this and scans the one that matches.
    let others: Vec<String> = uris.iter().skip(1).cloned().collect();
    if !others.is_empty() {
        let alternates = gtk::Box::new(gtk::Orientation::Vertical, 8);
        for other in &others {
            let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
            if let Some(picture) = qr_for(other, 4) {
                picture.add_css_class("qr-small");
                column.append(&picture);
            }
            if let Some(host) = uri_host(other) {
                let label = gtk::Label::new(Some(&host));
                label.add_css_class("dim-label");
                label.set_halign(gtk::Align::Center);
                column.append(&label);
            }
            alternates.append(&column);
        }
        alternates.set_halign(gtk::Align::Center);
        alternates.set_visible(false);

        let toggle = gtk::Button::with_label(&format!(
            "This PC has more than one network — show the other code{}",
            if others.len() == 1 { "" } else { "s" }
        ));
        toggle.add_css_class("smart-button");
        toggle.set_halign(gtk::Align::Center);
        {
            let alternates = alternates.clone();
            let showing = std::cell::Cell::new(false);
            toggle.connect_clicked(move |button| {
                let now = !showing.get();
                showing.set(now);
                alternates.set_visible(now);
                button.set_label(if now {
                    "Hide the other network's code"
                } else {
                    "This PC has more than one network — show the other code"
                });
            });
        }
        card_box.append(&toggle);
        card_box.append(&alternates);
    }

    let code = gtk::Label::new(Some(response["code"].as_str().unwrap_or("?")));
    code.add_css_class("pair-code");
    code.set_halign(gtk::Align::Center);
    card_box.append(&code);

    let link = gtk::Label::new(Some(&uris[0]));
    link.set_selectable(true);
    link.set_wrap(true);
    link.set_halign(gtk::Align::Center);
    link.add_css_class("pair-uri");
    card_box.append(&link);

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::Center);
    let again = gtk::Button::with_label("New code");
    again.add_css_class("smart-button");
    {
        let shared = shared_in_callback();
        again.connect_clicked(move |_| shared.offer());
    }
    let done = gtk::Button::with_label("Done");
    done.add_css_class("smart-button");
    {
        let container = container.clone();
        done.connect_clicked(move |_| {
            while let Some(child) = container.first_child() {
                container.remove(&child);
            }
        });
    }
    actions.append(&again);
    actions.append(&done);
    card_box.append(&actions);

    // A host firewall is the usual reason a phone cannot connect at all;
    // the .deb ships a ufw profile so the fix is one command.
    let firewall = gtk::Label::new(Some(
        "Phone can't connect? If this PC runs a firewall, allow Zypherknot: \
         sudo ufw allow zypherknot",
    ));
    firewall.add_css_class("dim-label");
    firewall.set_wrap(true);
    firewall.set_halign(gtk::Align::Center);
    card_box.append(&firewall);
    container.append(&card_box);
}

/// Render the `status` response (this PC + paired devices).
pub fn status(target: &gtk::Box, response: &Value) {
    // Hero card: this PC.
    let host = card(
        Some("This PC"),
        Some(response["session"].as_str().unwrap_or("unknown session")),
    );
    host.append(&info_line(
        "Port",
        &response["listen_port"].as_u64().unwrap_or(0).to_string(),
    ));
    let fingerprint = response["fingerprint"].as_str().unwrap_or("");
    if !fingerprint.is_empty() {
        host.append(&info_line(
            "Fingerprint",
            &state::short_fingerprint(fingerprint),
        ));
    }
    let announced = response["caps"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    if !announced.is_empty() {
        host.append(&info_line("Sharing", &announced));
    }
    target.append(&host);

    // Paired devices.
    let devices = state::device_rows(response);
    if devices.is_empty() {
        target.append(&card(
            Some("Connected Devices"),
            Some("Nothing paired yet — pair a phone to see it here."),
        ));
        return;
    }
    let list = card(Some("Connected Devices"), None);
    for device in &devices {
        let status_text = if device.revoked {
            "revoked"
        } else if device.connected {
            "connected"
        } else {
            "paired"
        };
        let label = gtk::Label::new(Some(&device_line(
            &device.name,
            &device.fingerprint,
            status_text,
        )));
        let mut buttons = Vec::new();
        if device.connected && !device.revoked {
            let send = gtk::Button::with_label("Send file");
            {
                let shared = shared_in_callback();
                let fingerprint = device.full_fingerprint.clone();
                send.connect_clicked(move |_| shared.send_file(&fingerprint));
            }
            buttons.push(send);
        }
        if !device.revoked {
            let revoke = gtk::Button::with_label("Revoke");
            {
                let shared = shared_in_callback();
                let fingerprint = device.full_fingerprint.clone();
                revoke.connect_clicked(move |_| shared.revoke(&fingerprint));
            }
            buttons.push(revoke);
        }
        list.append(&row(&label, &buttons));
    }
    target.append(&list);
}

/// Render the `pending` response (pairings waiting for approval).
pub fn pending(target: &gtk::Box, response: &Value) {
    for waiting in state::pending_rows(response) {
        let card_box = card(
            Some("Pairing request"),
            Some(&pairing_line(&waiting.name, &waiting.code, &waiting.sas)),
        );
        let instructions = gtk::Label::new(Some(
            "Compare the code and the words with the phone, then approve.",
        ));
        instructions.add_css_class("dim-label");
        instructions.set_wrap(true);
        instructions.set_halign(gtk::Align::Start);
        card_box.append(&instructions);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        let approve = gtk::Button::with_label("Approve");
        approve.add_css_class("accent-bg");
        let reject = gtk::Button::with_label("Reject");
        {
            let shared = shared_in_callback();
            let fingerprint = waiting.fingerprint.clone();
            approve.connect_clicked(move |_| shared.approve(&fingerprint));
        }
        {
            let shared = shared_in_callback();
            let fingerprint = waiting.fingerprint.clone();
            reject.connect_clicked(move |_| shared.reject(&fingerprint));
        }
        buttons.append(&approve);
        buttons.append(&reject);
        card_box.append(&buttons);
        target.append(&card_box);
    }
}

/// Render the `battery` response (this PC first, then paired devices).
pub fn battery(target: &gtk::Box, response: &Value) {
    let rows = state::battery_rows(response);
    if rows.is_empty() {
        return;
    }
    let card_box = card(Some("Battery"), None);
    for row in &rows {
        card_box.append(&info_line(&row.owner, &state::format_battery(row)));
    }
    target.append(&card_box);
}

/// Render one pairing URI as a QR picture, or `None` if it cannot fit.
fn qr_for(uri: &str, scale: usize) -> Option<gtk::Picture> {
    crate::qr::render(uri, scale, 2).map(|image| image.picture())
}

/// The host a pairing URI points at ("192.168.31.237").
fn uri_host(uri: &str) -> Option<String> {
    uri.split("h=")
        .nth(1)
        .map(|rest| rest.split('&').next().unwrap_or(rest))
        .map(percent_decode)
}

/// Percent-decode a URI query value (addresses arrive encoded).
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = &value[index + 1..index + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    index += 3;
                    continue;
                }
                out.push(bytes[index]);
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The shared state the page callbacks act on (installed by [`Shared::new`]).
fn shared_in_callback() -> Rc<Shared> {
    crate::app::shared()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_rows_drive_the_dashboard() {
        let fp = "ab".repeat(32);
        let status = json!({
            "session": "wayland",
            "listen_port": 47891,
            "fingerprint": fp,
            "caps": ["clipboard", "transfer"],
            "connected_devices": [fp.clone()],
            "paired_devices": [{"name": "Pixel", "revoked": false, "fingerprint": fp}],
        });
        let rows = state::device_rows(&status);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].connected);
    }

    #[test]
    fn pending_rows_have_code_and_sas() {
        let pending = json!({"pending": [{
            "fingerprint": "cc".repeat(32), "name": "Pixel",
            "code": "123456", "sas": "cedar-tiger-canoe-ember 4271",
        }]});
        let rows = state::pending_rows(&pending);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].code, "123456");
    }
}
#[cfg(test)]
mod percent_decode_tests {
    use super::*;

    #[test]
    fn decodes_ascii_escapes() {
        assert_eq!(percent_decode("192.168.31.201"), "192.168.31.201");
        assert_eq!(percent_decode("a%2Fb"), "a/b");
        assert_eq!(percent_decode("zzz"), "zzz");
    }

    #[test]
    fn a_multibyte_character_before_an_escape_does_not_panic() {
        // "é" is two bytes; slicing the &str by byte offsets around a following
        // '%' is not on a char boundary, which used to panic the UI.
        let decoded = percent_decode("é%41");
        assert!(!decoded.is_empty());
        assert_eq!(decoded, "éA");
    }

    #[test]
    fn a_trailing_escape_and_a_bare_percent_survive() {
        assert_eq!(percent_decode("a%"), "a%");
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(percent_decode("%zz"), "%zz");
    }
}
