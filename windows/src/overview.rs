//! The tab overview: the tabs of the workspace on screen as a grid of cards, to pick one from. It
//! is shown in the place of the pages, which are windows of their own that nothing could be drawn
//! over. A card shows a small picture of its tab's page, taken when the tab was last left or when
//! the overview opened, and the icon alone for a tab that was never looked at in this run.
use crate::browser::Browser;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib, pango};
use std::cell::Cell;
use std::rc::Rc;

/// How large a card shows the picture of a page, and how wide the picture is kept at most.
const PICTURE: (i32, i32) = (240, 150);
const KEPT_WIDTH: u32 = 480;

/// A picture as WebKit hands it over, made smaller by a whole number: each pixel of the small one
/// is the average of those it stands for. Four bytes for each pixel, rows without anything between.
pub fn smaller(pixels: &[u8], width: u32, height: u32, row: usize, at_most: u32) -> (Vec<u8>, u32, u32) {
    let by = width.div_ceil(at_most.max(1)).max(1) as usize;
    let (wide, high) = (width as usize / by, height as usize / by);
    let mut small = Vec::with_capacity(wide * high * 4);
    let mut sums = vec![0u32; wide * 4];
    for y in 0..high {
        sums.fill(0);
        for line in y * by..(y + 1) * by {
            let line = pixels.get(line * row..).unwrap_or_default();
            for (sum, group) in sums.chunks_exact_mut(4).zip(line.chunks_exact(by * 4)) {
                for pixel in group.chunks_exact(4) {
                    for (sum, part) in sum.iter_mut().zip(pixel) {
                        *sum += u32::from(*part);
                    }
                }
            }
        }
        small.extend(sums.iter().map(|sum| (sum / (by * by) as u32) as u8));
    }
    (small, wide as u32, high as u32)
}

impl Tab {
    /// Keeps a small picture of the page as it is now, and calls `done` when it is there or
    /// cannot be had. A tab without a page keeps the picture it has.
    pub fn take_picture(self: &Rc<Self>, done: impl FnOnce() + 'static) {
        let Some(view) = self.view().filter(|_| !self.failed() && !self.in_pip()) else { return done() };
        let tab = Rc::downgrade(self);
        view.picture(move |taken| {
            if let (Some(tab), Some(taken)) = (tab.upgrade(), taken.filter(|taken| taken.width > 0 && taken.height > 0)) {
                let (small, wide, high) = smaller(&taken.pixels, taken.width, taken.height, taken.row, KEPT_WIDTH);
                if wide > 0 && high > 0 {
                    let bytes = glib::Bytes::from_owned(small);
                    let texture = gdk::MemoryTexture::new(wide as i32, high as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, wide as usize * 4);
                    tab.picture.replace(Some(texture.upcast()));
                }
            }
            done();
        });
    }
}

pub struct Overview {
    pub root: gtk::Box,
    cards: gtk::FlowBox,
    search: gtk::SearchEntry,
    /// Set while a tab is closed from here, which is no reason to leave.
    closing: Cell<bool>,
}

impl Overview {
    pub fn new(browser: &Rc<Browser>) -> Rc<Self> {
        let search = gtk::SearchEntry::builder().placeholder_text("Search tabs").hexpand(true).build();
        let new_tab = gtk::Button::builder().icon_name("tab-new-symbolic").tooltip_text("New tab").action_name("win.new-tab").build();
        let bar = gtk::Box::builder().spacing(8).css_classes(["tab-overview-bar"]).build();
        bar.append(&search);
        bar.append(&new_tab);
        let cards = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(true).max_children_per_line(8).row_spacing(12).column_spacing(12).valign(gtk::Align::Start).css_classes(["tab-cards"]).build();
        let scroll = gtk::ScrolledWindow::builder().child(&cards).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["tab-overview"]).build();
        root.append(&bar);
        root.append(&scroll);
        let this = Rc::new(Self { root, cards, search, closing: Cell::default() });
        this.search.connect_search_changed(clone!(
            #[weak]
            browser,
            move |_| browser.overview().refresh(&browser)
        ));
        // Enter goes to the first tab that is left.
        this.search.connect_activate(clone!(
            #[weak]
            browser,
            move |_| {
                let first = browser.overview().listed(&browser).into_iter().next();
                if let Some(tab) = first {
                    browser.select(&tab);
                }
                browser.leave_overview();
            }
        ));
        this
    }

    /// The tabs that match what is typed, in the order shown.
    fn listed(&self, browser: &Browser) -> Vec<Rc<Tab>> {
        let wanted = self.search.text().to_lowercase();
        let words: Vec<&str> = wanted.split_whitespace().collect();
        let matches = |tab: &Rc<Tab>| {
            let text = format!("{} {}", tab.page().title(), tab.uri()).to_lowercase();
            words.iter().all(|word| text.contains(word))
        };
        browser.in_order().into_iter().filter(matches).collect()
    }

    /// Makes the cards anew, if they are on screen.
    pub fn refresh(&self, browser: &Browser) {
        if !browser.overview_open() {
            return;
        }
        let Some(browser) = browser.rc() else { return };
        self.cards.remove_all();
        for tab in self.listed(&browser) {
            self.cards.insert(&card(&browser, &tab), -1);
        }
        // The card that had the keyboard is gone. Without it, Escape would not leave the overview.
        if GtkWindowExt::focus(browser.window()).is_none() {
            self.search.grab_focus();
        }
    }
}

