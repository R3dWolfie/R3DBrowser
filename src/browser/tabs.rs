//! Managing tabs: the tab bar or sidebar, groups, the tab context menu, moving tabs between
//! windows, and what the session file holds of all that.
use super::{Browser, Tab};
use crate::groups::{self, Group};
use crate::sidebar::{self, Item, Sidebar, Target};
use crate::workspaces::HOME;
use crate::{downloads, menu};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use webkit6::prelude::*;

/// The parts of the window made here.
pub(super) struct Chrome {
    sidebar: Rc<Sidebar>,
    /// Dragged to resize the sidebar.
    handle: gtk::Box,
    pub downloads: Rc<downloads::Button>,
    /// The tab context menu. Filled each time it opens.
    menu: gio::Menu,
    menu_popover: gtk::PopoverMenu,
    /// Set while this code, not the user, reorders tabs.
    adjusting: Cell<bool>,
    tidy_queued: Cell<bool>,
    /// Set while a tab that strayed into the other kind of window is handed back.
    returning: Cell<bool>,
}

/// What a tab row shows beyond its page's title and icon.
pub struct TabInfo {
    pub asleep: bool,
    pub audio: bool,
    pub muted: bool,
    /// One of several selected tabs.
    pub picked: bool,
    pub group: Option<Group>,
    /// In a split view: on its left (0) or right (1), and whether that view is on screen.
    pub split: Option<(usize, bool)>,
    pub container: Option<crate::containers::Container>,
}

/// What the small icon next to a tab's title shows.
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Indicator {
    #[default]
    None,
    Agent,
    Sound,
    Muted,
    Group(usize),
}

/// A round dot in a group's colour, for the horizontal tab bar.
fn dot(color: usize) -> gdk::Texture {
    thread_local!(static DOTS: RefCell<HashMap<usize, gdk::Texture>> = RefCell::default());
    DOTS.with_borrow_mut(|dots| {
        let make = || {
            const SIZE: usize = 32;
            let [r, g, b] = groups::COLORS[color % groups::COLORS.len()].1;
            let mut pixels = Vec::with_capacity(SIZE * SIZE * 4);
            for i in 0..SIZE * SIZE {
                let (x, y) = ((i % SIZE) as f64 - 15.5, (i / SIZE) as f64 - 15.5);
                let cover = (10.0 - (x * x + y * y).sqrt()).clamp(0.0, 1.0);
                pixels.extend([r, g, b, (cover * 255.0) as u8]);
            }
            let bytes = glib::Bytes::from_owned(pixels);
            gdk::MemoryTexture::new(SIZE as i32, SIZE as i32, gdk::MemoryFormat::R8g8b8a8, &bytes, SIZE * 4).upcast()
        };
        dots.entry(color).or_insert_with(make).clone()
    })
}

