//! What can be done with an account: making one, signing in and out, passkeys, and changing,
//! resetting and deleting. No windows here; `dialogs.rs` asks and shows.
use super::api::{Api, Failure};
use super::crypto::{self, Kdf, Key, PasswordKeys, Recovery, b64, un64};
use super::keyring::{self, Secrets};
use super::merge::Kind;
use crate::passkeys;
use super::{engine, mirror};
use crate::app::App;
use anyhow::{Context, Result, anyhow, bail, ensure};
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::rc::Rc;

/// Who the account's passkeys are for. Fixed here: the server does not get to say, or it could
/// ask for the passkey of another site.
const RP_ID: &str = "sync.r3dwolfie.com";
const RP_NAME: &str = "R3D Sync";
const ORIGIN: &str = "https://sync.r3dwolfie.com";

/// Sent when signing in, for a server from before device names were encrypted, which wants a
/// name there. The real one is a sealed record (`devices.rs`); this says nothing of the computer.
/// A passkey of the account is named the same: the server reads that name.
const DEVICE: &str = "R3DBrowser";

pub const SHORTEST_PASSWORD: usize = 10;

pub fn check_email(email: &str) -> Result<String> {
    let email = email.trim().to_lowercase();
    let fine = email.split_once('@').is_some_and(|(name, host)| !name.is_empty() && host.contains('.')) && !email.contains(char::is_whitespace);
    ensure!(fine, "That does not look like an email address.");
    Ok(email)
}

pub fn check_password(password: &str, again: &str, email: &str) -> Result<()> {
    ensure!(password.chars().count() >= SHORTEST_PASSWORD, "Use at least {SHORTEST_PASSWORD} characters. This password protects everything you sync.");
    if let Some(weakness) = crate::passwords::weakness(password, email) {
        bail!("Too easy to guess: {}.", weakness.to_lowercase());
    }
    ensure!(password == again, "The two passwords are not the same.");
    Ok(())
}

fn bytes(answer: &Value, name: &str) -> Result<Vec<u8>> {
    un64(answer[name].as_str().with_context(|| format!("the server's answer has no {name}"))?)
}

fn kdf(answer: &Value) -> Kdf {
    let number = |name: &str| answer[name].as_u64().unwrap_or(0) as u32;
    Kdf { m: number("m"), t: number("t"), p: number("p") }
}

/// Stretches the password on a background thread.
async fn derive(password: &str, salt: Vec<u8>, kdf: Kdf) -> Result<PasswordKeys> {
    let password = password.to_string();
    gio::spawn_blocking(move || crypto::password_keys(&password, &salt, kdf)).await.map_err(|_| anyhow!("deriving the key stopped unexpectedly"))?
}

/// The keys of the password for the account signed in here, with what the server keeps for it.
async fn derive_here(api: &Api, token: &str, password: &str) -> Result<(PasswordKeys, Value)> {
    let keys = api.get("/v1/account/keys", Some(token)).await?;
    Ok((derive(password, bytes(&keys, "salt")?, kdf(&keys)).await?, keys))
}

pub(super) async fn session() -> Result<(Api, Secrets)> {
    let secrets = keyring::load().await?.filter(|s| !s.token.is_empty()).context("This computer is not signed in.")?;
    Ok((Api::new(), secrets))
}

fn unlocked(secrets: &Secrets) -> Result<Key> {
    secrets.sync_key.context("Enter your password or recovery key first, to unlock your synced data.")
}

/// Keeps the session and starts syncing. Whatever an earlier account left in the mirror is dropped.
async fn signed_in(app: &Rc<App>, answer: &Value, sync_key: Option<Key>) -> Result<()> {
    let text = |name: &str| answer[name].as_str().map(String::from).with_context(|| format!("the server's answer has no {name}"));
    let secrets = Secrets { email: text("email")?, token: text("token")?, sync_key };
    keyring::save(&secrets).await?;
    mirror::delete(&app.data_dir.join("sync.db"));
    app.sync.status.take();
    app.sync.status.borrow_mut().locked = sync_key.is_none();
    app.change(|s| {
        s.sync_email = secrets.email.clone();
        // Which of the account's devices this is. Kept from here, never asked of the server again.
        s.sync_session = answer["device_id"].as_str().unwrap_or_default().into();
        // What this computer's list of tabs goes by. It outlives sessions, so that signing in
        // again continues the same list instead of leaving the old one behind.
        if s.sync_device.is_empty() {
            s.sync_device = glib::uuid_string_random().into();
        }
    });
    super::start(app);
    if sync_key.is_some() {
        // Not waited for: the first sync of a full profile takes a while.
        let app = app.clone();
        glib::spawn_future_local(async move { drop(super::run(&app).await) });
    }
    super::notify(app);
    Ok(())
}

