//! The database: accounts, sessions, codes, passkeys and the encrypted records. One SQLite file.
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

pub struct User {
    pub id: String,
    pub email: String,
    pub created: i64,
    pub salt: Vec<u8>,
    pub auth_hash: Vec<u8>,
    pub wrapped_key: Vec<u8>,
    pub recovery_wrapped_key: Vec<u8>,
    pub recovery_verifier: Vec<u8>,
    pub recovery_escrow: Vec<u8>,
}

pub struct Session {
    pub id: String,
    pub user: String,
    pub name: String,
    pub created: i64,
    pub seen: i64,
}

pub struct Record {
    pub id: String,
    pub modified: i64,
    pub deleted: bool,
    pub payload: Vec<u8>,
}

/// What a device sends for one record.
pub struct Upload {
    pub id: String,
    pub base: i64,
    pub deleted: bool,
    pub payload: Vec<u8>,
    /// Milliseconds from now until the server drops it.
    pub ttl: Option<i64>,
}

pub enum Stored {
    /// The `modified` each written record got, and the ids of those that were not written.
    Done { stored: Vec<(String, i64)>, conflicts: Vec<String> },
    /// The account would grow past its limits.
    Full,
}

pub const MAX_BYTES: i64 = 50 << 20;
pub const MAX_RECORDS: i64 = 200_000;

const USER: &str = "id, email, created, salt, auth_hash, wrapped_key, recovery_wrapped_key, recovery_verifier, recovery_escrow";

fn user(row: &rusqlite::Row) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        email: row.get(1)?,
        created: row.get(2)?,
        salt: row.get(3)?,
        auth_hash: row.get(4)?,
        wrapped_key: row.get(5)?,
        recovery_wrapped_key: row.get(6)?,
        recovery_verifier: row.get(7)?,
        recovery_escrow: row.get(8)?,
    })
}

pub type Result<T> = rusqlite::Result<T>;

