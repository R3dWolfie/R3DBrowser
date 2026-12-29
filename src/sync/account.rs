//! What only this version can do with an account: sign in with a passkey, and make one for it.
//! Everything else is in `core/src/sync/account.rs`.
use super::api::Api;
use crate::app::App;
use crate::passkeys;
use anyhow::{Result, anyhow};
pub use r3dbrowser_core::sync::account::*;
use r3dbrowser_core::sync::crypto::{b64, un64};
use serde_json::{Value, json};
use std::rc::Rc;

/// Who the account's passkeys are for. Fixed here: the server does not get to say, or it could
/// ask for the passkey of another site.
const RP_ID: &str = "sync.r3dwolfie.com";
const RP_NAME: &str = "R3D Sync";
const ORIGIN: &str = "https://sync.r3dwolfie.com";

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

/// Makes a passkey in this browser and adds it to the account.
/// The server asks for the password again: a passkey outlives the session that adds it.
pub async fn add_passkey(app: &Rc<App>, window: &gtk::Window, password: &str) -> Result<()> {
    let (api, secrets) = session(app).await?;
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
