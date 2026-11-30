//! `zypherknot-ui` — the GNOME client for Zypherknot.
//!
//! GTK4 + libadwaita, Rust: native Adwaita look (adaptive, dark-mode aware),
//! GPU-rendered smoothness, and no webview/runtime in the process — the RAM
//! posture matches docs/MEMORY_BUDGET.md (one process, one 2-second poll,
//! background socket calls).
//!
//! GNOME is the target; X11 sessions work through GTK itself and are
//! untested (optional, per the project brief).

mod app;
mod pages;
mod state;

use gtk::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

fn main() {
    // Register the resources-free app; libadwaita handles styling/theming.
    let application = adw::Application::builder()
        .application_id("app.zypherknot.Client")
        .build();

    // F24: follow the saved theme choice (adw handles dark/light switching).
    let theme = std::env::var("ZYPHERKNOT_THEME").unwrap_or_else(|_| "auto".into());
    let style = adw::StyleManager::default();
    match theme.as_str() {
        "light" => style.set_color_scheme(adw::ColorScheme::ForceLight),
        "dark" => style.set_color_scheme(adw::ColorScheme::PreferDark),
        _ => style.set_color_scheme(adw::ColorScheme::Default),
    }

    application.connect_activate(move |app| {
        let shared = std::rc::Rc::new(app::Shared::new());
        let window = build_window(app, &shared);

        // Poll the daemon every 2s (bounded: one timer, no busy work).
        let shared_tick = shared.clone();
        let alive = std::rc::Rc::new(std::cell::Cell::new(true));
        window.connect_destroy(move |_| alive.set(false));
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

/// Build the main window: header bar + view switcher + the page stack.
fn build_window(app: &adw::Application, shared: &std::rc::Rc<app::Shared>) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Zypherknot")
        .default_width(620)
        .default_height(560)
        .build();

    // Toast overlay wraps everything (feedback for actions).
    let overlay = adw::ToastOverlay::new();

    // Header bar with title + view switcher + primary action + menu.
    let header = adw::HeaderBar::new();

    let stack = adw::ViewStack::new();
    let pages = pages::build_pages(shared);
    stack.add_titled(&pages.overview, Some("overview"), "Overview");
    stack.add_titled(&pages.clipboard, Some("clipboard"), "Clipboard");
    stack.add_titled(&pages.files, Some("files"), "Files");
    stack.add_titled(&pages.battery, Some("battery"), "Battery");
    stack.add_titled(&pages.pairing, Some("pairing"), "Pairing");

    let switcher = adw::ViewSwitcher::new();
    switcher.set_stack(Some(&stack));
    switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
    header.set_title_widget(Some(&switcher));

    let pair_button = gtk::Button::with_label("Pair");
    pair_button.add_css_class("suggested-action");
    {
        let stack_pair = stack.clone();
        let shared_pair = shared.clone();
        pair_button.connect_clicked(move |_| {
            stack_pair.set_visible_child_name("pairing");
            shared_pair.start_offer();
        });
    }
    header.pack_start(&pair_button);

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

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&stack));
    overlay.set_child(Some(&toolbar_view));
    window.set_content(Some(&overlay));
    window
}

/// Silence unused-import warnings while the window helpers evolve.
#[allow(unused_imports)]
use glib::clone as _clone;