// ---- Making an account ----

pub async fn sign_up_start(email: &str) -> Result<()> {
    Api::new().post("/v1/signup/start", None, json!({ "email": email })).await?;
    Ok(())
}

/// Makes the account and signs in. Returns the recovery key, to be shown once.
pub async fn sign_up_finish(app: &Rc<App>, email: &str, password: &str, code: &str) -> Result<Recovery> {
    let salt = crypto::random::<16>();
    let keys = derive(password, salt.to_vec(), crypto::KDF).await?;
    let (sync_key, recovery) = (crypto::random::<32>(), Recovery::new());
    let body = json!({
        "email": email, "code": code, "salt": b64(&salt), "auth_key": b64(&keys.auth),
        "wrapped_key": b64(&crypto::wrap(&keys.wrap, &sync_key)),
        "recovery_wrapped_key": b64(&recovery.wrap(&sync_key)),
        "recovery_verifier": b64(&recovery.verifier()),
        "recovery_escrow": b64(&recovery.escrow(&sync_key)),
        "device": DEVICE,
    });
    let answer = Api::new().post("/v1/signup/finish", None, body).await?;
    signed_in(app, &answer, Some(sync_key)).await?;
    Ok(recovery)
}

// ---- Signing in and out ----

pub async fn sign_in(app: &Rc<App>, email: &str, password: &str) -> Result<()> {
    let api = Api::new();
    let salt = api.post("/v1/prelogin", None, json!({ "email": email })).await?;
    let keys = derive(password, bytes(&salt, "salt")?, kdf(&salt)).await?;
    let answer = api.post("/v1/login", None, json!({ "email": email, "auth_key": b64(&keys.auth), "device": DEVICE })).await?;
    let sync_key = crypto::unwrap(&keys.wrap, &bytes(&answer, "wrapped_key")?).context("The server's copy of your sync key does not open with this password")?;
    signed_in(app, &answer, Some(sync_key)).await
}

/// Signs in with a passkey kept by this browser. Returns whether the synced data still has to
/// be unlocked with the password or the recovery key.
pub async fn sign_in_with_passkey(app: &Rc<App>, window: &gtk::Window) -> Result<bool> {
    let api = Api::new();
    let start = api.post("/v1/passkeys/login/start", None, json!({})).await?;
    let challenge = bytes(&start["options"]["publicKey"], "challenge")?;
    let credential = passkeys::authenticate(window, RP_ID, ORIGIN, &challenge, &[]).await.map_err(|_| anyhow!("No passkey was used."))?;
    let answer = api.post("/v1/passkeys/login/finish", None, json!({ "id": start["id"], "credential": credential, "device": DEVICE })).await?;
    // A passkey proves who signs in, and opens nothing: the sync key has to be unlocked.
    signed_in(app, &answer, None).await?;
    Ok(true)
}

