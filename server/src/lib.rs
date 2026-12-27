//! The server behind R3D accounts and sync. It keeps accounts and encrypted records, and cannot
//! read what it keeps: see docs/SYNC.md for the protocol and what the server can see.
//!
//! Never log a password, key, token, code or email body here. An email address is logged only
//! through `State::tag`.
pub mod db;
pub mod mail;
mod accounts;
pub mod crashes;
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
/// Requests being answered at once, and connections open at once. Requests that hash a
/// password are not among these: they wait in the hashing queue, which has its own bound,
/// and so cannot take the places of everything else.
const REQUESTS_AT_ONCE: usize = 24;
const CONNECTIONS: usize = 256;
/// One caller's requests at once, whatever they are.
const REQUESTS_PER_CALLER: u32 = 4;
/// A body up to this size is read without further ado. Larger ones (uploads of records) are
/// read a few at a time, so that what is being read never takes much memory.
const SMALL_BODY: usize = 64 << 10;
const LARGE_BODIES_AT_ONCE: usize = 16;
/// The limiter remembers at most this many callers. Past it, new ones are refused until old
/// ones run out, rather than the memory growing.
const LIMITS_KEPT: usize = 50_000;
/// Of the emails the server may send, this share is kept for notices nobody asked for ("your
/// password was changed"): asking for codes cannot use it up, so a notice still goes out
/// after someone drained the rest.
const NOTICE_SHARE: u32 = 30;
/// And this share for reset codes. The rest is for sign-up codes.
const RESET_SHARE: u32 = 35;
/// Notices to one account in a day.
const NOTICES_PER_ACCOUNT: u32 = 3;
/// Large uploads being read at once for one account.
const LARGE_BODIES_PER_ACCOUNT: u32 = 2;
/// Devices waiting to be told of new records (`/v1/sync/{collection}/wait`). Each holds a
/// connection open and nothing else, so they have limits of their own: for one device (two, so
/// that one whose connection broke can ask again at once), one account, one caller (with more
/// room on the wider networks it is part of, as for the rate limits), and all together well
/// under the connections there are, so that waiting never crowds out the rest.
const WAITS_PER_DEVICE: u32 = 2;
const WAITS_PER_ACCOUNT: u32 = 4;
const WAITS_PER_CALLER: u32 = 16;
const WAITS_AT_ONCE: usize = 96;

/// What an email is for. Each kind has its own share of what the server sends.
#[derive(Clone, Copy)]
pub(crate) enum Mail {
    Signup,
    Reset,
    Notice,
}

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
    /// How long a new connection has to send its first request's head, and how long one that
    /// was answered may stay idle before the next: longer than the proxy in front keeps its
    /// connections, or it would now and then send a request into a closed one.
    pub first_head: Duration,
    pub idle: Duration,
    /// How long a request's body may take to arrive, all of it.
    pub body: Duration,
    /// How long a device that waits for news is kept waiting before it is told there is none.
    /// Shorter than the time a request may take here (45 seconds), and than the proxy in front
    /// waits for an answer (100), so a wait always ends with an answer and needs no keepalive.
    pub wait: Duration,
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
            first_head: Duration::from_secs(15),
            idle: Duration::from_secs(120),
            body: Duration::from_secs(5),
            wait: Duration::from_secs(40),
        }
    }
}

/// What the limiter counts, by what and who.
type Counted = HashMap<String, (i64, i64, u32)>;

