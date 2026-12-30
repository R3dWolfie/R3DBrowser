//! Control of tabs by an AI agent, as on Linux: the tools, their answers and the checks are the
//! shared ones of core/src/agent. Here is which tab an agent holds, what the user sees of it, and
//! the way in (pipe.rs). Tab grants live in the browser, never in the stdio adapter or a page.
//!
//! A controlled tab has a page made for it (`view_for`), in page processes that no other tab is in
//! and without anything of an extension, and what its page tells goes through driver.rs. Nothing is
//! filled into it: autofill.rs and passkeys.rs ask `controlled` first.
use crate::browser::Browser;
use crate::settings::Settings;
use crate::shared::Shared;
use crate::tab::Tab;
use crate::webkit::{Events, View};
use adw::prelude::*;
use anyhow::{Context, Result, ensure};
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_core::agent::{self as shared, DISABLED, NO_SHARING, protocol, web};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::rc::{Rc, Weak};

mod driver;
mod headless;
mod pipe;
#[cfg(test)]
mod tests;

use driver::{Driven, Grant, Watch};
pub use headless::{failed, headless, watch_parent};

/// What a tab keeps for this: the hold an agent has on it, if one has.
#[derive(Default)]
pub struct OfTab {
    grant: RefCell<Option<Rc<Grant>>>,
}

impl OfTab {
    /// Whether an agent drives the tab. Then nothing is filled into it, and no extension sees its page.
    pub fn controlled(&self) -> bool {
        self.grant.borrow().is_some()
    }

    fn grant(&self) -> Option<Rc<Grant>> {
        self.grant.borrow().clone()
    }
}

/// What a window keeps: the bar that says that the tab in front is controlled, and stops it.
pub struct OfWindow {
    bar: adw::Banner,
}

impl Default for OfWindow {
    fn default() -> Self {
        Self { bar: adw::Banner::builder().title("An agent is controlling this tab").button_label("Stop").build() }
    }
}

/// What the browser keeps: the pipe while agents are allowed, and who is connected, each with the
/// tab it has selected.
#[derive(Default)]
pub struct OfBrowser {
    server: RefCell<Option<pipe::Server>>,
    clients: RefCell<BTreeMap<u32, Option<u32>>>,
}

thread_local! {
    /// The browser, for what the threads of the pipe hand to the main one.
    static BROWSER: RefCell<Weak<Shared>> = RefCell::default();
}

/// A message in the window in front.
fn say(app: &Shared, text: &str) {
    let window = app.front().or_else(|| app.windows.borrow().last().cloned());
    if let Some(window) = window {
        window.notify(text, None);
    }
}

/// Opens or closes the pipe as the settings say. Closing it takes every tab back.
pub fn sync(app: &Rc<Shared>) {
    let state = &app.accounts.agent;
    if app.settings.borrow().agent_control {
        if state.server.borrow().is_some() {
            return;
        }
        BROWSER.set(Rc::downgrade(app));
        match pipe::Server::start(&app.data) {
            Ok(server) => drop(state.server.replace(Some(server))),
            Err(why) => say(app, &format!("Could not start agent control. {why:#}")),
        }
    } else if state.server.take().is_some() {
        state.clients.take();
        release(app, None);
    }
}

fn connected(app: &Shared, id: u32) -> bool {
    app.settings.borrow().agent_control && app.accounts.agent.clients.borrow().contains_key(&id)
}

/// What a connection says, on the main thread.
fn heard(heard: pipe::Heard) {
    let Some(app) = BROWSER.with_borrow(Weak::upgrade) else { return };
    let state = &app.accounts.agent;
    match heard {
        pipe::Heard::Came(id) => {
            if app.settings.borrow().agent_control && state.server.borrow().is_some() {
                state.clients.borrow_mut().insert(id, None);
            }
        }
        // Without an answer its connection ends, as when agents are no longer allowed.
        pipe::Heard::Calls(id, params, answer) if connected(&app, id) => {
            glib::spawn_future_local(async move {
                let mut selected = app.accounts.agent.clients.borrow().get(&id).copied().flatten();
                let value = shared::answer(&Agents(app.clone()), id, &mut selected, &params).await;
                if let Some(kept) = app.accounts.agent.clients.borrow_mut().get_mut(&id) {
                    *kept = selected;
                }
                let _ = answer.send(value);
            });
        }
        pipe::Heard::Calls(..) => {}
        pipe::Heard::Left(id) => {
            state.clients.borrow_mut().remove(&id);
            release(&app, Some(id));
        }
    }
}

