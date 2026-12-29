//! What libadwaita's tab bar does not do by itself: telling which of its widgets is which tab, so
//! that tabs can be marked, clicks that select several tabs, and the dot of a tab's group.
use adw::prelude::*;
use gtk::{gdk, glib};
use r3dbrowser_core::groups::COLORS;
use std::cell::RefCell;
use std::collections::HashMap;

/// Whether a click with these keys held selects instead of opening, and whether it selects a range
/// and keeps what was selected: `(range, add)`.
pub fn picks(keys: gdk::ModifierType) -> Option<(bool, bool)> {
    let (shift, ctrl) = (keys.contains(gdk::ModifierType::SHIFT_MASK), keys.contains(gdk::ModifierType::CONTROL_MASK));
    (shift || ctrl).then_some((shift, ctrl))
}

/// The tab widgets of the tab bar. libadwaita has no call for them, but each has a `page`.
pub fn bar_tabs(bar: &adw::TabBar) -> Vec<(gtk::Widget, adw::TabPage)> {
    let (mut found, mut stack) = (vec![], vec![bar.clone().upcast::<gtk::Widget>()]);
    while let Some(widget) = stack.pop() {
        match page_of(&widget) {
            Some(page) => found.push((widget, page)),
            None => stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling())),
        }
    }
    found
}

/// Scrolls the tab bar to the tab in front. The bar does that itself when the user changes tabs, but
/// not after a session is restored or when it comes back from vertical tabs, and it has no call for
/// it; so this moves its scroll bar.
pub fn reveal_selected(bar: &adw::TabBar) {
    let bar = bar.downgrade();
    glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
        let Some(bar) = bar.upgrade() else { return };
        let Some(view) = bar.view() else { return };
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
    });
}

/// The tab that a widget of the tab bar is.
pub fn page_of(widget: &gtk::Widget) -> Option<adw::TabPage> {
    if widget.css_name() != "tab" || widget.find_property("page").is_none() {
        return None;
    }
    widget.property_value("page").get().ok().flatten()
}

/// The tab at a point of the bar, and whether the point is on its close button.
pub fn hit(bar: &adw::TabBar, x: f64, y: f64) -> Option<(adw::TabPage, bool)> {
    let widget = bar.pick(x, y, gtk::PickFlags::DEFAULT)?;
    let mut up = std::iter::successors(Some(widget), |w| w.parent());
    let mut on_close = false;
    let page = up.find_map(|w| {
        on_close |= w.has_css_class("tab-close-button");
        page_of(&w)
    })?;
    Some((page, on_close))
}