pub enum Unlock<'a> {
    Password(&'a str),
    Recovery(&'a Recovery),
}

/// Gets the sync key for a device that signed in with a passkey.
pub async fn unlock(app: &Rc<App>, with: Unlock<'_>) -> Result<()> {
    let (api, mut secrets) = session().await?;
    let sync_key = match with {
        Unlock::Password(password) => {
            let (keys, kept) = derive_here(&api, &secrets.token, password).await?;
            crypto::unwrap(&keys.wrap, &bytes(&kept, "wrapped_key")?).map_err(|_| anyhow!("Wrong password."))?
        }
        Unlock::Recovery(recovery) => {
            let kept = api.get("/v1/account/keys", Some(&secrets.token)).await?;
            recovery.unwrap(&bytes(&kept, "recovery_wrapped_key")?).map_err(|_| anyhow!("That recovery key does not belong to this account."))?
        }
    };
    secrets.sync_key = Some(sync_key);
    keyring::save(&secrets).await?;
    app.sync.status.borrow_mut().locked = false;
    // Tabs that were sent here meanwhile can be opened now.
    super::devices::watch(app);
    let app = app.clone();
    glib::spawn_future_local(async move { drop(super::run(&app).await) });
    Ok(())
}

/// Signs this device out. What was synced to it stays on it.
pub async fn sign_out(app: &Rc<App>) {
    if let Ok((api, secrets)) = session().await {
        // Its list of tabs is taken back first, so the other devices stop showing it.
        let tabs_on = !app.settings.borrow().sync_off.contains(Kind::Tabs.name());
        if let (Some(key), true, false) = (secrets.sync_key, tabs_on, app.sync.running.replace(true)) {
            app.sync.leaving.set(true);
            let _ = engine::sync(app, &api, &secrets, key, Kind::Tabs).await;
            app.sync.leaving.set(false);
            app.sync.running.set(false);
        }
        // Its name goes with it.
        let me = app.settings.borrow().sync_session.clone();
        let _ = super::devices::forget(&api, &secrets, |id| !me.is_empty() && id == me).await;
        let _ = api.post("/v1/logout", Some(&secrets.token), json!({})).await;
    }
    let _ = keyring::clear().await;
    super::stop(app);
}

/// The server no longer knows this session. Nothing of the account stays in the keyring: a
/// device that was signed out from elsewhere must not go on holding the key to the data.
pub(super) async fn session_ended(app: &Rc<App>) {
    let _ = keyring::clear().await;
    super::stop(app);
}

// ---- The password ----

pub async fn change_password(app: &Rc<App>, old: &str, new: &str) -> Result<()> {
    let (api, secrets) = session().await?;
    let sync_key = unlocked(&secrets)?;
    let (old_keys, _) = derive_here(&api, &secrets.token, old).await?;
    let salt = crypto::random::<16>();
    let new_keys = derive(new, salt.to_vec(), crypto::KDF).await?;
    let body = json!({
        "auth_key": b64(&old_keys.auth), "salt": b64(&salt), "new_auth_key": b64(&new_keys.auth),
        "wrapped_key": b64(&crypto::wrap(&new_keys.wrap, &sync_key)),
    });
    api.post("/v1/account/password", Some(&secrets.token), body).await?;
    super::notify(app);
    Ok(())
}

/// The recovery key, for showing again. Asks the server whether the password is right first.
pub async fn recovery_key(password: &str) -> Result<Recovery> {
    let (api, secrets) = session().await?;
    let sync_key = unlocked(&secrets)?;
    let (keys, kept) = derive_here(&api, &secrets.token, password).await?;
    api.post("/v1/account/verify", Some(&secrets.token), json!({ "auth_key": b64(&keys.auth) })).await?;
    Recovery::from_escrow(&sync_key, &bytes(&kept, "recovery_escrow")?).context("The recovery key kept on the server does not open")
}

/// Deletes the account and everything on the server. What is on this device stays.
pub async fn delete_account(app: &Rc<App>, password: &str) -> Result<()> {
    let (api, secrets) = session().await?;
    let (keys, _) = derive_here(&api, &secrets.token, password).await?;
    api.post("/v1/account/delete", Some(&secrets.token), json!({ "auth_key": b64(&keys.auth) })).await?;
    let _ = keyring::clear().await;
    super::stop(app);
    Ok(())
}

pub async fn reset_start(email: &str) -> Result<()> {
    Api::new().post("/v1/reset/start", None, json!({ "email": email })).await?;
    Ok(())
}

/// What a right code gives: the go-ahead for one reset, and the sync key as the recovery key wraps it.
pub struct Ticket {
    token: String,
    recovery_wrapped_key: Vec<u8>,
}

impl Ticket {
    /// Whether this is the account's recovery key, without asking the server.
    pub fn opens_with(&self, recovery: &Recovery) -> bool {
        recovery.unwrap(&self.recovery_wrapped_key).is_ok()
    }
}

pub async fn reset_check(email: &str, code: &str) -> Result<Ticket> {
    let answer = Api::new().post("/v1/reset/check", None, json!({ "email": email, "code": code })).await?;
    let token = answer["reset_token"].as_str().context("the server's answer has no reset token")?.to_string();
    Ok(Ticket { token, recovery_wrapped_key: bytes(&answer, "recovery_wrapped_key")? })
}

/// Sets a new password and signs in. With the recovery key the synced data stays. Without it
/// the server erases it, and a new recovery key is returned, to be shown once.
pub async fn reset_finish(app: &Rc<App>, ticket: Ticket, password: &str, recovery: Option<&Recovery>) -> Result<Option<Recovery>> {
    let salt = crypto::random::<16>();
    let keys = derive(password, salt.to_vec(), crypto::KDF).await?;
    let mut body = json!({ "reset_token": ticket.token, "salt": b64(&salt), "auth_key": b64(&keys.auth), "device": DEVICE });
    let (sync_key, fresh) = match recovery {
        Some(recovery) => {
            let sync_key = recovery.unwrap(&ticket.recovery_wrapped_key).map_err(|_| anyhow!("That recovery key does not belong to this account."))?;
            body["recovery_auth"] = b64(&recovery.auth()).into();
            (sync_key, None)
        }
        None => {
            let (sync_key, fresh) = (crypto::random::<32>(), Recovery::new());
            body["recovery_wrapped_key"] = b64(&fresh.wrap(&sync_key)).into();
            body["recovery_verifier"] = b64(&fresh.verifier()).into();
            body["recovery_escrow"] = b64(&fresh.escrow(&sync_key)).into();
            (sync_key, Some(fresh))
        }
    };
    body["wrapped_key"] = b64(&crypto::wrap(&keys.wrap, &sync_key)).into();
    let answer = Api::new().post("/v1/reset/finish", None, body).await?;
    // An earlier session on this device ended with the reset. Its timers go before the new one starts.
    if super::signed_in(app) {
        super::stop(app);
    }
    signed_in(app, &answer, Some(sync_key)).await?;
    Ok(fresh)
}

// ---- Devices and passkeys ----

pub async fn sign_out_device(id: &str) -> Result<()> {
    let (api, secrets) = session().await?;
    api.call("DELETE", &format!("/v1/devices/{id}"), Some(&secrets.token), None).await?;
    // Its name is taken off the server too: the user said so, not the server.
    let _ = super::devices::forget(&api, &secrets, |named| named == id).await;
    Ok(())
}

pub async fn sign_out_others(app: &Rc<App>) -> Result<()> {
    let (api, secrets) = session().await?;
    api.post("/v1/devices/signout-others", Some(&secrets.token), json!({})).await?;
    let me = app.settings.borrow().sync_session.clone();
    let _ = super::devices::forget(&api, &secrets, |named| !me.is_empty() && named != me).await;
    Ok(())
}

/// Id, name, and when it was added in Unix seconds.
pub async fn account_passkeys() -> Result<Vec<(String, String, i64)>> {
    let (api, secrets) = session().await?;
    let answer = api.get("/v1/passkeys", Some(&secrets.token)).await?;
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let passkeys = answer["passkeys"].as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(passkeys.iter().map(|p| (text(&p["id"]), text(&p["name"]), p["created"].as_i64().unwrap_or(0) / 1000)).collect())
}

/// Makes a passkey in this browser and adds it to the account.
/// The server asks for the password again: a passkey outlives the session that adds it.
pub async fn add_passkey(window: &gtk::Window, password: &str) -> Result<()> {
    let (api, secrets) = session().await?;
    let (keys, _) = derive_here(&api, &secrets.token, password).await?;
    let start = api.post("/v1/passkeys/register/start", Some(&secrets.token), json!({ "auth_key": b64(&keys.auth) })).await?;
    let options = &start["options"]["publicKey"];
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let exclude: Vec<Vec<u8>> = options["excludeCredentials"].as_array().into_iter().flatten().filter_map(|c| un64(c["id"].as_str()?).ok()).collect();
    let (user, name, display) = (bytes(&options["user"], "id")?, text(&options["user"]["name"]), text(&options["user"]["displayName"]));
    let made = passkeys::register(window, RP_ID, RP_NAME, ORIGIN, &user, &name, &display, &bytes(options, "challenge")?, &exclude).await;
    let credential = made.map_err(|_| anyhow!("No passkey was made."))?;
    api.post("/v1/passkeys/register/finish", Some(&secrets.token), json!({ "id": start["id"], "credential": credential, "name": DEVICE })).await?;
    Ok(())
}

pub async fn remove_passkey(id: &str) -> Result<()> {
    let (api, secrets) = session().await?;
    api.call("DELETE", &format!("/v1/passkeys/{id}"), Some(&secrets.token), None).await?;
    Ok(())
}

/// What to tell the user about an error from any of the above.
pub fn explain(error: &anyhow::Error) -> String {
    match error.downcast_ref::<Failure>() {
        Some(failure) => failure.to_string(),
        None => format!("{error:#}"),
    }
}
