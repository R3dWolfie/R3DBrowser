//! What can be done to tabs: the menu of a tab, sleep, muting, copies, and closing many at once.
use crate::browser::Browser;
use crate::shared::Shared;
use crate::tab::Tab;
use crate::address;
use gtk::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::sync::account::explain;
use r3dbrowser_core::sync::devices;
use std::cell::RefCell;
use std::ptr::null_mut;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos};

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

/// The menu that is open under one of these widgets.
pub fn open_popover(widget: &gtk::Widget) -> Option<gtk::Popover> {
    if let Some(popover) = widget.downcast_ref::<gtk::Popover>().filter(|popover| popover.is_mapped()) {
        return Some(popover.clone());
    }
    std::iter::successors(widget.first_child(), |child| child.next_sibling()).find_map(|child| open_popover(&child))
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
        // A tab that is dragged out of the window gets one of its own.
        self.tabs.connect_create_window(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            None,
            move |_| {
                let window = this.empty_window(this.private);
                window.present();
                window.move_to_pointer();
                Some(window.tabs.clone())
            }
        ));
        self.tabs.connect_page_attached(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, page, _| {
                let arrived = this.moving.borrow().iter().position(|tab| tab.page() == page);
                if let Some(at) = arrived {
                    let tab = this.moving.borrow_mut().remove(at);
                    this.all.borrow_mut().push(tab.clone());
                    tab.move_to(&this);
                    this.pages_reachable(true);
                    this.settle_keyboard();
                    this.save_soon();
                    let shared = Rc::clone(&this);
                    glib::idle_add_local_once(move || {
                        let empty: Vec<_> = shared.windows.borrow().iter().filter(|window| window.tabs.n_pages() == 0).cloned().collect();
                        empty.iter().for_each(|window| window.window().close());
                    });
                }
            }
        ));
        let send = gio::SimpleAction::new("send-tab", Some(glib::VariantTy::STRING));
        send.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, device| {
                if let Some(device) = device.and_then(|device| device.get::<String>()) {
                    this.send_tab(&device);
                }
            }
        ));
        self.window().add_action(&send);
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

    /// Whether the mouse reaches the pages, in all windows.
    pub fn pages_reachable(&self, reachable: bool) {
        for window in self.windows.borrow().iter() {
            window.all.borrow().iter().filter_map(|tab| tab.view()).for_each(|view| view.set_reachable(reachable));
        }
    }

    /// Puts the window where the mouse is, with its tab under it.
    fn move_to_pointer(&self) {
        const INTO: i32 = 120;
        const ABOVE: i32 = 80;
        let mut at = POINT { x: 0, y: 0 };
        // SAFETY: plain Win32 calls, on a window that is shown.
        unsafe {
            if GetCursorPos(&mut at) != 0 {
                SetWindowPos(self.hwnd(), null_mut(), at.x - INTO, (at.y - ABOVE).max(0), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    /// The tab a command is for: the one whose menu is open, or the one in front.
    pub fn target(&self) -> Option<Rc<Tab>> {
        let clicked = self.tab_menu.tab.borrow().upgrade();
        clicked.or_else(|| self.current())
    }

    /// The menu of a tab, while it is open. libadwaita makes it, and gives no other way to it.
    pub fn open_tab_menu(&self) -> Option<gtk::Popover> {
        self.tab_menu.tab.borrow().upgrade()?;
        open_popover(self.tab_bar())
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
            (if tab.page().is_pinned() { "Unpin" } else { "Pin" }, "pin-tab"),
            (if tab.is_muted() { "Unmute" } else { "Mute" }, "mute-tab"),
            ("Put to Sleep", "sleep-tab"),
            ("Move to New Window", "move-tab-to-window"),
        ]);
        // Only with another device to send to, and never from a private window.
        let devices = if self.private || !devices::sendable(&tab.uri()) { vec![] } else { devices::others::<Shared>(self) };
        if !devices.is_empty() {
            let to = gio::Menu::new();
            for device in devices {
                // An underscore would underline the letter after it.
                let item = gio::MenuItem::new(Some(&device.label().replace('_', "__")), None);
                item.set_action_and_target_value(Some("win.send-tab"), Some(&device.id.to_variant()));
                to.append_item(&item);
            }
            let sending = gio::Menu::new();
            sending.append_submenu(Some("Send Tab to Device"), &to);
            menu.append_section(None, &sending);
        }
        section(&[
            ("Close", "close-tab"),
            ("Close Other Tabs", "close-other-tabs"),
            ("Close Tabs to the Right", "close-tabs-right"),
            ("Reopen Closed Tab", "reopen-tab"),
        ]);
    }

    /// Sends the tab a command is for to another device of the account, and says how it went.
    fn send_tab(self: &Rc<Self>, device: &str) {
        let Some(tab) = self.target().filter(|_| !self.private) else { return };
        let (this, device, page) = (self.clone(), device.to_string(), (tab.uri(), tab.page().title().to_string()));
        glib::spawn_future_local(async move {
            let name = devices::others::<Shared>(&this).into_iter().find(|d| d.id == device).map_or("the device".to_string(), |d| d.label().to_string());
            match devices::send::<Shared>(&this, &device, &[page]).await {
                Ok(_) => this.notify(&format!("Sent to {name}"), None),
                Err(why) => this.notify(&explain(&why), None),
            }
        });
    }

    /// All tabs, from left to right.
    pub fn in_order(&self) -> Vec<Rc<Tab>> {
        (0..self.tabs.n_pages()).filter_map(|at| self.tab_of(&self.tabs.nth_page(at))).collect()
    }

    pub fn new_tab_to_the_right(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return };
        let new = self.add_tab("", Some(tab.page()));
        // Directly next to it, not after the tabs it opened earlier.
        let position = self.tabs.page_position(tab.page()) + 1;
        self.tabs.reorder_page(new.page(), position.max(self.tabs.n_pinned_pages()));
        self.tabs.set_selected_page(new.page());
    }

    pub fn duplicate_tab(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return };
        let copy = self.add_tab(&tab.uri(), Some(tab.page()));
        match tab.extension() {
            Some(owner) => copy.replace(&tab.uri(), Some(owner)),
            None => copy.copy_from(&tab),
        }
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

    /// What was to be loaded in a tab turned out to be a download, and nothing else ever came there.
    pub fn download_only(&self, tab: &Rc<Tab>) {
        tab.make_blank(); // So that it is not one to reopen either.
        if self.tabs.n_pages() > 1 {
            self.close_page(tab.page());
        }
    }

    pub fn toggle_pin(self: &Rc<Self>) {
        if let Some(tab) = self.target() {
            self.tabs.set_page_pinned(tab.page(), !tab.page().is_pinned());
            self.save_soon();
        }
    }

    pub fn move_tab_to_new_window(&self) {
        let Some(tab) = self.target().filter(|_| self.tabs.n_pages() > 1) else { return };
        let window = self.empty_window(self.private);
        self.tabs.set_page_pinned(tab.page(), false);
        self.tabs.transfer_page(tab.page(), &window.tabs, 0);
        window.present();
    }

    /// Gives a tab the icon its page named, once it is fetched.
    pub fn find_icon(self: &Rc<Self>, tab: &Rc<Tab>, page: String, addresses: Vec<String>) {
        if address::host(&page) != address::host(&tab.uri()) {
            return; // It has gone on to another site.
        }
        let (icons, private) = (self.icons.clone(), self.private);
        glib::spawn_future_local(clone!(
            #[weak]
            tab,
            async move {
                let icon = icons.fetch(page.clone(), addresses, private).await;
                if address::host(&page) == address::host(&tab.uri()) {
                    tab.page().set_icon(icon.as_ref());
                }
            }
        ));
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
        for tab in self.in_order().iter().filter(|tab| !Rc::ptr_eq(tab, &keep) && !tab.page().is_pinned()) {
            self.close_page(tab.page());
        }
    }

    pub fn close_tabs_to_the_right(&self) {
        let Some(from) = self.target() else { return };
        for tab in self.in_order().iter().skip_while(|tab| !Rc::ptr_eq(tab, &from)).skip(1).filter(|tab| !tab.page().is_pinned()) {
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
