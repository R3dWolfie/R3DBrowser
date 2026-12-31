//! One tab: a blank page, a web page in a window of its own, or the reason a page did not load.
use crate::browser::Browser;
use crate::webkit::{Answer, Cancel, Events, FilesWanted, Frame, Progress, Question, Ref, Session, SignIn, SiteRules, View};
use crate::webkit::extension;
use crate::webkit::Going;
use crate::{address, autofill, backdrop, extensions};
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_core::extensions::navigation::Load;
use r3dbrowser_core::extensions::pages::{self, Own};
use r3dbrowser_core::settings::Autoplay;
use crate::shared::Shared;
use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;

pub struct Tab {
    /// Tells it from all other tabs there were.
    pub id: u32,
    /// The extension whose own page it shows, if it does. Only the browser itself makes it one's.
    owner: RefCell<Option<String>>,
    /// What extensions put into the menu that was opened last on its page.
    pub menu_choices: RefCell<extensions::Choices>,
    /// What our own entries in it do.
    pub page_menu: RefCell<Vec<crate::page_menu::Chosen>>,
    /// Where its page last said that it is.
    here: RefCell<String>,
    /// The window it is in.
    window: RefCell<Weak<Browser>>,
    /// What it remembers for filling in logins. Before `pane`, which its lists hang on.
    pub forms: autofill::State,
    /// Its container, and what else accounts.rs keeps for a tab.
    pub accounts: crate::accounts::OfTab,
    page: OnceCell<adw::TabPage>,
    /// What the tab view shows for it: its `pane`, but for a split view, which takes that out.
    pub slot: adw::Bin,
    /// Holds the `stack`, and carries the windows that open over the page. They must not hang on the
    /// stack itself: GTK takes the children out of a stack that goes until none is left, and one
    /// that is no page of it stays, so that would never end.
    pub pane: adw::Bin,
    pub stack: gtk::Stack,
    /// Its group, its workspace and the like.
    pub more: crate::layout::More,
    /// Empty; marks where in the window WebKit's own window belongs.
    area: gtk::DrawingArea,
    error: adw::StatusPage,
    view: RefCell<Option<Rc<View>>>,
    /// What the tab shows or, while it has no web page yet, will load once it is selected.
    uri: RefCell<String>,
    /// Where its page was when it was put to sleep.
    session: RefCell<Option<Session>>,
    /// When it was last in front.
    pub last_used: Cell<Instant>,
    /// Holds something the user typed, which sleep would lose.
    pub edited: Cell<bool>,
    muted: Cell<bool>,
    /// On its way into another window, and in none until `move_to`.
    moving: Cell<bool>,
    failed: Cell<bool>,
    queued: Cell<bool>,
    /// The address last counted in history, so that a page is one visit however often it changes.
    recorded: RefCell<String>,
    /// Its video is in a small window of its own, and its page with it.
    pub pip: RefCell<Option<crate::pip::Pip>>,
    /// A small picture of its page as it was when the tab was last left, for the tab overview.
    pub picture: RefCell<Option<gtk::gdk::Texture>>,
    /// The article of its page, while reader view is open.
    pub reader: RefCell<Option<crate::reader::Reader>>,
    /// Whether its page looks like an article, once that is known.
    pub readerable: Cell<Option<bool>>,
    /// The certificate that was last refused for its page, until the page has failed over it.
    pub refused: RefCell<Option<crate::webkit::Unverified>>,
    /// The address that was made of what the user typed without saying "https://".
    pub guessed: RefCell<String>,
    /// WebKit was told once more of the certificate accepted for its page, which it had refused.
    pub told_again: Cell<bool>,
    /// What is shown over a corner of its page, by kind.
    pub panels: RefCell<Vec<(&'static str, gtk::Popover)>>,
    /// What its page says that it plays.
    pub media: RefCell<crate::desktop::Media>,
    /// What its page asks the user for.
    pub requests: crate::requests::Requests,
    pub translate: crate::translate::State,
    /// The service whose pages were last offered to be opened in another browser, once for each.
    pub offered_elsewhere: Cell<&'static str>,
}

impl Tab {
    pub fn new(browser: &Rc<Browser>, uri: &str) -> Rc<Self> {
        let stack = gtk::Stack::new();
        let area = gtk::DrawingArea::builder().hexpand(true).vexpand(true).css_classes(["page-area"]).build();
        let retry = gtk::Button::builder().label("Try Again").halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).build();
        let error = adw::StatusPage::builder().icon_name("dialog-warning-symbolic").child(&retry).css_classes(["error-page"]).build();
        stack.add_named(&browser.blank_page(), Some("blank"));
        stack.add_named(&area, Some("web"));
        stack.add_named(&error, Some("error"));
        stack.set_visible_child_name(if uri.is_empty() { "blank" } else { "web" });
        thread_local!(static NEXT: Cell<u32> = const { Cell::new(1) });
        let pane = adw::Bin::builder().child(&stack).build();
        let tab = Rc::new(Self {
            id: NEXT.replace(NEXT.get() + 1),
            owner: RefCell::default(),
            menu_choices: RefCell::default(),
            page_menu: RefCell::default(),
            here: RefCell::default(),
            window: RefCell::new(Rc::downgrade(browser)),
            forms: autofill::State::default(),
            accounts: Default::default(),
            page: OnceCell::new(),
            slot: adw::Bin::builder().child(&pane).build(),
            pane,
            stack,
            more: Default::default(),
            area,
            error,
            view: RefCell::default(),
            uri: RefCell::new(uri.into()),
            session: RefCell::default(),
            last_used: Cell::new(Instant::now()),
            edited: Cell::default(),
            muted: Cell::default(),
            moving: Cell::default(),
            failed: Cell::default(),
            queued: Cell::default(),
            recorded: RefCell::default(),
            pip: RefCell::default(),
            picture: RefCell::default(),
            reader: RefCell::default(),
            readerable: Cell::default(),
            refused: RefCell::default(),
            guessed: RefCell::default(),
            told_again: Cell::default(),
            media: RefCell::default(),
            requests: Default::default(),
            panels: RefCell::default(),
            translate: Default::default(),
            offered_elsewhere: Cell::default(),
        });
        tab.area.connect_resize(clone!(
            #[weak]
            tab,
            move |_, _, _| {
                // The place in the window is only known once the layout is done.
                glib::idle_add_local_once(move || {
                    if tab.place()
                        && tab.area.is_mapped()
                        && let Some(view) = tab.view().filter(|view| !view.is_shown())
                    {
                        view.set_visible(true);
                    }
                });
            }
        ));
        // Mapped means this tab is the selected one and shows its web page.
        tab.area.connect_map(clone!(
            #[weak]
            tab,
            move |_| {
                // Until it has moved, its page is still in the window it came from.
                if tab.moving.get() || tab.in_pip() {
                    return;
                }
                // An area that was never shown has no size yet: the page comes with it, in a moment.
                if tab.place()
                    && let Some(view) = tab.view()
                {
                    view.set_visible(true);
                }
            }
        ));
        tab.area.connect_unmap(clone!(
            #[weak]
            tab,
            move |_| {
                if let Some(view) = tab.view() {
                    view.set_visible(false);
                }
            }
        ));
        retry.connect_clicked(clone!(
            #[weak]
            tab,
            move |_| {
                let uri = tab.uri();
                tab.load(&uri);
            }
        ));
        tab
    }

