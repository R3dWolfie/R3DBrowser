//! Tidying a window's tabs: closing duplicates, closing tabs left alone for long into the
//! archive, and the list of archived tabs. The rules are in `crate::tidy`.
use super::{Browser, Tab};
use crate::app::App;
use crate::store::Archived;
use crate::tidy::{self, Idle, Twin};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{glib, pango};
use std::rc::Rc;
use std::time::Duration;
use webkit6::prelude::*;

impl Browser {
    /// Closes the tabs of this workspace that show a page another tab shows too.
    pub fn close_duplicate_tabs(self: &Rc<Self>) {
        let tabs = self.pages();
        // An extension's page is not a page to tidy away.
        let uris: Vec<String> = tabs.iter().map(|t| if t.extension.borrow().is_some() { String::new() } else { t.uri() }).collect();
        let mut twins: Vec<Twin> = vec![];
        for (tab, uri) in tabs.iter().zip(&uris) {
            // What is on screen stays too: it is the one being used.
            let kept = tab.page.is_pinned() || tab.edited.get() || self.on_screen(tab);
            twins.push(Twin { uri, container: tab.container.get(), used: tab.used.get(), kept });
        }
        let close: Vec<Rc<Tab>> = tidy::duplicates(&twins).into_iter().map(|at| tabs[at].clone()).collect();
        if close.is_empty() {
            return self.toast("No duplicate tabs");
        }
        self.clear_selection();
        let count = close.len();
        self.close_together(close);
        // Ahead of any other message: Undo is of use now.
        let toast = adw::Toast::builder()
            .title(tidy::closed_message(count))
            .use_markup(false)
            .button_label("Undo")
            .priority(adw::ToastPriority::High)
            .timeout(8)
            .build();
        toast.connect_button_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.reopen_closed()
        ));
        self.ui.toasts.add_toast(toast);
    }

    /// Whether a tab stays however long it is left alone.
    fn never_archived(&self, tab: &Tab) -> bool {
        let uri = tab.uri();
        let busy = tab.view().is_some_and(|view| {
            let off = webkit6::MediaCaptureState::None;
            view.is_playing_audio()
                || view.camera_capture_state() != off
                || view.microphone_capture_state() != off
                || view.display_capture_state() != off
        });
        let kept_awake = self.app.settings.borrow().never_sleeps(&super::host(&uri));
        // Closing would lose what was typed, and an agent's or an extension's tab is not ours to close.
        let in_use = tab.edited.get() || tab.controlled() || tab.extension.borrow().is_some();
        self.private || uri.is_empty() || tab.page.is_pinned() || self.on_screen(tab) || busy || kept_awake || in_use
    }

    /// Closes the tabs not used for `after` seconds into the archive. `now` is the archive's
    /// clock, and `running` how long the browser has run since it started or the computer woke.
    /// Returns how many went.
    pub(crate) fn archive_idle_tabs(&self, now: u64, after: u64, running: Duration) -> usize {
        // An app's page is the app: out of sight for a week it sleeps, but stays open.
        if !self.normal() {
            return 0;
        }
        let tabs = self.tabs.borrow().clone();
        let idle: Vec<Idle> = tabs.iter().map(|tab| Idle { used: tab.used.get(), exempt: self.never_archived(tab) }).collect();
        let due = tidy::overdue(&idle, now, after, running);
        for tab in due.iter().map(|at| &tabs[*at]) {
            let (uri, title) = (tab.uri(), tab.page.title());
            let stored = self.app.store.archive(&uri, &title, tab.container.get(), tab.workspace.get(), crate::history::now(), tidy::ARCHIVE_SIZE);
            // A tab that could not be noted stays open.
            if stored.is_ok() {
                self.close(tab);
                // It is in the archive, not among the tabs just closed.
                self.closed.borrow_mut().pop();
            }
        }
        due.len()
    }

    #[cfg(test)]
    pub(crate) fn set_used(&self, tab: &Tab, used: u64) {
        tab.used.set(used);
    }
}

impl App {
    /// The archive's clock, in seconds. See `tidy::Clock`.
    pub fn now(&self) -> u64 {
        self.clock.get().age
    }

