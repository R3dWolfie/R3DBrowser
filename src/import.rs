//! Reads bookmarks, history, logins and cookies from other browsers. Source profiles are never
//! written to: each database is copied to a private temporary directory and read there.
use crate::passwords::{Login, origin};
use crate::store::{Bookmark, Visit};
use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use anyhow::{Context, Result, bail, ensure};
use gtk::gio::prelude::*;
use gtk::{gio, glib};
use rusqlite::Connection;
use serde_json::Value;
use sha2::Digest;
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Names under which this browser keeps its encryption key in the keyring.
    Chromium { app: &'static str, label: &'static str },
    Firefox,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub browser: &'static str,
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
}

#[derive(Clone, Copy)]
pub struct Wanted {
    pub bookmarks: bool,
    pub history: bool,
    pub passwords: bool,
    pub cookies: bool,
}

pub struct Cookie {
    /// A leading dot means the cookie also applies to subdomains.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    /// Unix seconds; `None` for session cookies.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    /// 0 = none, 1 = lax, 2 = strict, anything else = unspecified.
    pub same_site: i64,
}

#[derive(Default)]
pub struct Data {
    pub bookmarks: Vec<Bookmark>,
    pub history: Vec<Visit>,
    pub logins: Vec<Login>,
    pub cookies: Vec<Cookie>,
    /// Things that could not be imported, for the user to read.
    pub problems: Vec<String>,
}

const CHROMIUMS: &[(&str, &str, &str, &[&str])] = &[
    ("Brave", "brave", "Brave", &[
        ".config/BraveSoftware/Brave-Browser",
        ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser",
        "snap/brave/current/.config/BraveSoftware/Brave-Browser",
    ]),
    ("Chrome", "chrome", "Chrome", &[
        ".config/google-chrome",
        ".var/app/com.google.Chrome/config/google-chrome",
    ]),
    ("Chromium", "chromium", "Chromium", &[
        ".config/chromium",
        ".var/app/org.chromium.Chromium/config/chromium",
        "snap/chromium/common/chromium",
    ]),
];
const FIREFOXES: &[&str] = &[
    ".mozilla/firefox",
    ".config/mozilla/firefox",
    ".var/app/org.mozilla.firefox/.mozilla/firefox",
    ".var/app/org.mozilla.firefox/config/mozilla/firefox",
    "snap/firefox/common/.mozilla/firefox",
];

pub fn profiles(home: &Path) -> Vec<Profile> {
    let mut found = Vec::new();
    let mut scan = |root: &str, marker: &str, browser, kind| {
        let Ok(entries) = std::fs::read_dir(home.join(root)) else { return };
        let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.join(marker).is_file()).collect();
        paths.sort();
        for path in paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            found.push(Profile { browser, name, path, kind });
        }
    };
    for (browser, app, label, roots) in CHROMIUMS {
        for root in *roots {
            scan(root, "History", browser, Kind::Chromium { app, label });
        }
    }
    for root in FIREFOXES {
        scan(root, "places.sqlite", "Firefox", Kind::Firefox);
    }
    found
}

/// Blocking; run it off the main thread. May make the keyring ask the user for permission.
pub fn read(profile: &Profile, wanted: Wanted, primary_password: &str) -> Data {
    let mut data = Data::default();
    let mut problems = Vec::new();
    let mut note = |what: &str, result: Result<()>| {
        if let Err(e) = result {
            problems.push(format!("{what}: {e:#}"));
        }
    };
    match profile.kind {
        Kind::Chromium { app, label } => {
            let keys = if wanted.passwords || wanted.cookies { chromium_keys(app, label) } else { vec![] };
            if wanted.bookmarks {
                note("Bookmarks", chromium_bookmarks(&profile.path).map(|b| data.bookmarks = b));
            }
            if wanted.history {
                note("History", chromium_history(&profile.path).map(|h| data.history = h));
            }
            if wanted.passwords {
                note("Passwords", chromium_logins(&profile.path, &keys, &mut data.logins));
            }
            if wanted.cookies {
                note("Cookies", chromium_cookies(&profile.path, &keys, &mut data.cookies));
            }
        }
        Kind::Firefox => {
            if wanted.bookmarks {
                note("Bookmarks", firefox_bookmarks(&profile.path).map(|b| data.bookmarks = b));
            }
            if wanted.history {
                note("History", firefox_history(&profile.path).map(|h| data.history = h));
            }
            if wanted.passwords {
                note("Passwords", firefox_logins(&profile.path, primary_password, &mut data.logins));
            }
            if wanted.cookies {
                note("Cookies", firefox_cookies(&profile.path).map(|c| data.cookies = c));
            }
        }
    }
    data.problems = problems;
    data
}

