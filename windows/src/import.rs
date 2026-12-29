//! What other browsers on this computer have: bookmarks, history (core/src/import.rs), logins, cards,
//! addresses and cookies. Their files are only read, from a copy.
//!
//! Firefox: its own library unlocks them (core/src/firefox.rs). Relatives of Chromium used to lock
//! theirs with a key that Windows opens for this user, as Firefox's own importer uses it too, and
//! some still do. Chrome and Edge (seen in 159) now lock them for themselves alone ("app-bound
//! encryption"), so that no other program can read them. That is left as it is: the user can have
//! them written to a file, and `passwords::from_csv` reads that.
use crate::passwords::{Login, origin, unlock};
use aes_gcm::{Aes256Gcm, KeyInit, aead::Aead};
use anyhow::{Context, Result, ensure};
use gtk::glib;
use r3dbrowser_core::firefox;
use r3dbrowser_core::import::{self as shared, Wanted};
use r3dbrowser_core::store::{Bookmark, Visit};
use serde_json::Value;
use r3dbrowser_core::extensions::Cookie;
use r3dbrowser_core::wallet::{Address, Card};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Chromium,
    Firefox,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub browser: &'static str,
    /// As its browser calls it. Empty if there is only one.
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
}

#[derive(Default)]
pub struct Found {
    pub bookmarks: Vec<Bookmark>,
    pub history: Vec<Visit>,
    pub logins: Vec<Login>,
    /// Those their browser keeps for itself.
    pub kept_back: usize,
    /// Those that do not open for another reason.
    pub locked: usize,
    pub addresses: Vec<Address>,
    pub cards: Vec<Card>,
    /// Cards their browser keeps for itself, or that do not open: they stay where they are.
    pub cards_left: usize,
    /// Those of ordinary tabs that are not over. Only Firefox lets another program read them.
    pub cookies: Vec<Cookie>,
    /// What could not be read, and why.
    pub problems: Vec<String>,
}

/// Below the folder for programs' data on this computer, or the one that goes along to others.
const CHROMIUMS: [(&str, &str); 7] = [
    ("Chrome", "Google/Chrome/User Data"),
    ("Edge", "Microsoft/Edge/User Data"),
    ("Brave", "BraveSoftware/Brave-Browser/User Data"),
    ("Vivaldi", "Vivaldi/User Data"),
    ("Chromium", "Chromium/User Data"),
    ("Opera", "Opera Software/Opera Stable"),
    ("Opera GX", "Opera Software/Opera GX Stable"),
];