impl Browser {
    pub(super) fn build_chrome(self: &Rc<Self>) {
        let ui = &self.ui;
        let sidebar = Sidebar::new(self, &self.tab_view());
        let handle = gtk::Box::builder().css_classes(["sidebar-handle"]).width_request(5).build();
        handle.set_cursor_from_name(Some("col-resize"));
        ui.body.prepend(&handle);
        ui.body.prepend(&sidebar.root);

        // A link dragged from a page onto the tabs opens in a tab of its own.
        for tabs in [ui.tab_bar.upcast_ref::<gtk::Widget>(), sidebar.root.upcast_ref()] {
            let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::COPY);
            drop.connect_drop(clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or]
                false,
                move |_, value, _, _| value.get::<String>().is_ok_and(|text| this.drop_link(&text))
            ));
            tabs.add_controller(drop);
        }

        let new_tab = super::button("tab-new-symbolic", "New tab");
        new_tab.set_action_name(Some("win.new-tab"));
        new_tab.add_css_class("new-tab-button");
        let overview = super::button("view-grid-symbolic", "Tab overview");
        overview.set_action_name(Some("win.tab-overview"));
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        end.append(&new_tab);
        end.append(&overview);
        if !self.is_app() {
            ui.tab_bar.set_end_action_widget(Some(&end));
        }

        let downloads = downloads::Button::new(self);
        ui.header.pack_end(&downloads.root);
        if !self.is_app() {
            menu::attach(self, &ui.menu);
        }

        let menu = gio::Menu::new();
        let menu_popover = gtk::PopoverMenu::builder().menu_model(&menu).has_arrow(false).halign(gtk::Align::Start).build();
        menu_popover.set_parent(&sidebar.root);
        menu_popover.connect_closed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                // After the chosen command has run.
                glib::idle_add_local_once(move || drop(this.menu_tab.take()));
            }
        ));

        let chrome = Chrome {
            sidebar,
            handle,
            downloads,
            menu,
            menu_popover,
            adjusting: Cell::default(),
            tidy_queued: Cell::default(),
            returning: Cell::default(),
        };
        if self.chrome.set(chrome).is_err() {
            unreachable!("the window is built once");
        }
        self.watch_view(&self.tab_view());
        self.connect_tabs();
        self.connect_containers();
        self.connect_selection();
        self.connect_workspaces();
        self.connect_overview();
        self.apply_tab_layout();
    }

    /// Gives a workspace's tab view the menu of a tab.
    pub(super) fn set_tab_menu(&self, view: &adw::TabView) {
        if let Some(chrome) = self.chrome.get() {
            view.set_menu_model(Some(&chrome.menu));
        }
    }

    /// A tab arrived in one of this window's tab views: from another window, or from another
    /// workspace.
    pub(super) fn attached(self: &Rc<Self>, view: &adw::TabView, page: &adw::TabPage) {
        if self.tab_of(page).is_none() {
            self.adopt(page, view);
        }
        self.tidy_soon();
        self.container_arrived(page);
    }

    pub(super) fn detached(self: &Rc<Self>, view: &adw::TabView, page: &adw::TabPage) {
        if view.n_pages() == 0 {
            // Later than anything a transfer still has to do with this window.
            glib::idle_add_local_full(glib::Priority::LOW, clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                view,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    if view.n_pages() == 0 {
                        this.emptied(&view);
                    }
                    glib::ControlFlow::Break
                }
            ));
        }
        self.tidy_soon();
        self.split_left(page);
    }

    /// Runs when a tab is about to close.
    pub(super) fn closing(self: &Rc<Self>, page: &adw::TabPage) {
        let Some(tab) = self.tab_of(page) else { return };
        crate::extensions::closed(self, &tab);
        super::agent::detach(&tab);
        self.end_pip(&tab);
        self.split_closing(&tab);
        if tab.extension.borrow().is_none() && !tab.uri().is_empty() {
            self.closed.borrow_mut().push((tab.uri(), tab.page.title().into(), tab.container.get()));
        }
        self.tabs.borrow_mut().retain(|t| t.page != *page);
        self.app.spared(crate::app::SPARE_TAB);
    }

    pub(super) fn setup_tab_menu(&self, page: Option<&adw::TabPage>) {
        let tab = page.and_then(|p| self.tab_of(p));
        if let Some(tab) = &tab {
            if !self.in_selection(tab) {
                self.clear_selection();
            }
            self.fill_tab_menu(tab);
        }
        self.menu_tab.replace(tab.as_ref().map(Rc::downgrade).unwrap_or_default());
    }

    fn connect_tabs(self: &Rc<Self>) {
        let ui = &self.ui;
        let Some(chrome) = self.chrome.get() else { return };
        macro_rules! on {
            (|$this:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak(rename_to = $this)] self, move |$($arg),*| { $body; })
            };
        }
        // The bar lays its tabs out when it first appears, and then shows the newest ones.
        ui.tab_bar.connect_map(on!(|this, _| this.reveal_selected_tab()));
        // A page in full screen hides the bars; the sidebar goes with them.
        ui.toolbar.connect_reveal_top_bars_notify(on!(|this, _| this.apply_tab_layout()));

        let group = gio::SimpleAction::new("move-to-group", Some(glib::VariantTy::UINT32));
        group.connect_activate(on!(|this, _, id| {
            if let Some(id) = id.and_then(|v| v.get::<u32>()) {
                this.targets().iter().for_each(|tab| this.set_group(tab, Some(id)));
            }
        }));
        self.window.add_action(&group);
        let simple: [(&str, fn(&Rc<Browser>)); 2] = [
            ("tab-reload", |this| {
                this.targets().iter().for_each(|tab| this.reload_tab(tab, false));
            }),
            ("edit-group", |this| {
                if let Some(group) = this.target().and_then(|t| t.group.get()) {
                    this.edit_group(group);
                }
            }),
        ];
        for (name, run) in simple {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(on!(|this, _, _| run(&this)));
            self.window.add_action(&action);
        }

        let drag = gtk::GestureDrag::new();
        let start = Rc::new(Cell::new((0.0, 0)));
        let pointer = |handle: &gtk::Box, gesture: &gtk::GestureDrag, window: &adw::ApplicationWindow| {
            // In window coordinates: the handle itself moves while it is dragged.
            let (x, y) = gesture.start_point().unwrap_or_default();
            let (dx, dy) = gesture.offset().unwrap_or_default();
            let point = gtk::graphene::Point::new((x + dx) as f32, (y + dy) as f32);
            handle.compute_point(window, &point).map_or(0.0, |p| p.x() as f64)
        };
        drag.connect_drag_begin(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            start,
            move |gesture, _, _| {
                let Some(chrome) = this.chrome.get() else { return };
                start.set((pointer(&chrome.handle, gesture, &this.window), chrome.sidebar.root.width()));
            }
        ));
        let width = move |this: &Browser, gesture: &gtk::GestureDrag| {
            let chrome = this.chrome.get()?;
            let (x, width) = start.get();
            Some(width + (pointer(&chrome.handle, gesture, &this.window) - x) as i32)
        };
        drag.connect_drag_update(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            width,
            move |gesture, _, _| {
                if let (Some(chrome), Some(width)) = (this.chrome.get(), width(&this, gesture)) {
                    chrome.sidebar.set_width(sidebar_width(width));
                }
            }
        ));
        drag.connect_drag_end(on!(|this, gesture, _, _| {
            if let Some(width) = width(&this, gesture) {
                this.app.change(|s| s.sidebar_width = sidebar_width(width));
            }
        }));
        chrome.handle.add_controller(drag);

        self.window.connect_close_request(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                if let Some(chrome) = this.chrome.get() {
                    chrome.menu_popover.unparent();
                }
                this.app.downloads.window_closed(&this);
                glib::Propagation::Proceed
            }
        ));
    }

    /// Shows the tab bar or the sidebar, as the settings say.
    pub(super) fn apply_tab_layout(&self) {
        let Some(chrome) = self.chrome.get() else { return };
        let (vertical, narrow, width) = {
            let settings = self.app.settings.borrow();
            (settings.vertical_tabs, settings.sidebar_collapsed, settings.sidebar_width)
        };
        let ui = &self.ui;
        // An app has no tabs to lay out. Its bar shows by itself while a pop-up is open.
        let vertical = vertical && !self.is_app();
        let shown = vertical && ui.toolbar.reveals_top_bars();
        // Whichever is not shown is cut off from the tabs, so it costs nothing with many of them.
        // Hidden before it lets go of the tabs: hiding ends its animations, which need them.
        if vertical {
            ui.tab_bar.set_visible(false);
        }
        let view = self.tab_view();
        let bar_view = (!vertical).then_some(&view);
        if ui.tab_bar.view().as_ref() != bar_view {
            self.clear_selection();
            ui.tab_bar.set_view(bar_view);
        }
        ui.tab_bar.set_visible(!vertical);
        chrome.sidebar.set_narrow(narrow);
        chrome.sidebar.set_width(if narrow { sidebar::NARROW } else { sidebar_width(width) });
        chrome.sidebar.root.set_visible(shown);
        chrome.handle.set_visible(shown && !narrow);
        chrome.sidebar.set_active(vertical);
        // The workspaces are in the sidebar, or else behind a button in the header bar.
        let button = self.workspace_button();
        if let Some(button) = button {
            button.set_visible(!vertical && !self.private && self.app.workspaces.all().len() > 1);
        }
    }

    /// Scrolls the tab bar to the tab in front. The bar does that itself when the user changes
    /// tabs, but not after a session is restored or when it comes back from vertical tabs, and it
    /// has no call for it; so this moves its scroll bar.
    fn reveal_selected_tab(&self) {
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), clone!(
            #[weak(rename_to = view)]
            self.tab_view(),
            #[weak(rename_to = bar)]
            self.ui.tab_bar,
            move || {
                let Some(selected) = view.selected_page().filter(|p| !p.is_pinned()) else { return };
                let mut scrolled = vec![];
                let mut stack = vec![bar.upcast::<gtk::Widget>()];
                while let Some(widget) = stack.pop() {
                    match widget.downcast::<gtk::ScrolledWindow>() {
                        Ok(found) => scrolled.push(found),
                        Err(widget) => stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling())),
                    }
                }
                let Some(tabs) = scrolled.iter().find(|s| !s.has_css_class("pinned")) else { return };
                let (pinned, all) = (view.n_pinned_pages(), view.n_pages());
                let adjustment = tabs.hadjustment();
                let width = adjustment.upper() / (all - pinned).max(1) as f64;
                let start = (view.page_position(&selected) - pinned) as f64 * width;
                let (from, to) = (adjustment.value(), adjustment.value() + adjustment.page_size());
                if start < from || start + width > to {
                    adjustment.set_value(start + width / 2.0 - adjustment.page_size() / 2.0);
                }
            }
        ));
    }

    pub(crate) fn sidebar(&self) -> Option<Rc<Sidebar>> {
        self.chrome.get().map(|c| c.sidebar.clone())
    }

    pub(crate) fn downloads_button(&self) -> Option<Rc<downloads::Button>> {
        self.chrome.get().map(|c| c.downloads.clone())
    }

    /// The tabs in the order shown.
    pub(crate) fn pages(&self) -> Vec<Rc<Tab>> {
        let tabs = self.tabs.borrow();
        let by_page: HashMap<_, _> = tabs.iter().map(|t| (t.page.clone(), t)).collect();
        let view = &self.tab_view();
        (0..view.n_pages()).filter_map(|i| by_page.get(&view.nth_page(i)).map(|t| (*t).clone())).collect()
    }

    /// The tab whose context menu is open, or else the one in front.
    pub(crate) fn target(&self) -> Option<Rc<Tab>> {
        let menu_tab = self.menu_tab.borrow().upgrade();
        menu_tab.or_else(|| self.current())
    }

    /// What a command acts on: `target`, and the others if it is one of several selected tabs.
    pub(super) fn targets(&self) -> Vec<Rc<Tab>> {
        self.target().map_or(vec![], |tab| self.with_selection(tab))
    }

    // ---- What a tab shows ----

    pub(crate) fn tab_info(&self, page: &adw::TabPage) -> TabInfo {
        let Some(tab) = self.tab_of(page) else {
            return TabInfo { asleep: false, audio: false, muted: false, picked: false, group: None, split: None, container: None };
        };
        let view = tab.view.borrow();
        TabInfo {
            asleep: view.is_none() && !tab.asleep.borrow().uri.is_empty(),
            audio: view.as_ref().is_some_and(|v| v.is_playing_audio()),
            muted: tab.muted.get(),
            picked: self.in_selection(&tab),
            group: tab.group.get().and_then(|id| self.group(id)).map(|g| g.0),
            split: self.split_side(&tab).map(|side| (side, self.on_screen(&tab))),
            container: tab.container.get().and_then(|id| self.app.containers.get(id)),
        }
    }

    /// Call when a tab starts or stops sleeping or making sound, or changes group.
    pub(super) fn tab_changed(&self, tab: &Tab) {
        let info = self.tab_info(&tab.page);
        let indicator = match (&info.group, info.muted, info.audio) {
            _ if tab.control.borrow().is_some() => Indicator::Agent,
            (_, true, _) => Indicator::Muted,
            (_, _, true) => Indicator::Sound,
            (Some(group), ..) => Indicator::Group(group.color),
            _ => Indicator::None,
        };
        if tab.indicator.replace(indicator) != indicator {
            let themed = |name: &str| Some(gio::ThemedIcon::new(name).upcast::<gio::Icon>());
            let icon = match indicator {
                Indicator::None => None,
                Indicator::Agent => themed("input-keyboard-symbolic"),
                Indicator::Sound => themed("audio-volume-high-symbolic"),
                Indicator::Muted => themed("audio-volume-muted-symbolic"),
                Indicator::Group(color) => Some(dot(color).upcast()),
            };
            tab.page.set_indicator_icon(icon.as_ref());
            tab.page.set_indicator_activatable(matches!(indicator, Indicator::Sound | Indicator::Muted));
        }
        tab.page.set_indicator_tooltip(&match (indicator, &info.group) {
            (Indicator::Agent, _) => "An agent controls this tab".to_string(),
            (Indicator::Sound, _) => "Mute tab".to_string(),
            (Indicator::Muted, _) => "Unmute tab".to_string(),
            (_, Some(group)) => group.label().to_string(),
            _ => String::new(),
        });
        if let Some(chrome) = self.chrome.get() {
            chrome.sidebar.update(&tab.page);
        }
    }

    pub(crate) fn sidebar_items(&self) -> Vec<Item> {
        let tabs = self.pages();
        let states: Vec<_> = tabs
            .iter()
            .map(|t| groups::TabState { pinned: t.page.is_pinned(), group: t.group.get(), selected: t.page.is_selected() })
            .collect();
        let all = self.groups.borrow();
        let rows = groups::rows(&states, |id| all.iter().any(|g| g.id == id && g.collapsed));
        let item = |row: &groups::Row| match row {
            groups::Row::Header(id) => Item::Header(*id),
            groups::Row::Tab(i) => Item::Tab(tabs[*i].page.clone()),
        };
        rows.iter().map(item).collect()
    }

    // ---- Tab commands ----

    pub fn close_tab(&self) {
        self.close_together(self.targets());
    }

    pub fn close_other_tabs(&self) {
        let keep = self.targets();
        for tab in self.pages().iter().filter(|t| !keep.iter().any(|k| Rc::ptr_eq(t, k)) && !t.page.is_pinned()) {
            self.tab_view().close_page(&tab.page);
        }
    }

    pub fn close_tabs_to_the_right(&self) {
        let Some(from) = self.target() else { return };
        let tabs = self.pages();
        let position = tabs.iter().position(|t| Rc::ptr_eq(t, &from)).unwrap_or(tabs.len());
        for tab in tabs.iter().skip(position + 1).filter(|t| !t.page.is_pinned()) {
            self.tab_view().close_page(&tab.page);
        }
    }

    /// The pages closed in this window, newest first: address and title.
    pub fn recently_closed(&self) -> Vec<(String, String)> {
        self.closed.borrow().iter().rev().map(|(uri, title, _)| (uri.clone(), title.clone())).collect()
    }

    /// Reopens a closed tab; `index` counts from the newest.
    pub fn reopen(self: &Rc<Self>, index: usize) {
        self.closed_together.take();
        let closed = {
            let mut closed = self.closed.borrow_mut();
            let position = closed.len().checked_sub(index + 1);
            position.map(|p| closed.remove(p))
        };
        if let Some((uri, _, container)) = closed {
            self.open_in(container, &uri, true);
        }
    }

    /// Reopens the tab closed last, or all of them if several were closed at once.
    pub fn reopen_closed(self: &Rc<Self>) {
        let (after, count) = self.closed_together.take();
        if count < 2 || self.closed.borrow().len() != after {
            return self.reopen(0);
        }
        let closed = self.closed.borrow_mut().split_off(after - count);
        // Only the last one loads now; the others do when they are opened.
        let tabs: Vec<_> = closed.iter().map(|(uri, title, _)| self.add_tab(uri, title, None)).collect();
        tabs.iter().zip(&closed).for_each(|(tab, closed)| self.set_container(tab, closed.2));
        if let Some(last) = tabs.last() {
            self.select(last);
        }
    }

    pub fn toggle_pin(&self) {
        let Some(pin) = self.target().map(|t| !t.page.is_pinned()) else { return };
        for tab in self.targets() {
            if pin {
                tab.group.set(None);
            }
            self.tab_view().set_page_pinned(&tab.page, pin);
            self.tab_changed(&tab);
        }
        self.tidy_groups();
    }

    pub fn toggle_mute(&self) {
        let Some(mute) = self.target().map(|t| !t.muted.get()) else { return };
        for tab in self.targets().iter().filter(|t| t.muted.get() != mute) {
            self.toggle_mute_page(&tab.page);
        }
    }

    pub(crate) fn toggle_mute_page(&self, page: &adw::TabPage) {
        let Some(tab) = self.tab_of(page) else { return };
        tab.muted.set(!tab.muted.get());
        if let Some(view) = &*tab.view.borrow() {
            view.set_is_muted(tab.muted.get());
        }
        self.tab_changed(&tab);
    }

    pub fn duplicate_tab(self: &Rc<Self>) {
        let tabs = self.targets();
        let copies: Vec<_> = tabs.iter().map(|tab| self.copy_of(tab)).collect();
        if let [copy] = &copies[..] {
            self.select(copy);
        }
    }

    /// A copy of a tab, next to it and asleep.
    fn copy_of(&self, tab: &Tab) -> Rc<Tab> {
        let state = match &*tab.view.borrow() {
            Some(view) => view.session_state().and_then(|s| s.serialize()),
            None => tab.asleep.borrow().state.clone(),
        };
        let new = self.add_tab(&tab.uri(), &tab.page.title(), Some(&tab.page));
        new.asleep.borrow_mut().state = state;
        new.page.set_icon(tab.page.icon().as_ref());
        new
    }

    pub fn new_tab_to_the_right(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return self.new_tab() };
        let new = self.add_tab("", "", Some(&tab.page));
        // Directly next to it, not after the tabs it opened earlier.
        let position = self.tab_view().page_position(&tab.page) + 1;
        self.tab_view().reorder_page(&new.page, position.max(self.tab_view().n_pinned_pages()));
        self.select(&new);
    }

    pub fn sleep_tab(&self) {
        let (front, behind): (Vec<_>, Vec<_>) = self.targets().into_iter().partition(|t| self.on_screen(t));
        if behind.is_empty() && !front.is_empty() {
            self.toast(if front[0].page.is_selected() { "The tab in front cannot sleep" } else { "A tab on screen cannot sleep" });
        }
        behind.iter().for_each(|tab| self.sleep(tab));
    }

    /// Puts a background tab to sleep, or reports why not. For the task manager.
    pub(crate) fn sleep_page(&self, page: &adw::TabPage) {
        if let Some(tab) = self.tab_of(page).filter(|tab| !self.on_screen(tab)) {
            self.sleep(&tab);
        }
    }

    pub fn select_tab(&self, index: usize) {
        if let Some(tab) = self.pages().get(index) {
            self.select(tab);
        }
    }

    pub fn select_last_tab(&self) {
        if let Some(tab) = self.pages().last() {
            self.select(tab);
        }
    }

    /// Goes to the next or previous tab, around the ends.
    pub fn cycle_tab(&self, forward: bool) {
        let view = &self.tab_view();
        let moved = if forward { view.select_next_page() } else { view.select_previous_page() };
        if !moved {
            let tabs = self.pages();
            if let Some(tab) = if forward { tabs.first() } else { tabs.last() } {
                view.set_selected_page(&tab.page);
            }
        }
    }

    pub fn move_tab(&self, forward: bool) {
        let Some(tab) = self.current() else { return };
        let view = &self.tab_view();
        if forward { view.reorder_forward(&tab.page) } else { view.reorder_backward(&tab.page) };
    }

    pub fn move_tab_to_new_window(self: &Rc<Self>) {
        if let Some(tab) = self.target() {
            self.move_page_to_new_window(&tab.page);
        }
    }

    pub(crate) fn move_page_to_new_window(self: &Rc<Self>, page: &adw::TabPage) {
        let Some(tab) = self.tab_of(page) else { return };
        let tabs = self.with_selection(tab);
        if self.tabs.borrow().len() == tabs.len() {
            return; // They have their own window already.
        }
        let front = tabs.iter().find(|t| t.page.is_selected()).unwrap_or(&tabs[0]).clone();
        self.step_aside(&tabs);
        let new = self.app.open_window(self.private);
        new.receive(&front, || {
            for (position, tab) in tabs.iter().enumerate() {
                self.tab_view().transfer_page(&tab.page, &new.tab_view(), position as i32);
            }
        });
        new.window.present();
    }

    /// Opens what was dropped on the tabs, if it is an address. Returns whether it was.
    pub(crate) fn drop_link(self: &Rc<Self>, text: &str) -> bool {
        let first = text.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#'));
        let Some(uri) = first.and_then(super::address) else { return false };
        self.open(&uri, true);
        true
    }

    /// Takes over a tab that was dragged or moved here from another window, into `view`.
    fn adopt(self: &Rc<Self>, page: &adw::TabPage, view: &adw::TabView) {
        let windows = self.app.windows.borrow().clone();
        let from = windows.iter().find(|w| !Rc::ptr_eq(w, self) && w.tab_of(page).is_some());
        let Some(from) = from else { return }; // A new tab of our own, still being made.
        let Some(tab) = from.tab_of(page) else { return };
        from.tabs.borrow_mut().retain(|t| !Rc::ptr_eq(t, &tab));
        tab.owner.replace(Rc::downgrade(self));
        tab.group.set(None);
        tab.picked.set(false);
        tab.workspace.set(self.workspace_of_view(view));
        self.tabs.borrow_mut().push(tab.clone());
        self.tab_changed(&tab);
        if tab.control.borrow().is_some() {
            // The agent was let into the tab where it was. This replaces the view, so not mid-move.
            let (this, tab) = (self.clone(), tab.clone());
            glib::idle_add_local_once(move || super::agent::revoke(&this, &tab));
        }
        if self.in_front(&tab) {
            self.selected(); // The toolbar could not show a tab this window did not have yet.
        }
        let returning = self.chrome.get().is_some_and(|c| c.returning.take());
        if from.private != self.private && !returning {
            // Its page belongs to the other kind of session. Send it back.
            let (this, from, page) = (self.clone(), from.clone(), page.clone());
            glib::idle_add_local_once(move || {
                if let Some(chrome) = from.chrome.get() {
                    chrome.returning.set(true);
                }
                this.tab_view().transfer_page(&page, &from.tab_view(), from.tab_view().n_pages());
                this.toast("Tabs cannot move between private and normal windows");
            });
        }
    }

    // ---- Groups ----

    /// A group and how many tabs it has.
    pub(crate) fn group(&self, id: u32) -> Option<(Group, usize)> {
        let group = self.groups.borrow().iter().find(|g| g.id == id).cloned()?;
        let count = self.tabs.borrow().iter().filter(|t| t.group.get() == Some(id)).count();
        Some((group, count))
    }

    /// The groups of the workspace on screen.
    pub fn groups(&self) -> Vec<Group> {
        let here = self.workspace();
        let tabs = self.tabs.borrow();
        let used = |g: &&Group| tabs.iter().any(|t| t.group.get() == Some(g.id) && t.workspace.get() == here);
        self.groups.borrow().iter().filter(used).cloned().collect()
    }

    fn group_tabs(&self, id: u32) -> Vec<Rc<Tab>> {
        self.pages().into_iter().filter(|t| t.group.get() == Some(id)).collect()
    }

    /// Starts a group with the targeted tab and asks for its name.
    pub fn new_group(self: &Rc<Self>) {
        let tabs = self.targets();
        let Some((first, rest)) = tabs.split_first() else { return };
        let id = self.start_group(first);
        rest.iter().for_each(|tab| self.set_group(tab, Some(id)));
        self.edit_group(id);
    }

    pub(crate) fn start_group(&self, tab: &Rc<Tab>) -> u32 {
        let group = groups::new_group(&self.groups.borrow());
        let id = group.id;
        self.groups.borrow_mut().push(group);
        self.set_group(tab, Some(id));
        id
    }

    pub fn ungroup_tab(&self) {
        // Each leaves past the end of its group, so the last goes first or they would change order.
        for tab in self.targets().iter().rev().filter(|t| t.group.get().is_some()) {
            self.set_group(tab, None);
        }
    }

    pub(crate) fn set_group(&self, tab: &Rc<Tab>, group: Option<u32>) {
        let group = group.filter(|id| self.groups.borrow().iter().any(|g| g.id == *id));
        if group.is_some() && tab.page.is_pinned() {
            self.tab_view().set_page_pinned(&tab.page, false);
        }
        if let Some(last) = group.and_then(|id| self.group_tabs(id).pop()) {
            // Join at the end of the group.
            let from = self.tab_view().page_position(&tab.page);
            let to = self.tab_view().page_position(&last.page);
            self.reorder(&tab.page, if from < to { to } else { to + 1 });
        } else if group.is_none() && let Some(last) = tab.group.get().and_then(|id| self.group_tabs(id).pop()) {
            // Leave past the end of the group, not from its middle.
            let from = self.tab_view().page_position(&tab.page);
            self.reorder(&tab.page, self.tab_view().page_position(&last.page).max(from));
        }
        tab.group.set(group);
        self.tab_changed(tab);
        self.tidy_groups();
    }

    pub(super) fn reorder(&self, page: &adw::TabPage, position: i32) {
        let Some(chrome) = self.chrome.get() else { return };
        chrome.adjusting.set(true);
        self.tab_view().reorder_page(page, position);
        chrome.adjusting.set(false);
    }

    /// The user moved a tab along the tab bar.
    pub(super) fn reordered(&self, page: &adw::TabPage) {
        let Some(chrome) = self.chrome.get() else { return };
        if chrome.adjusting.get() {
            return;
        }
        if let Some(tab) = self.tab_of(page) {
            let tabs = self.pages();
            let position = tabs.iter().position(|t| Rc::ptr_eq(t, &tab)).unwrap_or(0);
            let near = |at: Option<usize>| {
                at.and_then(|i| tabs.get(i)).filter(|t| !t.page.is_pinned()).and_then(|t| t.group.get())
            };
            let group = groups::group_after_move(near(position.checked_sub(1)), tab.group.get(), near(Some(position + 1)));
            tab.group.set(group.filter(|_| !page.is_pinned()));
            self.tab_changed(&tab);
            self.split_moved(&tab);
        }
        self.tidy_groups();
    }

    /// A tab was dropped in the sidebar. With `join` it takes the group of where it landed.
    pub(crate) fn drop_tab(self: &Rc<Self>, page: &adw::TabPage, target: Target, join: bool) {
        if self.tab_of(page).is_none() {
            // From another window: bring it here first.
            let windows = self.app.windows.borrow().clone();
            let Some(from) = windows.iter().find(|w| w.tab_of(page).is_some()) else { return };
            if from.private != self.private {
                self.toast("Tabs cannot move between private and normal windows");
                return;
            }
            from.tab_view().transfer_page(page, &self.tab_view(), self.tab_view().n_pages());
        }
        let Some(tab) = self.tab_of(page) else { return };
        let view = &self.tab_view();
        let (anchor, after, group) = match target {
            Target::Before(anchor) => (anchor, false, None),
            Target::After(anchor) => (anchor, true, None),
            Target::Group(id) => match self.group_tabs(id).first() {
                Some(first) => (first.page.clone(), false, Some(id)),
                None => return,
            },
        };
        let group = group.or_else(|| self.tab_of(&anchor).and_then(|t| t.group.get())).filter(|_| join);
        if anchor != *page {
            if page.is_pinned() {
                view.set_page_pinned(page, false);
            }
            let (from, to) = (view.page_position(page), view.page_position(&anchor) + after as i32);
            self.reorder(page, if from < to { to - 1 } else { to });
        }
        tab.group.set(group);
        self.tab_changed(&tab);
        self.split_moved(&tab);
        self.tidy_groups();
    }

    pub(crate) fn toggle_group_collapsed(&self, id: u32) {
        self.change_group(id, |g| g.collapsed = !g.collapsed);
        if self.group(id).is_some_and(|(group, _)| group.collapsed) {
            self.group_tabs(id).iter().for_each(|t| t.picked.set(false)); // Out of sight.
            self.show_selection();
        }
    }

    pub(super) fn change_group(&self, id: u32, edit: impl FnOnce(&mut Group)) {
        if let Some(group) = self.groups.borrow_mut().iter_mut().find(|g| g.id == id) {
            edit(group);
        }
        for tab in self.group_tabs(id) {
            self.tab_changed(&tab);
        }
        self.tidy_groups();
    }

    pub(crate) fn ungroup(&self, id: u32) {
        for tab in self.group_tabs(id) {
            tab.group.set(None);
            self.tab_changed(&tab);
        }
        self.tidy_groups();
    }

    pub(crate) fn close_group(&self, id: u32) {
        for tab in self.group_tabs(id) {
            self.tab_view().close_page(&tab.page);
        }
        self.tidy_groups();
    }

    /// Shows a group: expands it and goes to its first tab.
    pub(crate) fn show_group(&self, id: u32) {
        self.change_group(id, |g| g.collapsed = false);
        if let Some(tab) = self.group_tabs(id).first() {
            self.select(tab);
        }
    }

    pub(super) fn tidy_soon(self: &Rc<Self>) {
        let Some(chrome) = self.chrome.get() else { return };
        self.app.save_session_soon();
        if !chrome.tidy_queued.replace(true) {
            glib::idle_add_local_once(clone!(
                #[weak(rename_to = this)]
                self,
                move || this.tidy_groups()
            ));
        }
    }

    /// Keeps each group one run of tabs, forgets groups without tabs, and updates the sidebar.
    pub(crate) fn tidy_groups(&self) {
        let Some(chrome) = self.chrome.get() else { return };
        chrome.tidy_queued.set(false);
        self.tidy_splits();
        let view = &self.tab_view();
        let tabs: Vec<_> = self.pages().into_iter().filter(|t| !t.page.is_pinned()).collect();
        let order = groups::contiguous(&tabs.iter().map(|t| t.group.get()).collect::<Vec<_>>());
        if order.iter().enumerate().any(|(position, from)| position != *from) {
            for (position, from) in order.iter().enumerate() {
                self.reorder(&tabs[*from].page, view.n_pinned_pages() + position as i32);
            }
        }
        let all = self.tabs.borrow().clone();
        self.groups.borrow_mut().retain(|g| all.iter().any(|t| t.group.get() == Some(g.id)));
        for tab in all.iter().filter(|t| t.group.get().is_some() != matches!(t.indicator.get(), Indicator::Group(_))) {
            self.tab_changed(tab); // A tab that was born into its parent's group, or lost its group.
        }
        chrome.sidebar.sync_now();
        if !self.selection().is_empty() {
            self.show_selection(); // The bar makes new widgets for tabs that were pinned or moved.
        }
    }

    /// The window for naming, colouring and dissolving a group.
    pub(crate) fn edit_group(self: &Rc<Self>, id: u32) {
        let Some((group, _)) = self.group(id) else { return };
        let name = adw::EntryRow::builder().title("Name").text(&group.name).build();
        let fields = adw::PreferencesGroup::new();
        fields.add(&name);
        let colors = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
        let mut first: Option<gtk::ToggleButton> = None;
        for (i, (label, _)) in groups::COLORS.iter().enumerate() {
            let swatch = gtk::ToggleButton::builder()
                .tooltip_text(*label)
                .active(i == group.color)
                .css_classes(["group-swatch".to_string(), format!("group-{i}")])
                .build();
            match &first {
                Some(first) => swatch.set_group(Some(first)),
                None => first = Some(swatch.clone()),
            }
            swatch.connect_toggled(clone!(
                #[weak(rename_to = this)]
                self,
                move |swatch| {
                    if swatch.is_active() {
                        this.change_group(id, |g| g.color = i);
                    }
                }
            ));
            colors.append(&swatch);
        }
        let ungroup = gtk::Button::builder().label("Ungroup").hexpand(true).build();
        let close = gtk::Button::builder().label("Close Group").hexpand(true).css_classes(["destructive-action"]).build();
        let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
        buttons.append(&ungroup);
        buttons.append(&close);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(6)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        content.append(&fields);
        content.append(&colors);
        content.append(&buttons);
        let toolbar = adw::ToolbarView::builder().content(&content).build();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        let dialog = adw::Dialog::builder().title("Tab Group").content_width(380).child(&toolbar).build();

        name.connect_changed(clone!(
            #[weak(rename_to = this)]
            self,
            move |name| this.change_group(id, |g| g.name = name.text().into())
        ));
        name.connect_entry_activated(clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        ungroup.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            move |_| {
                this.ungroup(id);
                dialog.close();
            }
        ));
        close.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            move |_| {
                dialog.close();
                this.close_group(id);
            }
        ));
        dialog.present(Some(&self.window));
        name.grab_focus();
    }

    // ---- The tab context menu ----

    pub(super) fn fill_tab_menu(&self, tab: &Tab) {
        let Some(chrome) = self.chrome.get() else { return };
        let menu = &chrome.menu;
        menu.remove_all();
        let section = |items: &[(&str, &str)]| {
            let section = gio::Menu::new();
            for (label, action) in items {
                section.append(Some(label), Some(&format!("win.{action}")));
            }
            section
        };
        let selection = self.selection();
        if selection.iter().any(|t| std::ptr::eq(&**t, tab)) {
            return self.fill_selection_menu(tab, &selection);
        }
        let pinned = tab.page.is_pinned();
        menu.append_section(
            None,
            &section(&[
                ("New Tab to the Right", "new-tab-right"),
                ("Reload", "tab-reload"),
                ("Duplicate", "duplicate-tab"),
                (if pinned { "Unpin" } else { "Pin" }, "pin-tab"),
                (if tab.muted.get() { "Unmute" } else { "Mute" }, "mute-tab"),
                ("Put to Sleep", "sleep-tab"),
            ]),
        );
        let grouping = section(&[("Add to New Group", "new-group")]);
        let others = gio::Menu::new();
        for group in self.groups().iter().filter(|g| Some(g.id) != tab.group.get()) {
            let item = gio::MenuItem::new(Some(group.label()), None);
            item.set_action_and_target_value(Some("win.move-to-group"), Some(&group.id.to_variant()));
            others.append_item(&item);
        }
        if others.n_items() > 0 {
            grouping.append_submenu(Some("Move to Group"), &others);
        }
        if tab.group.get().is_some() {
            grouping.append(Some("Remove from Group"), Some("win.ungroup-tab"));
            grouping.append(Some("Edit Group…"), Some("win.edit-group"));
        }
        if self.tabs.borrow().len() > 1 {
            grouping.append(Some("Move to New Window"), Some("win.move-tab-to-window"));
        }
        self.add_workspace_menu(&grouping, "Move to Workspace");
        self.add_container_menu(tab, &grouping);
        menu.append_section(None, &grouping);
        menu.append_section(None, &self.split_menu(tab));
        menu.append_section(None, &self.send_menu(&[tab]));
        menu.append_section(
            None,
            &section(&[
                ("Close", "close-tab"),
                ("Close Other Tabs", "close-other-tabs"),
                ("Close Tabs to the Right", "close-tabs-right"),
                ("Close Duplicate Tabs", "close-duplicate-tabs"),
                ("Reopen Closed Tab", "reopen-tab"),
            ]),
        );
    }

    /// The same for several selected tabs, one of which was clicked.
    fn fill_selection_menu(&self, clicked: &Tab, tabs: &[Rc<Tab>]) {
        let Some(chrome) = self.chrome.get() else { return };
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
            (format!("{} {count} Tabs", if clicked.page.is_pinned() { "Unpin" } else { "Pin" }), "pin-tab"),
            (format!("{} {count} Tabs", if clicked.muted.get() { "Unmute" } else { "Mute" }), "mute-tab"),
        ];
        // The tab in front stays awake.
        let sleepers = count - 1;
        items.push((format!("Put {sleepers} {} to Sleep", if sleepers == 1 { "Tab" } else { "Tabs" }), "sleep-tab"));
        chrome.menu.append_section(None, &section(&items));

        let grouping = section(&[(format!("Add {count} Tabs to New Group"), "new-group")]);
        let others = gio::Menu::new();
        for group in self.groups().iter().filter(|g| !tabs.iter().all(|t| t.group.get() == Some(g.id))) {
            let item = gio::MenuItem::new(Some(group.label()), None);
            item.set_action_and_target_value(Some("win.move-to-group"), Some(&group.id.to_variant()));
            others.append_item(&item);
        }
        if others.n_items() > 0 {
            grouping.append_submenu(Some(&format!("Move {count} Tabs to Group")), &others);
        }
        match tabs.iter().filter(|t| t.group.get().is_some()).count() {
            0 => {}
            1 => grouping.append(Some("Remove 1 Tab from Group"), Some("win.ungroup-tab")),
            grouped => grouping.append(Some(&format!("Remove {grouped} Tabs from Group")), Some("win.ungroup-tab")),
        }
        if self.tabs.borrow().len() > count {
            grouping.append(Some(&format!("Move {count} Tabs to New Window")), Some("win.move-tab-to-window"));
        }
        self.add_workspace_menu(&grouping, &format!("Move {count} Tabs to Workspace"));
        chrome.menu.append_section(None, &grouping);
        if let [first, second] = tabs {
            let together = self.split_side(first).is_some() && self.split_partner(first).is_some_and(|p| Rc::ptr_eq(&p, second));
            let label = if together { "Close Split View" } else { "Open in Split View" };
            chrome.menu.append_section(None, &section(&[(label.into(), "split-view")]));
        }
        chrome.menu.append_section(None, &self.send_menu(&tabs.iter().map(|tab| &**tab).collect::<Vec<_>>()));
        chrome.menu.append_section(
            None,
            &section(&[
                (format!("Close {count} Tabs"), "close-tab"),
                ("Close Other Tabs".into(), "close-other-tabs"),
                ("Close Duplicate Tabs".into(), "close-duplicate-tabs"),
                ("Reopen Closed Tab".into(), "reopen-tab"),
            ]),
        );
    }

    /// Opens the tab context menu in the sidebar, at a point of `widget`.
    pub(crate) fn show_tab_menu(&self, page: &adw::TabPage, widget: &impl IsA<gtk::Widget>, x: f64, y: f64) {
        let (Some(chrome), Some(tab)) = (self.chrome.get(), self.tab_of(page)) else { return };
        if !self.in_selection(&tab) {
            self.clear_selection();
        }
        self.fill_tab_menu(&tab);
        self.menu_tab.replace(Rc::downgrade(&tab));
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let point = widget.compute_point(&chrome.sidebar.root, &point).unwrap_or(point);
        chrome.menu_popover.set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        chrome.menu_popover.popup();
    }

    // ---- Session ----

    pub fn session_json(&self) -> Value {
        // Pages of extensions are theirs to open again.
        let keep = |t: &Rc<Tab>| t.extension.borrow().is_none() && !t.uri().is_empty();
        // Of every workspace, one after the other.
        let tabs: Vec<_> = self.all_pages().into_iter().filter(keep).collect();
        let selected = self.tab_view().selected_page();
        let here = self.workspace();
        let tab = |t: &Rc<Tab>| {
            let mut tab =
                json!({ "uri": t.uri(), "title": t.page.title().as_str(), "pinned": t.page.is_pinned(), "used": t.used.get() });
            if let Some(group) = t.group.get() {
                tab["group"] = json!(group);
            }
            // Files from before workspaces have neither, and their tabs are in Home.
            if t.workspace.get() != HOME {
                tab["workspace"] = json!(t.workspace.get());
            }
            if t.workspace.get() != here && t.page.is_selected() {
                tab["front"] = json!(true);
            }
            self.split_json(t, &mut tab);
            if let Some(container) = t.container.get() {
                tab["container"] = json!(container);
            }
            tab
        };
        let mut window = json!({
            "selected": tabs.iter().position(|t| Some(&t.page) == selected.as_ref()),
            "tabs": tabs.iter().map(tab).collect::<Vec<_>>(),
        });
        let groups: Vec<_> =
            self.groups.borrow().iter().filter(|g| tabs.iter().any(|t| t.group.get() == Some(g.id))).cloned().collect();
        if !groups.is_empty() {
            window["groups"] = json!(groups);
        }
        if here != HOME {
            window["workspace"] = json!(here);
        }
        window
    }

    /// Adds the tabs of a saved window, asleep.
    pub fn restore(&self, json: &Value) {
        // A link from another program may have opened a tab already; that one stays in front.
        let already_open = !self.tabs.borrow().is_empty();
        // A workspace that was deleted since: its tabs are in the first one.
        let known = self.app.workspaces.ids();
        let space = |saved: &Value| {
            let id = saved["workspace"].as_u64().map_or(HOME, |id| id as u32);
            if self.private {
                self.workspace()
            } else if known.contains(&id) {
                id
            } else {
                self.app.workspaces.first()
            }
        };
        if !already_open {
            self.restore_workspace(space(json));
        }
        let now = self.app.now();
        // Files from before groups existed have none, and nothing here depends on the field.
        let mut groups: Vec<Group> = serde_json::from_value(json["groups"].clone()).unwrap_or_default();
        let taken = self.groups.borrow().iter().map(|g| g.id).max().unwrap_or(0);
        let mut seen = std::collections::HashSet::new();
        groups.retain(|g| seen.insert(g.id));
        let tabs = json["tabs"].as_array().into_iter().flatten().map(|t| {
            let tab = self.add_tab_in(space(t), t["uri"].as_str().unwrap_or_default(), t["title"].as_str().unwrap_or_default(), None);
            let pinned = t["pinned"] == true;
            self.view_of(&tab).set_page_pinned(&tab.page, pinned);
            // A time that lies ahead is of another clock; such a tab was used now.
            tab.used.set(t["used"].as_u64().filter(|used| *used <= now).unwrap_or(now));
            let group = t["group"].as_u64().map(|id| id as u32).filter(|id| !pinned && seen.contains(id));
            tab.group.set(group.map(|id| id + taken));
            self.set_container(&tab, t["container"].as_u64().map(|id| id as u32));
            tab
        });
        let tabs: Vec<_> = tabs.collect();
        groups.iter_mut().for_each(|g| g.id += taken);
        self.groups.borrow_mut().extend(groups);
        self.restore_splits(json, &tabs);
        // The tab in front of each workspace that is not on screen.
        let saved = json["tabs"].as_array().into_iter().flatten();
        for (tab, _) in tabs.iter().zip(saved).filter(|(tab, saved)| saved["front"] == true && tab.workspace.get() != self.workspace()) {
            self.select(tab);
        }
        let front = tabs.get(json["selected"].as_u64().unwrap_or(0) as usize);
        if let Some(tab) = front.filter(|tab| !already_open && tab.workspace.get() == self.workspace()) {
            self.select(tab);
        }
        self.tidy_groups();
        self.reveal_selected_tab();
    }
}