    pub fn browser(&self) -> Option<Rc<Browser>> {
        self.window.borrow().upgrade()
    }

    /// It leaves its window, for `move_to` to put it into another one, or back.
    pub fn leave(&self) {
        self.end_pip();
        // Its article is a page of its own in the window it leaves, and would stay there.
        self.close_reader();
        self.moving.set(true);
        if let Some(view) = self.view() {
            view.set_visible(false);
        }
    }

    /// It was dragged or sent into another window. A private one shares no page with the others:
    /// there it is loaded anew, as someone who was never there.
    pub fn move_to(self: &Rc<Self>, browser: &Rc<Browser>) {
        self.moving.set(false);
        let before = self.window.replace(Rc::downgrade(browser)).upgrade();
        if before.as_ref().is_some_and(|before| before.private) != browser.private {
            self.sleep();
            self.session.take();
            if self.owner.take().is_some() {
                self.make_blank(); // Extensions are not there in a private window.
            }
        } else if let Some(view) = self.view() {
            view.move_to(browser.hwnd());
            self.place();
            view.set_visible(self.area.is_mapped());
            // WebKit goes on drawing into the window the page was in, and for the size it had there,
            // until that changes once more. Then what it drew over the page that is there now has to go.
            self.nudge(100);
            if let Some(left) = before.and_then(|before| before.current()) {
                left.nudge(350);
            }
        }
        self.changed();
    }

