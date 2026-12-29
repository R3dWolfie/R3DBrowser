//! Payment cards and postal addresses for filling in forms. Like logins they live in the system
//! keyring, whole: nothing about them is written to the profile. Security codes are never kept.
use anyhow::{Context, Result};
use gtk::glib;
use libsecret::{Schema, SchemaAttributeType, SchemaFlags, SearchFlags, prelude::*};
pub use r3dbrowser_core::wallet::{Address, Card, CardEntry, brand, last4, valid_number};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::HashMap;

const CARD: &str = "card";
const ADDRESS: &str = "address";

fn schema() -> Schema {
    Schema::new(
        "com.r3dwolfie.r3dbrowser.Wallet",
        SchemaFlags::NONE,
        HashMap::from([("kind", SchemaAttributeType::String), ("id", SchemaAttributeType::String)]),
    )
}

async fn all<T: DeserializeOwned>(kind: &str) -> Result<Vec<T>> {
    let flags = SearchFlags::ALL | SearchFlags::UNLOCK | SearchFlags::LOAD_SECRETS;
    let items = libsecret::password_search_future(Some(&schema()), HashMap::from([("kind", kind)]), flags).await?;
    let mut found = Vec::new();
    for item in items {
        let secret = item.retrieve_secret_future().await?.and_then(|s| s.text());
        found.extend(secret.and_then(|json| serde_json::from_str(&json).ok()));
    }
    Ok(found)
}

async fn store(kind: &str, id: &str, label: &str, value: &impl Serialize) -> Result<()> {
    let attributes = HashMap::from([("kind", kind), ("id", id)]);
    let json = serde_json::to_string(value)?;
    libsecret::password_store_future(Some(&schema()), attributes, Some(&libsecret::COLLECTION_DEFAULT), label, &json)
        .await
        .context("the system keyring refused to store it")?;
    crate::sync::changed();
    Ok(())
}

async fn remove(kind: &str, id: &str) -> Result<()> {
    libsecret::password_clear_future(Some(&schema()), HashMap::from([("kind", kind), ("id", id)])).await?;
    crate::sync::changed();
    Ok(())
}

fn new_id() -> String {
    glib::uuid_string_random().into()
}

/// Every card, without its number.
pub async fn cards() -> Result<Vec<CardEntry>> {
    let mut cards: Vec<CardEntry> = all::<Card>(CARD)
        .await?
        .into_iter()
        .map(|c| CardEntry { brand: brand(&c.number), last4: last4(&c.number), id: c.id, name: c.name, month: c.month, year: c.year })
        .collect();
    cards.sort_by(|a, b| (&a.name, &a.last4).cmp(&(&b.name, &b.last4)));
    Ok(cards)
}

/// Every card with its number, for sync.
pub async fn full_cards() -> Result<Vec<Card>> {
    all::<Card>(CARD).await
}

pub async fn card(id: &str) -> Result<Option<Card>> {
    Ok(all::<Card>(CARD).await?.into_iter().find(|c| c.id == id))
}

/// Adds a card, or replaces the one with the same id or, for a new one, the same number.
pub async fn save_card(card: &Card) -> Result<()> {
    let mut card = card.clone();
    card.number.retain(|c| c.is_ascii_digit());
    if card.id.is_empty() {
        let known = all::<Card>(CARD).await?.into_iter().find(|c| c.number == card.number);
        card.id = known.map_or_else(new_id, |c| c.id);
    }
    store(CARD, &card.id, &format!("R3DBrowser: card ending in {}", last4(&card.number)), &card).await
}

pub async fn delete_card(id: &str) -> Result<()> {
    remove(CARD, id).await
}

pub async fn addresses() -> Result<Vec<Address>> {
    let mut addresses = all::<Address>(ADDRESS).await?;
    addresses.sort_by(|a, b| (&a.name, &a.street).cmp(&(&b.name, &b.street)));
    Ok(addresses)
}

/// Adds an address, or replaces the one with the same id. A new one that is already known in
/// every detail is not added twice.
pub async fn save_address(address: &Address) -> Result<()> {
    let mut address = address.clone();
    if address.id.is_empty() {
        let same = |known: &Address| Address { id: String::new(), ..known.clone() } == address;
        if addresses().await?.iter().any(same) {
            return Ok(());
        }
        address.id = new_id();
    }
    store(ADDRESS, &address.id, &format!("R3DBrowser: address of {}", address.name), &address).await
}

pub async fn delete_address(id: &str) -> Result<()> {
    remove(ADDRESS, id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs against libsecret's file backend: `scripts/headless.sh 60 cargo test wallet -- --ignored`.
    #[gtk::test]
    #[ignore]
    fn wallet_round_trip() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        glib::MainContext::default().block_on(async {
            let card = Card { name: "R3d Wolfie".into(), number: "4111 1111 1111 1111".into(), month: 4, year: 2030, ..Default::default() };
            save_card(&card).await.unwrap();
            save_card(&Card { year: 2031, ..card }).await.unwrap();
            let cards_now = cards().await.unwrap();
            assert_eq!((cards_now.len(), cards_now[0].brand, cards_now[0].last4.as_str(), cards_now[0].year), (1, "Visa", "1111", 2031), "the same number replaces");
            assert_eq!(super::card(&cards_now[0].id).await.unwrap().unwrap().number, "4111111111111111");
            delete_card(&cards_now[0].id).await.unwrap();
            assert!(cards().await.unwrap().is_empty());

            let address = Address { name: "R3d".into(), street: "1 Road\nFlat 2".into(), country: "IE".into(), ..Default::default() };
            save_address(&address).await.unwrap();
            save_address(&address).await.unwrap();
            let known = addresses().await.unwrap();
            assert_eq!((known.len(), known[0].street.as_str()), (1, "1 Road\nFlat 2"));
            save_address(&Address { city: "Cork".into(), ..known[0].clone() }).await.unwrap();
            assert_eq!(addresses().await.unwrap()[0].city, "Cork");
            delete_address(&known[0].id).await.unwrap();
            assert!(addresses().await.unwrap().is_empty() && crate::passwords::list().await.unwrap().is_empty());
        });
    }
}
