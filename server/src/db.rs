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
/// A page of changes is cut off after this many bytes of records, so that no answer is large.
pub const PAGE_BYTES: usize = 4 << 20;
/// How many codes can wait for one address at once. Asking for another keeps the earlier ones
/// good, so that nobody can make someone else's code useless by asking for a new one.
const CODES_KEPT: i64 = 5;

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
    // Hashes, wrapped keys and email addresses: for its owner only.
    private(path);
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
         DROP TABLE IF EXISTS codes;
         CREATE TABLE IF NOT EXISTS pending_codes(
             email TEXT NOT NULL, kind TEXT NOT NULL, hash BLOB NOT NULL, expires INTEGER NOT NULL,
             tries INTEGER NOT NULL, PRIMARY KEY(email, kind, hash));
         -- Where an account was signed in to from, as keyed hashes of networks, never addresses.
         CREATE TABLE IF NOT EXISTS known_callers(
             user TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, net BLOB NOT NULL, seen INTEGER NOT NULL,
             PRIMARY KEY(user, net)) WITHOUT ROWID;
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
         CREATE INDEX IF NOT EXISTS records_expires ON records(expires) WHERE expires IS NOT NULL;
         -- Crash reports, which belong to nobody: see crashes.rs.
         CREATE TABLE IF NOT EXISTS crashes(
             id INTEGER PRIMARY KEY, received INTEGER NOT NULL, signature TEXT NOT NULL,
             version TEXT NOT NULL, report TEXT NOT NULL);",
    )?;
    // The index that finds what changed since a moment. With `expires` in it, records that have
    // run out of time and wait to be swept are passed over in the index, without a look at
    // each in the table. Making it over many records needs room for a temporary file
    // (SQLITE_TMPDIR): if there is none the old index stays and serves, slower, and the server
    // starts all the same and tries again next time.
    match db.execute_batch("CREATE INDEX IF NOT EXISTS records_changed ON records(user, collection, modified, expires)") {
        Ok(()) => db.execute_batch("DROP INDEX IF EXISTS records_modified")?,
        Err(e) => {
            println!("database: the index of changes was not made, the old one stays: {e}");
            db.execute_batch("CREATE INDEX IF NOT EXISTS records_modified ON records(user, collection, modified)")?;
        }
    }
    // Devices used to be kept by name, as they sent it. Names are the account's own data and
    // are among its encrypted records now; the column stays so that an older database opens.
    // Once: the names are written over where they lay, and the pages and the log that still
    // held them are made anew, so that nothing of them is left in the file. Making the file
    // anew needs room next to it or in SQLITE_TMPDIR. Without it the names are blank but may
    // still lie in unused pages: the server starts, says so, and tries again at its next start.
    if counted(&db, "names dropped")? == 0 {
        let scrubbed = db.execute_batch(
            "PRAGMA secure_delete=ON;
             UPDATE sessions SET name='' WHERE name<>'';
             VACUUM;
             PRAGMA wal_checkpoint(TRUNCATE);",
        );
        let _ = db.execute_batch("PRAGMA secure_delete=OFF");
        match scrubbed {
            Ok(()) => drop(count_up(&db, "names dropped")?),
            Err(e) => println!("database: old device names could not be removed for good, to be tried again at the next start: {e}"),
        }
    }
    // How much each account holds is kept on its row, so that nothing has to add it up per request.
    let counted = db.prepare("SELECT 1 FROM pragma_table_info('users') WHERE name='bytes'")?.exists([])?;
    if !counted {
        db.execute_batch(
            "ALTER TABLE users ADD COLUMN bytes INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE users ADD COLUMN records INTEGER NOT NULL DEFAULT 0;
             UPDATE users SET
                 bytes=(SELECT coalesce(sum(length(payload) + length(id)), 0) FROM records WHERE user=users.id),
                 records=(SELECT count(*) FROM records WHERE user=users.id);",
        )?;
    }
    Ok(db)
}

/// Keeps a crash report, and lets the oldest go once there are more than `kept`.
pub fn add_crash(db: &Connection, received: i64, signature: &str, version: &str, report: &str, kept: i64) -> Result<()> {
    db.execute("INSERT INTO crashes(received, signature, version, report) VALUES(?1, ?2, ?3, ?4)", params![received, signature, version, report])?;
    db.execute("DELETE FROM crashes WHERE id <= (SELECT max(id) FROM crashes) - ?1", [kept])?;
    Ok(())
}

/// Crashes of one cause.
pub struct Crashes {
    pub signature: String,
    pub count: i64,
    /// When the last one came, and the versions they came from, newest first.
    pub last: i64,
    pub versions: Vec<String>,
    /// The newest report, whole.
    pub example: String,
}

