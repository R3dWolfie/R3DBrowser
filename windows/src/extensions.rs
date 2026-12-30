//! Extensions on Windows. What they do is in `core/src/extensions/`, their page in the settings and
//! their buttons are in `widgets/src/extensions/`, and what they need of WebKit is in
//! `webkit/extension.rs`.
//!
//! Ordinary tabs share what scripts they are given, so an extension is connected to all of them at
//! once. Private windows have their own, and extensions no part in it.
//!
//! Nothing of this runs without an extension: a start only looks whether there is a folder of them.
mod host;
mod popup;
#[cfg(test)]
mod tests;

use crate::browser::Browser;
use crate::dialogs;
use crate::shared::Shared;
use crate::tab::Tab;
use crate::webkit::extension::{self, Handler, Hit, Line, Load, Message, OwnStore, Stage};
use crate::webkit::{Answer, Cancel, Engine, Events, Going, Progress, Question, Ref, Rules, View};
use anyhow::{Context, Result};
use gtk::glib;
use gtk::prelude::*;
use popup::Popup;
use r3dbrowser_core::extensions as shared;
use r3dbrowser_core::extensions::menus::Entry;
use r3dbrowser_core::extensions::pages::{self, Own};
use r3dbrowser_core::extensions::{Registry, headers, navigation, store};
use r3dbrowser_widgets::extensions::toolbar;
use serde_json::{Value, json};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, MSG, WS_POPUP};

pub type Runtime = shared::Runtime<Shared>;

/// How long pages wait for the installed extensions after a start, at the most.
const LONGEST_WAIT: Duration = Duration::from_secs(5);

/// What the browser keeps of its extensions.
#[derive(Default)]
pub struct State {
    pub registry: Registry<Shared>,
    /// Compiles their rules for what may load. Made with the first list.
    rules: OnceCell<Option<Rules>>,
    /// The installed ones have started, or there are none: pages may load.
    ready: Cell<bool>,
    /// What waits for that.
    waiting: RefCell<Vec<Box<dyn FnOnce()>>>,
    /// Stores are asked for new versions once a day.
    kept_current: Cell<bool>,
    popup: RefCell<Option<Rc<Popup>>>,
}

/// What there is for one extension that runs.
#[derive(Default)]
pub struct Links {
    /// Hears its scripts in ordinary tabs.
    ordinary: RefCell<Option<Handler>>,
    /// Its own pages that are open, and what hears them.
    own: RefCell<Vec<(Weak<View>, Handler)>>,
    /// The cookies and storage of those.
    store: OnceCell<OwnStore>,
}

/// Where a page of an extension's own is shown.
#[derive(Default)]
pub enum Room {
    #[default]
    Nowhere,
    Tab(Rc<Tab>),
    Popup(Rc<Popup>),
}

/// The way back to a script of an extension.
pub struct Reply(extension::Reply);

impl shared::Reply for Reply {
    fn finish(self, result: Result<Value>) {
        // As `answered` in `shim.js` reads it.
        let answer = match result {
            Ok(value) => json!({"value": value}),
            Err(why) => json!({"error": why.to_string()}),
        };
        self.0.finish(&answer.to_string());
    }
}

// ---- Starting ----

/// Starts the installed extensions, if there are any. Pages wait until they are there.
pub fn start(app: &Rc<Shared>) {
    let any = std::fs::read_dir(app.data.join("extensions")).is_ok_and(|mut folder| folder.next().is_some());
    let app = app.clone();
    if !any {
        return app.extensions.set_ready();
    }
    // WebKit always answers when it is asked for rules, but should it ever not, pages must still load.
    let late = Rc::downgrade(&app);
    glib::timeout_add_local_once(LONGEST_WAIT, move || {
        if let Some(app) = late.upgrade() {
            app.extensions.set_ready();
        }
    });
    glib::spawn_future_local(async move {
        shared::load(&app).await;
        app.extensions.set_ready();
        app.forget_old_rules().await;
    });
}