    pub fn set_page(&self, page: adw::TabPage) {
        self.page.set(page).expect("a tab has one page");
    }

    /// Whether it is in a window yet.
    pub fn has_page(&self) -> bool {
        self.page.get().is_some()
    }

    pub fn page(&self) -> &adw::TabPage {
        self.page.get().expect("set as soon as the tab is in the window")
    }

    pub fn view(&self) -> Option<Rc<View>> {
        self.view.borrow().clone()
    }

    pub fn uri(&self) -> String {
        self.uri.borrow().clone()
    }

    pub fn failed(&self) -> bool {
        self.failed.get()
    }

    pub fn is_blank(&self) -> bool {
        self.uri.borrow().is_empty()
    }

    pub fn extension(&self) -> Option<String> {
        self.owner.borrow().clone()
    }

    pub fn load(self: &Rc<Self>, uri: &str) {
        if self.owner.borrow().is_some() && *self.uri.borrow() == uri {
            return self.show_own(); // Once more.
        }
        if self.owner.take().is_some() {
            self.page_goes();
            drop(self.view.take()); // An extension's page and an ordinary one have nothing in common.
        }
        self.uri.replace(uri.into());
        self.session.take(); // That was another page.
        let (uri, window) = (uri.to_string(), self.window.borrow().clone());
        self.show(move |view| match window.upgrade() {
            Some(browser) => extensions::load(&browser, view, &uri),
            None => view.load(&uri),
        });
    }

    /// Has it show another address once it is looked at: in a page of its own for the extension
    /// `owner`, or an ordinary one.
    pub fn replace(&self, uri: &str, owner: Option<String>) {
        self.page_goes();
        drop(self.view.take());
        self.close_list();
        self.session.take();
        self.failed.set(false);
        self.edited.set(false);
        self.owner.replace(owner);
        self.uri.replace(uri.into());
        self.stack.set_visible_child_name(if uri.is_empty() { "blank" } else { "web" });
        self.changed();
    }

    /// Shows the page of the extension it belongs to.
    fn show_own(self: &Rc<Self>) {
        let Some(browser) = self.browser() else { return };
        self.failed.set(false);
        drop(self.view.take());
        match pages::tab_page::<Shared>(&browser, self, &self.uri()) {
            Some(view) => self.put(view, true),
            None => {
                self.owner.take(); // The extension is gone.
                self.make_blank();
            }
        }
        self.changed();
    }

    /// Shows a page, once the filters of an earlier run are at work, as on Linux.
    pub(crate) fn show(self: &Rc<Self>, load: impl FnOnce(&View) + 'static) {
        self.failed.set(false);
        let Some(browser) = self.browser() else { return };
        let view = self.view().unwrap_or_else(|| {
            let view = crate::agent::view_for(&browser, self, Rc::new(Link(Rc::downgrade(self))));
            self.put(view.clone(), true);
            extensions::observe(&browser, self, &view);
            view
        });
        self.stack.set_visible_child_name("web");
        let view = Rc::downgrade(&view);
        browser.once_pages_may_load(move || {
            if let Some(view) = view.upgrade() {
                load(&view);
            }
        });
        self.changed();
    }

    /// Shows a page WebKit made, as for a link that opens a new tab.
    pub fn adopt(self: &Rc<Self>, view: Rc<View>) {
        if let Some(browser) = self.browser() {
            extensions::observe(&browser, self, &view);
        }
        // It may never load anything: a script can write into it as it is.
        self.put(view, false);
    }