fn json(path: &Path) -> Value {
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// The profiles, in the two folders where programs keep their data.
pub fn profiles(folders: &[PathBuf]) -> Vec<Profile> {
    let mut found = Vec::new();
    for folder in folders {
        for (browser, place) in CHROMIUMS {
            let root = folder.join(place);
            let names = json(&root.join("Local State"));
            // Opera has one profile, right in its folder.
            let below = std::fs::read_dir(&root).into_iter().flatten().flatten().map(|entry| entry.path());
            let mut all: Vec<_> = std::iter::once(root.clone()).chain(below).filter(|path| ["Login Data", "History", "Bookmarks"].iter().any(|file| path.join(file).is_file())).collect();
            all.sort();
            for path in &all {
                let folder = path.file_name().unwrap_or_default().to_string_lossy();
                let name = names["profile"]["info_cache"][&*folder]["name"].as_str().unwrap_or(&folder);
                let name = if all.len() > 1 { name.to_string() } else { String::new() };
                found.push(Profile { browser, name, path: path.clone(), kind: Kind::Chromium });
            }
        }
        let below = std::fs::read_dir(folder.join("Mozilla/Firefox/Profiles")).into_iter().flatten().flatten().map(|entry| entry.path());
        let mut all: Vec<_> = below.filter(|path| firefox::has_logins(path) || path.join("places.sqlite").is_file()).collect();
        all.sort();
        for path in &all {
            // "a1b2c3d4.default-release"
            let folder = path.file_name().unwrap_or_default().to_string_lossy();
            let name = if all.len() > 1 { folder.split_once('.').map_or(&*folder, |(_, name)| name).to_string() } else { String::new() };
            found.push(Profile { browser: "Firefox", name, path: path.clone(), kind: Kind::Firefox });
        }
    }
    found
}

/// Where programs keep their data for this user.
pub fn folders() -> Vec<PathBuf> {
    ["LOCALAPPDATA", "APPDATA"].iter().filter_map(std::env::var_os).map(PathBuf::from).collect()
}

/// Blocking: off the main thread. `private` is an empty folder in the profile, for copies. What
/// cannot be read is in `problems`, and no reason to lose the rest.
pub fn read(profile: &Profile, private: &Path, wanted: Wanted, primary_password: &str) -> Found {
    let mut found = Found::default();
    let mut problems = Vec::new();
    let mut note = |what: &str, result: Result<()>| {
        if let Err(why) = result {
            problems.push(format!("{what}: {why:#}"));
        }
    };
    let path = &profile.path;
    match profile.kind {
        Kind::Chromium => {
            if wanted.bookmarks {
                found.bookmarks = shared::chromium_bookmarks(&json(&path.join("Bookmarks")));
            }
            if wanted.history && path.join("History").is_file() {
                note("History", copy_of(private, path, "History").and_then(|db| Ok(shared::chromium_history(&db)?)).map(|history| found.history = history));
            }
            if wanted.passwords && path.join("Login Data").is_file() {
                note("Passwords", chromium(path, private, &mut found));
            }
            if wanted.wallet && path.join("Web Data").is_file() {
                note("Cards and addresses", chromium_wallet(path, private, &mut found));
            }
        }
        Kind::Firefox => {
            if (wanted.bookmarks || wanted.history) && path.join("places.sqlite").is_file() {
                note("Bookmarks and history", copy_of(private, path, "places.sqlite").and_then(|db| {
                    if wanted.bookmarks {
                        found.bookmarks = shared::firefox_bookmarks(&db)?;
                    }
                    if wanted.history {
                        found.history = shared::firefox_history(&db)?;
                    }
                    Ok(())
                }));
            }
            if wanted.passwords && firefox::has_logins(path) {
                note("Passwords", firefox::logins(path, private, primary_password, nss).map(|(logins, locked)| (found.logins, found.locked) = (logins, locked)));
            }
            let autofill = path.join("autofill-profiles.json");
            if wanted.wallet && autofill.is_file() {
                let stored = json(&autofill);
                found.addresses = r3dbrowser_core::wallet::firefox_addresses(&stored);
                // The numbers of its cards are locked with a key that Windows keeps for Firefox.
                let sealed = stored["creditCards"].as_array().into_iter().flatten().filter(|card| card["cc-number-encrypted"].is_string()).count();
                match firefox_key() {
                    Some(key) => {
                        let (cards, left) = firefox::cards(&stored, &key);
                        (found.cards, found.cards_left) = (cards.into_iter().filter(|card| r3dbrowser_core::wallet::valid_number(&card.number)).collect(), left);
                    }
                    None => found.cards_left = sealed,
                }
            }
            if wanted.cookies && path.join("cookies.sqlite").is_file() {
                let now = glib::DateTime::now_utc().map_or(0, |now| now.to_unix());
                note("Cookies", copy_of(private, path, "cookies.sqlite").and_then(|db| Ok(firefox::cookies(&db, now)?)).map(|cookies| found.cookies = cookies));
            }
        }
    }
    found.problems = problems;
    found
}

/// Opens a copy of a database, with what its browser has not written into the file itself yet.
fn copy_of(private: &Path, profile: &Path, name: &str) -> Result<rusqlite::Connection> {
    let copy = private.join(name);
    std::fs::copy(profile.join(name), &copy).context("it cannot be read while its browser runs: close that and try again")?;
    let waiting = format!("{name}-wal");
    if profile.join(&waiting).is_file() {
        std::fs::copy(profile.join(&waiting), private.join(&waiting))?;
    }
    Ok(rusqlite::Connection::open(&copy)?)
}

/// The library Firefox comes with.
fn nss() -> Result<libloading::Library> {
    let folder = firefox_folder().context("Firefox has to be installed to read its passwords")?;
    let flags = libloading::os::windows::LOAD_WITH_ALTERED_SEARCH_PATH; // The libraries it needs are beside it.
    // SAFETY: Mozilla's own library, from where Firefox is installed.
    let library = unsafe { libloading::os::windows::Library::load_with_flags(folder.join("nss3.dll"), flags) };
    Ok(library.context("Firefox's own library could not be loaded")?.into())
}

/// Where Windows starts Firefox from.
pub fn firefox_folder() -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key: Vec<u16> = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\firefox.exe".encode_utf16().chain([0]).collect();
    let registered = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().filter_map(|root| {
        let mut path = [0u16; 1024];
        let mut size = std::mem::size_of_val(&path) as u32;
        // SAFETY: `size` is that of the buffer, in bytes, and the name ends with a zero.
        let done = unsafe { RegGetValueW(root, key.as_ptr(), std::ptr::null(), RRF_RT_REG_SZ, std::ptr::null_mut(), path.as_mut_ptr().cast(), &mut size) };
        let end = path.iter().position(|c| *c == 0)?;
        (done == 0).then(|| PathBuf::from(String::from_utf16_lossy(&path[..end]).trim_matches('"')))?.parent().map(Path::to_path_buf)
    });
    let usual = std::env::var_os("ProgramFiles").map(|folder| Path::new(&folder).join("Mozilla Firefox"));
    registered.chain(usual).find(|folder| folder.join("nss3.dll").is_file())
}

