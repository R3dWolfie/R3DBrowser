//! Tidying a window's tabs: closing duplicates, closing tabs left alone for long into the
//! archive, and the list of archived tabs. The rules are in `r3dbrowser_core::tidy` and the
//! archive is in the store, both as on Linux.
use crate::browser::Browser;
use crate::tab::Tab;
use crate::{address, history};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{glib, pango};
use r3dbrowser_core::store::Archived;
use r3dbrowser_core::tidy::{self, Idle, Twin};
use r3dbrowser_widgets::urlbar::Host;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How often the clock of the archive is read, and old tabs are looked for, in seconds.
const LOOK: u32 = 30;

impl Browser {
    /// The archive's clock, in seconds. See `tidy::Clock`.
    pub fn now(&self) -> u64 {
        self.clock.get().age
    }

    /// Brings the archive's clock up to date. Returns the setting, in seconds.
    fn read_clock(&self) -> u64 {
        let after = u64::from(self.settings.borrow().archive_days) * 24 * 60 * 60;
        let mut clock = self.clock.get();
        if clock.advance(history::now().max(0) as u64, after) {
            self.awake_since.set(Instant::now());
        }
        self.clock.set(clock);
        after
    }

    pub fn connect_archive(self: &Rc<Self>) {
        self.read_clock();
        // Every window looks after its own tabs, which is also what keeps the clock going.
        glib::timeout_add_seconds_local(LOOK, clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                let after = this.read_clock();
                let archived = this.archive_idle_tabs(this.now(), after, this.awake_since.get().elapsed());
                if archived > 0 {
                    let tabs = if archived == 1 { "1 tab".to_string() } else { format!("{archived} tabs") };
                    this.notify(&format!("Archived {tabs} not used for a while"), None);
                }
                glib::ControlFlow::Continue
            }
        ));
    }

    /// Closes the tabs of this workspace that show a page another tab shows too.
    pub fn close_duplicate_tabs(self: &Rc<Self>) {
        let tabs = self.in_order();
        // An extension's page is not a page to tidy away.
        let uris: Vec<String> = tabs.iter().map(|tab| if tab.extension().is_some() { String::new() } else { tab.uri() }).collect();
        let mut twins: Vec<Twin> = vec![];
        for (tab, uri) in tabs.iter().zip(&uris) {
            // What is on screen stays too: it is the one being used.
            let kept = tab.page().is_pinned() || tab.edited.get() || self.on_screen(tab);
            twins.push(Twin { uri, container: tab.accounts.container.get(), used: tab.more.used.get(), kept });
        }
        let close: Vec<Rc<Tab>> = tidy::duplicates(&twins).into_iter().map(|at| tabs[at].clone()).collect();
        if close.is_empty() {
            return self.notify("No duplicate tabs", None);
        }
        self.clear_selection();
        let count = close.len();
        self.close_together(close);
        self.notify_closed(&tidy::closed_message(count));
    }

    /// Whether a tab stays however long it is left alone.
    fn never_archived(&self, tab: &Tab) -> bool {
        let uri = tab.uri();
        let busy = tab.view().is_some_and(|view| view.plays_sound() || view.captures());
        let kept_awake = self.settings.borrow().never_sleeps(&address::host(&uri));
        // Closing would lose what was typed, and an extension's tab is not ours to close.
        let in_use = tab.edited.get() || tab.extension().is_some() || tab.in_pip();
        !self.normal() || uri.is_empty() || tab.page().is_pinned() || self.on_screen(tab) || busy || kept_awake || in_use
    }

    /// Closes the tabs not used for `after` seconds into the archive. `now` is the archive's
    /// clock, and `running` how long the browser has run since it started or the computer woke.
    /// Returns how many went.
    pub fn archive_idle_tabs(&self, now: u64, after: u64, running: Duration) -> usize {
        let tabs = self.all.borrow().clone();
        let idle: Vec<Idle> = tabs.iter().map(|tab| Idle { used: tab.more.used.get(), exempt: self.never_archived(tab) }).collect();
        let due = tidy::overdue(&idle, now, after, running);
        let mut archived = 0;
        for tab in due.iter().map(|at| &tabs[*at]) {
            let (uri, title) = (tab.uri(), tab.page().title());
            let stored = self.store.archive(&uri, &title, tab.accounts.container.get(), tab.more.workspace.get(), history::now(), tidy::ARCHIVE_SIZE);
            // A tab that could not be noted stays open.
            if stored.is_ok() {
                let listed = self.closed.borrow().len();
                self.close_page(tab.page());
                // It is in the archive, not among the tabs just closed.
                self.closed.borrow_mut().truncate(listed);
                archived += 1;
            }
        }
        archived
    }

    /// Opens an archived tab again where it was, in its workspace and container, and takes it out
    /// of the archive. A private window has neither, so its tabs come back in a normal one.
    pub fn reopen_archived(self: &Rc<Self>, id: i64) {
        let Some(tab) = self.store.unarchive(id) else { return };
        let window = if self.normal() { self.clone() } else { self.front().unwrap_or_else(|| self.open_window(false)) };
        window.show_workspace(tab.workspace);
        // In the new tab in front, if there is one: a workspace that was left empty has just got one.
        match window.current().filter(|front| front.is_blank() && front.view().is_none() && front.extension().is_none()) {
            Some(blank) => {
                window.set_container(&blank, tab.container);
                blank.load(&tab.url);
            }
            None => window.open_in(tab.container, &tab.url, true),
        }
        window.present();
    }
}

