//! What a signed-in device must keep secret: its session token and the sync key. In the system
//! keyring, like logins, and never in a file.
use super::crypto::{Key, b64, un64};
use anyhow::{Context, Result};
use libsecret::{Schema, SchemaAttributeType, SchemaFlags};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone)]
pub struct Secrets {
    /// Whose they are. The sync key outlives a session the server ended, so that signing in
    /// again with a passkey needs no password; it is only used for the same account.
    pub email: String,
    /// Empty once the server has ended the session.
    pub token: String,
    /// Missing after signing in with a passkey, until the password or recovery key was given once.
    pub sync_key: Option<Key>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    email: String,
    token: String,
    sync_key: Option<String>,
}

fn schema() -> Schema {
    Schema::new("com.r3dwolfie.r3dbrowser.Sync", SchemaFlags::NONE, HashMap::from([("kind", SchemaAttributeType::String)]))
}

const KIND: (&str, &str) = ("kind", "account");

pub async fn load() -> Result<Option<Secrets>> {
    let Some(json) = libsecret::password_lookup_future(Some(&schema()), HashMap::from([KIND])).await? else { return Ok(None) };
    let stored: Stored = serde_json::from_str(&json).context("the keyring's sync entry is damaged")?;
    let sync_key = stored.sync_key.and_then(|key| un64(&key).ok()?.try_into().ok());
    Ok(Some(Secrets { email: stored.email, token: stored.token, sync_key }))
}

pub async fn save(secrets: &Secrets) -> Result<()> {
    let stored = Stored { email: secrets.email.clone(), token: secrets.token.clone(), sync_key: secrets.sync_key.map(|key| b64(&key)) };
    libsecret::password_store_future(
        Some(&schema()),
        HashMap::from([KIND]),
        Some(&libsecret::COLLECTION_DEFAULT),
        "R3DBrowser: sync",
        &serde_json::to_string(&stored)?,
    )
    .await
    .context("the system keyring refused to store the sync key")
}

pub async fn clear() -> Result<()> {
    Ok(libsecret::password_clear_future(Some(&schema()), HashMap::from([KIND])).await?)
}