/// A private copy of a database that another browser may have open.
struct Snapshot {
    db: Connection,
    _dir: tempfile::TempDir,
}

/// Removed on drop. The copies in it may be readable by all, as the originals sometimes are behind
/// a private folder, so this one has to be private too.
fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700)).tempdir()
}

fn snapshot(path: &Path) -> Result<Snapshot> {
    let dir = private_tempdir()?;
    let copy = dir.path().join("db");
    std::fs::copy(path, &copy).with_context(|| format!("cannot read {}", path.display()))?;
    let wal = PathBuf::from(format!("{}-wal", path.display()));
    if wal.exists() {
        std::fs::copy(wal, dir.path().join("db-wal"))?;
    }
    Ok(Snapshot { db: Connection::open(copy)?, _dir: dir })
}

fn rows<T>(db: &Connection, sql: &str, f: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
    Ok(db.prepare(sql)?.query_map([], f)?.collect::<rusqlite::Result<_>>()?)
}

fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

// ---- Chromium family ----

/// Chromium times are microseconds since 1601-01-01.
fn chromium_time(t: i64) -> i64 {
    t / 1_000_000 - 11_644_473_600
}

fn chromium_bookmarks(profile: &Path) -> Result<Vec<Bookmark>> {
    fn walk(node: &Value, out: &mut Vec<Bookmark>) {
        if let Some(url) = node["url"].as_str().filter(|u| is_web(u)) {
            out.push(Bookmark { url: url.into(), title: node["name"].as_str().unwrap_or(url).into() });
        }
        for child in node["children"].as_array().into_iter().flatten() {
            walk(child, out);
        }
    }
    let path = profile.join("Bookmarks");
    let mut out = Vec::new();
    if path.exists() {
        let json: Value = serde_json::from_slice(&std::fs::read(path)?)?;
        for root in json["roots"].as_object().into_iter().flat_map(|r| r.values()) {
            walk(root, &mut out);
        }
    }
    Ok(out)
}

fn chromium_history(profile: &Path) -> Result<Vec<Visit>> {
    let s = snapshot(&profile.join("History"))?;
    let all = rows(&s.db, "SELECT url, title, visit_count, last_visit_time FROM urls WHERE hidden=0", |r| {
        Ok(Visit { url: r.get(0)?, title: r.get(1)?, visits: r.get(2)?, last: chromium_time(r.get(3)?) })
    })?;
    Ok(all.into_iter().filter(|v| is_web(&v.url)).collect())
}

fn chromium_logins(profile: &Path, keys: &[[u8; 16]], out: &mut Vec<Login>) -> Result<()> {
    let path = profile.join("Login Data");
    if !path.exists() {
        return Ok(());
    }
    let s = snapshot(&path)?;
    let all = rows(
        &s.db,
        "SELECT origin_url, username_value, password_value FROM logins WHERE blacklisted_by_user=0",
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?)),
    )?;
    let mut locked = 0;
    for (url, username, secret) in all {
        let Some(origin) = origin(&url) else { continue };
        match decrypt(&secret, keys).and_then(|p| String::from_utf8(p).ok()) {
            Some(password) if password.is_empty() => {}
            Some(password) => out.push(Login { origin, username, password }),
            None => locked += 1,
        }
    }
    ensure!(locked == 0, "{locked} could not be decrypted");
    Ok(())
}

