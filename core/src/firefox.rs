//! Logins from a Firefox profile. Mozilla's own library, NSS, unlocks them: the system's on Linux,
//! the one that comes with Firefox on Windows. It is loaded only while importing.
//!
//! Firefox has kept them in two ways. Older versions in `logins.json`, each name and password sealed
//! by NSS itself. Newer ones (seen in 162) in the database `logins.db`, each login in a package of its own (JWE, "dir" with
//! A256GCM), whose key is in NSS's key database. A profile can have both.
use crate::logins::{Login, origin};
use aes_gcm::{Aes256Gcm, KeyInit, aead::{Aead, Payload}};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use serde_json::Value;
use std::ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::path::Path;
use std::ptr::null_mut;

#[repr(C)]
struct SecItem {
    kind: c_uint,
    data: *mut u8,
    len: c_uint,
}

/// NSS with one key database open. It is global to the process: one of these at a time.
pub struct Nss(libloading::Library);

impl Nss {
    // The signatures here are those of NSS's public headers (nss.h, pk11pub.h, pk11sdr.h).
    fn start(library: libloading::Library, function: &[u8], dir: &Path) -> Result<Self> {
        // It wants slashes on Windows too.
        let config = CString::new(format!("sql:{}", dir.display()).replace('\\', "/"))?;
        // SAFETY: both functions have this signature, and `config` outlives the call.
        unsafe {
            let init: libloading::Symbol<unsafe extern "C" fn(*const c_char) -> c_int> = library.get(function)?;
            ensure!(init(config.as_ptr()) == 0, "cannot open Firefox's key database");
        }
        Ok(Self(library)) // Shuts NSS down on drop from here on.
    }

    /// Runs `act` with the place the key is in.
    fn with_key<T>(&self, act: impl FnOnce(*mut c_void) -> Result<T>) -> Result<T> {
        // SAFETY: NSS is started; the slot is given back after its last use.
        unsafe {
            let slot: libloading::Symbol<unsafe extern "C" fn() -> *mut c_void> = self.0.get(b"PK11_GetInternalKeySlot")?;
            let free: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> = self.0.get(b"PK11_FreeSlot")?;
            let slot = slot();
            ensure!(!slot.is_null(), "Firefox's key database has no keys");
            let done = act(slot);
            free(slot);
            done
        }
    }

    /// Opens the `key4.db` in a folder, which is best a copy: Firefox may have its own open.
    pub fn open(library: libloading::Library, dir: &Path, primary_password: &str) -> Result<Self> {
        let nss = Self::start(library, b"NSS_Init", dir)?;
        let password = CString::new(primary_password)?;
        nss.with_key(|slot| {
            // SAFETY: as above.
            let check: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int> = unsafe { nss.0.get(b"PK11_CheckUserPassword")? };
            if unsafe { check(slot, password.as_ptr()) } != 0 {
                bail!("Firefox's primary password is missing or wrong");
            }
            Ok(())
        })?;
        Ok(nss)
    }

    /// Makes a new key database, as Firefox does for a new profile. For tests.
    pub fn create(library: libloading::Library, dir: &Path, primary_password: &str) -> Result<Self> {
        type InitPin = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
        let nss = Self::start(library, b"NSS_InitReadWrite", dir)?;
        let password = CString::new(primary_password)?;
        nss.with_key(|slot| {
            // SAFETY: as above.
            let set: libloading::Symbol<InitPin> = unsafe { nss.0.get(b"PK11_InitPin")? };
            ensure!(unsafe { set(slot, null_mut(), password.as_ptr()) } == 0, "cannot set the primary password");
            Ok(())
        })?;
        Ok(nss)
    }