pub fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS users(
             id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, created INTEGER NOT NULL,
             salt BLOB NOT NULL, auth_hash BLOB NOT NULL, wrapped_key BLOB NOT NULL,
             recovery_wrapped_key BLOB NOT NULL, recovery_verifier BLOB NOT NULL, recovery_escrow BLOB NOT NULL,
             -- The last `modified` given to one of the account's records.
             clock INTEGER NOT NULL DEFAULT 0,
             -- Changes whenever records were lost: wiped, or restored from a backup. Devices
             -- that see a new one send everything again.
             epoch TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS sessions(
             id TEXT PRIMARY KEY, user TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
             token_hash BLOB NOT NULL UNIQUE, name TEXT NOT NULL, created INTEGER NOT NULL, seen INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS codes(
             email TEXT NOT NULL, kind TEXT NOT NULL, hash BLOB NOT NULL, expires INTEGER NOT NULL,
             tries INTEGER NOT NULL, PRIMARY KEY(email, kind));
         CREATE TABLE IF NOT EXISTS resets(
             token_hash BLOB PRIMARY KEY, user TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
             expires INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS passkeys(
             id TEXT PRIMARY KEY, user TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
             name TEXT NOT NULL, created INTEGER NOT NULL, json TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS records(
             user TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, collection TEXT NOT NULL,
             id TEXT NOT NULL, modified INTEGER NOT NULL, deleted INTEGER NOT NULL, payload BLOB NOT NULL,
             expires INTEGER, PRIMARY KEY(user, collection, id)) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS records_modified ON records(user, collection, modified);",
    )?;
    Ok(db)
}

/// The server's own secret, made at the first start: for code hashes, made-up salts and the
/// hashes of email addresses in the log.
pub fn secret(db: &Connection) -> Result<Vec<u8>> {
    if let Some(secret) = db.query_row("SELECT value FROM meta WHERE key='secret'", [], |r| r.get(0)).optional()? {
        return Ok(secret);
    }
    let secret = crate::random::<32>().to_vec();
    db.execute("INSERT INTO meta VALUES('secret', ?1)", [&secret])?;
    Ok(secret)
}

pub fn user_by_email(db: &Connection, email: &str) -> Result<Option<User>> {
    db.query_row(&format!("SELECT {USER} FROM users WHERE email=?1"), [email], user).optional()
}

pub fn user_by_id(db: &Connection, id: &str) -> Result<Option<User>> {
    db.query_row(&format!("SELECT {USER} FROM users WHERE id=?1"), [id], user).optional()
}

/// False when the address already has an account.
pub fn add_user(db: &Connection, user: &User) -> Result<bool> {
    let added = db.execute(
        "INSERT OR IGNORE INTO users VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)",
        params![
            user.id, user.email, user.created, user.salt, user.auth_hash, user.wrapped_key, user.recovery_wrapped_key,
            user.recovery_verifier, user.recovery_escrow, new_epoch()
        ],
    )?;
    Ok(added == 1)
}

pub fn delete_user(db: &Connection, id: &str) -> Result<()> {
    db.execute("DELETE FROM users WHERE id=?1", [id]).map(drop)
}

pub fn set_password(db: &Connection, id: &str, salt: &[u8], auth_hash: &[u8], wrapped_key: &[u8]) -> Result<()> {
    db.execute("UPDATE users SET salt=?2, auth_hash=?3, wrapped_key=?4 WHERE id=?1", params![id, salt, auth_hash, wrapped_key])
        .map(drop)
}

pub fn set_recovery(db: &Connection, id: &str, wrapped: &[u8], verifier: &[u8], escrow: &[u8]) -> Result<()> {
    db.execute(
        "UPDATE users SET recovery_wrapped_key=?2, recovery_verifier=?3, recovery_escrow=?4 WHERE id=?1",
        params![id, wrapped, verifier, escrow],
    )
    .map(drop)
}

// ---- Codes ----

pub fn set_code(db: &Connection, email: &str, kind: &str, hash: &[u8], expires: i64) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO codes VALUES(?1, ?2, ?3, ?4, 0)", params![email, kind, hash, expires]).map(drop)
}

/// The hash of the code that is waiting, if it has neither expired nor been tried too often.
/// Counts as a try.
pub fn try_code(db: &Connection, email: &str, kind: &str, now: i64, max_tries: i64) -> Result<Option<Vec<u8>>> {
    db.execute("UPDATE codes SET tries=tries+1 WHERE email=?1 AND kind=?2", [email, kind])?;
    db.query_row(
        "SELECT hash FROM codes WHERE email=?1 AND kind=?2 AND expires > ?3 AND tries <= ?4",
        params![email, kind, now, max_tries],
        |r| r.get(0),
    )
    .optional()
}

pub fn drop_code(db: &Connection, email: &str, kind: &str) -> Result<()> {
    db.execute("DELETE FROM codes WHERE email=?1 AND kind=?2", [email, kind]).map(drop)
}

pub fn add_reset(db: &Connection, token_hash: &[u8], user: &str, expires: i64) -> Result<()> {
    db.execute("DELETE FROM resets WHERE user=?1", [user])?;
    db.execute("INSERT INTO resets VALUES(?1, ?2, ?3)", params![token_hash, user, expires]).map(drop)
}

/// The account a reset token is for. The token is used up.
pub fn take_reset(db: &Connection, token_hash: &[u8], now: i64) -> Result<Option<String>> {
    let user = db
        .query_row("SELECT user FROM resets WHERE token_hash=?1 AND expires > ?2", params![token_hash, now], |r| r.get(0))
        .optional()?;
    db.execute("DELETE FROM resets WHERE token_hash=?1", [token_hash])?;
    Ok(user)
}

// ---- Sessions ----

pub fn add_session(db: &Connection, id: &str, user: &str, token_hash: &[u8], name: &str, now: i64) -> Result<()> {
    db.execute("INSERT INTO sessions VALUES(?1, ?2, ?3, ?4, ?5, ?5)", params![id, user, token_hash, name, now]).map(drop)
}

pub fn session(db: &Connection, token_hash: &[u8]) -> Result<Option<(Session, Vec<u8>)>> {
    db.query_row("SELECT id, user, name, created, seen, token_hash FROM sessions WHERE token_hash=?1", [token_hash], |r| {
        Ok((Session { id: r.get(0)?, user: r.get(1)?, name: r.get(2)?, created: r.get(3)?, seen: r.get(4)? }, r.get(5)?))
    })
    .optional()
}

pub fn seen(db: &Connection, id: &str, now: i64) -> Result<()> {
    db.execute("UPDATE sessions SET seen=?2 WHERE id=?1", params![id, now]).map(drop)
}

pub fn sessions(db: &Connection, user: &str) -> Result<Vec<Session>> {
    let mut q = db.prepare_cached("SELECT id, user, name, created, seen FROM sessions WHERE user=?1 ORDER BY seen DESC")?;
    let rows = q.query_map([user], |r| {
        Ok(Session { id: r.get(0)?, user: r.get(1)?, name: r.get(2)?, created: r.get(3)?, seen: r.get(4)? })
    })?;
    rows.collect()
}

pub fn delete_session(db: &Connection, user: &str, id: &str) -> Result<bool> {
    Ok(db.execute("DELETE FROM sessions WHERE user=?1 AND id=?2", [user, id])? == 1)
}

/// Ends every session of the account, except `keep` if one is named.
pub fn delete_sessions(db: &Connection, user: &str, keep: Option<&str>) -> Result<()> {
    db.execute("DELETE FROM sessions WHERE user=?1 AND id IS NOT ?2", params![user, keep]).map(drop)
}

// ---- Passkeys ----

pub fn add_passkey(db: &Connection, id: &str, user: &str, name: &str, now: i64, json: &str) -> Result<bool> {
    Ok(db.execute("INSERT OR IGNORE INTO passkeys VALUES(?1, ?2, ?3, ?4, ?5)", params![id, user, name, now, json])? == 1)
}

/// Id, name, when it was added, and the credential as JSON.
pub fn passkeys(db: &Connection, user: &str) -> Result<Vec<(String, String, i64, String)>> {
    let mut q = db.prepare_cached("SELECT id, name, created, json FROM passkeys WHERE user=?1 ORDER BY created")?;
    let rows = q.query_map([user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    rows.collect()
}

pub fn update_passkey(db: &Connection, id: &str, json: &str) -> Result<()> {
    db.execute("UPDATE passkeys SET json=?2 WHERE id=?1", [id, json]).map(drop)
}

pub fn delete_passkey(db: &Connection, user: &str, id: &str) -> Result<bool> {
    Ok(db.execute("DELETE FROM passkeys WHERE user=?1 AND id=?2", [user, id])? == 1)
}

// ---- Records ----

/// Bytes and number of records the account holds.
pub fn usage(db: &Connection, user: &str) -> Result<(i64, i64)> {
    db.query_row("SELECT coalesce(sum(length(payload) + length(id)), 0), count(*) FROM records WHERE user=?1", [user], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
}

fn new_epoch() -> String {
    crate::b64(&crate::random::<9>())
}

/// The records changed after `since`, oldest first, at most `limit`; whether there are more; and
/// the account's epoch.
pub fn changes(db: &Connection, user: &str, collection: &str, since: i64, limit: i64, now: i64) -> Result<(Vec<Record>, bool, String)> {
    let mut q = db.prepare_cached(
        "SELECT id, modified, deleted, payload FROM records
         WHERE user=?1 AND collection=?2 AND modified > ?3 AND (expires IS NULL OR expires > ?5)
         ORDER BY modified LIMIT ?4",
    )?;
    let rows = q.query_map(params![user, collection, since, limit + 1, now], |r| {
        Ok(Record { id: r.get(0)?, modified: r.get(1)?, deleted: r.get(2)?, payload: r.get(3)? })
    })?;
    let mut records: Vec<Record> = rows.collect::<Result<_>>()?;
    let more = records.len() as i64 > limit;
    records.truncate(limit as usize);
    let epoch = db.query_row("SELECT epoch FROM users WHERE id=?1", [user], |r| r.get(0))?;
    Ok((records, more, epoch))
}

/// Writes the records whose `base` is the `modified` the server has (0 for none), and names the
/// others. All or nothing when the account would grow past its limits.
pub fn store(db: &mut Connection, user: &str, collection: &str, uploads: &[Upload], now: i64) -> Result<Stored> {
    let tx = db.transaction()?;
    let (mut bytes, mut count) = usage(&tx, user)?;
    let mut clock: i64 = tx.query_row("SELECT clock FROM users WHERE id=?1", [user], |r| r.get(0))?;
    let (mut stored, mut conflicts) = (Vec::new(), Vec::new());
    for upload in uploads {
        let current: Option<(i64, i64, Option<i64>)> = tx
            .query_row(
                "SELECT modified, length(payload) + length(id), expires FROM records WHERE user=?1 AND collection=?2 AND id=?3",
                params![user, collection, upload.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        // A record whose time ran out is as good as gone, also before it is swept away.
        let current = current.filter(|(_, _, expires)| expires.is_none_or(|at| at > now));
        if current.map_or(0, |c| c.0) != upload.base {
            conflicts.push(upload.id.clone());
            continue;
        }
        bytes += (upload.payload.len() + upload.id.len()) as i64 - current.map_or(0, |c| c.1);
        count += current.is_none() as i64;
        clock = now.max(clock + 1);
        stored.push((upload.id.clone(), clock));
        tx.execute(
            "INSERT OR REPLACE INTO records VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![user, collection, upload.id, clock, upload.deleted, upload.payload, upload.ttl.map(|ttl| now + ttl)],
        )?;
    }
    if bytes > MAX_BYTES || count > MAX_RECORDS {
        return Ok(Stored::Full);
    }
    tx.execute("UPDATE users SET clock=?2 WHERE id=?1", params![user, clock])?;
    tx.commit()?;
    Ok(Stored::Done { stored, conflicts })
}

pub fn delete_records(db: &Connection, user: &str) -> Result<()> {
    db.execute("DELETE FROM records WHERE user=?1", [user])?;
    db.execute("UPDATE users SET epoch=?2 WHERE id=?1", [user, &new_epoch()]).map(drop)
}

/// After a backup was put back: every device sends everything again.
pub fn new_epochs(db: &Connection) -> Result<()> {
    let users: Vec<String> = db.prepare("SELECT id FROM users")?.query_map([], |r| r.get(0))?.collect::<Result<_>>()?;
    for user in users {
        db.execute("UPDATE users SET epoch=?2 WHERE id=?1", [&user, &new_epoch()])?;
    }
    Ok(())
}

/// Removes what has run out of time: records, codes and reset tokens.
pub fn sweep(db: &Connection, now: i64) -> Result<()> {
    db.execute("DELETE FROM records WHERE expires <= ?1", [now])?;
    db.execute("DELETE FROM codes WHERE expires <= ?1", [now])?;
    db.execute("DELETE FROM resets WHERE expires <= ?1", [now]).map(drop)
}

/// Writes a consistent copy of the database to `to`.
pub fn backup(db: &Connection, to: &Path) -> Result<()> {
    let _ = std::fs::remove_file(to);
    db.execute("VACUUM INTO ?1", [to.to_string_lossy()]).map(drop)
}