fn chromium_cookies(profile: &Path, keys: &[[u8; 16]], out: &mut Vec<Cookie>) -> Result<()> {
    let Some(path) = ["Network/Cookies", "Cookies"].iter().map(|p| profile.join(p)).find(|p| p.exists()) else {
        return Ok(());
    };
    let s = snapshot(&path)?;
    // Partitioned cookies have no equivalent in WebKitGTK's cookie API.
    let all = rows(
        &s.db,
        "SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, samesite
         FROM cookies WHERE top_frame_site_key=''",
        |r| {
            let expires = r.get::<_, i64>(5)?;
            let cookie = Cookie {
                domain: r.get(0)?,
                name: r.get(1)?,
                value: r.get(2)?,
                path: r.get(4)?,
                expires: (expires != 0).then(|| chromium_time(expires)),
                secure: r.get(6)?,
                http_only: r.get(7)?,
                same_site: r.get(8)?,
            };
            Ok((cookie, r.get::<_, Vec<u8>>(3)?))
        },
    )?;
    let mut locked = 0;
    for (mut cookie, secret) in all {
        if !secret.is_empty() {
            let Some(mut plain) = decrypt(&secret, keys) else {
                locked += 1;
                continue;
            };
            // Newer databases prefix the value with a hash of the domain it belongs to.
            if plain.starts_with(&sha2::Sha256::digest(&cookie.domain)) {
                plain.drain(..32);
            }
            let Ok(value) = String::from_utf8(plain) else {
                locked += 1;
                continue;
            };
            cookie.value = value;
        }
        out.push(cookie);
    }
    ensure!(locked == 0, "{locked} could not be decrypted");
    Ok(())
}

fn derive_key(password: &[u8]) -> [u8; 16] {
    let mut key = [0; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", 1, &mut key);
    key
}

/// "v10" values use a key built into Chromium, "v11" values use one from the keyring.
fn decrypt(secret: &[u8], keys: &[[u8; 16]]) -> Option<Vec<u8>> {
    if secret.is_empty() {
        return Some(vec![]);
    }
    let fixed = [derive_key(b"peanuts")];
    let (keys, body) = match secret.split_at_checked(3)? {
        (b"v10", body) => (&fixed[..], body),
        (b"v11", body) => (keys, body),
        _ => return None,
    };
    keys.iter().find_map(|key| {
        cbc::Decryptor::<aes::Aes128>::new(key.into(), &[b' '; 16].into())
            .decrypt_padded_vec::<Pkcs7>(body)
            .ok()
    })
}

fn chromium_keys(app: &str, label: &str) -> Vec<[u8; 16]> {
    let schema = libsecret::Schema::new(
        "chrome_libsecret_os_crypt_password_v2",
        libsecret::SchemaFlags::DONT_MATCH_NAME,
        HashMap::from([("application", libsecret::SchemaAttributeType::String)]),
    );
    let from_secret_service =
        libsecret::password_lookup_sync(Some(&schema), HashMap::from([("application", app)]), gio::Cancellable::NONE)
            .ok()
            .flatten();
    let from_kwallet = kwallet_password(&format!("{label} Keys"), &format!("{label} Safe Storage"));
    [from_kwallet, from_secret_service.map(Into::into)]
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .map(|p| derive_key(p.as_bytes()))
        .collect()
}

/// On KDE, Chromium browsers keep their key in KWallet itself.
fn kwallet_password(folder: &str, entry: &str) -> Option<String> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    ["6", "5"].iter().find_map(|v| {
        let call = |method: &str, args: glib::Variant| {
            bus.call_sync(
                Some(&format!("org.kde.kwalletd{v}")),
                &format!("/modules/kwalletd{v}"),
                "org.kde.KWallet",
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                i32::MAX, // The wallet may be asking the user for its password.
                gio::Cancellable::NONE,
            )
            .ok()
        };
        let (wallet,) = call("networkWallet", ().to_variant())?.get::<(String,)>()?;
        let (missing,) = call("keyDoesNotExist", (&wallet, folder, entry).to_variant())?.get::<(bool,)>()?;
        if missing {
            return None;
        }
        let (handle,) = call("open", (&wallet, 0i64, "R3DBrowser").to_variant())?.get::<(i32,)>()?;
        if handle < 0 {
            return None;
        }
        let password = call("readPassword", (handle, folder, entry, "R3DBrowser").to_variant());
        call("close", (handle, false, "R3DBrowser").to_variant());
        Some(password?.get::<(String,)>()?.0)
    })
}

