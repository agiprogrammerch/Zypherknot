//! Clipboard History — "Clipboard history across your PC and phone".

use std::rc::Rc;

use gtk::prelude::*;
use serde_json::Value;

use super::{card, clipboard_line, page_container, row, slot_box};
use crate::app::Shared;
use crate::app::now_ms;
use crate::state;

/// Build the page.
pub fn page(shared: &Rc<Shared>) -> super::Page {
    let mut page = page_container("Clipboard");

    // Static chrome: the send box (survives every refresh).
    let send = card(Some("Send to devices"), None);
    let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row_box.set_hexpand(true);
    let entry = gtk::Entry::new();
    entry.set_hexpand(true);
    entry.set_placeholder_text(Some("Type here, then send to paired devices"));
    let button = gtk::Button::with_label("Send");
    button.add_css_class("accent-bg");
    {
        let shared = shared.clone();
        let entry = entry.clone();
        button.connect_clicked(move |_| {
            let text = entry.text().to_string();
            if !text.trim().is_empty() {
                shared.send_clipboard(&text);
                entry.set_text("");
            }
        });
    }
    row_box.append(&entry);
    row_box.append(&button);
    send.append(&row_box);
    page.fixed.append(&send);

    let target = slot_box();
    page.fixed.append(&target);
    page.slots.push(super::Slot {
        source: "clip",
        target,
    });
    page
}

/// Render the `clip history` response (newest first).
pub fn history(target: &gtk::Box, response: &Value) {
    let rows = state::clip_rows(response, now_ms());
    if rows.is_empty() {
        target.append(&card(
            Some("Clipboard History"),
            Some("Nothing copied yet on either device."),
        ));
        return;
    }
    let list = card(Some("Clipboard History"), None);
    for entry in rows {
        let label = gtk::Label::new(Some(&clipboard_line(
            entry.revision,
            &entry.kind,
            &entry.age,
        )));
        list.append(&row(&label, &[]));
    }
    target.append(&list);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn history_rows_are_newest_first() {
        let history = json!({"entries": [
            {"revision": 1, "kind": "text", "timestamp_ms": 1},
            {"revision": 2, "kind": "image", "timestamp_ms": 2},
        ]});
        let rows = state::clip_rows(&history, 0);
        assert_eq!(rows[0].revision, 2);
        assert_eq!(rows[1].revision, 1);
    }
}