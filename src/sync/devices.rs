//! The account's devices by name, and tabs sent from one of them to another. Both are records
//! like any other, sealed with the sync key: the server knows a device by a number and when it
//! was last seen, never by its name, and cannot tell what is sent or to which device.
//! docs/SYNC.md, "Devices and sent tabs", says what the records hold.
//!
//! A signed-in browser keeps one request open with the server, which answers when something
//! was stored for the account (or after 40 seconds, and is asked again). That is how a sent tab
//! arrives in a second or two. Signed out, none of this runs.
use super::api::{Api, Failure};
use super::crypto::Collection;
use super::keyring::{self, Secrets};
use super::{EVERY, account, engine};
use crate::app::App;
use anyhow::{Context, Result};
use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const DEVICES: &str = "devices";
pub const SENT: &str = "senttabs";
/// A sent tab that its device never fetched is dropped by the server after this long. Seconds.
const SENT_FOR: i64 = 30 * 24 * 3600;
/// How long the note that a record is gone stays on the server. Nobody needs it: a device reads
/// these two collections whole, and a record that is not there is not there.
const GONE_FOR: i64 = 24 * 3600;
const LONGEST_NAME: usize = 64;
const LONGEST_TITLE: usize = 200;
const LONGEST_ADDRESS: usize = 2000;
/// Tabs in one send.
pub const MOST_SENT: usize = 50;
/// Pages of records read in one go. Both collections are a handful of records.
const MOST_PAGES: usize = 20;
/// After the browser started or signed in, before it first asks: pages come back first.
const AFTER_START: Duration = Duration::from_secs(3);
/// After the server could not be reached or said it was busy. Doubles up to a sync's interval.
const RETRY: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// The server's number for the device's session.
    pub id: String,
    /// Empty when the device has not said, or the sync key is not here to read it.
    pub name: String,
    /// Unix seconds.
    pub seen: i64,
    pub current: bool,
}

impl Device {
    pub fn label(&self) -> &str {
        if self.name.is_empty() { "Unnamed device" } else { &self.name }
    }
}

/// A tab on its way to a device.
#[derive(Clone, Debug, PartialEq)]
pub struct SentTab {
    /// The device it is for, by the server's number.
    pub to: String,
    /// The name of the device it comes from.
    pub from: String,
    pub url: String,
    pub title: String,
}

fn cut(text: &str, most: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().to_string()
}

/// Whether an address can be sent to another device: a web page, of a length the others accept.
pub fn sendable(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://")) && url.len() <= LONGEST_ADDRESS
}

impl SentTab {
    pub fn new(to: &str, from: &str, url: &str, title: &str) -> Option<Self> {
        sendable(url).then(|| Self { to: to.into(), from: cut(from, LONGEST_NAME), url: url.into(), title: cut(title, LONGEST_TITLE) })
    }

    fn value(&self) -> Value {
        json!({ "to": self.to, "from": self.from, "url": self.url, "title": self.title })
    }

    /// Reads what another device sealed. That device holds the sync key, but what it sent is
    /// checked all the same: only a web address is ever opened.
    fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().unwrap_or_default();
        Self::new(text("to"), text("from"), text("url"), text("title")).filter(|tab| !tab.to.is_empty())
    }
}

/// What this computer is called on the account's other devices.
pub fn own_name(settings: &crate::settings::Settings) -> String {
    let chosen = cut(&settings.device_name, LONGEST_NAME);
    if chosen.is_empty() { default_name() } else { chosen }
}

pub fn default_name() -> String {
    cut(&format!("R3DBrowser on {}", glib::host_name()), LONGEST_NAME)
}

/// A record as it is uploaded: `value` under `natural`, or its deletion. `ttl` is in seconds.
fn upload(keys: &Collection, natural: &str, value: Option<&Value>, base: i64, ttl: Option<i64>, now: i64) -> Value {
    let id = keys.id(natural);
    let payload = engine::seal(keys, &id, Some(natural), value, now);
    let mut record = json!({ "id": id, "base": base, "deleted": value.is_none(), "payload": payload });
    if let Some(ttl) = ttl {
        record["ttl"] = ttl.into();
    }
    record
}

