//! What a signed-in device must keep secret: its session token and the sync key. In the system
//! keyring, like logins, and never in a file.
use anyhow::{Context, Result};
use libsecret::{Schema, SchemaAttributeType, SchemaFlags};
use r3dbrowser_core::sync::secrets::Secrets;
use std::collections::HashMap;

fn schema() -> Schema {
    Schema::new("com.r3dwolfie.r3dbrowser.Sync", SchemaFlags::NONE, HashMap::from([("kind", SchemaAttributeType::String)]))
}

const KIND: (&str, &str) = ("kind", "account");

pub async fn load() -> Result<Option<Secrets>> {
    let json = libsecret::password_lookup_future(Some(&schema()), HashMap::from([KIND])).await?;
    json.map(|json| Secrets::from_json(&json).context("the keyring's sync entry is damaged")).transpose()
}

pub async fn save(secrets: &Secrets) -> Result<()> {
    libsecret::password_store_future(
        Some(&schema()),
        HashMap::from([KIND]),
        Some(libsecret::COLLECTION_DEFAULT),
        "R3DBrowser: sync",
        &secrets.to_json()?,
    )
    .await
    .context("the system keyring refused to store the sync key")
}

pub async fn clear() -> Result<()> {
    Ok(libsecret::password_clear_future(Some(&schema()), HashMap::from([KIND])).await?)
}
