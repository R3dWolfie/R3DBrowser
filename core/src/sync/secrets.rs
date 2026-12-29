//! What a signed-in device must keep secret: its session token and the sync key. Where they are
//! kept differs: the system keyring on Linux, a file locked by Windows there.
use super::crypto::{Key, b64, un64};
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct Secrets {
    /// Whose they are.
    pub email: String,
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

impl Secrets {
    /// As they are locked away. Never to be written anywhere as it is.
    pub fn to_json(&self) -> Result<String> {
        let stored = Stored { email: self.email.clone(), token: self.token.clone(), sync_key: self.sync_key.map(|key| b64(&key)) };
        Ok(serde_json::to_string(&stored)?)
    }

    pub fn from_json(json: &str) -> Result<Self> {
        let stored: Stored = serde_json::from_str(json)?;
        let sync_key = stored.sync_key.and_then(|key| un64(&key).ok()?.try_into().ok());
        Ok(Self { email: stored.email, token: stored.token, sync_key })
    }
}
