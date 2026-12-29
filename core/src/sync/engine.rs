//! One round of sync for one collection: fetch, compare, write here, send. The comparing,
//! the encryption and the mirror's database all run on a background thread.
use super::Host;
use super::api::{Api, Client};
use super::collections::{self, Item, Read, blocking};
use super::crypto::{self, Key, b64, un64};
use super::merge::{self, Kind, Local, Remote, canonical};
use super::mirror::{Known, Mirror};
use super::secrets::Secrets;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

/// Both changed the same record at once, and again while that was sorted out: after this many
/// rounds the rest waits for the next sync.
const ROUNDS: usize = 3;
const PAGE: usize = 1000;
/// Nobody deletes more logins or passkeys than this at once. If all of them are gone, what they
/// were kept in was lost, and they are fetched again instead of deleted on every other device.
const MOST_DELETED: usize = 3;
/// Records in one request, and their size together: well under the server's 2 MiB.
const BATCH: usize = 200;
const BATCH_BYTES: usize = 1 << 20;
/// An account holds 50 MB on the server, which is 67 MB as it travels. Twice that is no account.
const MOST_FETCHED: usize = 140 << 20;
/// The server takes no record over 256 KiB. One that large (a bookmark of a page kept whole in
/// its address, say) stays on this device, and the rest syncs without it.
const LARGEST: usize = 340_000;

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

pub fn now() -> i64 {
    glib::real_time() / 1000
}

/// Opens one record the server sent: its natural id and its value (neither for a deletion),
/// and when a device changed it.
pub(super) fn open(keys: &crypto::Collection, record: &Value) -> Result<(Option<String>, Option<Value>, i64)> {
    let id = record["id"].as_str().context("no id")?;
    let plain = keys.open(id, &un64(record["payload"].as_str().context("no payload")?)?)?;
    let payload: Value = serde_json::from_slice(&plain)?;
    // Whether it is a deletion is read from what a device sealed, never from what the
    // server says next to it: a server could mark any record deleted. What it says
    // must agree, or the record is left alone. A sealed record opens only under the id
    // it was made for, so neither kind can be passed off as another record.
    let value = payload.get("v").cloned();
    if value.is_none() != record["deleted"].as_bool().unwrap_or(false) {
        bail!("the server and the record disagree on whether it is deleted");
    }
    let natural = payload["id"].as_str().map(String::from);
    // The id must be the one this natural id gives, or one record could pass for another.
    if value.is_some() && natural.as_deref().map(|n| keys.id(n)).as_deref() != Some(id) {
        bail!("the record is not what its id says");
    }
    Ok((natural.filter(|_| value.is_some()), value, payload["t"].as_i64().unwrap_or(0)))
}

/// Seals a record for the server: `value` under its natural id, or a deletion without one.
pub(super) fn seal(keys: &crypto::Collection, id: &str, natural: Option<&str>, value: Option<&Value>, changed: i64) -> String {
    let mut payload = json!({ "t": changed });
    if let (Some(natural), Some(value)) = (natural, value) {
        payload["id"] = natural.into();
        payload["v"] = value.clone();
    }
    b64(&keys.seal(id, payload.to_string().as_bytes()))
}