    fn put(self: &Rc<Self>, view: Rc<View>, empty: bool) {
        view.set_dark(adw::StyleManager::default().is_dark());
        let page = Rc::downgrade(&view);
        backdrop::lay(view.window(), empty, move || {
            if let Some(page) = page.upgrade() {
                page.redraw();
            }
        });
        let (keys, focused, side) = (Rc::downgrade(self), Rc::downgrade(self), Rc::downgrade(self));
        crate::wheel::hook(
            view.window(),
            Rc::new(move |key| keys.upgrade().and_then(|tab| tab.browser()).is_some_and(|browser| browser.page_key(key))),
            Rc::new(move || {
                if let Some(browser) = focused.upgrade().and_then(|tab| tab.browser()) {
                    browser.page_has_keyboard();
                }
            }),
            Rc::new(move |forward| {
                if let Some(browser) = side.upgrade().and_then(|tab| tab.browser()) {
                    browser.side_button(forward);
                }
            }),
        );
        crate::gestures::watch(self, &view);
        view.set_visible(self.area.is_mapped());
        view.set_muted(self.muted.get());
        self.view.replace(Some(view));
        self.stack.set_visible_child_name("web");
        self.place();
    }

    /// Loads a tab that sleeps, or was only restored by name, now that it is looked at.
    pub fn wake(self: &Rc<Self>) {
        if self.view.borrow().is_some() || self.is_blank() {
            return;
        }
        if self.owner.borrow().is_some() {
            return self.show_own();
        }
        match self.session.take() {
            Some(session) => self.show(move |view| view.restore(&session)),
            None => self.load(&self.uri()),
        }
    }

    /// Lets go of the page and its process, but not of where it was.
    pub fn sleep(&self) {
        self.page_goes();
        let Some(view) = self.view.take() else { return };
        self.close_list();
        self.forget_passkeys();
        if !self.failed.take() && self.owner.borrow().is_none() {
            self.session.replace(Some(view.session()));
        }
        self.edited.set(false);
        self.stack.set_visible_child_name("web");
        drop(view); // Its window goes with it, and the process once no other tab is in it.
        self.changed();
    }

    /// Back to a blank tab.
    pub fn make_blank(&self) {
        self.page_goes();
        drop(self.view.take());
        self.owner.take();
        self.uri.take();
        self.session.take();
        self.failed.set(false);
        self.stack.set_visible_child_name("blank");
        self.changed();
    }

    /// Whether nothing is lost if this tab sleeps. The one in front is not asked.
    pub fn may_sleep(&self) -> bool {
        self.view().is_some_and(|view| view.progress() >= 1.0 && !view.plays_sound() && !view.captures()) && !self.edited.get() && !self.page().is_pinned() && !self.in_pip()
    }

    pub fn is_muted(&self) -> bool {
        self.muted.get()
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.set(muted);
        if let Some(view) = self.view() {
            view.set_muted(muted);
        }
        self.changed();
    }

    /// A tab that is to show the page of another one, once it is looked at.
    pub fn copy_from(&self, other: &Tab) {
        self.session.replace(other.view().filter(|_| !other.failed()).map(|view| view.session()));
        self.page().set_title(&other.page().title());
    }

    /// Puts WebKit's window over the empty area, in real pixels. Returns whether it did: not while the
    /// page is elsewhere, nor before the area has a size, or the page would be laid out for nothing.
    pub fn place(&self) -> bool {
        self.place_shorter(0)
    }

    /// Has the page drawn from nothing, after so many milliseconds, by changing its size for a moment.
    fn nudge(self: &Rc<Self>, after: u64) {
        for (shorter, after) in [(1, after), (0, after + 100)] {
            glib::timeout_add_local_once(Duration::from_millis(after), clone!(
                #[weak(rename_to = tab)]
                self,
                move || {
                    tab.place_shorter(shorter);
                }
            ));
        }
    }

    /// `place`, but with so many pixels left out at the bottom.
    fn place_shorter(&self, by: i32) -> bool {
        let (Some(view), Some(native)) = (self.view(), self.area.native()) else { return false };
        if self.moving.get() || self.in_pip() {
            return false;
        }
        let (Some(bounds), Some(surface)) = (self.area.compute_bounds(&native), native.surface()) else { return false };
        if bounds.width() < 1.0 || bounds.height() < 1.0 {
            return false;
        }
        let (left, top) = native.surface_transform(); // The shadow around a window belongs to it.
        let scale = surface.scale();
        let pixels = |value: f64| (value * scale).round() as i32;
        let (x, y) = (pixels(bounds.x() as f64 + left), pixels(bounds.y() as f64 + top));
        let right = pixels(bounds.x() as f64 + left + bounds.width() as f64);
        let bottom = pixels(bounds.y() as f64 + top + bounds.height() as f64);
        backdrop::tint(view.window(), self.area.color());
        view.set_scale(scale);
        view.place(x, y, right - x, (bottom - y - by).max(0));
        true
    }

