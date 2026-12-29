//! Payment cards and postal addresses, in the file of the logins (`passwords.db`). Each is locked
//! whole by Windows (DPAPI) for this user of this computer, together with what it is and the id it
//! is filed under: the file says how many there are and nothing else, and a row copied over
//! another does not open. Security codes are never kept.
use crate::passwords::{Vault, lock, unlock};
use anyhow::{Result, ensure};
use gtk::glib;
pub use r3dbrowser_core::wallet::{Address, Card, CardEntry};
use r3dbrowser_core::sync::collections::{Item, item};
use r3dbrowser_core::sync::merge::{Kind, canonical};
use r3dbrowser_core::wallet::{address_value, card_of, card_value, entries, sort_addresses};
use rusqlite::params;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::path::Path;

/// Made with the file. Passkeys are kept the same way (passkeys.rs).
pub const TABLE: &str = "CREATE TABLE IF NOT EXISTS kept(kind TEXT NOT NULL, id TEXT NOT NULL, locked BLOB NOT NULL, PRIMARY KEY(kind, id)) WITHOUT ROWID;";
const CARD: &str = "card";
const ADDRESS: &str = "address";

/// What a row is locked with. No kind or id has a zero byte in it.
fn belongs(kind: &str, id: &str) -> Vec<u8> {
    format!("R3DBrowser {kind}\0{id}").into_bytes()
}

fn new_id() -> String {
    glib::uuid_string_random().into()
}

