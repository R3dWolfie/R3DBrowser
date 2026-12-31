//! The address bar. Idle, it shows where the page is and whether the connection is safe; in use,
//! it completes sites, and lists pages, open tabs and past searches that fit what is typed.
//!
//! The window it is in is its `Host`: the Linux and the Windows browser each are one.
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use r3dbrowser_core::address;
use r3dbrowser_core::history::{self, Completion, Page, Places};
use r3dbrowser_core::permissions::InUse;
use r3dbrowser_core::settings::Settings;
use r3dbrowser_core::store::Store;
use std::cell::{Cell, Ref, RefCell};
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

/// What the bar asks of the window it is in.
pub trait Host: Sized + 'static {
    fn store(&self) -> &Store;
    fn places(&self) -> &Rc<Places>;
    fn settings(&self) -> Ref<'_, Settings>;
    /// Nothing typed here is remembered.
    fn private(&self) -> bool;
    /// The address and title of every tab the bar may offer to switch to.
    fn open_pages(&self) -> Vec<(String, String)>;
    /// A square of `size` pixels with the icon of the page's site.
    fn icon(&self, url: &str, size: i32) -> gtk::Widget;
    /// Loads an address in the tab in front.
    fn navigate(self: &Rc<Self>, url: &str);
    fn open_tab(self: &Rc<Self>, url: &str);
    /// Goes to the tab that already shows the page. Returns whether there is one.
    fn switch_to(self: &Rc<Self>, url: &str) -> bool;
    /// Gives the keyboard back to the page.
    fn focus_page(&self);
    fn toggle_bookmark(self: &Rc<Self>);
    /// What the page in front uses of the camera and the like, and what ends that, if anything can.
    fn in_use(self: &Rc<Self>) -> (InUse, Option<Box<dyn Fn()>>) {
        Default::default()
    }
    /// Adds what this window can do for the site to the panel behind the lock.
    fn identity_rows(self: &Rc<Self>, uri: &str, security: Security, panel: &gtk::Box, popover: &gtk::Popover);
}

/// The line in the panel behind the lock that says what of the camera and the like the page uses, with
/// a button that ends it. What was answered for the site stays as it is.
fn in_use_row(in_use: InUse, stop: Option<Box<dyn Fn()>>, popover: &gtk::Popover) -> Option<gtk::Box> {
    let line = gtk::Box::builder().spacing(12).css_classes(["in-use-row"]).build();
    line.append(&gtk::Image::builder().icon_name(in_use.icon()?).css_classes(["in-use"]).build());
    line.append(&gtk::Label::builder().label(in_use.words()).xalign(0.0).hexpand(true).wrap(true).max_width_chars(28).build());
    if let Some(stop) = stop {
        let button = gtk::Button::builder().label("Stop").valign(gtk::Align::Center).build();
        button.connect_clicked(clone!(
            #[weak]
            popover,
            move |_| {
                stop();
                popover.popdown();
            }
        ));
        line.append(&button);
    }
    Some(line)
}

pub struct UrlBar<H: Host> {
    pub entry: gtk::Entry,
    /// The list of suggestions. Part of the window, not a window of its own, so that it needs no
    /// compositor to look right and never takes the focus from the bar.
    panel: gtk::Box,
    list: gtk::ListBox,
    browser: RefCell<Weak<H>>,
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

impl<H: Host> UrlBar<H> {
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

    /// Puts the list in a window of its own under the bar, for where nothing the window draws
    /// can be seen above the page. Typing stays in the bar: the list never takes the keyboard.
    pub fn attach_window(&self) {
        // A window grows with what is in it, up to the width of the screen for a long address.
        let holder = adw::Clamp::builder().child(&self.panel).build();
        let window = gtk::Popover::builder()
            .child(&holder)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .position(gtk::PositionType::Bottom)
            .css_classes(["suggestions"])
            .build();
        window.set_parent(&self.entry);
        self.entry.connect_destroy(clone!(
            #[weak]
            window,
            move |_| window.unparent()
        ));
        self.panel.connect_visible_notify(clone!(
            #[weak(rename_to = entry)]
            self.entry,
            #[weak]
            window,
            #[weak]
            holder,
            move |panel| {
                if panel.get_visible() {
                    // As wide as the bar, but a narrow bar is too small to read a list in.
                    let room = entry.root().map_or(MIN_WIDTH, |root| root.width() - 2 * MARGIN);
                    let width = entry.width().max(MIN_WIDTH.min(room));
                    panel.set_width_request(width);
                    holder.set_maximum_size(width);
                    holder.set_tightening_threshold(width);
                    window.popup();
                } else {
                    window.popdown();
                }
            }
        ));
    }