    /// What NSS wrote into an item, which is freed.
    fn take(&self, mut item: SecItem) -> Option<Vec<u8>> {
        // SAFETY: NSS allocated the data, which is copied and then freed.
        unsafe {
            let free: libloading::Symbol<unsafe extern "C" fn(*mut SecItem, c_int)> = self.0.get(b"SECITEM_ZfreeItem").ok()?;
            let bytes = if item.data.is_null() { vec![] } else { std::slice::from_raw_parts(item.data, item.len as usize).to_vec() };
            free(&mut item, 0);
            Some(bytes)
        }
    }

    pub fn decrypt(&self, base64: &str) -> Option<String> {
        type Decrypt = unsafe extern "C" fn(*mut SecItem, *mut SecItem, *mut c_void) -> c_int;
        let mut bytes = glib::base64_decode(base64);
        let mut input = SecItem { kind: 0, data: bytes.as_mut_ptr(), len: bytes.len() as c_uint };
        let mut output = SecItem { kind: 0, data: null_mut(), len: 0 };
        // SAFETY: `input` outlives the call.
        let done = unsafe { self.0.get::<Decrypt>(b"PK11SDR_Decrypt").ok()?(&mut input, &mut output, null_mut()) };
        String::from_utf8((done == 0).then(|| self.take(output)).flatten()?).ok()
    }

    /// The key that `logins.db` is locked with, if there is one. NSS gives no key out, only one
    /// wrapped in another: so it is wrapped in one made for this, and unwrapped again. Firefox
    /// does the same (`extract_aes256_key_value` in application-services).
    fn logins_key(&self) -> Option<Vec<u8>> {
        type Key = *mut c_void;
        const KEY_GEN: c_ulong = 0x1080; // CKM_AES_KEY_GEN
        const WRAP: c_ulong = 0x210b; // CKM_AES_KEY_WRAP_KWP
        const GCM: c_ulong = 0x1087; // CKM_AES_GCM
        const FOR_BOTH: c_ulong = 0x105; // CKA_ENCRYPT | CKA_DECRYPT
        // SAFETY: the signatures are NSS's, every pointer passed is alive, and keys are freed once.
        self.with_key(|slot| unsafe {
            let find = self.0.get::<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> Key>(b"PK11_ListFixedKeysInSlot")?;
            let make = self.0.get::<unsafe extern "C" fn(*mut c_void, c_ulong, *mut SecItem, c_int, *mut c_void) -> Key>(b"PK11_KeyGen")?;
            let wrap = self.0.get::<unsafe extern "C" fn(c_ulong, *mut SecItem, Key, Key, *mut SecItem) -> c_int>(b"PK11_WrapSymKey")?;
            let unwrap = self.0.get::<unsafe extern "C" fn(Key, c_ulong, *mut SecItem, *mut SecItem, c_ulong, c_ulong, c_int) -> Key>(b"PK11_UnwrapSymKey")?;
            let extract = self.0.get::<unsafe extern "C" fn(Key) -> c_int>(b"PK11_ExtractKeyValue")?;
            let data = self.0.get::<unsafe extern "C" fn(Key) -> *const SecItem>(b"PK11_GetKeyData")?;
            let free = self.0.get::<unsafe extern "C" fn(Key)>(b"PK11_FreeSymKey")?;
            let key = find(slot, c"as-logins-key".as_ptr(), null_mut());
            ensure!(!key.is_null(), "no such key");
            let around = make(slot, KEY_GEN, null_mut(), 16, null_mut());
            let mut bytes = [0u8; 40]; // The key and what wrapping adds.
            let mut wrapped = SecItem { kind: 0, data: bytes.as_mut_ptr(), len: bytes.len() as c_uint };
            let copy = if !around.is_null() && wrap(WRAP, null_mut(), around, key, &mut wrapped) == 0 {
                unwrap(around, WRAP, null_mut(), &mut wrapped, GCM, FOR_BOTH, 32)
            } else {
                null_mut()
            };
            let mut plain = Vec::new();
            if !copy.is_null() && extract(copy) == 0 {
                let item = &*data(copy);
                plain = std::slice::from_raw_parts(item.data, item.len as usize).to_vec();
            }
            for key in [key, around, copy].into_iter().filter(|key| !key.is_null()) {
                free(key);
            }
            ensure!(plain.len() == 32, "the key is of another kind");
            Ok(plain)
        }).ok()
    }

