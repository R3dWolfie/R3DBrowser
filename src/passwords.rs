//! Logins live in the system keyring (KWallet or GNOME Keyring) through the Secret Service.
use anyhow::{Context, Result};
use gtk::glib;
use libsecret::{Schema, SchemaAttributeType, SchemaFlags, SearchFlags, Service, ServiceFlags, prelude::*};
use std::collections::HashMap;

pub struct Login {
    pub origin: String,
    pub username: String,
    pub password: String,
}

fn schema() -> Schema {
    Schema::new(
        "com.r3dwolfie.r3dbrowser.Password",
        SchemaFlags::NONE,
        HashMap::from([
            ("origin", SchemaAttributeType::String),
            ("username", SchemaAttributeType::String),
        ]),
    )
}

/// `https://user@Example.com:443/path` -> `https://example.com`. Logins only match an exact origin.
pub fn origin(url: &str) -> Option<String> {
    let uri = glib::Uri::parse(url, glib::UriFlags::NONE).ok()?;
    let scheme = uri.scheme().to_lowercase();
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let host = uri.host().filter(|h| !h.is_empty())?.to_lowercase();
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    Some(match uri.port() {
        -1 => format!("{scheme}://{host}"),
        p if p == default_port => format!("{scheme}://{host}"),
        p => format!("{scheme}://{host}:{p}"),
    })
}

pub async fn save(login: &Login) -> Result<()> {
    libsecret::password_store_future(
        Some(&schema()),
        HashMap::from([("origin", login.origin.as_str()), ("username", login.username.as_str())]),
        Some(&libsecret::COLLECTION_DEFAULT),
        &format!("R3DBrowser: {} ({})", login.origin, login.username),
        &login.password,
    )
    .await
    .context("the system keyring refused to store the password")
}

pub async fn find(origin: &str) -> Result<Vec<Login>> {
    let items = Service::get_future(ServiceFlags::OPEN_SESSION)
        .await?
        .search_future(
            Some(&schema()),
            HashMap::from([("origin", origin)]),
            SearchFlags::ALL | SearchFlags::UNLOCK | SearchFlags::LOAD_SECRETS,
        )
        .await?;
    let mut logins = Vec::new();
    for item in items {
        let username = item.attributes().get("username").cloned().unwrap_or_default();
        if let Some(password) = item.secret().and_then(|s| s.text()) {
            logins.push(Login { origin: origin.into(), username, password: password.into() });
        }
    }
    Ok(logins)
}

#[cfg(test)]
mod tests {
    use super::origin;

    #[test]
    fn origins_are_exact() {
        assert_eq!(origin("https://u@Example.com:443/login?x=1").as_deref(), Some("https://example.com"));
        assert_eq!(origin("http://example.com:8080/").as_deref(), Some("http://example.com:8080"));
        assert_eq!(origin("http://[::1]:3000/").as_deref(), Some("http://[::1]:3000"));
        assert_ne!(origin("https://example.com.evil.test/"), origin("https://example.com/"));
        assert_eq!(origin("android://hash@com.app/"), None);
        assert_eq!(origin("file:///etc/passwd"), None);
    }
}
