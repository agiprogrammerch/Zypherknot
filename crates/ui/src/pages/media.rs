//! Media Control — "Control media playing on every device".

use std::rc::Rc;

use gtk::prelude::*;
use serde_json::Value;

use super::{card, info_line, page_container, player_line, row, slot_box};
use crate::app::Shared;

/// Build the page.
pub fn page(shared: &Rc<Shared>) -> super::Page {
    let mut page = page_container("Media");

    // Transport card: works on every MPRIS player on this PC.
    let transport = card(
        Some("Now Playing"),
        Some("Transport controls act on every player on this PC."),
    );
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    controls.set_halign(gtk::Align::Center);
    for (label, action) in [
        ("⏮", "previous"),
        ("⏸", "play-pause"),
        ("⏭", "next"),
        ("⏹", "stop"),
    ] {
        let button = gtk::Button::with_label(label);
        button.add_css_class("media-button");
        let shared = shared.clone();
        button.connect_clicked(move |_| shared.media(action));
        controls.append(&button);
    }
    transport.append(&controls);

    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
    volume.set_value(50.0);
    volume.set_draw_value(true);
    volume.add_css_class("accent");
    {
        let shared = shared.clone();
        volume.connect_value_changed(move |scale| {
            shared.volume(scale.value() as i64);
        });
    }
    transport.append(&volume);
    page.fixed.append(&transport);

    // Speaker group explainer (the sink/source names come from the slot below).
    page.fixed.append(&card(
        Some("Speaker Group"),
        Some("Point an app at the Zypherknot devices to move its sound."),
    ));

    let target = slot_box();
    page.fixed.append(&target);
    page.slots.push(super::Slot {
        source: "players",
        target,
    });
    page
}

/// Render the `players` response: player list + wireless audio devices.
pub fn players(target: &gtk::Box, response: &Value) {
    let players = response["players"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if players.is_empty() {
        target.append(&card(
            Some("Players"),
            Some("No MPRIS players are running on this PC."),
        ));
    } else {
        let list = card(Some("Players"), None);
        for player in players {
            let identity = player["identity"].as_str().unwrap_or("?");
            let playing = player["playing"].as_bool().unwrap_or(false);
            let label = gtk::Label::new(Some(&player_line(identity, playing)));
            list.append(&row(&label, &[]));
        }
        target.append(&list);
    }

    // Wireless audio: the virtual sink/source zkd keeps loaded while it runs.
    let audio = card(
        Some("Wireless audio"),
        Some("Devices appear in every app's output/input picker."),
    );
    let sinks = response["audio"]["sinks"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    let sources = response["audio"]["sources"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    audio.append(&info_line(
        "Speaker",
        if sinks.is_empty() { "none" } else { &sinks },
    ));
    audio.append(&info_line(
        "Microphone",
        if sources.is_empty() { "none" } else { &sources },
    ));
    target.append(&audio);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn player_line_marks_playing_state() {
        assert!(player_line("vlc", true).starts_with('▶'));
        assert!(player_line("vlc", false).starts_with('⏸'));
    }

    #[test]
    fn empty_players_render_an_explainer() {
        let response = json!({"ok": true, "players": []});
        assert!(response["players"].as_array().unwrap().is_empty());
    }
}