//! R3D accounts and sync: bookmarks, history, logins, cards, addresses and open tabs, the same on
//! every computer signed in, encrypted before they leave this one. docs/SYNC.md has the protocol.
//!
//! Signed out, none of this runs or exists: no timer, no file, no look into the keyring.
pub mod account;
pub mod api;
mod collections;
pub mod crypto;
pub mod devices;
mod dialogs;
mod engine;
mod keyring;
mod merge;
mod mirror;
pub mod page;
#[cfg(test)]
mod tests;

use crate::app::App;
use api::Failure;
use gtk::glib;
use merge::KINDS;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

const AFTER_START: Duration = Duration::from_secs(30);
pub(crate) const EVERY: Duration = Duration::from_secs(15 * 60);
const AFTER_A_CHANGE: Duration = Duration::from_secs(60);

/// What the browser keeps of sync while it runs. Empty while signed out.
#[derive(Default)]
pub struct Sync {
    running: Cell<bool>,
    timer: RefCell<Option<glib::SourceId>>,
    soon: RefCell<Option<glib::SourceId>>,
    /// The tabs of the account's other devices, by device, as they sent them.
    pub(crate) others: RefCell<BTreeMap<String, Value>>,
    /// Set while signing out, when this device takes its list of tabs back.
    pub(crate) leaving: Cell<bool>,
    pub status: RefCell<Status>,
    /// The account's devices, this one first, as of the last look.
    pub(crate) devices: RefCell<Vec<devices::Device>>,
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
    /// The browser, while it is signed in: what `changed` reaches.
    static SIGNED_IN: RefCell<Weak<App>> = const { RefCell::new(Weak::new()) };
}

pub fn signed_in(app: &App) -> bool {
    !app.settings.borrow().sync_email.is_empty()
}

/// Called wherever something that syncs was changed on this device. Costs nothing signed out.
pub fn changed() {
    let Some(app) = SIGNED_IN.with(|app| app.borrow().upgrade()) else { return };
    // What a sync itself writes is no news to send.
    if app.sync.running.get() || app.sync.soon.borrow().is_some() {
        return;
    }
    let weak = Rc::downgrade(&app);
    let soon = glib::timeout_add_local_once(AFTER_A_CHANGE, move || {
        if let Some(app) = weak.upgrade() {
            app.sync.soon.take();
            glib::spawn_future_local(async move { drop(run(&app).await) });
        }
    });
    app.sync.soon.replace(Some(soon));
}

/// Starts syncing in the background if an account is signed in. Called once the browser is up,
/// and after signing in.
pub fn start(app: &Rc<App>) {
    if !signed_in(app) || app.sync.timer.borrow().is_some() {
        return;
    }
    SIGNED_IN.with(|signed_in| signed_in.replace(Rc::downgrade(app)));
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
                app.sync.timer.replace(Some(glib::timeout_add_local(EVERY, again)));
            }
        }
    });
    app.sync.timer.replace(Some(first));
    devices::watch(app);
    // The other devices' tabs as of the last sync, for the menu.
    let weak = Rc::downgrade(app);
    let path = app.data_dir.join("sync.db");
    glib::spawn_future_local(async move {
        let read = gtk::gio::spawn_blocking(move || {
            let mirror = mirror::Mirror::open(&path)?;
            anyhow::Ok((mirror.tabs(engine::now())?, mirror.meta("last")))
        });
        let (Ok(Ok((tabs, last))), Some(app)) = (read.await, weak.upgrade()) else { return };
        let mut others = app.sync.others.borrow_mut();
        for (device, json) in tabs {
            if let Ok(value) = serde_json::from_str(&json) {
                others.entry(device).or_insert(value);
            }
        }
        let mut status = app.sync.status.borrow_mut();
        status.last = status.last.or(last.and_then(|last| last.parse().ok()));
    });
}

/// Forgets everything about the account on this device, except what was synced to it.
fn stop(app: &Rc<App>) {
    SIGNED_IN.with(|signed_in| signed_in.take());
    for timer in [app.sync.timer.take(), app.sync.soon.take()].into_iter().flatten() {
        timer.remove();
    }
    if let Some(watching) = app.sync.watching.take() {
        watching.abort();
    }
    app.sync.others.borrow_mut().clear();
    app.sync.devices.borrow_mut().clear();
    app.sync.sent_read.set(0);
    app.sync.status.take();
    mirror::delete(&app.data_dir.join("sync.db"));
    app.change(|s| {
        s.sync_email.clear();
        s.sync_session.clear();
    });
    notify(app);
}

