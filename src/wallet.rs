//! Payment cards and postal addresses for filling in forms. Like logins they live in the system
//! keyring, whole: nothing about them is written to the profile. Security codes are never kept.
use anyhow::{Context, Result};
use gtk::glib;
use libsecret::{Schema, SchemaAttributeType, SchemaFlags, SearchFlags, prelude::*};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashMap;

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(default)]
pub struct Card {
    /// Empty until it is saved.
    pub id: String,
    pub name: String,
    /// Digits only.
    pub number: String,
    pub month: u8,
    /// Four digits.
    pub year: u16,
}

/// A card without its number, for lists.
#[derive(Clone, PartialEq, Debug)]
pub struct CardEntry {
    pub id: String,
    pub name: String,
    /// "Visa", or "Card" if the number does not say.
    pub brand: &'static str,
    pub last4: String,
    pub month: u8,
    pub year: u16,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Address {
    /// Empty until it is saved.
    pub id: String,
    pub name: String,
    pub organization: String,
    /// Lines are separated by `\n`.
    pub street: String,
    pub city: String,
    /// State, county or province.
    pub region: String,
    pub postcode: String,
    /// Two capital letters, as in ISO 3166.
    pub country: String,
    pub phone: String,
    pub email: String,
}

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

pub fn last4(number: &str) -> String {
    number[number.len().saturating_sub(4)..].to_string()
}

/// Whether this can be a card number: the right length, and the check digit fits (Luhn).
pub fn valid_number(number: &str) -> bool {
    let digits: Vec<u32> = number.chars().filter_map(|c| c.to_digit(10)).collect();
    let sum: u32 = digits.iter().rev().enumerate().map(|(i, d)| if i % 2 == 1 { d * 2 / 10 + d * 2 % 10 } else { *d }).sum();
    (12..=19).contains(&digits.len()) && sum % 10 == 0 && sum > 0 && number.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-')
}

/// Who issues cards with this number, going by its first digits.
pub fn brand(number: &str) -> &'static str {
    let start = |digits: usize| number.get(..digits).and_then(|s| s.parse::<u32>().ok()).unwrap_or_default();
    match (start(2), start(3), start(4)) {
        (40..=49, ..) => "Visa",
        (51..=55, ..) | (_, _, 2221..=2720) => "Mastercard",
        (34 | 37, ..) => "American Express",
        (65, ..) | (_, 644..=649, _) | (_, _, 6011) => "Discover",
        (36 | 38 | 39, ..) | (_, 300..=305, _) => "Diners Club",
        (_, _, 3528..=3589) => "JCB",
        (62, ..) => "UnionPay",
        (50 | 56..=58 | 63 | 67, ..) => "Maestro",
        _ => "Card",
    }
}

/// `4/30`, `04 / 2030` or `0430` as month and year.
pub fn expiry(text: &str) -> Option<(u8, u16)> {
    let text = text.trim();
    let (month, year) = match text.split_once(['/', '-', ' ', '.']) {
        Some((month, year)) => (month.trim(), year.trim_matches(['/', '-', ' ', '.'])),
        None if [4, 6].contains(&text.len()) => text.split_at_checked(2)?,
        None => return None,
    };
    let year: u16 = year.parse().ok().filter(|_| [2, 4].contains(&year.len()))?;
    let year = if year < 100 { year + 2000 } else { year };
    month.parse().ok().filter(|m| (1..=12).contains(m) && (2000..2100).contains(&year)).map(|m| (m, year))
}

/// Cards are good until the end of the month on them. One without a date never expires here.
pub fn expired(month: u8, year: u16) -> bool {
    let now = glib::DateTime::now_local().expect("the clock works");
    month > 0 && (year as i32, month as i32) < (now.year(), now.month())
}

/// Every country's code and English name, sorted by name.
pub fn countries() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!("countries.txt").lines().filter_map(|line| line.split_once(' '))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_numbers_are_checked() {
        for good in ["4111 1111 1111 1111", "5555555555554444", "3782-822463-10005"] {
            assert!(valid_number(good), "{good}");
        }
        for bad in ["4111 1111 1111 1112", "4111", "", "0000000000000000", "4111x1111111111111"] {
            assert!(!valid_number(bad), "{bad}");
        }
        assert_eq!((last4("4111111111111234"), last4("12")), ("1234".into(), "12".into()));
        for (number, name) in [
            ("4111111111111111", "Visa"),
            ("5555555555554444", "Mastercard"),
            ("2223003122003222", "Mastercard"),
            ("378282246310005", "American Express"),
            ("6011111111111117", "Discover"),
            ("3566002020360505", "JCB"),
            ("30569309025904", "Diners Club"),
            ("6200000000000005", "UnionPay"),
            ("9999", "Card"),
            ("", "Card"),
        ] {
            assert_eq!(brand(number), name, "{number}");
        }
    }

    #[test]
    fn expiry_dates_are_read_as_people_write_them() {
        for text in ["4/30", "04/30", " 04 / 2030 ", "0430", "042030", "04-30"] {
            assert_eq!(expiry(text), Some((4, 2030)), "{text}");
        }
        for text in ["", "13/30", "0/30", "4", "4/3", "430", "ab/cd", "4/1930", "4/30/1", "äö30"] {
            assert_eq!(expiry(text), None, "{text}");
        }
        assert!(expired(12, 2020) && !expired(1, 2099) && !expired(0, 0));
        let now = glib::DateTime::now_local().unwrap();
        assert!(!expired(now.month() as u8, now.year() as u16), "good to the end of the month");
    }

    #[test]
    fn countries_are_complete_and_well_formed() {
        let all: Vec<_> = countries().collect();
        assert!(all.len() > 240 && all.contains(&("IE", "Ireland")) && all.contains(&("US", "United States")));
        assert!(all.iter().all(|(code, name)| code.len() == 2 && code.chars().all(|c| c.is_ascii_uppercase()) && !name.is_empty()));
    }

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