/// The records of a sent tab for each address and title, for the device `to`.
fn sent_uploads(keys: &Collection, to: &str, from: &str, tabs: &[(String, String)], now: i64) -> Vec<Value> {
    let tabs = tabs.iter().filter_map(|(url, title)| SentTab::new(to, from, url, title)).take(MOST_SENT);
    // Each under a random id of its own: sending a page twice is two tabs.
    tabs.map(|tab| upload(keys, &glib::uuid_string_random(), Some(&tab.value()), 0, Some(SENT_FOR), now)).collect()
}

/// A record that is there, as its device sealed it.
struct Opened {
    natural: String,
    modified: i64,
    value: Value,
}

/// The records of `fetched` that are there and can be read. Deleted ones, and whatever is not
/// what it claims to be, are left out.
fn readable(keys: &Collection, fetched: &[Value]) -> Vec<Opened> {
    let open = |record: &Value| {
        let (natural, value, _) = engine::open(keys, record).ok()?;
        Some(Opened { natural: natural?, modified: record["modified"].as_i64()?, value: value? })
    };
    fetched.iter().filter_map(open).collect()
}

/// The tabs among `fetched` that were sent to `device`, each with the record that takes it
/// off the server.
fn arrivals(keys: &Collection, fetched: &[Value], device: &str, now: i64) -> Vec<(String, SentTab, Value)> {
    let mine = readable(keys, fetched).into_iter().filter_map(|opened| Some((SentTab::read(&opened.value)?, opened)));
    mine.filter(|(tab, _)| tab.to == device)
        .map(|(tab, opened)| {
            let gone = upload(keys, &opened.natural, None, opened.modified, Some(GONE_FOR), now);
            (opened.natural, tab, gone)
        })
        .collect()
}

/// Everything the server has in a collection that is newer than `since`, and how far that goes.
async fn fetch(api: &Api, token: &str, collection: &str, mut since: i64) -> Result<(Vec<Value>, i64), Failure> {
    let mut records = Vec::new();
    for _ in 0..MOST_PAGES {
        let mut answer = api.get(&format!("/v1/sync/{collection}?since={since}"), Some(token)).await?;
        let page = answer["records"].as_array_mut().map(std::mem::take).unwrap_or_default();
        let reached = page.iter().filter_map(|r| r["modified"].as_i64()).fold(since, i64::max);
        let more = answer["more"].as_bool().unwrap_or(false) && reached > since;
        since = reached;
        records.extend(page);
        if !more {
            break;
        }
    }
    Ok((records, since))
}