// ---- Firefox ----

fn firefox_bookmarks(profile: &Path) -> Result<Vec<Bookmark>> {
    let s = snapshot(&profile.join("places.sqlite"))?;
    let all = rows(
        &s.db,
        "SELECT p.url, coalesce(b.title, p.title, p.url)
         FROM moz_bookmarks b JOIN moz_places p ON p.id=b.fk WHERE b.type=1",
        |r| Ok(Bookmark { url: r.get(0)?, title: r.get(1)? }),
    )?;
    Ok(all.into_iter().filter(|b| is_web(&b.url)).collect())
}

fn firefox_history(profile: &Path) -> Result<Vec<Visit>> {
    let s = snapshot(&profile.join("places.sqlite"))?;
    let all = rows(
        &s.db,
        "SELECT url, coalesce(title, ''), visit_count, coalesce(last_visit_date, 0) / 1000000
         FROM moz_places WHERE hidden=0 AND visit_count>0",
        |r| Ok(Visit { url: r.get(0)?, title: r.get(1)?, visits: r.get(2)?, last: r.get(3)? }),
    )?;
    Ok(all.into_iter().filter(|v| is_web(&v.url)).collect())
}

fn firefox_cookies(profile: &Path) -> Result<Vec<Cookie>> {
    let path = profile.join("cookies.sqlite");
    if !path.exists() {
        return Ok(vec![]);
    }
    let s = snapshot(&path)?;
    // Cookies with origin attributes belong to containers, private windows or partitions.
    rows(
        &s.db,
        "SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite
         FROM moz_cookies WHERE originAttributes=''",
        |r| {
            let expiry = r.get::<_, i64>(4)?;
            Ok(Cookie {
                domain: r.get(0)?,
                name: r.get(1)?,
                value: r.get(2)?,
                path: r.get(3)?,
                // Recent Firefox versions store milliseconds instead of seconds.
                expires: Some(if expiry > 100_000_000_000 { expiry / 1000 } else { expiry }),
                secure: r.get(5)?,
                http_only: r.get(6)?,
                same_site: r.get(7)?,
            })
        },
    )
}

#[repr(C)]
struct SecItem {
    kind: c_uint,
    data: *mut u8,
    len: c_uint,
}

fn firefox_logins(profile: &Path, primary_password: &str, out: &mut Vec<Login>) -> Result<()> {
    let path = profile.join("logins.json");
    if !path.exists() {
        return Ok(());
    }
    let json: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let dir = private_tempdir()?;
    for file in ["key4.db", "cert9.db"] {
        if profile.join(file).exists() {
            std::fs::copy(profile.join(file), dir.path().join(file))?;
        }
    }
    let nss = Nss::open(dir.path(), primary_password)?;
    let mut locked = 0;
    for login in json["logins"].as_array().into_iter().flatten() {
        let Some(origin) = login["hostname"].as_str().and_then(origin) else { continue };
        let field = |name: &str| login[name].as_str().and_then(|v| nss.decrypt(v));
        match (field("encryptedUsername"), field("encryptedPassword")) {
            (Some(username), Some(password)) => out.push(Login { origin, username, password }),
            _ => locked += 1,
        }
    }
    ensure!(locked == 0, "{locked} could not be decrypted");
    Ok(())
}

/// Mozilla's own crypto library, loaded only while importing.
struct Nss(libloading::Library);

