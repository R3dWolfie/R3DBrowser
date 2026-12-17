mod actions;
mod app;
mod blocker;
mod browser;
mod default_browser;
mod dialogs;
mod import;
mod password_manager;
mod passwords;
mod preferences;
mod privacy;
mod settings;
mod shortcuts;
mod store;

use adw::prelude::*;
use app::App;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::rc::Rc;

pub const APP_ID: &str = "com.r3dwolfie.r3dbrowser";

fn main() -> glib::ExitCode {
    let gtk =
        adw::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::HANDLES_OPEN).build();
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
