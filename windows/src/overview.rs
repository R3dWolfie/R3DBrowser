//! The tab overview: the tabs of the workspace on screen as a grid of cards, to pick one from. It
//! is shown in the place of the pages, which are windows of their own that nothing could be drawn
//! over; so a card shows its tab's icon and title, and not a picture of its page.
use crate::browser::Browser;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib, pango};
use std::cell::Cell;
use std::rc::Rc;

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
    }
}

/// What stands for a tab: its icon and title, and a button that closes it.
fn card(browser: &Rc<Browser>, tab: &Rc<Tab>) -> gtk::Widget {
    let page = tab.page();
    let icon = gtk::Image::builder().pixel_size(48).build();
    icon.set_from_gicon(&page.icon().unwrap_or_else(|| browser.tabs.default_icon()));
    let title = gtk::Label::builder().label(page.title()).wrap(true).wrap_mode(pango::WrapMode::WordChar).lines(2).ellipsize(pango::EllipsizeMode::End).justify(gtk::Justification::Center).max_width_chars(20).build();
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).valign(gtk::Align::Center).build();
    column.append(&icon);
    column.append(&title);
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
    let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close tab").halign(gtk::Align::End).valign(gtk::Align::Start).css_classes(["flat", "circular", "tab-close"]).build();
    let over = gtk::Overlay::builder().child(&open).build();
    over.add_overlay(&close);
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