impl Nss {
    fn open(dir: &Path, primary_password: &str) -> Result<Self> {
        // SAFETY: signatures below match NSS's public headers (nss.h, pk11pub.h, pk11sdr.h).
        unsafe {
            let lib = libloading::Library::new("libnss3.so").context("the NSS library is not installed")?;
            let config = CString::new(format!("sql:{}", dir.display()))?;
            let init: libloading::Symbol<unsafe extern "C" fn(*const c_char) -> c_int> = lib.get(b"NSS_Init")?;
            ensure!(init(config.as_ptr()) == 0, "cannot open Firefox's key database");
            let nss = Self(lib); // Shuts NSS down on drop from here on.

            let slot_fn: libloading::Symbol<unsafe extern "C" fn() -> *mut c_void> =
                nss.0.get(b"PK11_GetInternalKeySlot")?;
            let check: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int> =
                nss.0.get(b"PK11_CheckUserPassword")?;
            let free: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> = nss.0.get(b"PK11_FreeSlot")?;
            let slot = slot_fn();
            ensure!(!slot.is_null(), "Firefox's key database has no keys");
            let password = CString::new(primary_password)?;
            let accepted = check(slot, password.as_ptr()) == 0;
            free(slot);
            if !accepted {
                bail!("Firefox's primary password is missing or wrong");
            }
            Ok(nss)
        }
    }

    fn decrypt(&self, base64: &str) -> Option<String> {
        let mut bytes = glib::base64_decode(base64);
        let mut input = SecItem { kind: 0, data: bytes.as_mut_ptr(), len: bytes.len() as c_uint };
        let mut output = SecItem { kind: 0, data: null_mut(), len: 0 };
        // SAFETY: `input` outlives the call; NSS allocates `output`, which is copied, then freed.
        unsafe {
            let decrypt: libloading::Symbol<unsafe extern "C" fn(*mut SecItem, *mut SecItem, *mut c_void) -> c_int> =
                self.0.get(b"PK11SDR_Decrypt").ok()?;
            let free: libloading::Symbol<unsafe extern "C" fn(*mut SecItem, c_int)> =
                self.0.get(b"SECITEM_ZfreeItem").ok()?;
            if decrypt(&mut input, &mut output, null_mut()) != 0 {
                return None;
            }
            let plain = if output.data.is_null() {
                vec![]
            } else {
                std::slice::from_raw_parts(output.data, output.len as usize).to_vec()
            };
            free(&mut output, 0);
            String::from_utf8(plain).ok()
        }
    }
}

