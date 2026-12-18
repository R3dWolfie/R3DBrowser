mod actions;
mod address;
mod app;
mod autoplay;
mod blocker;
mod browser;
mod consent;
mod containers;
mod dark;
mod default_browser;
mod dialogs;
mod downloads;
mod extensions;
mod extensions_page;
mod favicons;
mod fingerprint;
mod footprint;
mod groups;
mod history;
mod history_view;
mod import;
mod menu;
mod newtab;
mod palette;
mod passkeys;
mod password_manager;
mod passwords;
mod preferences;
mod privacy;
mod scope;
mod settings;
mod shortcuts;
mod sidebar;
mod store;
mod sync;
mod tasks;
mod translate;
#[cfg(test)]
mod testing;
mod tidy;
mod update;
mod urlbar;
mod wallet;
mod wallet_page;
mod workspaces;

use adw::prelude::*;
use app::App;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::rc::Rc;

pub const APP_ID: &str = "com.r3dwolfie.r3dbrowser";

fn main() -> glib::ExitCode {
    let option = std::env::args_os().nth(1);
    // Answered before anything is started: installers and the updater ask a new copy this.
    if option.as_deref() == Some("--version".as_ref()) {
        println!("R3DBrowser {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    if option.as_deref() == Some("--mcp".as_ref()) {
        return browser::agent::stdio(std::env::args_os().any(|arg| arg == "--headless"));
    }
    footprint::trim();
    update::remember_exe();
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN;
    if browser::agent::headless() {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let gtk = adw::Application::builder().application_id(APP_ID).flags(flags).build();
    if browser::agent::headless() {
        browser::agent::watch_parent(&gtk);
    } else {
        // Only the copy that stays gets here, not one that hands its links to a running browser.
        gtk.connect_startup(|_| scope::claim());
    }
    let app: Rc<OnceCell<Rc<App>>> = Rc::default();
    let start = move |gtk: &adw::Application| {
        let app = app.get_or_init(|| {
            // WebKit writes what some pages store (claude.ai, for one) to the folder the browser runs
            // in. Not earlier than here: files on the command line are named from the folder before.
            let cache = glib::user_cache_dir().join("r3dbrowser");
            let _ = store::private_dir(&cache).map(|_| std::env::set_current_dir(cache));
            App::new(gtk, &store::data_dir())
        });
        app.front()
    };
    gtk.connect_activate({
        let start = start.clone();
        move |gtk| start(gtk).window.present()
    });
    gtk.connect_open(move |gtk, files, _| {
        let browser = start(gtk);
        for file in files {
            browser.open(&file.uri(), true);
        }
        browser.window.present();
    });
    let code = gtk.run();
    update::restart_if_asked();
    code
}
