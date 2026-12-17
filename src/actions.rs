//! Every command, in one table: menus, shortcuts and their settings page are all made from it.
use crate::browser::Browser;
use crate::dialogs;
use gtk::glib;
use gtk::prelude::*;
use std::rc::Rc;
use webkit6::prelude::*;

pub struct Action {
    pub name: &'static str,
    pub label: &'static str,
    /// Default shortcuts.
    pub keys: &'static [&'static str],
    pub run: fn(&Rc<Browser>),
}

const fn action(
    name: &'static str,
    label: &'static str,
    keys: &'static [&'static str],
    run: fn(&Rc<Browser>),
) -> Action {
    Action { name, label, keys, run }
}

pub const ACTIONS: &[Action] = &[
    action("new-tab", "New Tab", &["<Ctrl>t"], |b| b.new_tab()),
    action("new-window", "New Window", &["<Ctrl>n"], |b| {
        let window = b.app.open_window(false);
        window.new_tab();
        window.window.present();
    }),
    action("new-private-window", "New Private Window", &["<Ctrl><Shift>p"], |b| {
        let window = b.app.open_window(true);
        window.open("", true);
        window.window.present();
    }),
    action("close-tab", "Close Tab", &["<Ctrl>w"], |b| b.close_current()),
    action("close-window", "Close Window", &["<Ctrl><Shift>w"], |b| b.window.close()),
    action("reopen-tab", "Reopen Closed Tab", &["<Ctrl><Shift>t"], |b| b.reopen_closed()),
    action("pin-tab", "Pin or Unpin Tab", &[], |b| b.toggle_pin()),
    action("home", "Homepage", &["<Alt>Home"], |b| b.go_home()),
    action("address", "Go to Address Bar", &["<Ctrl>l", "F6"], |b| b.focus_address()),
    action("back", "Back", &["<Alt>Left"], |b| b.with_view(|v| v.go_back())),
    action("forward", "Forward", &["<Alt>Right"], |b| b.with_view(|v| v.go_forward())),
    action("reload", "Reload", &["<Ctrl>r", "F5"], |b| b.with_view(|v| v.reload())),
    action("reload-all", "Reload Without Cache", &["<Ctrl><Shift>r", "<Ctrl>F5"], |b| {
        b.with_view(|v| v.reload_bypass_cache())
    }),
    action("find", "Find in Page", &["<Ctrl>f"], |b| b.show_find()),
    action("print", "Print", &["<Ctrl>p"], |b| b.print()),
    action("save-page", "Save Page As", &["<Ctrl>s"], |b| b.save_page()),
    action("bookmark", "Bookmark This Page", &["<Ctrl>d"], |b| b.toggle_bookmark()),
    action("agent-control", "Agent Control", &[], crate::browser::agent::preferences),
    action("bookmarks", "Bookmarks", &["<Ctrl><Shift>o"], dialogs::bookmarks),
    action("import", "Import from Another Browser", &[], dialogs::import),
    action("update-filters", "Update Ad Blocker", &[], |b| {
        let app = b.app.clone();
        glib::spawn_future_local(async move { app.update_filters(true).await });
    }),
    action("zoom-in", "Zoom In", &["<Ctrl>plus", "<Ctrl>equal"], |b| b.zoom(Some(1.1))),
    action("zoom-out", "Zoom Out", &["<Ctrl>minus"], |b| b.zoom(Some(1.0 / 1.1))),
    action("zoom-reset", "Reset Zoom", &["<Ctrl>0"], |b| b.zoom(None)),
    action("fullscreen", "Full Screen", &["F11"], |b| b.window.set_fullscreened(!b.window.is_fullscreen())),
    action("inspect", "Developer Tools", &["F12", "<Ctrl><Shift>i"], |b| {
        b.with_view(|v| {
            if let Some(inspector) = v.inspector() {
                inspector.show();
            }
        })
    }),
    action("settings", "Settings", &["<Ctrl>comma"], |b| {
        crate::preferences::open(b, "general");
    }),
    action("passwords", "Passwords", &[], |b| {
        crate::preferences::open(b, "passwords");
    }),
    action("extensions", "Extensions", &[], |b| {
        crate::preferences::open(b, "extensions");
    }),
    action("check-for-updates", "Check for Updates", &[], |b| crate::update::check_now(&b.app)),
    action("quit", "Quit", &["<Ctrl>q"], |b| b.app.quit()),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_default_shortcuts_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for action in ACTIONS {
            assert!(seen.insert(action.name), "{} is listed twice", action.name);
            for key in action.keys {
                assert!(seen.insert(key), "{key} is used twice");
            }
        }
    }
}
