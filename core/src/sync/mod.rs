//! R3D accounts and sync: bookmarks, history, logins, cards, addresses and open tabs, the same on
//! every computer signed in, encrypted before they leave this one. docs/SYNC.md has the protocol.
//!
//! Signed out, none of this runs or exists: no timer, no file, no look at the secrets.
//!
//! What is here is the same in every version of the browser. What differs (the HTTP client, where
//! secrets and logins are kept, which kinds of things there are at all) a version says as `Host`.
pub mod account;
pub mod api;
pub mod collections;
pub mod crypto;
pub mod devices;
mod engine;
pub mod merge;
mod mirror;
pub mod secrets;

use crate::history::Places;
use crate::logins::Entry;
use crate::settings::Settings;
use anyhow::{Result, bail};
use api::{Api, Client, Failure};
use collections::{Item, Logins};
use merge::{KINDS, Kind};
use secrets::Secrets;
use serde_json::Value;
use std::cell::{Cell, Ref, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const AFTER_START: Duration = Duration::from_secs(30);
const EVERY: Duration = Duration::from_secs(15 * 60);
const AFTER_A_CHANGE: Duration = Duration::from_secs(60);

/// The browser around sync: what each version has or does its own way.
pub trait Host: Sized + 'static {
    type Client: Client;
    /// The kinds of things this version keeps. The others are not synced here at all: what has no
    /// place in this version is missing in it, and must never count as deleted.
    const KINDS: &'static [Kind];

    fn sync(&self) -> &Sync;
    /// The profile. The history and the bookmarks are in its `browser.db`.
    fn data_dir(&self) -> &Path;
    fn settings(&self) -> Ref<'_, Settings>;
    /// Changes the settings, and keeps them.
    fn change(&self, edit: impl FnOnce(&mut Settings));
    fn places(&self) -> &Rc<Places>;
    /// A few words to the user, wherever they are looking.
    fn toast(&self, text: &str);

    /// `None` if there are none, or none that can still be opened: this device is signed out then.
    fn load_secrets(&self) -> impl Future<Output = Result<Option<Secrets>>>;
    fn save_secrets(&self, secrets: &Secrets) -> impl Future<Output = Result<()>>;
    fn clear_secrets(&self) -> impl Future<Output = Result<()>>;

    fn logins(&self) -> impl Future<Output = Result<Logins>>;
    /// Keeps each login with this password, or deletes it.
    fn change_logins(&self, changes: Vec<(Entry, Option<String>)>) -> impl Future<Output = Result<()>>;
    /// The passkeys, cards or addresses, for a version that has them among its `KINDS`.
    fn read(&self, kind: Kind) -> impl Future<Output = Result<Vec<Item>>> {
        async move { bail!("this version keeps no {}", kind.name()) }
    }
    fn apply(&self, kind: Kind, _changes: Vec<(String, Option<Value>)>) -> impl Future<Output = Result<()>> {
        async move { bail!("this version keeps no {}", kind.name()) }
    }

    /// The address and title of what is open in the browser's own windows. Never of private ones.
    fn open_tabs(&self) -> Vec<(String, String)>;
    /// Whether there is a way to show a tab that is sent here now. If not, it stays on the server.
    fn can_show_tabs(&self) -> bool {
        true
    }
    /// Opens tabs that other devices sent, by the id of their record, and says so. `left` more
    /// open at the next start.
    fn show_tabs(self: &Rc<Self>, tabs: &[(String, devices::SentTab)], left: usize);
}

/// What the browser keeps of sync while it runs. Empty while signed out.
#[derive(Default)]
pub struct Sync {
    pub running: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    soon: RefCell<Option<glib::SourceId>>,
    /// The tabs of the account's other devices, by device, as they sent them.
    pub others: RefCell<BTreeMap<String, Value>>,
    /// Set while signing out, when this device takes its list of tabs back.
    leaving: Cell<bool>,
    pub status: RefCell<Status>,
    /// The account's devices, this one first, as of the last look.
    pub devices: RefCell<Vec<devices::Device>>,
    /// What asks the server whether a tab was sent here.
    watching: RefCell<Option<glib::JoinHandle<()>>>,
    /// Counts the watchers started, so one that gave up clears only its own handle.
    watch_count: Cell<u64>,
    /// How far the sent tabs were read, by the server's clock.
    sent_read: Cell<i64>,
    /// Called after every sync and change of account, until they return false.
    watchers: RefCell<Vec<Box<dyn Fn() -> bool>>>,
}

