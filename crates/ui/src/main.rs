//! `zypherknot-ui` — the GNOME client for Zypherknot.
//!
//! GTK4 + libadwaita, Rust: native Adwaita look (adaptive, dark-mode aware),
//! GPU-rendered smoothness, and no webview/runtime in the process — the RAM
//! posture matches docs/MEMORY_BUDGET.md (one process, one 2-second poll,
//! background socket calls).
//!
//! Shell: a narrow sidebar rail (Devices / Media / Clipboard / Files /
//! Notifications) over a page stack, so both clients — this one and the
//! Android app — read as the same product.
//!
//! GNOME is the target; X11 sessions work through GTK itself and are
//! untested (optional, per the project brief).

mod app;
mod pages;
mod qr;
mod state;
mod style;

use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::rc::Rc;

fn main() {
    let application = adw::Application::builder()
        .application_id("app.zypherknot.Client")
        .build();

    application.connect_activate(move |app| {
        // Design language first: the stylesheet also styles the shell.
        style::apply();

        let shared = Rc::new(app::Shared::new());
        app::Shared::install(shared.clone());

        // Theme follows the saved choice (adw handles dark/light switching).
        let style_manager = adw::StyleManager::default();
        match shared.theme().as_str() {
            "light" => style_manager.set_color_scheme(adw::ColorScheme::ForceLight),
            "dark" => style_manager.set_color_scheme(adw::ColorScheme::PreferDark),
            _ => style_manager.set_color_scheme(adw::ColorScheme::Default),
        }

        let window = build_window(app, &shared);

        // Poll the daemon every 2s (bounded: one timer, no busy work).
        let shared_tick = shared.clone();
        glib::timeout_add_seconds_local(2, move || {
            shared_tick.refresh();
            glib::ControlFlow::Continue
        });

        // First paint immediately (don't wait for the first tick).
        shared.refresh();
        window.present();
    });

    application.run();
}

