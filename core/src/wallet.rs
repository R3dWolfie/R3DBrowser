//! Payment cards and postal addresses for filling in forms: what they are, how they are read from
//! what someone typed, and how they are shown. Where they are kept differs: the system keyring on
//! Linux (src/wallet.rs), a file locked by Windows there (windows/src/wallet.rs). Security codes
//! are never kept.
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Not to be printed: no `Debug`.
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

impl Card {
    pub fn entry(&self) -> CardEntry {
        CardEntry { brand: brand(&self.number), last4: last4(&self.number), id: self.id.clone(), name: self.name.clone(), month: self.month, year: self.year }
    }
}

/// Cards without their numbers, in the order of the lists.
pub fn entries(cards: &[Card]) -> Vec<CardEntry> {
    let mut entries: Vec<CardEntry> = cards.iter().map(Card::entry).collect();
    entries.sort_by(|a, b| (&a.name, &a.last4).cmp(&(&b.name, &b.last4)));
    entries
}

pub fn sort_addresses(addresses: &mut [Address]) {
    addresses.sort_by(|a, b| (&a.name, &a.street).cmp(&(&b.name, &b.street)));
}

/// A card as it is synced, under its number. docs/SYNC.md has both.
pub fn card_value(card: &Card) -> Value {
    json!({ "name": card.name, "number": card.number, "month": card.month, "year": card.year })
}

/// What another device sent as the card with this number. It has no id: it replaces the card
/// with the same number, or is added.
pub fn card_of(number: String, value: &Value) -> Card {
    let (month, year) = (value["month"].as_u64().unwrap_or(0) as u8, value["year"].as_u64().unwrap_or(0) as u16);
    Card { id: String::new(), name: value["name"].as_str().unwrap_or_default().into(), number, month, year }
}

/// An address without the id it has on this device: the same address is the same record everywhere.
pub fn address_value(address: &Address) -> Value {
    let mut value = serde_json::to_value(address).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("id");
    }
    value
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

// ---- What a form holds, and what the lists say ----

pub fn card_title(brand: &str, last4: &str, month: u8, year: u16) -> String {
    format!("{brand} •••• {last4}, {month:02}/{:02}", year % 100)
}

/// Reads the date a form holds: "04/30", "4 / 2030", "0430", "2030-04", or a month and a year apart.
fn expiry_in(values: &Value) -> Option<(u8, u16)> {
    let text = |key: &str| values[key].as_str().unwrap_or_default();
    let numbers = |text: &str| text.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).map(Into::into).collect::<Vec<String>>();
    let mut parts = numbers(text("cc-exp"));
    if parts.is_empty() {
        parts = [numbers(text("cc-exp-month")), numbers(text("cc-exp-year"))].into_iter().filter_map(|n| n.into_iter().next()).collect();
    }
    if let [both] = &parts[..] && [4, 6].contains(&both.len()) {
        parts = vec![both[..2].to_string(), both[2..].to_string()];
    }
    let [a, b] = &parts[..] else { return None };
    let (month, year) = if a.len() == 4 { (b, a) } else { (a, b) };
    let (month, year) = (month.parse::<u8>().ok()?, year.parse::<u16>().ok()?);
    let year = if year < 100 { year + 2000 } else { year };
    ((1..=12).contains(&month) && (2000..2100).contains(&year)).then_some((month, year))
}

fn full_name(values: &Value, whole: &str, given: &str, family: &str) -> String {
    let text = |key: &str| values[key].as_str().unwrap_or_default().trim();
    match text(whole) {
        "" => format!("{} {}", text(given), text(family)).trim().into(),
        name => name.into(),
    }
}

/// The card typed into a form, if it is one that can be saved.
pub fn card_from(values: &Value) -> Option<Card> {
    let number = values["cc-number"].as_str().filter(|n| valid_number(n))?;
    let (month, year) = expiry_in(values)?;
    let name = full_name(values, "cc-name", "cc-given-name", "cc-family-name");
    Some(Card { id: String::new(), name, number: number.chars().filter(char::is_ascii_digit).collect(), month, year })
}

