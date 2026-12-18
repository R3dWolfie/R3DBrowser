//! One round of sync for one collection: fetch, compare, write here, send. The comparing,
//! the encryption and the mirror's database all run on a background thread.
use super::api::Api;
use super::collections::{self, Item};
use super::crypto::{self, Key, b64, un64};
use super::keyring::Secrets;
use super::merge::{self, Kind, Local, Remote, canonical};
use super::mirror::{Known, Mirror};
use crate::app::App;
use anyhow::{Context, Result, anyhow, bail};
use gtk::gio;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

/// Both changed the same record at once, and again while that was sorted out: after this many
/// rounds the rest waits for the next sync.
const ROUNDS: usize = 3;
const PAGE: usize = 1000;
/// Records in one request, and their size together: well under the server's 2 MiB.
const BATCH: usize = 200;
const BATCH_BYTES: usize = 1 << 20;

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Done {
    /// Records written here and sent, and records from the server that could not be opened.
    pub taken: usize,
    pub sent: usize,
    pub unreadable: usize,
}

struct Upload {
    id: String,
    /// What the mirror notes once the server has taken it.
    hash: Vec<u8>,
    expires: Option<i64>,
    record: Value,
    size: usize,
}

struct Prepared {
    apply: Vec<(String, Option<Value>)>,
    uploads: Vec<Upload>,
    agreed: Vec<(String, Known)>,
    again: bool,
    unreadable: usize,
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    gio::spawn_blocking(work).await.map_err(|_| anyhow!("a background task stopped unexpectedly"))?
}

pub fn now() -> i64 {
    gtk::glib::real_time() / 1000
}

/// Opens what the server sent and decides what to do with it. `first` is a device's first sync
/// of this collection: what it had before then does not count as changed just now.
fn prepare(kind: Kind, key: &Key, path: &PathBuf, items: Vec<Item>, floor: i64, first: bool, fetched: Vec<Value>, now: i64) -> Result<Prepared> {
    let keys = crypto::Collection::new(key, kind.name());
    let hash = |value: &Value| keys.fingerprint(&canonical(value));
    let mut mirror = Mirror::open(path)?;
    let known = mirror.known(kind.name(), floor)?;

    let mut local = HashMap::new();
    for Item { natural, value } in items {
        local.insert(keys.id(&natural), Local { hash: hash(&value), natural, value });
    }
    // When each change here was first seen. One that is still the same change keeps its time.
    let mut pending = mirror.pending(kind.name())?;
    let mut still = HashMap::new();
    for id in local.keys().chain(known.keys()) {
        let here = local.get(id).map_or(&[][..], |l| &l.hash);
        if here != known.get(id).map_or(&[][..], |k| &k.hash) {
            let noticed = pending.remove(id).filter(|p| p.0 == here).map_or(if first { 0 } else { now }, |p| p.1);
            still.insert(id.clone(), (here.to_vec(), noticed));
        }
    }
    mirror.set_pending(kind.name(), &still)?;

    let (mut remote, mut unreadable) = (HashMap::new(), 0);
    for record in &fetched {
        let (Some(id), Some(modified)) = (record["id"].as_str(), record["modified"].as_i64()) else { continue };
        let opened = (|| {
            let plain = keys.open(id, &un64(record["payload"].as_str().context("no payload")?)?)?;
            let payload: Value = serde_json::from_slice(&plain)?;
            let deleted = record["deleted"].as_bool().unwrap_or(false);
            let value = if deleted { None } else { Some(payload.get("v").cloned().context("no value")?) };
            let natural = payload["id"].as_str().map(String::from);
            // The id must be the one this natural id gives, or one record could pass for another.
            if value.is_some() && natural.as_deref().map(|n| keys.id(n)).as_deref() != Some(id) {
                bail!("the record is not what its id says");
            }
            let hash = value.as_ref().map(&hash).unwrap_or_default();
            Ok(Remote { modified, natural: natural.filter(|_| value.is_some()), changed: payload["t"].as_i64().unwrap_or(0), value, hash })
        })();
        match opened {
            Ok(there) => drop(remote.insert(id.to_string(), there)),
            Err(_) => unreadable += 1,
        }
    }

    let plan = merge::merge(kind, &local, &known, &still, &remote, now, &hash);
    let mut uploads = Vec::new();
    for out in plan.upload {
        let mut payload = json!({ "t": out.changed });
        if let (Some(natural), Some(value)) = (&out.natural, &out.value) {
            payload["id"] = natural.as_str().into();
            payload["v"] = value.clone();
        }
        let sealed = b64(&keys.seal(&out.id, payload.to_string().as_bytes()));
        let expires = kind.expires(out.value.as_ref(), out.changed);
        let mut record = json!({ "id": out.id, "base": out.base, "deleted": out.value.is_none(), "payload": sealed });
        if let Some(expires) = expires {
            record["ttl"] = ((expires - now) / 1000).max(60).into();
        }
        let hash = out.value.as_ref().map(&hash).unwrap_or_default();
        uploads.push(Upload { id: out.id, hash, expires, size: sealed.len(), record });
    }
    Ok(Prepared { apply: plan.apply, uploads, agreed: plan.agreed, again: plan.again, unreadable })
}