fn sidebar_width(width: i32) -> i32 {
    width.clamp(160, 520)
}

// ---- For the menus ----

impl Browser {
    pub fn zoom_level(&self) -> f64 {
        self.current_view().map_or(self.app.settings.borrow().zoom, |v| v.zoom_level())
    }

    pub fn show_downloads(&self) {
        if let Some(chrome) = self.chrome.get() {
            chrome.downloads.show();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, js, page, pause, serve, until};
    use webkit6::WebView;

    fn titles(browser: &Browser) -> String {
        browser.pages().iter().map(|t| t.page.title().to_string()).collect::<Vec<_>>().join(",")
    }

    fn listed(browser: &Browser) -> String {
        let sidebar = browser.sidebar().unwrap();
        sidebar.sync_now();
        let name = |item: &Item| match item {
            Item::Header(id) => format!("[{}]", browser.group(*id).unwrap().0.label()),
            Item::Tab(page) => page.title().into(),
        };
        sidebar.items().iter().map(name).collect::<Vec<_>>().join(",")
    }

    fn titled_pages() -> (soup::Server, String, Rc<RefCell<Vec<String>>>) {
        serve(|path, message| page(message, &format!("<!doctype html><title>Tab {}</title><body>page", &path[1..])))
    }

    #[gtk::test]
    #[ignore]
    fn groups_pins_and_the_session_file() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = titled_pages();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let tabs: Vec<_> = (0..6).map(|i| browser.add_tab(&format!("{base}/{i}"), &format!("Tab {i}"), None)).collect();

            // A group is one run of tabs, wherever its tabs were.
            let work = browser.start_group(&tabs[1]);
            browser.set_group(&tabs[4], Some(work));
            assert_eq!(titles(&browser), "New Tab,Tab 0,Tab 1,Tab 4,Tab 2,Tab 3,Tab 5");
            browser.change_group(work, |g| (g.name, g.color) = ("Work".into(), 5));
            assert!(tabs[4].indicator.get() == Indicator::Group(5), "no colour marker in the tab bar");
            assert!(tabs[4].page.indicator_icon().is_some() && tabs[0].page.indicator_icon().is_none());
            assert_eq!(tabs[4].page.indicator_tooltip(), "Work");

            // Dragged along the tab bar into a group, and out again.
            browser.tab_view().reorder_page(&tabs[5].page, 3);
            assert_eq!(tabs[5].group.get(), Some(work));
            browser.tab_view().reorder_last(&tabs[5].page);
            assert_eq!(tabs[5].group.get(), None);
            assert_eq!(titles(&browser), "New Tab,Tab 0,Tab 1,Tab 4,Tab 2,Tab 3,Tab 5");

            // The context menu's commands act on the tab it was opened on.
            browser.fill_tab_menu(&tabs[2]);
            browser.menu_tab.replace(Rc::downgrade(&tabs[2]));
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "pin-tab", None);
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "mute-tab", None);
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "move-to-group", Some(&work.to_variant()));
            assert!(!tabs[2].page.is_pinned() && tabs[2].group.get() == Some(work), "a grouped tab cannot stay pinned");
            assert!(tabs[2].muted.get() && tabs[2].indicator.get() == Indicator::Muted);
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "mute-tab", None);
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "pin-tab", None);
            assert!(tabs[2].page.is_pinned() && tabs[2].group.get().is_none(), "a pinned tab cannot stay grouped");
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "new-tab-right", None);
            assert_eq!(titles(&browser), "Tab 2,New Tab,New Tab,Tab 0,Tab 1,Tab 4,Tab 3,Tab 5");
            browser.menu_tab.take();
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "close-tab", None);
            assert_eq!(titles(&browser), "Tab 2,New Tab,Tab 0,Tab 1,Tab 4,Tab 3,Tab 5");

            let play = browser.start_group(&tabs[3]);
            browser.change_group(play, |g| g.name = "Play".into());
            browser.toggle_group_collapsed(play);

            // The sidebar lists groups as sections; a collapsed one hides its tabs.
            assert!(browser.ui.tab_bar.is_visible() && browser.sidebar().unwrap().items().is_empty());
            app.change(|s| s.vertical_tabs = true);
            assert!(!browser.ui.tab_bar.is_visible() && browser.ui.tab_bar.view().is_none(), "the tab bar is still there");
            assert_eq!(listed(&browser), "New Tab,Tab 0,[Work],Tab 1,Tab 4,[Play],Tab 5");
            browser.toggle_group_collapsed(play);
            assert_eq!(listed(&browser), "New Tab,Tab 0,[Work],Tab 1,Tab 4,[Play],Tab 3,Tab 5");
            browser.toggle_group_collapsed(play);

            // Dropped in the sidebar: onto a group's header, next to a grouped tab, next to a loose one.
            browser.drop_tab(&tabs[5].page, Target::Group(work), true);
            assert_eq!(listed(&browser), "New Tab,Tab 0,[Work],Tab 5,Tab 1,Tab 4,[Play]");
            browser.drop_tab(&tabs[5].page, Target::After(tabs[0].page.clone()), true);
            assert_eq!((listed(&browser).as_str(), tabs[5].group.get()), ("New Tab,Tab 0,Tab 5,[Work],Tab 1,Tab 4,[Play]", None));
            browser.drop_tab(&tabs[0].page, Target::After(tabs[4].page.clone()), true);
            assert_eq!(listed(&browser), "New Tab,Tab 5,[Work],Tab 1,Tab 4,Tab 0,[Play]");

            // All of it is in the session file, and comes back.
            let saved = browser.session_json();
            assert_eq!(testing::tabs(&saved)[0], json!({ "uri": format!("{base}/2"), "title": "Tab 2", "pinned": true }));
            assert_eq!(testing::tabs(&saved)[2], json!({ "uri": format!("{base}/1"), "title": "Tab 1", "pinned": false, "group": work }));
            assert_eq!(saved["groups"][0], json!({ "id": work, "name": "Work", "color": 5, "collapsed": false }));
            assert_eq!((saved["groups"][1]["name"].as_str(), saved["groups"][1]["collapsed"].as_bool()), (Some("Play"), Some(true)));
            app.save_session();

            let again = testing::app(data.path()).await;
            let restored = again.front();
            until("the tabs to come back", || restored.pages().len() == 6).await;
            let view = restored.current_view().expect("the tab in front is awake");
            until("the tab in front to load", || !view.is_loading() && view.title().is_some_and(|t| t == "Tab 2")).await;
            assert_eq!(testing::tabs(&restored.session_json()), testing::tabs(&saved));
            assert_eq!(restored.session_json()["groups"], saved["groups"]);
            assert_eq!(listed(&restored), "Tab 5,[Work],Tab 1,Tab 4,Tab 0,[Play]");

            // Dissolving and closing groups.
            let work = restored.groups()[0].id;
            restored.ungroup(work);
            assert_eq!(listed(&restored), "Tab 5,Tab 1,Tab 4,Tab 0,[Play]");
            restored.close_group(restored.groups()[0].id);
            assert_eq!(listed(&restored), "Tab 5,Tab 1,Tab 4,Tab 0");
            assert!(restored.groups().is_empty());
            assert_eq!(restored.recently_closed(), [(format!("{base}/3"), "Tab 3".to_string())]);

            // A session file from before groups existed.
            let old = again.open_window(false);
            old.restore(&json!({ "selected": 0, "tabs": [{ "uri": format!("{base}/9"), "title": "Old", "pinned": true }] }));
            assert!(old.pages().len() == 1 && old.pages()[0].page.is_pinned() && old.groups().is_empty());
        });
    }

    #[gtk::test]
    #[ignore]
    fn changing_layout_or_window_keeps_pages_and_frees_closed_ones() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = titled_pages();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            for name in ["a", "b", "c"] {
                browser.open(&format!("{base}/{name}"), true);
                let view = browser.current_view().unwrap();
                until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == format!("Tab {name}"))).await;
            }
            let views = |browser: &Browser| browser.pages().iter().filter_map(|t| t.view()).collect::<Vec<WebView>>();
            let before = views(&browser);
            let loads = requests.borrow().len();
            assert_eq!(before.len(), 3);
            let sidebar = browser.sidebar().unwrap();

            for vertical in [true, false, true] {
                app.change(|s| s.vertical_tabs = vertical);
                pause(300).await;
                assert_eq!(views(&browser), before, "switching layout replaced a page");
                assert_eq!(requests.borrow().len(), loads, "switching layout reloaded a page");
                assert_eq!((browser.ui.tab_bar.is_visible(), sidebar.root.is_visible()), (!vertical, vertical));
                assert!(before[2].is_mapped(), "the page in front is not shown");
            }

            // Many tabs: the sidebar does not make a row for each, and loads none.
            for i in 0..600 {
                browser.add_tab(&format!("{base}/s{i}"), &format!("Sleeper {i}"), None);
            }
            browser.tidy_groups();
            pause(500).await;
            let (rows, listed) = sidebar.counts();
            assert_eq!(listed, 604);
            assert!((1..300).contains(&rows), "{rows} row widgets for {listed} tabs");
            assert_eq!(requests.borrow().len(), loads, "a background tab was loaded");
            assert_eq!(browser.tab_info(&browser.pages()[10].page).asleep, true);
            browser.select(&browser.pages()[603]);
            pause(300).await;
            assert!(sidebar.counts().0 < 300);
            let last = browser.current_view().unwrap();
            until("the last tab", || !last.is_loading() && last.title().is_some_and(|t| t == "Tab s599")).await;
            browser.select(&browser.pages()[3]);

            app.change(|s| s.sidebar_collapsed = true);
            assert_eq!(sidebar.root.width_request(), sidebar::NARROW);
            app.change(|s| (s.sidebar_collapsed, s.sidebar_width) = (false, 300));
            assert_eq!(sidebar.root.width_request(), 300);
            app.change(|s| s.vertical_tabs = false);
            assert_eq!(sidebar.counts().1, 0, "an unused sidebar still lists tabs");
            assert_eq!(sidebar.counts().0, 0, "an unused sidebar still holds rows");

            // A link dropped on the tabs opens; other text does not.
            let count = browser.pages().len();
            assert!(!browser.drop_link("just some words"));
            assert!(browser.drop_link(&format!("# a comment\r\n{base}/dropped\r\n{base}/second")));
            assert_eq!((browser.pages().len(), browser.current().unwrap().uri()), (count + 1, format!("{base}/dropped")));
            browser.close_tab();
            browser.select(&browser.pages()[3]);

            // "Close other tabs" spares pinned ones.
            browser.tab_view().set_page_pinned(&browser.pages()[1].page, true);
            browser.menu_tab.replace(Rc::downgrade(&browser.pages()[3]));
            browser.close_other_tabs();
            browser.menu_tab.take();
            assert_eq!(titles(&browser), "Tab a,Tab c");
            until("the closed tabs' views to be freed", || !before[1].is_mapped() && views(&browser).len() == 2).await;
            let closed = before[1].downgrade();
            let (kept_a, kept_c) = (before[0].clone(), before[2].clone());
            drop(before);
            until("the closed tab's view to be freed", || closed.upgrade().is_none()).await;
            let loads = requests.borrow().len();

            // A tab moved to its own window is the same page, and answers to the new window.
            let moved = browser.pages()[1].clone();
            browser.move_page_to_new_window(&moved.page);
            let other = app.windows.borrow().last().unwrap().clone();
            assert!(!Rc::ptr_eq(&other, &browser) && Rc::ptr_eq(&other.pages()[0], &moved));
            assert_eq!((titles(&browser).as_str(), moved.view().as_ref()), ("Tab a", Some(&kept_c)));
            js(&kept_c, "document.title = 'Moved'").await;
            until("the new window to follow its tab", || other.window.title().is_some_and(|t| t.starts_with("Moved"))).await;
            assert!(browser.window.title().is_some_and(|t| t.starts_with("Tab a")));
            assert_eq!(requests.borrow().len(), loads, "moving a tab reloaded it");

            // Muting outlasts sleep.
            other.toggle_mute_page(&moved.page);
            assert!(kept_c.is_muted());

            // Private and normal windows do not mix: the tab goes back.
            let private = app.open_window(true);
            private.window.present();
            other.tab_view().transfer_page(&moved.page, &private.tab_view(), 0);
            until("the tab to return", || other.pages().len() == 1 && private.pages().is_empty()).await;
            assert_eq!(moved.view().as_ref(), Some(&kept_c));
            assert!(Rc::ptr_eq(&moved.owner().unwrap(), &other));

            // Dragged back into the first window, with its process seen by the task manager.
            other.tab_view().transfer_page(&moved.page, &browser.tab_view(), 1);
            assert_eq!(titles(&browser), "Tab a,Moved");
            until("the emptied windows to close", || app.windows.borrow().len() == 1).await;
            let me = std::process::id();
            let processes = gio::spawn_blocking(move || crate::tasks::snapshot(me)).await.unwrap();
            assert!(processes.iter().any(|p| crate::tasks::kind(&p.name) == "Web pages" && p.memory > 1_000_000));
            browser.select(&browser.pages()[0]);
            browser.sleep_page(&moved.page);
            assert!(moved.view().is_none() && moved.muted.get());
            drop(kept_c);
            browser.select(&moved);
            assert!(moved.view().unwrap().is_muted(), "waking a muted tab unmuted it");
            let _ = kept_a;
        });
    }

    #[gtk::test]
    #[ignore]
    fn main_menu_follows_actions_shortcuts_and_history() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = titled_pages();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&format!("{base}/one"));
            let view = browser.current_view().unwrap();
            until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "Tab one")).await;
            until("the visit to be recorded", || app.store.recent(5).unwrap().len() == 1).await;
            browser.open(&format!("{base}/two"), false);
            browser.tab_view().close_page(&browser.pages()[1].page);

            let open = || {
                browser.ui.menu.popup();
                menu::entries(&browser.ui.menu)
            };
            let has = |entries: &[(String, String)], label: &str, hint: &str| entries.iter().any(|e| e.0 == label && e.1 == hint);
            let entries = open();
            assert!(has(&entries, "New Tab", "Ctrl+T"), "{entries:?}");
            assert!(has(&entries, "Downloads", "Shift+Ctrl+Y") && has(&entries, "Task Manager", "Shift+Escape"));
            let shown = base.trim_start_matches("http://");
            let page = |name: &str| entries.iter().any(|e| e.0 == format!("Tab {name}") || e.0 == format!("{shown}/{name}"));
            assert!(page("one") && page("two"), "the visited page or the closed tab is missing: {entries:?}");
            // Entries of other parts of the browser appear exactly when those parts are there.
            for (label, action) in [("Settings", "settings"), ("Passwords", "passwords"), ("Extensions and Themes", "extensions"), ("Show All History", "history")] {
                let there = browser.window.lookup_action(action).is_some();
                assert_eq!(entries.iter().any(|e| e.0 == label), there, "{label}");
            }

            // Zooming leaves the menu open and shows the level.
            menu::click(&browser.ui.menu, "Zoom in");
            assert!((view.zoom_level() - 1.1).abs() < 0.001);
            assert!(browser.ui.menu.popover().unwrap().is_visible());
            assert!(has(&menu::entries(&browser.ui.menu), "110%", ""));
            menu::click(&browser.ui.menu, "Reset zoom");
            assert_eq!(view.zoom_level(), 1.0);
            browser.ui.menu.popdown();

            app.change(|s| drop(s.keys.insert("new-tab".into(), vec!["<Ctrl>e".into()])));
            assert!(has(&open(), "New Tab", "Ctrl+E"));
            browser.ui.menu.popdown();
        });
    }
}