/// What stands for a tab: its icon and title, and a button that closes it.
fn card(browser: &Rc<Browser>, tab: &Rc<Tab>) -> gtk::Widget {
    let page = tab.page();
    let icon = gtk::Image::builder().pixel_size(48).build();
    icon.set_from_gicon(&page.icon().unwrap_or_else(|| browser.tabs.default_icon()));
    let title = gtk::Label::builder().label(page.title()).wrap(true).wrap_mode(pango::WrapMode::WordChar).lines(2).ellipsize(pango::EllipsizeMode::End).justify(gtk::Justification::Center).max_width_chars(20).build();
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).valign(gtk::Align::Center).build();
    match &*tab.picture.borrow() {
        Some(picture) => {
            // The top of the page, as wide as the card: what one knows a page by.
            let shown = gtk::Picture::builder().paintable(picture).content_fit(gtk::ContentFit::Cover).can_shrink(true).width_request(PICTURE.0).height_request(PICTURE.1).css_classes(["tab-picture"]).build();
            shown.set_overflow(gtk::Overflow::Hidden);
            column.append(&shown);
            icon.set_pixel_size(16);
            title.set_lines(1);
            let line = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
            line.append(&icon);
            line.append(&title);
            column.append(&line);
        }
        None => {
            column.append(&icon);
            column.append(&title);
        }
    }
    let open = gtk::Button::builder().child(&column).tooltip_text(page.title()).css_classes(["flat", "tab-card"]).build();
    let info = r3dbrowser_widgets::sidebar::Host::row_info(&**browser, page);
    if page.is_selected() {
        open.add_css_class("selected");
    }
    if info.asleep {
        open.add_css_class("asleep");
    }
    if let Some(group) = &info.group {
        open.add_css_class("grouped");
        open.add_css_class(&group.class());
        open.set_tooltip_text(Some(&format!("{} ({})", page.title(), group.label())));
    }
    // What the strip shows beside a title too: that it uses the camera, makes sound or is muted, and that it is pinned.
    let marks = gtk::Box::builder().spacing(4).halign(gtk::Align::Start).valign(gtk::Align::Start).margin_top(6).margin_start(6).build();
    if page.is_pinned() {
        marks.append(&gtk::Image::builder().icon_name("view-pin-symbolic").tooltip_text("Pinned").build());
    }
    if let Some(icon) = info.in_use.icon() {
        marks.append(&gtk::Image::builder().icon_name(icon).tooltip_text(info.in_use.words()).css_classes(["in-use"]).build());
    }
    if tab.is_muted() || tab.view().is_some_and(|view| view.plays_sound()) {
        let sound = gtk::Button::builder().icon_name(if tab.is_muted() { "audio-volume-muted-symbolic" } else { "audio-volume-high-symbolic" }).css_classes(["flat", "circular"]).build();
        sound.set_tooltip_text(Some(if tab.is_muted() { "Unmute" } else { "Mute" }));
        sound.connect_clicked(clone!(
            #[weak]
            browser,
            #[weak]
            tab,
            move |_| {
                tab.set_muted(!tab.is_muted());
                browser.overview().refresh(&browser);
            }
        ));
        marks.append(&sound);
    }
    let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close tab").halign(gtk::Align::End).valign(gtk::Align::Start).css_classes(["flat", "circular", "tab-close"]).build();
    let over = gtk::Overlay::builder().child(&open).build();
    over.add_overlay(&close);
    over.add_overlay(&marks);
    let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    menu.connect_pressed(clone!(
        #[weak]
        browser,
        #[weak]
        tab,
        #[weak]
        over,
        move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            browser.show_card_menu(&tab, over.upcast_ref(), x, y);
        }
    ));
    over.add_controller(menu);
    // Dragged onto another card, it goes to that one's place.
    let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
    drag.connect_prepare(clone!(
        #[strong]
        page,
        move |_, _, _| Some(gdk::ContentProvider::for_value(&page.to_value()))
    ));
    over.add_controller(drag);
    let drop = gtk::DropTarget::new(adw::TabPage::static_type(), gdk::DragAction::MOVE);
    drop.connect_drop(clone!(
        #[weak]
        browser,
        #[strong]
        page,
        #[upgrade_or]
        false,
        move |_, dragged, _, _| {
            let Ok(dragged) = dragged.get::<adw::TabPage>() else { return false };
            let ours = browser.tab_of(&dragged).is_some_and(|tab| browser.in_view(&tab));
            if !ours || dragged == page || dragged.is_pinned() != page.is_pinned() {
                return false;
            }
            browser.tabs.reorder_page(&dragged, browser.tabs.page_position(&page));
            glib::idle_add_local_once(move || browser.overview().refresh(&browser));
            true
        }
    ));
    over.add_controller(drop);
    open.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        tab,
        move |_| {
            browser.select(&tab);
            browser.leave_overview();
        }
    ));
    let shut = clone!(
        #[weak]
        browser,
        #[weak]
        tab,
        move || {
            let overview = browser.overview();
            overview.closing.set(true);
            browser.close_page(tab.page());
            overview.closing.set(false);
        }
    );
    close.connect_clicked(clone!(
        #[strong]
        shut,
        move |_| shut()
    ));
    let middle = gtk::GestureClick::builder().button(gdk::BUTTON_MIDDLE).build();
    middle.connect_released(move |_, _, _, _| shut());
    over.add_controller(middle);
    over.upcast()
}