/// The address typed into a form, if there is enough of it to be worth saving.
pub fn address_from(values: &Value) -> Option<Address> {
    let text = |key: &str| values[key].as_str().unwrap_or_default().trim().to_string();
    let either = |a: &str, b: &str| Some(text(a)).filter(|t| !t.is_empty()).unwrap_or_else(|| text(b));
    let lines = ["address-line1", "address-line2", "address-line3"].map(text);
    let lines: Vec<&str> = lines.iter().map(String::as_str).filter(|l| !l.is_empty()).collect();
    let street = text("street-address").replace("\r\n", "\n");
    let address = Address {
        id: String::new(),
        name: full_name(values, "name", "given-name", "family-name"),
        organization: text("organization"),
        street: if street.is_empty() { lines.join("\n") } else { street },
        city: text("address-level2"),
        region: text("address-level1"),
        postcode: text("postal-code"),
        country: either("country", "country-name"),
        phone: either("tel", "tel-national"),
        email: text("email"),
    };
    let enough = !address.name.is_empty() && !address.street.is_empty() && !(address.city.is_empty() && address.postcode.is_empty());
    enough.then_some(address)
}

/// Whether two addresses are the same place and person, however they are written.
pub fn same_address(a: &Address, b: &Address) -> bool {
    let key = |a: &Address| -> String {
        [&a.name, &a.street, &a.postcode].map(|t| t.to_lowercase()).concat().chars().filter(|c| c.is_alphanumeric()).collect()
    };
    key(a) == key(b)
}

pub fn one_line(address: &Address) -> String {
    [&address.street.replace('\n', ", "), &address.city].into_iter().filter(|t| !t.is_empty()).map(String::as_str).collect::<Vec<_>>().join(", ")
}

/// The address on one line, without its name.
pub fn summary(address: &Address) -> String {
    let country = countries().find(|c| c.0 == address.country).map_or(address.country.as_str(), |c| c.1);
    let street = address.street.replace('\n', ", ");
    let parts = [&street, &address.city, &address.region, &address.postcode, country];
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(", ")
}

/// The country of the system's language settings: "IE" for `en_IE.UTF-8`.
pub fn home_country() -> String {
    let language = glib::language_names().first().cloned().unwrap_or_default();
    let code = language.split_once(['_', '-']).and_then(|(_, rest)| rest.get(..2)).unwrap_or_default();
    countries().find(|c| c.0 == code).map_or("", |c| c.0).into()
}

// ---- What other browsers keep ----

/// Adds another line to an address.
fn add_line(street: &mut String, line: &str) {
    if !line.is_empty() {
        street.push_str(if street.is_empty() { "" } else { "\n" });
        street.push_str(line);
    }
}

fn is_useful(address: &Address) -> bool {
    !address.name.is_empty() || !address.organization.is_empty() || !address.street.is_empty()
}

fn rows<T>(db: &Connection, sql: &str, f: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>) -> rusqlite::Result<Vec<T>> {
    db.prepare(sql)?.query_map([], f)?.collect()
}

/// The addresses a relative of Chromium keeps in its `Web Data`, which is not locked.
pub fn chromium_addresses(db: &Connection) -> rusqlite::Result<Vec<Address>> {
    let mut out = Vec::new();
    // One row per detail. Before 2024 the browser's own addresses and those of the Google account
    // were kept apart, in tables of the same shape.
    for table in ["address_type_tokens", "local_addresses_type_tokens", "contact_info_type_tokens"] {
        if !db.table_exists(None, table)? {
            continue;
        }
        let all = rows(db, &format!("SELECT guid, type, value FROM {table} ORDER BY guid, type"), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        })?;
        for details in all.chunk_by(|a, b| a.0 == b.0) {
            let mut address = Address::default();
            for (_, kind, value) in details {
                // The numbers are those of `FieldType` in Chromium's field_types.h.
                match kind {
                    7 => address.name = value.clone(),
                    9 => address.email = value.clone(),
                    14 => address.phone = value.clone(),
                    33 => address.city = value.clone(),
                    34 => address.region = value.clone(),
                    35 => address.postcode = value.clone(),
                    36 => address.country = value.to_uppercase(),
                    60 => address.organization = value.clone(),
                    77 => address.street = value.clone(),
                    81 => add_line(&mut address.street, value), // A suburb or district.
                    _ => {}
                }
            }
            out.push(address);
        }
    }
    // Until 2023: one row per address, with the name, e-mail and phone in tables of their own.
    if db.table_exists(None, "autofill_profiles")? {
        out.extend(rows(
            db,
            "SELECT company_name, street_address, dependent_locality, city, state, zipcode, country_code,
                 (SELECT full_name FROM autofill_profile_names n WHERE n.guid=p.guid),
                 (SELECT email FROM autofill_profile_emails e WHERE e.guid=p.guid),
                 (SELECT number FROM autofill_profile_phones t WHERE t.guid=p.guid)
             FROM autofill_profiles p",
            |r| {
                let text = |i: usize| Ok::<_, rusqlite::Error>(r.get::<_, Option<String>>(i)?.unwrap_or_default());
                let mut address = Address {
                    id: String::new(),
                    organization: text(0)?,
                    street: text(1)?,
                    city: text(3)?,
                    region: text(4)?,
                    postcode: text(5)?,
                    country: text(6)?.to_uppercase(),
                    name: text(7)?,
                    email: text(8)?,
                    phone: text(9)?,
                };
                add_line(&mut address.street, &text(2)?);
                Ok(address)
            },
        )?);
    }
    out.retain(is_useful);
    Ok(out)
}


