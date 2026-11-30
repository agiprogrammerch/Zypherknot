//! The five pages of the main window (GTK4 + libadwaita).
//!
//! Composition rule: no logic in the callbacks — every widget renders from the
//! pure functions in [`crate::state`], and every action is one daemon call
//! followed by a refresh. That keeps the UI testable and the memory flat.

use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::app::Shared;
use crate::state;

/// The five pages, built once at startup.
pub struct Pages {
    /// Overview page.
    pub overview: gtk::Box,
    /// Clipboard page.
    pub clipboard: gtk::Box,
    /// Files page.
    pub files: gtk::Box,
    /// Battery page.
    pub battery: gtk::Box,
    /// Pairing page.
    pub pairing: gtk::Box,
}

/// Build the five pages (the window owns the stack/switcher).
pub fn build_pages(shared: &std::rc::Rc<Shared>) -> Pages {
    Pages {
        overview: overview_page(shared),
        clipboard: clipboard_page(shared),
        files: files_page(shared),
        battery: battery_page(shared),
        pairing: pairing_page(shared),
    }
}

/// Overview: host card + paired devices.
fn overview_page(shared: &std::rc::Rc<Shared>) -> gtk::Box {
    let (page, container) = page_parts("Devices");
    shared.bind_page("overview", container.clone());

    let host_card = adw::PreferencesGroup::new();
    host_card.set_title("This PC");
    let rows_host = gtk::ListBox::new();
    rows_host.set_selection_mode(gtk::SelectionMode::None);
    rows_host.add_css_class("boxed-list");
    for label in ["Session", "Port", "Fingerprint"] {
        rows_host.append(&adw::ActionRow::builder().title(label).subtitle("—").build());
    }
    host_card.add(&rows_host);
    container.append(&host_card);

    let devices_card = adw::PreferencesGroup::new();
    devices_card.set_title("Paired devices");
    let rows_devices = gtk::ListBox::new();
    rows_devices.set_selection_mode(gtk::SelectionMode::None);
    rows_devices.add_css_class("boxed-list");
    rows_devices.set_placeholder(Some(&gtk::Label::new(Some("No devices yet"))));
    devices_card.add(&rows_devices);
    container.append(&devices_card);
    page
}

/// Clipboard: send entry + history.
fn clipboard_page(shared: &std::rc::Rc<Shared>) -> gtk::Box {
    let (page, container) = page_parts("Clipboard");
    shared.bind_page("clipboard", container.clone());

    let send_card = adw::PreferencesGroup::new();
    send_card.set_title("Send to devices");
    let row = adw::EntryRow::new();
    row.set_title("Text");
    let send_button = gtk::Button::with_label("Send");
    send_button.add_css_class("suggested-action");
    let shared_send: std::rc::Rc<Shared> = shared.clone();
    let row_send = row.clone();
    send_button.connect_clicked(move |_| {
        let text = row_send.text().to_string();
        if !text.trim().is_empty() {
            shared_send.send_clipboard(&text);
            row_send.set_text("");
        }
    });
    row.add_suffix(&send_button);
    send_card.add(&row);
    container.append(&send_card);

    let history_card = adw::PreferencesGroup::new();
    history_card.set_title("Recent");
    let rows = gtk::ListBox::new();
    rows.set_selection_mode(gtk::SelectionMode::None);
    rows.add_css_class("boxed-list");
    rows.set_placeholder(Some(&gtk::Label::new(Some("Clipboard history is empty"))));
    history_card.add(&rows);
    container.append(&history_card);
    page
}

/// Files: transfers + send-file button.
fn files_page(shared: &std::rc::Rc<Shared>) -> gtk::Box {
    let (page, container) = page_parts("Files");
    shared.bind_page("files", container.clone());

    let send_card = adw::PreferencesGroup::new();
    send_card.set_title("Send a file");
    let pick = gtk::Button::with_label("Choose file…");
    pick.add_css_class("suggested-action");
    let shared_pick: std::rc::Rc<Shared> = shared.clone();
    let container_pick = container.clone();
    pick.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::new();
        let shared_file = shared_pick.clone();
        // The window is needed only for modality; a transient parent is fine.
        if let Some(root) = container_pick.root() {
            if let Some(window) = root.downcast_ref::<gtk::Window>() {
                dialog.open(Some(window), gio::Cancellable::NONE, move |result| {
                    if let Ok(file) = result {
                        if let Some(path) = file.path() {
                            // The Files page refreshes on the next poll tick.
                            shared_file.send_file(path);
                        }
                    }
                });
            }
        }
    });
    send_card.add(&pick);
    container.append(&send_card);

    let transfers_card = adw::PreferencesGroup::new();
    transfers_card.set_title("Transfers");
    let rows = gtk::ListBox::new();
    rows.set_selection_mode(gtk::SelectionMode::None);
    rows.add_css_class("boxed-list");
    rows.set_placeholder(Some(&gtk::Label::new(Some("No transfers"))));
    transfers_card.add(&rows);
    container.append(&transfers_card);
    page
}