/// Has `watcher` called after every sync and change of account, for as long as it returns true.
pub fn watch(app: &App, watcher: impl Fn() -> bool + 'static) {
    app.sync.watchers.borrow_mut().push(Box::new(watcher));
}

fn notify(app: &App) {
    let watchers = app.sync.watchers.take();
    let mut kept: Vec<_> = watchers.into_iter().filter(|watcher| watcher()).collect();
    // One may have been added meanwhile.
    kept.append(&mut app.sync.watchers.borrow_mut());
    app.sync.watchers.replace(kept);
}

/// The other devices of the account that have tabs open: name, then address and title of each.
pub fn other_devices(app: &App) -> Vec<(String, Vec<(String, String)>)> {
    let others = app.sync.others.borrow();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let devices = others.values().map(|device| {
        let tabs = device["tabs"].as_array().map(Vec::as_slice).unwrap_or_default();
        (text(&device["name"]), tabs.iter().map(|tab| (text(&tab["url"]), text(&tab["title"]))).filter(|tab| !tab.0.is_empty()).collect::<Vec<_>>())
    });
    devices.filter(|(_, tabs)| !tabs.is_empty()).collect()
}

/// Syncs every collection that is switched on, now. Returns what to tell the user if it failed.
pub async fn run(app: &Rc<App>) -> Result<(), String> {
    if !signed_in(app) {
        return Err("Not signed in.".into());
    }
    if app.sync.running.replace(true) {
        return Ok(()); // One is under way and will do.
    }
    let result = run_all(app).await;
    app.sync.running.set(false);
    let problem = match &result {
        Ok(()) => None,
        Err(e) => Some(match e.downcast_ref::<Failure>() {
            Some(failure) => failure.to_string(),
            None => format!("{e:#}"),
        }),
    };
    if result.as_ref().is_err_and(|e| e.downcast_ref::<Failure>().is_some_and(|f| f.is("signed_out"))) {
        // Signed out from another device, or the password was reset. The sync key stays in the
        // keyring for signing in again; the session is over.
        account::session_ended(app).await;
        app.toast("Sync was signed out on this computer. Sign in again in Settings.");
        return Err(problem.unwrap_or_default());
    }
    // The session is good. If what waits for sent tabs gave up, on the server's word that it
    // was not, it starts again.
    if app.sync.watching.borrow().is_none() && !result.as_ref().is_err_and(|e| e.downcast_ref::<Failure>().is_some()) {
        devices::watch(app);
    }
    {
        let mut status = app.sync.status.borrow_mut();
        if problem.is_none() {
            status.last = Some(engine::now() / 1000);
        }
        status.problem = problem.clone();
    }
    notify(app);
    problem.map_or(Ok(()), Err)
}

async fn run_all(app: &Rc<App>) -> anyhow::Result<()> {
    let secrets = keyring::load().await?.filter(|s| !s.token.is_empty());
    let Some(secrets) = secrets else { return Err(Failure::Refused { status: 401, code: "signed_out".into(), retry: None }.into()) };
    let locked = secrets.sync_key.is_none();
    app.sync.status.borrow_mut().locked = locked;
    let Some(key) = secrets.sync_key else { anyhow::bail!("Enter your password or recovery key to unlock your synced data.") };
    let api = api::Api::new();
    let off = app.settings.borrow().sync_off.clone();
    let mut unreadable = 0;
    for (kind, name, ..) in KINDS.iter().filter(|kind| !off.contains(kind.1)) {
        let done = engine::sync(app, &api, &secrets, key, *kind).await.map_err(|e| match e.downcast::<Failure>() {
            Ok(failure) => failure.into(),
            Err(e) => e.context(format!("Could not sync {name}")),
        })?;
        unreadable += done.unreadable;
    }
    // Who else is signed in, for the menus that send a tab. Not worth failing a sync over.
    let _ = devices::refresh(app, &api, &secrets).await;
    let path = app.data_dir.join("sync.db");
    let _ = gtk::gio::spawn_blocking(move || mirror::Mirror::open(&path)?.set_meta("last", &(engine::now() / 1000).to_string())).await;
    anyhow::ensure!(unreadable == 0, "{unreadable} synced items could not be read. They may be damaged on the server.");
    Ok(())
}
