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

impl Mirror {
    pub fn open(path: &Path) -> Result<Self> {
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
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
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

    /// Forgets the collection, as before its first sync.
    pub fn forget(&self, collection: &str) -> Result<()> {
        for table in ["mirror", "pending", "cursors"] {
            self.db.execute(&format!("DELETE FROM {table} WHERE collection=?1"), [collection])?;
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
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