/// Battery dashboard.
fn battery_page(shared: &std::rc::Rc<Shared>) -> gtk::Box {
    let (page, container) = page_parts("Battery");
    shared.bind_page("battery", container.clone());
    let card = adw::PreferencesGroup::new();
    card.set_title("Battery levels");
    let rows = gtk::ListBox::new();
    rows.set_selection_mode(gtk::SelectionMode::None);
    rows.add_css_class("boxed-list");
    rows.set_placeholder(Some(&gtk::Label::new(Some("No battery information"))));
    card.add(&rows);
    container.append(&card);
    page
}

/// Pairing: pending approvals + the pairing URI.
fn pairing_page(shared: &std::rc::Rc<Shared>) -> gtk::Box {
    let _theme = (shared.theme_label(), shared.accent_label());
    let (page, container) = page_parts("Pairing");
    shared.bind_page("pairing", container.clone());

    let pending_card = adw::PreferencesGroup::new();
    pending_card.set_title("Waiting for your approval");
    let rows = gtk::ListBox::new();
    rows.set_selection_mode(gtk::SelectionMode::None);
    rows.add_css_class("boxed-list");
    rows.set_placeholder(Some(&gtk::Label::new(Some("Nothing pending"))));
    pending_card.add(&rows);
    container.append(&pending_card);

    let offer_card = adw::PreferencesGroup::new();
    offer_card.set_title("Pair a new device");
    let row = adw::ActionRow::builder()
        .title("Pairing link")
        .subtitle("Generate a QR code to scan on your phone")
        .build();
    let button = gtk::Button::with_label("Start pairing");
    button.add_css_class("suggested-action");
    let shared_offer: std::rc::Rc<Shared> = shared.clone();
    button.connect_clicked(move |_| shared_offer.start_offer());
    row.add_suffix(&button);
    offer_card.add(&row);
    let uri_row = adw::ActionRow::builder().title("zypherknot://pair?…").subtitle("").build();
    uri_row.set_visible(false);
    shared.set_offer_row(uri_row.clone());
    offer_card.add(&uri_row);
    container.append(&offer_card);
    page
}

/// A scrolled page container with a title.
/// Build a page: a fixed title plus a scrolling content area.
///
/// Returns `(page, content)`: pages append cards to `content` (which scrolls)
/// and hand `page` back to the view stack.
fn page_parts(title: &str) -> (gtk::Box, gtk::Box) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.set_vexpand(true);

    let title_label = gtk::Label::new(Some(title));
    title_label.add_css_class("title-2");
    title_label.set_halign(gtk::Align::Start);
    title_label.set_margin_start(12);
    title_label.set_margin_end(12);
    title_label.set_margin_top(12);
    title_label.set_margin_bottom(6);
    page.append(&title_label);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    content.set_margin_bottom(24);

    let scroller = gtk::ScrolledWindow::new();
    scroller.set_vexpand(true);
    scroller.set_propagate_natural_height(true);
    scroller.set_child(Some(&content));
    page.append(&scroller);
    (page, content)
}

/// Compose an info line ("key — value") for a list box.
pub fn info_line(row: &crate::state::InfoRow) -> String {
    format!("{} — {}", row.key, row.value)
}

/// Rebuilds the rows of a list box from a set of values.
pub fn fill_list(list: &gtk::ListBox, values: &[String], empty: &str) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    if values.is_empty() {
        list.set_placeholder(Some(&gtk::Label::new(Some(empty))));
        return;
    }
    list.set_placeholder(None::<&gtk::Widget>);
    for value in values {
        let label = gtk::Label::new(Some(value));
        label.set_halign(gtk::Align::Start);
        label.set_margin_top(6);
        label.set_margin_bottom(6);
        label.set_margin_start(12);
        label.set_margin_end(12);
        list.append(&label);
    }
}

/// Battery as a percentage row string for a list box.
pub fn battery_line(owner: &str, formatted: &str) -> String {
    format!("{owner}: {formatted}")
}

/// Compose a clipboard row line (revision + kind + age).
pub fn clipboard_line(revision: u64, kind: &str, age: &str) -> String {
    format!("#{revision} · {kind} · {age}")
}

/// Compose a transfer row line.
pub fn transfer_line(id: &str, name: &str, percent: u64, size: u64, direction: &str) -> String {
    format!(
        "{direction} · {name} · {percent}% · {} ({})",
        state::human_bytes(size),
        id
    )
}

/// Compose a pending-pairing line.
pub fn pending_line(name: &str, code: &str, sas: &str) -> String {
    format!("{name} · code {code} · {sas}")
}

/// Compose a device line.
pub fn device_line(name: &str, fingerprint: &str, status: &str) -> String {
    format!("{name} · {fingerprint} · {status}")
}