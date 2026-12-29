//! Passkeys. WebKitGTK has no WebAuthn, so R3DBrowser is the authenticator itself: it makes the
//! keys, keeps them in the system keyring next to the logins, asks the user, and signs. Pages
//! reach it through `passkeys.js`; the browser's own account signs in through `register` and
//! `authenticate` below. Both take the same path.
//!
//! What a page sends is never trusted here: the caller says which origin is asking, from the
//! view's real address, and `site_of` and `check_rp_id` decide what that origin may ask for.
//!
//! # How a passkey is stored
//!
//! One item per passkey in the default keyring collection, through libsecret, with the schema
//! `com.r3dwolfie.r3dbrowser.Passkey`. Its attributes are what lists and searches need, and are
//! not secret:
//!
//! | Attribute | Holds |
//! |---|---|
//! | `kind` | Always `passkey` |
//! | `rp_id` | The relying party ID, such as `github.com` |
//! | `id` | The credential ID, base64url without padding |
//! | `user` | The account's name (`user.name`), for lists |
//! | `created` | Seconds since 1970, in decimal |
//!
//! The item's secret is the JSON of [`Passkey`], which repeats the attributes and adds the rest:
//! `rp_name`, `user_id` (the user handle), `display_name`, `alg` (always -7, ES256), `key` (the
//! P-256 private scalar, 32 bytes) and `prf` (the secret of the PRF extension, 32 bytes). Bytes are
//! base64url without padding. Saving an item with the same `id` replaces it. Sync reads and writes
//! whole passkeys with `list`, `load`, `save` and `delete`.
use gtk::prelude::*;
use libsecret::{Schema, SchemaAttributeType, SchemaFlags, SearchFlags, prelude::*};
pub use r3dbrowser_core::passkeys::*;
pub use r3dbrowser_widgets::passkeys::Prompt;
use r3dbrowser_widgets::passkeys::{self as asking, Store};
use serde_json::Value;
use std::collections::HashMap;

// ---- The keyring ----

fn keyring(e: impl std::fmt::Display) -> Error {
    Error::storage("The system keyring", e)
}

const KIND: (&str, &str) = ("kind", "passkey");

fn schema() -> Schema {
    let text = SchemaAttributeType::String;
    Schema::new(
        "com.r3dwolfie.r3dbrowser.Passkey",
        SchemaFlags::NONE,
        HashMap::from([(KIND.0, text), ("rp_id", text), ("id", text), ("user", text), ("created", text)]),
    )
}

async fn entries(attributes: HashMap<&str, &str>) -> Result<Vec<Entry>, Error> {
    let items = libsecret::password_search_future(Some(&schema()), attributes, SearchFlags::ALL).await.map_err(keyring)?;
    let mut entries: Vec<Entry> = items
        .iter()
        .map(|item| {
            let mut attributes = item.attributes();
            let mut take = |name: &str| attributes.remove(name).unwrap_or_default();
            Entry { id: take("id"), rp_id: take("rp_id"), user_name: take("user"), created: take("created").parse().unwrap_or_default() }
        })
        .collect();
    entries.sort_by_cached_key(|e| (e.rp_id.clone(), e.user_name.to_lowercase(), e.created));
    Ok(entries)
}

/// Every passkey, sorted by site, without reading a single key.
pub async fn list() -> Result<Vec<Entry>, Error> {
    entries(HashMap::from([KIND])).await
}

/// The passkeys of one relying party, without their keys.
pub async fn at(rp_id: &str) -> Result<Vec<Entry>, Error> {
    entries(HashMap::from([("rp_id", rp_id), KIND])).await
}

/// One passkey, whole.
pub async fn load(id: &str) -> Result<Option<Passkey>, Error> {
    let found = libsecret::password_lookup_future(Some(&schema()), HashMap::from([("id", id), KIND])).await.map_err(keyring)?;
    Ok(found.and_then(|json| serde_json::from_str(&json).ok()))
}

/// Adds a passkey, or replaces the one with the same ID.
pub async fn save(passkey: &Passkey) -> Result<(), Error> {
    // Under its ID alone, or a changed name would leave the old item beside the new one.
    delete(&passkey.id).await?;
    let created = passkey.created.to_string();
    let attributes = HashMap::from([("rp_id", passkey.rp_id.as_str()), ("id", &passkey.id), ("user", &passkey.user_name), ("created", &created), KIND]);
    let label = format!("R3DBrowser: passkey for {} ({})", passkey.rp_id, passkey.user_name);
    let json = serde_json::to_string(passkey).expect("a passkey is JSON");
    libsecret::password_store_future(Some(&schema()), attributes, Some(libsecret::COLLECTION_DEFAULT), &label, &json).await.map_err(keyring)?;
    crate::sync::changed();
    Ok(())
}

pub async fn delete(id: &str) -> Result<(), Error> {
    libsecret::password_clear_future(Some(&schema()), HashMap::from([("id", id), KIND])).await.map_err(keyring)?;
    crate::sync::changed();
    Ok(())
}

// ---- Asking the user ----

