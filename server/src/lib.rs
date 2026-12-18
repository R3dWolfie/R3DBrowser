//! The server behind R3D accounts and sync. It keeps accounts and encrypted records, and cannot
//! read what it keeps: see docs/SYNC.md for the protocol and what the server can see.
//!
//! Never log a password, key, token, code or email body here. An email address is logged only
//! through `State::tag`.
pub mod db;
pub mod mail;
mod accounts;
mod passkeys;
mod records;

use axum::extract::{FromRequestParts, Request};
use axum::http::{StatusCode, header, request::Parts};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::Connection;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use subtle::ConstantTimeEq;

pub const MINUTE: i64 = 60_000;
/// A whole request. Records are sent a few hundred at a time.
const MAX_REQUEST: usize = 2 << 20;

pub struct Config {
    /// For passkeys: `https://sync.r3dwolfie.com` and `sync.r3dwolfie.com`.
    pub origin: String,
    pub rp_id: String,
    /// The header a trusted proxy puts the caller's address in. Without one, the address the
    /// connection comes from is used.
    pub client_ip_header: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self { origin: "https://sync.r3dwolfie.com".into(), rp_id: "sync.r3dwolfie.com".into(), client_ip_header: None }
    }
}

pub struct State {
    db: Mutex<Connection>,
    secret: Vec<u8>,
    pub mailer: Arc<dyn mail::Mailer>,
    limits: Mutex<HashMap<String, (i64, u32)>>,
    passkeys: passkeys::Passkeys,
    config: Config,
    /// Added to the clock, so tests can let time pass.
    pub skew: AtomicI64,
}

impl State {
    pub fn new(db: Connection, mailer: Arc<dyn mail::Mailer>, config: Config) -> Result<Arc<Self>, String> {
        let secret = db::secret(&db).map_err(|e| e.to_string())?;
        Ok(Arc::new(Self {
            db: Mutex::new(db),
            secret,
            mailer,
            limits: Mutex::default(),
            passkeys: passkeys::Passkeys::new(&config)?,
            config,
            skew: AtomicI64::new(0),
        }))
    }

    /// Never held across an `await`.
    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Milliseconds since 1970.
    pub fn now(&self) -> i64 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        now.as_millis() as i64 + self.skew.load(Ordering::Relaxed)
    }

    fn mac(&self, purpose: &str, value: &str) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC takes a key of any length");
        mac.update(purpose.as_bytes());
        mac.update(&[0]);
        mac.update(value.as_bytes());
        mac.finalize().into_bytes().into()
    }

    /// Stands in for an email address in the log.
    pub fn tag(&self, email: &str) -> String {
        self.mac("log", email)[..4].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Counts one more of `what` by `who`, and refuses once there were `max` within `window`.
    fn limit(&self, what: &str, who: &str, max: u32, window: i64) -> Result<(), Error> {
        self.check(what, who, max, window)?;
        self.count(what, who, window);
        Ok(())
    }

    /// Refuses if `who` has used up `what`, without counting.
    fn check(&self, what: &str, who: &str, max: u32, window: i64) -> Result<(), Error> {
        let now = self.now();
        match self.limits.lock().unwrap().get(&format!("{what} {who}")) {
            Some((start, count)) if now < start + window && *count >= max => {
                Err(Error { status: StatusCode::TOO_MANY_REQUESTS, code: "too_many", retry: Some((start + window - now) / 1000 + 1) })
            }
            _ => Ok(()),
        }
    }

    fn count(&self, what: &str, who: &str, window: i64) {
        let now = self.now();
        let mut limits = self.limits.lock().unwrap();
        if limits.len() > 100_000 {
            // Nobody is held back longer than an hour.
            limits.retain(|_, (start, _)| now < *start + 60 * MINUTE);
        }
        let entry = limits.entry(format!("{what} {who}")).or_insert((now, 0));
        if now >= entry.0 + window {
            *entry = (now, 0);
        }
        entry.1 += 1;
    }

    /// Sends an email after the request was answered, so that the answer takes equally long
    /// whether or not there was anything to send.
    fn send_later(self: &Arc<Self>, to: &str, (subject, text): (String, String)) {
        let (state, to) = (self.clone(), to.to_string());
        tokio::spawn(async move {
            if let Err(e) = state.mailer.send(&to, &subject, &text).await {
                println!("mail to {} failed: {e}", state.tag(&to));
            }
        });
    }
}

// ---- Small things everything uses ----

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system has no random numbers");
    bytes
}

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// Bytes that travel as base64url without padding.
#[derive(Clone, Default)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&b64(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text);
        bytes.map(Bytes).map_err(|_| serde::de::Error::custom("not base64url"))
    }
}

#[derive(Debug)]
pub struct Error {
    status: StatusCode,
    code: &'static str,
    /// Seconds.
    retry: Option<i64>,
}

fn bad(code: &'static str) -> Error {
    Error { status: StatusCode::BAD_REQUEST, code, retry: None }
}

fn refused(status: StatusCode, code: &'static str) -> Error {
    Error { status, code, retry: None }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        println!("database: {e}");
        refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error")
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(json!({ "error": self.code }))).into_response();
        if let Some(seconds) = self.retry {
            response.headers_mut().insert(header::RETRY_AFTER, seconds.into());
        }
        response
    }
}

type Answer = Result<Json<serde_json::Value>, Error>;

/// Where a request came from, for rate limits.
struct Caller(String);

