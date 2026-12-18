//! Several tabs selected at once: Ctrl+click and Shift+click, in the tab bar and the sidebar. The
//! commands in `tabs` then act on all of them.
use super::{Browser, Tab};
use crate::sidebar::Target;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::Rc;

/// Whether a click with these keys held selects instead of opening, and whether it selects a range
/// and keeps what was selected: `(range, add)`.
pub(crate) fn picks(keys: gdk::ModifierType) -> Option<(bool, bool)> {
    let (shift, ctrl) = (keys.contains(gdk::ModifierType::SHIFT_MASK), keys.contains(gdk::ModifierType::CONTROL_MASK));
    (shift || ctrl).then_some((shift, ctrl))
}

/// The tab widgets of the tab bar. libadwaita has no call for them, but each has a `page`.
pub(super) fn bar_tabs(bar: &adw::TabBar) -> Vec<(gtk::Widget, adw::TabPage)> {
    let (mut found, mut stack) = (vec![], vec![bar.clone().upcast::<gtk::Widget>()]);
    while let Some(widget) = stack.pop() {
        match page_of(&widget) {
            Some(page) => found.push((widget, page)),
            None => stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling())),
        }
    }
    found
}

fn page_of(widget: &gtk::Widget) -> Option<adw::TabPage> {
    if widget.css_name() != "tab" || widget.find_property("page").is_none() {
        return None;
    }
    widget.property_value("page").get().ok().flatten()
}

impl Browser {
    /// The selected tabs in the order shown, the one in front among them. Empty unless there are
    /// at least two.
    pub(crate) fn selection(&self) -> Vec<Rc<Tab>> {
        if !self.tabs.borrow().iter().any(|t| t.picked.get()) {
            return vec![];
        }
        self.pages().into_iter().filter(|t| t.picked.get() || t.page.is_selected()).collect()
    }

    pub(super) fn in_selection(&self, tab: &Tab) -> bool {
        tab.picked.get() || (tab.page.is_selected() && self.tabs.borrow().iter().any(|t| t.picked.get()))
    }

    /// The selection if `tab` is part of it, or else only `tab`.
    pub(super) fn with_selection(&self, tab: Rc<Tab>) -> Vec<Rc<Tab>> {
        if self.in_selection(&tab) { self.selection() } else { vec![tab] }
    }

    pub(crate) fn clear_selection(&self) {
        let mut any = false;
        self.tabs.borrow().iter().for_each(|t| any |= t.picked.replace(false));
        if any {
            self.show_selection();
        }
    }

    /// A tab was clicked with Shift, for everything between it and the tab in front, or with Ctrl,
    /// to add it or take it out.
    pub(crate) fn pick(&self, page: &adw::TabPage, range: bool, add: bool) {
        let (Some(tab), Some(front)) = (self.tab_of(page), self.current()) else { return };
        let pages = self.pages();
        let position = |tab: &Rc<Tab>| pages.iter().position(|t| Rc::ptr_eq(t, tab)).unwrap_or(0);
        let (at, from) = (position(&tab), position(&front));
        if range {
            if !add {
                pages.iter().for_each(|t| t.picked.set(false));
            }
            for tab in &pages[at.min(from)..=at.max(from)] {
                // Tabs that cannot be seen would be closed or moved without the user knowing.
                if !Rc::ptr_eq(tab, &front) && !self.is_folded_away(tab) {
                    tab.picked.set(true);
                }
            }
        } else if at != from {
            tab.picked.set(!tab.picked.get());
        } else if let Some(next) = pages.iter().filter(|t| t.picked.get()).min_by_key(|t| position(t).abs_diff(from)) {
            // The tab in front is always selected, so another has to come to the front for it.
            next.picked.set(false);
            self.keep_selection.set(true);
            self.ui.tab_view.set_selected_page(&next.page);
            self.keep_selection.set(false);
        }
        self.show_selection();
    }

    /// Whether the sidebar leaves out this tab because its group is collapsed.
    fn is_folded_away(&self, tab: &Tab) -> bool {
        let collapsed = |id| self.groups.borrow().iter().any(|g| g.id == id && g.collapsed);
        self.app.settings.borrow().vertical_tabs && !tab.page.is_selected() && tab.group.get().is_some_and(collapsed)
    }

