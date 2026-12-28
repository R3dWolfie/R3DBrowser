//! Logins live in the system keyring (KWallet or GNOME Keyring) through the Secret Service.
//! Everything goes through libsecret's `password_*` functions, which also work with its file
//! backend, so tests never touch a real keyring.
use anyhow::{Context, Result};
use libsecret::{Schema, SchemaAttributeType, SchemaFlags, SearchFlags, prelude::*};
pub use r3dbrowser_core::logins::{Entry, Login, fills_unasked, fingerprint, from_csv, generate, origin, site, to_csv, weakness};
use std::collections::HashMap;

/// The same on every login: libsecret will not search without an attribute.
const KIND: (&str, &str) = ("kind", "login");

fn schema() -> Schema {
    Schema::new(
        "com.r3dwolfie.r3dbrowser.Password",
        SchemaFlags::NONE,
        HashMap::from([
            ("origin", SchemaAttributeType::String),
            ("username", SchemaAttributeType::String),
            (KIND.0, SchemaAttributeType::String),
        ]),
    )
}

pub async fn save(login: &Login) -> Result<()> {
    libsecret::password_store_future(
        Some(&schema()),
        HashMap::from([("origin", login.origin.as_str()), ("username", login.username.as_str()), KIND]),
        Some(&libsecret::COLLECTION_DEFAULT),
        &format!("R3DBrowser: {} ({})", login.origin, login.username),
        &login.password,
    )
    .await
    .context("the system keyring refused to store the password")?;
    crate::sync::changed();
    Ok(())
}

/// The logins of one site, with their passwords.
pub async fn find(origin: &str) -> Result<Vec<Login>> {
    let flags = SearchFlags::ALL | SearchFlags::UNLOCK | SearchFlags::LOAD_SECRETS;
    let items = libsecret::password_search_future(Some(&schema()), HashMap::from([("origin", origin), KIND]), flags).await?;
    let mut logins = Vec::new();
    for item in items {
        let username = item.attributes().get("username").cloned().unwrap_or_default();
        if let Some(password) = item.retrieve_secret_future().await?.and_then(|s| s.text()) {
            logins.push(Login { origin: origin.into(), username, password: password.into() });
        }
    }
    Ok(logins)
}

/// Every login with its password, for sync. Nothing else reads them all at once.
pub async fn all() -> Result<Vec<Login>> {
    let flags = SearchFlags::ALL | SearchFlags::UNLOCK | SearchFlags::LOAD_SECRETS;
    let items = libsecret::password_search_future(Some(&schema()), HashMap::from([KIND]), flags).await?;
    let mut logins = Vec::new();
    for item in items {
        let mut attributes = item.attributes();
        let mut take = |name: &str| attributes.remove(name).unwrap_or_default();
        let (origin, username) = (take("origin"), take("username"));
        if let Some(password) = item.retrieve_secret_future().await?.and_then(|s| s.text()) {
            logins.push(Login { origin, username, password: password.into() });
        }
    }
    Ok(logins)
}

/// Every login, sorted by site, without reading a single password.
pub async fn list() -> Result<Vec<Entry>> {
    entries(HashMap::from([KIND])).await
}

/// The logins of one site, without their passwords.
pub async fn at(origin: &str) -> Result<Vec<Entry>> {
    entries(HashMap::from([("origin", origin), KIND])).await
}

async fn entries(attributes: HashMap<&str, &str>) -> Result<Vec<Entry>> {
    let items = libsecret::password_search_future(Some(&schema()), attributes, SearchFlags::ALL).await?;
    let mut entries: Vec<Entry> = items
        .iter()
        .map(|item| {
            let mut attributes = item.attributes();
            let mut take = |name: &str| attributes.remove(name).unwrap_or_default();
            Entry { origin: take("origin"), username: take("username") }
        })
        .collect();
    entries.sort_by_cached_key(|e| (site(&e.origin), e.username.to_lowercase()));
    entries.dedup();
    Ok(entries)
}

/// The password of one login.
pub async fn secret(entry: &Entry) -> Result<Option<String>> {
    let attributes = HashMap::from([("origin", entry.origin.as_str()), ("username", entry.username.as_str()), KIND]);
    Ok(libsecret::password_lookup_future(Some(&schema()), attributes).await?.map(Into::into))
}

pub async fn delete(entry: &Entry) -> Result<()> {
    let attributes = HashMap::from([("origin", entry.origin.as_str()), ("username", entry.username.as_str()), KIND]);
    libsecret::password_clear_future(Some(&schema()), attributes).await?;
    crate::sync::changed();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::glib;

    /// Runs against libsecret's file backend: `scripts/headless.sh 60 cargo test keyring -- --ignored`.
    #[gtk::test]
    #[ignore]
    fn keyring_round_trip() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        glib::MainContext::default().block_on(async {
            for left_over in list().await.unwrap() {
                delete(&left_over).await.unwrap();
            }
            let login = |origin: &str, username: &str, password: &str| Login {
                origin: origin.into(),
                username: username.into(),
                password: password.into(),
            };
            assert_eq!(list().await.unwrap(), []);
            for l in [login("https://b.test", "zed", "one"), login("https://b.test", "amy", "two"), login("https://www.a.test", "me", "three")] {
                save(&l).await.unwrap();
            }
            let entry = |origin: &str, username: &str| Entry { origin: origin.into(), username: username.into() };
            let all = list().await.unwrap();
            assert_eq!(all, [entry("https://www.a.test", "me"), entry("https://b.test", "amy"), entry("https://b.test", "zed")]);
            let found = find("https://b.test").await.unwrap();
            let mut found: Vec<_> = found.iter().map(|l| (l.username.as_str(), l.password.as_str())).collect();
            found.sort();
            assert_eq!(found, [("amy", "two"), ("zed", "one")]);
            assert!(find("https://c.test").await.unwrap().is_empty());

            // Saving again replaces; it never makes a second entry.
            save(&login("https://b.test", "amy", "changed")).await.unwrap();
            assert_eq!(list().await.unwrap().len(), 3);
            assert_eq!(secret(&all[1]).await.unwrap().as_deref(), Some("changed"));

            delete(&all[1]).await.unwrap();
            assert_eq!(secret(&all[1]).await.unwrap(), None);
            assert_eq!(list().await.unwrap(), [all[0].clone(), all[2].clone()]);
            delete(&all[0]).await.unwrap();
            delete(&all[2]).await.unwrap();
        });
    }
}
