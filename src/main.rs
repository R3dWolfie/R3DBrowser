mod blocker;
mod browser;
mod dialogs;
mod import;
mod passwords;
mod store;

use adw::prelude::*;
use browser::Browser;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::rc::Rc;

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("com.r3dwolfie.r3dbrowser")
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    let browser: Rc<OnceCell<Rc<Browser>>> = Rc::default();
    let start = move |app: &adw::Application| {
        let browser = browser.get_or_init(|| Browser::new(app, &store::data_dir()));
        browser.window.present();
        browser.clone()
    };
    app.connect_activate({
        let start = start.clone();
        move |app| {
            start(app);
        }
    });
    app.connect_open(move |app, files, _| {
        let browser = start(app);
        for file in files {
            browser.open(&file.uri(), true);
        }
    });
    app.run()
}
