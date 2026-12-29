//! The command palette of this version: what there is to find here, and what finding it does.
//! The palette itself is shared with the Linux version.
use crate::browser::{Browser, commands, keys_of};
use crate::settings_window;
use adw::prelude::*;
use gtk::{gio, glib};
use r3dbrowser_core::history;
use r3dbrowser_widgets::palette::{self, Item, shortcut_label};
use std::rc::{Rc, Weak};

/// The pages of the settings window, by the name it knows them by.
const SETTINGS: &[(&str, &str, &str)] = &[
    ("general", "General", "preferences-system-symbolic"),
    ("sync", "Sync", "emblem-synchronizing-symbolic"),
    ("extensions", "Extensions", "application-x-addon-symbolic"),
];

enum What {
    Command(&'static str),
    Tab(Weak<Browser>, glib::WeakRef<adw::TabPage>),
    Workspace(u32),
    /// An archived tab, by its number in the archive.
    Archived(i64),
    /// A page of the settings, by name.
    Settings(&'static str),
}

/// Everything there is to find, in the order shown before anything is typed.
fn items(browser: &Rc<Browser>) -> (Vec<Item>, Vec<What>) {
    let themed = |name: &str| Some(gio::ThemedIcon::new(name).upcast::<gio::Icon>());
    let (mut items, mut whats) = (Vec::new(), Vec::new());
    let mut add = |icon, symbol, title: String, detail: String, hint: String, what| {
        items.push(Item { icon, symbol, title, detail, hint });
        whats.push(what);
    };
    // Those without words of their own are for a menu or a button alone.
    // Vertical tabs are a switch of the settings as well, and so not in the table of commands.
    for name in commands().chain(["vertical-tabs"]).filter(|name| *name != "command-palette" && browser.has_command(name)) {
        let title = r3dbrowser_core::commands::label(name);
        if !title.is_empty() {
            let hint = keys_of(name).first().and_then(|keys| shortcut_label(keys)).unwrap_or_default();
            add(themed("system-run-symbolic"), true, title.into(), String::new(), hint, What::Command(name));
        }
    }
    let workspaces = browser.workspaces.all();
    // This window's tabs first, and of those the ones of the workspace on screen.
    let windows = browser.windows.borrow().clone();
    let (here, others): (Vec<_>, Vec<_>) = windows.iter().partition(|window| Rc::ptr_eq(window, browser));
    for window in here.into_iter().chain(others) {
        let (shown, hidden): (Vec<_>, Vec<_>) = window.all_pages().into_iter().filter(|tab| !tab.is_blank()).partition(|tab| window.in_view(tab));
        for tab in shown.into_iter().chain(hidden) {
            let page = tab.page();
            let icon = page.icon().or_else(|| themed("tab-new-symbolic"));
            // A tab of another workspace says which; choosing it goes there.
            let elsewhere = workspaces.iter().find(|workspace| workspace.id == tab.more.workspace.get() && !window.in_view(&tab));
            let hint = match elsewhere {
                _ if window.private => "Private tab".to_string(),
                Some(workspace) => format!("Tab in {}", workspace.label()),
                None => "Tab".to_string(),
            };
            add(icon, false, page.title().into(), history::shown(&tab.uri()).0, hint, What::Tab(Rc::downgrade(window), page.downgrade()));
        }
    }
    if browser.normal() {
        for workspace in workspaces.iter().filter(|workspace| workspaces.len() > 1 && workspace.id != browser.workspace()) {
            let title = format!("Switch to {}", workspace.label());
            add(themed("view-paged-symbolic"), true, title, String::new(), "Workspace".into(), What::Workspace(workspace.id));
        }
    }
    if !browser.private {
        // Read once, as the palette opens. A private window is shown nothing of what was open before.
        for tab in browser.store.archived().unwrap_or_default() {
            let detail = history::shown(&tab.url).0;
            let title = if tab.title.is_empty() { detail.clone() } else { tab.title };
            add(themed("document-open-recent-symbolic"), true, title, detail, "Archived tab".into(), What::Archived(tab.id));
        }
    }
    // Pages that are commands too, such as Extensions, are in the list already.
    for (name, title, icon) in SETTINGS.iter().filter(|page| commands().all(|command| command != page.0)) {
        add(themed(icon), true, title.to_string(), String::new(), "Settings".into(), What::Settings(name));
    }
    (items, whats)
}

/// Opens the palette over a window, or closes it if it is open there.
pub fn open(browser: &Rc<Browser>) {
    if palette::close(Rc::as_ptr(browser).addr()) {
        return;
    }
    let Some(parent) = browser.window().content() else { return };
    let (items, whats) = items(browser);
    let window = Rc::downgrade(browser);
    // The keyboard is with the page until the browser's own window takes it.
    browser.take_keyboard();
    let palette = palette::open(&parent, Rc::as_ptr(browser).addr(), items, false, move |item, _| {
        let Some(browser) = window.upgrade() else { return };
        match item.and_then(|item| whats.get(item)) {
            Some(What::Command(name)) => gio::prelude::ActionGroupExt::activate_action(browser.window(), name, None),
            Some(What::Tab(window, page)) => {
                if let (Some(window), Some(tab)) = (window.upgrade(), page.upgrade()) {
                    if let Some(tab) = window.tab_of(&tab) {
                        window.show_tab(&tab);
                    }
                    window.present();
                }
            }
            Some(What::Workspace(id)) => browser.show_workspace(*id),
            Some(What::Archived(id)) => browser.reopen_archived(*id),
            Some(What::Settings(page)) => settings_window::open(&browser, page),
            None => {}
        }
    });
    // Once it has closed, by a choice or without one, the page has the keyboard again.
    let window = Rc::downgrade(browser);
    palette.popover.connect_closed(move |_| {
        if let Some(browser) = window.upgrade() {
            browser.settle_keyboard();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_of_this_version_are_called_what_linux_calls_them() {
        // What has no words is only ever a button or a line of a tab's menu.
        let unnamed: Vec<&str> = commands().filter(|name| r3dbrowser_core::commands::label(name).is_empty()).collect();
        assert_eq!(unnamed, ["tab-reload", "reload-or-stop"]);
        assert!(SETTINGS.iter().any(|page| page.0 == "general"));
    }
}