/// Asks the server which devices are signed in and reads what they are called. Gives this one
/// its name there if it has none or another, and removes the names of devices that are gone.
pub async fn refresh(app: &Rc<App>, api: &Api, secrets: &Secrets) -> Result<()> {
    let token = &secrets.token;
    // The names before the list: a device that signs in meanwhile is then listed without a
    // name for a moment, where the other way round its name would be taken for a leftover.
    let named = match &secrets.sync_key {
        Some(key) => {
            let keys = Collection::new(key, DEVICES);
            let fetched = fetch(api, token, DEVICES, 0).await?.0;
            Some((readable(&keys, &fetched), keys))
        }
        None => None,
    };
    let answer = api.get("/v1/devices", Some(token)).await?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let listed = answer["devices"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut devices: Vec<Device> =
        listed.iter().map(|d| Device { id: text(&d["id"]), name: String::new(), seen: d["seen"].as_i64().unwrap_or(0) / 1000, current: d["current"] == true }).collect();

    if let Some((names, keys)) = named {
        let (own, now) = (own_name(&app.settings.borrow()), engine::now());
        let mut names: HashMap<String, (String, i64)> =
            names.into_iter().map(|n| (n.natural, (cut(n.value["name"].as_str().unwrap_or_default(), LONGEST_NAME), n.modified))).collect();
        let mut uploads = Vec::new();
        for device in &mut devices {
            let known = names.remove(&device.id);
            device.name = known.as_ref().map(|k| k.0.clone()).unwrap_or_default();
            if device.current && device.name != own {
                uploads.push(upload(&keys, &device.id, Some(&json!({ "name": own })), known.map_or(0, |k| k.1), None, now));
                device.name = own.clone();
            }
        }
        // What is left belongs to devices that signed out, or were signed out.
        uploads.extend(names.iter().map(|(id, (_, modified))| upload(&keys, id, None, *modified, Some(GONE_FOR), now)));
        if !uploads.is_empty() {
            // One that another device changed meanwhile is not written; the next look settles it.
            api.post(&format!("/v1/sync/{DEVICES}"), Some(token), json!({ "records": uploads })).await?;
        }
    }
    // This one first, then those seen last.
    devices.sort_by_key(|d| (!d.current, std::cmp::Reverse(d.seen)));
    if *app.sync.devices.borrow() != devices {
        app.sync.devices.replace(devices);
        super::notify(app);
    }
    Ok(())
}

/// The same, for whoever has no session at hand. Does nothing signed out.
pub async fn refresh_now(app: &Rc<App>) -> Result<()> {
    if !super::signed_in(app) {
        return Ok(());
    }
    let (api, secrets) = account::session().await?;
    refresh(app, &api, &secrets).await
}

/// The account's other devices, as of the last look. None in a private window's menus: the
/// caller leaves those out.
pub fn others(app: &App) -> Vec<Device> {
    app.sync.devices.borrow().iter().filter(|d| !d.current).cloned().collect()
}

/// Sends tabs, by address and title, to another device. Returns how many went.
pub async fn send(app: &Rc<App>, to: &str, tabs: &[(String, String)]) -> Result<usize> {
    let (api, secrets) = account::session().await?;
    let key = secrets.sync_key.context("Enter your password or recovery key first, to unlock your synced data.")?;
    let from = own_name(&app.settings.borrow());
    let records = sent_uploads(&Collection::new(&key, SENT), to, &from, tabs, engine::now());
    anyhow::ensure!(!records.is_empty(), "Only web pages can be sent.");
    let answer = api.post(&format!("/v1/sync/{SENT}"), Some(&secrets.token), json!({ "records": records })).await?;
    Ok(answer["stored"].as_object().map_or(0, |stored| stored.len()))
}

/// Fetches the tabs sent to this device since the last look, shows them, and takes them off
/// the server. Returns how far it has read, which is what to wait for news after.
async fn receive(app: &Rc<App>, api: &Api, token: &str) -> Result<i64> {
    let since = app.sync.sent_read.get();
    let (fetched, reached) = fetch(api, token, SENT, since).await?;
    if !fetched.is_empty() {
        // The key is looked up only now that there is something to open with it.
        let secrets = keyring::load().await?.filter(|s| s.token == token).context("signed out meanwhile")?;
        // Signed in with a passkey and not unlocked yet: what is there stays unread, to be
        // looked at again later, and at once when the key is given.
        let key = secrets.sync_key.context("the synced data is locked")?;
        if app.sync.devices.borrow().is_empty() {
            refresh(app, api, &secrets).await?;
        }
        // Without knowing which device this is, nothing can be told to be for it.
        let me = app.sync.devices.borrow().iter().find(|d| d.current).map(|d| d.id.clone()).context("the server does not list this device")?;
        let mut gone = Vec::new();
        for (id, tab, record) in arrivals(&Collection::new(&key, SENT), &fetched, &me, engine::now()) {
            gone.push(record);
            // Once, also when taking it off the server failed last time.
            if app.sync.arrived.borrow_mut().insert(id.clone()) {
                arrived(app, &id, &tab);
            }
        }
        if !gone.is_empty() {
            api.post(&format!("/v1/sync/{SENT}"), Some(token), json!({ "records": gone })).await?;
        }
    }
    app.sync.sent_read.set(reached);
    Ok(reached)
}

/// Shows a tab that another device sent: as a tab in the background of a window that is not
/// private, with a word about it, and as a notification on the desktop that leads to it.
fn arrived(app: &Rc<App>, id: &str, tab: &SentTab) {
    let from = if tab.from.is_empty() { "another device" } else { &tab.from };
    let title = if tab.title.is_empty() { crate::history::shown(&tab.url).0 } else { tab.title.clone() };
    let active = app.gtk.active_window();
    let windows: Vec<_> = app.windows.borrow().iter().filter(|w| !w.private).cloned().collect();
    let window = windows.iter().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(windows.first());
    if let Some(window) = window {
        window.add_sent_tab(&tab.url, &title);
        window.toast(&format!("Tab from {from}: {title}"));
    }
    let shown = gio::Notification::new(&format!("Tab from {from}"));
    shown.set_body(Some(&title));
    shown.set_default_action_and_target_value("app.sent-tab", Some(&tab.url.to_variant()));
    app.gtk.send_notification(Some(&format!("sent-{id}")), &shown);
}

/// Goes to a tab that was sent here, from its notification: the tab if it is still open, or
/// else the page again.
pub fn show_sent(app: &Rc<App>, url: &str) {
    if !sendable(url) {
        return;
    }
    let windows: Vec<_> = app.windows.borrow().iter().filter(|w| !w.private).cloned().collect();
    if windows.iter().any(|window| window.switch_to(url)) {
        return;
    }
    let window = windows.first().cloned().unwrap_or_else(|| app.open_window(false));
    window.add_sent_tab(url, url);
    window.switch_to(url);
}

/// Keeps asking the server whether a tab was sent here, for as long as the account is signed
/// in. One request at a time, answered when there is news or after a while without. Called
/// again, it starts over in place of the one before.
pub(super) fn watch(app: &Rc<App>) {
    let weak = Rc::downgrade(app);
    let task = glib::spawn_future_local(async move {
        glib::timeout_future(AFTER_START).await;
        let Ok(Some(secrets)) = keyring::load().await else { return };
        let (api, token, mut pause) = (Api::new(), secrets.token.clone(), RETRY);
        if let Some(app) = weak.upgrade() {
            // Who the other devices are, for the menus, before the first sync comes round.
            let _ = refresh(&app, &api, &secrets).await;
        }
        drop(secrets);
        // Whether there may be something to fetch: at first, and whenever the server says so.
        let mut look = true;
        loop {
            let Some(app) = weak.upgrade() else { return };
            let read = if look { receive(&app, &api, &token).await } else { Ok(app.sync.sent_read.get()) };
            drop(app);
            let waited = match read {
                Ok(since) => api.get(&format!("/v1/sync/{SENT}/wait?since={since}"), Some(&token)).await.map_err(Into::into),
                Err(e) => Err(e),
            };
            let failure = match waited {
                Ok(answer) => {
                    (look, pause) = (answer["changed"] == true, RETRY);
                    continue;
                }
                Err(e) => e.downcast::<Failure>().ok(),
            };
            if failure.as_ref().is_some_and(|f| f.is("signed_out")) {
                // A sync finds the same, and does what there is to do about it.
                if let Some(app) = weak.upgrade() {
                    glib::spawn_future_local(async move { drop(super::run(&app).await) });
                }
                return;
            }
            // Out of reach, busy, or an older server that knows no waiting: the tabs still
            // come, with the sync every quarter of an hour at the latest.
            let asked = match failure {
                Some(Failure::Refused { retry: Some(seconds), .. }) => Duration::from_secs(seconds),
                _ => Duration::ZERO,
            };
            glib::timeout_future(asked.max(pause).min(EVERY)).await;
            (look, pause) = (true, (pause * 2).min(EVERY));
        }
    });
    if let Some(old) = app.sync.watching.replace(Some(task)) {
        old.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::crypto::{self, un64};

    /// What the server would hand a device for a record another one uploaded.
    fn served(upload: &Value, modified: i64) -> Value {
        json!({ "id": upload["id"], "modified": modified, "deleted": upload["deleted"], "payload": upload["payload"] })
    }

    #[test]
    fn a_sent_tab_is_sealed_for_one_device_and_opened_only_by_it() {
        let key = crypto::random::<32>();
        let keys = Collection::new(&key, SENT);
        let tabs = [("https://example.org/read?x=1".to_string(), "Worth Reading".to_string()), ("file:///etc/passwd".to_string(), "No".to_string())];
        let sent = sent_uploads(&keys, "device-b", "Laptop", &tabs, 1000);
        assert_eq!(sent.len(), 1, "only web pages are sent");
        let record = &sent[0];
        // Thirty days, a new record, and nothing readable in what the server gets.
        assert_eq!((record["ttl"].as_i64(), record["base"].as_i64(), &record["deleted"]), (Some(30 * 24 * 3600), Some(0), &json!(false)));
        let wire = record.to_string();
        for secret in ["example.org", "Worth", "device-b", "Laptop"] {
            assert!(!wire.contains(secret), "{secret} is readable in {wire}");
        }
        let plain = un64(record["payload"].as_str().unwrap()).unwrap();
        assert!(!plain.windows(7).any(|w| w == b"example"));
        // Sending the same page again is another record.
        assert_ne!(sent_uploads(&keys, "device-b", "Laptop", &tabs, 1000)[0]["id"], record["id"]);

        let fetched = [served(record, 7)];
        let there = arrivals(&keys, &fetched, "device-b", 2000);
        assert_eq!(there.len(), 1);
        let (_, tab, gone) = &there[0];
        assert_eq!(*tab, SentTab { to: "device-b".into(), from: "Laptop".into(), url: "https://example.org/read?x=1".into(), title: "Worth Reading".into() });
        // What takes it off the server: the same record, deleted, based on the one that was read.
        assert_eq!((&gone["id"], &gone["deleted"], gone["base"].as_i64(), gone["ttl"].as_i64()), (&record["id"], &json!(true), Some(7), Some(24 * 3600)));
        // Once it is gone, nothing arrives.
        assert!(arrivals(&keys, &[served(gone, 8)], "device-b", 3000).is_empty());

        // Not for another device, not with another account's key, not from another collection.
        assert!(arrivals(&keys, &fetched, "device-a", 2000).is_empty());
        assert!(arrivals(&Collection::new(&crypto::random(), SENT), &fetched, "device-b", 2000).is_empty());
        assert!(arrivals(&Collection::new(&key, "tabs"), &fetched, "device-b", 2000).is_empty());
        // A server that moves it under another id, or says a live one is deleted, gets nowhere.
        let mut moved = fetched[0].clone();
        moved["id"] = keys.id("another").into();
        let mut deleted = fetched[0].clone();
        deleted["deleted"] = true.into();
        assert!(arrivals(&keys, &[moved, deleted], "device-b", 2000).is_empty());
    }

    #[test]
    fn only_web_addresses_arrive() {
        let keys = Collection::new(&crypto::random(), SENT);
        let forged = |value: Value| served(&upload(&keys, "id", Some(&value), 0, None, 1), 1);
        for url in ["javascript:alert(1)", "file:///home", "r3d://settings", "", "data:text/html,x"] {
            let record = forged(json!({ "to": "me", "from": "Laptop", "url": url, "title": "T" }));
            assert!(arrivals(&keys, &[record], "me", 2).is_empty(), "{url} arrived");
        }
        let long = format!("https://a.test/{}", "x".repeat(LONGEST_ADDRESS));
        assert!(arrivals(&keys, &[forged(json!({ "to": "me", "url": long }))], "me", 2).is_empty());
        // Names and titles are cut, and lose what is not text.
        let record = forged(json!({ "to": "me", "from": "L\n".repeat(100), "url": "https://a.test/", "title": "t".repeat(500) }));
        let tab = &arrivals(&keys, &[record], "me", 2)[0].1;
        assert_eq!((tab.from.chars().count(), tab.title.chars().count()), (LONGEST_NAME, LONGEST_TITLE));
        assert!(!tab.from.contains('\n'));
    }

    #[test]
    fn a_device_name_is_a_sealed_record_under_the_devices_number() {
        let key = crypto::random::<32>();
        let keys = Collection::new(&key, DEVICES);
        let record = upload(&keys, "0b6e-session", Some(&json!({ "name": "Wolf's Laptop" })), 0, None, 5);
        assert!(record.get("ttl").is_none());
        let wire = record.to_string();
        assert!(!wire.contains("Wolf") && !wire.contains("0b6e-session"), "{wire}");
        let read = readable(&keys, &[served(&record, 3)]);
        assert_eq!((read[0].natural.as_str(), read[0].modified, &read[0].value["name"]), ("0b6e-session", 3, &json!("Wolf's Laptop")));
        assert!(readable(&Collection::new(&key, SENT), &[served(&record, 3)]).is_empty());

        let mut settings = crate::settings::Settings::default();
        assert!(own_name(&settings).starts_with("R3DBrowser on "));
        settings.device_name = "  Den\tPC  ".into();
        assert_eq!(own_name(&settings), "DenPC");
    }
}
