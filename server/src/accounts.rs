//! Signing up, in and out, devices, and changing, resetting and deleting.
use crate::db::{self, User};
use crate::{Answer, Auth, Bytes, Caller, Error, HOUR, MINUTE, State, b64, bad, mail, random, refused, same, sha256};
use axum::Json;
use axum::extract::{Path, State as S};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// What the browser stretches the password with. Sent with the salt, so it can be raised later.
const KDF: (u32, u32, u32) = (64 * 1024, 3, 1);
const CODE_MINUTES: i64 = 15;
/// Wrong codes one caller may try for one address while a code lasts, and what a code takes
/// from everyone together before it is dead: 50 guesses at 8 digits get nowhere.
const CODE_TRIES: u32 = 5;
const CODE_TRIES_IN_ALL: i64 = 50;
const RESET_MINUTES: i64 = 15;
const TEN_MINUTES: i64 = 10 * MINUTE;

/// Lower case and trimmed, or nothing if it cannot be an address.
fn email(text: &str) -> Result<String, Error> {
    let email = text.trim().to_lowercase();
    let parts = email.split_once('@').filter(|(name, host)| !name.is_empty() && host.contains('.') && !host.ends_with('.'));
    let plain = email.len() <= 254 && !email.chars().any(|c| c.is_whitespace() || c.is_control() || "<>,;\"".contains(c));
    if parts.is_some() && plain { Ok(email) } else { Err(bad("bad_email")) }
}

fn sized(bytes: &Bytes, len: usize, code: &'static str) -> Result<(), Error> {
    if bytes.0.len() == len { Ok(()) } else { Err(bad(code)) }
}

/// A sealed 32-byte key: nonce, key and tag.
const WRAPPED: usize = 24 + 32 + 16;

fn device_name(name: &str) -> String {
    let name: String = name.trim().chars().filter(|c| !c.is_control()).take(64).collect();
    if name.is_empty() { "A computer".into() } else { name }
}

// ---- The hash of authKey ----

/// The memory the hashes work in: 19 MiB each, as many as run at once, made once and used
/// again. Asked for anew each time, the allocator kept what every thread had freed, and a few
/// hundred sign-ins left the server holding half a gigabyte.
static MEMORY: std::sync::Mutex<Vec<Vec<argon2::Block>>> = std::sync::Mutex::new(Vec::new());
const HASH_KIB: u32 = 19 * 1024;