/// The setting of after how long a tab goes to the archive, for the settings window.
pub fn setting(browser: &Rc<Browser>, group: &adw::PreferencesGroup) {
    let now = browser.settings.borrow().archive_days;
    let mut days = tidy::ARCHIVE_DAYS.to_vec();
    if !days.contains(&now) {
        days.push(now);
        days.sort();
    }
    let label = |days: &u32| match *days {
        0 => "Never".to_string(),
        1 => "1 day".to_string(),
        days => format!("{days} days"),
    };
    let labels: Vec<String> = days.iter().map(label).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let about = "They are closed and listed under Archived Tabs. Pinned tabs, tabs playing sound and sites that never sleep stay";
    let row = adw::ComboRow::builder().title("Archive tabs not used for").subtitle(about).use_markup(false).model(&gtk::StringList::new(&labels)).build();
    row.set_selected(days.iter().position(|days| *days == now).unwrap_or(0) as u32);
    row.connect_selected_notify(clone!(
        #[weak]
        browser,
        move |row| {
            if let Some(chosen) = days.get(row.selected() as usize) {
                browser.settings.borrow_mut().archive_days = *chosen;
                browser.save_settings();
            }
        }
    ));
    group.add(&row);
}

/// One line of the list: the page, when it was archived and where, and what to do with it.
fn row(browser: &Rc<Browser>, tab: &Archived, list: &gtk::ListBox, window: &adw::Window) -> gtk::ListBoxRow {
    let (shown, _) = history::shown(&tab.url);
    let title = if tab.title.is_empty() { shown.as_str() } else { tab.title.as_str() };
    let name = gtk::Label::builder().label(title).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
    let mut detail = vec![shown.clone(), tidy::ago(tab.archived, history::now())];
    // Where it was says something only when there is more than one place.
    detail.extend(browser.workspaces.get(tab.workspace).filter(|_| browser.workspaces.all().len() > 1).map(|workspace| workspace.label().to_string()));
    detail.extend(tab.container.and_then(|id| browser.containers().get(id)).map(|container| container.label().to_string()));
    let address = gtk::Label::builder().label(detail.join(" · ")).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).css_classes(["address"]).build();
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
    text.append(&name);
    text.append(&address);
    let reopen = gtk::Button::builder().label("Reopen").valign(gtk::Align::Center).css_classes(["flat"]).build();
    let remove = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove").valign(gtk::Align::Center).css_classes(["flat"]).build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&Host::icon(&**browser, &tab.url, 16));
    line.append(&text);
    line.append(&reopen);
    line.append(&remove);
    let row = gtk::ListBoxRow::builder().child(&line).build();
    let id = tab.id;
    reopen.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        window,
        move |_| {
            // The list closes: the tab is in front now.
            window.close();
            browser.reopen_archived(id);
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
            browser.store.unarchive(id);
            list.remove(&row);
        }
    ));
    row
}

/// The list of archived tabs, newest first. Made when it opens, gone when it closes. A window of
/// its own: nothing drawn in the browser's window shows above a page.
pub fn archived_tabs(browser: &Rc<Browser>) {
    if browser.private {
        // A private window is shown nothing of what was open before.
        return browser.notify("Archived tabs are listed in a normal window", None);
    }
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["history", "archive"]).build();
    let empty = adw::StatusPage::builder().icon_name("document-open-recent-symbolic").title("No Archived Tabs").build();
    let days = browser.settings.borrow().archive_days;
    empty.set_description(Some(&match days {
        0 => "Tabs are not archived. Settings > General can close tabs you have not used for a while and list them here.".to_string(),
        1 => "Tabs you have not used for a day are closed and listed here.".to_string(),
        days => format!("Tabs you have not used for {days} days are closed and listed here."),
    }));
    list.set_placeholder(Some(&empty));
    let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
    let clear = gtk::Button::builder().label("Clear All").build();
    let header = adw::HeaderBar::new();
    header.pack_end(&clear);
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&header);
    let window = adw::Window::builder().transient_for(browser.window()).modal(true).title("Archived Tabs").default_width(680).default_height(560).content(&toolbar).build();
    crate::spaces::closes_on_escape(&window);
    for tab in browser.store.archived().unwrap_or_default() {
        list.append(&row(browser, &tab, &list, &window));
    }
    clear.set_sensitive(list.row_at_index(0).is_some());
    clear.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        list,
        move |clear| {
            if let Err(why) = browser.store.clear_archive() {
                return browser.notify(&format!("Could not clear the archive: {why:#}"), None);
            }
            list.remove_all();
            clear.set_sensitive(false);
        }
    ));
    window.present();
}