/// The keyring, for the dialogs both versions share (widgets/src/passkeys.rs).
pub struct Keyring;

impl Store for Keyring {
    const KEEPS: &'static str = "R3DBrowser keeps it in your system keyring.";

    async fn at(&self, rp_id: &str) -> Result<Vec<Entry>, Error> {
        at(rp_id).await
    }

    async fn load(&self, id: &str) -> Result<Option<Passkey>, Error> {
        load(id).await
    }

    async fn save(&self, passkey: &Passkey) -> Result<(), Error> {
        save(passkey).await
    }

    async fn delete(&self, id: &str) -> Result<(), Error> {
        delete(id).await
    }
}

/// The saved passkeys a request can be answered with.
pub async fn matching(request: &Assertion) -> Result<Vec<Entry>, Error> {
    asking::matching(&Keyring, request).await
}

/// Signs in with the passkey the user picked, without asking again.
pub async fn sign_with(request: &Assertion, id: &str) -> Result<Value, Error> {
    asking::sign_with(&Keyring, request, id).await
}

/// Asks, makes the passkey and saves it.
pub async fn create(parent: &gtk::Window, request: &Creation, prompt: Option<&Prompt>) -> Result<Value, Error> {
    asking::create(&Keyring, Some(parent.upcast_ref()), request, prompt).await
}

/// Asks which passkey to sign in with, and signs.
pub async fn get(parent: &gtk::Window, request: &Assertion, prompt: Option<&Prompt>) -> Result<Value, Error> {
    asking::get(&Keyring, Some(parent.upcast_ref()), request, prompt).await
}

#[cfg(test)]
mod tests {
    use super::server::{registered, signed_in};
    use super::*;

    fn creation(prf: Option<Option<Salts>>) -> Creation {
        Creation {
            rp_id: "example.com".into(),
            rp_name: "Example".into(),
            origin: "https://login.example.com".into(),
            user_id: vec![1, 2, 3],
            user_name: "wolfie".into(),
            display_name: "R3d Wolfie".into(),
            challenge: b"a challenge".to_vec(),
            exclude: vec![],
            cred_props: true,
            prf,
        }
    }

    fn assertion(challenge: &[u8]) -> Assertion {
        Assertion {
            rp_id: "example.com".into(),
            origin: "https://login.example.com".into(),
            challenge: challenge.into(),
            allow: vec![],
            prf: None,
            prf_by_credential: vec![],
        }
    }

    /// Runs against libsecret's file backend: `scripts/headless.sh 60 cargo test passkeys_in_the_keyring -- --ignored`.
    #[gtk::test]
    #[ignore]
    fn passkeys_in_the_keyring() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        gtk::glib::MainContext::default().block_on(async {
            let (first, answer) = make(&creation(None), 1_800_000_000);
            let (_, key) = registered(&answer, b"a challenge", "https://login.example.com", "example.com").unwrap();
            let mut other = creation(None);
            (other.rp_id, other.user_name) = ("other.test".into(), "amy".into());
            let (second, _) = make(&other, 5);
            save(&first).await.unwrap();
            save(&second).await.unwrap();
            let all = list().await.unwrap();
            let entry = |p: &Passkey| Entry { id: p.id.clone(), rp_id: p.rp_id.clone(), user_name: p.user_name.clone(), created: p.created };
            assert_eq!(all, [entry(&first), entry(&second)]);
            assert_eq!(at("example.com").await.unwrap(), [entry(&first)]);
            assert!(at("com").await.unwrap().is_empty());
            // Logins and passkeys do not show up in each other's lists.
            assert!(crate::passwords::list().await.unwrap().is_empty());

            // What comes back from the keyring still signs.
            let request = assertion(b"c");
            assert_eq!(matching(&request).await.unwrap(), [entry(&first)]);
            let signed = sign_with(&request, &first.id).await.unwrap();
            signed_in(&signed, &key, b"c", "https://login.example.com", "example.com").unwrap();
            // Never with the passkey of another site, whatever ID is asked for.
            assert_eq!(sign_with(&request, &second.id).await.unwrap_err().name, "NotAllowedError");
            assert_eq!(sign_with(&request, "none").await.unwrap_err().name, "NotAllowedError");
            let mut named = assertion(b"c");
            named.allow = vec![vec![9; 16]];
            assert!(matching(&named).await.unwrap().is_empty());
            named.allow.push(unb64(&first.id).unwrap());
            assert_eq!(matching(&named).await.unwrap().len(), 1);

            // Saving again replaces, also under a new name, as sync does.
            let renamed = Passkey { user_name: "red".into(), ..first.clone() };
            save(&renamed).await.unwrap();
            assert_eq!(list().await.unwrap().iter().map(|e| e.user_name.as_str()).collect::<Vec<_>>(), ["red", "amy"]);
            assert_eq!(load(&first.id).await.unwrap().unwrap().key, first.key);
            delete(&first.id).await.unwrap();
            assert!(load(&first.id).await.unwrap().is_none());
            delete(&second.id).await.unwrap();
            assert!(list().await.unwrap().is_empty());
        });
    }
}
