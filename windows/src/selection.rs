//! Several tabs selected at once: Ctrl+click and Shift+click, in the tab bar and the sidebar. The
//! commands in `tabs` then act on all of them. As on Linux.
use crate::browser::Browser;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib};
use r3dbrowser_widgets::sidebar::Target;
use r3dbrowser_widgets::tabbar::{bar_tabs, hit, picks};
use std::cell::RefCell;
use std::rc::Rc;

impl Browser {
    /// The selected tabs in the order shown, the one in front among them. Empty unless there are
    /// at least two.
    pub fn selection(&self) -> Vec<Rc<Tab>> {
        if !self.all.borrow().iter().any(|tab| tab.more.picked.get()) {
            return vec![];
        }
        self.in_order().into_iter().filter(|tab| tab.more.picked.get() || tab.page().is_selected()).collect()
    }

    pub fn in_selection(&self, tab: &Tab) -> bool {
        tab.more.picked.get() || (self.in_front(tab) && self.all.borrow().iter().any(|other| other.more.picked.get()))
    }

    /// The selection if `tab` is part of it, or else only `tab`.
    pub fn with_selection(&self, tab: Rc<Tab>) -> Vec<Rc<Tab>> {
        if self.in_selection(&tab) { self.selection() } else { vec![tab] }
    }

    /// What a command acts on: `target`, and the others if it is one of several selected tabs.
    pub fn targets(&self) -> Vec<Rc<Tab>> {
        self.target().map_or(vec![], |tab| self.with_selection(tab))
    }

    pub fn clear_selection(&self) {
        let mut any = false;
        self.all.borrow().iter().for_each(|tab| any |= tab.more.picked.replace(false));
        if any {
            self.show_selection();
        }
    }

    /// A tab was clicked with Shift, for everything between it and the tab in front, or with Ctrl,
    /// to add it or take it out.
    pub fn pick(&self, page: &adw::TabPage, range: bool, add: bool) {
        let (Some(tab), Some(front)) = (self.tab_of(page), self.current()) else { return };
        let pages = self.in_order();
        let position = |tab: &Rc<Tab>| pages.iter().position(|other| Rc::ptr_eq(other, tab)).unwrap_or(0);
        let (at, from) = (position(&tab), position(&front));
        if range {
            if !add {
                pages.iter().for_each(|tab| tab.more.picked.set(false));
            }
            for tab in &pages[at.min(from)..=at.max(from)] {
                // Tabs that cannot be seen would be closed or moved without the user knowing.
                if !Rc::ptr_eq(tab, &front) && !self.is_folded_away(tab) {
                    tab.more.picked.set(true);
                }
            }
        } else if at != from {
            tab.more.picked.set(!tab.more.picked.get());
        } else if let Some(next) = pages.iter().filter(|tab| tab.more.picked.get()).min_by_key(|tab| position(tab).abs_diff(from)) {
            // The tab in front is always selected, so another has to come to the front for it.
            next.more.picked.set(false);
            self.layout.keep_selection.set(true);
            self.select(next);
            self.layout.keep_selection.set(false);
        }
        self.show_selection();
    }

    /// Whether the sidebar leaves out this tab because its group is collapsed.
    fn is_folded_away(&self, tab: &Tab) -> bool {
        let collapsed = |id| self.layout.groups.borrow().iter().any(|group| group.id == id && group.collapsed);
        self.settings.borrow().vertical_tabs && !tab.page().is_selected() && tab.more.group.get().is_some_and(collapsed)
    }

    /// Marks the selected tabs in the tab bar and the sidebar.
    pub fn show_selection(&self) {
        for (widget, page) in bar_tabs(&self.strip()) {
            if self.tab_of(&page).is_some_and(|tab| self.in_selection(&tab)) {
                widget.add_css_class("picked");
            } else {
                widget.remove_css_class("picked");
            }
        }
        if let Some(sidebar) = self.sidebar() {
            sidebar.show_selection();
        }
    }

    /// Brings the nearest tab that is not one of `tabs` to the front, if one of them is there now.
    /// Otherwise each that takes the place of a closed or moved one would load its page.
    pub fn step_aside(&self, tabs: &[Rc<Tab>]) {
        if tabs.len() < 2 {
            return; // The tab view knows best, such as going back to the tab a link was opened from.
        }
        let pages = self.in_order();
        let goes = |tab: &Rc<Tab>| tabs.iter().any(|other| Rc::ptr_eq(tab, other));
        let Some(from) = pages.iter().position(|tab| tab.page().is_selected() && goes(tab)) else { return };
        let after = pages[from..].iter().find(|tab| !goes(tab));
        if let Some(next) = after.or_else(|| pages[..from].iter().rev().find(|tab| !goes(tab))) {
            self.select(next);
        }
    }

    /// Closes a tab, and with it the others if it is one of several selected.
    pub fn close_with_selection(&self, page: &adw::TabPage) {
        if let Some(tab) = self.tab_of(page) {
            self.close_together(self.with_selection(tab));
        }
    }