    fn show_error(self: &Rc<Self>, title: &str, why: &str) {
        self.show_failure("dialog-warning-symbolic", title, why, &crate::errors::retry(self));
    }

    /// Shows why its page did not load in place of the page, with these buttons under it.
    pub fn show_failure(&self, icon: &str, title: &str, why: &str, buttons: &impl IsA<gtk::Widget>) {
        self.failed.set(true);
        self.error.set_icon_name(Some(icon));
        self.error.set_title(title);
        self.error.set_description(Some(&glib::markup_escape_text(why)));
        self.error.set_child(Some(buttons));
        self.stack.set_visible_child_name("error");
        self.changed();
    }

    /// Leaves the error for the page the tab still holds. Returns whether it holds one.
    pub fn clear_failure(&self) -> bool {
        let Some(shown) = self.view().map(|view| view.shown()).filter(|shown| !shown.is_empty()) else { return false };
        self.failed.set(false);
        self.uri.replace(shown);
        self.stack.set_visible_child_name("web");
        self.changed();
        true
    }

    /// Many of these arrive at once while a page loads, some in the middle of a call to WebKit.
    /// They are gathered and dealt with when the main loop is next idle.
    pub fn changed(&self) {
        let (Some(browser), Some(page)) = (self.browser(), self.page.get()) else { return };
        if !self.queued.replace(true) {
            let page = page.clone();
            glib::idle_add_local_once(move || {
                if let Some(tab) = browser.tab_of(&page) {
                    tab.queued.set(false);
                    tab.refresh(&browser);
                    crate::desktop::plays(&browser, &tab);
                }
            });
        }
    }

    fn refresh(&self, browser: &Rc<Browser>) {
        let view = self.view();
        if let Some(view) = &view
            && !self.failed.get()
        {
            let uri = view.uri();
            if !uri.is_empty() {
                self.uri.replace(uri);
            }
        }
        if let Some(view) = &view
            && !self.failed.get()
            && view.progress() >= 1.0
        {
            let uri = view.shown();
            // Single-page sites change address without loading; that is a visit too.
            if uri.starts_with("http") {
                let first = *self.recorded.borrow() != uri;
                if first {
                    self.recorded.replace(uri.clone());
                }
                browser.visited(&uri, &view.title(), first);
            }
        }
        let title = view.as_ref().map(|v| v.title()).filter(|t| !t.is_empty() && !self.failed.get());
        // A tab that sleeps keeps the title it had.
        let title = title.or_else(|| (view.is_none() && !self.is_blank()).then(|| self.page().title().into()));
        let title = title.unwrap_or_else(|| if self.is_blank() { "New Tab".into() } else { self.uri() });
        self.page().set_title(&title);
        browser.mark_tab(self);
        self.page().set_loading(view.is_some_and(|v| v.progress() < 1.0) && !self.failed.get());
        browser.tab_changed(self);
    }
}

/// What WebKit holds of a tab. Weak, or a tab would keep itself alive.
pub struct Link(pub Weak<Tab>);

impl Link {
    fn with(&self, act: impl FnOnce(Rc<Tab>, Rc<Browser>)) {
        if let Some(tab) = self.0.upgrade()
            && let Some(browser) = tab.browser()
        {
            act(tab, browser);
        }
    }
}

impl Events for Link {
    fn changed(&self) {
        self.with(|tab, _| tab.changed());
    }

    fn started(&self) {
        self.with(|tab, browser| {
            tab.refused.take();
            tab.close_reader();
            tab.failed.set(false);
            tab.stack.set_visible_child_name("web");
            tab.changed();
            extensions::loaded(&browser, &tab, Load::Started);
        });
    }