// Never inherit a filled form, an opener, session history, or an old agent's timers.
fn replace_view(browser: &Rc<Browser>, tab: &Rc<Tab>, uri: &str) {
    tab.replace(uri, None);
    browser.mark_tab(tab);
    if browser.current().is_some_and(|front| Rc::ptr_eq(&front, tab)) {
        show(browser, tab);
        tab.wake();
    }
}

fn grant(browser: &Rc<Browser>, tab: &Rc<Tab>, id: u32) -> Result<Rc<Grant>> {
    let uri = tab.uri();
    ensure!(
        connected(browser, id) && !browser.private && !tab.accounts.agent.controlled() && tab.extension().is_none() && (uri.is_empty() || web(&uri)),
        "{NO_SHARING}"
    );
    let grant = Rc::new(Grant::new(id));
    tab.accounts.agent.grant.replace(Some(grant.clone()));
    replace_view(browser, tab, &uri);
    Ok(grant)
}

/// Ends an agent's hold on a tab without loading it again: for a tab that is about to become
/// something an agent is never told of.
fn end(tab: &Tab) {
    if let Some(grant) = tab.accounts.agent.grant.take() {
        grant.control.cancel();
    }
}

fn revoke(browser: &Rc<Browser>, tab: &Rc<Tab>) {
    let Some(grant) = tab.accounts.agent.grant.take() else { return };
    grant.control.cancel();
    let uri = tab.uri();
    replace_view(browser, tab, if web(&uri) { &uri } else { "" });
}

/// Takes back the tabs of one connection, or of all.
fn release(app: &Shared, owner: Option<u32>) {
    let windows = app.windows.borrow().clone();
    for browser in windows {
        let tabs = browser.all.borrow().clone();
        for tab in tabs {
            if tab.accounts.agent.grant().is_some_and(|grant| owner.is_none_or(|id| id == grant.control.owner)) {
                revoke(&browser, &tab);
            }
        }
    }
}

/// The page for a tab: one of the agent's kind if an agent holds the tab, or else as for any tab.
pub fn view_for(browser: &Rc<Browser>, tab: &Rc<Tab>, events: Rc<dyn Events>) -> Rc<View> {
    let Some(grant) = tab.accounts.agent.grant() else { return browser.view_for(tab, events) };
    if browser.private {
        // It was moved into a private window, and those are nobody's to look into.
        end(tab);
        return browser.view_for(tab, events);
    }
    // In its container, if it has one: the user's sign-ins there are what was shared.
    let container = tab.accounts.container.get().filter(|id| browser.containers().get(*id).is_some());
    let folder = container.map(|id| (id, browser.containers().dirs(id).0)).filter(|(_, folder)| std::fs::create_dir_all(folder).is_ok());
    let watch = Rc::new(Watch { tab: Rc::downgrade(tab), grant: grant.clone(), inner: events });
    let view = View::for_agent(browser.engine(), folder.as_ref().map(|(id, folder)| (*id, folder.as_path())), browser.hwnd(), watch);
    view.observe_loads(true); // For `wait_for` with `network_idle`.
    grant.control.attached();
    view
}

/// Puts the bar into a new window.
pub fn connect_window(browser: &Rc<Browser>, toolbar: &adw::ToolbarView) {
    let bar = &browser.accounts.agent.bar;
    toolbar.add_top_bar(bar);
    bar.connect_button_clicked(clone!(
        #[weak]
        browser,
        move |_| {
            if let Some(tab) = browser.current() {
                revoke(&browser, &tab);
            }
        }
    ));
}