    /// Closes tabs that Reopen Closed Tab then brings back together.
    pub fn close_together(&self, mut tabs: Vec<Rc<Tab>>) {
        let before = self.closed.borrow().len();
        self.step_aside(&tabs);
        // If no other tab is left, the one in front still is one of these. It goes last.
        tabs.sort_by_key(|tab| tab.page().is_selected());
        for tab in &tabs {
            self.close_page(tab.page());
        }
        let after = self.closed.borrow().len();
        self.layout.closed_together.set((after, after.saturating_sub(before)));
    }

    /// Reopens the tab closed last, or all of them if several were closed at once, each in the
    /// container it was in. Only the last one loads now; the others do when they are looked at.
    pub fn reopen_closed(self: &Rc<Self>) {
        let (after, count) = self.layout.closed_together.take();
        let length = self.closed.borrow().len();
        let together = if count < 2 || length != after { 1 } else { count };
        if together == 1 {
            return self.reopen(0);
        }
        let closed = self.closed.borrow_mut().split_off(length.saturating_sub(together));
        // Only the last one loads now; the others do when they are opened.
        let tabs: Vec<_> = closed.iter().map(|(uri, title, _)| {
            let tab = self.add_tab(uri, None);
            if !title.is_empty() {
                tab.page().set_title(title);
            }
            tab
        }).collect();
        tabs.iter().zip(&closed).for_each(|(tab, closed)| self.set_container(tab, closed.2));
        if let Some(last) = tabs.last() {
            self.select(last);
        }
    }

    /// Addresses and titles of closed tabs, the newest first.
    pub fn recently_closed(&self) -> Vec<(String, String)> {
        self.closed.borrow().iter().rev().map(|(uri, title, _)| (uri.clone(), title.clone())).collect()
    }

    /// Opens one of those again, by its place among them.
    pub fn reopen(self: &Rc<Self>, index: usize) {
        self.layout.closed_together.take();
        let closed = {
            let mut closed = self.closed.borrow_mut();
            closed.len().checked_sub(index + 1).map(|at| closed.remove(at))
        };
        if let Some((uri, _, container)) = closed {
            self.open_in(container, &uri, true);
        }
    }

    /// A tab was dropped on the tabs of this window. Others selected with it come along.
    pub fn drop_tabs(self: &Rc<Self>, page: &adw::TabPage, target: Target, join: bool) {
        let windows = self.windows.borrow().clone();
        let Some((from, tab)) = windows.iter().find_map(|window| Some((window, window.tab_of(page)?))) else { return };
        let tabs = from.with_selection(tab.clone());
        if tabs.len() < 2 || from.private != self.private {
            return self.drop_tab(page, target, join);
        }
        if !Rc::ptr_eq(from, self) {
            from.step_aside(&tabs);
        }
        self.put(&tabs, target, join);
        if !Rc::ptr_eq(from, self) {
            self.select(&tab);
        }
        self.show_selection();
    }

    /// Puts several tabs where one of them was dropped, in the order they have.
    fn put(self: &Rc<Self>, tabs: &[Rc<Tab>], target: Target, join: bool) {
        // Dropped on one of themselves, they gather around it.
        let anchor = match &target {
            Target::Before(anchor) | Target::After(anchor) => tabs.iter().position(|tab| tab.page() == anchor),
            Target::Group(_) => None,
        };
        let (mut last, rest) = match anchor {
            Some(anchor) => {
                for tab in &tabs[..anchor] {
                    self.drop_tab(tab.page(), Target::Before(tabs[anchor].page().clone()), join);
                }
                (&tabs[anchor], &tabs[anchor + 1..])
            }
            None => {
                self.drop_tab(tabs[0].page(), target, join);
                (&tabs[0], &tabs[1..])
            }
        };
        for tab in rest {
            self.drop_tab(tab.page(), Target::After(last.page().clone()), join);
            last = tab;
        }
    }

    /// Another tab came to the front, which ends the selection unless this code brought it there.
    pub fn selection_moved(&self) {
        if !self.layout.keep_selection.get() {
            self.clear_selection();
        }
    }

    pub fn connect_selection(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    this.clear_selection();
                    this.leave_overview();
                }
                glib::Propagation::Proceed
            }
        ));
        self.window().add_controller(keys);

        // The tab bar handles clicks itself, so this has to see them first.
        let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let closing: Rc<RefCell<Option<adw::TabPage>>> = Rc::default();
        click.connect_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            closing,
            move |gesture, _, x, y| {
                closing.take();
                let Some((page, on_close)) = hit(&this.strip(), x, y) else { return };
                let closes = match gesture.current_button() {
                    gdk::BUTTON_MIDDLE => true,
                    gdk::BUTTON_PRIMARY => {
                        if let Some((range, add)) = picks(gesture.current_event_state()) {
                            gesture.set_state(gtk::EventSequenceState::Claimed);
                            return this.pick(&page, range, add);
                        }
                        on_close
                    }
                    _ => return,
                };
                if closes && this.tab_of(&page).is_some_and(|tab| this.in_selection(&tab)) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    closing.replace(Some(page));
                } else if !closes {
                    this.clear_selection();
                }
            }
        ));
        click.connect_released(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _, x, y| {
                let page = closing.take();
                if let Some(page) = page.filter(|page| hit(&this.strip(), x, y).is_some_and(|(at, _)| at == *page)) {
                    this.close_with_selection(&page);
                }
            }
        ));
        self.tab_bar().add_controller(click);
    }
}
