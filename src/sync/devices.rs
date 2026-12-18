//! The account's devices by name, and tabs sent from one of them to another. Both are records
//! like any other, sealed with the sync key: the server knows a device by a number and when it
//! was last seen, never by its name, and cannot read what is sent. It can tell that a record
//! was stored and which device deleted it, and so guess who a tab was for; see docs/SYNC.md,
//! "Devices and sent tabs", for that and for what the records hold.
//!
//! A signed-in browser keeps one request open with the server, which answers when something
//! was stored for the account (or after 40 seconds, and is asked again). That is how a sent tab
//! arrives in a second or two. Signed out, none of this runs.
//!
//! The server is not trusted with any of it. Which device this is comes from what it was told
//! when it signed in, not from the list; a name is removed only by the device it belongs to or
//! by the user signing that device out; a tab is shown once, however often its record comes back.
use super::api::{Api, Failure};
use super::crypto::Collection;
use super::keyring::{self, Secrets};
use super::mirror::Mirror;
use super::{EVERY, account, engine};
use crate::app::App;
use anyhow::{Context, Result, anyhow};
use gtk::prelude::*;
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

const DEVICES: &str = "devices";
pub const SENT: &str = "senttabs";
const DAY: i64 = 24 * 3600;
/// A sent tab that its device never fetched is dropped by the server after this long. Seconds.
const SENT_FOR: i64 = 30 * DAY;
/// A device's name lasts this long on the server, and the device writes it again when it is
/// this old. One that is never seen again takes its name with it; nobody else removes it.
const NAME_FOR: i64 = 30 * DAY;
const NAME_RENEWED: i64 = 7 * DAY;
/// How long the note that a record is gone stays on the server. Nobody needs it: a device reads
/// these two collections whole, and a record that is not there is not there.
const GONE_FOR: i64 = DAY;
const LONGEST_NAME: usize = 64;
const LONGEST_TITLE: usize = 200;
const LONGEST_ADDRESS: usize = 2000;
/// Tabs in one send.
pub const MOST_SENT: usize = 50;
/// Tabs opened in one look, whatever the server hands over. The rest wait for the next start.
const MOST_OPENED: usize = 50;
/// More tabs than this at once are announced together, not one by one.
const EACH_ANNOUNCED: usize = 3;
/// Pages of records read in one go. Both collections are a handful of records.
const MOST_PAGES: usize = 20;
/// What a record holds is filled up to a multiple of this many bytes, so that its size on the
/// server says little about how long an address or a name is.
const SENT_BUCKET: usize = 512;
const NAME_BUCKET: usize = 128;
/// After the browser started or signed in, before it first asks: pages come back first.
const AFTER_START: Duration = Duration::from_secs(3);
/// After the server could not be reached or said it was busy. Doubles up to a sync's interval.
const RETRY: Duration = Duration::from_secs(60);
/// How long a session has to stay ended before this device takes itself for signed out.
const SIGNED_OUT_FOR: Duration = Duration::from_secs(5);
/// Between two looks at least, whatever the server says: one that always has news must not
/// keep the browser asking without pause.
const BETWEEN_LOOKS: Duration = Duration::from_secs(1);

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