/// The crashes that came since `since`, by cause, the most frequent first.
pub fn crashes(db: &Connection, since: i64) -> Result<Vec<Crashes>> {
    let mut causes = db.prepare(
        "SELECT signature, count(*), max(received),
             (SELECT group_concat(version, ' ') FROM (SELECT DISTINCT version FROM crashes c
                  WHERE c.signature=crashes.signature AND c.received>=?1 ORDER BY c.received DESC)),
             (SELECT report FROM crashes c WHERE c.signature=crashes.signature ORDER BY c.id DESC LIMIT 1)
         FROM crashes WHERE received>=?1 GROUP BY signature ORDER BY count(*) DESC, max(received) DESC",
    )?;
    let found = causes.query_map([since], |row| {
        let versions: Option<String> = row.get(3)?;
        Ok(Crashes {
            signature: row.get(0)?,
            count: row.get(1)?,
            last: row.get(2)?,
            versions: versions.unwrap_or_default().split(' ').filter(|v| !v.is_empty()).map(String::from).collect(),
            example: row.get(4)?,
        })
    })?;
    found.collect()
}

/// Creates a folder that only its owner can look into.
#[cfg(unix)]
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// The server runs on Linux. On Windows it is only built to test the browser against.
#[cfg(not(unix))]
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

#[cfg(not(unix))]
pub fn private(_path: &Path) {}

/// Makes a file readable by its owner only, along with what SQLite keeps next to it.
#[cfg(unix)]
pub fn private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::set_permissions(format!("{}{suffix}", path.display()), std::fs::Permissions::from_mode(0o600));
    }
}

/// How much of the database file is in use, in bytes.
pub fn size(db: &Connection) -> Result<i64> {
    // Without the pages that deletions left free: those are filled again before the file grows.
    db.query_row(
        "SELECT (page_count - freelist_count) * page_size FROM pragma_page_count(), pragma_freelist_count(), pragma_page_size()",
        [],
        |r| r.get(0),
    )
}

/// Adds one to a counter that outlives a restart, and returns what it is now.
pub fn count_up(db: &Connection, key: &str) -> Result<i64> {
    db.execute("INSERT INTO meta VALUES(?1, 1) ON CONFLICT(key) DO UPDATE SET value=value+1", [key])?;
    db.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
}

pub fn counted(db: &Connection, key: &str) -> Result<i64> {
    Ok(db.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0)).optional()?.unwrap_or(0))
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
        "INSERT OR IGNORE INTO users VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, 0, 0)",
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

