mod actions;
mod app;
mod apps;
mod apps_page;
mod autoplay;
mod calls;
mod blocker;
mod browser;
mod consent;
mod containers;
mod crash;
mod dark;
mod default_browser;
mod dialogs;
mod downloads;
mod extensions;
mod favicons;
mod fingerprint;
mod footprint;
mod import;
mod links;
mod menu;
mod newtab;
mod palette;
mod passkeys;
mod password_manager;
mod passwords;
mod preferences;
mod privacy;
mod scope;
mod shortcuts;
mod sidebar;
mod sync;
mod tasks;
#[cfg(test)]
mod testing;
mod update;
mod urlbar;
mod wallet;
mod wallet_page;

use adw::prelude::*;
use app::App;
use gtk::{gio, glib};
// What this version shares with the Windows one, under the names it always had here.
use r3dbrowser_core::{address, gestures, groups, history, settings, split, store, summarize, tidy, translate, workspaces};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

pub const APP_ID: &str = "com.r3dwolfie.r3dbrowser";

/// The profile: settings, history, bookmarks, and what WebKit keeps.
fn data_dir() -> std::path::PathBuf {
    glib::user_data_dir().join("r3dbrowser")
}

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
    crash::watch(&data_dir());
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
    // `--app <id>` opens an installed app. A browser that is already running opens it as one more
    // window; this copy only passes the id on. Without one, this copy becomes the browser, with
    // the app's window alone.
    gtk.add_main_option("app", glib::Char::from(0), glib::OptionFlags::NONE, glib::OptionArg::String, "Open an installed app", Some("ID"));
    let first_app: Rc<RefCell<Option<String>>> = Rc::default();
    gtk.connect_handle_local_options({
        let first_app = first_app.clone();
        move |gtk, options| {
            use std::ops::ControlFlow::{Break, Continue};
            let Ok(Some(id)) = options.lookup::<String>("app") else { return Continue(()) };
            if gtk.register(gio::Cancellable::NONE).is_err() {
                return Break(glib::ExitCode::FAILURE);
            }
            if gtk.is_remote() {
                gtk.activate_action("open-app", Some(&id.to_variant()));
                // The request is on its way before this copy ends.
                let _ = gtk.dbus_connection().map(|bus| bus.flush_sync(gio::Cancellable::NONE));
                return Break(glib::ExitCode::SUCCESS);
            }
            first_app.replace(Some(id));
            Continue(())
        }
    });
    let app: Rc<OnceCell<Rc<App>>> = Rc::default();
    let start = move |gtk: &adw::Application, first_app: Option<String>| {
        app.get_or_init(|| {
            // WebKit writes what some pages store (claude.ai, for one) to the folder the browser runs
            // in. Not earlier than here: files on the command line are named from the folder before.
            let cache = glib::user_cache_dir().join("r3dbrowser");
            let _ = store::private_dir(&cache).map(|_| std::env::set_current_dir(cache));
            // An app that is no longer installed, as from a launcher entry left behind, starts the browser.
            let installed = first_app.filter(|id| apps::valid_id(id)).and_then(|id| apps::find(&glib::user_data_dir(), &id));
            let app = match installed {
                Some(installed) => App::for_app(gtk, &data_dir(), installed),
                None => App::new(gtk, &data_dir()),
            };
            if !browser::agent::headless() {
                crash::start(&app);
            }
            app
        })
        .clone()
    };
    gtk.connect_activate({
        let start = start.clone();
        move |gtk| {
            let for_app = first_app.take();
            let app = start(gtk, for_app.clone());
            // Started for an app: its window, which is showing already, is all there is to show.
            let only_app = for_app.is_some() && app.windows.borrow().iter().all(|w| w.is_app());
            if !only_app {
                app.activate();
            }
        }
    });
    let open_app = gio::SimpleAction::new("open-app", Some(glib::VariantTy::STRING));
    open_app.connect_activate({
        let (start, gtk) = (start.clone(), gtk.downgrade());
        move |_, id| {
            let Some(gtk) = gtk.upgrade() else { return };
            let Some(id) = id.and_then(|id| id.get::<String>()).filter(|id| apps::valid_id(id)) else { return };
            let app = start(&gtk, None);
            if app.open_app(&id).is_none() {
                app.toast("That app is no longer installed");
            }
        }
    });
    gtk.add_action(&open_app);
    gtk.connect_open(move |gtk, files, _| {
        let browser = start(gtk, None).front();
        for file in files {
            let uri = links::clean(&browser.app.settings.borrow(), &file.uri());
            browser.open(&uri, true);
        }
        browser.window.present();
    });
    let code = gtk.run();
    update::restart_if_asked();
    code
}