    /// The other way round, as Firefox does it since 2025, or before. For tests.
    pub fn encrypt(&self, text: &str) -> Option<String> {
        type With = unsafe extern "C" fn(*mut c_void, *mut SecItem, c_ulong, *mut SecItem, *mut SecItem, *mut c_void) -> c_int;
        type Encrypt = unsafe extern "C" fn(*mut SecItem, *mut SecItem, *mut SecItem, *mut c_void) -> c_int;
        const CKM_AES_CBC: c_ulong = 0x1082;
        let mut bytes = text.as_bytes().to_vec();
        let mut key = SecItem { kind: 0, data: null_mut(), len: 0 };
        let mut input = SecItem { kind: 0, data: bytes.as_mut_ptr(), len: bytes.len() as c_uint };
        let mut output = SecItem { kind: 0, data: null_mut(), len: 0 };
        // SAFETY: as above.
        let done = unsafe {
            if let Ok(encrypt) = self.0.get::<With>(b"PK11SDR_EncryptWithMechanism") {
                self.with_key(|slot| Ok(encrypt(slot, &mut key, CKM_AES_CBC, &mut input, &mut output, null_mut()))).ok()?
            } else {
                self.0.get::<Encrypt>(b"PK11SDR_Encrypt").ok()?(&mut key, &mut input, &mut output, null_mut())
            }
        };
        (done == 0).then(|| self.take(output)).flatten().map(|bytes| glib::base64_encode(&bytes).into())
    }
}

impl Drop for Nss {
    fn drop(&mut self) {
        // SAFETY: NSS was started, and no object of it outlives this value.
        unsafe {
            if let Ok(shutdown) = self.0.get::<unsafe extern "C" fn() -> c_int>(b"NSS_Shutdown") {
                shutdown();
            }
        }
    }
}

/// Opens a package from `logins.db`: five parts in base64 with dots between them, the second empty.
fn open_package(key: &[u8], package: &str) -> Option<Value> {
    let [header, "", nonce, sealed, tag] = package.split('.').collect::<Vec<_>>()[..] else { return None };
    let bytes = |part: &str| glib::base64_decode(&format!("{part}{}", &"==="[..(4 - part.len() % 4) % 4]).replace('-', "+").replace('_', "/"));
    let sealed = [bytes(sealed), bytes(tag)].concat();
    let nonce = bytes(nonce);
    // The header is not secret, but sealed along.
    let payload = Payload { msg: &sealed, aad: header.as_bytes() };
    let plain = Aes256Gcm::new_from_slice(key).ok()?.decrypt(nonce.as_slice().try_into().ok()?, payload).ok()?;
    serde_json::from_slice(&plain).ok()
}