/// The addresses in Firefox's `autofill-profiles.json`, read as `json`.
pub fn firefox_addresses(json: &Value) -> Vec<Address> {
    let read = |entry: &Value| {
        let text = |name: &str| entry[name].as_str().unwrap_or_default().trim().to_string();
        // Until 2023 a name was only kept in parts.
        let parts = ["given-name", "additional-name", "family-name"].map(text);
        let parts = parts.iter().filter(|p| !p.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" ");
        let mut address = Address {
            id: String::new(),
            name: Some(text("name")).filter(|n| !n.is_empty()).unwrap_or(parts),
            organization: text("organization"),
            street: text("street-address"),
            city: text("address-level2"),
            region: text("address-level1"),
            postcode: text("postal-code"),
            country: text("country").to_uppercase(),
            phone: text("tel"),
            email: text("email"),
        };
        add_line(&mut address.street, &text("address-level3"));
        address
    };
    // Deleted entries stay in the file with nothing but their number.
    json["addresses"].as_array().into_iter().flatten().map(read).filter(is_useful).collect()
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

    #[test]
    fn cards_and_addresses_are_read_from_forms() {
        for (values, wanted) in [
            (json!({ "cc-exp": "04/30" }), Some((4, 2030))),
            (json!({ "cc-exp": "4 / 2030" }), Some((4, 2030))),
            (json!({ "cc-exp": "0430" }), Some((4, 2030))),
            (json!({ "cc-exp": "2030-04" }), Some((4, 2030))),
            (json!({ "cc-exp-month": "04 - April", "cc-exp-year": "2030" }), Some((4, 2030))),
            (json!({ "cc-exp": "14/30" }), None),
            (json!({ "cc-exp": "04" }), None),
            (json!({}), None),
        ] {
            assert_eq!(expiry_in(&values), wanted, "{values}");
        }
        let card = card_from(&json!({ "cc-number": "4111 1111 1111 1111", "cc-exp": "04/30", "cc-given-name": "R3d", "cc-family-name": "Wolfie" })).unwrap();
        assert!(card.number == "4111111111111111" && card.name == "R3d Wolfie");
        assert!(card_from(&json!({ "cc-number": "4111 1111 1111 1112", "cc-exp": "04/30" })).is_none());

        assert_eq!(card_title("Visa", "1234", 4, 2030), "Visa •••• 1234, 04/30");

        let form = json!({ "given-name": "R3d", "family-name": "Wolfie", "address-line1": "1 Road", "address-line2": "Flat 2", "address-level2": "Cork", "country": "IE" });
        let address = address_from(&form).unwrap();
        assert_eq!((address.name.as_str(), address.street.as_str(), address.country.as_str()), ("R3d Wolfie", "1 Road\nFlat 2", "IE"));
        assert!(same_address(&address, &Address { street: "1 road, flat 2".into(), ..address.clone() }));
        assert!(!same_address(&address, &Address { street: "2 Road".into(), ..address.clone() }));
        assert_eq!(address_from(&json!({ "name": "R3d", "email": "r@a.test" })), None);
    }

    #[test]
    fn addresses_fit_on_one_line() {
        let address = Address { street: "1 Road\nFlat 2".into(), city: "Cork".into(), country: "IE".into(), ..Address::default() };
        assert_eq!(summary(&address), "1 Road, Flat 2, Cork, Ireland");
        assert_eq!(summary(&Address { country: "ZZ".into(), ..Address::default() }), "ZZ");
    }

    #[test]
    fn what_syncs_is_the_same_on_every_device() {
        let card = Card { id: "here".into(), name: "R3d".into(), number: "4111111111111111".into(), month: 4, year: 2030 };
        assert!(card_of(card.number.clone(), &card_value(&card)) == Card { id: String::new(), ..card.clone() });
        let address = Address { id: "here".into(), name: "R3d".into(), ..Address::default() };
        assert_eq!(address_value(&address), address_value(&Address { id: "there".into(), ..address.clone() }));
        assert!(address_value(&address).get("id").is_none());
        let entries = entries(&[card.clone(), Card { name: "A".into(), ..card }]);
        assert_eq!((entries[0].name.as_str(), entries[1].brand, entries[1].last4.as_str()), ("A", "Visa", "1111"));
    }
}
