//! R3DBrowser for Windows: the GTK interface around WebKit's own Windows build.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod agent;
#[cfg(test)]
mod accounts_tests;
mod apply;
mod apps;
mod autofill;
mod backdrop;
mod blocker;
#[cfg(test)]
mod capture_tests;
#[cfg(test)]
mod clipboard_tests;
#[cfg(test)]
mod ask_tests;
mod covers;
mod browser;
mod containers;
mod crash;
mod default_browser;
mod desktop;
#[cfg(test)]
mod device_tests;
mod dialogs;
mod downloads;
mod drops;
mod elsewhere;
mod errors;
mod extensions;
mod fingerprint;
mod freeze;
mod gestures;
mod icons;
mod import;
mod importing;
mod archive;
mod keys;
mod layout;
mod location;
mod menu;
mod more_commands;
mod net;
mod newtab;
mod notices;
mod overview;
mod passkeys;
mod password_page;
mod page_menu;
mod page_settings;
mod palette;
#[cfg(test)]
mod page_tests;
mod passwords;
mod pdf;
mod pip;
mod print;
mod privacy;
mod reader;
#[cfg(test)]
mod request_tests;
mod requests;
mod saving;
mod selection;
mod settings_pages;
mod settings_window;
mod shared;
mod shortcuts;
mod single;
mod spaces;
mod spelling;
mod split;
mod sync;
mod tab;
mod tab_groups;
mod tabs;
mod tasks;
mod texts;
mod translate;
mod update;
mod wallet;
mod webkit;
mod wheel;

use adw::prelude::*;
use browser::Browser;
use shared::Shared;
use gtk::{gio, glib};
// What this version shares with the Linux one.
use r3dbrowser_core::{address, history, settings, store};
use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

pub const APP_ID: &str = "com.r3dwolfie.r3dbrowser";

/// Settings, history and bookmarks, the open tabs, cookies and caches. A test sets the variable to stay out of the real one.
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

/// Our WebKit plays video and sound with GStreamer, inside its page processes, which inherit what
/// is set here: where GStreamer's plugins are, where it keeps its list of them, and where its
/// libraries are, which is beside the program and not in WebKit's folder. Only our plugins are
/// loaded, also on a computer with a GStreamer of its own. The variable is for running from source.
fn find_gstreamer(data: &std::path::Path) {
    let exe = std::env::current_exe().unwrap_or_default();
    let beside = exe.parent().map(PathBuf::from).unwrap_or_default();
    let plugins = std::env::var_os("R3DBROWSER_GSTREAMER").map_or_else(|| beside.join("lib").join("gstreamer-1.0"), PathBuf::from);
    let mut path = beside.into_os_string();
    path.push(";");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    // SAFETY: Windows keeps the environment behind a lock of its own.
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", plugins);
        std::env::set_var("GST_REGISTRY_1_0", data.join("gstreamer-plugins.bin"));
        for other in ["GST_PLUGIN_PATH_1_0", "GST_PLUGIN_PATH"] {
            std::env::remove_var(other);
        }
    }
}

thread_local! {
    /// What all windows share, for what comes from other threads.
    static FIRST: RefCell<Weak<Shared>> = RefCell::default();
}

fn main() -> glib::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("R3DBrowser {}", env!("CARGO_PKG_VERSION"));
        return glib::ExitCode::SUCCESS;
    }
    let data = data_dir();
    // For an AI agent's client: it speaks to the browser that runs, and is no browser itself.
    if std::env::args().nth(1).as_deref() == Some("--mcp") {
        return agent::stdio(&data, std::env::args().any(|argument| argument == "--headless"));
    }
    // A browser that an agent has for itself: nobody sees it, and nothing of it is kept.
    let alone = agent::headless();
    if alone {
        agent::watch_parent();
    }
    if let Err(why) = std::fs::create_dir_all(&data) {
        dialogs::fatal(&format!("{}: {why}", data.display()));
        return glib::ExitCode::FAILURE;
    }
    crash::record();
    crash::watch(&data);
    if update::is_installing(&data) {
        return glib::ExitCode::SUCCESS; // The installer opens the browser when it is done.
    }
    let addresses: Vec<String> = apps::arguments(std::env::args_os().skip(1));
    match single::claim(&data, &addresses) {
        Ok(true) => {}
        Ok(false) => return glib::ExitCode::SUCCESS,
        Err(why) => {
            dialogs::fatal(&why);
            return glib::ExitCode::FAILURE;
        }
    }
    find_gstreamer(&data);
    if let Err(why) = webkit::load(&webkit_dir()) {
        dialogs::fatal(&why);
        return glib::ExitCode::FAILURE;
    }
    let gtk = adw::Application::builder().application_id(APP_ID).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    let shared: OnceCell<Rc<Shared>> = OnceCell::new();
    let profile = data.clone();
    gtk.connect_activate(move |gtk| {
        let shared = shared.get_or_init(|| {
            dialogs::give_parents(gtk);
            // Started for an app: its window is all there is to show, until the browser is asked for.
            apps::starts_alone(&data, &addresses);
            let browser = Browser::new(gtk, &data);
            let first: &Rc<Shared> = &browser;
            if alone {
                agent::sync(first);
                return Rc::clone(&browser);
            }
            browser.look_for_crashes(&[5]);
            browser.ask_for_reports();
            FIRST.set(Rc::downgrade(first));
            freeze::watch(&data, || {
                glib::MainContext::default().invoke(|| {
                    let front = FIRST.with_borrow(Weak::upgrade).and_then(|shared| shared.front());
                    if let Some(browser) = front {
                        browser.look_for_crashes(&[1]);
                    }
                });
            });
            browser.keep_updated();
            sync::start::<Shared>(&browser);
            agent::sync(first);
            Rc::clone(&browser)
        });
        let open = {
            let shared = Rc::downgrade(shared);
            move |addresses: Vec<String>| {
                let Some(shared) = shared.upgrade() else { return };
                let Some(addresses) = shared.open_apps(addresses) else { return };
                // Links from other programs are not for a private window.
                let any = shared.windows.borrow().last().cloned();
                let Some(browser) = shared.front().or_else(|| any.map(|private| private.open_window(false))) else { return };
                for address in &addresses {
                    let address = r3dbrowser_core::links::clean(&shared.settings.borrow(), address);
                    browser.open_or_fill(&address);
                }
                browser.present();
            }
        };
        open(addresses.clone());
        single::listen(&data, open);
    });
    let ended = gtk.run_with_args::<&str>(&[]);
    update::install(&profile, browser::RESTART.get());
    ended
}