    /// Opens an archived tab again where it was, in its workspace and container, and takes it out
    /// of the archive. A private window has neither, so its tabs come back in a normal one.
    pub fn reopen_archived(self: &Rc<Self>, window: &Rc<Browser>, id: i64) {
        let Some(tab) = self.store.unarchive(id) else { return };
        let window = if window.normal() { window.clone() } else { self.front() };
        window.show_workspace(tab.workspace);
        // In the new tab in front, if there is one: a workspace that was left empty has just got one.
        match window.current().filter(|front| front.uri().is_empty() && front.view().is_none()) {
            Some(blank) => {
                window.set_container(&blank, tab.container);
                window.navigate(&tab.url);
            }
            None => window.open_in(tab.container, &tab.url, true),
        }
        window.window.present();
    }
}

/// One line of the list: the page, when it was archived and where, and what to do with it.
fn row(browser: &Rc<Browser>, tab: &Archived, list: &gtk::ListBox) -> gtk::ListBoxRow {
    let app = &browser.app;
    let (shown, _) = crate::history::shown(&tab.url);
    let title = if tab.title.is_empty() { shown.as_str() } else { tab.title.as_str() };
    let name = gtk::Label::builder().label(title).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
    let mut detail = vec![shown.clone(), tidy::ago(tab.archived, crate::history::now())];
    // Where it was says something only when there is more than one place.
    detail.extend(app.workspaces.get(tab.workspace).filter(|_| app.workspaces.all().len() > 1).map(|w| w.label().to_string()));
    detail.extend(tab.container.and_then(|id| app.containers.get(id)).map(|c| c.label().to_string()));
    let address = gtk::Label::builder().label(detail.join(" · ")).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).css_classes(["address"]).build();
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
    text.append(&name);
    text.append(&address);
    let reopen = gtk::Button::builder().label("Reopen").valign(gtk::Align::Center).css_classes(["flat"]).build();
    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Remove")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&app.icons.widget(&tab.url, 16));
    line.append(&text);
    line.append(&reopen);
    line.append(&remove);
    let row = gtk::ListBoxRow::builder().child(&line).build();
    let id = tab.id;
    reopen.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        row,
        move |_| {
            // The list closes: the tab is in front now.
            if let Some(dialog) = row.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
                dialog.close();
            }
            browser.app.reopen_archived(&browser, id);
        }
    ));
    remove.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        list,
        #[weak]
        row,
        move |_| {
            browser.app.store.unarchive(id);
            list.remove(&row);
        }
    ));
    row
}