/// Everything the server has in the collection that is newer than `since`, and its epoch.
async fn fetch(api: &Api, token: &str, kind: Kind, mut since: i64) -> Result<(Vec<Value>, i64, String)> {
    let mut records = Vec::new();
    loop {
        let mut answer = api.get(&format!("/v1/sync/{}?since={since}&limit={PAGE}", kind.name()), Some(token)).await?;
        let epoch = answer["epoch"].as_str().unwrap_or_default().to_string();
        let page = answer["records"].as_array_mut().map(std::mem::take).unwrap_or_default();
        since = page.iter().filter_map(|r| r["modified"].as_i64()).fold(since, i64::max);
        let more = answer["more"].as_bool().unwrap_or(false) && !page.is_empty();
        records.extend(page);
        if !more {
            return Ok((records, since, epoch));
        }
    }
}

pub async fn sync(app: &Rc<App>, api: &Api, secrets: &Secrets, key: Key, kind: Kind) -> Result<Done> {
    let path = app.data_dir.join("sync.db");
    let name = kind.name();
    let device = app.settings.borrow().sync_device.clone();
    let mut done = Done::default();
    for _ in 0..ROUNDS {
        let (since, epoch) = blocking({
            let path = path.clone();
            move || Mirror::open(&path)?.cursor(name)
        })
        .await?;
        let (mut fetched, mut reached, mut new_epoch) = fetch(api, &secrets.token, kind, since).await?;
        let mut first = epoch.is_empty();
        if !epoch.is_empty() && epoch != new_epoch {
            // The server lost records since last time: erased by a password reset, or put back
            // from a backup. What it knew of this device no longer holds, so start over.
            blocking({
                let path = path.clone();
                move || Mirror::open(&path)?.forget(name)
            })
            .await?;
            (fetched, reached, new_epoch) = fetch(api, &secrets.token, kind, 0).await?;
            first = false; // What is here was synced before: it is as current as it gets.
        }
        let time = now();
        let read = collections::read(kind, app, &device, time).await?;
        let prepared = blocking({
            let path = path.clone();
            move || prepare(kind, &key, &path, read.items, read.floor, first, fetched, time)
        })
        .await?;
        done.taken += prepared.apply.len();
        done.unreadable += prepared.unreadable;
        // Written here before the mirror says so: if this fails, the next sync starts from the
        // same place, and nothing is taken for changed on this device that was not.
        collections::apply(kind, app, &device, prepared.apply, time).await?;
        blocking({
            let (path, agreed, epoch) = (path.clone(), prepared.agreed, new_epoch.clone());
            move || Mirror::open(&path)?.agree(name, &agreed, Some((reached, &epoch)))
        })
        .await?;

        let mut conflicts = 0;
        let mut uploads = prepared.uploads.into_iter().peekable();
        while uploads.peek().is_some() {
            let (mut batch, mut size) = (Vec::new(), 0);
            while let Some(next) = uploads.next_if(|next| batch.is_empty() || (batch.len() < BATCH && size + next.size <= BATCH_BYTES)) {
                size += next.size;
                batch.push(next);
            }
            let records: Vec<&Value> = batch.iter().map(|u| &u.record).collect();
            let answer = api.post(&format!("/v1/sync/{name}"), Some(&secrets.token), json!({ "records": records })).await?;
            conflicts += answer["conflicts"].as_array().map_or(0, Vec::len);
            let stored: Vec<(String, Known)> = batch
                .into_iter()
                .filter_map(|u| Some((u.id.clone(), Known { hash: u.hash, modified: answer["stored"][&u.id].as_i64()?, expires: u.expires })))
                .collect();
            done.sent += stored.len();
            blocking({
                let path = path.clone();
                move || Mirror::open(&path)?.agree(name, &stored, None)
            })
            .await?;
        }
        if conflicts == 0 && !prepared.again {
            break;
        }
    }
    Ok(done)
}