/// Says above the page whether the tab in front is controlled. Nothing drawn over a page shows,
/// so the bar pushes the page down, as the note does.
pub fn show(browser: &Browser, tab: &Tab) {
    browser.accounts.agent.bar.set_revealed(tab.accounts.agent.controlled() && !browser.private);
}

/// A switch that sets something as soon as it is flipped.
fn switch(title: &str, subtitle: &str, on: bool, set: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
    row.connect_active_notify(move |row| set(row.is_active()));
    row
}

/// Agent Control: whether agents are allowed, and sharing the tab in front with one that is
/// connected. A window of its own, as a dialog inside the browser's would be behind the page.
pub fn preferences(browser: &Rc<Browser>) {
    if browser.private || headless() {
        return browser.notify("Open Agent Control in a regular window.", None);
    }
    let layout = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(16).margin_start(20).margin_end(20).margin_top(12).margin_bottom(24).build();
    let toolbar = adw::ToolbarView::builder().content(&layout).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let window = adw::Window::builder().transient_for(browser.window()).modal(true).title("Agent Control").default_width(460).resizable(false).content(&toolbar).build();
    let enabled = browser.settings.borrow().agent_control;
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let app: &Rc<Shared> = browser;
    list.append(&switch("Allow local agents", "Agents can use your signed-in sites in tabs they open. Only connect clients you trust.", enabled, {
        let (app, window) = (app.clone(), window.downgrade());
        move |on| {
            app.change(|s| {
                s.agent_control = on;
                s.agent_search &= on;
            });
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    }));
    if enabled {
        let search = browser.settings.borrow().agent_search;
        list.append(&switch("Allow history and bookmark search", "All connected agents can search saved web addresses and titles.", search, {
            let app = app.clone();
            move |on| app.change(|s| s.agent_search = on)
        }));
    }
    layout.append(&list);
    if enabled
        && let Some(tab) = browser.current()
        && !tab.accounts.agent.controlled()
    {
        let clients: Vec<u32> = app.accounts.agent.clients.borrow().keys().copied().collect();
        let message = if clients.is_empty() {
            "To share this tab, ask your agent to list tabs, then reopen Agent Control."
        } else {
            "Sharing or stopping reloads this tab and clears its form data and back history. Don’t enter passwords while sharing."
        };
        layout.append(&gtk::Label::builder().label(message).wrap(true).xalign(0.0).build());
        for id in clients {
            let button = gtk::Button::with_label(&format!("Share this tab with agent {id}"));
            button.connect_clicked(clone!(
                #[weak]
                browser,
                #[weak]
                tab,
                #[weak]
                window,
                move |_| {
                    if let Err(why) = grant(&browser, &tab, id) {
                        browser.notify(&why.to_string(), None);
                    }
                    window.close();
                }
            ));
            layout.append(&button);
        }
    }
    window.present();
}

/// A controlled tab, with its window and the hold on it as they were when it was found.
type Held = (Rc<Browser>, Rc<Tab>, Rc<Grant>);

/// The browser as the shared tools see it.
struct Agents(Rc<Shared>);

impl shared::Host for Agents {
    type Tab = Held;
    type Dialog = driver::Asked;
    type Page = Driven;

    fn connected(&self, owner: u32) -> bool {
        connected(&self.0, owner)
    }

    fn may_search(&self) -> bool {
        self.0.settings.borrow().agent_search && !headless()
    }

    fn database(&self) -> std::path::PathBuf {
        self.0.data.join("browser.db")
    }

    fn tabs(&self) -> Vec<Held> {
        let mut held = Vec::new();
        let windows = self.0.windows.borrow().clone();
        for browser in windows {
            let tabs = browser.all.borrow().clone();
            for tab in tabs {
                if let Some(grant) = tab.accounts.agent.grant() {
                    held.push((browser.clone(), tab, grant));
                }
            }
        }
        held
    }

    fn control(&self, (_, _, grant): &Held) -> Rc<shared::Control<driver::Asked>> {
        grant.control.clone()
    }

    fn private(&self, (browser, _, _): &Held) -> bool {
        browser.private
    }

    /// Where the page is, by the page itself: the tab learns of it a moment later.
    fn uri(&self, (_, tab, _): &Held) -> String {
        let shown = tab.view().filter(|_| !tab.failed()).map(|view| view.uri());
        shown.filter(|uri| !uri.is_empty()).unwrap_or_else(|| tab.uri())
    }

    fn title(&self, (_, tab, _): &Held) -> String {
        let shown = tab.view().filter(|_| !tab.failed()).map(|view| view.title());
        shown.filter(|title| !title.is_empty()).unwrap_or_else(|| tab.page().title().into())
    }

    fn open(&self, owner: u32) -> Result<Held> {
        // Never in a private window. With none but those open, in a new one.
        let any = self.0.windows.borrow().last().cloned();
        let browser = self.0.front().or_else(|| any.map(|window| window.open_window(false))).context("No browser window is open")?;
        let tab = browser.add_tab("", None);
        if headless() {
            tab.set_muted(true); // Nobody would know where the sound comes from.
        }
        let grant = grant(&browser, &tab, owner)?;
        Ok((browser, tab, grant))
    }

    fn close(&self, (browser, tab, _): &Held) {
        browser.close_page(tab.page());
    }

    fn show(&self, (browser, tab, _): &Held) {
        browser.show_tab(tab);
        browser.present();
    }

    fn in_front(&self, (browser, tab, _): &Held) -> bool {
        browser.current().is_some_and(|front| Rc::ptr_eq(&front, tab))
    }

    fn page(&self, (browser, tab, grant): &Held, make: bool) -> Option<Driven> {
        if tab.view().is_none() && make {
            tab.show(|_| {}); // The page, with nothing in it yet.
        }
        Some(Driven { view: tab.view()?, grant: grant.clone(), browser: browser.clone() })
    }

    fn holds(&self, (_, tab, grant): &Held, page: &Driven) -> bool {
        tab.accounts.agent.grant().is_some_and(|now| Rc::ptr_eq(&now, grant)) && tab.view().is_some_and(|now| Rc::ptr_eq(&now, &page.view))
    }
}

/// Starts the browser for an adapter that found none, which the user sees and can allow agents in.
fn start(data: &Path) -> Result<()> {
    // It must not hold on to what the adapter's client reads and writes.
    pipe::keep_to_ourselves(&io::stdin());
    pipe::keep_to_ourselves(&io::stdout());
    pipe::keep_to_ourselves(&io::stderr());
    let nothing = std::process::Stdio::null;
    std::process::Command::new(std::env::current_exe()?).stdin(nothing()).stdout(nothing()).stderr(nothing()).spawn().context("Could not start R3DBrowser")?;
    ensure!(Settings::load(&data.join("settings.json")).agent_control, "{DISABLED}");
    Ok(())
}

/// `R3DBrowser --mcp`: speaks MCP on its input and output for one client, and hands each call of
/// a tool to the browser with this data folder, which it starts if none runs. With `--headless` to
/// a browser of its own, which nobody sees and which ends with it.
pub fn stdio(data: &Path, headless: bool) -> glib::ExitCode {
    let mut browser: Option<(std::fs::File, Option<headless::Instance>)> = None;
    let result = protocol::serve(io::stdin().lock(), io::stdout().lock(), env!("CARGO_PKG_VERSION"), |params| {
        if browser.is_none() {
            browser = Some(if headless { headless::start(data)? } else { (pipe::connect(data, || start(data))?, None) });
        }
        let (pipe, own) = browser.as_mut().unwrap();
        let waiting = own.as_ref().and_then(headless::Instance::answers_in_time);
        let result = shared::exchange(pipe, params);
        drop(waiting);
        if result.is_err() {
            browser = None;
        }
        result.context("Browser disconnected. Check Agent Control and call list_tabs again")
    });
    match result {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("MCP stdio failed. {why:#}");
            glib::ExitCode::FAILURE
        }
    }
}