impl State {
    fn set_ready(&self) {
        self.ready.set(true);
        // Taken out first: what waited may load a page, which can come back here.
        let waiting = self.waiting.take();
        waiting.into_iter().for_each(|act| act());
    }

    /// Runs `act` once the extensions are there: at once, but for the first moments after a start.
    pub fn once_ready(&self, act: impl FnOnce() + 'static) {
        if self.ready.get() { act() } else { self.waiting.borrow_mut().push(Box::new(act)) }
    }

    /// The last window has closed: ends the pages that no window shows, or WebKit would still be at
    /// work as the program ends.
    pub fn end(&self) {
        self.close_popup();
        self.registry.running().iter().for_each(|rt| rt.stop_background());
    }

    pub fn close_popup(&self) {
        let popup = self.popup.take();
        if let Some(popup) = popup {
            popup.close();
        }
    }
}

impl Shared {
    /// WebKit, which the first extension starts if no page has yet.
    fn engine_now(&self) -> Result<&Engine> {
        if self.engine.get().is_none() {
            let window = self.windows.borrow().last().cloned().context("There is no window")?;
            window.engine();
        }
        self.engine.get().context("WebKit did not start")
    }

    /// The window and the tab that show this page. Also private ones.
    pub fn tab_showing(&self, page: usize) -> Option<(Rc<Browser>, Rc<Tab>)> {
        let windows = self.windows.borrow().clone();
        windows.into_iter().find_map(|window| {
            let tab = window.all.borrow().iter().find(|tab| tab.view().is_some_and(|view| view.id() == page)).cloned();
            tab.map(|tab| (window, tab))
        })
    }

    /// Has the pages of ordinary tabs tell what the running extensions want to hear, and no more.
    fn observe_pages(&self) {
        for window in self.windows.borrow().iter().filter(|window| !window.private) {
            for tab in window.all.borrow().iter() {
                if let Some(view) = tab.view() {
                    observe(window, tab, &view);
                }
            }
        }
    }
}

/// The parts of the engine that serve every extension. Once, when it starts.
pub fn attach(app: &Rc<Shared>, engine: &Engine) {
    engine.show_store_button(&store::sites::<Shared>());
    let weak = Rc::downgrade(app);
    extension::on_file_asked(move |asked| {
        let (Some(app), Some(view)) = (weak.upgrade(), View::by_id(asked.page)) else { return };
        glib::spawn_future_local(async move {
            let origin = Some(asked.origin.as_str()).filter(|origin| !origin.is_empty());
            // Dropped without an answer, it counts as not there.
            if let Ok(file) = pages::resource(&app, &view, &asked.uri, origin).await {
                asked.task.finish(&file);
            }
        });
    });
    let weak = Rc::downgrade(app);
    extension::on_store_message(move |message| {
        let Some(app) = weak.upgrade() else { return };
        let reply = Reply(message.reply);
        // The address of the page that is shown, not of one on its way.
        let place = app.tab_showing(message.page).and_then(|(_, tab)| store::place::<Shared>(&tab.view()?.shown()));
        let Some(place) = place else { return shared::Reply::finish(reply, Err(anyhow::anyhow!("Not an extension's page"))) };
        glib::spawn_future_local(async move {
            let state = store::asked(&app, &None, &place, &message.text).await;
            shared::Reply::finish(reply, Ok(state));
        });
    });
}

// ---- What an ordinary page says and does ----

/// A script of an extension posts something in the page of an ordinary tab.
fn heard(app: &Rc<Shared>, rt: &Rc<Runtime>, message: Message) {
    let tab = app.tab_showing(message.page).filter(|(window, _)| !window.private);
    match tab.and_then(|(_, tab)| Some((tab.id, tab.view()?))) {
        Some((id, view)) => rt.receive(app, &view, Some(id), &message.text, Reply(message.reply)),
        None => shared::Reply::finish(Reply(message.reply), Err(anyhow::anyhow!("Context closed"))),
    }
}

