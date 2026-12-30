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

/// What a command runs here. Its label and default shortcuts are the same in every version of the
/// browser, so they are in `core/src/commands.rs`, where a name must be for this to compile.
const fn action(name: &'static str, run: fn(&Rc<Browser>)) -> Action {
    let command = r3dbrowser_core::commands::named(name);
    Action { name: command.name, label: command.label, keys: command.keys, run }
}

pub const ACTIONS: &[Action] = &[
    action("new-tab", |b| b.new_tab()),
    action("new-window", |b| {
        let window = b.app.open_window(false);
        window.new_tab();
        window.window.present();
    }),
    action("new-private-window", |b| {
        let window = b.app.open_window(true);
        window.open("", true);
        window.window.present();
    }),
    action("close-tab", |b| b.close_tab()),
    action("close-window", |b| b.window.close()),
    action("reopen-tab", |b| b.reopen_closed()),
    action("pin-tab", |b| b.toggle_pin()),
    action("mute-tab", |b| b.toggle_mute()),
    action("duplicate-tab", |b| b.duplicate_tab()),
    action("sleep-tab", |b| b.sleep_tab()),
    action("new-tab-right", |b| b.new_tab_to_the_right()),
    action("close-other-tabs", |b| b.close_other_tabs()),
    action("close-tabs-right", |b| b.close_tabs_to_the_right()),
    action("move-tab-to-window", |b| b.move_tab_to_new_window()),
    action("new-group", |b| b.new_group()),
    action("ungroup-tab", |b| b.ungroup_tab()),
    action("next-tab", |b| b.cycle_tab(true)),
    action("previous-tab", |b| b.cycle_tab(false)),
    action("move-tab-right", |b| b.move_tab(true)),
    action("move-tab-left", |b| b.move_tab(false)),
    action("tab-1", |b| b.select_tab(0)),
    action("tab-2", |b| b.select_tab(1)),
    action("tab-3", |b| b.select_tab(2)),
    action("tab-4", |b| b.select_tab(3)),
    action("tab-5", |b| b.select_tab(4)),
    action("tab-6", |b| b.select_tab(5)),
    action("tab-7", |b| b.select_tab(6)),
    action("tab-8", |b| b.select_tab(7)),
    action("last-tab", |b| b.select_last_tab()),
    action("close-duplicate-tabs", |b| b.close_duplicate_tabs()),
    action("archived-tabs", crate::browser::archived_tabs),
    action("tab-overview", |b| b.toggle_overview()),
    action("next-workspace", |b| b.cycle_workspace(true)),
    action("previous-workspace", |b| b.cycle_workspace(false)),
    action("new-workspace", |b| b.new_workspace()),
    action("edit-workspace", |b| b.edit_workspace(b.workspace())),
    action("split-view", |b| b.toggle_split()),
    action("vertical-tabs", |b| b.app.change(|s| s.vertical_tabs = !s.vertical_tabs)),
    action("toggle-sidebar", |b| {
        b.app.change(|s| s.sidebar_collapsed = !s.sidebar_collapsed)
    }),
    action("home", |b| b.go_home()),
    action("address", |b| b.focus_address()),
    action("back", |b| b.go_back()),
    action("forward", |b| b.with_view(|v| v.go_forward())),
    action("reload", |b| b.reload(false)),
    action("reload-all", |b| b.reload(true)),
    action("find", |b| b.show_find()),
    action("translate-page", |b| b.translate_page()),
    action("summarize-kagi", |b| b.summarize_page()),
    action("send-tab-to-device", |b| b.choose_device()),
    action("qr-code", |b| b.show_qr_code()),
    action("print", |b| b.print()),
    action("save-pdf", |b| b.save_pdf()),
    action("save-page", |b| b.save_page()),
    action("screenshot", |b| b.screenshot()),
    action("reader-view", |b| b.toggle_reader()),
    action("picture-in-picture", |b| b.toggle_pip()),
    action("dark-site", |b| b.toggle_dark_site()),
    action("install-app", |b| b.install_app()),
    action("bookmark", |b| b.toggle_bookmark()),
    action("agent-control", crate::browser::agent::preferences),
    action("bookmarks", r3dbrowser_widgets::bookmarks::show),
    action("history", history_view::show),
    action("clear-history", |b| history_view::clear(b, || {})),
    action("downloads", |b| b.show_downloads()),
    action("task-manager", crate::tasks::show),
    action("shortcuts", crate::menu::shortcuts),
    action("about", crate::menu::about),
    action("import", dialogs::import),
    action("update-filters", |b| {
        let app = b.app.clone();
        glib::spawn_future_local(async move { app.update_filters(true).await });
    }),
    action("zoom-in", |b| b.zoom(Some(1.1))),
    action("zoom-out", |b| b.zoom(Some(1.0 / 1.1))),
    action("zoom-reset", |b| b.zoom(None)),
    action("fullscreen", |b| b.window.set_fullscreened(!b.window.is_fullscreen())),
    action("inspect", |b| {
        b.with_view(|v| {
            // Pressed again it closes them, unless they are in a window of their own.
            match v.inspector() {
                Some(inspector) if inspector.is_attached() => inspector.close(),
                Some(inspector) => inspector.show(),
                None => (),
            }
        })
    }),
    action("command-palette", crate::palette::open),
    action("settings", |b| {
        crate::preferences::open(b, "general");
    }),
    action("passwords", |b| {
        crate::preferences::open(b, "passwords");
    }),
    action("sync", |b| {
        crate::preferences::open(b, "sync");
    }),
    action("sync-now", |b| {
        let app = b.app.clone();
        glib::spawn_future_local(async move {
            match crate::sync::run(&app).await {
                Ok(()) => app.toast("Synced"),
                Err(problem) => app.toast(&problem),
            }
        });
    }),
    action("extensions", |b| {
        crate::preferences::open(b, "extensions");
    }),
    action("check-for-updates", |b| crate::update::check_now(&b.app)),
    action("quit", |b| b.app.quit()),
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
        // This version has every command there is, in the order the shortcuts page lists them.
        let shared: Vec<&str> = r3dbrowser_core::commands::COMMANDS.iter().map(|command| command.name).collect();
        assert_eq!(ACTIONS.iter().map(|action| action.name).collect::<Vec<_>>(), shared);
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
        assert_eq!(r3dbrowser_core::commands::COMMANDS.len(), ACTIONS.len());
    }
}