impl Drop for Nss {
    fn drop(&mut self) {
        // SAFETY: NSS_Init succeeded, and no NSS object outlives this value.
        unsafe {
            if let Ok(shutdown) = self.0.get::<unsafe extern "C" fn() -> c_int>(b"NSS_Shutdown") {
                shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockModeEncrypt;

    const ALL: Wanted = Wanted { bookmarks: true, history: true, passwords: true, cookies: true };

    fn encrypt(prefix: &[u8], key: [u8; 16], plain: &[u8]) -> Vec<u8> {
        let body = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &[b' '; 16].into())
            .encrypt_padded_vec::<Pkcs7>(plain);
        [prefix, &body].concat()
    }

    #[test]
    fn copies_are_private_and_removed() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let source = home.path().join("cookies.sqlite");
        Connection::open(&source).unwrap().execute_batch("CREATE TABLE t(a)").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644)).unwrap();
        let copy = snapshot(&source).unwrap();
        let dir = copy._dir.path().to_path_buf();
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        drop(copy);
        assert!(!dir.exists());
    }

    #[test]
    fn finds_profiles_in_native_and_flatpak_locations() {
        let home = tempfile::tempdir().unwrap();
        for (dir, marker) in [
            (".config/BraveSoftware/Brave-Browser/Default", "History"),
            (".config/BraveSoftware/Brave-Browser/NativeMessagingHosts", "x.json"),
            (".var/app/com.google.Chrome/config/google-chrome/Profile 1", "History"),
            (".config/mozilla/firefox/abc.default", "places.sqlite"),
        ] {
            std::fs::create_dir_all(home.path().join(dir)).unwrap();
            std::fs::write(home.path().join(dir).join(marker), "").unwrap();
        }
        let found: Vec<_> = profiles(home.path()).into_iter().map(|p| (p.browser, p.name)).collect();
        assert_eq!(found, [
            ("Brave", "Default".to_string()),
            ("Chrome", "Profile 1".to_string()),
            ("Firefox", "abc.default".to_string()),
        ]);
    }

    #[test]
    fn reads_a_chromium_profile() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(
            p.join("Bookmarks"),
            r#"{"roots":{"bookmark_bar":{"children":[{"name":"Dir","children":[
                {"name":"Rust","url":"https://rust-lang.org/"},{"name":"x","url":"javascript:alert(1)"}]}]}}}"#,
        )
        .unwrap();
        let key = derive_key(b"from-keyring");
        let db = Connection::open(p.join("History")).unwrap();
        db.execute_batch(
            "CREATE TABLE urls(url, title, visit_count, last_visit_time, hidden);
             INSERT INTO urls VALUES('https://a.test/', 'A', 7, 13300000000000000, 0);
             INSERT INTO urls VALUES('chrome://settings/', 'S', 1, 13300000000000000, 0);",
        )
        .unwrap();
        let db = Connection::open(p.join("Login Data")).unwrap();
        db.execute_batch("CREATE TABLE logins(origin_url, username_value, password_value, blacklisted_by_user)").unwrap();
        for (url, secret) in [
            ("https://a.test/login", encrypt(b"v11", key, "pässword".as_bytes())),
            ("https://b.test/", encrypt(b"v10", derive_key(b"peanuts"), b"old")),
            ("https://c.test/", b"v12unknown".to_vec()),
        ] {
            db.execute("INSERT INTO logins VALUES(?1, 'me', ?2, 0)", rusqlite::params![url, secret]).unwrap();
        }
        std::fs::create_dir(p.join("Network")).unwrap();
        let db = Connection::open(p.join("Network/Cookies")).unwrap();
        db.execute_batch(
            "CREATE TABLE cookies(host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT,
             expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER, top_frame_site_key TEXT)",
        )
        .unwrap();
        let mut plain = sha2::Sha256::digest(b".a.test").to_vec();
        plain.extend(b"token");
        db.execute(
            "INSERT INTO cookies VALUES('.a.test', 'sid', '', ?1, '/', 13500000000000000, 1, 1, 1, '')",
            [encrypt(b"v11", key, &plain)],
        )
        .unwrap();

        assert_eq!(chromium_bookmarks(p).unwrap().iter().map(|b| b.url.as_str()).collect::<Vec<_>>(), [
            "https://rust-lang.org/"
        ]);
        let history = chromium_history(p).unwrap();
        assert_eq!((history.len(), history[0].visits, history[0].last), (1, 7, 1_655_526_400));

        let mut logins = Vec::new();
        let err = chromium_logins(p, &[derive_key(b"wrong"), key], &mut logins).unwrap_err();
        assert_eq!(err.to_string(), "1 could not be decrypted");
        let logins: Vec<_> = logins.iter().map(|l| (l.origin.as_str(), l.password.as_str())).collect();
        assert_eq!(logins, [("https://a.test", "pässword"), ("https://b.test", "old")]);

        let mut cookies = Vec::new();
        chromium_cookies(p, &[key], &mut cookies).unwrap();
        assert_eq!((cookies[0].value.as_str(), cookies[0].expires), ("token", Some(1_855_526_400)));
    }

    /// Builds a key database with NSS itself, so the encrypted values are what Firefox would write.
    fn firefox_profile(primary_password: &str) -> tempfile::TempDir {
        type Fn0 = unsafe extern "C" fn() -> *mut c_void;
        type Init = unsafe extern "C" fn(*const c_char) -> c_int;
        type InitPin = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
        type Encrypt = unsafe extern "C" fn(*mut SecItem, *mut SecItem, *mut SecItem, *mut c_void) -> c_int;
        let dir = tempfile::tempdir().unwrap();
        let encrypted: Vec<String> = unsafe {
            let nss = Nss(libloading::Library::new("libnss3.so").unwrap());
            let config = CString::new(format!("sql:{}", dir.path().display())).unwrap();
            assert_eq!(nss.0.get::<Init>(b"NSS_InitReadWrite").unwrap()(config.as_ptr()), 0);
            let slot = nss.0.get::<Fn0>(b"PK11_GetInternalKeySlot").unwrap()();
            let pin = CString::new(primary_password).unwrap();
            assert_eq!(nss.0.get::<InitPin>(b"PK11_InitPin").unwrap()(slot, null_mut(), pin.as_ptr()), 0);
            let encrypt = nss.0.get::<Encrypt>(b"PK11SDR_Encrypt").unwrap();
            let out = ["me", "hünter2"]
                .iter()
                .map(|text| {
                    let mut bytes = text.as_bytes().to_vec();
                    let mut id = SecItem { kind: 0, data: null_mut(), len: 0 };
                    let mut input = SecItem { kind: 0, data: bytes.as_mut_ptr(), len: bytes.len() as c_uint };
                    let mut output = SecItem { kind: 0, data: null_mut(), len: 0 };
                    assert_eq!(encrypt(&mut id, &mut input, &mut output, null_mut()), 0);
                    glib::base64_encode(std::slice::from_raw_parts(output.data, output.len as usize)).into()
                })
                .collect();
            nss.0.get::<unsafe extern "C" fn(*mut c_void)>(b"PK11_FreeSlot").unwrap()(slot);
            out
        };
        let logins = serde_json::json!({"logins": [{
            "hostname": "https://a.test",
            "encryptedUsername": encrypted[0],
            "encryptedPassword": encrypted[1],
        }]});
        std::fs::write(dir.path().join("logins.json"), logins.to_string()).unwrap();
        let db = Connection::open(dir.path().join("places.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE moz_places(id, url, title, visit_count, hidden, last_visit_date);
             CREATE TABLE moz_bookmarks(type, fk, title);
             INSERT INTO moz_places VALUES(1, 'https://a.test/', 'A', 4, 0, 1700000000000000);
             INSERT INTO moz_places VALUES(2, 'place:sort=8', NULL, 0, 0, NULL);
             INSERT INTO moz_bookmarks VALUES(1, 1, 'Mine'), (1, 2, 'Smart'), (2, NULL, 'Folder');",
        )
        .unwrap();
        let db = Connection::open(dir.path().join("cookies.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE moz_cookies(host, name, value, path, expiry, isSecure, isHttpOnly, sameSite, originAttributes);
             INSERT INTO moz_cookies VALUES('a.test', 's', '1', '/', 1900000000, 1, 0, 0, '');
             INSERT INTO moz_cookies VALUES('a.test', 'm', '2', '/', 1900000000000, 1, 0, 0, '');
             INSERT INTO moz_cookies VALUES('a.test', 'c', '3', '/', 1900000000, 1, 0, 0, '^userContextId=1');",
        )
        .unwrap();
        dir
    }

    /// One test, because NSS is global to the process.
    #[test]
    fn reads_a_firefox_profile() {
        let profile = |dir: &tempfile::TempDir| Profile {
            browser: "Firefox",
            name: String::new(),
            path: dir.path().into(),
            kind: Kind::Firefox,
        };
        let dir = firefox_profile("");
        let data = read(&profile(&dir), ALL, "");
        assert_eq!(data.problems, Vec::<String>::new());
        assert_eq!((data.logins[0].username.as_str(), data.logins[0].password.as_str()), ("me", "hünter2"));
        assert_eq!((data.bookmarks.len(), data.bookmarks[0].title.as_str()), (1, "Mine"));
        assert_eq!((data.history.len(), data.history[0].last), (1, 1_700_000_000));
        assert_eq!(data.cookies.iter().map(|c| c.expires).collect::<Vec<_>>(), [Some(1_900_000_000); 2]);

        let dir = firefox_profile("primary");
        let data = read(&profile(&dir), ALL, "nope");
        assert!(data.logins.is_empty());
        assert_eq!(data.problems, ["Passwords: Firefox's primary password is missing or wrong"]);
        assert_eq!(read(&profile(&dir), ALL, "primary").logins[0].password, "hünter2");
    }
}
