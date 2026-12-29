//! What this device and the server last agreed on, in `sync.db`: for each record its id, a keyed
//! fingerprint of its content and the server's version of it. No address, title or secret is in
//! this file, only the tabs of other devices, which are no more private than the history next to it.
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::path::Path;

pub struct Mirror {
    db: Connection,
}

/// One record as both sides knew it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Known {
    /// Empty for a record that was deleted.
    pub hash: Vec<u8>,
    /// The server's `modified`.
    pub modified: i64,
    /// When the server drops it by itself, in milliseconds, if it does.
    pub expires: Option<i64>,
}

/// A change made here that the server has not taken yet: what it changed to, and when it was noticed.
pub type Pending = HashMap<String, (Vec<u8>, i64)>;

/// Held while the file is opened or removed. Two threads that open a new file at once both
/// try to switch it to a write-ahead log, which SQLite does not wait for: one of them failed
/// with "database is locked", now and then, when a sync began as the browser read the mirror.
static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Mirror {
    pub fn open(path: &Path) -> Result<Self> {
        let _one = OPENING.lock().unwrap_or_else(|e| e.into_inner());
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS mirror(
                 collection TEXT NOT NULL, id TEXT NOT NULL, hash BLOB NOT NULL, modified INTEGER NOT NULL,
                 expires INTEGER, PRIMARY KEY(collection, id)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS pending(
                 collection TEXT NOT NULL, id TEXT NOT NULL, hash BLOB NOT NULL, noticed INTEGER NOT NULL,
                 PRIMARY KEY(collection, id)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS cursors(collection TEXT PRIMARY KEY, since INTEGER NOT NULL, epoch TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS tabs(device TEXT PRIMARY KEY, json TEXT NOT NULL, expires INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS shown(id TEXT PRIMARY KEY, expires INTEGER NOT NULL) WITHOUT ROWID;",
        )?;
        Ok(Self { db })
    }

    /// The collection's records, without those the server has dropped by now (`floor`, in milliseconds).
    pub fn known(&self, collection: &str, floor: i64) -> Result<HashMap<String, Known>> {
        self.db.execute("DELETE FROM mirror WHERE collection=?1 AND expires < ?2", params![collection, floor])?;
        let mut q = self.db.prepare_cached("SELECT id, hash, modified, expires FROM mirror WHERE collection=?1")?;
        let rows = q.query_map([collection], |r| Ok((r.get(0)?, Known { hash: r.get(1)?, modified: r.get(2)?, expires: r.get(3)? })))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn pending(&self, collection: &str) -> Result<Pending> {
        let mut q = self.db.prepare_cached("SELECT id, hash, noticed FROM pending WHERE collection=?1")?;
        let rows = q.query_map([collection], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_pending(&mut self, collection: &str, pending: &Pending) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM pending WHERE collection=?1", [collection])?;
        for (id, (hash, noticed)) in pending {
            tx.execute("INSERT INTO pending VALUES(?1, ?2, ?3, ?4)", params![collection, id, hash, noticed])?;
        }
        Ok(tx.commit()?)
    }

    /// Where the last fetch ended, and the server's epoch then.
    pub fn cursor(&self, collection: &str) -> Result<(i64, String)> {
        let cursor = self.db.query_row("SELECT since, epoch FROM cursors WHERE collection=?1", [collection], |r| Ok((r.get(0)?, r.get(1)?)));
        Ok(cursor.optional()?.unwrap_or_default())
    }

    /// Notes what both sides now agree on, and optionally how far the fetch got. All or nothing.
    pub fn agree(&mut self, collection: &str, records: &[(String, Known)], cursor: Option<(i64, &str)>) -> Result<()> {
        let tx = self.db.transaction()?;
        for (id, known) in records {
            tx.execute(
                "INSERT OR REPLACE INTO mirror VALUES(?1, ?2, ?3, ?4, ?5)",
                params![collection, id, known.hash, known.modified, known.expires],
            )?;
            tx.execute("DELETE FROM pending WHERE collection=?1 AND id=?2", [collection, id])?;
        }
        if let Some((since, epoch)) = cursor {
            tx.execute("INSERT OR REPLACE INTO cursors VALUES(?1, ?2, ?3)", params![collection, since, epoch])?;
        }
        Ok(tx.commit()?)
    }

    /// How many of the collection's records exist, as both sides knew it.
    pub fn count(&self, collection: &str) -> Result<usize> {
        let count = self.db.query_row("SELECT count(*) FROM mirror WHERE collection=?1 AND length(hash) > 0", [collection], |r| r.get::<_, i64>(0))?;
        Ok(count as usize)
    }

    /// Forgets the collection, as before its first sync.
    pub fn forget(&self, collection: &str) -> Result<()> {
        for table in ["mirror", "pending", "cursors"] {
            self.db.execute(&format!("DELETE FROM {table} WHERE collection=?1"), [collection])?;
        }
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        for table in ["mirror", "pending", "cursors", "tabs", "meta", "shown"] {
            self.db.execute(&format!("DELETE FROM {table}"), [])?;
        }
        Ok(())
    }

    /// The tabs of other devices, as the JSON they sent, by device.
    pub fn tabs(&self, now: i64) -> Result<Vec<(String, String)>> {
        self.db.execute("DELETE FROM tabs WHERE expires < ?1", [now])?;
        let mut q = self.db.prepare_cached("SELECT device, json FROM tabs ORDER BY device")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_tabs(&self, device: &str, json: Option<&str>, expires: i64) -> Result<()> {
        match json {
            Some(json) => self.db.execute("INSERT OR REPLACE INTO tabs VALUES(?1, ?2, ?3)", params![device, json, expires])?,
            None => self.db.execute("DELETE FROM tabs WHERE device=?1", [device])?,
        };
        Ok(())
    }

    /// Which of these sent tabs, by the random ids of their records, were never shown here.
    pub fn unseen(&self, ids: &[String], now: i64) -> Result<Vec<String>> {
        self.db.execute("DELETE FROM shown WHERE expires < ?1", [now])?;
        let mut q = self.db.prepare_cached("SELECT 1 FROM shown WHERE id=?1")?;
        let mut unseen = Vec::new();
        for id in ids {
            if !q.exists([id])? {
                unseen.push(id.clone());
            }
        }
        Ok(unseen)
    }

    /// Notes sent tabs as shown, until no record of that age is taken any more.
    pub fn saw(&mut self, ids: &[String], until: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        for id in ids {
            tx.execute("INSERT OR REPLACE INTO shown VALUES(?1, ?2)", params![id, until])?;
        }
        Ok(tx.commit()?)
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        self.db.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0)).ok()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute("INSERT OR REPLACE INTO meta VALUES(?1, ?2)", [key, value])?;
        Ok(())
    }
}

/// Removes the file and what SQLite keeps next to it.
pub fn delete(path: &Path) {
    {
        let _one = OPENING.lock().unwrap_or_else(|e| e.into_inner());
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
    // Windows does not remove a file that is in use, as this one is for moments during a sync.
    // Then at least nothing is left in it.
    if path.exists()
        && let Ok(mirror) = Mirror::open(path)
    {
        let _ = mirror.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirror_that_is_deleted_knows_nothing() {
        let dir = crate::testing::tempdir().unwrap();
        let path = dir.path().join("sync.db");
        let fill = || {
            let mut mirror = Mirror::open(&path).unwrap();
            mirror.agree("bookmarks", &[("id".into(), Known::default())], Some((7, "epoch"))).unwrap();
            mirror.set_pending("bookmarks", &Pending::from([("id".into(), (vec![1], 5))])).unwrap();
            mirror.set_tabs("laptop", Some("{}"), i64::MAX).unwrap();
            mirror.saw(&["tab".into()], i64::MAX).unwrap();
            mirror.set_meta("last", "1").unwrap();
            mirror
        };
        let empty = |mirror: &Mirror| {
            assert_eq!(mirror.cursor("bookmarks").unwrap(), (0, String::new()));
            assert!(mirror.known("bookmarks", 0).unwrap().is_empty() && mirror.pending("bookmarks").unwrap().is_empty());
            assert!(mirror.tabs(0).unwrap().is_empty() && mirror.meta("last").is_none());
            assert_eq!(mirror.unseen(&["tab".into()], 0).unwrap(), ["tab"]);
        };
        // As Windows leaves it, where the file cannot go while it is open.
        let mirror = fill();
        mirror.clear().unwrap();
        empty(&mirror);
        drop(mirror);
        let open = fill();
        delete(&path);
        empty(&Mirror::open(&path).unwrap());
        drop(open);
        delete(&path);
        assert!(!path.exists());
    }

    /// `sync::tests::two_devices` (in src/sync) failed now and then with "database is locked": signing in
    /// starts a sync and a read of the mirror at once, and both opened the new file.
    #[test]
    fn a_new_mirror_can_be_opened_from_several_threads_at_once() {
        let dir = crate::testing::tempdir().unwrap();
        for round in 0..40 {
            let path = dir.path().join(format!("sync{round}.db"));
            let start = std::sync::Arc::new(std::sync::Barrier::new(6));
            let opening: Vec<_> = (0..6)
                .map(|_| {
                    let (path, start) = (path.clone(), start.clone());
                    std::thread::spawn(move || {
                        start.wait();
                        Mirror::open(&path).and_then(|mirror| mirror.cursor("bookmarks")).map_err(|e| format!("{e:#}"))
                    })
                })
                .collect();
            for thread in opening {
                assert_eq!(thread.join().unwrap(), Ok((0, String::new())), "round {round}");
            }
        }
    }
}
