//! Split view: two tabs side by side. Both stay ordinary tabs of the tab view, which goes on
//! showing one page at a time. What a pair's two tabs show is lifted out of the tab view into a
//! divided box that lies over it whenever either of them is the tab in front; that one is the
//! active side, which the toolbar and every command act on.
use super::selection::bar_tabs;
use super::{Browser, Tab};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;

/// Neither side gets narrower than this.
const NARROWEST: i32 = 160;
/// How many tabs "Split With" offers.
const OFFERED: usize = 12;

/// What a window knows about its split views. Empty, and without widgets, until one is made.
#[derive(Default)]
pub(super) struct State {
    pairs: RefCell<Vec<Rc<Pair>>>,
    /// The pair on screen.
    shown: RefCell<Option<Rc<Pair>>>,
    /// The tab that was in front before the one that is now.
    previous: RefCell<Weak<Tab>>,
}

/// Two tabs that are shown together.
pub(super) struct Pair {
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
        self.tabs.iter().position(|t| std::ptr::eq(t.as_ptr(), tab))
    }

    /// Both tabs, unless one is gone.
    fn both(&self) -> Option<[Rc<Tab>; 2]> {
        Some([self.tabs[0].upgrade()?, self.tabs[1].upgrade()?])
    }
}

/// Where a tab goes so that the left one of a pair is directly before the right one, given the
/// positions of both and which of them stays where it is: the side to move, and its new position.
fn beside(left: i32, right: i32, stays: usize) -> Option<(usize, i32)> {
    if right == left + 1 {
        None
    } else if stays == 0 {
        // Taking the right one out from before the left one moves that one down a place.
        Some((1, if right < left { left } else { left + 1 }))
    } else {
        Some((0, if left < right { right - 1 } else { right }))
    }
}

/// The pairs among the tabs of a saved window: the positions of both tabs, and the left one's
/// share of the width. A pair that lost a tab, as a blank one is not saved, is no pair.
fn saved_pairs(tabs: &[Value]) -> Vec<(usize, usize, f64)> {
    let mut pairs = vec![];
    for (i, tab) in tabs.iter().enumerate() {
        let Some(id) = tab["split"].as_u64() else { continue };
        let with: Vec<_> = tabs.iter().enumerate().filter(|(_, t)| t["split"].as_u64() == Some(id)).map(|(j, _)| j).collect();
        if let [first, second] = with[..]
            && first == i
        {
            pairs.push((first, second, tab["split_share"].as_f64().unwrap_or(0.5).clamp(0.1, 0.9)));
        }
    }
    pairs
}

