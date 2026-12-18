//! The address bar. Idle, it shows where the page is and whether the connection is safe; in use,
//! it completes sites, and lists pages, open tabs and past searches that fit what is typed.
use crate::browser::{self, Browser};
use crate::history::{self, Completion, Page};
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Rows of each kind in the list.
const TOP_SITES: usize = 8;
const PAGES: usize = 8;
const SEARCHES: usize = 4;
/// The list is at least this wide where the window allows, and keeps this far from its edges.
const MIN_WIDTH: i32 = 520;
const MARGIN: i32 = 8;

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Security {
    /// Nothing is loaded.
    #[default]
    Blank,
    Secure,
    Insecure,
    /// Encrypted, but with a certificate the user accepted although it could not be verified.
    Untrusted,
    /// An encrypted address with no page from it yet: loading, asleep, or failed.
    Unknown,
    /// A file, or a page of the browser's own.
    Local,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Item {
    Heading(&'static str),
    /// Go to the address that was typed or completed.
    Visit { url: String, title: String },
    Search { query: String, past: bool },
    Page(Page),
}

pub struct UrlBar {
    pub entry: gtk::Entry,
    /// The list of suggestions. Part of the window, not a window of its own, so that it needs no
    /// compositor to look right and never takes the focus from the bar.
    panel: gtk::Box,
    list: gtk::ListBox,
    browser: RefCell<Weak<Browser>>,
    /// Set while the text is changed by code rather than by typing.
    updating: Cell<bool>,
    /// The bar holds text the user typed and has not submitted.
    typed: Cell<bool>,
    /// What the user typed: the text without a completion or the address of a chosen row.
    input: RefCell<String>,
    /// A keystroke has not been answered yet.
    stale: Cell<bool>,
    focused: Cell<bool>,
    /// The address of the page in this tab.
    uri: RefCell<String>,
    security: Cell<Security>,
    /// The address is shown without its scheme and partly dimmed.
    dimmed: Cell<bool>,
    completion: RefCell<Option<Completion>>,
    /// The last answer from history, shown filtered until the next one arrives.
    found: RefCell<Vec<Page>>,
    items: RefCell<Vec<Item>>,
}

impl UrlBar {
    pub fn new() -> Rc<Self> {
        let entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Search or enter address")
            .input_purpose(gtk::InputPurpose::Url)
            .css_classes(["address"])
            .build();
        entry.set_icon_from_icon_name(gtk::EntryIconPosition::Primary, Some("system-search-symbolic"));
        let list = gtk::ListBox::builder().css_classes(["suggestions"]).hexpand(true).build();
        let panel = gtk::Box::builder().css_classes(["suggestions"]).can_focus(false).visible(false).build();
        panel.append(&list);
        Rc::new(Self {
            entry,
            panel,
            list,
            browser: RefCell::default(),
            updating: Cell::default(),
            typed: Cell::default(),
            input: RefCell::default(),
            stale: Cell::default(),
            focused: Cell::default(),
            uri: RefCell::default(),
            security: Cell::default(),
            dimmed: Cell::default(),
            completion: RefCell::default(),
            found: RefCell::default(),
            items: RefCell::default(),
        })
    }

    /// Puts the list in `layer`, which covers the window, right under the bar.
    pub fn attach(&self, layer: &gtk::Overlay) {
        layer.add_overlay(&self.panel);
        layer.connect_get_child_position(clone!(
            #[weak(rename_to = entry)]
            self.entry,
            #[weak(rename_to = panel)]
            self.panel,
            #[upgrade_or]
            None,
            move |layer, widget| {
                if *widget != panel {
                    return None;
                }
                let bar = entry.compute_bounds(layer)?;
                // As wide as the bar, but in a narrow window the bar is too small to read a list in.
                let room = layer.width() - 2 * MARGIN;
                let width = (bar.width() as i32).max(MIN_WIDTH.min(room));
                let x = (bar.x() as i32 - (width - bar.width() as i32) / 2).clamp(MARGIN, (MARGIN + room - width).max(MARGIN));
                let y = (bar.y() + bar.height()) as i32 + 4;
                let (_, height, _, _) = widget.measure(gtk::Orientation::Vertical, width);
                Some(gdk::Rectangle::new(x, y, width, height.min(layer.height() - y - MARGIN).max(1)))
            }
        ));
    }

    fn browser(&self) -> Option<Rc<Browser>> {
        self.browser.borrow().upgrade()
    }

    pub fn connect(self: &Rc<Self>, browser: &Rc<Browser>) {
        self.browser.replace(Rc::downgrade(browser));
        let entry = &self.entry;
        entry.connect_changed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if this.updating.get() {
                    return;
                }
                this.typed.set(true);
                this.set_icons();
                // Replacing a selection arrives as two changes; answer once, and before the next frame.
                if !this.stale.replace(true) {
                    glib::idle_add_local_full(glib::Priority::DEFAULT, move || {
                        this.answer();
                        glib::ControlFlow::Break
                    });
                }
            }
        ));
        // Losing the selection moves the cursor to its other end; see `reselect`.
        entry.connect_cursor_position_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                if this.completing() && !this.updating.get() && this.entry.selection_bounds().is_none() {
                    glib::idle_add_local_full(glib::Priority::DEFAULT, move || {
                        this.reselect();
                        glib::ControlFlow::Break
                    });
                }
            }
        ));
        entry.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.activate(false)
        ));
        entry.connect_icon_press(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, icon| {
                let Some(browser) = this.browser() else { return };
                if icon == gtk::EntryIconPosition::Secondary {
                    browser.toggle_bookmark();
                } else {
                    this.identity(&browser);
                }
            }
        ));
        self.list.connect_row_activated(clone!(
            #[weak(rename_to = this)]
            self,
            move |list, row| {
                let item = this.items.borrow().get(row.index() as usize).cloned();
                let held = list.display().default_seat().and_then(|s| s.keyboard()).map(|k| k.modifier_state());
                let new_tab = held.is_some_and(|m| m.contains(gdk::ModifierType::CONTROL_MASK));
                if let (Some(item), Some(browser)) = (item, this.browser()) {
                    this.open(&browser, item, new_tab);
                }
            }
        ));

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| this.key(key, modifiers)
        ));
        entry.add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.enter()
        ));
        focus.connect_leave(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.leave()
        ));
        entry.add_controller(focus);

        // A click selects the whole address and opens the list, as Ctrl+L does. The entry's own
        // handling of the click places the cursor, so this waits until it is done.
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _, x, _| {
                let icons = [gtk::EntryIconPosition::Primary, gtk::EntryIconPosition::Secondary];
                if icons.iter().any(|&i| {
                    let area = this.entry.icon_area(i);
                    area.width() > 0 && x >= area.x() as f64 && x < (area.x() + area.width()) as f64
                }) {
                    return;
                }
                this.accept();
                let first = !this.focused.get();
                glib::idle_add_local_once(move || {
                    if !this.focused.get() {
                        return;
                    }
                    if first && !this.typed.get() {
                        this.entry.select_region(0, -1);
                    }
                    if !this.panel.is_visible() {
                        this.fill();
                    }
                });
            }
        ));
        entry.add_controller(click);
    }

    // ---- What the bar shows ----

    /// Shows the page of the current tab, unless the user is typing.
    pub fn show(&self, uri: &str, security: Security, bookmarked: bool) {
        self.uri.replace(uri.into());
        self.security.set(security);
        self.set_icons();
        let star = (!uri.is_empty()).then_some(if bookmarked { "starred-symbolic" } else { "non-starred-symbolic" });
        let tip = if bookmarked { "Remove bookmark" } else { "Bookmark this page" };
        self.set_icon(gtk::EntryIconPosition::Secondary, star, Some(tip));
        if bookmarked {
            self.entry.add_css_class("bookmarked");
        } else {
            self.entry.remove_css_class("bookmarked");
        }
        if !self.typed.get() {
            self.show_address();
        }
    }

    fn set_icons(&self) {
        let security = if self.typed.get() { Security::Blank } else { self.security.get() };
        let (icon, tip) = match security {
            Security::Blank => ("system-search-symbolic", None),
            Security::Secure => ("channel-secure-symbolic", Some("Connection secure")),
            Security::Insecure => ("channel-insecure-symbolic", Some("Not secure")),
            Security::Untrusted => ("dialog-warning-symbolic", Some("Not secure: the certificate is not trusted")),
            Security::Unknown => ("web-browser-symbolic", Some("Not connected")),
            Security::Local => ("folder-symbolic", Some("A page on this computer")),
        };
        self.set_icon(gtk::EntryIconPosition::Primary, Some(icon), tip);
        self.entry.set_icon_activatable(gtk::EntryIconPosition::Primary, security != Security::Blank);
        if matches!(security, Security::Insecure | Security::Untrusted) {
            self.entry.add_css_class("insecure");
        } else {
            self.entry.remove_css_class("insecure");
        }
    }

    /// Only acts on a change: this runs many times while a page loads.
    fn set_icon(&self, place: gtk::EntryIconPosition, icon: Option<&str>, tip: Option<&str>) {
        if self.entry.icon_name(place).as_deref() != icon {
            self.entry.set_icon_from_icon_name(place, icon);
            self.entry.set_icon_tooltip_text(place, tip);
        }
    }

    fn set_text(&self, text: &str) {
        if self.entry.text() != text {
            self.updating.set(true);
            self.entry.set_text(text);
            self.updating.set(false);
        }
    }

    /// The whole address while the bar has the focus; otherwise without its scheme, with
    /// everything but the host dimmed.
    fn show_address(&self) {
        let uri = self.uri.borrow();
        let dimmed = pango::AttrList::new();
        let (text, host) = history::shown(&uri);
        let wanted = if self.focused.get() { uri.as_str() } else { text.as_str() };
        if self.entry.text() == wanted && self.dimmed.get() != self.focused.get() {
            return;
        }
        self.dimmed.set(!self.focused.get());
        if self.focused.get() {
            self.set_text(&uri);
        } else {
            for (start, end) in [(0, host.start), (host.end, text.len())] {
                let mut dim = pango::AttrInt::new_foreground_alpha(u16::MAX / 5 * 3);
                dim.set_start_index(start as u32);
                dim.set_end_index(end as u32);
                dimmed.insert(dim);
            }
            self.set_text(&text);
            self.entry.set_position(0);
        }
        self.entry.set_attributes(&dimmed);
    }

    fn undim(&self) {
        if self.dimmed.replace(false) {
            self.entry.set_attributes(&pango::AttrList::new());
        }
    }

    /// Puts back what the user typed, after the address of a row in the list was shown instead.
    fn restore_input(&self) {
        self.completion.replace(None);
        if self.input.borrow().is_empty() {
            self.typed.set(false);
            self.set_icons();
            self.show_address();
            self.entry.select_region(0, -1);
        } else {
            self.set_text(&self.input.borrow());
            self.entry.set_position(-1);
        }
    }

    /// Forgets what was typed and shows the page again.
    pub fn reset(&self) {
        self.panel.set_visible(false);
        self.typed.set(false);
        self.input.replace(String::new());
        self.completion.replace(None);
        self.found.borrow_mut().clear();
        self.set_icons();
        self.show_address();
    }

    /// Ctrl+L: takes the focus with the address selected and the list open.
    pub fn focus(self: &Rc<Self>) {
        self.entry.grab_focus();
        self.enter();
        self.entry.select_region(0, -1);
        self.fill();
    }

    fn enter(&self) {
        if !self.focused.replace(true) && !self.typed.get() {
            self.show_address();
            self.entry.select_region(0, -1);
        }
    }

    fn leave(&self) {
        self.focused.set(false);
        self.panel.set_visible(false);
        if !self.typed.get() {
            self.show_address();
        }
    }

    // ---- Typing ----

    /// Answers the latest keystroke: completes the site and fills the list.
    fn answer(self: &Rc<Self>) {
        if !self.stale.replace(false) {
            return;
        }
        let Some(browser) = self.browser() else { return };
        let text = self.entry.text().to_string();
        let old = self.input.replace(text.clone());
        // Only complete while the text grows, or Backspace could never remove a completion.
        let typing = text.len() > old.len() && self.entry.position() == text.chars().count() as i32;
        let completion = if typing { browser.app.places.complete(&text) } else { None };
        if let Some(completion) = &completion {
            self.set_text(&completion.text);
            self.entry.select_region(text.chars().count() as i32, -1);
        }
        self.completion.replace(completion);
        self.undim();
        self.fill();
    }

    /// The bar shows a completion that the user has neither taken nor typed over.
    fn completing(&self) -> bool {
        self.completion.borrow().as_ref().is_some_and(|c| self.entry.text() == c.text)
    }

    /// Selects the completed part again. On X11 it can lose its selection a moment after getting
    /// it: giving up the selection before, as the user typed over it, is reported late and taken
    /// to be about this one. Typing on would then add to the completion, not replace it.
    fn reselect(&self) {
        if self.completing() && self.entry.selection_bounds().is_none() {
            self.entry.select_region(self.input.borrow().chars().count() as i32, -1);
        }
    }

    /// Makes a completion the user moved into theirs, as if they had typed it.
    fn accept(self: &Rc<Self>) {
        if self.completing() {
            self.input.replace(self.entry.text().into());
            self.completion.replace(None);
            self.fill();
        }
    }

    /// Fills the list for what is typed, at once from what is at hand, then again when history
    /// has been searched.
    fn fill(self: &Rc<Self>) {
        let Some(browser) = self.browser() else { return };
        self.build(&browser);
        let input = self.input.borrow().clone();
        let tokens = history::tokens(&input);
        if tokens.is_empty() {
            return;
        }
        let places = browser.app.places.clone();
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = places.read_latest(move |db| history::search(db, &tokens, history::now())).await;
            let (Some(found), Some(this)) = (found, this.upgrade()) else { return };
            if *this.input.borrow() == input
                && let Some(browser) = this.browser()
            {
                this.found.replace(found);
                this.build(&browser);
            }
        });
    }

    /// What Enter does with `text`.
    fn first(&self, text: &str) -> Option<Item> {
        if let Some(completion) = &*self.completion.borrow() {
            return Some(Item::Visit { url: completion.url.clone(), title: completion.title.clone() });
        }
        let text = text.trim();
        Some(match browser::address(text) {
            Some(url) => Item::Visit { url, title: String::new() },
            None if text.is_empty() => return None,
            None => Item::Search { query: text.into(), past: false },
        })
    }

    fn build(self: &Rc<Self>, browser: &Rc<Browser>) {
        let app = &browser.app;
        let input = self.input.borrow().clone();
        let tokens = history::tokens(&input);
        let here = history::key(&self.uri.borrow());
        let windows = app.windows.borrow().clone();
        let open: Vec<Page> = windows
            .iter()
            .filter(|w| w.private == browser.private)
            .flat_map(|w| w.open_pages())
            .filter(|(uri, _)| !uri.is_empty() && history::key(uri) != here)
            .map(|(url, title)| Page { url, title, score: 0.0, bookmarked: false, open: true })
            .collect();
        let is_open = |url: &str| open.iter().any(|p| history::key(&p.url) == history::key(url));

        let mut items = vec![];
        if tokens.is_empty() {
            for tile in app.places.tiles(&app.store, TOP_SITES) {
                let open = is_open(&tile.url);
                items.push(Item::Page(Page { url: tile.url, title: tile.title, score: 0.0, bookmarked: false, open }));
            }
        } else {
            let mut first = self.first(&input);
            let mut pages: Vec<Page> = self.found.borrow().iter().filter(|p| p.matches(&tokens)).cloned().collect();
            pages.extend(open.iter().filter(|p| p.matches(&tokens)).cloned());
            let mut pages = history::rank(&tokens, pages, PAGES + 1);
            // The first row already stands for the page it goes to.
            if let Some(Item::Visit { url, title }) = &mut first
                && let Some(same) = pages.iter().position(|p| history::key(&p.url) == history::key(url))
            {
                let same = pages.remove(same);
                if title.is_empty() {
                    *title = same.title;
                }
            }
            // Going to a page that is open means going to its tab.
            if let Some(Item::Visit { url, title }) = &first
                && is_open(url)
            {
                let bookmarked = app.store.is_bookmarked(url);
                first = Some(Item::Page(Page { url: url.clone(), title: title.clone(), score: 0.0, bookmarked, open: true }));
            }
            pages.truncate(PAGES);
            // A completed site must not put searching for the same letters out of reach.
            let also_search = self.completion.borrow().is_some() && browser::address(&input).is_none();
            items.extend(first);
            if also_search {
                items.push(Item::Search { query: input.trim().into(), past: false });
            }
            items.extend(pages.into_iter().map(|mut p| {
                p.open = is_open(&p.url);
                Item::Page(p)
            }));
        }
        let searching = items.iter().find_map(|i| match i {
            Item::Search { query, .. } => Some(query.to_lowercase()),
            _ => None,
        });
        let mut searches = app.store.searches(input.trim(), SEARCHES + 1).unwrap_or_default();
        searches.retain(|s| Some(s.to_lowercase()) != searching);
        searches.truncate(if tokens.is_empty() { SEARCHES } else { SEARCHES - 1 });
        if tokens.is_empty() && !searches.is_empty() {
            items.push(Item::Heading("Recent Searches"));
        }
        items.extend(searches.into_iter().map(|query| Item::Search { query, past: true }));

        // Keep the user's place if the row they chose is still there.
        let chosen = self.list.selected_row().and_then(|r| self.items.borrow().get(r.index() as usize).cloned());
        let select = match chosen.and_then(|c| items.iter().position(|i| *i == c)) {
            Some(at) if at > 0 => Some(at),
            _ if !tokens.is_empty() => Some(0),
            _ => None,
        };
        self.list.remove_all();
        for (at, item) in items.iter().enumerate() {
            self.list.append(&self.row(browser, at, item, &tokens));
        }
        self.items.replace(items);
        match select.and_then(|at| self.list.row_at_index(at as i32)) {
            Some(row) => self.list.select_row(Some(&row)),
            None => self.list.unselect_all(),
        }
        self.panel.set_visible(!self.items.borrow().is_empty());
        self.panel.queue_resize();
    }

    fn row(self: &Rc<Self>, browser: &Rc<Browser>, at: usize, item: &Item, tokens: &[String]) -> gtk::ListBoxRow {
        let label = |markup: &str, class: &str| {
            gtk::Label::builder()
                .label(markup)
                .use_markup(true)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .css_classes([class])
                .build()
        };
        let symbol = |name: &str| gtk::Image::builder().icon_name(name).pixel_size(16).css_classes(["symbol"]).build();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let (mut removable, mut open, mut bookmarked) = (false, false, false);
        match item {
            Item::Heading(text) => {
                line.append(&label(text, "section"));
                return gtk::ListBoxRow::builder().child(&line).activatable(false).selectable(false).css_classes(["section"]).build();
            }
            Item::Search { query, past } => {
                line.append(&symbol(if *past { "document-open-recent-symbolic" } else { "system-search-symbolic" }));
                line.append(&label(&emphasise(query, if *past { tokens } else { &[] }), "name"));
                if !past {
                    let engine = engine(&browser.app.settings.borrow());
                    line.append(&label(&glib::markup_escape_text(&format!("Search with {engine}")), "hint"));
                }
                removable = *past;
            }
            Item::Visit { url, title } => {
                line.append(&browser.app.icons.widget(url, 16));
                let address = emphasise(&history::tidy(url), tokens);
                if title.is_empty() {
                    line.append(&label(&address, "name"));
                    line.append(&label("Visit", "hint"));
                } else {
                    line.append(&label(&emphasise(title, tokens), "name"));
                    line.append(&label("·", "dot"));
                    line.append(&label(&address, "address"));
                }
            }
            Item::Page(page) => {
                line.append(&browser.app.icons.widget(&page.url, 16));
                let address = history::tidy(&page.url);
                let title = if page.title.is_empty() { &address } else { &page.title };
                line.append(&label(&emphasise(title, tokens), "name"));
                if !page.title.is_empty() {
                    line.append(&label("·", "dot"));
                    line.append(&label(&emphasise(&address, tokens), "address"));
                }
                (removable, open, bookmarked) = (true, page.open, page.bookmarked);
            }
        }
        // The last text takes the room left over, which keeps what follows at the row's end.
        if let Some(last) = line.last_child() {
            last.set_hexpand(true);
        }
        if bookmarked {
            let star = symbol("starred-symbolic");
            star.set_tooltip_text(Some("Bookmarked"));
            line.append(&star);
        }
        if open {
            line.append(&label("Switch to Tab", "pill"));
        }
        if removable {
            let remove = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .tooltip_text("Remove from history")
                .valign(gtk::Align::Center)
                .focus_on_click(false)
                .css_classes(["flat", "circular", "remove"])
                .build();
            remove.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.remove(at)
            ));
            line.append(&remove);
        }
        gtk::ListBoxRow::builder().child(&line).build()
    }

    // ---- Keys ----

    fn key(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let other_tab = modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        match key {
            gdk::Key::Down | gdk::Key::Up => {
                self.answer();
                if self.panel.is_visible() {
                    self.step(if key == gdk::Key::Down { 1 } else { -1 });
                } else {
                    self.fill();
                }
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter if other_tab => self.activate(true),
            gdk::Key::Escape => {
                if self.panel.is_visible() {
                    self.panel.set_visible(false);
                    if self.typed.get() {
                        self.restore_input();
                    }
                } else {
                    self.reset();
                    if let Some(browser) = self.browser() {
                        browser.with_view(|v| {
                            v.grab_focus();
                        });
                    }
                }
            }
            gdk::Key::Delete | gdk::Key::KP_Delete => {
                // Delete edits the text unless the user has moved down into the list.
                let chosen = self.list.selected_row().map(|r| r.index() as usize).filter(|_| self.panel.is_visible());
                let in_list = chosen.is_some_and(|at| at > 0 || self.input.borrow().trim().is_empty());
                match chosen {
                    Some(at) if in_list || modifiers.contains(gdk::ModifierType::SHIFT_MASK) => self.remove(at),
                    _ => return glib::Propagation::Proceed,
                }
            }
            gdk::Key::Left | gdk::Key::Right | gdk::Key::Home | gdk::Key::End => {
                self.reselect();
                self.accept();
                return glib::Propagation::Proceed;
            }
            _ => {
                self.reselect();
                return glib::Propagation::Proceed;
            }
        }
        glib::Propagation::Stop
    }

    /// Moves through the list, putting each row's address in the bar. Past either end is the
    /// user's own text again.
    fn step(&self, by: i32) {
        let (at, text) = {
            let items = self.items.borrow();
            let count = items.len() as i32;
            let mut at = self.list.selected_row().map_or(if by > 0 { -1 } else { count }, |r| r.index());
            loop {
                at += by;
                if at < 0 || at >= count || !matches!(items[at as usize], Item::Heading(_)) {
                    break;
                }
            }
            match items.get(at.max(0) as usize).filter(|_| at >= 0) {
                Some(Item::Page(page)) => (at, Some(page.url.clone())),
                Some(Item::Search { query, .. }) => (at, Some(query.clone())),
                Some(_) => (at, None),
                None => (-1, None),
            }
        };
        self.list.select_row(self.list.row_at_index(at).filter(|_| at >= 0).as_ref());
        match text {
            // The first row while typing is the user's own text.
            Some(text) if at > 0 || self.input.borrow().is_empty() => {
                self.typed.set(true);
                self.set_icons();
                self.undim();
                self.set_text(&text);
                self.entry.set_position(-1);
            }
            _ if self.typed.get() => self.restore_input(),
            _ => {}
        }
    }

    fn activate(self: &Rc<Self>, new_tab: bool) {
        self.answer();
        let Some(browser) = self.browser() else { return };
        let chosen = self.list.selected_row().filter(|_| self.panel.is_visible());
        let chosen = chosen.and_then(|r| self.items.borrow().get(r.index() as usize).cloned());
        if let Some(item) = chosen.or_else(|| self.first(&self.entry.text())) {
            self.open(&browser, item, new_tab);
        }
    }

    fn open(&self, browser: &Rc<Browser>, item: Item, new_tab: bool) {
        let url = match item {
            Item::Heading(_) => return,
            Item::Visit { url, .. } => url,
            Item::Search { query, .. } => {
                if !browser.private {
                    let _ = browser.app.store.add_search(&query);
                }
                browser::search_uri(&query, &browser.app.settings.borrow().search)
            }
            Item::Page(page) => {
                if page.open && !new_tab && self.switch(browser, &page.url) {
                    return;
                }
                page.url
            }
        };
        self.reset();
        if new_tab { browser.open(&url, true) } else { browser.navigate(&url) }
    }

    /// Goes to the tab that already shows the page, in whichever window of this kind it is.
    fn switch(&self, browser: &Rc<Browser>, url: &str) -> bool {
        let windows = browser.app.windows.borrow().clone();
        let wanted = history::key(url);
        for window in windows.iter().filter(|w| w.private == browser.private) {
            let found = window.open_pages().into_iter().find(|(uri, _)| !uri.is_empty() && history::key(uri) == wanted);
            if let Some((uri, _)) = found {
                self.reset();
                // The blank tab the user typed in has served its purpose.
                let blank = browser.blank_tab();
                if window.switch_to(&uri) {
                    if let Some(blank) = blank {
                        browser.close_page(&blank);
                    }
                    return true;
                }
            }
        }
        false
    }

    fn remove(self: &Rc<Self>, at: usize) {
        let (Some(item), Some(browser)) = (self.items.borrow().get(at).cloned(), self.browser()) else { return };
        let app = &browser.app;
        match item {
            Item::Page(page) => {
                let _ = app.store.delete_visit(&page.url);
                // With nothing typed the row is a shortcut, which would only come back otherwise.
                if self.input.borrow().trim().is_empty() {
                    let _ = app.store.hide_tile(&page.url);
                }
                self.found.borrow_mut().retain(|p| p.url != page.url);
                app.places.reload();
            }
            Item::Search { query, past: true } => {
                let _ = app.store.delete_search(&query);
            }
            _ => return,
        }
        self.list.unselect_all();
        if self.typed.get() {
            self.restore_input();
        }
        self.build(&browser);
    }

    // ---- The lock ----

    /// A small window about the page: its connection, and ad blocking for its site.
    fn identity(self: &Rc<Self>, browser: &Rc<Browser>) {
        let uri = self.uri.borrow().clone();
        let host = browser::host(&uri);
        let (icon, title, detail) = match self.security.get() {
            Security::Blank => return,
            Security::Secure => {
                ("channel-secure-symbolic", "Connection Secure", "What you send to this site cannot be read by others.")
            }
            Security::Insecure => (
                "channel-insecure-symbolic",
                "Connection Not Secure",
                "Others on the network can read or change what you send to this site. Do not enter passwords here.",
            ),
            Security::Untrusted => (
                "dialog-warning-symbolic",
                "Certificate Not Trusted",
                "The connection is encrypted, but this site could not prove who it is. You chose to continue.",
            ),
            Security::Unknown => ("web-browser-symbolic", "Not Connected", "Nothing has been loaded from this site yet."),
            Security::Local => ("folder-symbolic", "Local Page", "This page is stored on your computer."),
        };
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["identity"]).build();
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        top.append(&gtk::Image::builder().icon_name(icon).pixel_size(24).build());
        let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
        names.append(&gtk::Label::builder().label(title).xalign(0.0).css_classes(["heading"]).build());
        if !host.is_empty() {
            let host = gtk::Label::builder().label(&host).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build();
            host.add_css_class("dim-label");
            names.append(&host);
        }
        top.append(&names);
        content.append(&top);
        content.append(&gtk::Label::builder().label(detail).xalign(0.0).wrap(true).max_width_chars(36).build());

        let popover = gtk::Popover::builder().child(&content).build();
        if !host.is_empty() {
            let everywhere = browser.app.settings.borrow().block_ads;
            let blocking = gtk::Switch::builder()
                .active(everywhere && !browser.ads_allowed(&host))
                .sensitive(everywhere)
                .valign(gtk::Align::Center)
                .build();
            let text = if everywhere { "Block ads on this site" } else { "Ad blocking is off in settings" };
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            line.append(&gtk::Label::builder().label(text).xalign(0.0).hexpand(true).build());
            line.append(&blocking);
            content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            content.append(&line);
            blocking.connect_active_notify(clone!(
                #[weak]
                browser,
                #[weak]
                popover,
                move |_| {
                    browser.toggle_blocking();
                    popover.popdown();
                }
            ));
        }
        if let Some(line) = crate::autoplay::site_row(browser, &uri, &popover) {
            content.append(&line);
        }
        if let Some(line) = crate::fingerprint::site_row(browser, &uri, &popover) {
            content.append(&line);
        }
        if let Some(line) = crate::dark::site_row(browser, &uri, &popover) {
            content.append(&line);
        }
        if self.security.get() == Security::Untrusted && !browser.private {
            let forget = gtk::Button::builder().label("Stop Trusting This Certificate").build();
            forget.connect_clicked(clone!(
                #[weak]
                browser,
                #[weak]
                popover,
                move |_| {
                    // WebKit keeps what it was told until it ends, so this holds from the next start.
                    match browser.app.store.set_certificate(&host, None) {
                        Ok(()) => browser.toast("The certificate will be questioned again after a restart"),
                        Err(e) => browser.toast(&format!("Could not forget the certificate: {e:#}")),
                    }
                    popover.popdown();
                }
            ));
            content.append(&forget);
        }
        popover.set_parent(&self.entry);
        popover.set_pointing_to(Some(&self.entry.icon_area(gtk::EntryIconPosition::Primary)));
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        popover.popup();
    }

    #[cfg(test)]
    pub fn security(&self) -> Security {
        self.security.get()
    }

    #[cfg(test)]
    pub fn items(&self) -> Vec<Item> {
        self.items.borrow().clone()
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.panel.is_visible()
    }

    #[cfg(test)]
    pub fn press(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) {
        let enter = [gdk::Key::Return, gdk::Key::KP_Enter].contains(&key);
        if self.key(key, modifiers) == glib::Propagation::Proceed && enter {
            self.activate(false);
        }
    }
}