/// The key of a relative of Chromium, which Windows opens for this user.
fn chromium_key(profile: &Path) -> Result<Vec<u8>> {
    // One key for all profiles, in the folder above them.
    let state = [profile.parent().unwrap_or(profile), profile].map(|folder| folder.join("Local State")).into_iter().find(|path| path.is_file());
    let state = json(&state.context("its settings are missing")?);
    let key = glib::base64_decode(state["os_crypt"]["encrypted_key"].as_str().context("it has no key")?);
    let key = key.strip_prefix(b"DPAPI").context("its key is of a kind not known here")?;
    unlock(key, b"").context("Windows does not open its key for this user")
}

fn chromium(profile: &Path, private: &Path, found: &mut Found) -> Result<()> {
    let db = copy_of(private, profile, "Login Data")?;
    let mut query = db.prepare("SELECT origin_url, username_value, password_value FROM logins WHERE blacklisted_by_user=0")?;
    let rows = query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Vec<u8>>(2)?)))?;
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut key = None;
    for (url, username, secret) in rows {
        let Some(origin) = origin(&url).filter(|_| !secret.is_empty()) else { continue };
        let plain = match secret.split_at_checked(3) {
            Some((b"v20", _)) => {
                found.kept_back += 1;
                continue;
            }
            Some((b"v10" | b"v11", sealed)) => {
                let key = match &key {
                    Some(key) => key,
                    None => key.insert(chromium_key(profile)?),
                };
                open(key, sealed)
            }
            _ => unlock(&secret, b""), // As it was until 2020.
        };
        match plain.and_then(|p| String::from_utf8(p).ok()) {
            Some(password) if password.is_empty() => {}
            Some(password) => found.logins.push(Login { origin, username, password }),
            None => found.locked += 1,
        }
    }
    Ok(())
}

/// The key Firefox locks the numbers of cards with, which it keeps in the Windows Credential
/// Manager under this name: 16 bytes, as they are or as base64.
fn firefox_key() -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW};
    let name: Vec<u16> = "Firefox Encrypted Storage".encode_utf16().chain([0]).collect();
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: the name ends in a zero; what Windows gives is copied and given back.
    let blob = unsafe {
        if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 || found.is_null() {
            return None;
        }
        let blob = std::slice::from_raw_parts((*found).CredentialBlob, (*found).CredentialBlobSize as usize).to_vec();
        CredFree(found.cast());
        blob
    };
    if blob.len() == 16 {
        return Some(blob);
    }
    let text = String::from_utf8(blob).ok()?;
    Some(glib::base64_decode(text.trim())).filter(|key| key.len() == 16)
}

/// The addresses and cards of a relative of Chromium. Addresses are not locked. A card's number is
/// locked as a password is: what the browser keeps for itself (app-bound encryption) stays there.
fn chromium_wallet(profile: &Path, private: &Path, found: &mut Found) -> Result<()> {
    let db = copy_of(private, profile, "Web Data")?;
    found.addresses = r3dbrowser_core::wallet::chromium_addresses(&db)?;
    let mut query = db.prepare("SELECT name_on_card, expiration_month, expiration_year, card_number_encrypted FROM credit_cards")?;
    let rows = query.query_map([], |row| {
        let name = row.get::<_, Option<String>>(0)?.unwrap_or_default();
        Ok((Card { name, month: row.get(1)?, year: row.get(2)?, ..Card::default() }, row.get::<_, Vec<u8>>(3)?))
    })?;
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut key = None;
    for (card, secret) in rows {
        let plain = match secret.split_at_checked(3) {
            Some((b"v10" | b"v11", sealed)) => {
                if key.is_none() {
                    key = chromium_key(profile).ok();
                }
                key.as_ref().and_then(|key| open(key, sealed))
            }
            Some((b"v20", _)) | None => None,
            _ => unlock(&secret, b""), // As it was until 2020.
        };
        match plain.and_then(|number| String::from_utf8(number).ok()).filter(|number| r3dbrowser_core::wallet::valid_number(number)) {
            Some(number) => found.cards.push(Card { number, ..card }),
            None => found.cards_left += 1,
        }
    }
    Ok(())
}