impl Browser {
    pub(super) fn connect_split(self: &Rc<Self>) {
        let with = gio::SimpleAction::new("split-with", Some(glib::VariantTy::UINT32));
        with.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, id| {
                let (Some(tab), Some(id)) = (this.target(), id.and_then(|v| v.get::<u32>())) else { return };
                let other = this.tabs.borrow().iter().find(|t| t.id == id).cloned();
                match other {
                    Some(other) => this.split(&tab, &other),
                    None => this.split_with_new_tab(&tab),
                }
            }
        ));
        self.window.add_action(&with);
        // A tab that leaves for another window leaves its split view behind.
        self.ui.tab_view.connect_page_detached(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, page, _| {
                if let Some(pair) = this.tab_of(page).and_then(|tab| this.pair_of(&tab)) {
                    this.unsplit(&pair);
                }
            }
        ));
        // The bar makes its tabs anew when it gets the tabs back from the sidebar.
        self.ui.tab_bar.connect_view_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if !this.split.pairs.borrow().is_empty() {
                    glib::idle_add_local_once(move || this.mark_splits());
                }
            }
        ));
    }

    fn pair_of(&self, tab: &Tab) -> Option<Rc<Pair>> {
        self.split.pairs.borrow().iter().find(|p| p.side(tab).is_some()).cloned()
    }

    /// Whether the tab is on the left (0) or right (1) of a split view.
    pub(super) fn split_side(&self, tab: &Tab) -> Option<usize> {
        self.split.pairs.borrow().iter().find_map(|p| p.side(tab))
    }

    /// The tab shown next to this one.
    pub(crate) fn split_partner(&self, tab: &Tab) -> Option<Rc<Tab>> {
        let pair = self.pair_of(tab)?;
        pair.tabs[1 - pair.side(tab)?].upgrade()
    }

    /// Whether the user can see the tab's page: it is in front, or next to the tab in front.
    pub(crate) fn on_screen(&self, tab: &Tab) -> bool {
        tab.page.is_selected() || self.split_partner(tab).is_some_and(|p| p.page.is_selected())
    }

    // ---- Commands ----

    /// Closes the split view of the tab in front. Without one, shows that tab next to the one
    /// used before it, or next to a new tab. Two selected tabs are shown next to each other.
    pub fn toggle_split(self: &Rc<Self>) {
        let Some(tab) = self.target() else { return };
        if let [first, second] = &self.with_selection(tab.clone())[..] {
            let together = self.split_partner(first).is_some_and(|p| Rc::ptr_eq(&p, second));
            self.clear_selection();
            if !together {
                return self.split(first, second);
            }
        }
        if let Some(pair) = self.pair_of(&tab) {
            return self.unsplit(&pair);
        }
        let previous = self.split.previous.borrow().upgrade();
        let ours = |other: &Rc<Tab>| self.tabs.borrow().iter().any(|t| Rc::ptr_eq(t, other));
        match previous.filter(|p| !Rc::ptr_eq(p, &tab) && ours(p) && self.split_side(p).is_none()) {
            Some(previous) => self.split(&tab, &previous),
            None => self.split_with_new_tab(&tab),
        }
    }

    fn split_with_new_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        let new = self.add_tab("", "", Some(&tab.page));
        self.split(tab, &new);
        // In front, for an address to be typed.
        self.ui.tab_view.set_selected_page(&new.page);
    }

    /// Shows two tabs side by side from now on, `left` where it is among the tabs and `right`
    /// after it.
    pub(crate) fn split(self: &Rc<Self>, left: &Rc<Tab>, right: &Rc<Tab>) {
        if Rc::ptr_eq(left, right) {
            return;
        }
        self.join(left, right, 0.5);
        self.tidy_groups();
        match self.current().filter(|_| self.on_screen(left)) {
            Some(front) => {
                self.split_selected(&front);
                // Its page was taken out of the window and put back, which took the keyboard from it.
                if let Some(view) = front.view() {
                    view.grab_focus();
                }
            }
            None => self.ui.tab_view.set_selected_page(&left.page),
        }
        self.app.save_session_soon();
    }

    fn join(&self, left: &Rc<Tab>, right: &Rc<Tab>, share: f64) {
        for tab in [left, right] {
            if let Some(old) = self.pair_of(tab) {
                self.unsplit(&old);
            }
        }
        // The two are one thing among the tabs: next to each other, so in one group or pinned both.
        if right.page.is_pinned() != left.page.is_pinned() {
            self.ui.tab_view.set_page_pinned(&right.page, left.page.is_pinned());
        }
        right.group.set(left.group.get());
        let pair = Rc::new(Pair {
            tabs: [Rc::downgrade(left), Rc::downgrade(right)],
            share: Cell::new(share),
            kind: Cell::new((left.group.get(), left.page.is_pinned())),
            moved: Cell::default(),
            panes: RefCell::default(),
        });
        self.split.pairs.borrow_mut().push(pair);
        self.tab_changed(right);
    }

    /// Ends a split view. Both tabs stay; each has the window's width again.
    fn unsplit(&self, pair: &Rc<Pair>) {
        self.split.pairs.borrow_mut().retain(|p| !Rc::ptr_eq(p, pair));
        let shown = self.split.shown.borrow().as_ref().is_some_and(|p| Rc::ptr_eq(p, pair));
        if shown {
            self.split.shown.take();
        }
        if let Some(panes) = pair.panes.take() {
            for (side, tab) in panes.sides.iter().zip(&pair.tabs) {
                side.set_child(gtk::Widget::NONE);
                if let Some(tab) = tab.upgrade() {
                    tab.slot.set_child(Some(&tab.cover));
                }
            }
            if let Some(over) = self.ui.tab_view.parent().and_downcast::<gtk::Overlay>() {
                over.remove_overlay(&panes.paned);
            }
        }
        for tab in pair.tabs.iter().filter_map(Weak::upgrade) {
            tab.last_used.set(Instant::now());
            self.tab_changed(&tab);
        }
        self.mark_splits();
        self.app.save_session_soon();
        if let Some(view) = self.current_view().filter(|_| shown) {
            view.grab_focus();
        }
    }

    // ---- What is on screen ----

    /// Runs when `tab` comes to the front, before it is noted as the tab in front, and when its
    /// split view begins.
    pub(super) fn split_selected(self: &Rc<Self>, tab: &Rc<Tab>) {
        let pair = self.pair_of(tab);
        let leaving = self.front.borrow().upgrade().filter(|leaving| !Rc::ptr_eq(leaving, tab));
        // Going from one side to the other is not leaving a tab.
        if let Some(leaving) = leaving.filter(|leaving| pair.as_ref().is_none_or(|p| p.side(leaving).is_none())) {
            self.split.previous.replace(Rc::downgrade(&leaving));
        }
        let same = |a: &Option<Rc<Pair>>, b: &Option<Rc<Pair>>| match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let before = self.split.shown.replace(pair.clone());
        if !same(&before, &pair)
            && let Some(old) = before
        {
            let panes = old.panes.borrow().clone();
            if let Some(panes) = panes {
                panes.paned.set_visible(false);
            }
            for tab in old.tabs.iter().filter_map(Weak::upgrade) {
                tab.last_used.set(Instant::now()); // Both were in use until now.
                self.tab_changed(&tab);
            }
            self.mark_splits();
        }
        let Some((pair, tabs)) = pair.and_then(|p| Some((p.clone(), p.both()?))) else { return };
        if pair.panes.borrow().is_none() {
            let panes = self.panes(&pair, &tabs);
            pair.panes.replace(Some(panes));
        }
        tabs.iter().for_each(|tab| self.wake(tab));
        let panes = pair.panes.borrow().clone();
        if let Some(panes) = panes {
            panes.paned.set_visible(true);
            for (side, tab) in panes.sides.iter().zip(&tabs) {
                if tab.page.is_selected() {
                    side.add_css_class("active");
                } else {
                    side.remove_css_class("active");
                }
            }
        }
        tabs.iter().for_each(|tab| self.tab_changed(tab));
        self.mark_splits();
    }

    /// The divided box for a pair, over the tab view, with what the two tabs show moved into it.
    fn panes(self: &Rc<Self>, pair: &Rc<Pair>, tabs: &[Rc<Tab>; 2]) -> Panes {
        let side = |tab: &Rc<Tab>| {
            let side = adw::Bin::builder().width_request(NARROWEST).css_classes(["split-side"]).build();
            tab.slot.set_child(gtk::Widget::NONE);
            side.set_child(Some(&tab.cover));
            // A click or the keyboard arriving on a side makes its tab the one in front.
            let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
            click.connect_pressed(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move |_, _, _, _| this.ui.tab_view.set_selected_page(&tab.page)
            ));
            side.add_controller(click);
            let focus = gtk::EventControllerFocus::new();
            focus.connect_enter(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move |_| this.ui.tab_view.set_selected_page(&tab.page)
            ));
            side.add_controller(focus);
            side
        };
        let sides = [side(&tabs[0]), side(&tabs[1])];
        let paned = gtk::Paned::builder()
            .start_child(&sides[0])
            .end_child(&sides[1])
            .shrink_start_child(false)
            .shrink_end_child(false)
            .css_classes(["split"])
            .build();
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
                    this.app.save_session_soon();
                }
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
        if let Some(over) = self.ui.tab_view.parent().and_downcast::<gtk::Overlay>() {
            over.add_overlay(&paned);
            // So that the window cannot get narrower than the two sides.
            over.set_measure_overlay(&paned, true);
            // Under the address of a link, which is shown over the page.
            paned.insert_after(&over, Some(&self.ui.tab_view));
        }
        Panes { paned, sides }
    }

    /// Marks the tabs of split views in the tab bar. The sidebar marks its own rows.
    fn mark_splits(&self) {
        if self.ui.tab_bar.view().is_none() {
            return;
        }
        for (widget, page) in bar_tabs(&self.ui.tab_bar) {
            let tab = self.tab_of(&page);
            let side = tab.as_ref().and_then(|t| self.split_side(t));
            let classes = [
                ("split-left", side == Some(0)),
                ("split-right", side == Some(1)),
                ("split-shown", side.is_some() && tab.is_some_and(|t| self.on_screen(&t))),
            ];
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
    pub(super) fn split_full_screen(&self, tab: &Tab, full: bool) {
        let Some(pair) = self.pair_of(tab) else { return };
        let panes = pair.panes.borrow().clone();
        if let (Some(panes), Some(side)) = (panes, pair.side(tab)) {
            panes.sides[1 - side].set_visible(!full);
            if full {
                panes.paned.add_css_class("full");
            } else {
                panes.paned.remove_css_class("full");
            }
        }
    }

    // ---- Among the tabs ----

    /// Runs when a tab is about to close: the other side takes the whole window.
    pub(super) fn split_closing(&self, tab: &Tab) {
        let Some(pair) = self.pair_of(tab) else { return };
        let other = self.split_partner(tab);
        self.unsplit(&pair);
        if let Some(other) = other.filter(|_| tab.page.is_selected()) {
            self.ui.tab_view.set_selected_page(&other.page);
        }
    }

    /// The user moved this tab along the tabs. Its other side will follow it.
    pub(super) fn split_moved(&self, tab: &Tab) {
        if let Some(pair) = self.pair_of(tab) {
            pair.moved.set(pair.side(tab).unwrap_or(0));
        }
    }

    /// Keeps the two tabs of each split view next to each other, in one group or both pinned.
    pub(super) fn tidy_splits(&self) {
        let pairs = self.split.pairs.borrow().clone();
        if pairs.is_empty() {
            return;
        }
        let view = &self.ui.tab_view;
        for pair in &pairs {
            let Some(tabs) = pair.both() else {
                self.unsplit(pair);
                continue;
            };
            let kind = |tab: &Tab| (tab.group.get(), tab.page.is_pinned());
            let moved = pair.moved.take();
            // The side that was pinned, unpinned or put in a group leads; else the one that moved.
            let lead = if kind(&tabs[0]) == kind(&tabs[1]) { moved } else { (kind(&tabs[0]) == pair.kind.get()) as usize };
            let (lead_kind, follower) = (kind(&tabs[lead]), &tabs[1 - lead]);
            pair.kind.set(lead_kind);
            if kind(follower) != lead_kind {
                if follower.page.is_pinned() != lead_kind.1 {
                    view.set_page_pinned(&follower.page, lead_kind.1);
                }
                follower.group.set(lead_kind.0);
                self.tab_changed(follower);
            }
            let position = |tab: &Tab| view.page_position(&tab.page);
            if let Some((side, to)) = beside(position(&tabs[0]), position(&tabs[1]), lead) {
                self.reorder(&tabs[side].page, to);
            }
        }
        self.mark_splits();
    }

    /// The entries of a tab's menu that are about split view.
    pub(super) fn split_menu(&self, tab: &Tab) -> gio::Menu {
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
        let mut others: Vec<_> =
            self.tabs.borrow().iter().filter(|t| !std::ptr::eq(&***t, tab) && self.split_side(t).is_none()).cloned().collect();
        others.sort_by_key(|t| std::cmp::Reverse(t.last_used.get()));
        let tabs = gio::Menu::new();
        for other in others.iter().take(OFFERED) {
            // An underscore would mark a key to press.
            let title: String = other.page.title().chars().take(48).collect();
            tabs.append_item(&item(&title.replace('_', "__"), other.id));
        }
        with.append_section(None, &tabs);
        section.append_submenu(Some("Split With"), &with);
        section
    }

    // ---- Session ----

    /// Notes in a tab of the session file which split view it is in.
    pub(super) fn split_json(&self, tab: &Tab, json: &mut Value) {
        let pairs = self.split.pairs.borrow();
        let Some((id, pair)) = pairs.iter().enumerate().find(|(_, p)| p.side(tab).is_some()) else { return };
        json["split"] = json!(id);
        if pair.side(tab) == Some(0) {
            json["split_share"] = json!((pair.share.get() * 1000.0).round() / 1000.0);
        }
    }

    /// Joins the restored tabs that were side by side. They are shown so when one is opened.
    pub(super) fn restore_splits(&self, json: &Value, tabs: &[Rc<Tab>]) {
        let saved = json["tabs"].as_array().map(|tabs| saved_pairs(tabs)).unwrap_or_default();
        for (left, right, share) in saved {
            if let (Some(left), Some(right)) = (tabs.get(left), tabs.get(right)) {
                self.join(left, right, share);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, Input, js, page, pause, serve, until};
    use webkit6::WebView;
    use webkit6::prelude::*;

    #[test]
    fn the_right_tab_goes_directly_after_the_left_one() {
        assert_eq!(beside(3, 4, 0), None);
        // The left one stays: the right one comes to it, from after or from before.
        assert_eq!(beside(1, 5, 0), Some((1, 2)));
        assert_eq!(beside(5, 1, 0), Some((1, 5)));
        // The right one stays.
        assert_eq!(beside(1, 5, 1), Some((0, 4)));
        assert_eq!(beside(5, 1, 1), Some((0, 1)));
        assert_eq!(beside(4, 3, 1), Some((0, 3)));
    }

    #[test]
    fn saved_pairs_need_both_tabs() {
        let tabs = json!([
            { "uri": "a", "split": 1, "split_share": 0.3 },
            { "uri": "b", "split": 1 },
            { "uri": "c" },
            { "uri": "d", "split": 0 },
            { "uri": "e", "split": 2, "split_share": 7 },
            { "uri": "f", "split": 2 },
            { "uri": "g", "split": 3 },
            { "uri": "h", "split": 3 },
            { "uri": "i", "split": 3 },
        ]);
        assert_eq!(saved_pairs(tabs.as_array().unwrap()), [(0, 1, 0.3), (4, 5, 0.9)]);
        assert!(saved_pairs(&[]).is_empty());
    }

    fn titles(browser: &Browser) -> String {
        browser.pages().iter().map(|t| t.page.title().replace("Tab ", "")).collect::<Vec<_>>().join(" ")
    }

    /// A browser with tabs "Tab 0" to "Tab 4", the first in front and loaded, the rest asleep.
    async fn five_tabs(dir: &std::path::Path, base: &str) -> (Rc<crate::app::App>, Rc<Browser>, Vec<Rc<Tab>>) {
        let app = testing::app(dir).await;
        let browser = app.front();
        let tabs: Vec<_> = (0..5).map(|i| browser.add_tab(&format!("{base}/{i}"), &format!("Tab {i}"), None)).collect();
        browser.ui.tab_view.close_page(&browser.pages()[0].page); // The blank one it started with.
        browser.ui.tab_view.set_selected_page(&tabs[0].page);
        loaded(&tabs[0]).await;
        (app, browser, tabs)
    }

    async fn loaded(tab: &Rc<Tab>) -> WebView {
        until("a tab to wake", || tab.view().is_some()).await;
        let view = tab.view().unwrap();
        until("its page", || !view.is_loading() && view.title().is_some_and(|t| t.starts_with("Tab"))).await;
        view
    }

    fn serve_tabs() -> (soup::Server, String, Rc<RefCell<Vec<String>>>) {
        serve(|path, message| page(message, &format!("<!doctype html><title>Tab {}</title><body>page<input id=field>", &path[1..])))
    }

    fn act(browser: &Browser, action: &str) {
        gio::prelude::ActionGroupExt::activate_action(&browser.window, action, None);
    }

    #[gtk::test]
    #[ignore]
    fn a_split_view_shows_two_tabs_side_by_side() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve_tabs();
        glib::MainContext::default().block_on(async {
            let (app, browser, tabs) = five_tabs(data.path(), &base).await;
            // The command takes the tab used before this one.
            browser.ui.tab_view.set_selected_page(&tabs[3].page);
            loaded(&tabs[3]).await;
            browser.ui.tab_view.set_selected_page(&tabs[1].page);
            let loads = requests.borrow().len();
            act(&browser, "split-view");
            assert_eq!(titles(&browser), "0 1 3 2 4", "the other side goes next to the tab");
            assert!(browser.current().is_some_and(|t| Rc::ptr_eq(&t, &tabs[1])), "the tab in front stays in front");
            let (left, right) = (loaded(&tabs[1]).await, loaded(&tabs[3]).await);
            pause(500).await;
            assert!(left.is_mapped() && right.is_mapped(), "both pages are on screen");
            let whole = browser.ui.tab_view.width();
            assert!((left.width() - right.width()).abs() < 8 && left.width() + right.width() > whole - 20, "{} + {} of {whole}", left.width(), right.width());
            let x = |view: &WebView| view.compute_point(&browser.window, &gtk::graphene::Point::zero()).unwrap().x();
            assert!(x(&left) < x(&right));
            assert_eq!(requests.borrow().len(), loads + 1, "only the tab that slept was loaded");
            // The address of a link under the mouse is shown over both.
            let paned = left.ancestor(gtk::Paned::static_type()).unwrap();
            assert!(paned.prev_sibling().is_some_and(|w| w == browser.ui.tab_view) && paned.next_sibling().is_some_and(|w| w == browser.ui.link));
            assert_eq!(browser.loaded_tabs(), 3);

            // Neither side sleeps while it is on screen, whatever else does.
            assert!(browser.on_screen(&tabs[1]) && browser.on_screen(&tabs[3]) && !browser.on_screen(&tabs[0]));
            let sleepy = browser.sleepy_tabs();
            assert!(sleepy.len() == 1 && Rc::ptr_eq(&sleepy[0], &tabs[0]), "a visible tab may be put to sleep");
            browser.sleep_idle_tabs(std::time::Duration::ZERO, std::time::Duration::ZERO);
            browser.sleep_page(&tabs[3].page);
            assert!(tabs[1].view().is_some() && tabs[3].view().is_some() && tabs[0].view().is_none());

            // The tabs are marked as one, in the tab bar and in the session.
            let marks = |browser: &Browser| {
                let mut found: Vec<_> = bar_tabs(&browser.ui.tab_bar)
                    .into_iter()
                    .filter(|(widget, _)| widget.has_css_class("split-left") || widget.has_css_class("split-right"))
                    .map(|(widget, page)| format!("{}{}", page.title(), if widget.has_css_class("split-left") { "<" } else { ">" }))
                    .collect();
                found.sort();
                found.join(" ")
            };
            assert_eq!(marks(&browser), "Tab 1< Tab 3>");
            assert_eq!((browser.tab_info(&tabs[1].page).split, browser.tab_info(&tabs[3].page).split), (Some((0, true)), Some((1, true))));
            assert_eq!(browser.tab_info(&tabs[0].page).split, None);

            // Going to another tab hides both; coming back to either shows both again.
            browser.ui.tab_view.set_selected_page(&tabs[4].page);
            loaded(&tabs[4]).await;
            pause(300).await;
            assert!(!left.is_mapped() && !right.is_mapped() && tabs[4].view().unwrap().is_mapped());
            assert_eq!(tabs[4].view().unwrap().width(), whole);
            assert_eq!(browser.tab_info(&tabs[3].page).split, Some((1, false)));
            // Out of sight they sleep like any other tab, and wake together.
            assert_eq!(browser.sleepy_tabs().len(), 2);
            browser.sleep(&tabs[1]);
            browser.sleep(&tabs[3]);
            browser.ui.tab_view.set_selected_page(&tabs[3].page);
            let (left, right) = (loaded(&tabs[1]).await, loaded(&tabs[3]).await);
            pause(300).await;
            assert!(left.is_mapped() && right.is_mapped() && x(&left) < x(&right));
            assert!(browser.current().is_some_and(|t| Rc::ptr_eq(&t, &tabs[3])));

            // The pair stays together among the tabs: moved, grouped, pinned.
            browser.ui.tab_view.reorder_first(&tabs[3].page);
            assert_eq!(titles(&browser), "1 3 0 2 4");
            browser.ui.tab_view.reorder_page(&tabs[1].page, 3);
            assert_eq!(titles(&browser), "0 2 1 3 4");
            browser.ui.tab_view.reorder_page(&tabs[4].page, 3);
            assert_eq!(titles(&browser), "0 2 1 3 4", "a tab was put between the two");
            let group = browser.start_group(&tabs[3]);
            assert_eq!((tabs[1].group.get(), tabs[3].group.get()), (Some(group), Some(group)));
            browser.set_group(&tabs[1], None);
            assert_eq!((tabs[1].group.get(), tabs[3].group.get(), titles(&browser).as_str()), (None, None, "0 2 1 3 4"));
            browser.menu_tab.replace(Rc::downgrade(&tabs[3]));
            browser.toggle_pin();
            assert!(tabs[1].page.is_pinned() && tabs[3].page.is_pinned());
            assert_eq!(titles(&browser), "1 3 0 2 4");
            browser.toggle_pin();
            browser.menu_tab.take();
            assert!(!tabs[1].page.is_pinned() && !tabs[3].page.is_pinned());
            pause(300).await;
            assert_eq!(marks(&browser), "Tab 1< Tab 3>");

            // Vertical tabs show the same.
            app.change(|s| s.vertical_tabs = true);
            pause(300).await;
            let row = |tab: &Tab| browser.sidebar().unwrap().widget(&tab.page).unwrap();
            assert!(row(&tabs[1]).has_css_class("split-first") && row(&tabs[3]).has_css_class("split-second"));
            assert!(row(&tabs[1]).has_css_class("split-shown") && !row(&tabs[0]).has_css_class("split-first"));
            app.change(|s| s.vertical_tabs = false);
            pause(300).await;
            assert_eq!(marks(&browser), "Tab 1< Tab 3>");

            // A private window has split views too. Nothing of it is saved.
            let private = app.open_window(true);
            private.window.present();
            private.open(&format!("{base}/p"), true);
            act(&private, "split-view");
            assert_eq!(private.pages().len(), 2, "with no tab used before, a new one is the other side");
            assert!(private.current().is_some_and(|t| t.uri().is_empty()) && private.split_partner(&private.pages()[1]).is_some());
            app.save_session();
            let saved = std::fs::read_to_string(data.path().join("session.json")).unwrap();
            assert!(!saved.contains("/p") && saved.contains("\"split\""), "{saved}");
        });
    }

    #[gtk::test]
    #[ignore]
    fn the_side_last_clicked_is_the_one_commands_act_on() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve_tabs();
        glib::MainContext::default().block_on(async {
            let (_app, browser, tabs) = five_tabs(data.path(), &base).await;
            browser.split(&tabs[0], &tabs[2]);
            let (left, right) = (loaded(&tabs[0]).await, loaded(&tabs[2]).await);
            pause(500).await;
            let front = || browser.current().unwrap().page.title().to_string();
            let active = |tab: &Tab| tab.cover.parent().is_some_and(|side| side.has_css_class("active"));
            assert_eq!(front(), "Tab 0");
            assert!(active(&tabs[0]) && !active(&tabs[2]));

            let input = Input::new();
            input.click(right.upcast_ref(), 1, &[]);
            until("the right side to be in front", || front() == "Tab 2").await;
            assert!(active(&tabs[2]) && !active(&tabs[0]), "the active side is not marked");
            assert!(left.is_mapped() && right.is_mapped());
            assert!(browser.urlbar().entry.text().ends_with("/2"), "the address bar shows {}", browser.urlbar().entry.text());
            // Address bar, zoom, back and reload are the right side's now.
            browser.navigate(&format!("{base}/22"));
            until("the right side to load", || right.title().is_some_and(|t| t == "Tab 22")).await;
            assert_eq!(left.title().unwrap(), "Tab 0");
            browser.zoom(Some(1.5));
            assert!((right.zoom_level() - 1.5).abs() < 0.01 && (left.zoom_level() - 1.0).abs() < 0.01);
            browser.zoom(None);
            act(&browser, "back");
            until("the right side to go back", || right.title().is_some_and(|t| t == "Tab 2")).await;
            assert_eq!(left.title().unwrap(), "Tab 0");
            // The click went on to the page.
            assert_eq!(js(&right, "document.hasFocus()").await, "true");

            input.click(left.upcast_ref(), 1, &[]);
            until("the left side to be in front", || front() == "Tab 0").await;
            assert!(active(&tabs[0]) && !active(&tabs[2]));
            // The keyboard arriving on a side does the same.
            right.grab_focus();
            until("the right side again", || front() == "Tab 2").await;

            // The divider is dragged, and the window keeps the shares when it changes size.
            let paned = tabs[0].cover.parent().and_then(|side| side.parent()).and_downcast::<gtk::Paned>().unwrap();
            let middle = paned.position() as f32 + 2.0;
            let at = paned.compute_point(&browser.window, &gtk::graphene::Point::new(middle, 200.0)).unwrap();
            let (dx, dy) = browser.window.surface_transform();
            let to = |x: f32| input.move_to(at.x() + dx as f32 + x, at.y() + dy as f32);
            to(0.0);
            input.send_button(1, true);
            for step in 1..=10 {
                to(-20.0 * step as f32);
                pause(30).await;
            }
            input.send_button(1, false);
            pause(300).await;
            assert!((left.width() - (middle as i32 - 200)).abs() < 12, "the left side is {} wide, not {}", left.width(), middle as i32 - 200);
            assert!(right.width() > left.width() + 350);
            let saved = browser.session_json();
            let share = saved["tabs"][0]["split_share"].as_f64().unwrap();
            assert!((0.25..0.45).contains(&share), "{saved}");

            // A page that fills the screen has the window to itself, and gives it back.
            let whole = browser.ui.tab_view.width();
            browser.split_full_screen(&tabs[2], true);
            pause(300).await;
            assert!(!left.is_mapped() && right.width() == whole, "{} of {whole}", right.width());
            browser.split_full_screen(&tabs[2], false);
            pause(300).await;
            assert!(left.is_mapped() && (left.width() as f64 / whole as f64 - share).abs() < 0.02);
        });
    }

    #[gtk::test]
    #[ignore]
    fn closing_a_side_or_the_split_view_leaves_whole_tabs() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve_tabs();
        glib::MainContext::default().block_on(async {
            let (app, browser, tabs) = five_tabs(data.path(), &base).await;
            let whole = browser.ui.tab_view.width();
            let full = |tab: &Tab| tab.view().is_some_and(|v| v.is_mapped() && v.width() == whole);

            // From the menu of a tab, with one of the other tabs.
            let labels = |menu: &gio::Menu| -> Vec<String> {
                (0..menu.n_items()).filter_map(|i| menu.item_attribute_value(i, "label", None)?.get::<String>()).collect()
            };
            let menu = browser.split_menu(&tabs[0]);
            assert_eq!(labels(&menu), ["Split With"]);
            browser.menu_tab.replace(Rc::downgrade(&tabs[0]));
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "split-with", Some(&tabs[2].id.to_variant()));
            browser.menu_tab.take();
            assert_eq!(titles(&browser), "0 2 1 3 4");
            let (left, right) = (loaded(&tabs[0]).await, loaded(&tabs[2]).await);
            pause(300).await;
            assert!(left.is_mapped() && right.is_mapped() && left.width() <= whole / 2);
            assert_eq!(labels(&browser.split_menu(&tabs[2])), ["Close Split View"]);
            let loads = requests.borrow().len();

            // The command closes the view. Both tabs stay, with the pages they had.
            act(&browser, "split-view");
            pause(300).await;
            assert_eq!(titles(&browser), "0 2 1 3 4");
            assert!(full(&tabs[0]) && !right.is_mapped() && tabs[2].view().as_ref() == Some(&right));
            assert!(browser.split_partner(&tabs[0]).is_none() && browser.tab_info(&tabs[2].page).split.is_none());
            browser.ui.tab_view.set_selected_page(&tabs[2].page);
            pause(300).await;
            assert!(full(&tabs[2]) && !left.is_mapped());
            assert_eq!(requests.borrow().len(), loads, "a page was loaded again");
            assert_eq!(js(&left, "document.title").await, "Tab 0");

            // Two selected tabs, from their menu. Closing the side in front leaves the other.
            browser.pick(&tabs[0].page, false, true);
            browser.ui.tab_view.emit_by_name::<()>("setup-menu", &[&Some(tabs[2].page.clone())]);
            let menu = browser.ui.tab_view.menu_model().unwrap();
            let sections: Vec<_> = (0..menu.n_items()).filter_map(|i| menu.item_link(i, "section")?.downcast::<gio::Menu>().ok()).collect();
            assert!(sections.iter().any(|s| labels(s) == ["Open in Split View"]), "{:?}", sections.iter().map(labels).collect::<Vec<_>>());
            act(&browser, "split-view");
            browser.menu_tab.take();
            pause(300).await;
            assert!(browser.selection().is_empty() && left.is_mapped() && right.is_mapped());
            assert!(browser.split_partner(&tabs[0]).is_some_and(|t| Rc::ptr_eq(&t, &tabs[2])));
            act(&browser, "close-tab");
            pause(300).await;
            assert_eq!(titles(&browser), "0 1 3 4");
            assert!(browser.current().is_some_and(|t| Rc::ptr_eq(&t, &tabs[0])) && full(&tabs[0]));
            assert!(browser.split_partner(&tabs[0]).is_none());
            drop(right);

            // Closing the side that is not in front.
            browser.split(&tabs[0], &tabs[3]);
            loaded(&tabs[3]).await;
            browser.close_page(&tabs[3].page);
            pause(300).await;
            assert!(full(&tabs[0]) && titles(&browser) == "0 1 4");

            // A side that moves to a window of its own leaves the other behind, whole.
            browser.split(&tabs[0], &tabs[1]);
            let moved = loaded(&tabs[1]).await;
            pause(300).await;
            browser.move_page_to_new_window(&tabs[1].page);
            let other = app.windows.borrow().last().unwrap().clone();
            pause(500).await;
            assert!(full(&tabs[0]) && browser.split_partner(&tabs[0]).is_none());
            assert!(Rc::ptr_eq(&other.pages()[0], &tabs[1]) && tabs[1].view().as_ref() == Some(&moved) && moved.is_mapped());
            assert_eq!(moved.width(), other.ui.tab_view.width());
            assert_eq!(requests.borrow().len(), loads + 2);

            // With a new tab: that is in front, for an address.
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "split-with", Some(&0u32.to_variant()));
            assert_eq!(titles(&browser), "0 New Tab 4");
            assert!(browser.current().is_some_and(|t| t.uri().is_empty()) && left.is_mapped());
            assert_eq!(browser.loaded_tabs(), 1, "a blank side started a web process");
        });
    }

    #[gtk::test]
    #[ignore]
    fn split_views_come_back_with_the_session() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve_tabs();
        glib::MainContext::default().block_on(async {
            let (app, browser, tabs) = five_tabs(data.path(), &base).await;
            browser.split(&tabs[1], &tabs[2]);
            browser.split(&tabs[3], &tabs[0]);
            assert_eq!(titles(&browser), "1 2 3 0 4");
            browser.ui.tab_view.set_selected_page(&tabs[2].page);
            loaded(&tabs[1]).await;
            browser.pair_of(&tabs[1]).unwrap().share.set(0.3);
            let saved = browser.session_json();
            assert_eq!(saved["tabs"][0], json!({ "uri": format!("{base}/1"), "title": "Tab 1", "pinned": false, "split": 0, "split_share": 0.3 }));
            assert_eq!(saved["tabs"][1], json!({ "uri": format!("{base}/2"), "title": "Tab 2", "pinned": false, "split": 0 }));
            assert_eq!((&saved["tabs"][3]["split"], &saved["tabs"][4]["split"]), (&json!(1), &Value::Null));
            app.save_session();

            let again = testing::app(data.path()).await;
            let restored = again.front();
            until("the tabs to come back", || restored.pages().len() == 5).await;
            let pages = restored.pages();
            assert_eq!(titles(&restored), "1 2 3 0 4");
            // The pair that was in front is on screen, its right side in front as it was.
            let (left, right) = (loaded(&pages[0]).await, loaded(&pages[1]).await);
            pause(500).await;
            assert!(restored.current().is_some_and(|t| Rc::ptr_eq(&t, &pages[1])));
            assert!(left.is_mapped() && right.is_mapped());
            let share = left.width() as f64 / restored.ui.tab_view.width() as f64;
            assert!((share - 0.3).abs() < 0.02, "the left side has {share} of the width");
            // The other pair costs nothing until it is opened.
            assert_eq!(restored.loaded_tabs(), 2);
            assert!(restored.pair_of(&pages[2]).is_some_and(|p| p.panes.borrow().is_none()));
            assert!(restored.split_partner(&pages[2]).is_some_and(|t| Rc::ptr_eq(&t, &pages[3])));
            assert_eq!(restored.session_json()["tabs"], saved["tabs"]);
            restored.ui.tab_view.set_selected_page(&pages[3].page);
            let (left, right) = (loaded(&pages[2]).await, loaded(&pages[3]).await);
            pause(300).await;
            assert!(left.is_mapped() && right.is_mapped() && (left.width() - right.width()).abs() < 8);
        });
    }
}