fn argon(auth_key: &[u8], salt: &[u8]) -> [u8; 32] {
    let params = argon2::Params::new(HASH_KIB, 2, 1, Some(32)).expect("valid Argon2 parameters");
    let lent = MEMORY.lock().unwrap_or_else(|e| e.into_inner()).pop();
    let mut memory = lent.unwrap_or_else(|| vec![argon2::Block::new(); HASH_KIB as usize]);
    let mut out = [0; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into_with_memory(auth_key, salt, &mut out, &mut memory)
        .expect("Argon2 with valid sizes");
    let mut kept = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() < crate::HASHES_AT_ONCE {
        kept.push(memory);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn hashing_in_memory_used_before_gives_the_same() {
        // Worked out with the same parameters and fresh memory, before the memory was kept.
        let first = super::argon(b"an auth key of thirty-two bytes!", b"0123456789abcdef");
        let _ = super::argon(b"another one, to dirty the memory", b"fedcba9876543210");
        assert_eq!(super::argon(b"an auth key of thirty-two bytes!", b"0123456789abcdef"), first);
        let params = argon2::Params::new(super::HASH_KIB, 2, 1, Some(32)).unwrap();
        let mut fresh = [0; 32];
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password_into(b"an auth key of thirty-two bytes!", b"0123456789abcdef", &mut fresh)
            .unwrap();
        assert_eq!(first, fresh);
    }
}

/// Salt, then hash. Slow on purpose, so never on the threads that serve requests, and only a
/// few at once.
async fn hash_auth(state: &State, auth_key: Vec<u8>) -> Result<Vec<u8>, Error> {
    state
        .hash(move || {
            let salt = random::<16>();
            [&salt[..], &argon(&auth_key, &salt)].concat()
        })
        .await
}

/// Whether `auth_key` is the account's. Takes as long for an account that does not exist.
async fn right_auth(state: &State, user: Option<&User>, auth_key: Vec<u8>) -> Result<bool, Error> {
    let stored = user.map(|u| u.auth_hash.clone()).filter(|hash| hash.len() == 48);
    state
        .hash(move || {
            let known = stored.is_some();
            let stored = stored.unwrap_or_else(|| vec![0; 48]);
            same(&argon(&auth_key, &stored[..16]), &stored[16..]) && known
        })
        .await
}

/// What an address is held to from everyone together. It has to exist, or many callers could
/// guess without end; and it must not become a way to lock the owner out. So a caller from a
/// network the account was signed in to before is let past it, held only by its own limits.
/// Returns whether it was counted.
fn ceiling(state: &State, what: &str, email: &str, user: Option<&User>, caller: &Caller, max: u32, window: i64) -> Result<bool, Error> {
    match state.limit(what, email, max, window) {
        Ok(()) => Ok(true),
        Err(e) => match user {
            Some(user) if db::caller_is_known(&state.db(), &user.id, &state.net_tag(caller))? => Ok(false),
            _ => Err(e),
        },
    }
}

// ---- Codes ----

fn new_code() -> String {
    // Eight digits, each equally likely: numbers at or above the limit would favour low ones.
    loop {
        let number = u32::from_le_bytes(random::<4>());
        if number < 4_200_000_000 {
            return format!("{:08}", number % 100_000_000);
        }
    }
}

fn code_hash(state: &State, email: &str, kind: &str, code: &str) -> Vec<u8> {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    state.mac("code", &format!("{kind} {email} {digits}")).to_vec()
}

/// Whether `code` is one of those waiting for this address. A caller gets a few wrong tries
/// per address; a right one does not count.
fn right_code(state: &State, email: &str, kind: &str, code: &str, caller: &Caller) -> Result<bool, Error> {
    let who = format!("{kind} {email}");
    state.limit_caller("tries", &who, caller, CODE_TRIES, CODE_MINUTES * MINUTE)?;
    let waiting = db::try_codes(&state.db(), email, kind, state.now(), CODE_TRIES_IN_ALL)?;
    let given = code_hash(state, email, kind, code);
    // Compared also when none is waiting, and against each, so that all take equally long.
    let mut right = false;
    for stored in waiting.iter().chain([&vec![0; 32]]) {
        right |= same(stored, &given) && !waiting.is_empty();
    }
    if right {
        state.refund_caller("tries", &who, caller);
    }
    Ok(right)
}

/// What asking for a code is held to: a few an hour per caller, so that the limits on what
/// the server sends in all are a backstop and not the first thing one caller runs into; so
/// many per address from anyone; and then those limits.
fn may_send(state: &State, kind: crate::Mail, email: &str, user: Option<&User>, caller: &Caller) -> Result<(), Error> {
    mail_ready(state)?;
    state.limit_caller("send-ip", "", caller, 3, HOUR)?;
    ceiling(state, "send-email", email, user, caller, 15, HOUR)?;
    state.mail_budget(kind)
}

fn mail_ready(state: &State) -> Result<(), Error> {
    if state.mail_ready() { Ok(()) } else { Err(refused(StatusCode::SERVICE_UNAVAILABLE, "email_not_set_up")) }
}

// ---- Sessions ----

fn new_session(state: &State, user: &User, device: &str) -> Result<Value, Error> {
    let (token, id) = (b64(&random::<32>()), uuid::Uuid::new_v4().to_string());
    db::add_session(&state.db(), &id, &user.id, &sha256(token.as_bytes()), &device_name(device), state.now())?;
    Ok(json!({ "token": token, "device_id": id, "email": user.email }))
}

fn keys_of(user: &User) -> Value {
    json!({
        "salt": b64(&user.salt), "m": KDF.0, "t": KDF.1, "p": KDF.2,
        "wrapped_key": b64(&user.wrapped_key),
        "recovery_wrapped_key": b64(&user.recovery_wrapped_key),
        "recovery_escrow": b64(&user.recovery_escrow),
    })
}

/// A session and the keys, in one answer.
pub fn signed_in(state: &State, user: &User, device: &str) -> Answer {
    let (mut answer, keys) = (new_session(state, user, device)?, keys_of(user));
    answer.as_object_mut().expect("an object").extend(keys.as_object().expect("an object").clone());
    Ok(Json(answer))
}

fn user_of(state: &State, auth: &Auth) -> Result<User, Error> {
    db::user_by_id(&state.db(), &auth.user)?.ok_or_else(|| refused(StatusCode::UNAUTHORIZED, "signed_out"))
}

// ---- Signing up ----

#[derive(Deserialize)]
pub struct Email {
    email: String,
}

pub async fn signup_start(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<Email>) -> Answer {
    let email = email(&body.email)?;
    // Nobody is let past the address's ceiling here: that would tell who has an account.
    may_send(&state, crate::Mail::Signup, &email, None, &caller)?;
    let known = db::user_by_email(&state.db(), &email)?.is_some();
    // The same work either way: a code is made and hashed even if it is thrown away.
    let code = new_code();
    let hash = code_hash(&state, &email, "signup", &code);
    // Stored either way, so both take equally long; under "unused" no code is ever looked for.
    // A code sent earlier stays good: asking again, by anyone, does not take it away.
    db::add_code(&state.db(), &email, if known { "unused" } else { "signup" }, &hash, state.now() + CODE_MINUTES * MINUTE, state.now())?;
    state.send_later(&email, if known { mail::already_registered() } else { mail::signup_code(&code) });
    println!("sign-up code asked for {}", state.tag(&email));
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct SignupFinish {
    email: String,
    code: String,
    salt: Bytes,
    auth_key: Bytes,
    wrapped_key: Bytes,
    recovery_wrapped_key: Bytes,
    recovery_verifier: Bytes,
    recovery_escrow: Bytes,
    #[serde(default)]
    device: String,
}

pub async fn signup_finish(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<SignupFinish>) -> Answer {
    let email = email(&body.email)?;
    sized(&body.salt, 16, "bad_salt")?;
    sized(&body.auth_key, 32, "bad_key")?;
    sized(&body.wrapped_key, WRAPPED, "bad_key")?;
    sized(&body.recovery_wrapped_key, WRAPPED, "bad_key")?;
    sized(&body.recovery_verifier, 32, "bad_key")?;
    sized(&body.recovery_escrow, WRAPPED, "bad_key")?;
    state.limit_caller("code-ip", "", &caller, 20, TEN_MINUTES)?;
    state.limit("code-email", &email, 50, TEN_MINUTES)?;
    if !right_code(&state, &email, "signup", &body.code, &caller)? {
        return Err(bad("wrong_code"));
    }
    state.room(&state.db())?;
    // Counted in the database, so that a restart does not start the day over.
    if db::count_up(&state.db(), &format!("accounts {}", crate::date(state.now())))? > state.config.accounts_per_day as i64 {
        state.say("as many accounts were made today as may be: sign-up is off until tomorrow");
        return Err(Error { status: StatusCode::TOO_MANY_REQUESTS, code: "too_many", retry: Some(3600) });
    }
    let user = User {
        id: uuid::Uuid::new_v4().to_string(),
        email: email.clone(),
        created: state.now(),
        salt: body.salt.0,
        auth_hash: hash_auth(&state, body.auth_key.0).await?,
        wrapped_key: body.wrapped_key.0,
        recovery_wrapped_key: body.recovery_wrapped_key.0,
        recovery_verifier: body.recovery_verifier.0,
        recovery_escrow: body.recovery_escrow.0,
    };
    let added = db::add_user(&state.db(), &user)?;
    db::drop_codes(&state.db(), &email, "signup")?;
    if !added {
        return Err(bad("wrong_code")); // Made in the meantime, with another code.
    }
    println!("account made for {}", state.tag(&email));
    signed_in(&state, &user, &body.device)
}

// ---- Signing in ----

pub async fn prelogin(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<Email>) -> Answer {
    let email = email(&body.email)?;
    state.limit_caller("prelogin-ip", "", &caller, 60, TEN_MINUTES)?;
    let salt = match db::user_by_email(&state.db(), &email)? {
        Some(user) => user.salt,
        // Always the same for an address, as a real one would be.
        None => state.mac("salt", &email)[..16].to_vec(),
    };
    Ok(Json(json!({ "salt": b64(&salt), "m": KDF.0, "t": KDF.1, "p": KDF.2 })))
}

#[derive(Deserialize)]
pub struct Login {
    email: String,
    auth_key: Bytes,
    #[serde(default)]
    device: String,
}

pub async fn login(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<Login>) -> Answer {
    let email = email(&body.email)?;
    // Counted before the password is looked at, and given back if it was right: tries that
    // arrive together cannot all get through before any of them is counted.
    state.limit_caller("login-ip", "", &caller, 20, TEN_MINUTES)?;
    state.limit_caller("login", &email, &caller, 10, TEN_MINUTES)?;
    let user = db::user_by_email(&state.db(), &email)?;
    let counted = ceiling(&state, "login-email", &email, user.as_ref(), &caller, 100, TEN_MINUTES)?;
    if !right_auth(&state, user.as_ref(), body.auth_key.0).await? {
        println!("sign-in refused for {}", state.tag(&email));
        return Err(refused(StatusCode::UNAUTHORIZED, "wrong_login"));
    }
    state.refund_caller("login-ip", "", &caller);
    state.refund_caller("login", &email, &caller);
    if counted {
        state.refund("login-email", &email);
    }
    let user = user.expect("checked with the key");
    db::know_caller(&state.db(), &user.id, &state.net_tag(&caller), state.now())?;
    signed_in(&state, &user, &body.device)
}

pub async fn logout(S(state): S<Arc<State>>, auth: Auth) -> Answer {
    db::delete_session(&state.db(), &auth.user, &auth.session)?;
    Ok(Json(json!({})))
}

// ---- The account ----

pub async fn account(S(state): S<Arc<State>>, auth: Auth) -> Answer {
    let user = user_of(&state, &auth)?;
    let (bytes, records) = db::usage(&state.db(), &auth.user)?;
    Ok(Json(json!({ "email": user.email, "created": user.created, "usage": bytes, "records": records, "limit": db::MAX_BYTES })))
}

pub async fn keys(S(state): S<Arc<State>>, auth: Auth) -> Answer {
    Ok(Json(keys_of(&user_of(&state, &auth)?)))
}

/// The account, if `auth_key` is its password's. Wrong ones are counted.
pub(crate) async fn with_password(state: &State, auth: &Auth, auth_key: &Bytes) -> Result<User, Error> {
    state.limit("password", &auth.user, 10, TEN_MINUTES)?;
    let user = user_of(state, auth)?;
    if !right_auth(state, Some(&user), auth_key.0.clone()).await? {
        return Err(refused(StatusCode::FORBIDDEN, "wrong_password"));
    }
    state.refund("password", &auth.user);
    Ok(user)
}

#[derive(Deserialize)]
pub struct AuthKey {
    pub(crate) auth_key: Bytes,
}

pub async fn verify(S(state): S<Arc<State>>, auth: Auth, Json(body): Json<AuthKey>) -> Answer {
    with_password(&state, &auth, &body.auth_key).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct ChangePassword {
    auth_key: Bytes,
    salt: Bytes,
    new_auth_key: Bytes,
    wrapped_key: Bytes,
}

pub async fn change_password(S(state): S<Arc<State>>, auth: Auth, Json(body): Json<ChangePassword>) -> Answer {
    sized(&body.salt, 16, "bad_salt")?;
    sized(&body.new_auth_key, 32, "bad_key")?;
    sized(&body.wrapped_key, WRAPPED, "bad_key")?;
    let user = with_password(&state, &auth, &body.auth_key).await?;
    let hash = hash_auth(&state, body.new_auth_key.0).await?;
    {
        let db = state.db();
        db::set_password(&db, &user.id, &body.salt.0, &hash, &body.wrapped_key.0)?;
        db::delete_sessions(&db, &user.id, Some(&auth.session))?;
    }
    state.notify(&user.email, mail::password_changed());
    println!("password changed for {}", state.tag(&user.email));
    Ok(Json(json!({})))
}

pub async fn delete_account(S(state): S<Arc<State>>, auth: Auth, Json(body): Json<AuthKey>) -> Answer {
    let user = with_password(&state, &auth, &body.auth_key).await?;
    // Sessions, passkeys and records go with it.
    let id = user.id.clone();
    state.with_db(move |db| Ok(db::delete_user(db, &id)?)).await?;
    state.notify(&user.email, mail::account_deleted());
    println!("account deleted for {}", state.tag(&user.email));
    Ok(Json(json!({})))
}

// ---- Devices ----

pub async fn devices(S(state): S<Arc<State>>, auth: Auth) -> Answer {
    let devices: Vec<Value> = db::sessions(&state.db(), &auth.user)?
        .iter()
        .map(|s| json!({ "id": s.id, "name": s.name, "created": s.created, "seen": s.seen, "current": s.id == auth.session }))
        .collect();
    Ok(Json(json!({ "devices": devices })))
}

pub async fn sign_out_device(S(state): S<Arc<State>>, auth: Auth, Path(id): Path<String>) -> Answer {
    if !db::delete_session(&state.db(), &auth.user, &id)? {
        return Err(refused(StatusCode::NOT_FOUND, "not_found"));
    }
    Ok(Json(json!({})))
}

pub async fn sign_out_others(S(state): S<Arc<State>>, auth: Auth) -> Answer {
    db::delete_sessions(&state.db(), &auth.user, Some(&auth.session))?;
    Ok(Json(json!({})))
}

// ---- Resetting the password ----

pub async fn reset_start(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<Email>) -> Answer {
    let email = email(&body.email)?;
    let user = db::user_by_email(&state.db(), &email)?;
    may_send(&state, crate::Mail::Reset, &email, user.as_ref(), &caller)?;
    let known = user.is_some();
    let code = new_code();
    let hash = code_hash(&state, &email, "reset", &code);
    // An address without an account gets no email: whoever asked learns nothing either way.
    db::add_code(&state.db(), &email, if known { "reset" } else { "unused" }, &hash, state.now() + CODE_MINUTES * MINUTE, state.now())?;
    if known {
        state.send_later(&email, mail::reset_code(&code));
    }
    println!("reset code asked for {}", state.tag(&email));
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct ResetCheck {
    email: String,
    code: String,
}

pub async fn reset_check(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<ResetCheck>) -> Answer {
    let email = email(&body.email)?;
    state.limit_caller("code-ip", "", &caller, 20, TEN_MINUTES)?;
    let user = db::user_by_email(&state.db(), &email)?;
    ceiling(&state, "code-email", &email, user.as_ref(), &caller, 50, TEN_MINUTES)?;
    let right = right_code(&state, &email, "reset", &body.code, &caller)?;
    let Some(user) = user.filter(|_| right) else { return Err(bad("wrong_code")) };
    let token = b64(&random::<32>());
    let db = state.db();
    db::drop_codes(&db, &email, "reset")?;
    db::add_reset(&db, &sha256(token.as_bytes()), &user.id, state.now() + RESET_MINUTES * MINUTE)?;
    Ok(Json(json!({ "reset_token": token, "recovery_wrapped_key": b64(&user.recovery_wrapped_key) })))
}

#[derive(Deserialize)]
pub struct ResetFinish {
    reset_token: String,
    salt: Bytes,
    auth_key: Bytes,
    wrapped_key: Bytes,
    /// With the recovery key: proof of holding it. The data stays.
    recovery_auth: Option<Bytes>,
    /// Without: a new recovery key's parts. The data goes.
    recovery_wrapped_key: Option<Bytes>,
    recovery_verifier: Option<Bytes>,
    recovery_escrow: Option<Bytes>,
    #[serde(default)]
    device: String,
}

pub async fn reset_finish(S(state): S<Arc<State>>, caller: Caller, Json(body): Json<ResetFinish>) -> Answer {
    sized(&body.salt, 16, "bad_salt")?;
    sized(&body.auth_key, 32, "bad_key")?;
    sized(&body.wrapped_key, WRAPPED, "bad_key")?;
    let fresh = match (&body.recovery_auth, &body.recovery_wrapped_key, &body.recovery_verifier, &body.recovery_escrow) {
        (Some(_), None, None, None) => None,
        (None, Some(wrapped), Some(verifier), Some(escrow)) => {
            sized(wrapped, WRAPPED, "bad_key")?;
            sized(verifier, 32, "bad_key")?;
            sized(escrow, WRAPPED, "bad_key")?;
            Some((wrapped, verifier, escrow))
        }
        _ => return Err(bad("bad_key")),
    };
    state.limit_caller("code-ip", "", &caller, 20, TEN_MINUTES)?;
    let expired = || bad("reset_expired");
    // Looked up before the costly hash: a made-up token gets no work out of the server.
    let token = sha256(body.reset_token.as_bytes());
    if !db::reset_waits(&state.db(), &token, state.now())? {
        return Err(expired());
    }
    let hash = hash_auth(&state, body.auth_key.0).await?;
    let now = state.now();
    let (salt, wrapped_key, proof) = (body.salt.0, body.wrapped_key.0, body.recovery_auth.map(|p| p.0));
    let fresh = fresh.map(|(wrapped, verifier, escrow)| (wrapped.0.clone(), verifier.0.clone(), escrow.0.clone()));
    let erased = fresh.is_some();
    let user = state.with_db(move |db| {
        // The token is used up here, right or wrong.
        let id = db::take_reset(db, &token, now)?.ok_or_else(expired)?;
        let user = db::user_by_id(db, &id)?.ok_or_else(expired)?;
        if let Some(proof) = &proof
            && !same(&sha256(proof), &user.recovery_verifier)
        {
            return Err(refused(StatusCode::FORBIDDEN, "wrong_recovery_key"));
        }
        let tx = db.transaction()?;
        if let Some((wrapped, verifier, escrow)) = &fresh {
            // Nothing that the old key could open is left behind.
            db::delete_records(&tx, &id)?;
            db::set_recovery(&tx, &id, wrapped, verifier, escrow)?;
        }
        db::set_password(&tx, &id, &salt, &hash, &wrapped_key)?;
        db::delete_sessions(&tx, &id, None)?;
        for (passkey, ..) in db::passkeys(&tx, &id)? {
            db::delete_passkey(&tx, &id, &passkey)?;
        }
        tx.commit()?;
        db::user_by_id(db, &id)?.ok_or_else(expired)
    });
    let user = user.await?;
    state.notify(&user.email, mail::password_reset(!erased));
    println!("password reset for {}, data {}", state.tag(&user.email), if erased { "erased" } else { "kept" });
    signed_in(&state, &user, &body.device)
}
