//! What syncs that is kept in the keyring: logins, and what only this version has, passkeys,
//! cards and addresses. docs/SYNC.md lists the natural id and value of each.
//!
//! # Passkeys
//!
//! A passkey is synced whole, under its credential id: `src/passkeys.rs` keeps it in the keyring
//! as the JSON of `Passkey`, private key included, which is why it only ever leaves the device
//! encrypted with the sync key. Its counter is always 0, so two devices never change one
//! differently, and the newest wins as for any record.
use crate::passkeys;
use crate::passwords::{self, Entry, Login};
use crate::wallet::{self, Address, Card};
use anyhow::{Context, Result, anyhow, bail};
use r3dbrowser_core::sync::collections::{Item, Logins, item};
use r3dbrowser_core::sync::merge::{Kind, canonical};
use serde_json::{Value, json};

/// An address without the id it has on this device: the same address is the same record everywhere.
fn address_value(address: &Address) -> Value {
    let mut value = serde_json::to_value(address).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("id");
    }
    value
}

pub async fn logins() -> Result<Logins> {
    Ok(Logins { open: passwords::all().await?, locked: vec![] })
}

pub async fn change_logins(changes: Vec<(Entry, Option<String>)>) -> Result<()> {
    for (entry, password) in changes {
        match password {
            Some(password) => passwords::save(&Login { origin: entry.origin, username: entry.username, password }).await?,
            None => passwords::delete(&entry).await?,
        }
    }
    Ok(())
}

pub async fn read(kind: Kind) -> Result<Vec<Item>> {
    Ok(match kind {
        Kind::Passkeys => {
            let mut items = vec![];
            for entry in passkeys::list().await.map_err(|e| anyhow!("{e}"))? {
                if let Some(passkey) = passkeys::load(&entry.id).await.map_err(|e| anyhow!("{e}"))? {
                    items.push(item(passkey.id.clone(), serde_json::to_value(&passkey)?));
                }
            }
            items
        }
        Kind::Cards => {
            let cards = wallet::full_cards().await?;
            let value = |c: &Card| json!({ "name": c.name, "number": c.number, "month": c.month, "year": c.year });
            cards.iter().filter(|c| !c.number.is_empty()).map(|c| item(c.number.clone(), value(c))).collect()
        }
        Kind::Addresses => {
            let addresses = wallet::addresses().await?;
            addresses.iter().map(address_value).map(|value| item(canonical(&value), value)).collect()
        }
        other => bail!("{} are not kept here", other.name()),
    })
}

/// Writes what other devices changed: a value to set, or none to delete.
pub async fn apply(kind: Kind, changes: Vec<(String, Option<Value>)>) -> Result<()> {
    match kind {
        Kind::Passkeys => {
            for (id, value) in changes {
                match value {
                    Some(value) => {
                        let passkey: passkeys::Passkey = serde_json::from_value(value).context("a passkey that cannot be read")?;
                        // The id it is filed under is the one its record is named by, or it could replace another.
                        anyhow::ensure!(passkey.id == id, "a passkey under another one's name");
                        passkeys::save(&passkey).await.map_err(|e| anyhow!("{e}"))?;
                    }
                    None => passkeys::delete(&id).await.map_err(|e| anyhow!("{e}"))?,
                }
            }
        }
        Kind::Cards => {
            for (number, value) in changes {
                match value {
                    // Without an id, it replaces the card with this number or is added.
                    Some(value) => {
                        let (month, year) = (value["month"].as_u64().unwrap_or(0) as u8, value["year"].as_u64().unwrap_or(0) as u16);
                        let name = value["name"].as_str().unwrap_or_default().to_string();
                        wallet::save_card(&Card { id: String::new(), name, number, month, year }).await?
                    }
                    None => {
                        for card in wallet::full_cards().await?.iter().filter(|c| c.number == number) {
                            wallet::delete_card(&card.id).await?;
                        }
                    }
                }
            }
        }
        Kind::Addresses => {
            for (natural, value) in changes {
                match value {
                    Some(value) => wallet::save_address(&serde_json::from_value(value)?).await?,
                    None => {
                        for address in wallet::addresses().await?.iter().filter(|a| canonical(&address_value(a)) == natural) {
                            wallet::delete_address(&address.id).await?;
                        }
                    }
                }
            }
        }
        other => bail!("{} are not kept here", other.name()),
    }
    Ok(())
}