    fn answered(&self, uri: &str) {
        self.with(|tab, browser| {
            crate::calls::update(&browser);
            crate::calls::settle(&browser, &tab, uri);
        });
    }

    fn arrived(&self) {
        self.with(|tab, browser| {
            if let Some(view) = tab.view() {
                crate::calls::settle(&browser, &tab, &view.shown());
                backdrop::arrived(view.window());
                let before = tab.here.replace(view.shown());
                browser.zoom_for(&view, &before);
            }
            extensions::loaded(&browser, &tab, Load::Committed);
            tab.told_again.set(false);
            tab.readerable.set(None);
            tab.close_reader();
            tab.close_panel("popup"); // It was about the page that is gone.
            browser.translation_arrived(&tab);
            {
                // Later: this may close the tab, and WebKit is still calling.
                let (browser, tab) = (browser.clone(), tab.clone());
                glib::idle_add_local_once(move || {
                    tab.end_requests(); // The page before asked for them.
                    browser.locked_page_arrived(&tab);
                });
            }
            if tab.in_pip() {
                // A page that goes elsewhere takes its video along. Later: WebKit is still calling.
                let tab = tab.clone();
                glib::idle_add_local_once(move || {
                    tab.end_pip();
                });
            }
            tab.close_list(); // It was for a field of the page before.
            tab.forget_passkeys();
            tab.edited.set(false);
            // Until the new page has said which icon is its own.
            let uri = tab.view().map(|view| view.uri()).unwrap_or_default();
            tab.page().set_icon(browser.icon_for(&uri).as_ref());
            tab.forms.login.set(false);
            crate::desktop::plays_no_more(&tab);
        });
    }

    fn finished(&self) {
        self.with(|tab, browser| {
            extensions::loaded(&browser, &tab, Load::Finished);
            browser.look_for_article(&tab);
            browser.consider_translation(&tab);
        });
    }

    fn moved(&self) {
        self.with(|tab, browser| {
            let now = tab.view().map(|view| view.shown()).unwrap_or_default();
            let before = tab.here.replace(now.clone());
            if before != now && !before.is_empty() {
                extensions::moved(&browser, &tab, &before, &now);
            }
        });
    }

    fn broke_off(&self) {
        self.with(|tab, browser| extensions::load_ended(&browser, &tab));
        self.changed();
    }

    fn over_link(&self, link: Option<&str>) {
        self.with(|tab, browser| {
            let link = link.map(String::from);
            let shown = browser.on_screen(&tab);
            // Later: this opens a window while WebKit is still calling.
            glib::idle_add_local_once(move || tab.show_link(link.as_deref().filter(|_| shown)));
        });
    }

    fn swiped(&self, forward: bool) {
        self.with(|_, browser| browser.side_button(forward));
    }

    fn found(&self, count: u32) {
        self.with(|tab, browser| browser.show_find_count(&tab, count));
    }

    fn may_leave(&self, answer: Box<dyn FnOnce(bool)>) {
        let (Some(tab), Some(browser)) = (self.0.upgrade(), self.0.upgrade().and_then(|tab| tab.browser())) else { return answer(true) };
        glib::idle_add_local_once(move || browser.may_leave(&tab, answer));
    }

    fn sign_in(&self, to: SignIn) {
        self.with(|tab, browser| {
            glib::idle_add_local_once(move || browser.sign_in(&tab, to));
        });
    }

    fn asks(&self, asked: crate::webkit::asks::Asked) {
        self.with(|tab, browser| {
            glib::idle_add_local_once(move || browser.page_wants(&tab, asked));
        });
    }

    fn choose_files(&self, wanted: FilesWanted, answer: Box<dyn FnOnce(Vec<PathBuf>)>) {
        let Some(browser) = self.0.upgrade().and_then(|tab| tab.browser()) else { return answer(vec![]) };
        glib::idle_add_local_once(move || browser.choose_files(wanted, answer));
    }

    fn picker(&self, request: &str) {
        self.with(|tab, _| {
            let request = request.to_string();
            glib::idle_add_local_once(move || tab.pick(&request));
        });
    }