pub struct State {
    db: Mutex<Connection>,
    /// Where the database is, for the backup's own connection. None for one in memory.
    path: Option<std::path::PathBuf>,
    secret: Vec<u8>,
    pub mailer: Arc<dyn mail::Mailer>,
    /// By what and who: when the window began, how long it is, and the count in it. With when
    /// the old ones were last thrown out.
    limits: Mutex<(Counted, i64)>,
    /// How many requests each caller has under way.
    under_way: Mutex<HashMap<String, u32>>,
    large_bodies: tokio::sync::Semaphore,
    /// When each global limit last said so in the log.
    said: Mutex<HashMap<&'static str, i64>>,
    passkeys: passkeys::Passkeys,
    config: Config,
    hashing: Arc<tokio::sync::Semaphore>,
    /// Places for hashes running or waiting. Each is held by the hash's own work, never by a
    /// counter that a caller who hangs up could leave behind.
    hash_places: Arc<tokio::sync::Semaphore>,
    hashes_running: Arc<AtomicUsize>,
    /// The most password hashes that ever ran at once, for tests.
    pub hashes_peak: Arc<AtomicUsize>,
    requests: Arc<tokio::sync::Semaphore>,
    /// What wakes the devices of an account that wait for news, while any does.
    waiting: Mutex<HashMap<String, Arc<News>>>,
    waits: Arc<tokio::sync::Semaphore>,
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
            hash_places: Arc::new(tokio::sync::Semaphore::new(HASHES_AT_ONCE + HASHES_WAITING)),
            under_way: Mutex::default(),
            large_bodies: tokio::sync::Semaphore::new(LARGE_BODIES_AT_ONCE),
            said: Mutex::default(),
            hashes_running: Arc::default(),
            hashes_peak: Arc::default(),
            requests: Arc::new(tokio::sync::Semaphore::new(REQUESTS_AT_ONCE)),
            waiting: Mutex::default(),
            waits: Arc::new(tokio::sync::Semaphore::new(WAITS_AT_ONCE)),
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
        // A place in the queue, given back when this is dropped: also when the caller hangs up
        // while waiting, which a counter would never hear of.
        let place = self.hash_places.clone().try_acquire_owned().map_err(|_| busy("busy"))?;
        let permit = self.hashing.clone().acquire_owned().await;
        let (running, peak) = (self.hashes_running.clone(), self.hashes_peak.clone());
        // Both go with the work, not with this request: a caller that hangs up does not free
        // a place while its hash still runs.
        let done = tokio::task::spawn_blocking(move || {
            let _held = (place, permit);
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
        let mut guard = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        let (limits, pruned) = &mut *guard;
        let key = format!("{what} {who}");
        if !limits.contains_key(&key) && limits.len() >= LIMITS_KEPT {
            // Going through all of them is not done for every request that finds it full.
            if (now - *pruned).abs() >= 10_000 {
                *pruned = now;
                limits.retain(|_, (start, window, _)| now < *start + *window);
            }
            if limits.len() >= LIMITS_KEPT {
                drop(guard);
                self.say("the limiter is full: new callers are refused");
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
        let mut limits = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        let key = format!("{what} {who}");
        if let Some(entry) = limits.0.get_mut(&key) {
            entry.2 = entry.2.saturating_sub(1);
            // Nothing counted is nothing to remember.
            if entry.2 == 0 {
                limits.0.remove(&key);
            }
        }
    }

    /// A limit on a caller: on its own network, and with more room on the wider ones it is
    /// part of, since whoever has a /48 has 65 536 networks to call from. `who` is put before
    /// each (an email address, for limits on the pair). All are counted, or none. The widest
    /// is asked first: once a /48 is refused, its 65 536 networks leave nothing behind to
    /// remember, or one of them could fill the limiter for everybody.
    fn limit_caller(&self, what: &str, who: &str, caller: &Caller, max: u32, window: i64) -> Result<(), Error> {
        for (n, (net, times)) in caller.nets.iter().enumerate().rev() {
            if let Err(e) = self.limit(what, &format!("{who} {net}"), max * times, window) {
                caller.nets[n + 1..].iter().for_each(|(net, _)| self.refund(what, &format!("{who} {net}")));
                return Err(e);
            }
        }
        Ok(())
    }

    fn refund_caller(&self, what: &str, who: &str, caller: &Caller) {
        caller.nets.iter().for_each(|(net, _)| self.refund(what, &format!("{who} {net}")));
    }

    /// How many callers the limiter remembers, for tests.
    pub fn limits_kept(&self) -> usize {
        self.limits.lock().unwrap_or_else(|e| e.into_inner()).0.len()
    }

    fn forget_old_limits(&self) {
        let now = self.now();
        self.limits.lock().unwrap_or_else(|e| e.into_inner()).0.retain(|_, (start, window, _)| now < *start + *window);
    }

    /// Says in the log that a limit of the whole server was reached, at most once a minute
    /// each: these are what someone should look at.
    fn say(&self, what: &'static str) {
        let now = self.now();
        let mut said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if said.get(what).is_none_or(|last| (now - last).abs() >= MINUTE) {
            said.insert(what, now);
            println!("LIMIT REACHED: {what}");
        }
    }

    /// Stands for a caller's network where it is kept, so that no address is ever stored.
    fn net_tag(&self, caller: &Caller) -> Vec<u8> {
        self.mac("caller", &caller.nets[0].0)[..16].to_vec()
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

    /// What the day and the hour allow of one kind of email, out of all the server may send.
    /// Each kind has its own: asking for sign-up codes cannot switch off resets for those who
    /// have an account, and neither can use up the notices.
    fn share(&self, kind: Mail, of: u32) -> u32 {
        let (notices, reset) = (of * NOTICE_SHARE / 100, of * RESET_SHARE / 100);
        let share = match kind {
            Mail::Notice => notices,
            Mail::Reset => reset,
            Mail::Signup => of.saturating_sub(notices + reset),
        };
        share.max(1)
    }

    /// Counts one email of its kind. Refuses when the hour or the day is used up: the mailbox
    /// behind the server has limits of its own, and must stay well under them. The day's count
    /// is kept in the database, so a restart does not hand out another day's worth.
    fn mail_budget(&self, kind: Mail) -> Result<(), Error> {
        let (name, full) = match kind {
            Mail::Signup => ("signup", "the emails for sign-up codes are used up: sign-up is off for now"),
            Mail::Reset => ("reset", "the emails for reset codes are used up: password reset is off for now"),
            Mail::Notice => ("notices", "the emails kept for notices are used up"),
        };
        let said = |e| {
            self.say(full);
            e
        };
        self.limit(name, "hour", self.share(kind, self.config.mail_per_hour), HOUR).map_err(said)?;
        let today = db::count_up(&self.db(), &format!("{name} {}", date(self.now())))?;
        if today > self.share(kind, self.config.mail_per_day) as i64 {
            return Err(said(busy("email_busy")));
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

    /// A notice nobody asked for, such as "your password was changed". These have emails kept
    /// for them that codes cannot use up, so nobody can drain the budget and then act unseen.
    /// An account gets a few a day: its holder cannot use the notices up and then do something
    /// the others would have been told of.
    fn notify(self: &Arc<Self>, to: &str, mail: (String, String)) {
        let counted = self.limit("notices-to", to, NOTICES_PER_ACCOUNT, DAY).and_then(|_| self.mail_budget(Mail::Notice));
        match counted {
            Ok(()) => self.send_later(to, mail),
            Err(_) => println!("NOTICE NOT SENT to {}: {}", self.tag(to), mail.0),
        }
    }

    /// One more of `what` under way, of at most `most`. Counted down when what is returned is
    /// dropped, however the request ends.
    fn hold(self: &Arc<Self>, what: String, most: u32) -> Result<UnderWay, Error> {
        let mut under_way = self.under_way.lock().unwrap_or_else(|e| e.into_inner());
        let count = under_way.entry(what.clone()).or_insert(0);
        if *count >= most {
            return Err(Error { status: StatusCode::TOO_MANY_REQUESTS, code: "too_many", retry: Some(1) });
        }
        *count += 1;
        Ok(UnderWay(self.clone(), what))
    }

    /// A place among the devices that wait for news of an account, and what wakes them.
    fn wait_for(self: &Arc<Self>, auth: &Auth, caller: &Caller, collection: &str) -> Result<Waiting, Error> {
        // A minute: a device that is refused goes back to looking now and then by itself.
        let later = |mut e: Error| {
            e.retry = Some(60);
            e
        };
        let mut held = vec![
            self.hold(format!("wait device {}", auth.session), WAITS_PER_DEVICE).map_err(later)?,
            self.hold(format!("wait account {}", auth.user), WAITS_PER_ACCOUNT).map_err(later)?,
        ];
        // Whoever has a /56 or a /48 has many networks to wait from: those are counted too.
        for (net, times) in &caller.nets {
            held.push(self.hold(format!("wait caller {net}"), WAITS_PER_CALLER * times).map_err(later)?);
        }
        let place = self.waits.clone().try_acquire_owned().map_err(|_| {
            self.say("as many devices wait for news as may: more are told to ask later");
            later(busy("busy"))
        })?;
        let news = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).entry(auth.user.clone()).or_default().clone();
        let noted = {
            let mut watched = news.watched.lock().unwrap_or_else(|e| e.into_inner());
            let entry = watched.entry(collection.to_string()).or_insert((0, 0));
            entry.1 += 1;
            entry.0
        };
        Ok(Waiting { state: self.clone(), user: auth.user.clone(), collection: collection.to_string(), noted, news, _held: (held, place) })
    }

    /// Tells the devices of an account that wait that something was stored in a collection,
    /// and the `modified` it got. They compare that with what they have seen: none of them
    /// asks the database again, however many wait and however often something is stored.
    fn wake(&self, user: &str, collection: &str, modified: i64) {
        if let Some(news) = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).get(user) {
            // Only collections somebody waits for are noted, so the list stays as short as the waiters are few.
            if let Some(newest) = news.watched.lock().unwrap_or_else(|e| e.into_inner()).get_mut(collection) {
                newest.0 = newest.0.max(modified);
                news.told.notify_waiters();
            }
        }
    }

    /// Tells the devices of an account that wait that some of its sessions have ended, so that
    /// those whose session it was stop waiting.
    fn sessions_ended(&self, user: &str) {
        if let Some(news) = self.waiting.lock().unwrap_or_else(|e| e.into_inner()).get(user) {
            news.ended.fetch_add(1, Ordering::SeqCst);
            news.told.notify_waiters();
        }
    }

    /// How many devices wait for news, for tests.
    pub fn waiting(&self) -> usize {
        WAITS_AT_ONCE - self.waits.available_permits()
    }

    /// Refuses once the database file is as large as it may get.
    fn room(&self, db: &Connection) -> Result<(), Error> {
        if db::size(db)? >= self.config.max_database {
            self.say("the database is as large as it may get: nothing new is stored");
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

/// Where a request came from, for rate limits: an IPv4 address, or for IPv6 the /64 the
/// address is in, since whoever has one address there has all of them. With it the /56 and the
/// /48 around it, which a home line or a tunnel hands out whole: those get limits too, with
/// more room (the number says how many times more).
#[derive(Clone, Debug, PartialEq)]
pub struct Caller {
    nets: Vec<(String, u32)>,
}

impl Caller {
    fn of(address: Option<std::net::IpAddr>) -> Self {
        let v4 = |v4: std::net::Ipv4Addr| vec![(v4.to_string(), 1)];
        let nets = match address {
            None => vec![("unknown".into(), 1)],
            Some(std::net::IpAddr::V4(address)) => v4(address),
            Some(std::net::IpAddr::V6(address)) => match address.to_ipv4_mapped() {
                Some(address) => v4(address),
                None => {
                    let s = address.segments();
                    vec![
                        (format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3]), 1),
                        (format!("{:x}:{:x}:{:x}:{:x}::/56", s[0], s[1], s[2], s[3] & 0xff00), 4),
                        // Carriers put many customers in one /48: one of them must not use up the others' share.
                        (format!("{:x}:{:x}:{:x}::/48", s[0], s[1], s[2]), 16),
                    ]
                }
            },
        };
        Self { nets }
    }

    fn from(parts: &Parts, state: &State) -> Self {
        // Only a real address counts. Anything else in the header falls back to where the
        // connection comes from, so made-up values do not each get limits of their own.
        let named = state.config.client_ip_header.as_ref().and_then(|name| parts.headers.get(name)?.to_str().ok()?.trim().parse().ok());
        let connected = || parts.extensions.get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
        Self::of(named.or_else(connected))
    }

    /// The narrowest: what one caller is.
    fn net(&self) -> &str {
        &self.nets[0].0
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
        Ok(Caller::from(parts, state))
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

/// One of a caller's requests under way. Counted down when dropped, however the request ends.
struct UnderWay(Arc<State>, String);

impl Drop for UnderWay {
    fn drop(&mut self) {
        let mut under_way = self.0.under_way.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = under_way.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                under_way.remove(&self.1);
            }
        }
    }
}

/// A device that waits for news. Its places are given back when this is dropped: when it was
/// answered, and when it hung up.
struct Waiting {
    state: Arc<State>,
    user: String,
    collection: String,
    /// The newest `modified` that was noted for the collection when this wait began. What
    /// was stored up to then is the database's to tell, which knows whether it is still there:
    /// a record that has since run out of time or was deleted is no news.
    noted: i64,
    news: Arc<News>,
    _held: (Vec<UnderWay>, tokio::sync::OwnedSemaphorePermit),
}

/// What the waiting devices of one account are told, while any of them waits.
#[derive(Default)]
struct News {
    told: tokio::sync::Notify,
    /// For each collection somebody waits for: the newest `modified` stored in it since, and
    /// how many wait for it.
    watched: Mutex<HashMap<String, (i64, u32)>>,
    /// Goes up whenever sessions of the account are ended.
    ended: std::sync::atomic::AtomicU64,
}

impl Waiting {
    /// Whether something newer than `since` was stored in the collection since the wait began.
    fn newer(&self, since: i64) -> bool {
        self.news.watched.lock().unwrap_or_else(|e| e.into_inner()).get(&self.collection).is_some_and(|newest| newest.0 > since.max(self.noted))
    }

    /// How often sessions of the account were ended so far.
    fn ended(&self) -> u64 {
        self.news.ended.load(Ordering::SeqCst)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut watched = self.news.watched.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = watched.get_mut(&self.collection) {
            entry.1 -= 1;
            if entry.1 == 0 {
                watched.remove(&self.collection);
            }
        }
        drop(watched);
        // The last one to go takes the account's entry along: the list and this one hold it.
        let mut waiting = self.state.waiting.lock().unwrap_or_else(|e| e.into_inner());
        if Arc::strong_count(&self.news) <= 2 {
            waiting.remove(&self.user);
        }
    }
}

/// What a request holds while it is answered: one of its caller's few requests at once, and
/// one of the places for requests being answered. A request that waits for news gives both
/// back while it waits, and holds a place among those who wait instead.
#[derive(Clone)]
struct Places(Arc<Mutex<Option<Held>>>);

type Held = (UnderWay, Option<tokio::sync::OwnedSemaphorePermit>);

impl Places {
    fn give_back(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// Requests that hash a password. They wait in the hashing queue, not among the others.
fn hashes(path: &str) -> bool {
    let paths = ["/v1/login", "/v1/signup/finish", "/v1/reset/finish", "/v1/account/verify", "/v1/account/password", "/v1/account/delete", "/v1/passkeys/register/start", "/v1/sync"];
    paths.contains(&path)
}

/// What every request goes through before it is answered: a few per caller at once; its
/// body read whole within a few seconds, before it takes one of the places for requests being
/// answered, so that bodies that trickle in hold nothing up; and then such a place.
async fn admit(state: &Arc<State>, request: Request, next: axum::middleware::Next) -> Result<Response, Error> {
    let (mut parts, body) = request.into_parts();
    let caller = Caller::from(&parts, state);
    let mine = state.hold(caller.net().to_string(), REQUESTS_PER_CALLER)?;
    let hashes = hashes(parts.uri.path());
    let most = if hashes { SMALL_BODY } else { MAX_REQUEST };
    let length = parts.headers.get(header::CONTENT_LENGTH).and_then(|l| l.to_str().ok()?.parse::<usize>().ok());
    if length.is_some_and(|length| length > most) {
        return Err(refused(StatusCode::PAYLOAD_TOO_LARGE, "too_large"));
    }
    // Without a length there is either no body, or one of a size not known beforehand.
    let large = length.map_or(parts.headers.contains_key(header::TRANSFER_ENCODING), |length| length > SMALL_BODY);
    // Only someone signed in sends anything large (records), so only they get to: the session
    // is looked up before a place for a large body is given, and an account has two of those.
    let reading = if large {
        let token = parts.headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "));
        let session = token.map(|token| db::session(&state.db(), &sha256(token.as_bytes()))).transpose()?.flatten();
        let Some((session, _)) = session else { return Err(refused(StatusCode::UNAUTHORIZED, "signed_out")) };
        let mine = state.hold(format!("account {}", session.user), LARGE_BODIES_PER_ACCOUNT)?;
        Some((mine, state.large_bodies.try_acquire().map_err(|_| busy("busy"))?))
    } else {
        None
    };
    let read = tokio::time::timeout(state.config.body, axum::body::to_bytes(body, most)).await;
    let bytes = read.map_err(|_| refused(StatusCode::REQUEST_TIMEOUT, "too_slow"))?.map_err(|_| refused(StatusCode::PAYLOAD_TOO_LARGE, "too_large"))?;
    drop(reading);
    let place = if hashes { None } else { Some(state.requests.clone().try_acquire_owned().map_err(|_| busy("busy"))?) };
    // Held until the request is answered: the handler has a copy only to give them back early.
    let places = Places(Arc::new(Mutex::new(Some((mine, place)))));
    parts.extensions.insert(places.clone());
    Ok(next.run(Request::from_parts(parts, axum::body::Body::from(bytes))).await)
}

/// One line per request. The path of a request holds no secret, and its query is left out.
async fn log(axum::extract::State(state): axum::extract::State<Arc<State>>, request: Request, next: axum::middleware::Next) -> Response {
    let (method, path, start) = (request.method().clone(), request.uri().path().to_string(), std::time::Instant::now());
    let response = admit(&state, request, next).await.unwrap_or_else(|e| e.into_response());
    // Nor a wait that ended as waits do: a signed-in browser asks for one all day long.
    let waited = path.ends_with("/wait") && response.status() == StatusCode::OK;
    if path != "/health" && !waited {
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
        .route("/v1/sync/{collection}/wait", get(records::wait))
        .route("/v1/crash", post(crashes::report))
        .fallback(|| async { refused(StatusCode::NOT_FOUND, "not_found") })
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST))
        // A request that is not answered in time is given up. Its body was read before that.
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, ANSWER_PATIENCE))
        .layer(axum::middleware::from_fn_with_state(state.clone(), log))
        .with_state(state)
}

const ANSWER_PATIENCE: Duration = Duration::from_secs(45);

/// Answers connections until `stop` is done. A new connection that does not send its first
/// request's head in time is closed. One that was answered may stay idle for longer than the
/// proxy in front keeps its connections, so the proxy never sends into one that was just closed.
/// No more than a few hundred are open at once.
pub async fn serve(listener: tokio::net::TcpListener, state: Arc<State>, stop: impl Future<Output = ()>) {
    use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
    let (first_head, idle) = (state.config.first_head, state.config.idle);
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
        // Set once a request's head has arrived whole on this connection.
        let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let noting = asked.clone();
        let app = app.clone().layer(axum::Extension(axum::extract::ConnectInfo(address))).layer(axum::middleware::from_fn(
            move |request: Request, next: axum::middleware::Next| {
                noting.store(true, Ordering::Relaxed);
                next.run(request)
            },
        ));
        let service = hyper_util::service::TowerToHyperService::new(app);
        tokio::spawn(async move {
            let _permit = permit;
            let mut server = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
            // The library has one time for every head, also the wait for the next on a
            // connection that is kept open. That one is the long one; the first is cut short here.
            server.http1().timer(TokioTimer::new()).header_read_timeout(idle);
            let connection = server.serve_connection(TokioIo::new(stream), service);
            let mut connection = std::pin::pin!(connection);
            tokio::select! {
                _ = &mut connection => return,
                _ = tokio::time::sleep(first_head) => {}
            }
            if asked.load(Ordering::Relaxed) {
                let _ = connection.await;
            }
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
pub(crate) fn date(ms: i64) -> String {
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
    fn a_full_limiter_refuses_new_callers_without_going_through_all_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let db = db::open(&dir.path().join("r3dsync.db")).unwrap();
        let state = State::new(db, Arc::new(mail::NoMail), Config::default()).unwrap();
        for n in 0..LIMITS_KEPT {
            state.limit("try", &n.to_string(), 1, HOUR).unwrap();
        }
        // Full: those it knows are still counted, new ones are refused.
        assert!(state.limit("try", "0", 2, HOUR).is_ok());
        assert_eq!(state.limit("try", "new", 1, HOUR).unwrap_err().code, "too_many");
        let pruned = state.limits.lock().unwrap().1;
        let start = std::time::Instant::now();
        for n in 0..20_000 {
            assert!(state.limit("try", &format!("new{n}"), 1, HOUR).is_err());
        }
        assert_eq!(state.limits.lock().unwrap().1, pruned, "the whole map was gone through again");
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert_eq!(state.limits.lock().unwrap().0.len(), LIMITS_KEPT);
        // Once the old ones have run out, there is room again.
        state.skew.fetch_add(HOUR + MINUTE, Ordering::Relaxed);
        state.limit("try", "new", 1, HOUR).unwrap();
        assert_eq!(state.limits.lock().unwrap().0.len(), 1);
    }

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