    fn browser(&self) -> Option<Rc<H>> {
        self.browser.borrow().upgrade()
    }

    pub fn connect(self: &Rc<Self>, browser: &Rc<H>) {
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
        let completion = if typing { browser.places().complete(&text) } else { None };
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
    ///
    /// Not while a keystroke waits for its answer: whoever types the completed part themselves
    /// leaves the same text, and the next letter would replace what they typed.
    fn reselect(&self) {
        if self.completing() && !self.stale.get() && self.entry.selection_bounds().is_none() {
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
        let places = browser.places().clone();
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
        Some(match address::address(text) {
            Some(url) => Item::Visit { url, title: String::new() },
            None if text.is_empty() => return None,
            None => Item::Search { query: text.into(), past: false },
        })
    }

    fn build(self: &Rc<Self>, browser: &Rc<H>) {
        let (store, places) = (browser.store(), browser.places());
        let input = self.input.borrow().clone();
        let tokens = history::tokens(&input);
        let here = history::key(&self.uri.borrow());
        let open: Vec<Page> = browser
            .open_pages()
            .into_iter()
            .filter(|(uri, _)| !uri.is_empty() && history::key(uri) != here)
            .map(|(url, title)| Page { url, title, score: 0.0, bookmarked: false, open: true })
            .collect();
        let is_open = |url: &str| open.iter().any(|p| history::key(&p.url) == history::key(url));

        let mut items = vec![];
        if tokens.is_empty() {
            for tile in places.tiles(store, TOP_SITES) {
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
                let bookmarked = store.is_bookmarked(url);
                first = Some(Item::Page(Page { url: url.clone(), title: title.clone(), score: 0.0, bookmarked, open: true }));
            }
            pages.truncate(PAGES);
            // A completed site must not put searching for the same letters out of reach.
            let also_search = self.completion.borrow().is_some() && address::address(&input).is_none();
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
        let mut searches = store.searches(input.trim(), SEARCHES + 1).unwrap_or_default();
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
        // In a window of its own, which does not shrink with the list by itself.
        if let Some(window) = self.panel.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>()
            && self.panel.get_visible()
        {
            window.present();
        }
    }

    fn row(self: &Rc<Self>, browser: &Rc<H>, at: usize, item: &Item, tokens: &[String]) -> gtk::ListBoxRow {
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
                    let engine = engine(&browser.settings());
                    line.append(&label(&glib::markup_escape_text(&format!("Search with {engine}")), "hint"));
                }
                removable = *past;
            }
            Item::Visit { url, title } => {
                line.append(&browser.icon(url, 16));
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
                line.append(&browser.icon(&page.url, 16));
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
                        browser.focus_page();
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

    fn open(&self, browser: &Rc<H>, item: Item, new_tab: bool) {
        let url = match item {
            Item::Heading(_) => return,
            Item::Visit { url, .. } => url,
            Item::Search { query, .. } => {
                if !browser.private() {
                    let _ = browser.store().add_search(&query);
                }
                let search = browser.settings().search.clone();
                address::search_uri(&query, &search)
            }
            Item::Page(page) => {
                if page.open && !new_tab && browser.switch_to(&page.url) {
                    return;
                }
                page.url
            }
        };
        self.reset();
        if new_tab { browser.open_tab(&url) } else { browser.navigate(&url) }
    }

    fn remove(self: &Rc<Self>, at: usize) {
        let (Some(item), Some(browser)) = (self.items.borrow().get(at).cloned(), self.browser()) else { return };
        let store = browser.store();
        match item {
            Item::Page(page) => {
                let _ = store.delete_visit(&page.url);
                // With nothing typed the row is a shortcut, which would only come back otherwise.
                if self.input.borrow().trim().is_empty() {
                    let _ = store.hide_tile(&page.url);
                }
                self.found.borrow_mut().retain(|p| p.url != page.url);
                browser.places().reload();
            }
            Item::Search { query, past: true } => {
                let _ = store.delete_search(&query);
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

    /// A small window about the page: its connection, and what the browser does on its site.
    fn identity(self: &Rc<Self>, browser: &Rc<H>) {
        let uri = self.uri.borrow().clone();
        let host = address::host(&uri);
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
        let (in_use, stop) = browser.in_use();
        if let Some(row) = in_use_row(in_use, stop, &popover) {
            content.append(&row);
        }
        browser.identity_rows(&uri, self.security.get(), &content, &popover);
        popover.set_parent(&self.entry);
        popover.set_pointing_to(Some(&self.entry.icon_area(gtk::EntryIconPosition::Primary)));
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        popover.popup();
    }

    pub fn security(&self) -> Security {
        self.security.get()
    }

    /// The rows of the list.
    pub fn items(&self) -> Vec<Item> {
        self.items.borrow().clone()
    }

    /// Whether the list is shown.
    pub fn is_open(&self) -> bool {
        self.panel.is_visible()
    }

    /// What a key pressed in the bar does. Tests press keys with it.
    pub fn press(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) {
        let enter = [gdk::Key::Return, gdk::Key::KP_Enter].contains(&key);
        if self.key(key, modifiers) == glib::Propagation::Proceed && enter {
            self.activate(false);
        }
    }
}

/// The name of the search engine in use.
pub fn engine(settings: &Settings) -> String {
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

    #[test]
    fn typed_words_are_emphasised_and_markup_is_escaped() {
        let tokens = history::tokens("RUST b&");
        assert_eq!(emphasise("Rust <b&w> trust", &tokens), "<b>Rust</b> &lt;<b>b&amp;</b>w&gt; t<b>rust</b>");
        assert_eq!(emphasise("Überrust", &history::tokens("ü rust")), "Über<b>rust</b>");
        assert_eq!(emphasise("plain", &[]), "plain");
        let named = |search: &str| engine(&Settings { search: search.into(), ..Default::default() });
        assert_eq!(named("https://duckduckgo.com/?q=%s"), "DuckDuckGo");
        assert_eq!(named("https://www.searx.example/search?q=%s"), "searx.example");
    }

    /// A window that does what the bar asks and notes where it was sent.
    struct Window {
        store: Store,
        places: Rc<Places>,
        settings: RefCell<Settings>,
        went: RefCell<Vec<String>>,
    }

    impl Host for Window {
        fn store(&self) -> &Store {
            &self.store
        }
        fn places(&self) -> &Rc<Places> {
            &self.places
        }
        fn settings(&self) -> Ref<'_, Settings> {
            self.settings.borrow()
        }
        fn private(&self) -> bool {
            false
        }
        fn open_pages(&self) -> Vec<(String, String)> {
            vec![]
        }
        fn icon(&self, url: &str, size: i32) -> gtk::Widget {
            crate::icons::placeholder(url, size)
        }
        fn navigate(self: &Rc<Self>, url: &str) {
            self.went.borrow_mut().push(url.into());
        }
        fn open_tab(self: &Rc<Self>, url: &str) {
            self.went.borrow_mut().push(format!("new tab: {url}"));
        }
        fn switch_to(self: &Rc<Self>, _: &str) -> bool {
            false
        }
        fn focus_page(&self) {}
        fn toggle_bookmark(self: &Rc<Self>) {}
        fn identity_rows(self: &Rc<Self>, _: &str, _: Security, _: &gtk::Box, _: &gtk::Popover) {}
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            glib::timeout_future(std::time::Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    /// The bar without a browser around it, with its list in a window of its own as on Windows.
    /// Needs a display: on Linux, scripts/headless.sh 60 cargo test -p r3dbrowser-widgets -- --ignored
    /// With SHOTS=directory it saves a picture of the screen there.
    #[gtk::test]
    #[ignore]
    fn the_list_in_a_window_of_its_own() {
        let dir = std::env::temp_dir().join(format!("r3dbrowser-widgets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("browser.db");
        let mut store = Store::open(&file).unwrap();
        let now = history::now();
        let visit = |url: &str, title: &str, visits| r3dbrowser_core::store::Visit { url: url.into(), title: title.into(), visits, last: now - 3600 };
        store
            .import_history(&[
                visit("https://www.rust-lang.org/", "Rust Programming Language", 9),
                visit("https://doc.rust-lang.org/book/", "The Rust Programming Language", 18),
                visit("https://github.com/", "GitHub", 60),
            ])
            .unwrap();
        store.add_search("rust borrow checker").unwrap();
        let host = Rc::new(Window { store, places: Places::new(&file).unwrap(), settings: RefCell::default(), went: RefCell::default() });

        let css = gtk::CssProvider::new();
        css.load_from_string(&host.settings().css(true, file.parent().unwrap()));
        let display = gtk::gdk::Display::default().unwrap();
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let bar = UrlBar::new();
        bar.attach_window();
        bar.connect(&host);
        let header = gtk::HeaderBar::builder().title_widget(&bar.entry).build();
        let page = gtk::Label::new(Some("The page"));
        let window = gtk::Window::builder().titlebar(&header).child(&page).default_width(900).default_height(600).build();
        window.present();

        glib::MainContext::default().block_on(async {
            until("the most used sites", || host.places.complete("git").is_some()).await;
            let size = (page.width(), page.height());
            bar.focus();
            until("the list opens on its own", || bar.is_open() && bar.items().len() == 5).await;
            bar.entry.set_text("rust");
            bar.entry.set_position(-1);
            let pages = || bar.items().into_iter().filter(|item| matches!(item, Item::Page(_))).count();
            until("history", || pages() == 1).await;
            assert_eq!(bar.entry.text(), "rust-lang.org/", "the site is completed");
            glib::timeout_future(std::time::Duration::from_millis(500)).await;
            assert!(bar.is_open(), "the list stays open while typing");
            assert!(bar.entry.has_css_class("address") && bar.panel.is_mapped());
            assert!(bar.entry.focus_child().is_some_and(|text| text.has_focus()), "and typing stays in the bar");
            assert_eq!((page.width(), page.height()), size, "the page keeps its size");
            let window = bar.panel.ancestor(gtk::Popover::static_type()).unwrap();
            assert_eq!(window.height(), window.measure(gtk::Orientation::Vertical, -1).1, "the window shrinks with its list");
            if let Ok(shots) = std::env::var("SHOTS") {
                let display = std::env::var("DISPLAY").unwrap();
                let args = ["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", "1280x900", "-i", &display, "-frames:v", "1"];
                let _ = std::process::Command::new("ffmpeg").args(args).arg(format!("{shots}/list-in-a-window.png")).status();
            }
            // Past the site itself and the search for the word, to the page from history.
            bar.press(gdk::Key::Down, gdk::ModifierType::empty());
            bar.press(gdk::Key::Down, gdk::ModifierType::empty());
            assert_eq!(bar.entry.text(), "https://doc.rust-lang.org/book/");
            bar.press(gdk::Key::Return, gdk::ModifierType::empty());
            assert_eq!(*host.went.borrow(), ["https://doc.rust-lang.org/book/"]);
            assert!(!bar.is_open(), "the list closes when a row is chosen");
            bar.focus();
            bar.entry.set_text(&"a very long search ".repeat(40));
            until("the list of a long text", || matches!(bar.items().first(), Some(Item::Search { .. }))).await;
            glib::timeout_future(std::time::Duration::from_millis(300)).await;
            assert_eq!(bar.panel.width(), bar.entry.width().max(MIN_WIDTH), "the list is as wide as the bar, whatever is in it");
        });
        drop(host);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