/// Build the main window: header bar + sidebar rail + the page stack.
fn build_window(app: &adw::Application, shared: &Rc<app::Shared>) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Zypherknot")
        .default_width(960)
        .default_height(660)
        .build();

    // Toast overlay wraps everything (feedback for actions).
    let overlay = adw::ToastOverlay::new();
    shared.set_toast_overlay(&overlay);

    let header = adw::HeaderBar::new();
    let title = gtk::Label::new(Some("Zypherknot"));
    title.add_css_class("heading");
    header.set_title_widget(Some(&title));

    // Header actions, in the reference's order: refresh, keyboard, screen,
    // phone, link, settings — every one of them a real daemon call or a real
    // page switch, so no icon is decorative.
    let refresh_button = header_icon("view-refresh-symbolic", "Re-read every page");
    {
        let shared = shared.clone();
        refresh_button.connect_clicked(move |_| shared.refresh());
    }
    header.pack_end(&refresh_button);

    let keyboard_button = header_icon("input-keyboard-symbolic", "What this PC can do");
    {
        let shared = shared.clone();
        keyboard_button.connect_clicked(move |_| shared.show_capabilities());
    }
    header.pack_end(&keyboard_button);

    let screen_button = header_icon("video-display-symbolic", "Second screen: add or remove");
    {
        let shared = shared.clone();
        let screen_on = std::rc::Rc::new(std::cell::Cell::new(false));
        screen_button.connect_clicked(move |_| {
            let on = !screen_on.get();
            screen_on.set(on);
            shared.vdisplay(if on { "create" } else { "destroy" });
            shared.toast(if on {
                "Second screen added — drag a window onto it"
            } else {
                "Second screen removed"
            });
        });
    }
    header.pack_end(&screen_button);

    let devices_button = header_icon("phone-symbolic", "Devices");
    {
        let shared = shared.clone();
        devices_button.connect_clicked(move |_| shared.show_page("devices"));
    }
    header.pack_end(&devices_button);

    let link_button = header_icon("insert-link-symbolic", "Copy the pairing link");
    {
        let shared = shared.clone();
        link_button.connect_clicked(move |_| shared.copy_pairing_link());
    }
    header.pack_end(&link_button);

    // Settings: the theme choice, applied live.
    let settings_button = header_menu_icon("preferences-system-symbolic", "Settings");
    settings_button.set_popover(Some(&theme_popover(shared)));
    header.pack_end(&settings_button);

    // Current theme, dim, next to the badge (no hidden state).
    let theme_label = gtk::Label::new(Some(shared.theme_label()));
    theme_label.add_css_class("dim-label");
    theme_label.set_margin_end(6);
    header.pack_end(&theme_label);
    shared.set_theme_label(&theme_label);

    // Daemon badge: green while zkd answers, grey when it does not.
    let daemon_text = gtk::Label::new(Some("●  Stopped"));
    let daemon_button = gtk::Button::new();
    daemon_button.set_child(Some(&daemon_text));
    daemon_button.add_css_class("pill-button");
    daemon_button.set_tooltip_text(Some("Daemon status — click for details"));
    {
        let shared = shared.clone();
        daemon_button.connect_clicked(move |_| shared.toast(&shared.daemon_details()));
    }
    header.pack_end(&daemon_button);
    shared.set_daemon_label(&daemon_text);

    let menu = gio::Menu::new();
    menu.append(Some("About Zypherknot"), Some("app.about"));
    menu.append(Some("Quit"), Some("app.quit"));
    let menu_button = gtk::MenuButton::new();
    menu_button.set_icon_name("open-menu-symbolic");
    menu_button.set_menu_model(Some(&menu));
    header.pack_end(&menu_button);

    let about_action = gio::SimpleAction::new("about", None);
    about_action.connect_activate(|_, _| {
        let dialog = adw::AboutWindow::builder()
            .application_name("Zypherknot")
            .application_icon("network-workgroup-symbolic")
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("Arush Shakya")
            .comments("Local-first, zero-cloud device linking for Linux + Android.")
            .website("https://github.com/zypherknot/zypherknot")
            .license_type(gtk::License::MitX11)
            .build();
        dialog.present();
    });
    let quit_action = gio::SimpleAction::new("quit", None);
    let app_quit = app.clone();
    quit_action.connect_activate(move |_, _| app_quit.quit());
    app.add_action(&about_action);
    app.add_action(&quit_action);
    app.set_accels_for_action("app.quit", &["<Primary>q"]);

    // The page stack, fed by the sidebar rail.
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    for (page, name) in pages::build_pages(shared).into_iter().zip(pages::NAV_NAMES) {
        stack.add_titled(&page.root, Some(name), name);
        shared.bind_page(name, page);
    }
    shared.set_stack(&stack);

    let (sidebar, rail) = sidebar_rail(&stack);

    // Start page / kiosk hook: ZYPHERKNOT_UI_START=<page|pair>. "pair" opens on
    // the pairing card and mints the QR right away (first run, kiosks, and
    // automated checks all want the same thing).
    let start = std::env::var("ZYPHERKNOT_UI_START").unwrap_or_default();
    if start == "pair" {
        stack.set_visible_child_name("devices");
        shared.offer();
    } else if let Some(index) = pages::NAV_NAMES.iter().position(|name| *name == start) {
        stack.set_visible_child_name(&start);
        if let Some(row) = rail.row_at_index(index as i32) {
            rail.select_row(Some(&row));
        }
    }

    let split = adw::OverlaySplitView::new();
    split.set_sidebar(Some(&sidebar));
    split.set_content(Some(&stack));
    split.set_collapsed(false);
    split.set_show_sidebar(true);
    split.set_min_sidebar_width(210.0);
    split.set_max_sidebar_width(300.0);

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&split));
    overlay.set_child(Some(&toolbar_view));
    window.set_content(Some(&overlay));

    shared.set_window(window.upcast_ref::<gtk::Window>());
    window
}

/// The Zypherknot mark as a picture widget (the 96px render from assets/logo).
///
/// The PNG is compiled in, so the app shows the brand mark even on a system
/// without the icon theme installed (and the .deb ships the same files in
/// hicolor for the launcher).
fn logo_picture() -> gtk::Picture {
    const SIZE: usize = 96;
    let picture = gtk::Picture::new();
    // Raw RGBA pixels (96x96, stride 384): MemoryTexture wants pixels, not a
    // PNG container. Same artwork the .deb ships in hicolor.
    let pixels: &[u8; SIZE * SIZE * 4] = include_bytes!(
        "../../../assets/logo/zypherknot-mark-96.rgba"
    );
    let bytes = glib::Bytes::from_static(pixels);
    let texture = gtk::gdk::MemoryTexture::new(
        SIZE as i32,
        SIZE as i32,
        gtk::gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        4 * SIZE,
    )
    .upcast::<gtk::gdk::Texture>();
    picture.set_paintable(Some(&texture));
    picture.set_can_shrink(false);
    picture.set_size_request(28, 28);
    picture
}