/// Also ends any reset that was under way: a reset token from before must not undo the change.
pub fn set_password(db: &Connection, id: &str, salt: &[u8], auth_hash: &[u8], wrapped_key: &[u8]) -> Result<()> {
    db.execute("DELETE FROM resets WHERE user=?1", [id])?;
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

/// Notes a new code for the address. Earlier ones stay good until they run out, up to a few.
pub fn add_code(db: &Connection, email: &str, kind: &str, hash: &[u8], expires: i64, now: i64) -> Result<()> {
    db.execute("DELETE FROM pending_codes WHERE email=?1 AND kind=?2 AND expires <= ?3", params![email, kind, now])?;
    db.execute(
        "DELETE FROM pending_codes WHERE email=?1 AND kind=?2 AND hash NOT IN
             (SELECT hash FROM pending_codes WHERE email=?1 AND kind=?2 ORDER BY expires DESC LIMIT ?3)",
        params![email, kind, CODES_KEPT - 1],
    )?;
    db.execute("INSERT OR REPLACE INTO pending_codes VALUES(?1, ?2, ?3, ?4, 0)", params![email, kind, hash, expires]).map(drop)
}

/// The hashes of the codes that are waiting and have neither expired nor been tried too often.
/// Counts as a try of each.
pub fn try_codes(db: &Connection, email: &str, kind: &str, now: i64, max_tries: i64) -> Result<Vec<Vec<u8>>> {
    db.execute("UPDATE pending_codes SET tries=tries+1 WHERE email=?1 AND kind=?2", [email, kind])?;
    let mut q = db.prepare_cached("SELECT hash FROM pending_codes WHERE email=?1 AND kind=?2 AND expires > ?3 AND tries <= ?4")?;
    let rows = q.query_map(params![email, kind, now, max_tries], |r| r.get(0))?;
    rows.collect()
}

pub fn drop_codes(db: &Connection, email: &str, kind: &str) -> Result<()> {
    db.execute("DELETE FROM pending_codes WHERE email=?1 AND kind=?2", [email, kind]).map(drop)
}

/// Whether a reset token is good, without using it up.
pub fn reset_waits(db: &Connection, token_hash: &[u8], now: i64) -> Result<bool> {
    db.prepare_cached("SELECT 1 FROM resets WHERE token_hash=?1 AND expires > ?2")?.exists(params![token_hash, now])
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

// ---- Where an account signs in from ----

/// Notes that the account was signed in to from this network. The twenty used last are kept.
pub fn know_caller(db: &Connection, user: &str, net: &[u8], now: i64) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO known_callers VALUES(?1, ?2, ?3)", params![user, net, now])?;
    db.execute(
        "DELETE FROM known_callers WHERE user=?1 AND net NOT IN (SELECT net FROM known_callers WHERE user=?1 ORDER BY seen DESC LIMIT 20)",
        [user],
    )
    .map(drop)
}

pub fn caller_is_known(db: &Connection, user: &str, net: &[u8]) -> Result<bool> {
    db.prepare_cached("SELECT 1 FROM known_callers WHERE user=?1 AND net=?2")?.exists(params![user, net])
}

// ---- Sessions ----

pub fn add_session(db: &Connection, id: &str, user: &str, token_hash: &[u8], now: i64) -> Result<()> {
    db.execute("INSERT INTO sessions VALUES(?1, ?2, ?3, '', ?4, ?4)", params![id, user, token_hash, now]).map(drop)
}

pub fn session(db: &Connection, token_hash: &[u8]) -> Result<Option<(Session, Vec<u8>)>> {
    db.query_row("SELECT id, user, created, seen, token_hash FROM sessions WHERE token_hash=?1", [token_hash], |r| {
        Ok((Session { id: r.get(0)?, user: r.get(1)?, created: r.get(2)?, seen: r.get(3)? }, r.get(4)?))
    })
    .optional()
}

pub fn seen(db: &Connection, id: &str, now: i64) -> Result<()> {
    db.execute("UPDATE sessions SET seen=?2 WHERE id=?1", params![id, now]).map(drop)
}

pub fn sessions(db: &Connection, user: &str) -> Result<Vec<Session>> {
    let mut q = db.prepare_cached("SELECT id, user, created, seen FROM sessions WHERE user=?1 ORDER BY seen DESC")?;
    let rows = q.query_map([user], |r| {
        Ok(Session { id: r.get(0)?, user: r.get(1)?, created: r.get(2)?, seen: r.get(3)? })
    })?;
    rows.collect()
}

pub fn session_lives(db: &Connection, user: &str, id: &str) -> Result<bool> {
    db.prepare_cached("SELECT 1 FROM sessions WHERE id=?1 AND user=?2")?.exists([id, user])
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

/// Bytes and number of records the account holds, as counted while they were written.
pub fn usage(db: &Connection, user: &str) -> Result<(i64, i64)> {
    db.query_row("SELECT bytes, records FROM users WHERE id=?1", [user], |r| Ok((r.get(0)?, r.get(1)?)))
}

fn new_epoch() -> String {
    crate::b64(&crate::random::<9>())
}

/// The records changed after `since`, oldest first, at most `limit`; whether there are more; and
/// the account's epoch.
pub fn changes(db: &Connection, user: &str, collection: &str, since: i64, limit: i64, now: i64) -> Result<(Vec<Record>, bool, String)> {
    let mut q = db.prepare_cached(CHANGES)?;
    let mut rows = q.query(params![user, collection, since, limit + 1, now])?;
    let (mut records, mut bytes, mut more) = (Vec::new(), 0, false);
    while let Some(r) = rows.next()? {
        let record = Record { id: r.get(0)?, modified: r.get(1)?, deleted: r.get(2)?, payload: r.get(3)? };
        bytes += record.payload.len();
        // Always at least one, or a device would never get past a large record.
        if records.len() as i64 == limit || (bytes > PAGE_BYTES && !records.is_empty()) {
            more = true;
            break;
        }
        records.push(record);
    }
    let epoch = db.query_row("SELECT epoch FROM users WHERE id=?1", [user], |r| r.get(0))?;
    Ok((records, more, epoch))
}

/// Whether the collection holds a record changed after `since`.
pub fn newer(db: &Connection, user: &str, collection: &str, since: i64, now: i64) -> Result<bool> {
    db.prepare_cached(NEWER)?.exists(params![user, collection, since, now])
}

/// Which records to hand out is read from the index alone, and only those are then looked up
/// for what they hold: records that have run out of time cost no look into the table.
const CHANGES: &str = "SELECT r.id, r.modified, r.deleted, r.payload FROM
     (SELECT id, modified FROM records
      WHERE user=?1 AND collection=?2 AND modified > ?3 AND (expires IS NULL OR expires > ?5)
      ORDER BY modified LIMIT ?4) AS changed
     JOIN records AS r ON r.user=?1 AND r.collection=?2 AND r.id=changed.id
     ORDER BY changed.modified";

const NEWER: &str = "SELECT 1 FROM records WHERE user=?1 AND collection=?2 AND modified > ?3 AND (expires IS NULL OR expires > ?4) LIMIT 1";

/// Writes the records whose `base` is the `modified` the server has (0 for none), and names the
/// others. All or nothing when the account would grow past its limits.
pub fn store(db: &mut Connection, user: &str, collection: &str, uploads: &[Upload], now: i64) -> Result<Stored> {
    let tx = db.transaction()?;
    let (mut bytes, mut count) = usage(&tx, user)?;
    let mut clock: i64 = tx.query_row("SELECT clock FROM users WHERE id=?1", [user], |r| r.get(0))?;
    let (mut stored, mut conflicts) = (Vec::new(), Vec::new());
    for upload in uploads {
        // The row that is there, counted in the account's usage until it is swept away.
        let row: Option<(i64, i64, Option<i64>)> = tx
            .query_row(
                "SELECT modified, length(payload) + length(id), expires FROM records WHERE user=?1 AND collection=?2 AND id=?3",
                params![user, collection, upload.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        // A record whose time ran out is as good as gone, also before it is swept away.
        let current = row.filter(|(_, _, expires)| expires.is_none_or(|at| at > now));
        if current.map_or(0, |c| c.0) != upload.base {
            conflicts.push(upload.id.clone());
            continue;
        }
        bytes += (upload.payload.len() + upload.id.len()) as i64 - row.map_or(0, |c| c.1);
        count += row.is_none() as i64;
        clock = now.max(clock + 1);
        stored.push((upload.id.clone(), clock));
        tx.execute(
            "INSERT OR REPLACE INTO records VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![user, collection, upload.id, clock, upload.deleted, upload.payload, upload.ttl.map(|ttl| now.saturating_add(ttl))],
        )?;
    }
    if bytes > MAX_BYTES || count > MAX_RECORDS {
        return Ok(Stored::Full);
    }
    tx.execute("UPDATE users SET clock=?2, bytes=?3, records=?4 WHERE id=?1", params![user, clock, bytes, count])?;
    tx.commit()?;
    Ok(Stored::Done { stored, conflicts })
}

pub fn delete_records(db: &Connection, user: &str) -> Result<()> {
    db.execute("DELETE FROM records WHERE user=?1", [user])?;
    db.execute("UPDATE users SET epoch=?2, bytes=0, records=0 WHERE id=?1", [user, &new_epoch()]).map(drop)
}

/// After a backup was put back: every device sends everything again.
pub fn new_epochs(db: &Connection) -> Result<()> {
    let users: Vec<String> = db.prepare("SELECT id FROM users")?.query_map([], |r| r.get(0))?.collect::<Result<_>>()?;
    for user in users {
        db.execute("UPDATE users SET epoch=?2 WHERE id=?1", [&user, &new_epoch()])?;
    }
    Ok(())
}

/// Removes some of what has run out of time: records (a thousand at most, so the database is
/// not held for long), codes, reset tokens, sessions and old counters. Returns whether records
/// are left for another call.
pub fn sweep(db: &mut Connection, now: i64, session_idle: i64, session_life: i64, today: &str) -> Result<bool> {
    let tx = db.transaction()?;
    let expired: Vec<(String, String, String, i64)> = tx
        .prepare("SELECT user, collection, id, length(payload) + length(id) FROM records WHERE expires <= ?1 LIMIT 1000")?
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_>>()?;
    for (user, collection, id, size) in &expired {
        tx.execute("DELETE FROM records WHERE user=?1 AND collection=?2 AND id=?3", [user, collection, id])?;
        tx.execute("UPDATE users SET bytes=max(bytes-?2, 0), records=max(records-1, 0) WHERE id=?1", params![user, size])?;
    }
    tx.execute("DELETE FROM pending_codes WHERE expires <= ?1", [now])?;
    tx.execute("DELETE FROM resets WHERE expires <= ?1", [now])?;
    tx.execute("DELETE FROM sessions WHERE seen <= ?1 OR created <= ?2", [now - session_idle, now - session_life])?;
    for kind in ["mail", "signup", "reset", "notices", "accounts"] {
        tx.execute("DELETE FROM meta WHERE key LIKE ?1 AND key < ?2", [format!("{kind} %"), format!("{kind} {today}")])?;
    }
    tx.commit()?;
    Ok(expired.len() == 1000)
}

/// Writes a consistent copy of the database to `to`.
pub fn backup(db: &Connection, to: &Path) -> Result<()> {
    let _ = std::fs::remove_file(to);
    db.execute("VACUUM INTO ?1", [to.to_string_lossy()])?;
    private(to);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Found by the review of sent tabs: with the index lacking `expires`, each record that had
    /// run out of time and was not swept yet cost a look into the table, 200 000 of them a third
    /// of a second with the database held.
    #[test]
    fn news_is_answered_from_the_index_alone() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(&dir.path().join("r3dsync.db")).unwrap();
        let plan: Vec<String> = db
            .prepare(&format!("EXPLAIN QUERY PLAN {NEWER}"))
            .unwrap()
            .query_map(params!["u", "tabs", 0, 0], |r| r.get(3))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert!(plan.iter().any(|step| step.contains("COVERING INDEX records_changed")), "{plan:?}");
        // Handing the records out picks them from the index too, and looks up only those.
        let plan: Vec<String> = db
            .prepare(&format!("EXPLAIN QUERY PLAN {CHANGES}"))
            .unwrap()
            .query_map(params!["u", "tabs", 0, 10, 0], |r| r.get(3))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert!(plan.iter().any(|step| step.contains("COVERING INDEX records_changed")), "{plan:?}");
        // Rows stream out in order: a sort would hold whole payloads before the 4 MiB cut-off.
        assert!(!plan.iter().any(|step| step.contains("TEMP B-TREE")), "{plan:?}");
    }

    /// Found by the second review: the first start after the upgrade makes an index over every
    /// record and the file anew, both of which need a temporary file once there is much data,
    /// and the container had nowhere to put one. With SQLITE_TMPDIR it has.
    #[test]
    fn a_large_database_from_before_is_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let temporary = dir.path().join("tmp");
        std::fs::create_dir(&temporary).unwrap();
        // SAFETY: the other tests of this file read nothing from the environment.
        unsafe { std::env::set_var("SQLITE_TMPDIR", &temporary) };
        let path = dir.path().join("r3dsync.db");
        {
            // As the version before left it: the old index, sessions by name, no note of the scrub.
            let mut db = open(&path).unwrap();
            db.execute_batch(
                "DROP INDEX records_changed;
                 CREATE INDEX records_modified ON records(user, collection, modified);
                 DELETE FROM meta WHERE key='names dropped';
                 INSERT INTO users(id, email, created, salt, auth_hash, wrapped_key, recovery_wrapped_key, recovery_verifier, recovery_escrow, epoch)
                     VALUES('u', 'me@example.com', 0, '', '', '', '', '', '', 'e');
                 INSERT INTO sessions VALUES('s', 'u', 'hash', 'wolfs-den-computer', 0, 0);",
            )
            .unwrap();
            let tx = db.transaction().unwrap();
            let payload = vec![7u8; 200];
            for n in 0..300_000i64 {
                tx.execute("INSERT INTO records VALUES('u', 'history', ?1, ?2, 0, ?3, ?4)", params![format!("record-{n:08}"), n + 1, payload, (n % 2 == 0).then_some(1)]).unwrap();
            }
            tx.commit().unwrap();
        }
        assert!(std::fs::metadata(&path).unwrap().len() > 60 << 20);
        let db = open(&path).unwrap();
        let indexes: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type='index' AND tbl_name='records'").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_>>().unwrap();
        assert!(indexes.contains(&"records_changed".to_string()) && !indexes.contains(&"records_modified".to_string()), "{indexes:?}");
        assert_eq!(counted(&db, "names dropped").unwrap(), 1);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend(std::fs::read(format!("{}-wal", path.display())).unwrap_or_default());
        assert!(!bytes.windows(9).any(|w| w == b"wolfs-den"), "a device's name is still in the file");
        // Half the records have run out of time. The rest are handed out, oldest first.
        let (records, more, _) = changes(&db, "u", "history", 0, 3, 1000).unwrap();
        assert_eq!((records.iter().map(|r| r.modified).collect::<Vec<_>>(), more), (vec![2, 4, 6], true));
        assert!(newer(&db, "u", "history", 299_999, 1000).unwrap() && !newer(&db, "u", "history", 300_000, 1000).unwrap());
        assert!(std::fs::read_dir(&temporary).unwrap().next().is_none(), "a temporary file was left behind");
    }
}