/// Opens what the server sent and decides what to do with it. `first` is a device's first sync
/// of this collection: what it had before then does not count as changed just now.
fn prepare(kind: Kind, key: &Key, path: &Path, read: Read, first: bool, fetched: Vec<Value>, now: i64) -> Result<Prepared> {
    let keys = crypto::Collection::new(key, kind.name());
    let hash = |value: &Value| keys.fingerprint(&canonical(value));
    let mut mirror = Mirror::open(path)?;
    let mut known = mirror.known(kind.name(), read.floor)?;
    // What is here and does not open is not missing: as if never agreed on, it is neither sent
    // nor deleted, and what the server has of it takes its place.
    for natural in &read.locked {
        known.remove(&keys.id(natural));
    }

    let mut local = HashMap::new();
    for Item { natural, value } in read.items {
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
        let opened = open(&keys, record).map(|(natural, value, changed)| {
            let hash = value.as_ref().map(&hash).unwrap_or_default();
            Remote { modified, natural, changed, value, hash }
        });
        match opened {
            Ok(there) => drop(remote.insert(id.to_string(), there)),
            Err(_) => unreadable += 1,
        }
    }

    let plan = merge::merge(kind, &local, &known, &still, &remote, now, &hash);
    let mut uploads = Vec::new();
    for out in plan.upload {
        let sealed = seal(&keys, &out.id, out.natural.as_deref(), out.value.as_ref(), out.changed);
        if sealed.len() > LARGEST {
            continue;
        }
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
async fn fetch<C: Client>(api: &Api<C>, token: &str, kind: Kind, mut since: i64) -> Result<(Vec<Value>, i64, String)> {
    let (mut records, mut size) = (Vec::new(), 0);
    loop {
        let mut answer = api.get(&format!("/v1/sync/{}?since={since}&limit={PAGE}", kind.name()), Some(token)).await?;
        let epoch = answer["epoch"].as_str().unwrap_or_default().to_string();
        let page = answer["records"].as_array_mut().map(std::mem::take).unwrap_or_default();
        let reached = page.iter().filter_map(|r| r["modified"].as_i64()).fold(since, i64::max);
        // A server that says "more" for ever, or sends more than an account can hold, is not
        // followed until the memory is gone.
        size += page.iter().map(|r| r["payload"].as_str().map_or(0, str::len)).sum::<usize>();
        if size > MOST_FETCHED {
            bail!("the server sent more than an account can hold");
        }
        let more = answer["more"].as_bool().unwrap_or(false) && !page.is_empty() && reached > since;
        since = reached;
        records.extend(page);
        if !more {
            return Ok((records, since, epoch));
        }
    }
}

pub async fn sync<H: Host>(app: &Rc<H>, api: &Api<H::Client>, secrets: &Secrets, key: Key, kind: Kind) -> Result<Done> {
    // What this version has no place for would look as if it had all been deleted here.
    if !H::KINDS.contains(&kind) {
        return Ok(Done::default());
    }
    let path = app.data_dir().join("sync.db");
    let name = kind.name();
    let device = app.settings().sync_device.clone();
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
        if matches!(kind, Kind::Logins | Kind::Passkeys) && read.items.is_empty() && read.locked.is_empty() {
            let path = path.clone();
            let lost = blocking(move || {
                let mirror = Mirror::open(&path)?;
                let lost = mirror.count(name)? > MOST_DELETED;
                if lost {
                    mirror.forget(name)?;
                }
                Ok(lost)
            });
            if lost.await? {
                continue; // As if this device had just signed in.
            }
        }
        let prepared = blocking({
            let path = path.clone();
            move || prepare(kind, &key, &path, read, first, fetched, time)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn read(items: &[(&str, &str)]) -> Read {
        Read { items: items.iter().map(|(natural, title)| Item { natural: natural.to_string(), value: json!({ "title": title }) }).collect(), locked: vec![], floor: 0 }
    }

    /// What the server would hand another device for a record this one sent.
    fn served(upload: &Upload, modified: i64) -> Value {
        json!({ "id": upload.id, "modified": modified, "deleted": upload.record["deleted"], "payload": upload.record["payload"] })
    }

    #[test]
    fn a_change_keeps_the_time_it_was_noticed_and_reaches_the_other_device() {
        let dir = crate::testing::tempdir().unwrap();
        let (first, second, key) = (dir.path().join("first.db"), dir.path().join("second.db"), crypto::random::<32>());
        let time = |upload: &Upload| {
            let keys = crypto::Collection::new(&key, "bookmarks");
            let plain = keys.open(&upload.id, &un64(upload.record["payload"].as_str().unwrap()).unwrap()).unwrap();
            serde_json::from_slice::<Value>(&plain).unwrap()["t"].as_i64().unwrap()
        };
        let prepared = prepare(Kind::Bookmarks, &key, &first, read(&[("https://a.test/", "A")]), false, vec![], 1000).unwrap();
        assert_eq!((prepared.uploads.len(), time(&prepared.uploads[0])), (1, 1000));
        assert!(!prepared.uploads[0].record.to_string().contains("a.test"));
        // Not sent yet (offline, say): at the next try it is still the change of then.
        let again = prepare(Kind::Bookmarks, &key, &first, read(&[("https://a.test/", "A")]), false, vec![], 5000).unwrap();
        assert_eq!(time(&again.uploads[0]), 1000);
        // Changed once more: that is a new change.
        let changed = prepare(Kind::Bookmarks, &key, &first, read(&[("https://a.test/", "A2")]), false, vec![], 9000).unwrap();
        assert_eq!(time(&changed.uploads[0]), 9000);
        // What a device had before its first sync counts as old.
        let old = prepare(Kind::Bookmarks, &key, &second, read(&[("https://b.test/", "B")]), true, vec![], 9000).unwrap();
        assert_eq!(time(&old.uploads[0]), 0);

        // The other device opens it, and takes it.
        let fetched = vec![served(&changed.uploads[0], 7)];
        let taken = prepare(Kind::Bookmarks, &key, &second, read(&[]), false, fetched.clone(), 9500).unwrap();
        assert_eq!(taken.apply, [("https://a.test/".to_string(), Some(json!({ "title": "A2" })))]);
        assert_eq!((taken.agreed.len(), taken.unreadable), (1, 0));
        // With another account's key, under another id, or in another collection it is not opened.
        let other = prepare(Kind::Bookmarks, &crypto::random(), &second, read(&[]), false, fetched.clone(), 9500).unwrap();
        assert_eq!((other.apply.len(), other.unreadable), (0, 1));
        let mut moved = fetched[0].clone();
        moved["id"] = crypto::Collection::new(&key, "bookmarks").id("https://bank.test/").into();
        for (kind, record) in [(Kind::Bookmarks, moved), (Kind::Logins, fetched[0].clone())] {
            let refused = prepare(kind, &key, &second, read(&[]), false, vec![record], 9500).unwrap();
            assert_eq!((refused.apply.len(), refused.unreadable), (0, 1));
        }
        // A server that marks a live record as deleted, to have every device delete it: the
        // record itself says otherwise, so nothing is deleted. Nor the other way round.
        Mirror::open(&second).unwrap().agree("bookmarks", &taken.agreed, None).unwrap();
        let taken_before = taken.agreed;
        let had = prepare(Kind::Bookmarks, &key, &second, read(&[("https://a.test/", "A2")]), false, fetched.clone(), 9600).unwrap();
        assert!(had.apply.is_empty() && had.uploads.is_empty());
        let mut forged = fetched[0].clone();
        forged["deleted"] = true.into();
        forged["modified"] = 8.into();
        let refused = prepare(Kind::Bookmarks, &key, &second, read(&[("https://a.test/", "A2")]), false, vec![forged], 9700).unwrap();
        assert_eq!((refused.apply.len(), refused.uploads.len(), refused.agreed.len(), refused.unreadable), (0, 0, 0, 1));
        // A real deletion, made on the first device, is taken, but only for the record it was made for.
        let third = dir.path().join("third.db");
        let synced = prepare(Kind::Bookmarks, &key, &third, read(&[("https://a.test/", "A2"), ("https://b.test/", "B")]), false, vec![], 100).unwrap();
        let mut mirror = Mirror::open(&third).unwrap();
        let known: Vec<_> = synced.uploads.iter().enumerate().map(|(n, u)| (u.id.clone(), Known { hash: u.hash.clone(), modified: n as i64 + 1, expires: None })).collect();
        mirror.agree("bookmarks", &known, None).unwrap();
        let deleting = prepare(Kind::Bookmarks, &key, &third, read(&[("https://b.test/", "B")]), false, vec![], 200).unwrap();
        assert_eq!((deleting.uploads.len(), &deleting.uploads[0].record["deleted"]), (1, &json!(true)));
        let tombstone = served(&deleting.uploads[0], 9);
        let taken = prepare(Kind::Bookmarks, &key, &second, read(&[("https://a.test/", "A2"), ("https://b.test/", "B")]), false, vec![tombstone.clone()], 9900).unwrap();
        assert_eq!(taken.apply, [("https://a.test/".to_string(), None)]);
        let mut moved = tombstone.clone();
        moved["id"] = crypto::Collection::new(&key, "bookmarks").id("https://b.test/").into();
        let mut undeleted = tombstone;
        undeleted["deleted"] = false.into();
        for record in [moved, undeleted] {
            let refused = prepare(Kind::Bookmarks, &key, &second, read(&[("https://a.test/", "A2"), ("https://b.test/", "B")]), false, vec![record], 9950).unwrap();
            assert_eq!((refused.apply.len(), refused.unreadable), (0, 1));
        }
        // One that is here but does not open, as a password that Windows no longer unlocks: it is
        // not deleted elsewhere. What the server has of it is taken when it comes by.
        let mirror = dir.path().join("locked.db");
        Mirror::open(&mirror).unwrap().agree("bookmarks", &taken_before, None).unwrap();
        let locked = || Read { locked: vec!["https://a.test/".into()], ..read(&[]) };
        let kept = prepare(Kind::Bookmarks, &key, &mirror, locked(), false, vec![], 9960).unwrap();
        assert!(kept.uploads.is_empty() && kept.apply.is_empty() && kept.agreed.is_empty());
        assert_eq!(prepare(Kind::Bookmarks, &key, &mirror, locked(), false, fetched.clone(), 9960).unwrap().apply.len(), 1);
        let gone = prepare(Kind::Bookmarks, &key, &mirror, read(&[]), false, vec![], 9960).unwrap();
        assert_eq!(gone.uploads[0].record["deleted"], true, "one that is missing is deleted");
        // A record too large for the server is left out, and the others still go.
        let huge = "x".repeat(400_000);
        let sent = prepare(Kind::Bookmarks, &key, &first, read(&[("https://a.test/", "A2"), ("https://huge.test/", &huge)]), false, vec![], 9900).unwrap();
        assert_eq!(sent.uploads.len(), 1);
    }
}
