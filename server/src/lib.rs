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
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use subtle::ConstantTimeEq;

pub const MINUTE: i64 = 60_000;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;
/// A whole request. Records are sent a few hundred at a time.
const MAX_REQUEST: usize = 2 << 20;
/// A session ends when it was not used for this long, and in any case this long after signing in.
pub const SESSION_IDLE: i64 = 90 * DAY;
pub const SESSION_LIFE: i64 = 365 * DAY;
/// How many password hashes run at once. Each takes 19 MiB, so this bounds what signing in can
/// cost in memory whoever asks; the container's limit in compose.yml is sized for it.
pub const HASHES_AT_ONCE: usize = 3;
/// How many more may wait for their turn before the server says it is busy.
const HASHES_WAITING: usize = 24;
/// Requests being answered at once, and connections open at once.
const REQUESTS_AT_ONCE: usize = 24;
const CONNECTIONS: usize = 256;
/// The limiter remembers at most this many callers. Past it, new ones are refused until old
/// ones run out, rather than the memory growing.
const LIMITS_KEPT: usize = 200_000;

pub struct Config {
    /// For passkeys: `https://sync.r3dwolfie.com` and `sync.r3dwolfie.com`.
    pub origin: String,
    pub rp_id: String,
    /// The header a trusted proxy puts the caller's address in. Without one, the address the
    /// connection comes from is used.
    pub client_ip_header: Option<String>,
    /// Emails sent in all, whoever asks: the mailbox they go out through has limits of its own.
    pub mail_per_hour: u32,
    pub mail_per_day: u32,
    pub accounts_per_day: u32,
    /// The database file may grow to this many bytes. Then nothing new is stored.
    pub max_database: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            origin: "https://sync.r3dwolfie.com".into(),
            rp_id: "sync.r3dwolfie.com".into(),
            client_ip_header: None,
            mail_per_hour: 30,
            mail_per_day: 100,
            accounts_per_day: 50,
            max_database: 5 << 30,
        }
    }
}

pub struct State {
    db: Mutex<Connection>,
    /// Where the database is, for the backup's own connection. None for one in memory.
    path: Option<std::path::PathBuf>,
    secret: Vec<u8>,
    pub mailer: Arc<dyn mail::Mailer>,
    /// By what and who: when the window began, how long it is, and the count in it.
    limits: Mutex<HashMap<String, (i64, i64, u32)>>,
    passkeys: passkeys::Passkeys,
    config: Config,
    hashing: Arc<tokio::sync::Semaphore>,
    hashes_waiting: AtomicUsize,
    hashes_running: Arc<AtomicUsize>,
    /// The most password hashes that ever ran at once, for tests.
    pub hashes_peak: Arc<AtomicUsize>,
    requests: tokio::sync::Semaphore,
    /// Whether email can be sent, and when that was last looked up.
    mail_ready: Mutex<(i64, bool)>,
    /// Added to the clock, so tests can let time pass.
    pub skew: AtomicI64,
}

fn busy(code: &'static str) -> Error {
    Error { status: StatusCode::SERVICE_UNAVAILABLE, code, retry: Some(5) }
}

impl State {
    pub fn new(db: Connection, mailer: Arc<dyn mail::Mailer>, config: Config) -> Result<Arc<Self>, String> {
        let secret = db::secret(&db).map_err(|e| e.to_string())?;
        Ok(Arc::new(Self {
            path: db.path().filter(|p| !p.is_empty()).map(Into::into),
            db: Mutex::new(db),
            secret,
            mailer,
            limits: Mutex::default(),
            passkeys: passkeys::Passkeys::new(&config)?,
            config,
            hashing: Arc::new(tokio::sync::Semaphore::new(HASHES_AT_ONCE)),
            hashes_waiting: AtomicUsize::new(0),
            hashes_running: Arc::default(),
            hashes_peak: Arc::default(),
            requests: tokio::sync::Semaphore::new(REQUESTS_AT_ONCE),
            mail_ready: Mutex::new((i64::MIN, false)),
            skew: AtomicI64::new(0),
        }))
    }