    /// Marks the selected tabs in the tab bar and the sidebar.
    pub(super) fn show_selection(&self) {
        for (widget, page) in bar_tabs(&self.ui.tab_bar) {
            if self.tab_of(&page).is_some_and(|t| self.in_selection(&t)) {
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
    pub(super) fn step_aside(&self, tabs: &[Rc<Tab>]) {
        if tabs.len() < 2 {
            return; // The tab view knows best, such as going back to the tab a link was opened from.
        }
        let pages = self.pages();
        let goes = |t: &Rc<Tab>| tabs.iter().any(|other| Rc::ptr_eq(t, other));
        let Some(from) = pages.iter().position(|t| t.page.is_selected() && goes(t)) else { return };
        let after = pages[from..].iter().find(|t| !goes(t));
        if let Some(next) = after.or_else(|| pages[..from].iter().rev().find(|t| !goes(t))) {
            self.ui.tab_view.set_selected_page(&next.page);
        }
    }

    /// Closes a tab, and with it the others if it is one of several selected.
    pub(crate) fn close_with_selection(&self, page: &adw::TabPage) {
        if let Some(tab) = self.tab_of(page) {
            self.close_together(self.with_selection(tab));
        }
    }

    /// Closes tabs that Reopen Closed Tab then brings back together.
    pub(super) fn close_together(&self, mut tabs: Vec<Rc<Tab>>) {
        let before = self.closed.borrow().len();
        self.step_aside(&tabs);
        // If no other tab is left, the one in front still is one of these. It goes last.
        tabs.sort_by_key(|t| t.page.is_selected());
        for tab in &tabs {
            self.ui.tab_view.close_page(&tab.page);
        }
        let after = self.closed.borrow().len();
        self.closed_together.set((after, after - before));
    }

    /// Runs `bring`, which moves tabs here from another window, and ends with `front` in front.
    /// On the way none of them loads its page only because it arrived.
    pub(super) fn receive(self: &Rc<Self>, front: &Tab, bring: impl FnOnce()) {
        self.arriving.set(true);
        bring();
        self.ui.tab_view.set_selected_page(&front.page);
        self.arriving.set(false);
        self.selected();
    }

    /// A tab was dropped on the tabs of this window. Others selected with it come along.
    pub(crate) fn drop_tabs(self: &Rc<Self>, page: &adw::TabPage, target: Target, join: bool) {
        let windows = self.app.windows.borrow().clone();
        let Some((from, tab)) = windows.iter().find_map(|w| Some((w, w.tab_of(page)?))) else { return };
        let tabs = from.with_selection(tab.clone());
        if tabs.len() < 2 || from.private != self.private {
            return self.drop_tab(page, target, join);
        }
        if Rc::ptr_eq(from, self) {
            self.place(&tabs, target, join);
        } else {
            from.step_aside(&tabs);
            self.receive(&tab, || self.place(&tabs, target, join));
        }
        self.show_selection();
    }

    /// Puts several tabs where one of them was dropped, in the order they have.
    fn place(self: &Rc<Self>, tabs: &[Rc<Tab>], target: Target, join: bool) {
        // Dropped on one of themselves, they gather around it.
        let anchor = match &target {
            Target::Before(anchor) | Target::After(anchor) => tabs.iter().position(|t| t.page == *anchor),
            Target::Group(_) => None,
        };
        let (mut last, rest) = match anchor {
            Some(anchor) => {
                for tab in &tabs[..anchor] {
                    self.drop_tab(&tab.page, Target::Before(tabs[anchor].page.clone()), join);
                }
                (&tabs[anchor], &tabs[anchor + 1..])
            }
            None => {
                self.drop_tab(&tabs[0].page, target, join);
                (&tabs[0], &tabs[1..])
            }
        };
        for tab in rest {
            self.drop_tab(&tab.page, Target::After(last.page.clone()), join);
            last = tab;
        }
    }

    pub(super) fn connect_selection(self: &Rc<Self>) {
        self.ui.tab_view.connect_selected_page_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if !this.keep_selection.get() {
                    this.clear_selection();
                }
            }
        ));

        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        keys.connect_key_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    this.clear_selection();
                }
                glib::Propagation::Proceed // A page in full screen, or a dialog, waits for it too.
            }
        ));
        self.window.add_controller(keys);

        // The tab bar handles clicks itself, so this has to see them first.
        let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let closing: Rc<RefCell<Option<adw::TabPage>>> = Rc::default();
        // The tab at a point of the bar, and whether the point is on its close button.
        let hit = |this: &Browser, x, y| {
            let widget = this.ui.tab_bar.pick(x, y, gtk::PickFlags::DEFAULT)?;
            let mut up = std::iter::successors(Some(widget), |w| w.parent());
            let mut on_close = false;
            let page = up.find_map(|w| {
                on_close |= w.has_css_class("tab-close-button");
                page_of(&w)
            })?;
            Some((page, on_close))
        };
        click.connect_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            closing,
            move |gesture, _, x, y| {
                closing.take();
                let Some((page, on_close)) = hit(&this, x, y) else { return };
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
                if closes && this.tab_of(&page).is_some_and(|t| this.in_selection(&t)) {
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
                if let Some(page) = page.filter(|page| hit(&this, x, y).is_some_and(|(p, _)| p == *page)) {
                    this.close_with_selection(&page);
                }
            }
        ));
        self.ui.tab_bar.add_controller(click);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, Input, pause, until};
    use gtk::gio;

    const CTRL: &[&str] = &["Control_L"];
    const SHIFT: &[&str] = &["Shift_L"];
    const NONE: &[&str] = &[];

    fn names(tabs: &[Rc<Tab>]) -> String {
        tabs.iter().map(|t| t.page.title().replace("Tab ", "")).collect::<Vec<_>>().join(" ")
    }

    fn labels(menu: &gio::MenuModel) -> Vec<String> {
        let mut out = vec![];
        for i in 0..menu.n_items() {
            out.extend(menu.item_attribute_value(i, "label", None).and_then(|l| l.get::<String>()));
            out.extend(menu.item_link(i, "section").into_iter().flat_map(|section| labels(&section)));
        }
        out
    }

    /// The widget that shows a tab, in the sidebar or the tab bar, once it is on screen.
    async fn shown(browser: &Browser, tab: &Tab) -> gtk::Widget {
        let find = || {
            let in_bar = bar_tabs(&browser.ui.tab_bar).into_iter().find(|(_, page)| *page == tab.page);
            let widget = in_bar.map(|(widget, _)| widget).or_else(|| browser.sidebar()?.widget(&tab.page));
            widget.filter(|w| w.is_mapped() && w.width() > 0)
        };
        until("the tab to be shown", || find().is_some()).await;
        find().unwrap()
    }

    #[gtk::test]
    #[ignore]
    fn several_tabs_are_selected_by_mouse_and_commands_act_on_all() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) =
            testing::serve(|path, message| testing::page(message, &format!("<!doctype html><title>Tab {}</title>", &path[1..])));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let input = Input::new();
            let tabs: Vec<_> = (0..8).map(|i| browser.add_tab(&format!("{base}/{i}"), &format!("Tab {i}"), None)).collect();
            browser.ui.tab_view.close_page(&browser.pages()[0].page); // The blank one it started with.
            let click = async |tab: &Tab, button: u32, keys: &[&str]| {
                input.click(&shown(&browser, tab).await, button, keys);
                pause(250).await;
            };
            let state = || (names(&browser.selection()), names(&browser.current().into_iter().collect::<Vec<_>>()));
            let is = |selected: &str, front: &str| assert_eq!(state(), (selected.to_string(), front.to_string()));
            let loaded = |name: &str| requests.borrow().iter().any(|r| r[1..] == *name);

            for (vertical, narrow) in [(true, false), (true, true), (false, false)] {
                println!("vertical tabs: {vertical}, icons only: {narrow}");
                app.change(|s| (s.vertical_tabs, s.sidebar_collapsed) = (vertical, narrow));
                browser.ui.tab_view.set_selected_page(&tabs[0].page);
                pause(500).await;

                click(&tabs[2], 1, CTRL).await;
                click(&tabs[4], 1, CTRL).await;
                is("0 2 4", "0");
                for (i, tab) in tabs.iter().enumerate() {
                    assert_eq!(shown(&browser, tab).await.has_css_class("picked"), [0, 2, 4].contains(&i), "tab {i}");
                }
                click(&tabs[4], 1, CTRL).await;
                is("0 2", "0");
                click(&tabs[3], 1, SHIFT).await;
                is("0 1 2 3", "0");
                click(&tabs[5], 1, &["Control_L", "Shift_L"]).await;
                is("0 1 2 3 4 5", "0");
                input.key("Escape", NONE);
                pause(250).await;
                is("", "0");
                assert!(!shown(&browser, &tabs[2]).await.has_css_class("picked"));

                // A plain click ends it, on the tab in front as on any other.
                click(&tabs[2], 1, SHIFT).await;
                click(&tabs[0], 1, NONE).await;
                is("", "0");
                click(&tabs[2], 1, SHIFT).await;
                click(&tabs[1], 1, NONE).await;
                is("", "1");

                // The tab in front cannot leave without another taking its place.
                click(&tabs[1], 1, CTRL).await;
                is("", "1");
                click(&tabs[3], 1, CTRL).await;
                click(&tabs[4], 1, CTRL).await;
                click(&tabs[1], 1, CTRL).await;
                is("3 4", "3");

                // The menu of a selected tab is for all of them; that of another is for that one.
                let menu = || labels(browser.ui.tab_view.menu_model().unwrap().upcast_ref());
                click(&tabs[4], 3, NONE).await;
                for label in ["Close 2 Tabs", "Mute 2 Tabs", "Pin 2 Tabs", "Put 1 Tab to Sleep", "Add 2 Tabs to New Group", "Move 2 Tabs to New Window"] {
                    assert!(menu().contains(&label.to_string()), "no {label}: {:?}", menu());
                }
                input.key("Escape", NONE);
                pause(250).await;
                is("3 4", "3");
                click(&tabs[6], 3, NONE).await;
                assert!(menu().contains(&"Close".to_string()) && menu().contains(&"Mute".to_string()), "{:?}", menu());
                is("", "3");
                input.key("Escape", NONE);
                pause(250).await;
                assert!(!loaded("5") && !loaded("6"), "selecting or right-clicking a tab loaded it");
            }

            // Pinned tabs are buttons in the sidebar, which would open on the same click.
            app.change(|s| s.vertical_tabs = true);
            browser.ui.tab_view.set_page_pinned(&tabs[0].page, true);
            browser.ui.tab_view.set_selected_page(&tabs[2].page);
            click(&tabs[0], 1, CTRL).await;
            is("0 2", "2");
            assert!(shown(&browser, &tabs[0]).await.has_css_class("picked"));
            click(&tabs[0], 1, NONE).await;
            is("", "0");
            browser.ui.tab_view.set_page_pinned(&tabs[0].page, false);

            // What a collapsed group hides is not selected unseen.
            let run = |action: &str| gio::prelude::ActionGroupExt::activate_action(&browser.window, action, None);
            browser.ui.tab_view.set_selected_page(&tabs[0].page);
            let group = browser.start_group(&tabs[2]);
            browser.set_group(&tabs[3], Some(group));
            browser.toggle_group_collapsed(group);
            browser.pick(&tabs[5].page, true, false);
            is("0 1 4 5", "0");
            browser.toggle_group_collapsed(group);
            browser.pick(&tabs[5].page, true, false);
            is("0 1 2 3 4 5", "0");
            browser.toggle_group_collapsed(group);
            is("0 1 4 5", "0");
            browser.ungroup(group);
            browser.clear_selection();

            // Each command acts on all of them, and they go where the clicked one goes.
            let pick = |front: usize, others: &[usize]| {
                browser.clear_selection();
                browser.ui.tab_view.set_selected_page(&tabs[front].page);
                others.iter().for_each(|i| browser.pick(&tabs[*i].page, false, true));
            };
            pick(1, &[3, 4]);
            tabs[3].muted.set(true);
            run("mute-tab");
            assert!([1, 3, 4].iter().all(|i| tabs[*i].muted.get()), "those muted already stay so");
            run("mute-tab");
            assert!(!tabs.iter().any(|t| t.muted.get()));
            browser.wake(&tabs[3]);
            run("sleep-tab");
            assert!(tabs[1].view().is_some() && tabs[3].view().is_none());
            run("pin-tab");
            assert_eq!((names(&browser.pages()), browser.ui.tab_view.n_pinned_pages()), ("1 3 4 0 2 5 6 7".into(), 3));
            assert!(browser.sidebar().unwrap().widget(&tabs[3].page).unwrap().has_css_class("picked"));
            run("new-group");
            browser.window.visible_dialog().expect("it asks for the group's name").force_close();
            let group = browser.groups()[0].id;
            assert!([1, 3, 4].iter().all(|i| tabs[*i].group.get() == Some(group) && !tabs[*i].page.is_pinned()));
            pick(3, &[4]);
            run("ungroup-tab");
            assert_eq!((names(&browser.pages()), tabs[3].group.get()), ("1 3 4 0 2 5 6 7".into(), None));
            browser.ungroup(group);
            run("duplicate-tab");
            assert_eq!(names(&browser.pages()), "1 3 3 4 4 0 2 5 6 7");
            for copy in [4, 2] {
                browser.ui.tab_view.close_page(&browser.pages()[copy].page);
            }

            pick(4, &[0, 2]);
            browser.drop_tabs(&tabs[0].page, Target::After(tabs[6].page.clone()), true);
            assert_eq!(names(&browser.pages()), "1 3 5 6 4 0 2 7");
            is("4 0 2", "4");
            browser.drop_tabs(&tabs[4].page, Target::Before(tabs[1].page.clone()), false);
            assert_eq!(names(&browser.pages()), "4 0 2 1 3 5 6 7");
            pick(4, &[2, 3]);
            browser.drop_tabs(&tabs[4].page, Target::After(tabs[2].page.clone()), false);
            assert_eq!(names(&browser.pages()), "0 4 2 3 1 5 6 7", "dropped on one of them, they gather there");
            browser.drop_tabs(&tabs[7].page, Target::Before(tabs[0].page.clone()), false);
            assert_eq!(names(&browser.pages()), "7 0 4 2 3 1 5 6", "a tab that is not selected goes alone");

            // Closed by a click of the middle button, by the shortcut and by the close button of one
            // of them. They come back together, and the sleeping ones never load on the way.
            for vertical in [true, false] {
                app.change(|s| (s.vertical_tabs, s.sidebar_collapsed) = (vertical, false));
                pause(500).await;
                for way in ["middle", "key", "button"] {
                    let tabs = browser.pages();
                    let order = names(&tabs);
                    tabs.iter().filter(|t| !t.page.is_selected()).for_each(|t| browser.sleep(t));
                    browser.ui.tab_view.set_selected_page(&tabs[4].page);
                    browser.sleep(&tabs[1]);
                    browser.pick(&tabs[5].page, false, true);
                    browser.pick(&tabs[6].page, false, true);
                    pause(300).await;
                    requests.borrow_mut().clear();
                    let one = shown(&browser, &tabs[5]).await;
                    match way {
                        "middle" => input.click(&one, 2, NONE),
                        "key" => input.key("w", CTRL),
                        _ => input.click(&close_button(&one), 1, NONE),
                    }
                    until(way, || browser.pages().len() == 5).await;
                    pause(300).await;
                    assert!(Rc::ptr_eq(&browser.current().unwrap(), &tabs[7]), "the nearest tab that is left");
                    let closing: Vec<_> = tabs[5..7].iter().map(|t| t.page.title().replace("Tab ", "")).collect();
                    assert!(!closing.iter().any(|name| loaded(name)), "a tab being closed was loaded: {:?}", requests.borrow());
                    let kept = names(&browser.pages());
                    input.key("t", &["Control_L", "Shift_L"]);
                    until("the closed tabs to return", || browser.pages().len() == 8).await;
                    assert_eq!(names(&browser.pages()), format!("{kept} {}", names(&tabs[4..7])), "from {order}");
                }
            }
            browser.ui.tab_view.close_page(&browser.pages()[0].page);
            browser.reopen_closed();
            assert_eq!(browser.pages().len(), 8, "one closed alone comes back alone");

            // Moved to a window of their own, in order, with the same tab in front.
            let tabs = browser.pages();
            browser.ui.tab_view.set_selected_page(&tabs[3].page);
            browser.pick(&tabs[1].page, false, true);
            browser.pick(&tabs[6].page, false, true);
            run("move-tab-to-window");
            let other = app.windows.borrow().last().unwrap().clone();
            assert!(!Rc::ptr_eq(&other, &browser));
            assert_eq!(names(&other.pages()), names(&[tabs[1].clone(), tabs[3].clone(), tabs[6].clone()]));
            assert!(Rc::ptr_eq(&other.current().unwrap(), &tabs[3]) && other.selection().is_empty());
            assert!(tabs[1].view().is_none(), "a tab moved along was loaded");
            assert_eq!(browser.pages().len(), 5);

            // And dropped back into the first window, which closes the second.
            other.pick(&tabs[1].page, false, true);
            other.pick(&tabs[6].page, false, true);
            browser.drop_tabs(&tabs[3].page, Target::Before(tabs[0].page.clone()), false);
            assert_eq!(names(&browser.pages()[..4]), names(&[tabs[1].clone(), tabs[3].clone(), tabs[6].clone(), tabs[0].clone()]));
            until("the emptied window to close", || app.windows.borrow().len() == 1).await;
        });
    }

    fn close_button(tab: &gtk::Widget) -> gtk::Widget {
        let mut stack = vec![tab.clone()];
        while let Some(widget) = stack.pop() {
            if widget.has_css_class("tab-close") || widget.has_css_class("tab-close-button") {
                return widget;
            }
            stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
        }
        panic!("no close button");
    }
}