    fn may_go(&self, to: &Going) -> bool {
        let mut may = true;
        self.with(|tab, browser| {
            if to.whole_page {
                browser.hide_ads_on(to.uri);
            }
            may = match tab.extension() {
                Some(id) => to.whole_page && Own::allows(&id, to.uri),
                None => !browser.hands_over(to) && !browser.leaves_app(&tab, to) && !browser.opens_apart(&tab, to) && !browser.insists_on_https(&tab, to) && extensions::may_go(&browser, &tab, to),
            }
        });
        may
    }

    fn loads(&self, load: extension::Load) {
        self.with(|tab, browser| extensions::loads(&browser, &tab, &load));
    }

    fn menu(&self, hit: &extension::Hit, webkit: &[extension::Entry]) -> Option<Vec<extension::Line>> {
        let mut lines = None;
        self.with(|tab, browser| lines = Some(crate::page_menu::menu(&browser, &tab, hit, webkit)));
        lines
    }

    fn turns_down_menu(&self, hit: &extension::Hit) -> bool {
        let mut turned_down = false;
        self.with(|tab, browser| turned_down = crate::gestures::menu(&browser, &tab, hit.link.clone()));
        turned_down
    }

    fn menu_chosen(&self, number: usize) {
        self.with(|tab, browser| crate::page_menu::chosen(&browser, &tab, number));
    }

    fn message(&self, origin: &str, text: &str) {
        // Later, as for a dialog: this opens windows while WebKit is still calling.
        self.with(|tab, browser| {
            let (origin, text) = (origin.to_string(), text.to_string());
            glib::idle_add_local_once(move || browser.form_message(&tab, &origin, &text));
        });
    }

    fn cookie_popup(&self, message: &str) -> Option<String> {
        let (tab, browser) = self.0.upgrade().and_then(|tab| Some((tab.clone(), tab.browser()?)))?;
        // Where ads are allowed, pop-ups are left alone too: it is the way out for a site that this breaks.
        let on = browser.settings.borrow().reject_cookies && !browser.ads_allowed(&address::host(&tab.uri()));
        r3dbrowser_core::consent::answer(message, on)
    }

    fn rules(&self, uri: &str) -> SiteRules {
        match self.0.upgrade().and_then(|tab| tab.browser()) {
            Some(browser) => SiteRules {
                autoplay: r3dbrowser_core::autoplay::policy(&browser.settings.borrow(), uri, browser.private),
                blocks_ads: !browser.ads_allowed(&address::host(uri)),
            },
            None => SiteRules { autoplay: Autoplay::BlockAudio, blocks_ads: true },
        }
    }

    fn failed(&self, uri: &str, code: i32, why: &str) {
        // A page that became a download, was stopped, or gave way to another one has not failed.
        const CANCELLED: i32 = -999;
        const BECAME_DOWNLOAD: i32 = 102;
        const PLAYS_BY_ITSELF: i32 = 204; // A film or a sound, which WebKit shows in place of a page.
        self.with(|tab, browser| extensions::load_ended(&browser, &tab));
        if code == PLAYS_BY_ITSELF {
            return self.changed();
        }
        if code == BECAME_DOWNLOAD {
            return self.changed(); // A tab opened for it goes once `download` was asked: without a tab, there is none.
        }
        self.with(|tab, browser| extensions::load_failed(&browser, &tab, uri));
        if code == CANCELLED {
            return self.changed();
        }
        self.with(|tab, browser| {
            if !uri.is_empty() {
                tab.uri.replace(uri.into());
            }
            crate::errors::show(&browser, &tab, uri, code, why);
        });
    }

    fn unverified(&self, found: crate::webkit::Unverified) {
        self.with(|tab, _| drop(tab.refused.replace(Some(found))));
    }

    fn ended(&self) {
        self.with(|tab, _| tab.show_error("This Page Was Ended", "It was ended in the task manager."));
    }

    fn crashed(&self) {
        self.with(|tab, browser| {
            tab.show_error("This Page Stopped Working", "Its process ended unexpectedly.");
            browser.look_for_crashes(&[3, 10, 30]); // Windows records a crash some time after it.
        });
    }