    /// For a quick look or a single row. Never held across an `await`; anything that takes
    /// time goes through `with_db`.
    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs database work that can take a while off the threads that answer requests.
    async fn with_db<T: Send + 'static>(self: &Arc<Self>, work: impl FnOnce(&mut Connection) -> Result<T, Error> + Send + 'static) -> Result<T, Error> {
        let state = self.clone();
        let done = tokio::task::spawn_blocking(move || work(&mut state.db())).await;
        done.unwrap_or_else(|_| Err(refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error")))
    }

    /// Runs one password hash, a few at a time. When too many wait already, says so instead
    /// of letting them pile up.
    async fn hash<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Result<T, Error> {
        if self.hashes_waiting.fetch_add(1, Ordering::SeqCst) >= HASHES_WAITING {
            self.hashes_waiting.fetch_sub(1, Ordering::SeqCst);
            return Err(busy("busy"));
        }
        let permit = self.hashing.clone().acquire_owned().await;
        self.hashes_waiting.fetch_sub(1, Ordering::SeqCst);
        let (running, peak) = (self.hashes_running.clone(), self.hashes_peak.clone());
        // The permit goes with the work, not with this request: a caller that hangs up does
        // not free a place while its hash still runs.
        let done = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            let out = work();
            running.fetch_sub(1, Ordering::SeqCst);
            out
        });
        done.await.map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "server_error"))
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
    /// Checked and counted in one step, so that requests arriving together cannot all pass.
    fn limit(&self, what: &str, who: &str, max: u32, window: i64) -> Result<(), Error> {
        let now = self.now();
        let mut limits = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        let key = format!("{what} {who}");
        if !limits.contains_key(&key) && limits.len() >= LIMITS_KEPT {
            limits.retain(|_, (start, window, _)| now < *start + *window);
            if limits.len() >= LIMITS_KEPT {
                return Err(Error { status: StatusCode::TOO_MANY_REQUESTS, code: "too_many", retry: Some(60) });
            }
        }
        let entry = limits.entry(key).or_insert((now, window, 0));
        if now >= entry.0 + window {
            *entry = (now, window, 0);
        }
        if entry.2 >= max {
            return Err(Error { status: StatusCode::TOO_MANY_REQUESTS, code: "too_many", retry: Some((entry.0 + window - now) / 1000 + 1) });
        }
        entry.2 += 1;
        Ok(())
    }

    /// Takes back one count, for a try that turned out right.
    fn refund(&self, what: &str, who: &str) {
        if let Some(entry) = self.limits.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&format!("{what} {who}")) {
            entry.2 = entry.2.saturating_sub(1);
        }
    }

    fn forget_old_limits(&self) {
        let now = self.now();
        self.limits.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, (start, window, _)| now < *start + *window);
    }

    /// Whether email can be sent. The password file is looked for at most twice a minute.
    fn mail_ready(&self) -> bool {
        let now = self.now();
        let mut known = self.mail_ready.lock().unwrap_or_else(|e| e.into_inner());
        if now.saturating_sub(known.0) >= MINUTE / 2 || now < known.0 {
            *known = (now, self.mailer.ready());
        }
        known.1
    }

    /// Counts one email against what the server sends in all. Refuses when the hour or the day
    /// is used up: the mailbox behind it has its own limits, and must stay well under them.
    fn mail_budget(&self) -> Result<(), Error> {
        self.limit("mail", "hour", self.config.mail_per_hour, HOUR)?;
        let today = db::count_up(&self.db(), &format!("mail {}", date(self.now())))?;
        if today > self.config.mail_per_day as i64 {
            return Err(busy("email_busy"));
        }
        Ok(())
    }

    /// Sends an email after the request was answered, so that the answer takes equally long
    /// whether or not there was anything to send. The caller has counted it with `mail_budget`.
    fn send_later(self: &Arc<Self>, to: &str, (subject, text): (String, String)) {
        let (state, to) = (self.clone(), to.to_string());
        tokio::spawn(async move {
            if let Err(e) = state.mailer.send(&to, &subject, &text).await {
                println!("mail to {} failed: {e}", state.tag(&to));
            }
        });
    }

    /// A notice nobody asked for: sent if the budget allows, and dropped otherwise.
    fn notify(self: &Arc<Self>, to: &str, mail: (String, String)) {
        match self.mail_budget() {
            Ok(()) => self.send_later(to, mail),
            Err(_) => println!("a notice to {} was not sent: too many emails", self.tag(to)),
        }
    }

    /// Refuses once the database file is as large as it may get.
    fn room(&self, db: &Connection) -> Result<(), Error> {
        if db::size(db)? >= self.config.max_database {
            return Err(refused(StatusCode::INSUFFICIENT_STORAGE, "server_full"));
        }
        Ok(())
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

/// Where a request came from, for rate limits: an IPv4 address, or the /64 of an IPv6 one,
/// since whoever has one address there has all of its network.
struct Caller(String);

fn network(address: std::net::IpAddr) -> String {
    match address {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
    }
}

/// Whether the request came through the proxy in front, not from the machine itself.
fn proxied(parts: &Parts, state: &State) -> bool {
    let named = state.config.client_ip_header.as_deref();
    named.into_iter().chain(["x-forwarded-for", "cf-connecting-ip", "forwarded"]).any(|name| parts.headers.contains_key(name))
}

impl FromRequestParts<Arc<State>> for Caller {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<State>) -> Result<Self, Error> {
        // Only a real address counts. Anything else in the header falls back to where the
        // connection comes from, so made-up values do not each get limits of their own.
        let named = state.config.client_ip_header.as_ref().and_then(|name| parts.headers.get(name)?.to_str().ok()?.trim().parse().ok());
        let connected = || parts.extensions.get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
        Ok(Caller(named.or_else(connected).map_or_else(|| "unknown".into(), network)))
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
        if now - session.seen > SESSION_IDLE || now - session.created > SESSION_LIFE {
            db::delete_session(&db, &session.user, &session.id)?;
            return Err(signed_out());
        }
        if now - session.seen > MINUTE {
            db::seen(&db, &session.id, now)?;
        }
        Ok(Auth { user: session.user, session: session.id })
    }
}

