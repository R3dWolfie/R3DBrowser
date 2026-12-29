//! Split view: two tabs side by side, as on Linux. Both stay ordinary tabs of the tab view, which
//! goes on showing one page at a time. What a pair's two tabs show is lifted out of the tab view
//! into a divided box that lies over it whenever either of them is the tab in front; that one is
//! the active side, which the toolbar and every command act on. Each page is a window of its own
//! that follows its place in the box, so two of them are on screen then.
use crate::browser::Browser;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::split::{beside, saved_pairs};
use r3dbrowser_widgets::tabbar::bar_tabs;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;

/// Neither side gets narrower than this.
const NARROWEST: i32 = 160;
/// How many tabs "Split With" offers.
const OFFERED: usize = 12;

/// What a window knows about its split views. Empty, and without widgets, until one is made.
#[derive(Default)]
pub struct State {
    pairs: RefCell<Vec<Rc<Pair>>>,
    /// The pair on screen.
    shown: RefCell<Option<Rc<Pair>>>,
    /// The tab that was in front before the one that is now.
    previous: RefCell<Weak<Tab>>,
}

/// Two tabs that are shown together.
struct Pair {
    /// Left and right.
    tabs: [Weak<Tab>; 2],
    /// The left side's share of the width.
    share: Cell<f64>,
    /// Group and pinned, which the two have in common. Tells which of them the user changed.
    kind: Cell<(Option<u32>, bool)>,
    /// The side the user moved along the tabs; the other follows it.
    moved: Cell<usize>,
    /// Made when the pair is first shown.
    panes: RefCell<Option<Panes>>,
}

#[derive(Clone)]
struct Panes {
    paned: gtk::Paned,
    sides: [adw::Bin; 2],
}

impl Pair {
    fn side(&self, tab: &Tab) -> Option<usize> {
        self.tabs.iter().position(|other| std::ptr::eq(other.as_ptr(), tab))
    }

    /// Both tabs, unless one is gone.
    fn both(&self) -> Option<[Rc<Tab>; 2]> {
        Some([self.tabs[0].upgrade()?, self.tabs[1].upgrade()?])
    }
}

impl Browser {
    /// A tab that closes, or leaves for another window or workspace, leaves its split view behind.
    pub fn split_left(&self, tab: &Tab) {
        if let Some(pair) = self.pair_of(tab) {
            self.unsplit(&pair);
        }
    }

    fn pair_of(&self, tab: &Tab) -> Option<Rc<Pair>> {
        self.layout.split.pairs.borrow().iter().find(|pair| pair.side(tab).is_some()).cloned()
    }

    /// Whether the tab is on the left (0) or right (1) of a split view.
    pub fn split_side(&self, tab: &Tab) -> Option<usize> {
        self.layout.split.pairs.borrow().iter().find_map(|pair| pair.side(tab))
    }

    /// The tab shown next to this one.
    pub fn split_partner(&self, tab: &Tab) -> Option<Rc<Tab>> {
        let pair = self.pair_of(tab)?;
        pair.tabs[1 - pair.side(tab)?].upgrade()
    }

    /// Whether the user can see the tab's page: it is in front, or next to the tab in front.
    pub fn on_screen(&self, tab: &Tab) -> bool {
        self.in_front(tab) || self.split_partner(tab).is_some_and(|partner| self.in_front(&partner))
    }

    // ---- Commands ----

