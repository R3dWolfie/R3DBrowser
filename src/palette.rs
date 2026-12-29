//! The command palette of this version: what there is to find here, and what finding it does.
//! The palette itself is shared with the Windows version.
use crate::actions::{ACTIONS, Action};
use crate::browser::Browser;
use crate::{history, menu, preferences};
use adw::prelude::*;
use gtk::{gio, glib};
#[cfg(test)]
pub use r3dbrowser_widgets::palette::{LISTED, Palette, current};
use r3dbrowser_widgets::palette::{self, Item};
use std::rc::{Rc, Weak};

enum What {
    Command(&'static Action),
    Tab(Weak<Browser>, glib::WeakRef<adw::TabPage>),
    /// A page of the settings, by name.
    Settings(&'static str),
    Workspace(u32),
    /// A tab in the archive, by its number there.
    Archived(i64),
}


/// Everything there is to find, in the order shown before anything is typed.
fn items(browser: &Rc<Browser>) -> (Vec<Item>, Vec<What>) {
    let themed = |name: &str| Some(gio::ThemedIcon::new(name).upcast::<gio::Icon>());
    let (mut items, mut whats) = (Vec::new(), Vec::new());
    let mut add = |icon, symbol, title: String, detail: String, hint: String, what| {
        items.push(Item { icon, symbol, title, detail, hint });
        whats.push(what);
    };
    for action in ACTIONS.iter().filter(|a| a.name != "command-palette") {
        let keys = browser.app.keys(action.name);
        let hint = keys.first().and_then(|k| menu::shortcut_label(k)).unwrap_or_default();
        add(themed("system-run-symbolic"), true, action.label.into(), String::new(), hint, What::Command(action));
    }
    let workspaces = browser.app.workspaces.all();
    let windows = browser.app.windows.borrow().clone();
    // This window's tabs first, and of those the ones of the workspace on screen.
    let (here, others): (Vec<_>, Vec<_>) = windows.iter().partition(|w| Rc::ptr_eq(w, browser));
    for window in here.into_iter().chain(others) {
        let (shown, hidden): (Vec<_>, Vec<_>) = window.all_pages().into_iter().partition(|t| t.workspace() == window.workspace());
        for tab in shown.into_iter().chain(hidden) {
            let page = tab.page();
            let what = What::Tab(Rc::downgrade(window), page.downgrade());
            let detail = history::shown(&tab.uri()).0;
            let icon = page.icon().or_else(|| themed("tab-new-symbolic"));
            // A tab of another workspace says which; choosing it goes there.
            let elsewhere = workspaces.iter().find(|w| w.id == tab.workspace() && w.id != window.workspace());
            let hint = match elsewhere {
                _ if window.private => "Private tab".to_string(),
                Some(workspace) => format!("Tab in {}", workspace.label()),
                None => "Tab".to_string(),
            };
            add(icon, false, page.title().into(), detail, hint, what);
        }
    }
    if !browser.private {
        for workspace in workspaces.iter().filter(|w| workspaces.len() > 1 && w.id != browser.workspace()) {
            let title = format!("Switch to {}", workspace.label());
            add(themed("view-paged-symbolic"), true, title, String::new(), "Workspace".into(), What::Workspace(workspace.id));
        }
        // Read once, as the palette opens. A private window is shown nothing of what was open before.
        for tab in browser.app.store.archived().unwrap_or_default() {
            let detail = history::shown(&tab.url).0;
            let title = if tab.title.is_empty() { detail.clone() } else { tab.title };
            let icon = themed("document-open-recent-symbolic");
            add(icon, true, title, detail, "Archived tab".into(), What::Archived(tab.id));
        }
    }
    // Pages that are commands too, such as Passwords, are in the list already.
    for (name, title, icon) in preferences::PAGES.iter().filter(|p| ACTIONS.iter().all(|a| a.name != p.0)) {
        add(themed(icon), true, title.to_string(), String::new(), "Settings".into(), What::Settings(*name));
    }
    (items, whats)
}

/// Opens the palette over a window, or closes it if it is open there.
pub fn open(browser: &Rc<Browser>) {
    if palette::close(Rc::as_ptr(browser).addr()) {
        return;
    }
    let Some(parent) = browser.window.content() else { return };
    let (items, whats) = items(browser);
    let window = Rc::downgrade(browser);
    palette::open(&parent, Rc::as_ptr(browser).addr(), items, true, move |item, query| {
        let Some(browser) = window.upgrade() else { return };
        match item.and_then(|item| whats.get(item)) {
            Some(What::Command(action)) => gio::prelude::ActionGroupExt::activate_action(&browser.window, action.name, None),
            Some(What::Tab(window, page)) => {
                if let (Some(window), Some(page)) = (window.upgrade(), page.upgrade()) {
                    window.show_page(&page);
                    window.window.present();
                }
            }
            Some(What::Workspace(id)) => browser.show_workspace(*id),
            Some(What::Archived(id)) => browser.app.reopen_archived(&browser, *id),
            Some(What::Settings(page)) => {
                preferences::open(&browser, page);
            }
            None => preferences::open(&browser, "general").find(query),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, page, pause, serve, until};
    use webkit6::prelude::*;

    #[gtk::test]
    #[ignore]
    fn the_palette_runs_commands_and_finds_tabs_and_settings() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| page(message, &format!("<!doctype html><title>Page {}</title>", &path[1..])));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            for name in ["apple", "pear"] {
                browser.open(&format!("{base}/{name}"), true);
                let view = browser.current_view().unwrap();
                until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == format!("Page {name}"))).await;
            }
            let other = app.open_window(false);
            other.window.present();
            other.open(&format!("{base}/plum"), true);
            until("the other window's page", || other.pages()[0].page().title() == "Page plum").await;
            browser.window.present();

            let palette = async |text: &str| {
                gio::prelude::ActionGroupExt::activate_action(&browser.window, "command-palette", None);
                let palette = current().expect("Command Palette opens it");
                until("the palette", || palette.popover.is_mapped()).await;
                palette.entry.set_text(text);
                palette
            };
            let closed = async |palette: Rc<Palette>| {
                let weak = Rc::downgrade(&palette);
                drop(palette);
                until("the palette to be dropped", || weak.upgrade().is_none()).await;
            };

            // A command, by its first letters.
            let open = palette("vert").await;
            assert_eq!(open.titles(), ["Vertical Tabs"]);
            assert!(open.entry.focus_child().is_some(), "typing goes into the field");
            testing::shot("palette").await;
            if std::env::var("SHOTS").is_ok() {
                open.entry.set_text("tab");
                app.change(|s| s.scheme = crate::settings::Scheme::Light);
                testing::shot("palette-light").await;
                app.change(|s| s.scheme = crate::settings::Scheme::Dark);
                open.entry.set_text("vert");
            }
            open.entry.emit_activate();
            assert!(app.settings.borrow().vertical_tabs);
            assert!(current().is_none());
            closed(open).await;

            // Everything is there before typing, with shortcuts, and the arrows move.
            let open = palette("").await;
            assert_eq!(open.rows.borrow().len(), LISTED);
            assert_eq!(open.titles()[..2], ["New Tab", "New Window"]);
            assert!(!open.items.iter().any(|i| i.title == "Command Palette"));
            assert!(open.items.iter().any(|i| i.title == "New Tab" && i.hint == "Ctrl+T"));
            open.step(1);
            open.step(1);
            open.step(-1);
            assert_eq!(open.list.selected_row().unwrap().index(), 1);
            testing::shot("palette-all").await;
            // Again closes it.
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "command-palette", None);
            closed(open).await;