/// Says that the server runs. Whether email is set up is told only to the machine itself:
/// a request that came through the proxy learns nothing more.
async fn health(axum::extract::State(state): axum::extract::State<Arc<State>>, request: Request) -> Json<serde_json::Value> {
    let (parts, _) = request.into_parts();
    if proxied(&parts, &state) {
        return Json(json!({ "ok": true }));
    }
    Json(json!({ "ok": true, "email": state.mail_ready() }))
}

/// One line per request, and no more than a few answered at once: past that the server says it
/// is busy instead of taking on more than its memory allows. The path of a request holds no
/// secret, and its query is left out.
async fn log(axum::extract::State(state): axum::extract::State<Arc<State>>, request: Request, next: axum::middleware::Next) -> Response {
    let (method, path, start) = (request.method().clone(), request.uri().path().to_string(), std::time::Instant::now());
    let response = match state.requests.try_acquire() {
        Ok(_permit) => next.run(request).await,
        Err(_) => busy("busy").into_response(),
    };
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
        // A request that is not answered in time, or whose body stops coming, is given up.
        .layer(tower_http::timeout::RequestBodyTimeoutLayer::new(BODY_PATIENCE))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, ANSWER_PATIENCE))
        .layer(axum::middleware::from_fn_with_state(state.clone(), log))
        .with_state(state)
}

const HEADER_PATIENCE: Duration = Duration::from_secs(15);
const BODY_PATIENCE: Duration = Duration::from_secs(20);
const ANSWER_PATIENCE: Duration = Duration::from_secs(45);

/// Answers connections until `stop` is done. A connection that does not send its request's
/// head in time is closed, and no more than a few hundred are open at once.
pub async fn serve(listener: tokio::net::TcpListener, state: Arc<State>, stop: impl Future<Output = ()>) {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    let app = app(state);
    let open = Arc::new(tokio::sync::Semaphore::new(CONNECTIONS));
    let mut stop = std::pin::pin!(stop);
    loop {
        let accepted = tokio::select! {
            _ = &mut stop => return,
            accepted = listener.accept() => accepted,
        };
        let Ok((stream, address)) = accepted else {
            tokio::time::sleep(Duration::from_millis(50)).await; // Out of files, say: not in a tight loop.
            continue;
        };
        let Ok(permit) = open.clone().try_acquire_owned() else { continue };
        let service = hyper_util::service::TowerToHyperService::new(app.clone().layer(axum::Extension(axum::extract::ConnectInfo(address))));
        tokio::spawn(async move {
            let _permit = permit;
            let mut server = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
            server.http1().timer(TokioTimer::new()).header_read_timeout(HEADER_PATIENCE);
            let _ = server.serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

/// Every hour: drops what has run out of time, and once a day writes a backup, keeping 14.
pub async fn housekeeping(state: Arc<State>, backups: std::path::PathBuf) {
    loop {
        let now = state.now();
        state.forget_old_limits();
        state.passkeys.forget_old(now);
        // A thousand records at a time, letting requests in between.
        loop {
            let today = date(now);
            let swept = state.with_db(move |db| Ok(db::sweep(db, now, SESSION_IDLE, SESSION_LIFE, &today)?)).await;
            match swept {
                Ok(true) => continue,
                Ok(false) => break,
                Err(_) => break println!("housekeeping: sweeping failed"),
            }
        }
        let today = backups.join(format!("r3dsync-{}.db", date(now)));
        if let (Some(path), false) = (state.path.clone(), today.exists()) {
            let folder = backups.clone();
            // Through a connection of its own: the copy takes a while, and requests go on meanwhile.
            let written = tokio::task::spawn_blocking(move || {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).map_err(|e| e.to_string())?;
                let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
                db.busy_timeout(Duration::from_secs(30)).map_err(|e| e.to_string())?;
                db::backup(&db, &today).map_err(|e| e.to_string())?;
                Ok::<_, String>(today)
            });
            match written.await {
                Ok(Ok(file)) => println!("backup written: {}", file.display()),
                Ok(Err(e)) => println!("backup failed: {e}"),
                Err(_) => println!("backup failed"),
            }
        }
        prune(&backups, &date(now - 14 * DAY));
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

/// Removes the backups made on or before `last`, a date. Their names sort by date.
fn prune(backups: &std::path::Path, last: &str) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(backups, std::fs::Permissions::from_mode(0o700));
    let last = format!("r3dsync-{last}.db");
    for entry in std::fs::read_dir(backups).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("r3dsync-") && name.ends_with(".db") && name <= last {
            let _ = std::fs::remove_file(entry.path());
        } else {
            // Also those written before backups were made private.
            db::private(&entry.path());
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