    /// Closes the split view of the tab in front. Without one, shows that tab next to the one
    /// used before it, or next to a new tab. Two selected tabs are shown next to each other.
    pub fn toggle_split(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return };
        if let [first, second] = &self.with_selection(tab.clone())[..] {
            let together = self.split_partner(first).is_some_and(|partner| Rc::ptr_eq(&partner, second));
            self.clear_selection();
            if !together {
                return self.split(first, second);
            }
        }
        if let Some(pair) = self.pair_of(&tab) {
            return self.unsplit(&pair);
        }
        let previous = self.layout.split.previous.borrow().upgrade();
        let ours = |other: &Rc<Tab>| self.all.borrow().iter().any(|own| Rc::ptr_eq(own, other)) && other.more.workspace.get() == tab.more.workspace.get();
        match previous.filter(|previous| !Rc::ptr_eq(previous, &tab) && ours(previous) && self.split_side(previous).is_none()) {
            Some(previous) => self.split(&tab, &previous),
            None => self.split_with_new_tab(&tab),
        }
    }

    pub fn split_with_new_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        if !self.in_view(tab) {
            return;
        }
        let new = self.add_tab("", Some(tab.page()));
        self.split(tab, &new);
        // In front, for an address to be typed.
        self.select(&new);
    }

    /// Shows two tabs side by side from now on, `left` where it is among the tabs and `right`
    /// after it.
    pub fn split(self: &Rc<Self>, left: &Rc<Tab>, right: &Rc<Tab>) {
        // Both are tabs of the workspace on screen.
        if Rc::ptr_eq(left, right) || !self.in_view(left) || !self.in_view(right) {
            return;
        }
        self.join(left, right, 0.5);
        self.tidy_groups();
        match self.current().filter(|_| self.on_screen(left)) {
            Some(front) => {
                self.split_selected(&front);
                self.focus_page();
            }
            None => self.select(left),
        }
        self.save_soon();
    }

    fn join(&self, left: &Rc<Tab>, right: &Rc<Tab>, share: f64) {
        for tab in [left, right] {
            self.split_left(tab);
        }
        // The two are one thing among the tabs: next to each other, so in one group or pinned both.
        if right.page().is_pinned() != left.page().is_pinned() {
            self.view_of(right).set_page_pinned(right.page(), left.page().is_pinned());
        }
        right.more.group.set(left.more.group.get());
        let pair = Rc::new(Pair {
            tabs: [Rc::downgrade(left), Rc::downgrade(right)],
            share: Cell::new(share),
            kind: Cell::new((left.more.group.get(), left.page().is_pinned())),
            moved: Cell::default(),
            panes: RefCell::default(),
        });
        self.layout.split.pairs.borrow_mut().push(pair);
        self.mark_tab(right);
    }

    /// Ends a split view. Both tabs stay; each has the window's width again.
    fn unsplit(&self, pair: &Rc<Pair>) {
        self.layout.split.pairs.borrow_mut().retain(|other| !Rc::ptr_eq(other, pair));
        let shown = self.layout.split.shown.borrow().as_ref().is_some_and(|other| Rc::ptr_eq(other, pair));
        if shown {
            self.layout.split.shown.take();
        }
        if let Some(panes) = pair.panes.take() {
            for (side, tab) in panes.sides.iter().zip(&pair.tabs) {
                side.set_child(gtk::Widget::NONE);
                if let Some(tab) = tab.upgrade() {
                    tab.slot.set_child(Some(&tab.stack));
                }
            }
            self.over().remove_overlay(&panes.paned);
        }
        for tab in pair.tabs.iter().filter_map(Weak::upgrade) {
            tab.last_used.set(Instant::now());
            self.mark_tab(&tab);
        }
        self.mark_splits();
        if let Some(this) = self.rc() {
            this.save_soon();
            if shown {
                this.place_pages();
                this.settle_keyboard();
            }
        }
    }

    // ---- What is on screen ----

    /// Takes the split view off the screen at once, while the tabs under it change.
    pub fn hide_split(&self) {
        let shown = self.layout.split.shown.take();
        if let Some(panes) = shown.and_then(|pair| pair.panes.borrow().clone()) {
            panes.paned.set_visible(false);
        }
    }

    /// Runs when `tab` comes to the front, before it is noted as the tab in front, and when its
    /// split view begins.
    pub fn split_selected(self: &Rc<Self>, tab: &Rc<Tab>) {
        let pair = self.pair_of(tab);
        let leaving = self.front.borrow().upgrade().filter(|leaving| !Rc::ptr_eq(leaving, tab));
        // Going from one side to the other is not leaving a tab.
        if let Some(leaving) = leaving.filter(|leaving| pair.as_ref().is_none_or(|pair| pair.side(leaving).is_none())) {
            self.layout.split.previous.replace(Rc::downgrade(&leaving));
        }
        let same = |a: &Option<Rc<Pair>>, b: &Option<Rc<Pair>>| match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let before = self.layout.split.shown.replace(pair.clone());
        if !same(&before, &pair)
            && let Some(old) = before
        {
            let panes = old.panes.borrow().clone();
            if let Some(panes) = panes {
                panes.paned.set_visible(false);
            }
            for tab in old.tabs.iter().filter_map(Weak::upgrade) {
                tab.last_used.set(Instant::now()); // Both were in use until now.
                self.mark_tab(&tab);
            }
            self.mark_splits();
        }
        let Some((pair, tabs)) = pair.and_then(|pair| Some((pair.clone(), pair.both()?))) else { return };
        if pair.panes.borrow().is_none() {
            let panes = self.panes(&pair, &tabs);
            pair.panes.replace(Some(panes));
        }
        tabs.iter().for_each(|tab| tab.wake());
        let panes = pair.panes.borrow().clone();
        if let Some(panes) = panes {
            panes.paned.set_visible(true);
            for (side, tab) in panes.sides.iter().zip(&tabs) {
                if self.in_front(tab) {
                    side.add_css_class("active");
                } else {
                    side.remove_css_class("active");
                }
            }
        }
        tabs.iter().for_each(|tab| self.mark_tab(tab));
        self.mark_splits();
        self.place_pages();
    }

    /// The divided box for a pair, over the tab view, with what the two tabs show moved into it.
    fn panes(self: &Rc<Self>, pair: &Rc<Pair>, tabs: &[Rc<Tab>; 2]) -> Panes {
        let side = |tab: &Rc<Tab>| {
            let side = adw::Bin::builder().width_request(NARROWEST).css_classes(["split-side"]).build();
            tab.slot.set_child(gtk::Widget::NONE);
            side.set_child(Some(&tab.stack));
            // A click on a side makes its tab the one in front. One on a page does not come by
            // here: the page says that it has the keyboard, and `follow_keyboard` hears it.
            let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
            click.connect_pressed(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move |_, _, _, _| this.select(&tab)
            ));
            side.add_controller(click);
            side
        };
        let sides = [side(&tabs[0]), side(&tabs[1])];
        let paned = gtk::Paned::builder().start_child(&sides[0]).end_child(&sides[1]).shrink_start_child(false).shrink_end_child(false).css_classes(["split"]).build();
        // Whether the divider has been put where `share` says.
        let placed = Rc::new(Cell::new(false));
        paned.connect_position_notify(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            pair,
            #[strong]
            placed,
            move |paned| {
                let share = paned.position() as f64 / paned.width().max(1) as f64;
                // Not the places the box gives it before it has a width, or as the window resizes.
                if placed.get() && paned.is_mapped() && (share - pair.share.get()).abs() > 0.002 {
                    pair.share.set(share.clamp(0.1, 0.9));
                    this.save_soon();
                }
                this.place_pages();
            }
        ));
        paned.add_tick_callback(clone!(
            #[weak]
            pair,
            #[strong]
            placed,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move |paned, _| {
                if paned.width() <= 0 {
                    return glib::ControlFlow::Continue;
                }
                paned.set_position((pair.share.get() * paned.width() as f64).round() as i32);
                placed.set(true);
                glib::ControlFlow::Break
            }
        ));
        let over = self.over();
        over.add_overlay(&paned);
        // So that the window cannot get narrower than the two sides.
        over.set_measure_overlay(&paned, true);
        Panes { paned, sides }
    }

    /// The keyboard went to a page. If that is the other side of the split view on screen, its
    /// tab is the one in front from now on.
    pub fn follow_keyboard(&self) {
        let Some(beside) = self.current().and_then(|tab| self.split_partner(&tab)) else { return };
        // SAFETY: a plain Win32 call.
        let has_it = unsafe { GetFocus() };
        // Its article, if that is what it shows.
        if beside.front_view().is_some_and(|view| view.window() == has_it) {
            self.select(&beside);
        }
    }

    /// Marks the tabs of split views in the tab bar. The sidebar marks its own rows.
    pub fn mark_splits(&self) {
        let strip = self.strip();
        if strip.view().is_none() {
            return;
        }
        for (widget, page) in bar_tabs(&strip) {
            let tab = self.tab_of(&page);
            let side = tab.as_ref().and_then(|tab| self.split_side(tab));
            let classes = [("split-left", side == Some(0)), ("split-right", side == Some(1)), ("split-shown", side.is_some() && tab.is_some_and(|tab| self.on_screen(&tab)))];
            // The bar cuts each tab's corners with a box around it, so that has to know too.
            let around = widget.parent().filter(|parent| parent.css_name() == "tabboxchild");
            for (class, on) in classes {
                for widget in [Some(&widget), around.as_ref()].into_iter().flatten() {
                    if on {
                        widget.add_css_class(class);
                    } else {
                        widget.remove_css_class(class);
                    }
                }
            }
        }
    }

    /// A page that fills the screen, as a video does, has it to itself: the other side waits.
    /// With no page, every side is back.
    pub fn split_full_screen(&self, page: Option<&Rc<Tab>>) {
        let filled = page.and_then(|tab| Some((self.pair_of(tab)?, tab)));
        // Not while the list is held: hiding a side takes its page off the screen, which runs code of its own.
        let pairs = self.layout.split.pairs.borrow().clone();
        for pair in &pairs {
            let Some(panes) = pair.panes.borrow().clone() else { continue };
            let alone = filled.as_ref().filter(|(full, _)| Rc::ptr_eq(full, pair)).and_then(|(_, tab)| pair.side(tab));
            for (at, side) in panes.sides.iter().enumerate() {
                side.set_visible(alone.is_none_or(|alone| alone == at));
            }
            if alone.is_some() {
                panes.paned.add_css_class("full");
            } else {
                panes.paned.remove_css_class("full");
            }
        }
    }

    // ---- Among the tabs ----

    /// Runs when a tab is about to close: the other side takes the whole window.
    pub fn split_closing(&self, tab: &Rc<Tab>) {
        let Some(pair) = self.pair_of(tab) else { return };
        let other = self.split_partner(tab);
        let front = self.in_front(tab);
        self.unsplit(&pair);
        if let Some(other) = other.filter(|_| front) {
            self.select(&other);
        }
    }

    /// The user moved this tab along the tabs. Its other side will follow it.
    pub fn split_moved(&self, tab: &Tab) {
        if let Some(pair) = self.pair_of(tab) {
            pair.moved.set(pair.side(tab).unwrap_or(0));
        }
    }

    /// Keeps the two tabs of each split view next to each other, in one group or both pinned.
    pub fn tidy_splits(&self) {
        let pairs = self.layout.split.pairs.borrow().clone();
        if pairs.is_empty() {
            return;
        }
        for pair in &pairs {
            let Some(tabs) = pair.both() else {
                self.unsplit(pair);
                continue;
            };
            // Those of other workspaces were put right while theirs was on screen.
            if !self.in_view(&tabs[0]) || !self.in_view(&tabs[1]) {
                continue;
            }
            let kind = |tab: &Tab| (tab.more.group.get(), tab.page().is_pinned());
            let moved = pair.moved.take();
            // The side that was pinned, unpinned or put in a group leads; else the one that moved.
            let lead = if kind(&tabs[0]) == kind(&tabs[1]) { moved } else { (kind(&tabs[0]) == pair.kind.get()) as usize };
            let (lead_kind, follower) = (kind(&tabs[lead]), &tabs[1 - lead]);
            pair.kind.set(lead_kind);
            if kind(follower) != lead_kind {
                if follower.page().is_pinned() != lead_kind.1 {
                    self.tabs.set_page_pinned(follower.page(), lead_kind.1);
                }
                follower.more.group.set(lead_kind.0);
                self.mark_tab(follower);
            }
            let position = |tab: &Tab| self.tabs.page_position(tab.page());
            if let Some((side, to)) = beside(position(&tabs[0]), position(&tabs[1]), lead) {
                self.reorder(tabs[side].page(), to);
            }
        }
        self.mark_splits();
    }

    /// The entries of a tab's menu that are about split view.
    pub fn split_menu(&self, tab: &Tab) -> gio::Menu {
        let section = gio::Menu::new();
        if self.split_side(tab).is_some() {
            section.append(Some("Close Split View"), Some("win.split-view"));
            return section;
        }
        let with = gio::Menu::new();
        let item = |label: &str, id: u32| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some("win.split-with"), Some(&id.to_variant()));
            item
        };
        with.append_item(&item("New Tab", 0)); // No tab has this number.
        let mut others: Vec<_> = self.in_order().into_iter().filter(|other| !std::ptr::eq(&**other, tab) && self.split_side(other).is_none()).collect();
        others.sort_by_key(|other| std::cmp::Reverse(other.last_used.get()));
        let tabs = gio::Menu::new();
        for other in others.iter().take(OFFERED) {
            // An underscore would mark a key to press.
            let title: String = other.page().title().chars().take(48).collect();
            tabs.append_item(&item(&title.replace('_', "__"), other.id));
        }
        with.append_section(None, &tabs);
        section.append_submenu(Some("Split With"), &with);
        section
    }

    // ---- Between starts ----

    /// Which split view a tab is in, for the file of open tabs: a number, and for the left tab
    /// its share of the width.
    pub fn split_kept(&self, tab: &Tab) -> Option<(u64, Option<f64>)> {
        let pairs = self.layout.split.pairs.borrow();
        let (id, pair) = pairs.iter().enumerate().find(|(_, pair)| pair.side(tab).is_some())?;
        Some((id as u64, (pair.side(tab) == Some(0)).then(|| (pair.share.get() * 1000.0).round() / 1000.0)))
    }

    /// Joins the restored tabs that were side by side. They are shown so when one is opened.
    pub fn restore_splits(&self, kept: &[Option<(u64, Option<f64>)>], tabs: &[Rc<Tab>]) {
        let saved: Vec<_> = kept.iter().map(|split| split.map_or(json!({}), |(id, share)| json!({ "split": id, "split_share": share }))).collect();
        for (left, right, share) in saved_pairs(&saved) {
            if let (Some(left), Some(right)) = (tabs.get(left), tabs.get(right))
                && left.more.workspace.get() == right.more.workspace.get()
            {
                self.join(left, right, share);
            }
        }
    }
}