/// A flat header icon button that opens a popover (settings).
fn header_menu_icon(icon: &str, tooltip: &str) -> gtk::MenuButton {
    let button = gtk::MenuButton::new();
    button.set_icon_name(icon);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(tooltip));
    button
}

/// A flat header icon button (no label, tooltip explains it).
fn header_icon(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.add_css_class("flat");
    button.add_css_class("header-icon");
    button.set_tooltip_text(Some(tooltip));
    button
}

/// Settings popover: the theme choice (auto / light / dark), applied live.
fn theme_popover(shared: &std::rc::Rc<app::Shared>) -> gtk::Popover {
    let popover = gtk::Popover::new();
    let popover_handle = popover.clone();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
    body.set_margin_start(10);
    body.set_margin_end(10);
    body.set_margin_top(10);
    body.set_margin_bottom(10);

    let heading = gtk::Label::new(Some("Theme"));
    heading.add_css_class("card-title");
    heading.set_halign(gtk::Align::Start);
    heading.set_margin_bottom(6);
    body.append(&heading);

    let current = shared.theme();
    for (label, mode) in [
        ("Auto (system)", "auto"),
        ("Light", "light"),
        ("Dark", "dark"),
    ] {
        let chosen = gtk::Button::with_label(&format!(
            "{} {}",
            if current == mode { "●" } else { "○" },
            label
        ));
        chosen.add_css_class("smart-button");
        chosen.set_halign(gtk::Align::Fill);
        {
            let shared = shared.clone();
            let mode = mode.to_string();
            let popover = popover_handle.clone();
            chosen.connect_clicked(move |_| {
                shared.set_theme(&mode);
                popover.popdown();
            });
        }
        body.append(&chosen);
    }

    let note = gtk::Label::new(Some("Follows the system until you choose."));
    note.add_css_class("dim-label");
    note.set_halign(gtk::Align::Start);
    body.append(&note);
    popover.set_child(Some(&body));
    popover
}

/// The left rail: brand, the five pages, and the theme footer.
fn sidebar_rail(stack: &gtk::Stack) -> (gtk::Box, gtk::ListBox) {
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.add_css_class("zk-sidebar");
    sidebar.set_size_request(220, -1);
    sidebar.set_vexpand(true);

    let brand = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    // The brand mark, drawn from the same artwork the launcher uses.
    let logo = logo_picture();
    logo.add_css_class("brand-mark");
    let brand_label = gtk::Label::new(Some("Zypherknot"));
    brand_label.add_css_class("card-title");
    brand.append(&logo);
    brand.append(&brand_label);
    brand.set_margin_start(14);
    brand.set_margin_end(14);
    brand.set_margin_top(14);
    brand.set_margin_bottom(10);
    sidebar.append(&brand);

    let list = gtk::ListBox::new();
    list.add_css_class("navigation-sidebar");
    list.set_selection_mode(gtk::SelectionMode::Single);
    let mut rows: Vec<gtk::ListBoxRow> = Vec::new();
    for index in 0..pages::NAV_LABELS.len() {
        let row = gtk::ListBoxRow::new();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.set_margin_start(10);
        line.set_margin_end(10);
        line.set_margin_top(6);
        line.set_margin_bottom(6);
        let icon = gtk::Image::builder()
            .icon_name(pages::NAV_ICONS[index])
            .pixel_size(18)
            .build();
        let label = gtk::Label::new(Some(pages::NAV_LABELS[index]));
        label.set_halign(gtk::Align::Start);
        label.set_hexpand(true);
        line.append(&icon);
        line.append(&label);
        row.set_child(Some(&line));
        list.append(&row);
        rows.push(row);
    }
    let stack_rows = stack.clone();
    list.connect_row_selected(move |_, row| {
        if let Some(row) = row {
            let index = row.index();
            if index >= 0 && (index as usize) < pages::NAV_NAMES.len() {
                stack_rows.set_visible_child_name(pages::NAV_NAMES[index as usize]);
            }
        }
    });
    sidebar.append(&list);

    let footer = gtk::Label::new(Some("LAN only · zero cloud"));
    footer.add_css_class("dim-label");
    footer.set_halign(gtk::Align::Start);
    footer.set_margin_start(14);
    footer.set_margin_top(8);
    footer.set_margin_bottom(12);
    sidebar.append(&footer);

    // Devices is the landing page.
    if let Some(first) = rows.first() {
        list.select_row(Some(first));
    }
    (sidebar, list)
}