/// The name of the search engine in use.
pub(crate) fn engine(settings: &crate::settings::Settings) -> String {
    let known = settings.engines().into_iter().find(|e| e.1 == settings.search);
    known.map_or_else(|| history::site(&settings.search).into(), |e| e.0)
}

/// Pango markup of `text` with every typed word in bold.
fn emphasise(text: &str, tokens: &[String]) -> String {
    // ASCII lower case keeps every byte where it was, so places found in it are places in `text`.
    let lower = text.to_ascii_lowercase();
    let mut bold = vec![false; text.len()];
    for token in tokens.iter().filter(|t| !t.is_empty()) {
        for (at, found) in lower.match_indices(token.as_str()) {
            bold[at..at + found.len()].fill(true);
        }
    }
    let mut markup = String::new();
    let mut start = 0;
    while start < text.len() {
        let end = (start..text.len()).find(|&i| bold[i] != bold[start]).unwrap_or(text.len());
        let piece = glib::markup_escape_text(&text[start..end]);
        markup += &if bold[start] { format!("<b>{piece}</b>") } else { piece.to_string() };
        start = end;
    }
    markup
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::history_view;
    use crate::settings::Scheme;
    use crate::store::{Bookmark, Store, Visit};
    use adw::prelude::*;
    use gtk::gio;
    use std::time::Duration;
    use webkit6::prelude::*;

    #[test]
    fn typed_words_are_emphasised_and_markup_is_escaped() {
        let tokens = history::tokens("RUST b&");
        assert_eq!(emphasise("Rust <b&w> trust", &tokens), "<b>Rust</b> &lt;<b>b&amp;</b>w&gt; t<b>rust</b>");
        assert_eq!(emphasise("Überrust", &history::tokens("ü rust")), "Über<b>rust</b>");
        assert_eq!(emphasise("plain", &[]), "plain");
        let named = |search: &str| engine(&crate::settings::Settings { search: search.into(), ..Default::default() });
        assert_eq!(named("https://duckduckgo.com/?q=%s"), "DuckDuckGo");
        assert_eq!(named("https://www.searx.example/search?q=%s"), "searx.example");
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    async fn settle() {
        glib::timeout_future(Duration::from_millis(250)).await;
    }

    /// With SHOTS=directory, saves a picture of the screen there, to look at.
    async fn shot(name: &str) {
        let Ok(dir) = std::env::var("SHOTS") else { return };
        glib::timeout_future(Duration::from_millis(600)).await;
        let size = std::env::var("SCREEN").unwrap_or("1280x900x24".into());
        let size = size.rsplit_once('x').unwrap().0.to_string();
        let display = std::env::var("DISPLAY").unwrap();
        let args = ["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", &size, "-i", &display, "-frames:v", "1"];
        let _ = std::process::Command::new("ffmpeg").args(args).arg(format!("{dir}/{name}.png")).status();
    }

    fn type_text(bar: &UrlBar, text: &str) {
        bar.entry.set_text(text);
        bar.entry.set_position(-1);
    }

    fn widgets(root: &gtk::Widget, class: &str, found: &mut Vec<gtk::Widget>) {
        if root.has_css_class(class) {
            found.push(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            widgets(&widget, class, found);
            child = widget.next_sibling();
        }
    }

    fn count(browser: &Browser, class: &str) -> usize {
        let mut found = vec![];
        widgets(browser.window.upcast_ref(), class, &mut found);
        found.iter().filter(|w| w.is_mapped()).count()
    }

    fn pages(bar: &UrlBar) -> Vec<String> {
        let pages = bar.items().into_iter().filter_map(|i| match i {
            Item::Page(page) => Some(format!("{}{}", history::tidy(&page.url), if page.open { " (open)" } else { "" })),
            _ => None,
        });
        pages.collect()
    }

    const NONE: gdk::ModifierType = gdk::ModifierType::empty();

    /// Needs a display, so it only runs on request: see README.md.
    #[gtk::test]
    #[ignore]
    fn address_bar_and_new_tab_page() {
        let data = tempfile::tempdir().unwrap();
        adw::init().unwrap();
        // Its own name: the other test's application may still be registered in this process.
        let flags = gio::ApplicationFlags::NON_UNIQUE;
        let gtk_app = adw::Application::builder().application_id("com.r3dwolfie.r3dbrowser.test.urlbar").flags(flags).build();
        gtk_app.register(gio::Cancellable::NONE).unwrap();

        let server = soup::Server::builder().build();
        server.add_handler(None, |_, message, path, _| {
            message.set_status(200, None);
            if path == "/favicon.ico" {
                message.set_response(Some("image/png"), soup::MemoryUse::Static, include_bytes!("../data/logo.png"));
            } else {
                let page = format!("<!doctype html><title>Page {path}</title><h1>{path}</h1>");
                message.set_response(Some("text/html"), soup::MemoryUse::Copy, page.as_bytes());
            }
        });
        server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
        let base = format!("http://127.0.0.1:{}", server.uris()[0].port());

        // A used profile: imported history has no icons, as after moving from another browser.
        let now = history::now();
        let visit = |url: &str, title: &str, visits, days: i64| Visit { url: url.into(), title: title.into(), visits, last: now - days * 86400 - 3600 };
        let mark = |url: &str, title: &str| Bookmark { url: url.into(), title: title.into() };
        let mut store = Store::open(&data.path().join("browser.db")).unwrap();
        store
            .import_history(&[
                visit("https://www.youtube.com/", "YouTube", 90, 0),
                visit("https://www.youtube.com/watch?v=dQw4w9WgXcQ", "Rick Astley - Never Gonna Give You Up - YouTube", 4, 2),
                visit("https://github.com/", "GitHub", 60, 0),
                visit("https://github.com/rust-lang/rust", "rust-lang/rust: Empowering everyone to build reliable and efficient software.", 12, 1),
                visit("https://github.com/gtk-rs/gtk4-rs", "gtk-rs/gtk4-rs: Rust bindings of GTK 4", 7, 3),
                visit("https://en.wikipedia.org/wiki/Main_Page", "Wikipedia, the free encyclopedia", 30, 1),
                visit("https://en.wikipedia.org/wiki/Rust_(programming_language)", "Rust (programming language) - Wikipedia", 3, 9),
                visit("https://www.reddit.com/", "Reddit - The heart of the internet", 25, 0),
                visit("https://news.ycombinator.com/", "Hacker News", 22, 0),
                visit("https://doc.rust-lang.org/book/", "The Rust Programming Language", 18, 2),
                visit("https://www.rust-lang.org/", "Rust Programming Language", 9, 5),
                visit("https://mail.proton.me/u/0/inbox", "Inbox | Proton Mail", 40, 0),
                visit("https://docs.gtk.org/gtk4/", "Gtk – 4.0", 14, 4),
                visit("https://archlinux.org/", "Arch Linux", 11, 6),
                visit("https://wiki.archlinux.org/title/Xorg", "Xorg - ArchWiki", 5, 20),
                visit("https://stackoverflow.com/questions/tagged/rust", "Newest 'rust' Questions - Stack Overflow", 8, 12),
                visit("https://crates.io/", "crates.io: Rust Package Registry", 16, 3),
                visit("https://www.openstreetmap.org/", "OpenStreetMap", 6, 30),
                visit("https://yonder.example/once", "Visited once", 1, 0),
            ])
            .unwrap();
        store.import_bookmarks(&[mark("https://doc.rust-lang.org/book/", "The Rust Programming Language"), mark("https://archlinux.org/", "Arch Linux")]).unwrap();
        for query in ["webkitgtk favicon database", "rust borrow checker", "weather tomorrow"] {
            store.add_search(query).unwrap();
        }
        drop(store);

        glib::MainContext::default().block_on(async {
            let dir = data.path().to_path_buf();
            let app = App::new(&gtk_app, &dir);
            app.change(|s| s.search = format!("{base}/search?q=%s"));
            let browser = app.front();
            let (width, height) = (std::env::var("WIDTH").map_or(1280, |w| w.parse().unwrap()), 900);
            browser.window.set_default_size(width, height);
            browser.window.present();
            let bar = browser.urlbar().clone();
            until("the first tab", || !browser.open_pages().is_empty()).await;
            until("the most used sites", || !app.places.tiles(&app.store, 1).is_empty()).await;
            settle().await;

            // The new tab page: no web process, the most used sites, a place to add one, bookmarks.
            assert!(browser.current_view().is_none(), "a blank tab must not start a web process");
            assert_eq!(count(&browser, "tile"), 16);
            assert_eq!(count(&browser, "chip"), 2);
            let top: Vec<_> = app.places.tiles(&app.store, 3).into_iter().map(|t| t.url).collect();
            assert_eq!(top, ["https://www.youtube.com/", "https://github.com/", "https://mail.proton.me/u/0/inbox"]);
            shot("1-new-tab").await;
            app.store.pin(None, "https://example.org/", "My Own").unwrap();
            app.store.hide_tile("https://github.com/").unwrap();
            let tiles: Vec<_> = app.places.tiles(&app.store, 3).into_iter().map(|t| t.title).collect();
            assert_eq!(tiles, ["My Own", "YouTube", "Inbox | Proton Mail"]);

            // Ctrl+L opens the list before anything is typed: shortcuts, then past searches.
            browser.focus_address();
            settle().await;
            assert!(bar.is_open());
            let items = bar.items();
            assert_eq!(pages(&bar).len(), 8);
            assert_eq!(pages(&bar)[..2], ["example.org", "youtube.com"]);
            assert_eq!(items[8], Item::Heading("Recent Searches"));
            assert_eq!(items[9], Item::Search { query: "weather tomorrow".into(), past: true });
            shot("2-focused").await;

            // Typing completes the site, with the added part selected so that typing on replaces it.
            type_text(&bar, "you");
            until("completion", || bar.entry.text() == "youtube.com/").await;
            assert_eq!(bar.entry.selection_bounds(), Some((3, 12)));
            assert_eq!(bar.items()[0], Item::Visit { url: "https://www.youtube.com/".into(), title: "YouTube".into() });
            until("history", || pages(&bar) == ["youtube.com/watch?v=dQw4w9WgXcQ"]).await;
            shot("3-completion").await;
            // Backspace takes the completion away and it does not come straight back.
            bar.entry.delete_text(3, -1);
            settle().await;
            assert_eq!(bar.entry.text(), "you");
            assert_eq!(bar.items()[0], Item::Search { query: "you".into(), past: false });
            type_text(&bar, "yon");
            settle().await;
            assert_eq!(bar.entry.text(), "yon", "a site visited once is not completed");

            type_text(&bar, "rust");
            until("history", || pages(&bar).len() == 6).await;
            let items = bar.items();
            assert!(matches!(&items[0], Item::Visit { url, .. } if url == "https://www.rust-lang.org/"), "the site typed comes first");
            assert_eq!(items[1], Item::Search { query: "rust".into(), past: false });
            assert_eq!(pages(&bar)[0], "doc.rust-lang.org/book", "then the most used, bookmarks ahead");
            assert_eq!(items[8], Item::Search { query: "rust borrow checker".into(), past: true });
            shot("4-typing").await;

            // Down puts the row's address in the bar; Escape closes the list and gives the text back.
            bar.press(gdk::Key::Down, NONE);
            assert_eq!(bar.entry.text(), "rust");
            bar.press(gdk::Key::Down, NONE);
            assert_eq!(bar.entry.text(), "https://doc.rust-lang.org/book/");
            bar.press(gdk::Key::Escape, NONE);
            assert!(!bar.is_open());
            assert_eq!(bar.entry.text(), "rust");

            // A page that is open is switched to, and the blank tab is not left behind.
            type_text(&bar, &format!("{base}/one"));
            settle().await;
            bar.press(gdk::Key::Return, NONE);
            let view = browser.current_view().expect("Enter loads the address");
            until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "Page /one")).await;
            let titles = || history::list(&app.store.db, "/one", 0, 9).unwrap().into_iter().map(|v| v.title).collect::<Vec<_>>();
            until("history to have the page's title", || titles() == ["Page /one"]).await;
            assert_eq!(bar.entry.icon_name(gtk::EntryIconPosition::Primary).unwrap(), "channel-insecure-symbolic");
            assert_eq!(bar.entry.icon_name(gtk::EntryIconPosition::Secondary).unwrap(), "non-starred-symbolic");
            browser.toggle_bookmark();
            assert_eq!(bar.entry.icon_name(gtk::EntryIconPosition::Secondary).unwrap(), "starred-symbolic");
            browser.new_tab();
            settle().await;
            assert_eq!(browser.open_pages().len(), 2);
            type_text(&bar, "page one");
            let address = history::tidy(&format!("{base}/one"));
            until("the open tab", || pages(&bar) == [format!("{address} (open)")]).await;
            shot("5-switch-to-tab").await;
            bar.press(gdk::Key::Down, NONE);
            bar.press(gdk::Key::Return, NONE);
            settle().await;
            assert_eq!(browser.open_pages(), [(format!("{base}/one"), "Page /one".to_string())]);
            assert_eq!(browser.current_view(), Some(view.clone()), "the page was not loaded again");

            // Idle, the bar shows the address without its scheme; with the focus, all of it.
            view.grab_focus();
            settle().await;
            assert_eq!(bar.entry.text(), address);
            shot("6-idle").await;
            browser.focus_address();
            assert_eq!(bar.entry.text(), format!("{base}/one"));
            assert_eq!(bar.entry.selection_bounds(), Some((0, base.len() as i32 + 4)));

            // Words are searched for and remembered; Alt+Enter uses a new tab.
            type_text(&bar, "gtk list box");
            settle().await;
            assert_eq!(bar.items()[0], Item::Search { query: "gtk list box".into(), past: false });
            bar.press(gdk::Key::Return, gdk::ModifierType::ALT_MASK);
            until("the search in a new tab", || browser.open_pages().len() == 2).await;
            let results = browser.current_view().unwrap();
            until("the results", || !results.is_loading() && results.uri().is_some()).await;
            assert_eq!(results.uri().unwrap(), format!("{base}/search?q=gtk%20list%20box"));
            assert_eq!(app.store.searches("", 1).unwrap(), ["gtk list box"]);

            // Delete forgets the chosen row.
            let shown = |text: &str| history::list(&app.store.db, text, 0, 9).unwrap().len();
            until("history to be written", || shown("search?q") == 1).await;
            browser.focus_address();
            type_text(&bar, "wiki xorg");
            until("history", || pages(&bar) == ["wiki.archlinux.org/title/Xorg"]).await;
            bar.press(gdk::Key::Down, NONE);
            bar.press(gdk::Key::Delete, NONE);
            assert_eq!(shown("Xorg"), 0);
            assert!(pages(&bar).is_empty());
            assert_eq!(bar.entry.text(), "wiki xorg");
            bar.press(gdk::Key::Escape, NONE);
            bar.press(gdk::Key::Escape, NONE);

            // The site typed is switched to as well, when its front page is what a tab shows.
            type_text(&bar, &format!("{base}/"));
            bar.press(gdk::Key::Return, NONE);
            let front = browser.current_view().unwrap();
            until("the front page", || !front.is_loading() && front.title().is_some_and(|t| t == "Page /")).await;
            browser.new_tab();
            settle().await;
            type_text(&bar, "127");
            until("completion", || bar.entry.text().starts_with("127.0.0.1")).await;
            assert!(matches!(&bar.items()[0], Item::Page(page) if page.open && page.url == format!("{base}/")), "{:?}", bar.items()[0]);
            bar.press(gdk::Key::Return, NONE);
            settle().await;
            assert_eq!(browser.open_pages().len(), 2);
            assert_eq!(browser.current_view(), Some(front));

            // A private window is offered history but adds nothing to it, and has its own tabs.
            let private = app.open_window(true);
            private.open("", true);
            private.window.present();
            settle().await;
            assert_eq!(count(&private, "tile"), 0);
            shot("7-private").await;
            let private_bar = private.urlbar().clone();
            type_text(&private_bar, "page one");
            until("history", || pages(&private_bar) == [address.clone()]).await;
            type_text(&private_bar, "secret words");
            settle().await;
            private_bar.press(gdk::Key::Return, NONE);
            let secret = private.current_view().unwrap();
            until("the private search", || !secret.is_loading() && secret.title().is_some()).await;
            settle().await;
            assert_eq!(app.store.searches("secret", 1).unwrap().len() + shown("secret"), 0);
            private.window.close();
            settle().await;

            // The history window, and the light theme.
            history_view::show(&browser);
            shot("8-history").await;
            app.change(|s| s.scheme = Scheme::Light);
            shot("9-history-light").await;
            let dialog = browser.window.visible_dialog().expect("the history window");
            dialog.force_close();
            browser.new_tab();
            settle().await;
            shot("10-new-tab-light").await;
            browser.focus_address();
            type_text(&bar, "git");
            until("history", || pages(&bar).len() == 2).await;
            shot("11-typing-light").await;
        });
    }
}