            // A tab of this window, and one of another.
            let open = palette("apple").await;
            assert_eq!(open.titles(), ["Page apple"]);
            open.entry.emit_activate();
            assert_eq!(browser.current().unwrap().page().title(), "Page apple");
            closed(open).await;
            let open = palette("plum").await;
            open.list.row_at_index(0).unwrap().activate();
            until("the other window", || other.window.is_active()).await;
            closed(open).await;
            browser.window.present();
            pause(300).await;

            // A page of the settings, and words for the search of the settings.
            let open = palette("appear").await;
            assert_eq!(open.titles(), ["Appearance"]);
            open.entry.emit_activate();
            closed(open).await;
            let prefs = preferences::current().expect("the settings window");
            assert_eq!(prefs.page().as_deref(), Some("appearance"));
            prefs.window.close();
            pause(300).await;
            let open = palette("autoplay").await;
            assert_eq!(open.titles(), [] as [&str; 0]);
            open.entry.emit_activate();
            closed(open).await;
            let prefs = preferences::current().expect("the settings window");
            until("the settings found", || prefs.page().as_deref() == Some("privacy")).await;
            prefs.window.close();
        });
    }

    #[gtk::test]
    #[ignore]
    fn the_palette_goes_to_other_workspaces_and_into_the_archive() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| page(message, &format!("<!doctype html><title>Page {}</title>", &path[1..])));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.open(&format!("{base}/apple"), true);
            let view = browser.current_view().unwrap();
            until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == "Page apple")).await;
            let apple = browser.current().unwrap();
            let work = app.workspaces.add("Work").unwrap().id;
            app.workspaces_changed();
            browser.show_workspace(work);
            browser.open(&format!("{base}/pear"), true);
            let view = browser.current_view().unwrap();
            until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == "Page pear")).await;
            app.store.archive(&format!("{base}/quince"), "Page quince", Some(3), crate::workspaces::HOME, history::now(), 500).unwrap();

            let palette = async |text: &str| {
                gio::prelude::ActionGroupExt::activate_action(&browser.window, "command-palette", None);
                let palette = current().expect("Command Palette opens it");
                until("the palette", || palette.popover.is_mapped()).await;
                palette.entry.set_text(text);
                palette
            };
            let closed = async |palette: Rc<Palette>| {
                let weak = Rc::downgrade(&palette);
                drop(palette);
                until("the palette to be dropped", || weak.upgrade().is_none()).await;
            };

            // A tab of another workspace is found, says where it is, and choosing it goes there.
            let open = palette("page").await;
            assert_eq!(open.titles()[..3], ["Page pear", "Page apple", "Page quince"]);
            assert_eq!(open.hints()[..3], ["Tab", "Tab in Home", "Archived tab"]);
            testing::shot("palette-workspaces").await;
            open.entry.set_text("apple");
            open.entry.emit_activate();
            assert_eq!(browser.workspace(), crate::workspaces::HOME);
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &apple));
            closed(open).await;

            // A workspace by its name, and the commands.
            let open = palette("switch work").await;
            assert_eq!((open.titles(), open.hints()), (vec!["Switch to Work".to_string()], vec!["Workspace".to_string()]));
            open.entry.emit_activate();
            assert_eq!(browser.workspace(), work);
            closed(open).await;
            let open = palette("workspace").await;
            let found = open.titles();
            for command in ["New Workspace", "Next Workspace", "Previous Workspace", "Edit Workspace"] {
                assert!(found.iter().any(|title| title == command), "{command} is not among {found:?}");
            }
            open.popover.popdown();
            closed(open).await;
            for command in ["Tab Overview", "Close Duplicate Tabs", "Archived Tabs"] {
                let open = palette(command).await;
                assert_eq!(open.titles().first().map(String::as_str), Some(command));
                open.popover.popdown();
                closed(open).await;
            }

            // An archived tab opens again where it was: in its workspace and its container.
            let open = palette("quince").await;
            assert_eq!(open.hints(), ["Archived tab"]);
            open.entry.emit_activate();
            assert_eq!(browser.workspace(), crate::workspaces::HOME);
            let front = browser.current().unwrap();
            assert_eq!((front.uri(), front.container()), (format!("{base}/quince"), Some(3)));
            assert!(app.store.archived().unwrap().is_empty());
            closed(open).await;

            // A private window is shown neither the archive nor the workspaces.
            app.store.archive(&format!("{base}/quince"), "Page quince", None, work, history::now(), 500).unwrap();
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            pause(300).await;
            gio::prelude::ActionGroupExt::activate_action(&private.window, "command-palette", None);
            let open = current().unwrap();
            assert!(!open.items.iter().any(|i| i.hint == "Archived tab" || i.hint == "Workspace"));
            open.popover.popdown();
        });
    }
}