/// Has a page tell what running extensions want to hear of it. Only then, as it costs something
/// for all that a page loads.
pub fn observe(browser: &Browser, tab: &Tab, view: &View) {
    // An agent must not reach what extensions can, such as a password manager filling a login.
    if browser.private || tab.extension().is_some() || tab.accounts.agent.controlled() {
        return;
    }
    let running = browser.extensions.registry.running();
    view.observe_loads(running.iter().any(|rt| rt.has("webRequest")));
    if running.iter().any(|rt| rt.has("contextMenus") || rt.has("menus")) {
        view.extend_menu();
    }
}

/// Calls `act` for the extensions that see this tab.
fn each(browser: &Browser, tab: &Tab, act: impl Fn(&Rc<Shared>, &Rc<Runtime>, &Rc<View>)) {
    if browser.private || tab.extension().is_some() || tab.accounts.agent.controlled() {
        return;
    }
    let running = browser.extensions.registry.running();
    let Some(view) = tab.view().filter(|_| !running.is_empty()) else { return };
    running.iter().for_each(|rt| act(browser, rt, &view));
}

pub fn loaded(browser: &Browser, tab: &Tab, load: navigation::Load) {
    each(browser, tab, |app, rt, view| rt.loaded(app, view, tab.id, load));
}

/// The page went to another address without loading.
pub fn moved(browser: &Browser, tab: &Tab, old: &str, new: &str) {
    each(browser, tab, |app, rt, _| rt.moved(app, tab.id, old, new));
}

pub fn load_failed(browser: &Browser, tab: &Tab, uri: &str) {
    each(browser, tab, |app, rt, _| rt.load_failed(app, tab.id, uri));
}

/// A page did not get to its end: it failed, was stopped, or became a download. Later, as another
/// one may be on its way instead, which WebKit only knows after this call.
pub fn load_ended(browser: &Rc<Browser>, tab: &Rc<Tab>) {
    let (browser, tab) = (Rc::downgrade(browser), Rc::downgrade(tab));
    glib::idle_add_local_once(move || {
        let (Some(browser), Some(tab)) = (browser.upgrade(), tab.upgrade()) else { return };
        if !tab.view().is_some_and(|view| view.is_loading()) {
            each(&browser, &tab, |app, rt, _| rt.tell_status(app, tab.id, "complete"));
        }
    });
}

pub fn loads(browser: &Browser, tab: &Tab, load: &Load) {
    each(browser, tab, |app, rt, view| {
        if rt.follows(app, view, tab.id, &load.request) {
            match (load.stage, &load.response) {
                (Stage::Sent, _) => rt.request_sent(app, tab.id, &load.request),
                (Stage::Answered, Some(response)) => rt.request_answered(app, tab.id, &load.request, response),
                (Stage::Answered, None) => {}
                (stage, response) => rt.request_over(app, tab.id, &load.request, response.as_ref(), stage == Stage::Failed),
            }
        }
    });
}

/// What was in a menu, by the numbers its lines have, and which extension put it there.
pub type Choices = Vec<(Weak<Runtime>, Value)>;

pub fn menu(browser: &Browser, tab: &Tab, hit: &Hit) -> Vec<Line> {
    fn lines(rt: &Rc<Runtime>, entries: Vec<Entry>, choices: &mut Choices) -> Vec<Line> {
        let line = |entry| match entry {
            Entry::Separator => Line::Separator,
            Entry::Submenu(title, entries) => Line::Submenu(title, lines(rt, entries, choices)),
            Entry::Item { title, enabled, checked, info } => {
                choices.push((Rc::downgrade(rt), info));
                Line::Item { title, enabled, checked, number: choices.len() - 1 }
            }
        };
        entries.into_iter().map(line).collect()
    }
    let (all, choices) = (RefCell::new(vec![]), RefCell::new(Choices::new()));
    each(browser, tab, |_, rt, _| {
        if rt.has_menu(tab) {
            all.borrow_mut().extend(lines(rt, rt.menu(tab, Some(hit)), &mut choices.borrow_mut()));
        }
    });
    tab.menu_choices.replace(choices.take());
    all.take()
}

