//! What can be done to tabs: the menu of a tab, sleep, muting, copies, and closing many at once.
use crate::browser::Browser;
use crate::tab::Tab;
use crate::address;
use gtk::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// How often the browser looks for tabs that may sleep.
const LOOK: u32 = 15;
/// The tab used last stays awake this many times as long as the others: long enough to go back and forth.
const LAST_USED: u32 = 5;

/// The menu of a tab, and which tab it was opened on.
#[derive(Default)]
pub struct TabMenu {
    model: gio::Menu,
    tab: RefCell<Weak<Tab>>,
}

impl Browser {
    pub fn connect_tabs(self: &Rc<Self>) {
        self.tabs.set_menu_model(Some(&self.tab_menu.model));
        self.tabs.connect_setup_menu(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, page| {
                let tab = page.and_then(|page| this.tab_of(page));
                this.tab_menu.tab.replace(tab.as_ref().map_or(Weak::new(), Rc::downgrade));
                if let Some(tab) = tab {
                    this.fill_tab_menu(&tab);
                }
                this.settle_keyboard(); // It is about to open, or closed.
            }
        ));
        // The icon of a tab that makes sound.
        self.tabs.connect_indicator_activated(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, page| {
                if let Some(tab) = this.tab_of(page) {
                    tab.set_muted(!tab.is_muted());
                }
            }
        ));
        glib::timeout_add_seconds_local(LOOK, clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                let after = Duration::from_secs(60 * u64::from(this.settings.borrow().sleep_minutes));
                if !after.is_zero() {
                    this.sleep_idle_tabs(after * LAST_USED, after);
                }
                glib::ControlFlow::Continue
            }
        ));
    }

    /// The tab a command is for: the one whose menu is open, or the one in front.
    pub fn target(&self) -> Option<Rc<Tab>> {
        let clicked = self.tab_menu.tab.borrow().upgrade();
        clicked.or_else(|| self.current())
    }

    /// The menu of a tab, while it is open. libadwaita makes it, and gives no other way to it.
    pub fn open_tab_menu(&self) -> Option<gtk::Popover> {
        fn find(widget: &gtk::Widget) -> Option<gtk::Popover> {
            if let Some(popover) = widget.downcast_ref::<gtk::Popover>().filter(|popover| popover.is_mapped()) {
                return Some(popover.clone());
            }
            std::iter::successors(widget.first_child(), |child| child.next_sibling()).find_map(|child| find(&child))
        }
        self.tab_menu.tab.borrow().upgrade()?;
        find(self.tab_bar())
    }

    fn fill_tab_menu(&self, tab: &Rc<Tab>) {
        let menu = &self.tab_menu.model;
        menu.remove_all();
        let section = |items: &[(&str, &str)]| {
            let section = gio::Menu::new();
            for (label, action) in items {
                section.append(Some(label), Some(&format!("win.{action}")));
            }
            menu.append_section(None, &section);
        };
        section(&[
            ("New Tab to the Right", "new-tab-right"),
            ("Reload", "tab-reload"),
            ("Duplicate", "duplicate-tab"),
            (if tab.is_muted() { "Unmute" } else { "Mute" }, "mute-tab"),
            ("Put to Sleep", "sleep-tab"),
        ]);
        section(&[
            ("Close", "close-tab"),
            ("Close Other Tabs", "close-other-tabs"),
            ("Close Tabs to the Right", "close-tabs-right"),
            ("Reopen Closed Tab", "reopen-tab"),
        ]);
    }

    /// All tabs, from left to right.
    fn in_order(&self) -> Vec<Rc<Tab>> {
        (0..self.tabs.n_pages()).filter_map(|at| self.tab_of(&self.tabs.nth_page(at))).collect()
    }

    pub fn new_tab_to_the_right(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return };
        let new = self.add_tab("", Some(tab.page()));
        // Directly next to it, not after the tabs it opened earlier.
        self.tabs.reorder_page(new.page(), self.tabs.page_position(tab.page()) + 1);
        self.tabs.set_selected_page(new.page());
    }

    pub fn duplicate_tab(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return };
        let copy = self.add_tab(&tab.uri(), Some(tab.page()));
        copy.copy_from(&tab);
        self.tabs.set_selected_page(copy.page());
    }

    pub fn reload_tab(&self) {
        match self.target() {
            Some(tab) if tab.is_blank() => {}
            Some(tab) => match tab.view() {
                Some(view) if !tab.failed() => view.reload(false),
                _ => tab.load(&tab.uri()),
            },
            None => {}
        }
    }

    pub fn toggle_mute(&self) {
        if let Some(tab) = self.target() {
            tab.set_muted(!tab.is_muted());
        }
    }

    pub fn sleep_tab(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return };
        if self.current().is_some_and(|front| Rc::ptr_eq(&front, &tab)) {
            return self.notify("The tab in front cannot sleep", None);
        }
        tab.sleep();
    }

    pub fn close_other_tabs(&self) {
        let Some(keep) = self.target() else { return };
        for tab in self.in_order().iter().filter(|tab| !Rc::ptr_eq(tab, &keep)) {
            self.close_page(tab.page());
        }
    }

    pub fn close_tabs_to_the_right(&self) {
        let Some(from) = self.target() else { return };
        for tab in self.in_order().iter().skip_while(|tab| !Rc::ptr_eq(tab, &from)).skip(1) {
            self.close_page(tab.page());
        }
    }

    pub fn move_tab(&self, right: bool) {
        if let Some(page) = self.tabs.selected_page() {
            if right { self.tabs.reorder_forward(&page) } else { self.tabs.reorder_backward(&page) };
        }
    }

    /// Notes when the tab that was in front stopped being that, and which one is now.
    pub fn note_front(&self, tab: &Rc<Tab>) {
        if let Some(before) = self.front.replace(Rc::downgrade(tab)).upgrade() {
            before.last_used.set(Instant::now());
        }
    }

    /// The background tabs that lose nothing by sleeping, the one used last first.
    pub fn sleepy_tabs(&self) -> Vec<Rc<Tab>> {
        let front = self.current();
        let settings = self.settings.borrow();
        let mut tabs = self.all.borrow().clone();
        tabs.retain(|tab| !front.as_ref().is_some_and(|front| Rc::ptr_eq(front, tab)) && tab.may_sleep() && !settings.never_sleeps(&address::host(&tab.uri())));
        tabs.sort_by_key(|tab| std::cmp::Reverse(tab.last_used.get()));
        tabs
    }

    pub fn sleep_idle_tabs(&self, last_used_after: Duration, after: Duration) {
        for (i, tab) in self.sleepy_tabs().iter().enumerate() {
            if tab.last_used.get().elapsed() >= if i == 0 { last_used_after } else { after } {
                tab.sleep();
            }
        }
    }
}