#[derive(Default, Clone, Debug)]
pub struct Status {
    /// When the last sync finished without a problem, in Unix seconds.
    pub last: Option<i64>,
    pub problem: Option<String>,
    /// Signed in with a passkey, and the password or recovery key was not given yet.
    pub locked: bool,
}

thread_local! {
    /// What `changed` does while the browser is signed in.
    static CHANGED: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

pub fn signed_in<H: Host>(app: &Rc<H>) -> bool {
    !app.settings().sync_email.is_empty()
}

/// Called wherever something that syncs was changed on this device. Costs nothing signed out.
pub fn changed() {
    if let Some(changed) = CHANGED.with_borrow(|changed| changed.clone()) {
        changed();
    }
}

/// Syncs a while after a change, with whatever else changes until then.
fn sync_soon<H: Host>(app: &Rc<H>) {
    // What a sync itself writes is no news to send.
    if app.sync().running.get() || app.sync().soon.borrow().is_some() {
        return;
    }
    let weak = Rc::downgrade(app);
    let soon = glib::timeout_add_local_once(AFTER_A_CHANGE, move || {
        if let Some(app) = weak.upgrade() {
            app.sync().soon.take();
            glib::spawn_future_local(async move { drop(run(&app).await) });
        }
    });
    app.sync().soon.replace(Some(soon));
}

/// Starts syncing in the background if an account is signed in. Called once the browser is up,
/// and after signing in.
pub fn start<H: Host>(app: &Rc<H>) {
    if !signed_in(app) || app.sync().timer.borrow().is_some() {
        return;
    }
    let weak = Rc::downgrade(app);
    CHANGED.set(Some(Rc::new(move || {
        if let Some(app) = weak.upgrade() {
            sync_soon(&app);
        }
    })));
    let weak = Rc::downgrade(app);
    let again = move || {
        let Some(app) = weak.upgrade() else { return glib::ControlFlow::Break };
        glib::spawn_future_local(async move { drop(run(&app).await) });
        glib::ControlFlow::Continue
    };
    let first = glib::timeout_add_local_once(AFTER_START, {
        let again = again.clone();
        let weak = Rc::downgrade(app);
        move || {
            again();
            if let Some(app) = weak.upgrade() {
                app.sync().timer.replace(Some(glib::timeout_add_local(EVERY, again)));
            }
        }
    });
    app.sync().timer.replace(Some(first));
    devices::watch(app);
    // The other devices' tabs as of the last sync, for the menu.
    let weak = Rc::downgrade(app);
    let path = app.data_dir().join("sync.db");
    glib::spawn_future_local(async move {
        let read = gio::spawn_blocking(move || {
            let mirror = mirror::Mirror::open(&path)?;
            anyhow::Ok((mirror.tabs(engine::now())?, mirror.meta("last")))
        });
        let (Ok(Ok((tabs, last))), Some(app)) = (read.await, weak.upgrade()) else { return };
        let mut others = app.sync().others.borrow_mut();
        for (device, json) in tabs {
            if let Ok(value) = serde_json::from_str(&json) {
                others.entry(device).or_insert(value);
            }
        }
        let mut status = app.sync().status.borrow_mut();
        status.last = status.last.or(last.and_then(|last| last.parse().ok()));
    });
}

/// Forgets everything about the account on this device, except what was synced to it.
fn stop<H: Host>(app: &Rc<H>) {
    CHANGED.take();
    for timer in [app.sync().timer.take(), app.sync().soon.take()].into_iter().flatten() {
        timer.remove();
    }
    if let Some(watching) = app.sync().watching.take() {
        watching.abort();
    }
    app.sync().others.borrow_mut().clear();
    app.sync().devices.borrow_mut().clear();
    app.sync().sent_read.set(0);
    app.sync().status.take();
    mirror::delete(&app.data_dir().join("sync.db"));
    app.change(|s| {
        s.sync_email.clear();
        s.sync_session.clear();
    });
    notify(app);
}

/// Has `watcher` called after every sync and change of account, for as long as it returns true.
pub fn watch<H: Host>(app: &Rc<H>, watcher: impl Fn() -> bool + 'static) {
    app.sync().watchers.borrow_mut().push(Box::new(watcher));
}

pub fn notify<H: Host>(app: &Rc<H>) {
    let watchers = app.sync().watchers.take();
    let mut kept: Vec<_> = watchers.into_iter().filter(|watcher| watcher()).collect();
    // One may have been added meanwhile.
    kept.append(&mut app.sync().watchers.borrow_mut());
    app.sync().watchers.replace(kept);
}

/// The other devices of the account that have tabs open: name, then address and title of each.
pub fn other_devices<H: Host>(app: &Rc<H>) -> Vec<(String, Vec<(String, String)>)> {
    let others = app.sync().others.borrow();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let devices = others.values().map(|device| {
        let tabs = device["tabs"].as_array().map(Vec::as_slice).unwrap_or_default();
        (text(&device["name"]), tabs.iter().map(|tab| (text(&tab["url"]), text(&tab["title"]))).filter(|tab| !tab.0.is_empty()).collect::<Vec<_>>())
    });
    devices.filter(|(_, tabs)| !tabs.is_empty()).collect()
}

/// Syncs every collection that is switched on, now. Returns what to tell the user if it failed.
pub async fn run<H: Host>(app: &Rc<H>) -> Result<(), String> {
    if !signed_in(app) {
        return Err("Not signed in.".into());
    }
    if app.sync().running.replace(true) {
        return Ok(()); // One is under way and will do.
    }
    let result = run_all(app).await;
    app.sync().running.set(false);
    let problem = match &result {
        Ok(()) => None,
        Err(e) => Some(match e.downcast_ref::<Failure>() {
            Some(failure) => failure.to_string(),
            None => format!("{e:#}"),
        }),
    };
    if result.as_ref().is_err_and(|e| e.downcast_ref::<Failure>().is_some_and(|f| f.is("signed_out"))) {
        // Signed out from another device, or the password was reset, or what is kept of the
        // session here cannot be opened any more. Nothing on the server is touched.
        account::session_ended(app).await;
        app.toast("Sync was signed out on this computer. Sign in again in Settings.");
        return Err(problem.unwrap_or_default());
    }
    // The session is good. If what waits for sent tabs gave up, on the server's word that it
    // was not, it starts again.
    if app.sync().watching.borrow().is_none() && !result.as_ref().is_err_and(|e| e.downcast_ref::<Failure>().is_some()) {
        devices::watch(app);
    }
    {
        let mut status = app.sync().status.borrow_mut();
        if problem.is_none() {
            status.last = Some(engine::now() / 1000);
        }
        status.problem = problem.clone();
    }
    notify(app);
    problem.map_or(Ok(()), Err)
}

async fn run_all<H: Host>(app: &Rc<H>) -> Result<()> {
    let secrets = app.load_secrets().await?.filter(|s| !s.token.is_empty());
    let Some(secrets) = secrets else { return Err(Failure::Refused { status: 401, code: "signed_out".into(), retry: None }.into()) };
    let locked = secrets.sync_key.is_none();
    app.sync().status.borrow_mut().locked = locked;
    let Some(key) = secrets.sync_key else { bail!("Enter your password or recovery key to unlock your synced data.") };
    let api = Api::<H::Client>::new();
    let off = app.settings().sync_off.clone();
    let mut unreadable = 0;
    for (kind, name, ..) in KINDS.iter().filter(|kind| H::KINDS.contains(&kind.0) && !off.contains(kind.1)) {
        let done = engine::sync(app, &api, &secrets, key, *kind).await.map_err(|e| match e.downcast::<Failure>() {
            Ok(failure) => failure.into(),
            Err(e) => e.context(format!("Could not sync {name}")),
        })?;
        unreadable += done.unreadable;
    }
    // Who else is signed in, for the menus that send a tab. Not worth failing a sync over.
    let _ = devices::refresh(app, &api, &secrets).await;
    let path = app.data_dir().join("sync.db");
    let _ = gio::spawn_blocking(move || mirror::Mirror::open(&path)?.set_meta("last", &(engine::now() / 1000).to_string())).await;
    anyhow::ensure!(unreadable == 0, "{unreadable} synced items could not be read. They may be damaged on the server.");
    Ok(())
}