/// AES-GCM, after the 12 bytes that start it off.
fn open(key: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, sealed) = sealed.split_at_checked(12)?;
    Aes256Gcm::new_from_slice(key).ok()?.decrypt(nonce.try_into().ok()?, sealed).ok()
}

/// A folder for copies, in the profile, where only this user can read. Gone with this value.
pub struct Private(PathBuf);

impl Private {
    pub fn new(data: &Path) -> Result<Self> {
        let path = data.join("import");
        let _ = std::fs::remove_dir_all(&path); // Left behind if the computer went off.
        std::fs::create_dir_all(&path)?;
        ensure!(std::fs::read_dir(&path)?.next().is_none(), "the folder for copies is in use");
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passwords::lock;

    const ALL: Wanted = Wanted { bookmarks: true, history: true, passwords: true, wallet: true, cookies: true };

    fn seal(key: &[u8], version: &[u8], text: &str) -> Vec<u8> {
        let nonce = [7u8; 12];
        let sealed = Aes256Gcm::new_from_slice(key).unwrap().encrypt(&nonce.into(), text.as_bytes()).unwrap();
        [version, &nonce, &sealed].concat()
    }

    #[test]
    fn reads_what_edge_and_brave_give_and_leaves_what_chrome_keeps() {
        let home = tempfile::tempdir().unwrap();
        let edge = home.path().join("Microsoft/Edge/User Data");
        let key = [42u8; 32];
        for name in ["Default", "Profile 1"] {
            std::fs::create_dir_all(edge.join(name)).unwrap();
            let db = rusqlite::Connection::open(edge.join(name).join("Login Data")).unwrap();
            db.execute_batch("CREATE TABLE logins(origin_url, username_value, password_value, blacklisted_by_user)").unwrap();
            let rows = [
                ("https://a.test/login", "me", seal(&key, b"v10", "hünter2"), 0),
                ("https://old.test/", "me", lock(b"older", b"").unwrap(), 0),
                ("https://chrome.test/", "me", seal(&key, b"v20", "not ours"), 0),
                ("https://broken.test/", "me", seal(&[1; 32], b"v10", "another key"), 0),
                ("https://never.test/", "", vec![], 1),
                ("android://x@com.app/", "me", seal(&key, b"v10", "app"), 0),
            ];
            for (url, name, secret, never) in rows {
                db.execute("INSERT INTO logins VALUES(?1, ?2, ?3, ?4)", rusqlite::params![url, name, secret, never]).unwrap();
            }
        }
        let locked = [b"DPAPI".to_vec(), lock(&key, b"").unwrap()].concat();
        let state = serde_json::json!({ "os_crypt": { "encrypted_key": glib::base64_encode(&locked).as_str() }, "profile": { "info_cache": { "Default": { "name": "Mine" }, "Profile 1": { "name": "Work" } } } });
        std::fs::write(edge.join("Local State"), state.to_string()).unwrap();

        // Addresses, which are not locked, and cards, whose numbers are locked as passwords are.
        let db = rusqlite::Connection::open(edge.join("Default").join("Web Data")).unwrap();
        db.execute_batch(
            "CREATE TABLE address_type_tokens(guid, type, value);
             INSERT INTO address_type_tokens VALUES('a', 7, 'R3d Wolfie'), ('a', 77, '1 Den Road'), ('a', 33, 'Cork'), ('a', 36, 'ie');
             CREATE TABLE credit_cards(name_on_card, expiration_month, expiration_year, card_number_encrypted);",
        )
        .unwrap();
        for (name, number) in [("Ours", seal(&key, b"v10", "4111111111111111")), ("Chrome's", seal(&key, b"v20", "5555555555554444")), ("Broken", seal(&[1; 32], b"v10", "4111111111111111"))] {
            db.execute("INSERT INTO credit_cards VALUES(?1, 4, 2030, ?2)", rusqlite::params![name, number]).unwrap();
        }
        drop(db);

        // Bookmarks in a file of their own, and history.
        let marks = serde_json::json!({ "roots": { "bookmark_bar": { "children": [{ "url": "https://a.test/", "name": "A" }, { "name": "Folder", "children": [{ "url": "https://b.test/", "name": "B" }, { "url": "edge://settings", "name": "No" }] }] } } });
        std::fs::write(edge.join("Default").join("Bookmarks"), marks.to_string()).unwrap();
        let db = rusqlite::Connection::open(edge.join("Default").join("History")).unwrap();
        db.execute_batch("CREATE TABLE urls(url, title, visit_count, last_visit_time, hidden); INSERT INTO urls VALUES('https://a.test/', 'A', 3, 13400000000000000, 0), ('edge://newtab', '', 1, 0, 0), ('https://c.test/', 'C', 1, 0, 1)").unwrap();
        drop(db);

        let all = profiles(&[home.path().into()]);
        assert_eq!(all.iter().map(|p| (p.browser, p.name.as_str())).collect::<Vec<_>>(), [("Edge", "Mine"), ("Edge", "Work")]);
        let private = Private::new(home.path()).unwrap();
        let found = read(&all[0], private.path(), ALL, "");
        assert_eq!(found.problems, Vec::<String>::new());
        assert_eq!(found.bookmarks.iter().map(|mark| (mark.url.as_str(), mark.title.as_str())).collect::<Vec<_>>(), [("https://a.test/", "A"), ("https://b.test/", "B")]);
        assert_eq!(found.history.iter().map(|visit| (visit.url.as_str(), visit.visits, visit.last)).collect::<Vec<_>>(), [("https://a.test/", 3, 1_755_526_400)]);
        let logins: Vec<_> = found.logins.iter().map(|l| (l.origin.as_str(), l.username.as_str(), l.password.as_str())).collect();
        assert_eq!(logins, [("https://a.test", "me", "hünter2"), ("https://old.test", "me", "older")]);
        assert_eq!((found.kept_back, found.locked), (1, 1));
        assert_eq!(found.addresses.iter().map(|a| (a.name.as_str(), a.street.as_str(), a.country.as_str())).collect::<Vec<_>>(), [("R3d Wolfie", "1 Den Road", "IE")]);
        assert_eq!(found.cards.iter().map(|c| (c.name.as_str(), c.number.as_str(), c.month, c.year)).collect::<Vec<_>>(), [("Ours", "4111111111111111", 4, 2030)]);
        assert_eq!(found.cards_left, 2, "what Chrome keeps for itself, and what does not open, stay there");
        let other = read(&all[1], private.path(), ALL, "");
        assert!(other.addresses.is_empty() && other.cards.is_empty() && other.logins.len() == 2, "a profile without them still gives its passwords");
        let copies = private.path().to_path_buf();
        drop(private);
        assert!(!copies.exists(), "no copy is left");
    }

    /// With the library of the Firefox that is installed; nothing to test without one.
    #[test]
    fn reads_a_firefox_profile() {
        if firefox_folder().is_none() {
            return println!("Firefox is not installed here");
        }
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("Mozilla/Firefox/Profiles/a1b2c3d4.default-release");
        std::fs::create_dir_all(&folder).unwrap();
        let made = firefox::Nss::create(nss().unwrap(), &folder, "primary").unwrap();
        let [username, password] = ["me", "hünter2"].map(|text| made.encrypt(text).unwrap());
        drop(made);
        let logins = serde_json::json!({ "logins": [{ "hostname": "https://a.test", "encryptedUsername": username, "encryptedPassword": password }] });
        std::fs::write(folder.join("logins.json"), logins.to_string()).unwrap();

        let all = profiles(&[home.path().into()]);
        assert_eq!((all.len(), all[0].browser, all[0].name.as_str()), (1, "Firefox", ""));
        let private = Private::new(home.path()).unwrap();
        assert_eq!(read(&all[0], private.path(), ALL, "wrong").problems, ["Passwords: Firefox's primary password is missing or wrong"]);
        drop(private);
        let private = Private::new(home.path()).unwrap();
        let found = read(&all[0], private.path(), ALL, "primary");
        assert_eq!((found.logins[0].username.as_str(), found.logins[0].password.as_str(), found.locked), ("me", "hünter2", 0));
        // As Firefox 162 keeps them, in a profile that it wrote itself.
        let folder = home.path().join("Mozilla/Firefox/Profiles/b2.new");
        std::fs::create_dir_all(&folder).unwrap();
        firefox::sample_profile(&folder).unwrap();
        let all = profiles(&[home.path().into()]);
        assert_eq!(all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["default-release", "new"]);
        drop(private);
        let private = Private::new(home.path()).unwrap();
        let found = read(&all[1], private.path(), ALL, "");
        let mut logins: Vec<_> = found.logins.iter().map(|l| (l.origin.as_str(), l.username.as_str(), l.password.as_str())).collect();
        logins.sort();
        assert_eq!(logins, [("http://one.test:18080", "from-firefox", "Füchse&2026"), ("https://forum.example", "red@example.com", "a,b\"c d")]);
        println!("reads_a_firefox_profile passed with {}", firefox_folder().unwrap().display());
    }
}