/// The list of archived tabs, newest first. Made when it opens, gone when it closes.
pub fn archived_tabs(browser: &Rc<Browser>) {
    if browser.private {
        // A private window is shown nothing of what was open before.
        return browser.toast("Archived tabs are listed in a normal window");
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["history", "archive"]).build();
    let empty = adw::StatusPage::builder().icon_name("document-open-recent-symbolic").title("No Archived Tabs").build();
    let days = browser.app.settings.borrow().archive_days;
    empty.set_description(Some(&match days {
        0 => "Tabs are not archived. Settings > General can close tabs you have not used for a while and list them here.".to_string(),
        1 => "Tabs you have not used for a day are closed and listed here.".to_string(),
        days => format!("Tabs you have not used for {days} days are closed and listed here."),
    }));
    list.set_placeholder(Some(&empty));
    for tab in browser.app.store.archived().unwrap_or_default() {
        list.append(&row(browser, &tab, &list));
    }
    let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
    let clear = gtk::Button::builder().label("Clear All").build();
    clear.set_sensitive(list.row_at_index(0).is_some());
    let header = adw::HeaderBar::new();
    header.pack_end(&clear);
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title("Archived Tabs").content_width(680).content_height(560).child(&toolbar).build();
    clear.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        list,
        move |clear| {
            if let Err(e) = browser.app.store.clear_archive() {
                return browser.app.toast(&format!("Could not clear the archive: {e:#}"));
            }
            r3dbrowser_widgets::clear(&list);
            clear.set_sensitive(false);
        }
    ));
    dialog.present(Some(&browser.window));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, page, pause, serve, until};
    use crate::workspaces::HOME;

    const DAY: u64 = 24 * 60 * 60;

    fn titles(browser: &Browser) -> String {
        browser.pages().iter().map(|t| t.page.title().to_string()).collect::<Vec<_>>().join(",")
    }

    fn act(browser: &Browser, action: &str) {
        gtk::gio::prelude::ActionGroupExt::activate_action(&browser.window, action, None);
    }

    fn served() -> (soup::Server, String, Rc<std::cell::RefCell<Vec<String>>>) {
        serve(|path, message| page(message, &format!("<!doctype html><title>Tab {}</title><body>page", &path[1..])))
    }

    /// The toast on screen, by its text.
    fn toast(browser: &Browser) -> Option<gtk::Widget> {
        let mut stack = vec![browser.ui.toasts.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = stack.pop() {
            if widget.css_name() == "toast" {
                return Some(widget);
            }
            if widget.css_name() != "taboverview" {
                stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
            }
        }
        None
    }

    #[gtk::test]
    #[ignore]
    fn duplicate_tabs_close_and_come_back() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = served();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.clock.set(crate::tidy::Clock { wall: crate::history::now() as u64, age: 1000 });
            browser.close(&browser.pages()[0]);
            let add = |name: &str, used: u64| {
                let tab = browser.add_tab(&format!("{base}/{name}"), &format!("Tab {name}"), None);
                tab.used.set(used);
                tab
            };
            let tabs = [add("a", 10), add("a#part", 30), add("b", 5), add("a", 20), add("b", 6), add("c", 1)];
            // The same page in a container is another page, and a pinned tab stays whatever its age.
            browser.set_container(&tabs[3], Some(2));
            let work = add("a", 2);
            browser.set_container(&work, Some(2));
            let pinned = add("c", 0);
            browser.tab_view().set_page_pinned(&pinned.page, true);
            browser.select(&tabs[5]);
            // One in another workspace is left alone.
            let other = app.workspaces.add("Other").unwrap().id;
            let far = add("a", 99);
            browser.move_to_workspace(std::slice::from_ref(&far), other);
            assert_eq!(titles(&browser), "Tab c,Tab a,Tab a#part,Tab b,Tab a,Tab b,Tab c,Tab a");

            // The tab's menu has the command.
            browser.fill_tab_menu(&tabs[0]);
            let menu = browser.tab_view().menu_model().unwrap();
            let last = menu.item_link(menu.n_items() - 1, "section").unwrap();
            let labels: Vec<String> =
                (0..last.n_items()).filter_map(|i| last.item_attribute_value(i, "label", None)?.get::<String>()).collect();
            assert!(labels.iter().any(|l| l == "Close Duplicate Tabs"), "{labels:?}");

            act(&browser, "close-duplicate-tabs");
            // Of a, the one used last stays; of b too; of c the pinned one and the one in front.
            assert_eq!(titles(&browser), "Tab c,Tab a#part,Tab a,Tab b,Tab c");
            let left = browser.pages();
            assert!(Rc::ptr_eq(&left[1], &tabs[1]) && Rc::ptr_eq(&left[2], &tabs[3]) && Rc::ptr_eq(&left[3], &tabs[4]));
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &tabs[5]));
            assert_eq!(far.workspace(), other);
            until("the message", || toast(&browser).is_some()).await;
            let message = toast(&browser).unwrap();
            assert!(testing::button(&message, "Undo").is_some());
            let text = std::iter::successors(message.first_child(), |c| c.first_child().or(c.next_sibling()))
                .find_map(|w| w.downcast::<gtk::Label>().ok().map(|l| l.text().to_string()));
            assert_eq!(text.as_deref(), Some("Closed 3 tabs"));
            testing::shot("duplicates-toast").await;

            // Undo brings them back, each in its container.
            testing::button(&message, "Undo").unwrap().emit_clicked();
            assert_eq!(browser.pages().len(), 8);
            let back: Vec<_> = browser.pages()[5..].iter().map(|t| (t.uri().replace(&base, ""), t.container())).collect();
            assert_eq!(back, [("/a".to_string(), None), ("/b".to_string(), None), ("/a".to_string(), Some(2))]);

            // Again: now the tabs that came back are the ones used last, and the one that was in
            // front no longer is. Then there is nothing left to close.
            act(&browser, "close-duplicate-tabs");
            assert_eq!(titles(&browser), "Tab c,Tab a,Tab b,Tab a");
            act(&browser, "close-duplicate-tabs");
            assert_eq!(browser.pages().len(), 4);
        });
    }

    #[gtk::test]
    #[ignore]
    fn an_old_tab_is_archived_and_reopened() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = served();
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            // The browser has been in use for a hundred days.
            let now = 100 * DAY;
            app.clock.set(crate::tidy::Clock { wall: crate::history::now() as u64, age: now });
            assert_eq!(app.settings.borrow().archive_days, 7);
            app.change(|s| {
                s.never_sleep.insert("localhost".into());
            });
            let work = app.workspaces.add("Work").unwrap().id;
            app.workspaces_changed();
            let add = |uri: String, title: &str, days: u64| {
                let tab = browser.add_tab(&uri, title, None);
                tab.used.set(now - days * DAY);
                tab
            };
            let old = add(format!("{base}/old"), "Tab old", 8);
            let recent = add(format!("{base}/recent"), "Tab recent", 6);
            let pinned = add(format!("{base}/pinned"), "Tab pinned", 90);
            browser.tab_view().set_page_pinned(&pinned.page, true);
            let kept_awake = add(format!("{other}/mail"), "Mail", 90);
            let typed = add(format!("{base}/typed"), "Tab typed", 90);
            typed.edited.set(true);
            let contained = add(format!("{base}/bank"), "Tab bank", 30);
            browser.set_container(&contained, Some(3));
            let elsewhere = add(format!("{base}/work"), "Tab work", 9);
            browser.move_to_workspace(std::slice::from_ref(&elsewhere), work);
            // The tab in front is the blank one the window started with; it was used just now.
            let private = app.open_window(true);
            let secret = private.add_tab(&format!("{base}/secret"), "Secret", None);
            secret.used.set(0);
            let count = browser.all_pages().len();

            // Not right after the start, or after the computer woke.
            assert_eq!(browser.archive_idle_tabs(app.now(), 7 * DAY, Duration::ZERO), 0);
            assert_eq!(browser.archive_idle_tabs(app.now(), 7 * DAY, tidy::GRACE - Duration::from_secs(1)), 0);
            // Not when the setting says never.
            app.change(|s| s.archive_days = 0);
            assert_eq!(app.archive_now(), 0);
            app.change(|s| s.archive_days = 7);
            assert_eq!(browser.all_pages().len(), count);

            assert_eq!(app.archive_now(), 3);
            let left: Vec<_> = browser.all_pages().iter().map(|t| t.page.title().to_string()).collect();
            assert_eq!(left, ["Tab pinned", "New Tab", "Tab recent", "Mail", "Tab typed"]);
            assert_eq!(private.pages().len(), 1, "a private window's tab was archived");
            let archived = app.store.archived().unwrap();
            let mut seen: Vec<_> = archived.iter().map(|a| (a.title.as_str(), a.url.replace(&base, ""), a.container, a.workspace)).collect();
            seen.sort();
            assert_eq!(seen, [("Tab bank", "/bank".to_string(), Some(3), HOME), ("Tab old", "/old".to_string(), None, HOME), ("Tab work", "/work".to_string(), None, work)]);
            assert!(archived.iter().all(|a| (crate::history::now() - a.archived).abs() < 5));
            assert!(browser.recently_closed().is_empty(), "an archived tab is also among the closed ones");
            assert_eq!(requests.borrow().len(), 0, "archiving loaded a page");
            // Nothing more is due, however often it is asked.
            assert_eq!(app.archive_now(), 0);
            private.window.close();

            // The list: newest first, with where each tab was.
            act(&browser, "archived-tabs");
            until("the list", || browser.window.visible_dialog().is_some()).await;
            let dialog = browser.window.visible_dialog().unwrap();
            assert_eq!(dialog.title(), "Archived Tabs");
            let rows = |dialog: &adw::Dialog| {
                let mut found = vec![];
                let mut stack = vec![dialog.clone().upcast::<gtk::Widget>()];
                while let Some(widget) = stack.pop() {
                    match widget.downcast::<gtk::ListBoxRow>() {
                        Ok(row) => found.push(row),
                        Err(widget) => stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling())),
                    }
                }
                found.sort_by_key(|row| row.index());
                found
            };
            let text = |row: &gtk::ListBoxRow| {
                let mut labels = vec![];
                let mut stack = vec![row.clone().upcast::<gtk::Widget>()];
                while let Some(widget) = stack.pop() {
                    match widget.downcast::<gtk::Label>() {
                        Ok(label) => labels.push(label.text().to_string()),
                        Err(widget) => stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling())),
                    }
                }
                labels.join("|")
            };
            assert_eq!(rows(&dialog).len(), 3);
            let line = |title: &str| rows(&dialog).into_iter().find(|row| text(row).contains(title)).unwrap();
            let shown = text(&line("Tab work"));
            assert!(shown.contains("Just now") && shown.contains("Work") && shown.contains("/work"), "{shown}");
            assert!(text(&line("Tab bank")).contains("Banking"));
            testing::shot("archive").await;
            if std::env::var("SHOTS").is_ok() {
                app.change(|s| s.scheme = crate::settings::Scheme::Light);
                testing::shot("archive-light").await;
                app.change(|s| s.scheme = crate::settings::Scheme::Dark);
            }

            // Remove takes one out; Reopen opens one where it was: its workspace and its container.
            testing::button(&line("Tab old"), "Remove").unwrap().emit_clicked();
            assert_eq!((rows(&dialog).len(), app.store.archived().unwrap().len()), (2, 2));
            testing::button(&line("Tab work"), "Reopen").unwrap().emit_clicked();
            until("the list to close", || browser.window.visible_dialog().is_none()).await;
            assert_eq!(browser.workspace(), work);
            let view = browser.current_view().expect("the reopened tab loads");
            until("its page", || !view.is_loading() && view.title().is_some_and(|t| t == "Tab work")).await;
            assert_eq!((titles(&browser).as_str(), app.store.archived().unwrap().len()), ("Tab work", 1));
            // The one that stayed behind in the workspace when its tab was archived is gone.
            let bank = app.store.archived().unwrap()[0].id;
            app.reopen_archived(&browser, bank);
            assert_eq!(browser.workspace(), HOME);
            assert_eq!(browser.current().map(|t| (t.uri().replace(&base, ""), t.container())), Some(("/bank".to_string(), Some(3))));
            assert!(app.store.archived().unwrap().is_empty());

            // Clear All empties it, and the list says what it is for.
            app.store.archive("https://a.test/", "A", None, HOME, crate::history::now(), tidy::ARCHIVE_SIZE).unwrap();
            act(&browser, "archived-tabs");
            until("the list", || browser.window.visible_dialog().is_some()).await;
            let dialog = browser.window.visible_dialog().unwrap();
            testing::button(&dialog, "Clear All").unwrap().emit_clicked();
            assert!(rows(&dialog).is_empty() && app.store.archived().unwrap().is_empty());
            testing::shot("archive-empty").await;
            dialog.close();
            pause(100).await;

            // When each tab was last in front is noted, and comes back with the session.
            assert!(recent.used.get() < now);
            browser.select(&recent);
            browser.select(&kept_awake);
            // The clock runs on while the test does: when it was noted lies between then and now.
            let noted = recent.used.get();
            assert!((now..=app.now()).contains(&noted), "{noted}");
            let saved = browser.session_json();
            let used: Vec<_> = saved["tabs"].as_array().unwrap().iter().map(|t| (t["title"].as_str().unwrap().to_string(), t["used"].as_u64())).collect();
            assert!(used.contains(&("Tab pinned".into(), Some(10 * DAY))) && used.contains(&("Tab recent".into(), Some(noted))), "{used:?}");
            let _ = (old, typed);
        });
    }
}
