//! Signing up, in and out, devices, and changing, resetting and deleting.
use crate::db::{self, User};
use crate::{Answer, Auth, Bytes, Caller, Error, MINUTE, State, b64, bad, mail, random, refused, same, sha256};
use axum::Json;
use axum::extract::{Path, State as S};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// What the browser stretches the password with. Sent with the salt, so it can be raised later.
const KDF: (u32, u32, u32) = (64 * 1024, 3, 1);
const CODE_MINUTES: i64 = 15;
const CODE_TRIES: i64 = 5;
const RESET_MINUTES: i64 = 15;
const TEN_MINUTES: i64 = 10 * MINUTE;
const HOUR: i64 = 60 * MINUTE;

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

fn argon(auth_key: &[u8], salt: &[u8]) -> [u8; 32] {
    let params = argon2::Params::new(19 * 1024, 2, 1, Some(32)).expect("valid Argon2 parameters");
    let mut out = [0; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(auth_key, salt, &mut out)
        .expect("Argon2 with valid sizes");
    out
}

/// Salt, then hash. Slow on purpose, so never on the threads that serve requests.
async fn hash_auth(auth_key: Vec<u8>) -> Vec<u8> {
    let hash = tokio::task::spawn_blocking(move || {
        let salt = random::<16>();
        [&salt[..], &argon(&auth_key, &salt)].concat()
    });
    hash.await.expect("hashing does not panic")
}

/// Whether `auth_key` is the account's. Takes as long for an account that does not exist.
async fn right_auth(user: Option<&User>, auth_key: Vec<u8>) -> bool {
    let stored = user.map(|u| u.auth_hash.clone()).filter(|hash| hash.len() == 48);
    let checked = tokio::task::spawn_blocking(move || {
        let known = stored.is_some();
        let stored = stored.unwrap_or_else(|| vec![0; 48]);
        same(&argon(&auth_key, &stored[..16]), &stored[16..]) && known
    });
    checked.await.expect("hashing does not panic")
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

/// Whether `code` is the one waiting for this address. Wrong ones are counted.
fn right_code(state: &State, email: &str, kind: &str, code: &str) -> Result<bool, Error> {
    let stored = db::try_code(&state.db(), email, kind, state.now(), CODE_TRIES)?;
    // Compared also when none is waiting, so that both take equally long.
    let right = same(&stored.clone().unwrap_or_else(|| vec![0; 32]), &code_hash(state, email, kind, code));
    Ok(right && stored.is_some())
}

fn mail_ready(state: &State) -> Result<(), Error> {
    if state.mailer.ready() { Ok(()) } else { Err(refused(StatusCode::SERVICE_UNAVAILABLE, "email_not_set_up")) }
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

pub async fn signup_start(S(state): S<Arc<State>>, Caller(caller): Caller, Json(body): Json<Email>) -> Answer {
    let email = email(&body.email)?;
    mail_ready(&state)?;
    state.limit("send-ip", &caller, 10, HOUR)?;
    state.limit("send", &email, 5, HOUR)?;
    let known = db::user_by_email(&state.db(), &email)?.is_some();
    // The same work either way: a code is made and hashed even if it is thrown away.
    let code = new_code();
    let hash = code_hash(&state, &email, "signup", &code);
    // Stored either way, so both take equally long; under "unused" no code is ever looked for.
    db::set_code(&state.db(), &email, if known { "unused" } else { "signup" }, &hash, state.now() + CODE_MINUTES * MINUTE)?;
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

pub async fn signup_finish(S(state): S<Arc<State>>, Caller(caller): Caller, Json(body): Json<SignupFinish>) -> Answer {
    let email = email(&body.email)?;
    sized(&body.salt, 16, "bad_salt")?;
    sized(&body.auth_key, 32, "bad_key")?;
    sized(&body.wrapped_key, WRAPPED, "bad_key")?;
    sized(&body.recovery_wrapped_key, WRAPPED, "bad_key")?;
    sized(&body.recovery_verifier, 32, "bad_key")?;
    sized(&body.recovery_escrow, WRAPPED, "bad_key")?;
    state.limit("code-ip", &caller, 10, TEN_MINUTES)?;
    state.limit("code", &email, 10, TEN_MINUTES)?;
    if !right_code(&state, &email, "signup", &body.code)? {
        return Err(bad("wrong_code"));
    }
    let user = User {
        id: uuid::Uuid::new_v4().to_string(),
        email: email.clone(),
        created: state.now(),
        salt: body.salt.0,
        auth_hash: hash_auth(body.auth_key.0).await,
        wrapped_key: body.wrapped_key.0,
        recovery_wrapped_key: body.recovery_wrapped_key.0,
        recovery_verifier: body.recovery_verifier.0,
        recovery_escrow: body.recovery_escrow.0,
    };
    let added = db::add_user(&state.db(), &user)?;
    db::drop_code(&state.db(), &email, "signup")?;
    if !added {
        return Err(bad("wrong_code")); // Made in the meantime, with another code.
    }
    println!("account made for {}", state.tag(&email));
    signed_in(&state, &user, &body.device)
}

// ---- Signing in ----

pub async fn prelogin(S(state): S<Arc<State>>, Caller(caller): Caller, Json(body): Json<Email>) -> Answer {
    let email = email(&body.email)?;
    state.limit("prelogin-ip", &caller, 60, TEN_MINUTES)?;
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

pub async fn login(S(state): S<Arc<State>>, Caller(caller): Caller, Json(body): Json<Login>) -> Answer {
    let email = email(&body.email)?;
    state.check("login-ip", &caller, 10, TEN_MINUTES)?;
    state.check("login", &email, 10, TEN_MINUTES)?;
    let user = db::user_by_email(&state.db(), &email)?;
    if !right_auth(user.as_ref(), body.auth_key.0).await {
        state.count("login-ip", &caller, TEN_MINUTES);
        state.count("login", &email, TEN_MINUTES);
        println!("sign-in refused for {}", state.tag(&email));
        return Err(refused(StatusCode::UNAUTHORIZED, "wrong_login"));
    }
    signed_in(&state, &user.expect("checked with the key"), &body.device)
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
async fn with_password(state: &State, auth: &Auth, auth_key: &Bytes) -> Result<User, Error> {
    state.check("password", &auth.user, 10, TEN_MINUTES)?;
    let user = user_of(state, auth)?;
    if !right_auth(Some(&user), auth_key.0.clone()).await {
        state.count("password", &auth.user, TEN_MINUTES);
        return Err(refused(StatusCode::FORBIDDEN, "wrong_password"));
    }
    Ok(user)
}

#[derive(Deserialize)]
pub struct AuthKey {
    auth_key: Bytes,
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
    let hash = hash_auth(body.new_auth_key.0).await;
    {
        let db = state.db();
        db::set_password(&db, &user.id, &body.salt.0, &hash, &body.wrapped_key.0)?;
        db::delete_sessions(&db, &user.id, Some(&auth.session))?;
    }
    state.send_later(&user.email, mail::password_changed());
    println!("password changed for {}", state.tag(&user.email));
    Ok(Json(json!({})))
}

pub async fn delete_account(S(state): S<Arc<State>>, auth: Auth, Json(body): Json<AuthKey>) -> Answer {
    let user = with_password(&state, &auth, &body.auth_key).await?;
    // Sessions, passkeys and records go with it.
    db::delete_user(&state.db(), &user.id)?;
    state.send_later(&user.email, mail::account_deleted());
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

pub async fn reset_start(S(state): S<Arc<State>>, Caller(caller): Caller, Json(body): Json<Email>) -> Answer {
    let email = email(&body.email)?;
    mail_ready(&state)?;
    state.limit("send-ip", &caller, 10, HOUR)?;
    state.limit("send", &email, 5, HOUR)?;
    let known = db::user_by_email(&state.db(), &email)?.is_some();
    let code = new_code();
    let hash = code_hash(&state, &email, "reset", &code);
    // An address without an account gets no email: whoever asked learns nothing either way.
    db::set_code(&state.db(), &email, if known { "reset" } else { "unused" }, &hash, state.now() + CODE_MINUTES * MINUTE)?;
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

pub async fn reset_check(S(state): S<Arc<State>>, Caller(caller): Caller, Json(body): Json<ResetCheck>) -> Answer {
    let email = email(&body.email)?;
    state.limit("code-ip", &caller, 10, TEN_MINUTES)?;
    state.limit("code", &email, 10, TEN_MINUTES)?;
    let user = db::user_by_email(&state.db(), &email)?;
    let right = right_code(&state, &email, "reset", &body.code)?;
    let Some(user) = user.filter(|_| right) else { return Err(bad("wrong_code")) };
    let token = b64(&random::<32>());
    let db = state.db();
    db::drop_code(&db, &email, "reset")?;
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

pub async fn reset_finish(S(state): S<Arc<State>>, Caller(caller): Caller, Json(body): Json<ResetFinish>) -> Answer {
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
    state.limit("code-ip", &caller, 10, TEN_MINUTES)?;
    let hash = hash_auth(body.auth_key.0).await;
    let user = {
        let mut db = state.db();
        let expired = || bad("reset_expired");
        // The token is used up here, right or wrong.
        let id = db::take_reset(&db, &sha256(body.reset_token.as_bytes()), state.now())?.ok_or_else(expired)?;
        let user = db::user_by_id(&db, &id)?.ok_or_else(expired)?;
        if let Some(proof) = &body.recovery_auth
            && !same(&sha256(&proof.0), &user.recovery_verifier)
        {
            return Err(refused(StatusCode::FORBIDDEN, "wrong_recovery_key"));
        }
        let tx = db.transaction()?;
        if let Some((wrapped, verifier, escrow)) = fresh {
            // Nothing that the old key could open is left behind.
            db::delete_records(&tx, &id)?;
            db::set_recovery(&tx, &id, &wrapped.0, &verifier.0, &escrow.0)?;
        }
        db::set_password(&tx, &id, &body.salt.0, &hash, &body.wrapped_key.0)?;
        db::delete_sessions(&tx, &id, None)?;
        for (passkey, ..) in db::passkeys(&tx, &id)? {
            db::delete_passkey(&tx, &id, &passkey)?;
        }
        tx.commit()?;
        db::user_by_id(&db, &id)?.ok_or_else(expired)?
    };
    state.send_later(&user.email, mail::password_reset(fresh.is_none()));
    println!("password reset for {}, data {}", state.tag(&user.email), if fresh.is_none() { "kept" } else { "erased" });
    signed_in(&state, &user, &body.device)
}