impl FromRequestParts<Arc<State>> for Caller {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<State>) -> Result<Self, Error> {
        let named = state.config.client_ip_header.as_ref().and_then(|name| parts.headers.get(name)?.to_str().ok());
        let connected = || parts.extensions.get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string());
        Ok(Caller(named.map(|ip| ip.trim().to_string()).or_else(connected).unwrap_or_else(|| "unknown".into())))
    }
}

/// A signed-in request.
struct Auth {
    user: String,
    session: String,
}

impl FromRequestParts<Arc<State>> for Auth {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<State>) -> Result<Self, Error> {
        let signed_out = || refused(StatusCode::UNAUTHORIZED, "signed_out");
        let value = parts.headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
        let token = value.and_then(|v| v.strip_prefix("Bearer ")).ok_or_else(signed_out)?;
        let hash = sha256(token.as_bytes());
        let db = state.db();
        let (session, stored) = db::session(&db, &hash)?.ok_or_else(signed_out)?;
        if !same(&stored, &hash) {
            return Err(signed_out());
        }
        let now = state.now();
        if now - session.seen > MINUTE {
            db::seen(&db, &session.id, now)?;
        }
        Ok(Auth { user: session.user, session: session.id })
    }
}

async fn health(axum::extract::State(state): axum::extract::State<Arc<State>>) -> Json<serde_json::Value> {
    Json(json!({ "ok": true, "email": state.mailer.ready() }))
}

/// One line per request. The path of a request holds no secret, and its query is left out.
async fn log(request: Request, next: axum::middleware::Next) -> Response {
    let (method, path, start) = (request.method().clone(), request.uri().path().to_string(), std::time::Instant::now());
    let response = next.run(request).await;
    if path != "/health" {
        println!("{method} {path} {} {}ms", response.status().as_u16(), start.elapsed().as_millis());
    }
    response
}

pub fn app(state: Arc<State>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/signup/start", post(accounts::signup_start))
        .route("/v1/signup/finish", post(accounts::signup_finish))
        .route("/v1/prelogin", post(accounts::prelogin))
        .route("/v1/login", post(accounts::login))
        .route("/v1/logout", post(accounts::logout))
        .route("/v1/account", get(accounts::account))
        .route("/v1/account/keys", get(accounts::keys))
        .route("/v1/account/verify", post(accounts::verify))
        .route("/v1/account/password", post(accounts::change_password))
        .route("/v1/account/delete", post(accounts::delete_account))
        .route("/v1/devices", get(accounts::devices))
        .route("/v1/devices/signout-others", post(accounts::sign_out_others))
        .route("/v1/devices/{id}", delete(accounts::sign_out_device))
        .route("/v1/reset/start", post(accounts::reset_start))
        .route("/v1/reset/check", post(accounts::reset_check))
        .route("/v1/reset/finish", post(accounts::reset_finish))
        .route("/v1/passkeys", get(passkeys::list))
        .route("/v1/passkeys/{id}", delete(passkeys::remove))
        .route("/v1/passkeys/register/start", post(passkeys::register_start))
        .route("/v1/passkeys/register/finish", post(passkeys::register_finish))
        .route("/v1/passkeys/login/start", post(passkeys::login_start))
        .route("/v1/passkeys/login/finish", post(passkeys::login_finish))
        .route("/v1/sync", delete(records::wipe))
        .route("/v1/sync/{collection}", get(records::changes).post(records::store))
        .fallback(|| async { refused(StatusCode::NOT_FOUND, "not_found") })
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST))
        .layer(axum::middleware::from_fn(log))
        .with_state(state)
}

/// Every hour: drops what has run out of time, and once a day writes a backup, keeping 14.
pub async fn housekeeping(state: Arc<State>, backups: std::path::PathBuf) {
    loop {
        let now = state.now();
        let today = backups.join(format!("r3dsync-{}.db", date(now)));
        let result = (|| {
            let db = state.db();
            db::sweep(&db, now)?;
            if !today.exists() {
                std::fs::create_dir_all(&backups).map_err(|_| rusqlite::Error::InvalidQuery)?;
                db::backup(&db, &today)?;
                println!("backup written: {}", today.display());
            }
            db::Result::Ok(())
        })();
        if let Err(e) = result {
            println!("housekeeping failed: {e}");
        }
        prune(&backups, &date(now - 14 * 24 * 60 * MINUTE));
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }
}

/// Removes the backups made on or before `last`, a date. Their names sort by date.
fn prune(backups: &std::path::Path, last: &str) {
    let last = format!("r3dsync-{last}.db");
    for entry in std::fs::read_dir(backups).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("r3dsync-") && name.ends_with(".db") && name <= last {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `2026-12-18`, in UTC.
fn date(ms: i64) -> String {
    // Howard Hinnant's days-to-civil.
    let days = ms.div_euclid(86_400_000) + 719_468;
    let (era, day_of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + (month <= 2) as i64;
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_old_backups() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_797_552_000_000), "2026-12-18");
        assert_eq!(date(1_709_164_800_000), "2024-02-29");
        assert_eq!(date(951_782_400_000 - 1), "2000-02-28");
        let dir = tempfile::tempdir().unwrap();
        for name in ["r3dsync-2026-12-01.db", "r3dsync-2026-12-04.db", "r3dsync-2026-12-05.db", "r3dsync.db", "notes.txt"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        prune(dir.path(), "2026-12-04");
        let mut left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "r3dsync-2026-12-05.db", "r3dsync.db"]);
    }
}