pub fn menu_chosen(browser: &Browser, tab: &Tab, number: usize) {
    let chosen = tab.menu_choices.borrow().get(number).cloned();
    if let Some((rt, info)) = chosen
        && let Some(rt) = rt.upgrade()
    {
        rt.click_menu(browser, tab.id, info);
    }
}

/// Opens a page with the headers extensions want there.
pub fn load(browser: &Browser, view: &View, uri: &str) {
    view.load_with(uri, &headers::wanted(&***browser, browser.private, uri));
}

/// Whether a page may go on to an address: not if a click there is for an extension's package, nor
/// without the headers an extension wants there. It is then asked for again.
pub fn may_go(browser: &Browser, tab: &Tab, to: &Going) -> bool {
    let app: &Rc<Shared> = browser;
    let Some(view) = tab.view().filter(|_| !tab.accounts.agent.controlled()) else { return true };
    let shown = view.shown();
    if to.clicked && !to.redirect && store::clicked(app, || None, &shown, to.uri) {
        return false;
    }
    if !to.whole_page || !headers::any(&**app, browser.private) {
        return true;
    }
    let (wanted, sent) = (headers::wanted(&**app, browser.private, to.uri), headers::present(&**app, browser.private, |name| to.header(name)));
    // A place in the page that is shown needs no request.
    let same_page = to.uri.contains('#') && to.uri.split('#').next() == shown.split('#').next();
    let again = if to.redirect { !sent.is_empty() && sent != wanted } else { sent.is_empty() && !wanted.is_empty() && !same_page && to.method() == "GET" };
    if again {
        // Later: WebKit is still asking about this one.
        let (view, uri) = (Rc::downgrade(&view), to.uri.to_string());
        glib::idle_add_local_once(move || {
            if let Some(view) = view.upgrade() {
                view.load_with(&uri, &wanted);
            }
        });
    }
    !again
}

// ---- An extension's own pages ----

/// What WebKit tells of a page of an extension that no tab shows: a popup, or the background page.
struct Alone {
    app: Weak<Shared>,
    /// The ID of the extension.
    id: String,
    popup: Option<Weak<Popup>>,
}

impl Alone {
    fn close_popup(&self) {
        let popup = self.popup.as_ref().and_then(Weak::upgrade);
        // Later: the page must not be freed while WebKit is still calling from inside it.
        glib::idle_add_local_once(move || {
            if let Some(popup) = popup {
                popup.close();
            }
        });
    }
}

impl Events for Alone {
    fn changed(&self) {}
    fn started(&self) {}

    fn arrived(&self) {
        if let Some(popup) = self.popup.as_ref().and_then(Weak::upgrade) {
            popup.page_arrives();
        }
    }

    fn finished(&self) {
        if let Some(popup) = self.popup.as_ref().and_then(Weak::upgrade) {
            popup.page_is_there();
        }
    }

    fn failed(&self, uri: &str, _: i32, why: &str) {
        eprintln!("R3DBrowser: a page of an extension did not load: {uri}: {why}");
    }

    fn crashed(&self) {
        self.close_popup();
        if self.popup.is_none()
            && let Some(app) = self.app.upgrade()
        {
            // The next thing that happens starts it again.
            let id = self.id.clone();
            glib::idle_add_local_once(move || {
                let rt = app.extensions.registry.active.borrow().get(&id).cloned();
                if let Some(rt) = rt {
                    rt.stop_background();
                }
            });
        }
    }

    fn may_go(&self, to: &Going) -> bool {
        to.whole_page && Own::allows(&self.id, to.uri)
    }

    fn new_page(&self, _: Ref, _: &crate::webkit::Opening) -> Option<Rc<View>> {
        None
    }

    fn close(&self) {
        self.close_popup();
    }

    fn key(&self, _: &MSG) {}

