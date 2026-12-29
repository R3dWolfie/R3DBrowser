//! What each collection is made of on this device: how to read it, and how to write what
//! another device changed. docs/SYNC.md lists the natural id and value of each. Passkeys, cards
//! and addresses are read and written by the version that has them.
use super::Host;
use super::merge::{HISTORY_DAYS, Kind, TABS_DAYS};
use super::mirror::Mirror;
use crate::logins::{Entry, Login};
use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::rc::Rc;

/// More history than this is not synced, however recent: the newest pages are.
const MOST_HISTORY: usize = 5000;
const MOST_TABS: usize = 200;
const DAY: i64 = 24 * 3600;

pub struct Item {
    pub natural: String,
    pub value: Value,
}

pub struct Read {
    pub items: Vec<Item>,
    /// The natural ids of what is here but cannot be opened. Not to be taken for deleted.
    pub locked: Vec<String>,
    /// Records that the server drops before this moment (milliseconds) are no longer looked
    /// for here either.
    pub floor: i64,
}

/// The saved logins, as a version keeps them.
pub struct Logins {
    pub open: Vec<Login>,
    /// Those whose password cannot be unlocked any more.
    pub locked: Vec<Entry>,
}

pub fn item(natural: impl Into<String>, value: Value) -> Item {
    Item { natural: natural.into(), value }
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    gio::spawn_blocking(work).await.map_err(|_| anyhow!("a background task stopped unexpectedly"))?
}

/// The browser's database, opened for one task on a background thread.
fn database(path: &PathBuf) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(db)
}

fn login_id(origin: &str, username: &str) -> String {
    format!("{origin}\n{username}")
}

pub async fn read<H: Host>(kind: Kind, app: &Rc<H>, device: &str, now: i64) -> Result<Read> {
    let path = app.data_dir().join("browser.db");
    let (mut locked, mut floor) = (vec![], now);
    let items = match kind {
        Kind::Bookmarks => {
            blocking(move || {
                let db = database(&path)?;
                let mut q = db.prepare("SELECT url, title FROM bookmarks")?;
                let rows = q.query_map([], |r| Ok(item(r.get::<_, String>(0)?, json!({ "title": r.get::<_, String>(1)? }))))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?
        }
        Kind::History => {
            let (items, oldest) = blocking(move || {
                let db = database(&path)?;
                let since = now / 1000 - HISTORY_DAYS * DAY;
                let mut q = db.prepare(
                    "SELECT url, title, visits, last FROM history
                     WHERE last > ?1 AND url LIKE 'http%' AND length(url) <= 2000 ORDER BY last DESC LIMIT ?2",
                )?;
                let rows = q.query_map(params![since, MOST_HISTORY as i64 + 1], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
                })?;
                let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
                // With more than fit, the window ends above the first page left out, and above
                // any visited in the same second: a page is either wholly in or wholly out.
                let oldest = if rows.len() > MOST_HISTORY { rows[MOST_HISTORY].3 } else { since };
                rows.retain(|row| row.3 > oldest);
                let items = rows.into_iter().map(|(url, title, visits, last)| item(url, json!({ "title": title, "visits": visits, "last": last })));
                Ok((items.collect::<Vec<_>>(), oldest))
            })
            .await?;
            // A page visited at `oldest` is dropped by the server 90 days later: not ours to delete.
            floor = (oldest + 1 + HISTORY_DAYS * DAY) * 1000;
            items
        }
        Kind::Logins => {
            let logins = app.logins().await?;
            locked = logins.locked.iter().map(|l| login_id(&l.origin, &l.username)).collect();
            logins.open.into_iter().map(|l| item(login_id(&l.origin, &l.username), json!({ "password": l.password }))).collect()
        }
        Kind::Passkeys | Kind::Cards | Kind::Addresses => app.read(kind).await?,
        Kind::Tabs => {
            let mut items: Vec<Item> = app.sync().others.borrow().iter().map(|(device, value)| item(device.clone(), value.clone())).collect();
            // While signing out, this device's own list is left out, which deletes it for the others.
            if !app.sync().leaving.get() {
                let tabs: Vec<Value> = app
                    .open_tabs()
                    .into_iter()
                    .filter(|(url, _)| (url.starts_with("http://") || url.starts_with("https://")) && url.len() <= 2000)
                    .take(MOST_TABS)
                    .map(|(url, title)| json!({ "url": url, "title": title.chars().take(200).collect::<String>() }))
                    .collect();
                let name = super::devices::own_name(&app.settings());
                items.push(item(device, json!({ "name": name, "tabs": tabs })));
            }
            items
        }
    };
    Ok(Read { items, locked, floor })
}

/// Writes what other devices changed: a value to set, or none to delete.
pub async fn apply<H: Host>(kind: Kind, app: &Rc<H>, device: &str, mut changes: Vec<(String, Option<Value>)>, now: i64) -> Result<()> {
    // This device's own list of tabs is what is open, not what the server remembers.
    changes.retain(|(natural, _)| kind != Kind::Tabs || natural != device);
    if changes.is_empty() {
        return Ok(());
    }
    let path = app.data_dir().join("browser.db");
    let text = |value: &Value, name: &str| value[name].as_str().unwrap_or_default().to_string();
    match kind {
        Kind::Bookmarks | Kind::History => {
            blocking(move || {
                let mut db = database(&path)?;
                let tx = db.transaction()?;
                for (url, value) in &changes {
                    match (kind, value) {
                        (Kind::Bookmarks, Some(value)) => tx.execute("INSERT OR REPLACE INTO bookmarks VALUES(?1, ?2)", [url, &text(value, "title")])?,
                        (Kind::Bookmarks, None) => tx.execute("DELETE FROM bookmarks WHERE url=?1", [url])?,
                        (_, Some(value)) => tx.execute(
                            "INSERT INTO history VALUES(?1, ?2, ?3, ?4)
                             ON CONFLICT(url) DO UPDATE SET title=?2, visits=max(visits, ?3), last=max(last, ?4)",
                            params![url, text(value, "title"), value["visits"].as_i64().unwrap_or(1).max(1), value["last"].as_i64().unwrap_or(0)],
                        )?,
                        (_, None) => tx.execute("DELETE FROM history WHERE url=?1", [url])?,
                    };
                }
                Ok(tx.commit()?)
            })
            .await?;
            app.places().reload();
        }
        Kind::Logins => {
            let login = |(natural, value): (String, Option<Value>)| {
                let (origin, username) = natural.split_once('\n').context("a login without a site")?;
                let password = value.map(|value| text(&value, "password"));
                Ok((Entry { origin: origin.into(), username: username.into() }, password))
            };
            app.change_logins(changes.into_iter().map(login).collect::<Result<_>>()?).await?;
        }
        Kind::Passkeys | Kind::Cards | Kind::Addresses => app.apply(kind, changes).await?,
        Kind::Tabs => {
            let path = app.data_dir().join("sync.db");
            let stored = changes.clone();
            blocking(move || {
                let mirror = Mirror::open(&path)?;
                for (device, value) in &stored {
                    mirror.set_tabs(device, value.as_ref().map(Value::to_string).as_deref(), now + TABS_DAYS * DAY * 1000)?;
                }
                Ok(())
            })
            .await?;
            let mut others = app.sync().others.borrow_mut();
            for (device, value) in changes {
                match value {
                    Some(value) => others.insert(device, value),
                    None => others.remove(&device),
                };
            }
        }
    }
    Ok(())
}
