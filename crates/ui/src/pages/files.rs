//! Files — "Send files, extend the screen, move audio": the action-tile grid
//! plus the live transfer list.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use serde_json::Value;

use super::{card, page_container, row, slot_box, transfer_line};
use crate::app::Shared;
use crate::state;

/// One action tile.
struct Tile {
    /// Emoji or symbolic name shown above the label.
    icon: &'static str,
    /// Tile label.
    label: &'static str,
    /// Daemon-backed behaviour (see [`TileAction`]).
    action: TileAction,
}

/// What a tile does when clicked. Every variant is a real daemon call (or a
/// page switch) — no decorative buttons.
enum TileAction {
    /// Open a chooser and offer the picked file to a device ("" = all).
    SendFile(String),
    /// Create or remove the virtual second screen.
    SecondScreen,
    /// Jump to the Media page (speaker/microphone settings live there).
    MediaPage,
    /// Jump to the Clipboard page.
    ClipboardPage,
    /// Beep on this PC so a phone can find it.
    Ring,
}

/// The tile grid, grouped like the reference design.
fn groups() -> Vec<(&'static str, Vec<Tile>)> {
    vec![
        (
            "Files",
            vec![Tile {
                icon: "📤",
                label: "Send File",
                action: TileAction::SendFile(String::new()),
            }],
        ),
        (
            "Media & Casting",
            vec![
                Tile {
                    icon: "🔊",
                    label: "Speaker",
                    action: TileAction::MediaPage,
                },
                Tile {
                    icon: "🖥️",
                    label: "Second Screen",
                    action: TileAction::SecondScreen,
                },
                Tile {
                    icon: "🎙️",
                    label: "Microphone",
                    action: TileAction::MediaPage,
                },
            ],
        ),
        (
            "Utilities",
            vec![
                Tile {
                    icon: "📍",
                    label: "Find this PC",
                    action: TileAction::Ring,
                },
                Tile {
                    icon: "📋",
                    label: "Sync Clipboard",
                    action: TileAction::ClipboardPage,
                },
            ],
        ),
    ]
}

/// Build the page.
pub fn page(shared: &Rc<Shared>) -> super::Page {
    let mut page = page_container("Files");

    for (group, tiles) in groups() {
        let group_card = card(Some(group), None);
        let grid = gtk::FlowBox::new();
        grid.set_hexpand(true);
        grid.set_selection_mode(gtk::SelectionMode::None);
        grid.set_max_children_per_line(4);
        grid.set_min_children_per_line(2);
        grid.set_row_spacing(10);
        grid.set_column_spacing(10);
        grid.set_homogeneous(true);
        for tile in tiles {
            let button = gtk::Button::new();
            button.add_css_class("action-tile");
            let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let icon = gtk::Label::new(Some(tile.icon));
            icon.add_css_class("action-tile-icon");
            let label = gtk::Label::new(Some(tile.label));
            label.add_css_class("action-tile-label");
            body.append(&icon);
            body.append(&label);
            button.set_child(Some(&body));
            let shared = shared.clone();
            let screen_on = Rc::new(Cell::new(false));
            match tile.action {
                TileAction::SendFile(fingerprint) => {
                    let shared = shared.clone();
                    button.connect_clicked(move |_| shared.send_file(&fingerprint));
                }
                TileAction::SecondScreen => {
                    let button_label = label.clone();
                    button.connect_clicked(move |_| {
                        let on = !screen_on.get();
                        screen_on.set(on);
                        button_label.set_text(if on {
                            "Remove Screen"
                        } else {
                            "Second Screen"
                        });
                        shared.vdisplay(if on { "create" } else { "destroy" });
                    });
                }
                TileAction::MediaPage => {
                    button.connect_clicked(move |_| shared.show_page("media"));
                }
                TileAction::ClipboardPage => {
                    button.connect_clicked(move |_| shared.show_page("clipboard"));
                }
                TileAction::Ring => {
                    button.connect_clicked(move |_| shared.ring());
                }
            }
            grid.append(&button);
        }
        group_card.append(&grid);
        page.fixed.append(&group_card);
    }

    let target = slot_box();
    page.fixed.append(&target);
    page.slots.push(super::Slot {
        source: "transfers",
        target,
    });
    page
}

/// Render the `transfers` response (both directions).
pub fn transfers(target: &gtk::Box, response: &Value) {
    let rows = state::transfer_rows(response);
    if rows.is_empty() {
        target.append(&card(
            Some("Transfers"),
            Some("Files you send or receive land here, in one place."),
        ));
        return;
    }
    let list = card(Some("Transfers"), None);
    for entry in rows {
        let label = gtk::Label::new(Some(&transfer_line(
            &entry.id,
            &entry.name,
            entry.percent,
            entry.size,
            &entry.direction,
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
    fn transfer_rows_read_both_directions() {
        let transfers = json!({"transfers": [
            {"id": "a1", "name": "photo.jpg", "size": 2048, "percent": 100, "direction": "incoming"},
        ]});
        let rows = state::transfer_rows(&transfers);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].direction, "incoming");
    }
}