//! What can be done to tabs: the menu of a tab, sleep, muting, copies, and closing many at once.
//! And what is kept between starts of a tab's group, workspace and split view.
use crate::browser::Browser;
use crate::shared::{Kept, KeptWindow, Shared};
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
/// What the browser should take at most, a few busy moments aside: room for one heavy page and a few
/// light ones. Beyond it, background tabs sleep early: not in the first seconds after they were left,
/// and the one left last not within a minute.
const BUDGET: u64 = 600 << 20;
const LEAST_AWAKE: Duration = Duration::from_secs(15);
const BACK_AND_FORTH: Duration = Duration::from_secs(60);
/// The tab used last stays awake this many times as long as the others: long enough to go back and forth.
const LAST_USED: u32 = 5;

/// The menu of a tab, and which tab it was opened on.
#[derive(Default)]
pub struct TabMenu {
    model: gio::Menu,
    tab: RefCell<Weak<Tab>>,
}

impl TabMenu {
    pub fn model(&self) -> &gio::Menu {
        &self.model
    }

    /// Notes which tab the menu is open on, or that it is on none.
    pub fn set_tab(&self, tab: Option<&Rc<Tab>>) {
        self.tab.replace(tab.map_or(Weak::new(), Rc::downgrade));
    }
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
                this.tab_menu.set_tab(tab.as_ref());
                if let Some(tab) = tab {
                    if !this.in_selection(&tab) {
                        this.clear_selection();
                    }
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
                if this.layout.spaces.switching() {
                    return; // It was in this window all along, in another workspace.
                }
                let arrived = this.moving.borrow().iter().position(|tab| tab.page() == page);
                // Its page belongs to the other kind of window: it goes back.
                let from = arrived.and_then(|at| this.moving.borrow()[at].browser()).filter(|from| from.private != this.private);
                if let Some(from) = from {
                    let (this, page) = (this.clone(), page.clone());
                    glib::idle_add_local_once(move || {
                        this.tabs.transfer_page(&page, &from.tabs, from.tabs.n_pages());
                        this.notify("Tabs cannot move between private and normal windows", None);
                    });
                    return;
                }
                if let Some(at) = arrived {
                    let tab = this.moving.borrow_mut().remove(at);
                    this.all.borrow_mut().push(tab.clone());
                    // Groups are of the window it left, and it is in the workspace shown here.
                    // One that was only dragged out and let go where it was keeps what it had.
                    if !tab.browser().is_some_and(|before| Rc::ptr_eq(&before, &this)) {
                        tab.more.group.set(None);
                    }
                    tab.more.picked.set(false);
                    tab.more.workspace.set(this.workspace());
                    tab.move_to(&this);
                    this.mark_tab(&tab);
                    this.pages_reachable(true);
                    this.settle_keyboard();
                    this.save_soon();
                    let shared = Rc::clone(&this);
                    glib::idle_add_local_once(move || {
                        // A window it left empty closes, and a workspace it left empty gets a new tab.
                        let windows = shared.windows.borrow().clone();
                        windows.iter().for_each(|window| window.emptied());
                    });
                }
            }
        ));
        let send = gio::SimpleAction::new("send-tab", Some(glib::VariantTy::STRING));
        send.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, device| {
                let Some(device) = device.and_then(|device| device.get::<String>()) else { return };
                let tabs = this.targets().iter().map(|tab| (tab.uri(), tab.page().title().to_string())).collect();
                this.send_to(&device, tabs);
            }
        ));
        self.window().add_action(&send);
        let code = gio::SimpleAction::new("tab-qr", None);
        code.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _| {
                if let Some(tab) = this.target() {
                    this.qr_code(&tab.uri());
                }
            }
        ));
        self.window().add_action(&code);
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
                // Once for the whole browser.
                if !after.is_zero() && this.windows.borrow().first().is_some_and(|first| Rc::ptr_eq(first, &this)) {
                    glib::spawn_future_local(this.shared().keep_to_budget());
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

    /// The menu of a tab, while it is open, or the list of workspaces. libadwaita makes the
    /// one of the strip on top, and gives no other way to it.
    pub fn open_tab_menu(&self) -> Option<gtk::Popover> {
        let of_tab = self.tab_menu.tab.borrow().upgrade().and_then(|_| open_popover(self.tab_bar()).or_else(|| self.sidebar_menu()));
        of_tab.or_else(|| self.open_workspace_menu())
    }

    /// This window, for what has to outlive the call it is made in.
    pub fn rc(&self) -> Option<Rc<Browser>> {
        self.windows.borrow().iter().find(|window| std::ptr::eq(&***window, self)).cloned()
    }

    /// A tab was added to this window: it is in the workspace on screen, and in the group and the
    /// container of the tab it was opened from.
    pub fn born(self: &Rc<Self>, tab: &Rc<Tab>, parent: Option<&adw::TabPage>) {
        tab.more.workspace.set(self.workspace());
        tab.more.used.set(self.now());
        let parent = parent.and_then(|parent| self.tab_of(parent));
        // A tab opened from a tab in a container stays in it.
        self.set_container(tab, parent.as_ref().and_then(|parent| parent.accounts.container.get()));
        let group = parent.filter(|parent| self.in_view(parent)).and_then(|parent| parent.more.group.get());
        tab.more.group.set(group);
        if group.is_some() {
            self.mark_tab(tab);
        }
        self.overview_follows(true);
    }

    /// A tab is about to close: its address is one to reopen, and its split view ends.
    pub fn note_closed(&self, page: &adw::TabPage) {
        let Some(tab) = self.tab_of(page) else { return };
        self.split_closing(&tab);
        if !tab.is_blank() && tab.extension().is_none() {
            self.closed.borrow_mut().push((tab.uri(), tab.page().title().into(), tab.accounts.container.get()));
        }
    }

    /// What is kept of a tab besides its address, title and pin.
    pub fn kept_more(&self, tab: &Rc<Tab>) -> Kept {
        Kept {
            group: tab.more.group.get(),
            workspace: tab.more.workspace.get(),
            used: Some(tab.more.used.get()),
            front: self.is_front_elsewhere(tab),
            split: self.split_kept(tab),
            ..Kept::default()
        }
    }

    /// The groups that these tabs are in.
    pub fn kept_groups(&self, tabs: &[Rc<Tab>]) -> Vec<r3dbrowser_core::groups::Group> {
        let used = |group: &&r3dbrowser_core::groups::Group| tabs.iter().any(|tab| tab.more.group.get() == Some(group.id));
        self.layout.groups.borrow().iter().filter(used).cloned().collect()
    }

    /// Gives the tabs just restored, which are those of `window` in its order, their groups,
    /// workspaces and split views back, and brings the tab that was in front there again.
    pub fn restore_more(self: &Rc<Self>, window: &KeptWindow, tabs: &[Rc<Tab>]) {
        let now = self.now();
        // Files from before groups existed have none, and nothing here depends on them.
        let taken = self.layout.groups.borrow().iter().map(|group| group.id).max().unwrap_or(0);
        let mut groups = window.groups.clone();
        let mut seen = std::collections::HashSet::new();
        groups.retain(|group| seen.insert(group.id));
        for (tab, kept) in tabs.iter().zip(&window.tabs) {
            tab.more.workspace.set(self.workspace_for(kept.workspace));
            // A time that lies ahead is of another clock; such a tab was used now.
            tab.more.used.set(kept.used.filter(|used| *used <= now).unwrap_or(now));
            let group = kept.group.filter(|id| !kept.pinned && seen.contains(id));
            tab.more.group.set(group.map(|id| id + taken));
        }
        groups.iter_mut().for_each(|group| group.id += taken);
        self.layout.groups.borrow_mut().extend(groups);
        // A window that had a tab already keeps that one in front.
        let alone = self.all.borrow().len() == tabs.len();
        let front = usize::try_from(window.front).ok().and_then(|at| tabs.get(at)).filter(|tab| self.in_view(tab));
        if let Some(front) = front.or_else(|| tabs.iter().find(|tab| self.in_view(tab))).filter(|_| alone) {
            self.select(front);
        }
        // The tab in front of each workspace that is not on screen.
        let fronts: Vec<_> = tabs.iter().zip(&window.tabs).filter(|(_, kept)| kept.front).map(|(tab, _)| tab.clone()).collect();
        self.sort_into_workspaces(&fronts);
        if self.tabs.n_pages() == 0 {
            self.open("", true);
        }
        self.restore_splits(&window.tabs.iter().map(|kept| kept.split).collect::<Vec<_>>(), tabs);
        tabs.iter().for_each(|tab| self.mark_tab(tab));
        self.tidy_groups();
    }

    /// The other devices of the account. None in a private window, which sends no tabs.
    pub fn send_targets(&self) -> Vec<devices::Device> {
        if self.private { vec![] } else { devices::others::<Shared>(self) }
    }

    /// The entries of the tabs' menu for sending them on: `tabs` are the one clicked, or the
    /// selected ones.
    fn send_menu(&self, tabs: &[&Tab]) -> gio::Menu {
        let sending = gio::Menu::new();
        let pages = tabs.iter().filter(|tab| devices::sendable(&tab.uri())).count();
        if pages == 0 {
            return sending;
        }
        let code = gio::Menu::new();
        // A code is of one page.
        if let [_] = tabs {
            code.append(Some("QR Code for This Page"), Some("win.tab-qr"));
        }
        let devices = self.send_targets();
        if devices.is_empty() {
            return code;
        }
        let to = Self::list_of(&devices);
        to.append_section(None, &code);
        let label = if pages == 1 { "Send Tab to Device".to_string() } else { format!("Send {pages} Tabs to Device") };
        sending.append_submenu(Some(&label), &to);
        sending
    }

    /// These devices, each to send the tab to.
    fn list_of(devices: &[devices::Device]) -> gio::Menu {
        let to = gio::Menu::new();
        for device in devices {
            // An underscore would underline the letter after it.
            let item = gio::MenuItem::new(Some(&device.label().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.send-tab"), Some(&device.id.to_variant()));
            to.append_item(&item);
        }
        to
    }

    /// Lists the account's other devices, to send the tab in front to one.
    pub fn choose_device(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        if self.private {
            return self.notify("Private windows send no tabs", None);
        }
        if !devices::sendable(&tab.uri()) {
            return self.notify("Only web pages can be sent", None);
        }
        if !r3dbrowser_core::sync::signed_in::<Shared>(self) {
            return self.notify("Sign in to sync in Settings to send tabs to your other computers", None);
        }
        let devices = devices::others::<Shared>(self);
        if devices.is_empty() {
            return self.notify("No other device is signed in to your account", None);
        }
        let menu = gio::Menu::new();
        menu.append_section(Some("Send Tab to Device"), &Self::list_of(&devices));
        // A window of its own, under the buttons of the toolbar.
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(&self.tools.bar);
        popover.connect_closed(clone!(
            #[weak(rename_to = this)]
            self,
            move |popover| {
                let popover = popover.clone();
                glib::idle_add_local_once(move || popover.unparent());
                this.settle_keyboard();
            }
        ));
        self.take_keyboard();
        popover.popup();
    }

    pub fn fill_tab_menu(&self, tab: &Rc<Tab>) {
        let menu = &self.tab_menu.model;
        menu.remove_all();
        let section = |items: &[(&str, &str)]| {
            let section = gio::Menu::new();
            for (label, action) in items {
                section.append(Some(label), Some(&format!("win.{action}")));
            }
            section
        };
        let selection = self.selection();
        if selection.iter().any(|other| Rc::ptr_eq(other, tab)) {
            return self.fill_selection_menu(tab, &selection);
        }
        menu.append_section(None, &section(&[
            ("New Tab to the Right", "new-tab-right"),
            ("Reload", "tab-reload"),
            ("Duplicate", "duplicate-tab"),
            (if tab.page().is_pinned() { "Unpin" } else { "Pin" }, "pin-tab"),
            (if tab.is_muted() { "Unmute" } else { "Mute" }, "mute-tab"),
            ("Put to Sleep", "sleep-tab"),
        ]));
        let grouping = section(&[("Add to New Group", "new-group")]);
        let others = gio::Menu::new();
        for group in self.groups().iter().filter(|group| Some(group.id) != tab.more.group.get()) {
            let item = gio::MenuItem::new(Some(&group.label().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.move-to-group"), Some(&group.id.to_variant()));
            others.append_item(&item);
        }
        if others.n_items() > 0 {
            grouping.append_submenu(Some("Move to Group"), &others);
        }
        if tab.more.group.get().is_some() {
            grouping.append(Some("Remove from Group"), Some("win.ungroup-tab"));
            grouping.append(Some("Edit Group…"), Some("win.edit-group"));
        }
        if self.all.borrow().len() > 1 {
            grouping.append(Some("Move to New Window"), Some("win.move-tab-to-window"));
        }
        self.add_workspace_menu(&grouping, "Move to Workspace");
        menu.append_section(None, &grouping);
        menu.append_section(None, &self.split_menu(tab));
        menu.append_section(None, &self.send_menu(&[tab]));
        menu.append_section(None, &section(&[
            ("Close", "close-tab"),
            ("Close Other Tabs", "close-other-tabs"),
            ("Close Tabs to the Right", "close-tabs-right"),
            ("Close Duplicate Tabs", "close-duplicate-tabs"),
            ("Reopen Closed Tab", "reopen-tab"),
        ]));
    }

    /// The same for several selected tabs, one of which was clicked.
    fn fill_selection_menu(&self, clicked: &Rc<Tab>, tabs: &[Rc<Tab>]) {
        let menu = &self.tab_menu.model;
        let count = tabs.len();
        let section = |items: &[(String, &str)]| {
            let section = gio::Menu::new();
            for (label, action) in items {
                section.append(Some(label), Some(&format!("win.{action}")));
            }
            section
        };
        let mut items = vec![
            (format!("Reload {count} Tabs"), "tab-reload"),
            (format!("Duplicate {count} Tabs"), "duplicate-tab"),
            (format!("{} {count} Tabs", if clicked.page().is_pinned() { "Unpin" } else { "Pin" }), "pin-tab"),
            (format!("{} {count} Tabs", if clicked.is_muted() { "Unmute" } else { "Mute" }), "mute-tab"),
        ];
        // The tab in front stays awake.
        let sleepers = count - 1;
        items.push((format!("Put {sleepers} {} to Sleep", if sleepers == 1 { "Tab" } else { "Tabs" }), "sleep-tab"));
        menu.append_section(None, &section(&items));

        let grouping = section(&[(format!("Add {count} Tabs to New Group"), "new-group")]);
        let others = gio::Menu::new();
        for group in self.groups().iter().filter(|group| !tabs.iter().all(|tab| tab.more.group.get() == Some(group.id))) {
            let item = gio::MenuItem::new(Some(&group.label().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.move-to-group"), Some(&group.id.to_variant()));
            others.append_item(&item);
        }
        if others.n_items() > 0 {
            grouping.append_submenu(Some(&format!("Move {count} Tabs to Group")), &others);
        }
        match tabs.iter().filter(|tab| tab.more.group.get().is_some()).count() {
            0 => {}
            1 => grouping.append(Some("Remove 1 Tab from Group"), Some("win.ungroup-tab")),
            grouped => grouping.append(Some(&format!("Remove {grouped} Tabs from Group")), Some("win.ungroup-tab")),
        }
        if self.all.borrow().len() > count {
            grouping.append(Some(&format!("Move {count} Tabs to New Window")), Some("win.move-tab-to-window"));
        }
        self.add_workspace_menu(&grouping, &format!("Move {count} Tabs to Workspace"));
        menu.append_section(None, &grouping);
        if let [first, second] = tabs {
            let together = self.split_partner(first).is_some_and(|partner| Rc::ptr_eq(&partner, second));
            let label = if together { "Close Split View" } else { "Open in Split View" };
            menu.append_section(None, &section(&[(label.into(), "split-view")]));
        }
        menu.append_section(None, &self.send_menu(&tabs.iter().map(|tab| &**tab).collect::<Vec<_>>()));
        menu.append_section(None, &section(&[
            (format!("Close {count} Tabs"), "close-tab"),
            ("Close Other Tabs".into(), "close-other-tabs"),
            ("Close Duplicate Tabs".into(), "close-duplicate-tabs"),
            ("Reopen Closed Tab".into(), "reopen-tab"),
        ]));
    }

    /// Sends pages, by address and title, to another device of the account, and says how it went.
    pub fn send_to(self: &Rc<Self>, device: &str, tabs: Vec<(String, String)>) {
        if self.private {
            return self.notify("Private windows send no tabs", None);
        }
        let name = self.send_targets().into_iter().find(|d| d.id == device).map_or("the device".to_string(), |d| d.label().to_string());
        let tabs: Vec<_> = tabs.into_iter().filter(|(url, _)| devices::sendable(url)).take(devices::MOST_SENT).collect();
        if tabs.is_empty() {
            return self.notify("Only web pages can be sent", None);
        }
        let (this, device) = (self.clone(), device.to_string());
        glib::spawn_future_local(async move {
            match devices::send::<Shared>(&this, &device, &tabs).await {
                Ok(1) => this.notify(&format!("Sent to {name}"), None),
                Ok(sent) => this.notify(&format!("Sent {sent} tabs to {name}"), None),
                Err(why) => this.notify(&explain(&why), None),
            }
        });
    }

    /// The tabs of the workspace on screen, from left to right.
    pub fn in_order(&self) -> Vec<Rc<Tab>> {
        (0..self.tabs.n_pages()).filter_map(|at| self.tab_of(&self.tabs.nth_page(at))).collect()
    }

    pub fn close_tab(&self) {
        self.close_together(self.targets());
    }

    pub fn new_tab_to_the_right(self: &Rc<Self>) {
        let Some(tab) = self.target().filter(|tab| self.in_view(tab)) else { return };
        let new = self.add_tab("", Some(tab.page()));
        // Directly next to it, not after the tabs it opened earlier.
        let position = self.tabs.page_position(tab.page()) + 1;
        self.tabs.reorder_page(new.page(), position.max(self.tabs.n_pinned_pages()));
        self.tabs.set_selected_page(new.page());
    }

    pub fn duplicate_tab(self: &Rc<Self>) {
        let copies: Vec<_> = self.targets().iter().filter(|tab| self.in_view(tab)).map(|tab| self.copy_of(tab)).collect();
        if let [copy] = &copies[..] {
            self.tabs.set_selected_page(copy.page());
        }
    }

    /// A copy of a tab, next to it, that shows the same once it is looked at.
    fn copy_of(self: &Rc<Self>, tab: &Rc<Tab>) -> Rc<Tab> {
        let copy = self.add_tab(&tab.uri(), Some(tab.page()));
        match tab.extension() {
            Some(owner) => copy.replace(&tab.uri(), Some(owner)),
            None => copy.copy_from(tab),
        }
        copy.page().set_icon(tab.page().icon().as_ref());
        copy
    }

    pub fn reload_tab(&self) {
        for tab in self.targets().iter().filter(|tab| !tab.is_blank()) {
            match tab.view() {
                Some(view) if !tab.failed() => view.reload(false),
                _ => tab.load(&tab.uri()),
            }
        }
    }

    pub fn toggle_mute(&self) {
        let Some(mute) = self.target().map(|tab| !tab.is_muted()) else { return };
        for tab in self.targets().iter().filter(|tab| tab.is_muted() != mute) {
            tab.set_muted(mute);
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
        let Some(pin) = self.target().map(|tab| !tab.page().is_pinned()) else { return };
        for tab in self.targets() {
            if pin {
                tab.more.group.set(None);
            }
            self.view_of(&tab).set_page_pinned(tab.page(), pin);
            self.mark_tab(&tab);
        }
        self.tidy_groups();
        self.save_soon();
    }

    pub fn move_tab_to_new_window(self: &Rc<Self>) {
        if let Some(tab) = self.target() {
            self.move_page_to_new_window(tab.page());
        }
    }

    /// Gives a tab a window of its own, and with it the others if it is one of several selected.
    pub fn move_page_to_new_window(self: &Rc<Self>, page: &adw::TabPage) {
        let Some(tab) = self.tab_of(page).filter(|tab| self.in_view(tab)) else { return };
        let tabs = self.with_selection(tab);
        if self.all.borrow().len() == tabs.len() {
            return; // They have their own window already.
        }
        let front = tabs.iter().find(|tab| tab.page().is_selected()).unwrap_or(&tabs[0]).clone();
        self.clear_selection();
        self.step_aside(&tabs);
        let window = self.empty_window(self.private);
        for (position, tab) in tabs.iter().enumerate() {
            self.tabs.transfer_page(tab.page(), &window.tabs, position as i32);
        }
        window.tabs.set_selected_page(front.page());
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
                    let letter = || tab.browser()?.letter_icon(&page, 32.0);
                    tab.page().set_icon(icon.or_else(letter).as_ref());
                }
            }
        ));
    }

    pub fn sleep_tab(self: &Rc<Self>) {
        let (front, behind): (Vec<_>, Vec<_>) = self.targets().into_iter().partition(|tab| self.on_screen(tab));
        if behind.is_empty() && !front.is_empty() {
            self.notify(if self.in_front(&front[0]) { "The tab in front cannot sleep" } else { "A tab on screen cannot sleep" }, None);
        }
        behind.iter().for_each(|tab| tab.sleep());
    }

    pub fn close_other_tabs(&self) {
        let keep = self.targets();
        for tab in self.in_order().iter().filter(|tab| !keep.iter().any(|kept| Rc::ptr_eq(tab, kept)) && !tab.page().is_pinned()) {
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
    pub fn note_front(self: &Rc<Self>, tab: &Rc<Tab>) {
        // While the tab that was in front is still known as that.
        self.split_selected(tab);
        let now = self.now();
        if let Some(before) = self.front.replace(Rc::downgrade(tab)).upgrade() {
            before.last_used.set(Instant::now());
            before.more.used.set(now);
        }
        tab.more.used.set(now);
    }

    /// The background tabs that lose nothing by sleeping, the one used last first.
    pub fn sleepy_tabs(&self) -> Vec<Rc<Tab>> {
        let settings = self.settings.borrow();
        let mut tabs = self.all.borrow().clone();
        // Not the one in front, nor the one beside it in a split view.
        tabs.retain(|tab| (!self.on_screen(tab) || self.out_of_sight()) && tab.may_sleep() && !settings.never_sleeps(&address::host(&tab.uri())));
        tabs.sort_by_key(|tab| std::cmp::Reverse(tab.last_used.get()));
        tabs
    }

    fn shared(&self) -> Rc<Shared> {
        Rc::clone(self)
    }

    pub fn sleep_idle_tabs(&self, last_used_after: Duration, after: Duration) {
        for (i, tab) in self.sleepy_tabs().iter().enumerate() {
            if tab.last_used.get().elapsed() >= if i == 0 { last_used_after } else { after } {
                tab.sleep();
            }
        }
    }
}
/// How many tabs to put to sleep so that the browser takes `budget` again, as each of `tabs` takes its share.
fn too_many(used: u64, budget: u64, tabs: u64) -> usize {
    used.saturating_sub(budget).div_ceil((used / tabs).max(1)) as usize
}

impl Shared {
    /// Puts the background tabs used longest ago to sleep early while the whole browser takes more
    /// memory than it should.
    async fn keep_to_budget(self: Rc<Self>) {
        let candidates = || {
            let windows = self.windows.borrow().clone();
            let mut tabs: Vec<Rc<Tab>> = windows.iter().flat_map(|window| window.sleepy_tabs()).collect();
            tabs.sort_by_key(|tab| tab.last_used.get());
            // The one that was just left is often gone back to.
            let last = tabs.pop().filter(|tab| tab.last_used.get().elapsed() >= BACK_AND_FORTH);
            tabs.retain(|tab| tab.last_used.get().elapsed() >= LEAST_AWAKE);
            tabs.extend(last);
            tabs
        };
        if candidates().is_empty() {
            return; // Nothing to gain, so nothing to measure.
        }
        let used = gio::spawn_blocking(|| crate::tasks::snapshot(std::process::id()).iter().map(|process| process.memory).sum::<u64>());
        let Ok(used) = used.await else { return };
        let tabs = candidates();
        for tab in tabs.iter().take(too_many(used, BUDGET, tabs.len() as u64 + 2)) {
            tab.sleep();
        }
    }
}


