//! R3DBrowser for Windows: the GTK interface around WebKit's own Windows build.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../../src/address.rs"]
mod address;
mod browser;
mod dialogs;
#[path = "../../src/settings.rs"]
#[allow(dead_code)] // The Linux version has more settings than this one can act on yet.
mod settings;
mod single;
mod tab;
mod webkit;
mod wheel;

use adw::prelude::*;
use browser::Browser;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::path::PathBuf;
use std::rc::Rc;

pub const APP_ID: &str = "com.r3dwolfie.r3dbrowser";

/// Settings, the open tabs, cookies and caches. A test sets the variable to stay out of the real one.
fn data_dir() -> PathBuf {
    std::env::var_os("R3DBROWSER_DATA").map_or_else(|| glib::user_data_dir().join("R3DBrowser"), PathBuf::from)
}

/// WebKit is in a folder of its own beside the program. The variable is for running from source.
fn webkit_dir() -> PathBuf {
    std::env::var_os("R3DBROWSER_WEBKIT").map(PathBuf::from).unwrap_or_else(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        exe.parent().map(|folder| folder.join("webkit")).unwrap_or_default()
    })
}

fn main() -> glib::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("R3DBrowser {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let data = data_dir();
    if let Err(why) = std::fs::create_dir_all(&data) {
        dialogs::fatal(&format!("{}: {why}", data.display()));
        return glib::ExitCode::FAILURE;
    }
    let addresses: Vec<String> = std::env::args_os().skip(1).map(|arg| gio::File::for_commandline_arg(arg).uri().into()).collect();
    match single::claim(&data, &addresses) {
        Ok(true) => {}
        Ok(false) => return glib::ExitCode::SUCCESS,
        Err(why) => {
            dialogs::fatal(&why);
            return glib::ExitCode::FAILURE;
        }
    }
    if let Err(why) = webkit::load(&webkit_dir()) {
        dialogs::fatal(&why);
        return glib::ExitCode::FAILURE;
    }
    let gtk = adw::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    let browser: OnceCell<Rc<Browser>> = OnceCell::new();
    gtk.connect_activate(move |gtk| {
        let browser = browser.get_or_init(|| Browser::new(gtk, &data));
        let open = {
            let browser = Rc::downgrade(browser);
            move |addresses: Vec<String>| {
                let Some(browser) = browser.upgrade() else { return };
                for address in &addresses {
                    browser.open_or_fill(address);
                }
                browser.present();
            }
        };
        open(addresses.clone());
        single::listen(&data, open);
    });
    gtk.run_with_args::<&str>(&[])
}
