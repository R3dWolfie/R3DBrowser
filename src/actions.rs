//! Every command, in one table: menus, shortcuts and their settings page are all made from it.
use crate::browser::Browser;
use crate::dialogs;
use r3dbrowser_widgets::history_view;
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
    action("close-tab", "Close Tab", &["<Ctrl>w"], |b| b.close_tab()),
    action("close-window", "Close Window", &["<Ctrl><Shift>w"], |b| b.window.close()),
    action("reopen-tab", "Reopen Closed Tab", &["<Ctrl><Shift>t"], |b| b.reopen_closed()),
    action("pin-tab", "Pin or Unpin Tab", &[], |b| b.toggle_pin()),
    action("mute-tab", "Mute or Unmute Tab", &["<Ctrl>m"], |b| b.toggle_mute()),
    action("duplicate-tab", "Duplicate Tab", &[], |b| b.duplicate_tab()),
    action("sleep-tab", "Put Tab to Sleep", &[], |b| b.sleep_tab()),
    action("new-tab-right", "New Tab to the Right", &[], |b| b.new_tab_to_the_right()),
    action("close-other-tabs", "Close Other Tabs", &[], |b| b.close_other_tabs()),
    action("close-tabs-right", "Close Tabs to the Right", &[], |b| b.close_tabs_to_the_right()),
    action("move-tab-to-window", "Move Tab to New Window", &[], |b| b.move_tab_to_new_window()),
    action("new-group", "Add Tab to New Group", &[], |b| b.new_group()),
    action("ungroup-tab", "Remove Tab from Group", &[], |b| b.ungroup_tab()),
    action("next-tab", "Next Tab", &["<Ctrl>Tab", "<Ctrl>Page_Down"], |b| b.cycle_tab(true)),
    action("previous-tab", "Previous Tab", &["<Ctrl><Shift>Tab", "<Ctrl>Page_Up"], |b| b.cycle_tab(false)),
    action("move-tab-right", "Move Tab Right", &["<Ctrl><Shift>Page_Down"], |b| b.move_tab(true)),
    action("move-tab-left", "Move Tab Left", &["<Ctrl><Shift>Page_Up"], |b| b.move_tab(false)),
    action("tab-1", "Go to Tab 1", &["<Ctrl>1"], |b| b.select_tab(0)),
    action("tab-2", "Go to Tab 2", &["<Ctrl>2"], |b| b.select_tab(1)),
    action("tab-3", "Go to Tab 3", &["<Ctrl>3"], |b| b.select_tab(2)),
    action("tab-4", "Go to Tab 4", &["<Ctrl>4"], |b| b.select_tab(3)),
    action("tab-5", "Go to Tab 5", &["<Ctrl>5"], |b| b.select_tab(4)),
    action("tab-6", "Go to Tab 6", &["<Ctrl>6"], |b| b.select_tab(5)),
    action("tab-7", "Go to Tab 7", &["<Ctrl>7"], |b| b.select_tab(6)),
    action("tab-8", "Go to Tab 8", &["<Ctrl>8"], |b| b.select_tab(7)),
    action("last-tab", "Go to Last Tab", &["<Ctrl>9"], |b| b.select_last_tab()),
    action("close-duplicate-tabs", "Close Duplicate Tabs", &[], |b| b.close_duplicate_tabs()),
    action("archived-tabs", "Archived Tabs", &[], crate::browser::archived_tabs),
    action("tab-overview", "Tab Overview", &["<Ctrl><Shift>a"], |b| b.toggle_overview()),
    action("next-workspace", "Next Workspace", &["<Ctrl><Alt>Page_Down"], |b| b.cycle_workspace(true)),
    action("previous-workspace", "Previous Workspace", &["<Ctrl><Alt>Page_Up"], |b| b.cycle_workspace(false)),
    action("new-workspace", "New Workspace", &[], |b| b.new_workspace()),
    action("edit-workspace", "Edit Workspace", &[], |b| b.edit_workspace(b.workspace())),
    action("split-view", "Split View", &["<Ctrl><Alt>s"], |b| b.toggle_split()),
    action("vertical-tabs", "Vertical Tabs", &[], |b| b.app.change(|s| s.vertical_tabs = !s.vertical_tabs)),
    action("toggle-sidebar", "Show or Hide Tab Titles in the Sidebar", &["<Ctrl><Alt>z"], |b| {
        b.app.change(|s| s.sidebar_collapsed = !s.sidebar_collapsed)
    }),
    action("home", "Homepage", &["<Alt>Home"], |b| b.go_home()),
    action("address", "Go to Address Bar", &["<Ctrl>l", "F6"], |b| b.focus_address()),
    action("back", "Back", &["<Alt>Left"], |b| b.go_back()),
    action("forward", "Forward", &["<Alt>Right"], |b| b.with_view(|v| v.go_forward())),
    action("reload", "Reload", &["<Ctrl>r", "F5"], |b| b.reload(false)),
    action("reload-all", "Reload Without Cache", &["<Ctrl><Shift>r", "<Ctrl>F5"], |b| b.reload(true)),
    action("find", "Find in Page", &["<Ctrl>f"], |b| b.show_find()),
    action("translate-page", "Translate Page", &[], |b| b.translate_page()),
    action("summarize-kagi", "Summarize with Kagi", &["<Ctrl><Alt>k"], |b| b.summarize_page()),
    action("send-tab-to-device", "Send Tab to Device", &[], |b| b.choose_device()),
    action("qr-code", "QR Code for This Page", &[], |b| b.show_qr_code()),
    action("print", "Print", &["<Ctrl>p"], |b| b.print()),
    action("save-page", "Save Page As", &["<Ctrl>s"], |b| b.save_page()),
    action("screenshot", "Screenshot of Whole Page", &["<Ctrl><Shift>s"], |b| b.screenshot()),
    action("reader-view", "Reader View", &["<Ctrl><Alt>r"], |b| b.toggle_reader()),
    action("picture-in-picture", "Picture-in-Picture", &["<Ctrl><Alt>p"], |b| b.toggle_pip()),
    action("dark-site", "Dark Pages On or Off for This Site", &["<Ctrl><Alt>d"], |b| b.toggle_dark_site()),
    action("install-app", "Install as App", &[], |b| b.install_app()),
    action("bookmark", "Bookmark This Page", &["<Ctrl>d"], |b| b.toggle_bookmark()),
    action("agent-control", "Agent Control", &[], crate::browser::agent::preferences),
    action("bookmarks", "Bookmarks", &["<Ctrl><Shift>o"], dialogs::bookmarks),
    action("history", "History", &["<Ctrl>h"], history_view::show),
    action("clear-history", "Clear Recent History", &["<Ctrl><Shift>Delete"], |b| history_view::clear(b, || {})),
    action("downloads", "Downloads", &["<Ctrl><Shift>y"], |b| b.show_downloads()),
    action("task-manager", "Task Manager", &["<Shift>Escape"], crate::tasks::show),
    action("shortcuts", "Keyboard Shortcuts", &["<Ctrl>question"], crate::menu::shortcuts),
    action("about", "About R3DBrowser", &[], crate::menu::about),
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
    action("command-palette", "Command Palette", &["<Ctrl>k"], crate::palette::open),
    action("settings", "Settings", &["<Ctrl>comma"], |b| {
        crate::preferences::open(b, "general");
    }),
    action("passwords", "Passwords", &[], |b| {
        crate::preferences::open(b, "passwords");
    }),
    action("sync", "Sync", &[], |b| {
        crate::preferences::open(b, "sync");
    }),
    action("sync-now", "Sync Now", &[], |b| {
        let app = b.app.clone();
        glib::spawn_future_local(async move {
            match crate::sync::run(&app).await {
                Ok(()) => app.toast("Synced"),
                Err(problem) => app.toast(&problem),
            }
        });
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

    #[test]
    fn every_gesture_runs_a_command_that_exists() {
        for (_, gesture) in crate::gestures::GESTURES {
            if let Some(name) = gesture.action() {
                let action = ACTIONS.iter().find(|a| a.name == name);
                assert_eq!(action.map(|a| a.label), Some(gesture.label()), "{name}");
            }
        }
    }

    #[test]
    fn commands_are_called_what_both_versions_call_them() {
        for action in ACTIONS {
            assert_eq!(r3dbrowser_core::commands::label(action.name), action.label, "{}", action.name);
        }
        assert_eq!(r3dbrowser_core::commands::LABELS.len(), ACTIONS.len());
    }
}
