mod actions;
mod app;
mod blocker;
mod browser;
mod dialogs;
mod extensions;
mod extensions_page;
mod import;
mod passwords;
mod settings;
mod store;

use adw::prelude::*;
use app::App;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::rc::Rc;

pub const APP_ID: &str = "com.r3dwolfie.r3dbrowser";

fn main() -> glib::ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mcp")) {
        return browser::agent::stdio(std::env::args_os().any(|arg| arg == "--headless"));
    }
    let mut flags = gio::ApplicationFlags::HANDLES_OPEN;
    if browser::agent::headless() {
        flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let gtk = adw::Application::builder().application_id(APP_ID).flags(flags).build();
    if browser::agent::headless() {
        browser::agent::watch_parent(&gtk);
    }
    let app: Rc<OnceCell<Rc<App>>> = Rc::default();
    let start = move |gtk: &adw::Application| app.get_or_init(|| App::new(gtk, &store::data_dir())).front();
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
    gtk.run()
}