    fn new_page(&self, configuration: Ref, opening: &crate::webkit::Opening) -> Option<Rc<View>> {
        let mut made = None;
        self.with(|tab, browser| {
            if tab.extension().is_some() {
                return;
            }
            // A window the user did not ask for with a click or a key.
            if !opening.asked && !browser.allows_popups(&tab) {
                let uri = Some(opening.uri.to_string()).filter(|uri| uri.starts_with("http"));
                // Later: this opens a window of its own while WebKit is still calling.
                return drop(glib::idle_add_local_once(move || browser.popup_blocked(&tab, uri)));
            }
            made = Some(browser.adopt_page(configuration, tab.page()));
        });
        made
    }

    fn close(&self) {
        // Later: the view must not be freed while WebKit is still calling from inside it.
        self.with(|tab, browser| {
            let page = tab.page().clone();
            glib::idle_add_local_once(move || browser.close_page(&page));
        });
    }

    fn print(&self, frame: Frame) {
        self.with(|tab, browser| {
            if let Some(view) = tab.view() {
                browser.ask_to_print(&view, Some(frame), &tab.page().title(), true);
            }
        });
    }

    fn key(&self, message: &MSG) {
        self.with(|_, browser| browser.key(message));
    }

    fn ask(&self, site: &str, question: Question, answer: Answer) {
        match self.0.upgrade().and_then(|tab| tab.browser()) {
            // Later: a window made while WebKit is still calling freezes the program.
            Some(browser) => {
                let site = site.to_string();
                let tab = self.0.upgrade();
                glib::idle_add_local_once(move || match tab {
                    Some(tab) => browser.page_asks(&tab, &site, question, answer),
                    None => answer(None),
                });
            }
            None => answer(None),
        }
    }

    fn window_size(&self) -> (f64, f64) {
        let mut size = (0.0, 0.0);
        self.with(|_, browser| size = browser.size_for_pages());
        size
    }

    fn enter_full_screen(&self, ready: Box<dyn FnOnce()>) {
        let mut ready = Some(ready);
        self.with(|tab, browser| {
            let ready = ready.take();
            // Later, as for a dialog: this changes the window while WebKit is still calling.
            glib::idle_add_local_once(move || {
                let fills = browser.enter_full_screen(&tab);
                ready.into_iter().for_each(|ready| ready());
                if !fills && let Some(view) = tab.view() {
                    view.leave_full_screen(); // WebKit takes no for an answer only afterwards.
                }
            });
        });
        ready.into_iter().for_each(|ready| ready());
    }

    fn left_full_screen(&self) {
        self.with(|tab, browser| {
            glib::idle_add_local_once(move || browser.left_full_screen(&tab));
        });
    }

    fn download(&self, from: &str, suggested: &str, size: i64, cancel: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)> {
        let tab = self.0.upgrade().filter(|tab| tab.extension().is_none())?;
        let browser = tab.browser()?;
        let started = browser.download(from, suggested, size, cancel)?;
        // A tab that was opened for it and shows nothing else has served its purpose.
        if tab.view().is_some_and(|view| view.shown().is_empty()) {
            glib::idle_add_local_once(move || browser.download_only(&tab));
        }
        Some(started)
    }
}

/// A file name without what Windows gives a meaning of its own: `a.txt:b` writes to a hidden
/// part of `a.txt`, `con` is a device, and a dot or space at the end disappears.
pub fn windows_name(name: &str) -> String {
    let special = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let name = address::safe_name(&name.replace(special, "_"));
    let name = name.trim_end_matches(['.', ' ']);
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.chars().count() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if name.is_empty() || device { format!("download_{name}") } else { name.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names_are_safe_on_windows() {
        for (suggested, name) in [
            ("report.pdf", "report.pdf"),
            ("../../evil.exe", ".._.._evil.exe"),
            ("C:\\Windows\\a.dll", "C__Windows_a.dll"),
            ("a.txt:hidden.exe", "a.txt_hidden.exe"),
            ("setup.exe. . ", "setup.exe"),
            ("con", "download_con"),
            ("NUL.txt", "download_NUL.txt"),
            ("com1.log", "download_com1.log"),
            ("company.log", "company.log"),
            ("Größe 日本.pdf", "Größe 日本.pdf"),
        ] {
            assert_eq!(windows_name(suggested), name, "{suggested}");
        }
    }
}