/// Characters that turn the direction of the text around them: a name or title with them
/// could read as something else than it is.
fn turns_text(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn cut(text: &str, most: usize) -> String {
    text.chars().filter(|c| !c.is_control() && !turns_text(*c)).take(most).collect::<String>().trim().to_string()
}

/// Text for a desktop notification, whose service may read `<b>` and `&amp;` as markup: the
/// three characters that markup is made of give way to ones that only look like them.
fn unmarked(text: &str) -> String {
    let plain = |c| match c {
        '<' => '‹',
        '>' => '›',
        '&' => '＆',
        c => c,
    };
    text.chars().map(plain).collect()
}

/// Whether an address can be sent to another device: a web page, of a length the others
/// accept, and written as addresses are, without spaces or characters that do not show.
pub fn sendable(url: &str) -> bool {
    let web = url.starts_with("http://") || url.starts_with("https://");
    web && url.len() <= LONGEST_ADDRESS && !url.chars().any(|c| c.is_control() || c.is_whitespace() || turns_text(c))
}

impl SentTab {
    pub fn new(to: &str, from: &str, url: &str, title: &str) -> Option<Self> {
        sendable(url).then(|| Self { to: to.into(), from: cut(from, LONGEST_NAME), url: url.into(), title: cut(title, LONGEST_TITLE) })
    }

    fn value(&self) -> Value {
        padded(json!({ "to": self.to, "from": self.from, "url": self.url, "title": self.title }), SENT_BUCKET)
    }

    /// Reads what another device sealed. That device holds the sync key, but what it sent is
    /// checked all the same: only a web address is ever opened.
    fn read(value: &Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().unwrap_or_default();
        Self::new(text("to"), text("from"), text("url"), text("title")).filter(|tab| !tab.to.is_empty())
    }
}

/// The value with a `pad` of spaces that brings it, written out, to a multiple of `bucket` bytes.
fn padded(mut value: Value, bucket: usize) -> Value {
    value["pad"] = "".into();
    let short = value.to_string().len() % bucket;
    value["pad"] = " ".repeat((bucket - short) % bucket).into();
    value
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
fn upload(keys: &Collection, natural: &str, value: Option<&Value>, base: i64, ttl: i64, now: i64) -> Value {
    let id = keys.id(natural);
    let payload = engine::seal(keys, &id, Some(natural), value, now);
    json!({ "id": id, "base": base, "deleted": value.is_none(), "payload": payload, "ttl": ttl })
}

/// The records of a sent tab for each address and title, for the device `to`.
fn sent_uploads(keys: &Collection, to: &str, from: &str, tabs: &[(String, String)], now: i64) -> Vec<Value> {
    let tabs = tabs.iter().filter_map(|(url, title)| SentTab::new(to, from, url, title)).take(MOST_SENT);
    // Each under a random id of its own: sending a page twice is two tabs.
    tabs.map(|tab| upload(keys, &glib::uuid_string_random(), Some(&tab.value()), 0, SENT_FOR, now)).collect()
}

/// A record that is there, as its device sealed it.
struct Opened {
    natural: String,
    modified: i64,
    /// When its device sealed it, by that device's clock, in milliseconds.
    sealed: i64,
    value: Value,
}

/// The records of `fetched` that are there and can be read. Deleted ones, and whatever is not
/// what it claims to be, are left out.
fn readable(keys: &Collection, fetched: &[Value]) -> Vec<Opened> {
    let open = |record: &Value| {
        let (natural, value, sealed) = engine::open(keys, record).ok()?;
        Some(Opened { natural: natural?, modified: record["modified"].as_i64()?, sealed, value: value? })
    };
    fetched.iter().filter_map(open).collect()
}

/// A tab that was sent here: the id of its record, the tab, and the record that takes it off the server.
type Arrival = (String, SentTab, Value);

/// The tabs among `fetched` that were sent to `device`. One sealed longer ago than a sent tab
/// lasts is left out: the server dropped it long since, and if it is handed over all the same,
/// it is an old record played again. So is one sealed more than a day from now: no clock is
/// that wrong, and a tab dated far ahead would still pass for new when the note that it was
/// shown is long gone.
fn arrivals(keys: &Collection, fetched: &[Value], device: &str, now: i64) -> Vec<Arrival> {
    let (oldest, newest) = (now - (SENT_FOR + DAY) * 1000, now + DAY * 1000);
    let live = readable(keys, fetched).into_iter().filter(|opened| opened.sealed >= oldest && opened.sealed <= newest);
    let mine = live.filter_map(|opened| Some((SentTab::read(&opened.value)?, opened))).filter(|(tab, _)| !device.is_empty() && tab.to == device);
    let arrival = |(tab, opened): (SentTab, Opened)| {
        let gone = upload(keys, &opened.natural, None, opened.modified, GONE_FOR, now);
        (opened.natural, tab, gone)
    };
    mine.map(arrival).collect()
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

/// The server's number for this device, as it was told when it signed in.
fn this_device(app: &App) -> String {
    app.settings.borrow().sync_session.clone()
}

/// What to upload so that this device's name on the server is `own`: nothing while the record
/// there says so and is not old.
fn own_upload(keys: &Collection, me: &str, own: &str, known: Option<&Opened>, now: i64) -> Option<Value> {
    let fresh = |known: &&Opened| known.value["name"] == own && known.sealed <= now && now - known.sealed < NAME_RENEWED * 1000;
    if me.is_empty() || known.filter(fresh).is_some() {
        return None;
    }
    Some(upload(keys, me, Some(&padded(json!({ "name": own }), NAME_BUCKET)), known.map_or(0, |k| k.modified), NAME_FOR, now))
}

/// Asks the server which devices are signed in and reads what they are called. Writes this
/// one's name there if it is missing, another, or old. Nobody else's record is touched: what
/// the list says is shown, and decides nothing.
pub async fn refresh(app: &Rc<App>, api: &Api, secrets: &Secrets) -> Result<()> {
    let token = &secrets.token;
    let answer = api.get("/v1/devices", Some(token)).await?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let listed = answer["devices"].as_array().map(Vec::as_slice).unwrap_or_default();
    if this_device(app).is_empty() {
        // Signed in by a version that did not keep the number: the server's word is taken
        // for it this once, and kept.
        let current = listed.iter().find(|d| d["current"] == true).map(|d| text(&d["id"])).unwrap_or_default();
        app.change(|s| s.sync_session = current);
    }
    let me = this_device(app);
    let device = |d: &Value| Device { current: d["id"] == me.as_str(), id: text(&d["id"]), name: String::new(), seen: d["seen"].as_i64().unwrap_or(0) / 1000 };
    let mut devices: Vec<Device> = listed.iter().map(device).collect();

    if let Some(key) = &secrets.sync_key {
        let keys = Collection::new(key, DEVICES);
        let names: HashMap<String, Opened> = readable(&keys, &fetch(api, token, DEVICES, 0).await?.0).into_iter().map(|n| (n.natural.clone(), n)).collect();
        for device in &mut devices {
            device.name = names.get(&device.id).map(|n| cut(n.value["name"].as_str().unwrap_or_default(), LONGEST_NAME)).unwrap_or_default();
        }
        let own = own_name(&app.settings.borrow());
        if let Some(record) = own_upload(&keys, &me, &own, names.get(&me), engine::now()) {
            // If another device wrote there meanwhile it is not written; the next look settles it.
            api.post(&format!("/v1/sync/{DEVICES}"), Some(token), json!({ "records": [record] })).await?;
            devices.iter_mut().filter(|d| d.current).for_each(|d| d.name = own.clone());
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

/// Takes the names of devices off the server: of this one as it signs out, or of those the
/// user signs out from here. Never on the server's word that a device is gone.
pub(super) async fn forget(api: &Api, secrets: &Secrets, which: impl Fn(&str) -> bool) -> Result<()> {
    let Some(key) = &secrets.sync_key else { return Ok(()) };
    let keys = Collection::new(key, DEVICES);
    let names = readable(&keys, &fetch(api, &secrets.token, DEVICES, 0).await?.0);
    let now = engine::now();
    let gone: Vec<Value> = names.iter().filter(|n| which(&n.natural)).map(|n| upload(&keys, &n.natural, None, n.modified, GONE_FOR, now)).collect();
    if !gone.is_empty() {
        api.post(&format!("/v1/sync/{DEVICES}"), Some(&secrets.token), json!({ "records": gone })).await?;
    }
    Ok(())
}

/// The account's other devices that a tab can be sent to, as of the last look: those that
/// gave themselves a name, which only a device with the sync key can. None in a private
/// window's menus: the caller leaves those out.
pub fn others(app: &App) -> Vec<Device> {
    app.sync.devices.borrow().iter().filter(|d| !d.current && !d.name.is_empty()).cloned().collect()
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

/// Of the tabs that arrived, those to show now, and how many are left for another time. Tabs
/// shown before are not among either. `unseen` are the ids that were never shown.
fn to_show(arrived: &[Arrival], unseen: &HashSet<String>) -> (Vec<(String, SentTab)>, usize) {
    let new = || arrived.iter().filter(|(id, ..)| unseen.contains(id));
    let left = new().count().saturating_sub(MOST_OPENED);
    (new().take(MOST_OPENED).map(|(id, tab, _)| (id.clone(), tab.clone())).collect(), left)
}

async fn mirror<T: Send + 'static>(app: &App, work: impl FnOnce(Mirror) -> Result<T> + Send + 'static) -> Result<T> {
    let path = app.data_dir.join("sync.db");
    gio::spawn_blocking(move || work(Mirror::open(&path)?)).await.map_err(|_| anyhow!("a background task stopped unexpectedly"))?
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
        if this_device(app).is_empty() {
            refresh(app, api, &secrets).await?;
        }
        let now = engine::now();
        let arrived = arrivals(&Collection::new(&key, SENT), &fetched, &this_device(app), now);
        // Which of them were never shown is kept on disk: a record that comes back, at the
        // next start say, opens nothing a second time.
        let ids: Vec<String> = arrived.iter().map(|a| a.0.clone()).collect();
        let unseen: HashSet<String> = mirror(app, move |mirror| mirror.unseen(&ids, now)).await?.into_iter().collect();
        let (show, left) = to_show(&arrived, &unseen);
        // Noted before they are shown: rather a tab lost to a crash than one opened over and over.
        let (ids, until) = (show.iter().map(|s| s.0.clone()).collect::<Vec<_>>(), now + (SENT_FOR + 2 * DAY) * 1000);
        mirror(app, move |mut mirror| mirror.saw(&ids, until)).await?;
        announce(app, &show, left);
        // Off the server: those shown now and those shown before. What is left for another
        // time stays there.
        let now_shown: HashSet<&String> = show.iter().map(|s| &s.0).collect();
        let gone: Vec<&Value> = arrived.iter().filter(|a| !unseen.contains(&a.0) || now_shown.contains(&a.0)).map(|a| &a.2).collect();
        if !gone.is_empty() {
            api.post(&format!("/v1/sync/{SENT}"), Some(token), json!({ "records": gone })).await?;
        }
    }
    app.sync.sent_read.set(reached);
    Ok(reached)
}

/// Shows the tabs that other devices sent: as tabs in the background of a window that is not
/// private, with a word about them, and as a notification on the desktop that leads to them.
/// A few are announced one by one, many together.
fn announce(app: &Rc<App>, tabs: &[(String, SentTab)], left: usize) {
    let active = app.gtk.active_window();
    let windows: Vec<_> = app.windows.borrow().iter().filter(|w| !w.private).cloned().collect();
    let window = windows.iter().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(windows.first());
    let title = |tab: &SentTab| if tab.title.is_empty() { crate::history::shown(&tab.url).0 } else { tab.title.clone() };
    let from = |tab: &SentTab| if tab.from.is_empty() { "another device".to_string() } else { tab.from.clone() };
    let notify = |id: &str, heading: &str, body: &str, url: &str| {
        let shown = gio::Notification::new(&unmarked(heading));
        shown.set_body(Some(&unmarked(body)));
        shown.set_default_action_and_target_value("app.sent-tab", Some(&url.to_variant()));
        app.gtk.send_notification(Some(&format!("sent-{id}")), &shown);
    };
    for (_, tab) in tabs {
        if let Some(window) = window {
            window.add_sent_tab(&tab.url, &title(tab));
        }
    }
    let Some((first_id, first)) = tabs.first() else { return };
    if tabs.len() <= EACH_ANNOUNCED && left == 0 {
        for (id, tab) in tabs {
            if let Some(window) = window {
                window.toast(&format!("Tab from {}: {}", from(tab), title(tab)));
            }
            notify(id, &format!("Tab from {}", from(tab)), &title(tab), &tab.url);
        }
        return;
    }
    let mut words = format!("{} tabs arrived from your other devices", tabs.len());
    if left > 0 {
        words += &format!(". {left} more open the next time R3DBrowser starts");
    }
    if let Some(window) = window {
        window.toast(&words);
    }
    notify(first_id, "Tabs from your other devices", &words, &first.url);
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
    let mine = app.sync.watch_count.get() + 1;
    app.sync.watch_count.set(mine);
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
        let mut looked: Option<Instant> = None;
        loop {
            if look {
                let wait = looked.map_or(Duration::ZERO, |at| BETWEEN_LOOKS.saturating_sub(at.elapsed()));
                if !wait.is_zero() {
                    glib::timeout_future(wait).await;
                }
                looked = Some(Instant::now());
            }
            let Some(app) = weak.upgrade() else { return };
            let read = if look { receive(&app, &api, &token).await } else { Ok(app.sync.sent_read.get()) };
            drop(app);
            let waited: Result<Value> = match read {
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
                // The session ended. If that was this browser's own doing (a password reset
                // ends it on the server a moment before the new one is kept here), this stops
                // with the old session or finds another one in the keyring, and leaves it at
                // that. Otherwise a sync finds the same, and does what there is to do about it.
                glib::timeout_future(SIGNED_OUT_FOR).await;
                let still = keyring::load().await.ok().flatten().is_some_and(|secrets| secrets.token == token);
                if let (true, Some(app)) = (still, weak.upgrade()) {
                    glib::spawn_future_local(async move {
                        drop(super::run(&app).await);
                        // If the sync found the session good after all, nothing waits for sent
                        // tabs now. Noted here, after that sync, so that the next one starts
                        // the waiting again and a server that keeps saying this is asked no
                        // more often than syncs come round.
                        // Unless another watcher was started meanwhile: its handle stays.
                        if super::signed_in(&app) && app.sync.watch_count.get() == mine {
                            app.sync.watching.take();
                        }
                    });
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

    const NOW: i64 = 1_800_000_000_000;
    const DAY_MS: i64 = 24 * 3600 * 1000;

    /// What the server would hand a device for a record another one uploaded.
    fn served(upload: &Value, modified: i64) -> Value {
        json!({ "id": upload["id"], "modified": modified, "deleted": upload["deleted"], "payload": upload["payload"] })
    }

    #[test]
    fn a_sent_tab_is_sealed_for_one_device_and_opened_only_by_it() {
        let key = crypto::random::<32>();
        let keys = Collection::new(&key, SENT);
        let tabs = [("https://example.org/read?x=1".to_string(), "Worth Reading".to_string()), ("file:///etc/passwd".to_string(), "No".to_string())];
        let sent = sent_uploads(&keys, "device-b", "Laptop", &tabs, NOW);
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
        assert_ne!(sent_uploads(&keys, "device-b", "Laptop", &tabs, NOW)[0]["id"], record["id"]);

        let fetched = [served(record, 7)];
        let there = arrivals(&keys, &fetched, "device-b", NOW + 2000);
        assert_eq!(there.len(), 1);
        let (_, tab, gone) = &there[0];
        assert_eq!(*tab, SentTab { to: "device-b".into(), from: "Laptop".into(), url: "https://example.org/read?x=1".into(), title: "Worth Reading".into() });
        // What takes it off the server: the same record, deleted, based on the one that was read.
        assert_eq!((&gone["id"], &gone["deleted"], gone["base"].as_i64(), gone["ttl"].as_i64()), (&record["id"], &json!(true), Some(7), Some(24 * 3600)));
        // Once it is gone, nothing arrives.
        assert!(arrivals(&keys, &[served(gone, 8)], "device-b", NOW + 3000).is_empty());

        // Not for another device, not for one that does not know which it is, not with another
        // account's key, not from another collection.
        assert!(arrivals(&keys, &fetched, "device-a", NOW).is_empty());
        assert!(arrivals(&keys, &fetched, "", NOW).is_empty());
        assert!(arrivals(&Collection::new(&crypto::random(), SENT), &fetched, "device-b", NOW).is_empty());
        assert!(arrivals(&Collection::new(&key, "tabs"), &fetched, "device-b", NOW).is_empty());
        // A server that moves it under another id, or says a live one is deleted, gets nowhere.
        let mut moved = fetched[0].clone();
        moved["id"] = keys.id("another").into();
        let mut deleted = fetched[0].clone();
        deleted["deleted"] = true.into();
        assert!(arrivals(&keys, &[moved, deleted], "device-b", NOW).is_empty());
    }

    /// Found by the review: a server could hand out every tab ever sent again, at each start.
    #[test]
    fn an_old_record_played_again_opens_nothing() {
        let keys = Collection::new(&crypto::random(), SENT);
        let record = served(&sent_uploads(&keys, "me", "Laptop", &[("https://a.test/".into(), "A".into())], NOW)[0], 1);
        // Within the thirty days a sent tab lasts, and a day for clocks that differ: it arrives.
        assert_eq!(arrivals(&keys, std::slice::from_ref(&record), "me", NOW + 30 * DAY_MS).len(), 1);
        // Later than that the server has dropped it. Handed over all the same, it is ignored.
        assert!(arrivals(&keys, std::slice::from_ref(&record), "me", NOW + 32 * DAY_MS).is_empty());

        // And one that was shown is not shown again, also after a restart: the ids are on disk.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.db");
        let arrived = arrivals(&keys, std::slice::from_ref(&record), "me", NOW);
        let ids = vec![arrived[0].0.clone()];
        let unseen = |now: i64| Mirror::open(&path).unwrap().unseen(&ids, now).unwrap().into_iter().collect::<HashSet<_>>();
        assert_eq!(to_show(&arrived, &unseen(NOW)).0.len(), 1);
        Mirror::open(&path).unwrap().saw(&ids, NOW + 32 * DAY_MS).unwrap();
        assert_eq!(to_show(&arrived, &unseen(NOW + DAY_MS)), (vec![], 0));
        // Found by the second review: nor does a record dated far ahead, which would still
        // look new when that note is gone.
        let ahead = served(&sent_uploads(&keys, "me", "Laptop", &[("https://a.test/".into(), "A".into())], NOW + 400 * DAY_MS)[0], 2);
        assert!(arrivals(&keys, std::slice::from_ref(&ahead), "me", NOW).is_empty());
        assert_eq!(arrivals(&keys, std::slice::from_ref(&ahead), "me", NOW + 399 * DAY_MS + 1).len(), 1);
        // The note goes once no record that old is accepted any more.
        assert_eq!(Mirror::open(&path).unwrap().unseen(&ids, NOW + 33 * DAY_MS).unwrap(), ids);
    }

    /// Found by the review: nothing bounded how many tabs one look opened.
    #[test]
    fn one_look_opens_fifty_tabs_at_most() {
        let keys = Collection::new(&crypto::random(), SENT);
        let pages: Vec<_> = (0..120).map(|n| (format!("https://a.test/{n}"), format!("Page {n}"))).collect();
        let mut fetched = vec![];
        // One send holds fifty at most; three of them do not.
        assert_eq!(sent_uploads(&keys, "me", "Laptop", &pages, NOW).len(), MOST_SENT);
        for (at, pages) in pages.chunks(40).enumerate() {
            let sent = sent_uploads(&keys, "me", "Laptop", pages, NOW);
            fetched.extend(sent.iter().enumerate().map(|(n, record)| served(record, (at * 100 + n) as i64 + 1)));
        }
        let arrived = arrivals(&keys, &fetched, "me", NOW);
        assert_eq!(arrived.len(), 120);
        let ids: Vec<String> = arrived.iter().map(|a| a.0.clone()).collect();
        let (show, left) = to_show(&arrived, &ids.iter().cloned().collect());
        assert_eq!((show.len(), left), (50, 70));
        // Those left over come another time; those shown do not.
        let (show, left) = to_show(&arrived, &ids[50..].iter().cloned().collect());
        assert_eq!((show.len(), left, show[0].1.url.as_str()), (50, 20, "https://a.test/50"));
    }

    #[test]
    fn only_web_addresses_arrive() {
        let keys = Collection::new(&crypto::random(), SENT);
        let forged = |value: Value| served(&upload(&keys, "id", Some(&value), 0, SENT_FOR, NOW), 1);
        let urls = [
            "javascript:alert(1)",
            "file:///home",
            "r3d://settings",
            "",
            "data:text/html,x",
            // Found by the review: nor an address with a space, a line break or what does not show.
            "https://a.test/ b",
            "https://a.test/\nb",
            "https://a.test/\u{0}b",
            "https://a.test/\u{202e}moc.live",
            " https://a.test/",
        ];
        for url in urls {
            let record = forged(json!({ "to": "me", "from": "Laptop", "url": url, "title": "T" }));
            assert!(arrivals(&keys, &[record], "me", NOW).is_empty(), "{url:?} arrived");
            assert!(!sendable(url), "{url:?}");
        }
        let long = format!("https://a.test/{}", "x".repeat(LONGEST_ADDRESS));
        assert!(arrivals(&keys, &[forged(json!({ "to": "me", "url": long }))], "me", NOW).is_empty());
        // Names and titles are cut, and lose what is not text or turns text around.
        let record = forged(json!({ "to": "me", "from": "L\n".repeat(100), "url": "https://a.test/", "title": "t".repeat(500) }));
        let tab = &arrivals(&keys, &[record], "me", NOW)[0].1;
        assert_eq!((tab.from.chars().count(), tab.title.chars().count()), (LONGEST_NAME, LONGEST_TITLE));
        assert!(!tab.from.contains('\n'));
        let record = forged(json!({ "to": "me", "from": "Lap\u{202e}top", "url": "https://a.test/", "title": "\u{2066}exe.txt\u{2069}" }));
        let tab = &arrivals(&keys, &[record], "me", NOW)[0].1;
        assert_eq!((tab.from.as_str(), tab.title.as_str()), ("Laptop", "exe.txt"));
        // A notification service that reads markup gets none to read.
        assert_eq!(unmarked("<b>Q&A</b> <img src=x>"), "‹b›Q＆A‹/b› ‹img src=x›");
    }

    /// Found by the review: the size of a record gave away how long its address and title were.
    #[test]
    fn records_come_in_a_few_sizes() {
        let keys = Collection::new(&crypto::random(), SENT);
        let size = |url: &str, title: &str| sent_uploads(&keys, "0b6e1f5a-device", "Laptop", &[(url.into(), title.into())], NOW)[0]["payload"].as_str().unwrap().len();
        let short = size("https://a.test/", "A");
        assert_eq!(short, size("https://example.org/a/much/longer/address?with=a&query=too", "And a Longer Title, with Words in It"));
        assert_eq!(short, size("https://a.test/é", "\"quoted\" \\ and back"));
        assert!(size(&format!("https://a.test/{}", "x".repeat(600)), "A") > short);
        // What is filled in is not part of the tab.
        let value = SentTab::new("me", "Laptop", "https://a.test/", "A").unwrap().value();
        assert_eq!(value.to_string().len() % SENT_BUCKET, 0);
        assert_eq!(SentTab::read(&value).unwrap().title, "A");
        let name = |name: &str| padded(json!({ "name": name }), NAME_BUCKET).to_string().len();
        assert_eq!((name("Den"), name("R3DBrowser on a-rather-long-host-name")), (NAME_BUCKET, NAME_BUCKET));
    }

    #[test]
    fn a_device_name_is_a_sealed_record_under_the_devices_number() {
        let key = crypto::random::<32>();
        let keys = Collection::new(&key, DEVICES);
        let record = own_upload(&keys, "0b6e-session", "Wolf's Laptop", None, NOW).unwrap();
        // It lasts thirty days unless its device writes it again.
        assert_eq!((record["ttl"].as_i64(), record["base"].as_i64()), (Some(30 * 24 * 3600), Some(0)));
        let wire = record.to_string();
        assert!(!wire.contains("Wolf") && !wire.contains("0b6e-session"), "{wire}");
        let read = readable(&keys, &[served(&record, 3)]);
        assert_eq!((read[0].natural.as_str(), read[0].modified, &read[0].value["name"]), ("0b6e-session", 3, &json!("Wolf's Laptop")));
        assert!(readable(&Collection::new(&key, SENT), &[served(&record, 3)]).is_empty());

        // Written again only when it says another name or is a week old, on top of the one there.
        assert!(own_upload(&keys, "0b6e-session", "Wolf's Laptop", Some(&read[0]), NOW + 6 * DAY_MS).is_none());
        let renamed = own_upload(&keys, "0b6e-session", "Den", Some(&read[0]), NOW + DAY_MS).unwrap();
        assert_eq!(renamed["base"].as_i64(), Some(3));
        assert!(own_upload(&keys, "0b6e-session", "Wolf's Laptop", Some(&read[0]), NOW + 8 * DAY_MS).is_some());
        // A device that does not know its number writes none.
        assert!(own_upload(&keys, "", "Den", None, NOW).is_none());

        let mut settings = crate::settings::Settings::default();
        assert!(own_name(&settings).starts_with("R3DBrowser on "));
        settings.device_name = "  Den\tPC  ".into();
        assert_eq!(own_name(&settings), "DenPC");
    }
}