/// What `logins.db` holds: the origins, and a package for each. Those that came by Firefox's sync
/// and were not changed here are in a table of their own.
fn packages(db: &Path) -> Result<Vec<(String, String)>> {
    let db = Connection::open(db)?;
    let mut query = db.prepare(
        "SELECT origin, secFields FROM loginsL WHERE is_deleted=0 AND secFields IS NOT NULL
         UNION ALL SELECT origin, secFields FROM loginsM WHERE is_overridden IS NOT 1 AND secFields IS NOT NULL",
    )?;
    Ok(query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

/// Whether a folder is a Firefox profile with saved logins.
pub fn has_logins(profile: &Path) -> bool {
    ["logins.json", "logins.db"].iter().any(|file| profile.join(file).is_file())
}

/// The logins of a profile, and how many could not be decrypted. `private` is an empty folder that
/// nobody else can read, for copies. `nss` finds the library, if there are logins at all.
pub fn logins(profile: &Path, private: &Path, primary_password: &str, nss: impl FnOnce() -> Result<libloading::Library>) -> Result<(Vec<Login>, usize)> {
    if !has_logins(profile) {
        return Ok((vec![], 0));
    }
    for file in ["key4.db", "cert9.db", "logins.db", "logins.db-wal"] {
        if profile.join(file).exists() {
            std::fs::copy(profile.join(file), private.join(file)).with_context(|| format!("cannot read Firefox's {file}"))?;
        }
    }
    let old = profile.join("logins.json");
    let old: Value = if old.exists() { serde_json::from_slice(&std::fs::read(old)?)? } else { Value::Null };
    let new = private.join("logins.db");
    let new = if new.exists() { packages(&new).context("cannot read Firefox's logins.db")? } else { vec![] };
    if new.is_empty() && old["logins"].as_array().is_none_or(|all| all.is_empty()) {
        return Ok((vec![], 0));
    }

    let nss = Nss::open(nss()?, private, primary_password)?;
    let (mut logins, mut locked) = (Vec::<Login>::new(), 0);
    let key = if new.is_empty() { None } else { nss.logins_key() };
    for (place, package) in new {
        let Some(origin) = origin(&place) else { continue };
        let fields = key.as_ref().and_then(|key| open_package(key, &package)).unwrap_or_default();
        match (fields["u"].as_str(), fields["p"].as_str()) {
            (Some(username), Some(password)) => logins.push(Login { origin, username: username.into(), password: password.into() }),
            _ => locked += 1,
        }
    }
    // The database is the newer of the two: what it has is not taken from the old file.
    let newer = logins.len();
    for login in old["logins"].as_array().into_iter().flatten() {
        let Some(origin) = login["hostname"].as_str().and_then(origin) else { continue };
        let field = |name: &str| login[name].as_str().and_then(|v| nss.decrypt(v));
        match (field("encryptedUsername"), field("encryptedPassword")) {
            (Some(username), _) if logins[..newer].iter().any(|l| l.origin == origin && l.username == username) => {}
            (Some(username), Some(password)) => logins.push(Login { origin, username, password }),
            _ => locked += 1,
        }
    }
    Ok((logins, locked))
}

/// A profile that Firefox 162 itself wrote on Windows, with two invented logins. For tests.
pub fn sample_profile(folder: &Path) -> Result<()> {
    use gio::prelude::*;
    let files: [(&str, &[u8]); 3] = [
        ("key4.db", include_bytes!("../testdata/firefox-162-key4.db.gz")),
        ("cert9.db", include_bytes!("../testdata/firefox-162-cert9.db.gz")),
        ("logins.db", include_bytes!("../testdata/firefox-162-logins.db.gz")),
    ];
    for (name, packed) in files {
        let packed = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(packed));
        let plain = gio::ConverterInputStream::new(&packed, &gio::ZlibDecompressor::new(gio::ZlibCompressorFormat::Gzip));
        let file = gio::File::for_path(folder.join(name)).create(gio::FileCreateFlags::NONE, gio::Cancellable::NONE)?;
        file.splice(&plain, gio::OutputStreamSpliceFlags::CLOSE_TARGET, gio::Cancellable::NONE)?;
    }
    Ok(())
}
/// The cookies in a copy of Firefox's `cookies.sqlite`, those that are over left out. Cookies with
/// origin attributes belong to containers, private windows or partitions, and stay there.
pub fn cookies(db: &rusqlite::Connection, now: i64) -> rusqlite::Result<Vec<crate::extensions::Cookie>> {
    use crate::extensions::{Cookie, SameSite};
    let mut query = db.prepare("SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite FROM moz_cookies WHERE originAttributes=''")?;
    let rows = query.query_map([], |r| {
        let expiry = r.get::<_, i64>(4)?;
        Ok(Cookie {
            domain: r.get(0)?,
            name: r.get(1)?,
            value: r.get(2)?,
            path: r.get(3)?,
            // Recent versions of Firefox keep milliseconds instead of seconds.
            expires: Some(if expiry > 100_000_000_000 { expiry / 1000 } else { expiry }),
            secure: r.get(5)?,
            http_only: r.get(6)?,
            same_site: match r.get::<_, i64>(7)? {
                0 => SameSite::None,
                2 => SameSite::Strict,
                _ => SameSite::Lax,
            },
        })
    })?;
    let mut all = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    all.retain(|cookie| cookie.expires.is_some_and(|expires| expires > now));
    Ok(all)
}

/// The cards in Firefox's `autofill-profiles.json`, read as `json`, and how many do not open.
/// `key` is what Firefox locks their numbers with, which the system keeps for it.
pub fn cards(json: &Value, key: &[u8]) -> (Vec<crate::wallet::Card>, usize) {
    use aes_gcm::{Aes128Gcm, KeyInit, aead::Aead};
    let number = |sealed: &str| {
        let sealed = glib::base64_decode(sealed);
        let (nonce, sealed) = sealed.split_at_checked(12)?;
        String::from_utf8(Aes128Gcm::new_from_slice(key).ok()?.decrypt(nonce.try_into().ok()?, sealed).ok()?).ok()
    };
    let (mut cards, mut locked) = (Vec::new(), 0);
    for card in json["creditCards"].as_array().into_iter().flatten() {
        let Some(sealed) = card["cc-number-encrypted"].as_str() else { continue };
        match number(sealed) {
            Some(number) => cards.push(crate::wallet::Card {
                id: String::new(),
                name: card["cc-name"].as_str().unwrap_or_default().into(),
                number,
                month: card["cc-exp-month"].as_u64().unwrap_or_default() as u8,
                year: card["cc-exp-year"].as_u64().unwrap_or_default() as u16,
            }),
            None => locked += 1,
        }
    }
    (cards, locked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_and_cards_of_a_profile() {
        use aes_gcm::{Aes128Gcm, KeyInit, aead::Aead};
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE moz_cookies(host, name, value, path, expiry, isSecure, isHttpOnly, sameSite, originAttributes);
             INSERT INTO moz_cookies VALUES('.a.test', 'sid', 'one', '/', 2000, 1, 1, 2, ''), ('a.test', 'new', 'two', '/x', 3000000000000, 0, 0, 0, ''),
                 ('a.test', 'old', 'x', '/', 500, 0, 0, 1, ''), ('a.test', 'contained', 'x', '/', 2000, 0, 0, 1, '^userContextId=1');",
        )
        .unwrap();
        let found = cookies(&db, 1000).unwrap();
        let told: Vec<_> = found.iter().map(|c| (c.domain.as_str(), c.name.as_str(), c.expires, c.secure, c.same_site == crate::extensions::SameSite::Strict)).collect();
        assert_eq!(told, [(".a.test", "sid", Some(2000), true, true), ("a.test", "new", Some(3000000000), false, false)], "milliseconds are read as such; what is over or of a container stays");

        let key = [9u8; 16];
        let seal = |key: &[u8], number: &str| {
            let sealed = Aes128Gcm::new_from_slice(key).unwrap().encrypt(&[1u8; 12].into(), number.as_bytes()).unwrap();
            glib::base64_encode(&[&[1u8; 12][..], &sealed].concat()).to_string()
        };
        let json = serde_json::json!({ "creditCards": [
            { "cc-name": "R3d", "cc-exp-month": 4, "cc-exp-year": 2030, "cc-number-encrypted": seal(&key, "4111111111111111") },
            { "cc-name": "Other", "cc-number-encrypted": seal(&[1; 16], "5555555555554444") },
            { "guid": "deleted" },
        ] });
        let (found, locked) = cards(&json, &key);
        assert_eq!(found.iter().map(|c| (c.name.as_str(), c.number.as_str(), c.month, c.year)).collect::<Vec<_>>(), [("R3d", "4111111111111111", 4, 2030)]);
        assert_eq!(locked, 1);
    }
}