impl Browser {
    pub fn overview_open(&self) -> bool {
        self.shown().visible_child_name().is_some_and(|name| name == "overview")
    }

    /// Opens the overview of the tabs of this workspace, or closes it.
    pub fn toggle_overview(self: &Rc<Self>) {
        if self.overview_open() {
            return self.leave_overview();
        }
        self.clear_selection();
        let overview = self.overview();
        overview.search.set_text("");
        // The pages go off screen with the tab view, and come back with it.
        self.shown().set_visible_child_name("overview");
        overview.refresh(self);
        // The page in front as it is now, once WebKit has drawn it small: its card follows.
        if let Some(front) = self.current() {
            let this = Rc::downgrade(self);
            front.take_picture(move || {
                if let Some(this) = this.upgrade() {
                    // Later: this is called from inside WebKit.
                    glib::idle_add_local_once(move || this.overview().refresh(&this));
                }
            });
        }
        self.take_keyboard();
        overview.search.grab_focus();
    }

    /// Closes the overview: the pages are back.
    pub fn leave_overview(&self) {
        if !self.overview_open() {
            return;
        }
        self.shown().set_visible_child_name("pages");
        if let Some(this) = self.rc() {
            this.place_pages();
            this.settle_keyboard();
        }
    }

    /// A tab was added: it is for typing an address or for looking at, not for the overview.
    /// One that was closed from the overview leaves it open.
    pub fn overview_follows(&self, added: bool) {
        if added && !self.overview().closing.get() {
            self.leave_overview();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_made_smaller_by_a_whole_number() {
        // Six pixels by four, each row two bytes longer than its pixels, every pixel its own number.
        let row = 6 * 4 + 2;
        let mut pixels = vec![0u8; row * 4];
        for y in 0..4 {
            for x in 0..6 {
                pixels[y * row + x * 4..y * row + x * 4 + 4].fill((y * 10 + x) as u8);
            }
        }
        let (small, wide, high) = smaller(&pixels, 6, 4, row, 3);
        assert_eq!((wide, high), (3, 2));
        assert_eq!(small.chunks(4).map(|pixel| pixel[0]).collect::<Vec<u8>>(), [5, 7, 9, 25, 27, 29], "the average of four");
        // One that is small enough stays as it is, and nothing is read past the end of a short one.
        assert_eq!(smaller(&pixels, 6, 4, row, 480).1, 6);
        assert_eq!(smaller(&pixels[..10], 6, 4, row, 3).0.len(), 24);
        assert_eq!(smaller(&[], 0, 0, 0, 480), (vec![], 0, 0));
    }
}
