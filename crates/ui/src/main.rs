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
        match shared.theme() {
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

    // Current theme, dim, next to the menu (no hidden state).
    let theme_label = gtk::Label::new(Some(shared.theme_label()));
    theme_label.add_css_class("dim-label");
    theme_label.set_margin_end(8);
    header.pack_end(&theme_label);

    let refresh_button = gtk::Button::from_icon_name("view-refresh-symbolic");
    {
        let shared = shared.clone();
        refresh_button.connect_clicked(move |_| shared.refresh());
    }
    header.pack_end(&refresh_button);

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

    // Deep link / test hook: ZYPHERKNOT_PAGE=media opens on that page.
    if let Ok(page) = std::env::var("ZYPHERKNOT_PAGE") {
        if let Some(index) = pages::NAV_NAMES.iter().position(|name| *name == page) {
            stack.set_visible_child_name(&page);
            if let Some(row) = rail.row_at_index(index as i32) {
                rail.select_row(Some(&row));
            }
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

/// The left rail: brand, the five pages, and the theme footer.
fn sidebar_rail(stack: &gtk::Stack) -> (gtk::Box, gtk::ListBox) {
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.add_css_class("zk-sidebar");
    sidebar.set_size_request(220, -1);
    sidebar.set_vexpand(true);

    let brand = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let logo = gtk::Image::builder()
        .icon_name("network-workgroup-symbolic")
        .pixel_size(28)
        .build();
    logo.add_css_class("accent");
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