    fn ask(&self, _: &str, question: Question, answer: Answer) {
        let app = self.app.upgrade().filter(|_| self.popup.is_some());
        let rt = app.as_ref().and_then(|app| app.extensions.registry.active.borrow().get(&self.id).cloned());
        match (app.and_then(|app| app.front()), rt) {
            // Later: a window made while WebKit is still calling freezes the program.
            (Some(window), Some(rt)) => {
                glib::idle_add_local_once(move || dialogs::question(window.window(), &rt.name, question, answer).present());
            }
            _ => answer(None), // Nobody would know what a background page is asking about.
        }
    }

    fn enter_full_screen(&self, ready: Box<dyn FnOnce()>) {
        ready();
    }

    fn left_full_screen(&self) {}

    fn download(&self, _: &str, _: &str, _: i64, _: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)> {
        None
    }
}

/// A window that is never shown, for pages that are not to be seen.
fn nowhere() -> HWND {
    thread_local!(static WINDOW: HWND = {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a window of a class that Windows has ready, with a zero-terminated name.
        unsafe { CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 400, 400, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) }
    });
    WINDOW.with(|window| *window)
}

fn own_page(app: &Rc<Shared>, rt: &Rc<Runtime>, own: Own, room: Room) -> Result<Rc<View>> {
    let engine = app.engine_now()?;
    let store = rt.links.store.get_or_init(|| engine.own_store());
    let alone = |popup| Alone { app: Rc::downgrade(app), id: rt.id.clone(), popup };
    let (parent, events): (HWND, Rc<dyn Events>) = match &room {
        Room::Nowhere => (nowhere(), Rc::new(alone(None))),
        Room::Popup(popup) => (popup.hwnd(), Rc::new(alone(Some(Rc::downgrade(popup))))),
        Room::Tab(tab) => (tab.browser().context("The tab is closed")?.hwnd(), Rc::new(crate::tab::Link(Rc::downgrade(tab)))),
    };
    let (weak, owner) = (Rc::downgrade(rt), Rc::downgrade(app));
    let hear = move |message: Message| match (weak.upgrade(), owner.upgrade(), View::by_id(message.page)) {
        (Some(rt), Some(app), Some(view)) => rt.receive(&app, &view, None, &message.text, Reply(message.reply)),
        _ => shared::Reply::finish(Reply(message.reply), Err(anyhow::anyhow!("Context closed"))),
    };
    let (view, handler) = engine.own_page(&own, store, &rt.world, parent, events, hear);
    let mut open = rt.links.own.borrow_mut();
    open.retain(|(view, _)| view.strong_count() > 0);
    open.push((Rc::downgrade(&view), handler));
    Ok(view)
}

// ---- What the browser's windows call ----

/// Builds the buttons in a window's bar again. Without an extension there are none.
pub fn show_buttons(browser: &Rc<Browser>) {
    let any = !browser.private && !browser.extensions.registry.active.borrow().is_empty();
    if any || browser.extension_bar.is_visible() {
        toolbar::toolbar::<Shared>(browser, browser);
    }
    browser.extension_bar.set_visible(any);
}

/// Opens a new tab with the page an extension has for that, if the user chose one.
pub fn open_new_tab(browser: &Rc<Browser>, select: bool) -> bool {
    !browser.private && pages::open_new_tab::<Shared>(browser, browser, select)
}

pub fn window_event(browser: &Browser, name: &'static str) {
    if !browser.private {
        shared::window_event::<Shared>(browser, browser, name);
    }
}

pub fn created(browser: &Browser, tab: &Tab) {
    if !browser.private {
        shared::created::<Shared>(browser, browser, tab);
    }
}

pub fn closed(browser: &Browser, tab: &Tab) {
    if !browser.private {
        shared::closed::<Shared>(browser, browser, tab);
    }
}

pub fn activated(browser: &Rc<Browser>, tab: &Tab) {
    if !browser.private {
        shared::activated::<Shared>(browser, browser, tab);
    }
}