impl Vault {
    /// Everything of one kind that opens, and how many do not: after someone else has reset the
    /// password of the Windows account, say.
    pub fn kept<T: DeserializeOwned>(&self, kind: &str) -> Result<(Vec<T>, usize)> {
        let mut query = self.db().prepare_cached("SELECT id, locked FROM kept WHERE kind=?1")?;
        let rows = query.query_map([kind], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let count = rows.len();
        let open = |(id, locked): (String, Vec<u8>)| serde_json::from_slice(&unlock(&locked, &belongs(kind, &id))?).ok();
        let open: Vec<T> = rows.into_iter().filter_map(open).collect();
        let locked = count - open.len();
        Ok((open, locked))
    }

    pub fn keep(&self, kind: &str, id: &str, value: &impl Serialize) -> Result<()> {
        let locked = lock(&serde_json::to_vec(value)?, &belongs(kind, id))?;
        self.db().execute("INSERT OR REPLACE INTO kept VALUES(?1, ?2, ?3)", params![kind, id, locked])?;
        crate::sync::changed();
        Ok(())
    }

    pub fn forget(&self, kind: &str, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM kept WHERE kind=?1 AND id=?2", [kind, id])?;
        crate::sync::changed();
        Ok(())
    }

    /// Every card with its number.
    pub fn full_cards(&self) -> Result<Vec<Card>> {
        Ok(self.kept(CARD)?.0)
    }

    /// Every card, without its number.
    pub fn cards(&self) -> Result<Vec<CardEntry>> {
        Ok(entries(&self.full_cards()?))
    }

    pub fn card(&self, id: &str) -> Result<Option<Card>> {
        Ok(self.full_cards()?.into_iter().find(|card| card.id == id))
    }

    /// Adds a card, or replaces the one with the same id or, for a new one, the same number.
    pub fn save_card(&self, card: &Card) -> Result<()> {
        let mut card = card.clone();
        card.number.retain(|c| c.is_ascii_digit());
        if card.id.is_empty() {
            let known = self.full_cards()?.into_iter().find(|known| known.number == card.number);
            card.id = known.map_or_else(new_id, |known| known.id);
        }
        self.keep(CARD, &card.id, &card)
    }

    pub fn delete_card(&self, id: &str) -> Result<()> {
        self.forget(CARD, id)
    }

    pub fn addresses(&self) -> Result<Vec<Address>> {
        let mut addresses = self.kept(ADDRESS)?.0;
        sort_addresses(&mut addresses);
        Ok(addresses)
    }

    /// Adds an address, or replaces the one with the same id. A new one that is already known in
    /// every detail is not added twice.
    pub fn save_address(&self, address: &Address) -> Result<()> {
        let mut address = address.clone();
        if address.id.is_empty() {
            let same = |known: &Address| Address { id: String::new(), ..known.clone() } == address;
            if self.addresses()?.iter().any(same) {
                return Ok(());
            }
            address.id = new_id();
        }
        self.keep(ADDRESS, &address.id, &address)
    }

    pub fn delete_address(&self, id: &str) -> Result<()> {
        self.forget(ADDRESS, id)
    }
}

/// The cards, the addresses or the passkeys, for sync. Fails while one of them does not open: it would count
/// as deleted here, and be deleted on every other device.
pub fn read(file: &Path, kind: Kind) -> Result<Vec<Item>> {
    let vault = Vault::open(file)?;
    Ok(match kind {
        Kind::Passkeys => crate::passkeys::read(&vault)?,
        Kind::Cards => {
            let (cards, locked) = vault.kept::<Card>(CARD)?;
            ensure!(locked == 0, "Windows does not open {locked} of the cards saved here");
            cards.iter().filter(|card| !card.number.is_empty()).map(|card| item(card.number.clone(), card_value(card))).collect()
        }
        _ => {
            let (addresses, locked) = vault.kept::<Address>(ADDRESS)?;
            ensure!(locked == 0, "Windows does not open {locked} of the addresses saved here");
            addresses.iter().map(address_value).map(|value| item(canonical(&value), value)).collect()
        }
    })
}

/// Writes what other devices changed: a value to set, or none to delete. All of it, or nothing.
pub fn apply(file: &Path, kind: Kind, changes: Vec<(String, Option<Value>)>) -> Result<()> {
    let vault = Vault::open(file)?;
    let together = vault.db().unchecked_transaction()?;
    for (natural, value) in changes {
        match (kind, value) {
            (Kind::Passkeys, value) => crate::passkeys::apply(&vault, natural, value)?,
            (Kind::Cards, Some(value)) => vault.save_card(&card_of(natural, &value))?,
            (Kind::Cards, None) => {
                for card in vault.full_cards()?.iter().filter(|card| card.number == natural) {
                    vault.delete_card(&card.id)?;
                }
            }
            (_, Some(value)) => vault.save_address(&serde_json::from_value(value)?)?,
            (_, None) => {
                for address in vault.addresses()?.iter().filter(|address| canonical(&address_value(address)) == natural) {
                    vault.delete_address(&address.id)?;
                }
            }
        }
    }
    Ok(together.commit()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn card(number: &str, year: u16) -> Card {
        Card { name: "R3d Wolfie".into(), number: number.into(), month: 4, year, ..Card::default() }
    }

    #[test]
    fn cards_and_addresses_are_kept_locked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords.db");
        let vault = Vault::open(&path).unwrap();
        assert!(vault.cards().unwrap().is_empty() && vault.addresses().unwrap().is_empty());
        vault.save_card(&card("4111 1111 1111 1111", 2030)).unwrap();
        vault.save_card(&card("4111111111111111", 2031)).unwrap();
        vault.save_card(&Card { name: "A".into(), ..card("5555555555554444", 2030) }).unwrap();
        let cards = vault.cards().unwrap();
        assert_eq!(cards.iter().map(|c| (c.brand, c.last4.as_str(), c.year)).collect::<Vec<_>>(), [("Mastercard", "4444", 2030), ("Visa", "1111", 2031)], "the same number replaces");
        assert!(vault.card(&cards[1].id).unwrap().unwrap().number == "4111111111111111");

        let address = Address { name: "R3d".into(), street: "1 Road\nFlat 2".into(), country: "IE".into(), ..Address::default() };
        vault.save_address(&address).unwrap();
        vault.save_address(&address).unwrap();
        let known = vault.addresses().unwrap();
        assert_eq!((known.len(), known[0].street.as_str()), (1, "1 Road\nFlat 2"));
        vault.save_address(&Address { city: "Cork".into(), ..known[0].clone() }).unwrap();
        assert_eq!(vault.addresses().unwrap()[0].city, "Cork");
        drop(vault);

        // The file gives nothing away, not even a name or the end of a number.
        let bytes = std::fs::read(&path).unwrap();
        for secret in ["4111111111111111", "5555555555554444", "4444", "Wolfie", "1 Road", "Cork"] {
            assert!(!bytes.windows(secret.len()).any(|part| part == secret.as_bytes()), "{secret} is in the file");
        }
        let vault = Vault::open(&path).unwrap();
        assert_eq!(vault.cards().unwrap().len(), 2, "another start reads them");

        // A card filed as an address, or under another card's id, does not open, and is not taken for gone.
        vault.db().execute("UPDATE kept SET id='other' WHERE kind='card' AND id=?1", [&cards[0].id]).unwrap();
        assert_eq!(vault.kept::<Card>(CARD).unwrap().1, 1);
        assert_eq!(vault.cards().unwrap().len(), 1);
        assert!(read(&path, Kind::Cards).is_err(), "what does not open would be deleted elsewhere");
        vault.delete_card("other").unwrap();
        vault.db().execute("UPDATE kept SET kind='address' WHERE kind='card'", []).unwrap();
        assert_eq!((vault.cards().unwrap().len(), vault.addresses().unwrap().len(), vault.kept::<Address>(ADDRESS).unwrap().1), (0, 1, 1));
        vault.db().execute("DELETE FROM kept WHERE id=?1", [&cards[1].id]).unwrap();
        vault.delete_address(&known[0].id).unwrap();
        assert!(vault.addresses().unwrap().is_empty());
    }

    #[test]
    fn they_sync_as_on_linux() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords.db");
        let vault = Vault::open(&path).unwrap();
        vault.save_card(&card("4111111111111111", 2030)).unwrap();
        vault.save_address(&Address { name: "R3d".into(), city: "Cork".into(), ..Address::default() }).unwrap();
        let cards = read(&path, Kind::Cards).unwrap();
        assert_eq!((cards[0].natural.as_str(), &cards[0].value), ("4111111111111111", &json!({ "name": "R3d Wolfie", "number": "4111111111111111", "month": 4, "year": 2030 })));
        let addresses = read(&path, Kind::Addresses).unwrap();
        assert!(addresses[0].value.get("id").is_none() && addresses[0].natural == canonical(&addresses[0].value));

        // Another device changed the card, added one, and deleted the address.
        let changed = json!({ "name": "Red", "number": "4111111111111111", "month": 5, "year": 2031 });
        let new = json!({ "name": "", "number": "5555555555554444", "month": 1, "year": 2032 });
        apply(&path, Kind::Cards, vec![("4111111111111111".into(), Some(changed)), ("5555555555554444".into(), Some(new))]).unwrap();
        let now = vault.cards().unwrap();
        assert_eq!(now.iter().map(|c| (c.name.as_str(), c.year)).collect::<Vec<_>>(), [("", 2032), ("Red", 2031)]);
        apply(&path, Kind::Cards, vec![("5555555555554444".into(), None)]).unwrap();
        assert_eq!(vault.cards().unwrap().len(), 1);
        let other = json!({ "name": "Wolf", "street": "2 Lane", "country": "FR" });
        apply(&path, Kind::Addresses, vec![(addresses[0].natural.clone(), None), (canonical(&other), Some(other.clone()))]).unwrap();
        apply(&path, Kind::Addresses, vec![(canonical(&other), Some(other))]).unwrap();
        let now = vault.addresses().unwrap();
        assert_eq!((now.len(), now[0].name.as_str(), now[0].country.as_str()), (1, "Wolf", "FR"));
    }
}