/// A round dot in a group's colour, for the horizontal tab bar.
pub fn dot(color: usize) -> gdk::Texture {
    thread_local!(static DOTS: RefCell<HashMap<usize, gdk::Texture>> = RefCell::default());
    DOTS.with_borrow_mut(|dots| {
        let make = || {
            const SIZE: usize = 32;
            let [r, g, b] = COLORS[color % COLORS.len()].1;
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

/// Where a tab that moves to another tab view goes: after its last tab, or after its last pinned
/// one if the tab is pinned, which it stays.
pub fn last_place(view: &adw::TabView, page: &adw::TabPage) -> i32 {
    if page.is_pinned() { view.n_pinned_pages() } else { view.n_pages() }
}

/// Moves every tab of `from` behind those of `to`, in the order they have. The one in front goes
/// last: every tab that leaves from the front brings its neighbour there, and with it its page.
pub fn move_pages(from: &adw::TabView, to: &adw::TabView) {
    let pages: Vec<_> = (0..from.n_pages()).map(|at| from.nth_page(at)).collect();
    let front = from.selected_page();
    let (pinned_there, there) = (to.n_pinned_pages(), to.n_pages());
    for page in pages.iter().filter(|page| Some(*page) != front.as_ref()) {
        from.transfer_page(page, to, last_place(to, page));
    }
    let Some(front) = front else { return };
    let before = pages.iter().take_while(|page| **page != front);
    let place = match front.is_pinned() {
        true => pinned_there + before.filter(|page| page.is_pinned()).count() as i32,
        // Behind what was there, the pinned ones that came, and the others that were before it.
        false => there + before.count() as i32,
    };
    from.transfer_page(&front, to, place);
}

/// Runs `act`, which moves tabs of `view` to other tab views or back, without any of it being
/// drawn: no tab is shown only because it passed through the front, and the bar animates nothing.
pub fn unseen(view: &adw::TabView, bar: &adw::TabBar, act: impl FnOnce()) {
    let with_bar = bar.view().is_some();
    if with_bar {
        // Hidden before it lets go of the tabs: hiding ends its animations, which need them.
        bar.set_visible(false);
        bar.set_view(None::<&adw::TabView>);
    }
    view.set_visible(false);
    act();
    view.set_visible(true);
    if with_bar {
        bar.set_view(Some(view));
        bar.set_visible(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(view: &adw::TabView) -> String {
        (0..view.n_pages()).map(|at| view.nth_page(at)).map(|page| format!("{}{}", page.title(), if page.is_pinned() { "!" } else { "" })).collect::<Vec<_>>().join(" ")
    }

    /// Needs a display. usage: scripts/headless.sh 60 <test program> --include-ignored --exact tabbar::tests::tabs_move_to_a_view_that_is_not_shown_and_back
    #[test]
    #[ignore]
    fn tabs_move_to_a_view_that_is_not_shown_and_back() {
        adw::init().unwrap();
        let (shown, away) = (adw::TabView::new(), adw::TabView::new());
        let bar = adw::TabBar::builder().view(&shown).build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&bar);
        column.append(&shown);
        let window = gtk::Window::builder().child(&column).default_width(400).default_height(300).build();
        window.present();
        let pages: Vec<_> = ["a", "b", "c", "d", "e"].iter().map(|name| {
            let page = shown.append(&gtk::Label::new(Some(name)));
            page.set_title(name);
            page
        }).collect();
        shown.set_page_pinned(&pages[0], true);
        shown.set_page_pinned(&pages[1], true);
        for front in [3, 1, 0, 4] {
            shown.set_selected_page(&pages[front]);
            move_pages(&shown, &away);
            assert_eq!((shown.n_pages(), titles(&away).as_str()), (0, "a! b! c d e"), "with {front} in front");
            assert!(pages.iter().all(|page| !page.child().is_mapped()));
            move_pages(&away, &shown);
            assert_eq!((away.n_pages(), titles(&shown).as_str()), (0, "a! b! c d e"), "back, with {front} in front");
        }
        // To tabs that are there already: pinned ones behind the pinned, the others at the end.
        let (x, y) = (away.append(&gtk::Label::new(Some("x"))), away.append(&gtk::Label::new(Some("y"))));
        x.set_title("x");
        y.set_title("y");
        away.set_page_pinned(&x, true);
        for front in [0, 2, 4] {
            shown.set_selected_page(&pages[front]);
            move_pages(&shown, &away);
            assert_eq!(titles(&away), "x! a! b! y c d e", "with {front} in front");
            for page in &pages {
                away.transfer_page(page, &shown, last_place(&shown, page));
            }
            assert_eq!(titles(&shown), "a! b! c d e");
        }
        shown.set_selected_page(&pages[2]);
        let context = gtk::glib::MainContext::default();
        let settle = || while context.iteration(false) {};
        settle();
        assert!(pages[2].child().is_mapped() && !pages[3].child().is_mapped());
        // Unseen: none of them is on screen on the way, and the bar has the tabs again afterwards.
        let mapped = std::rc::Rc::new(std::cell::Cell::new(0));
        for page in &pages {
            let mapped = mapped.clone();
            page.child().connect_map(move |_| mapped.set(mapped.get() + 1));
        }
        unseen(&shown, &bar, || move_pages(&shown, &away));
        settle();
        assert_eq!((shown.n_pages(), mapped.get(), bar_tabs(&bar).len()), (0, 0, 0));
        unseen(&shown, &bar, || {
            for page in &pages {
                away.transfer_page(page, &shown, last_place(&shown, page));
            }
            shown.set_selected_page(&pages[3]);
        });
        settle();
        assert_eq!((titles(&shown).as_str(), mapped.get(), bar_tabs(&bar).len()), ("a! b! c d e", 1, 5));
        assert!(pages[3].child().is_mapped() && bar.view().as_ref() == Some(&shown) && bar.is_visible());
    }
}
