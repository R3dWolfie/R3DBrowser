//! Logins, in `passwords.db` in the profile. Sites and usernames are kept as they are; each password
//! is locked by Windows (DPAPI) for this user of this computer, together with the site and the name
//! it belongs to: a password moved to another site's row does not open.
use anyhow::{Context, Result, ensure};
pub use r3dbrowser_core::logins::{Check, Entry, Login, fills_unasked, from_csv, generate, origin, site, to_csv, weakness};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LocalFree};
use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

pub struct Vault(Connection);

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr().cast_mut() }
}

/// Copies what Windows made, and gives it back.
fn taken(made: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    // SAFETY: Windows filled this in and leaves it to the caller to free.
    unsafe {
        let bytes = if made.pbData.is_null() { vec![] } else { std::slice::from_raw_parts(made.pbData, made.cbData as usize).to_vec() };
        LocalFree(made.pbData.cast());
        bytes
    }
}

/// Locks something for this user. It opens only with the same `with`.
pub fn lock(plain: &[u8], with: &[u8]) -> Result<Vec<u8>> {
    let mut made = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    // SAFETY: all blobs outlive the call.
    let done = unsafe { CryptProtectData(&blob(plain), null(), &blob(with), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut made) };
    ensure!(done != 0, "Windows could not lock a secret: {}", std::io::Error::last_os_error());
    Ok(taken(made))
}

/// `None` if it was locked by someone else, on another computer, or with something else.
pub fn unlock(locked: &[u8], with: &[u8]) -> Option<Vec<u8>> {
    let mut made = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    // SAFETY: as above.
    let done = unsafe { CryptUnprotectData(&blob(locked), null_mut(), &blob(with), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut made) };
    (done != 0).then(|| taken(made))
}

/// What a login's password is locked with. No origin or name has a zero byte in it.
fn belongs(origin: &str, username: &str) -> Vec<u8> {
    format!("R3DBrowser login\0{origin}\0{username}").into_bytes()
}

impl Vault {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        // Deleted passwords are overwritten, not only forgotten.
        db.execute_batch(
            "PRAGMA secure_delete=ON;
             CREATE TABLE IF NOT EXISTS logins(origin TEXT NOT NULL, username TEXT NOT NULL, password BLOB NOT NULL, PRIMARY KEY(origin, username)) WITHOUT ROWID;",
        )?;
        db.execute_batch(crate::wallet::TABLE)?;
        Ok(Self(db))
    }

    /// For what else is kept in this file: cards and addresses (wallet.rs).
    pub fn db(&self) -> &Connection {
        &self.0
    }

    /// Keeps a login, in place of the one with the same name there.
    pub fn save(&self, login: &Login) -> Result<()> {
        let locked = lock(login.password.as_bytes(), &belongs(&login.origin, &login.username))?;
        self.0.execute("INSERT OR REPLACE INTO logins VALUES(?1, ?2, ?3)", params![login.origin, login.username, locked])?;
        crate::sync::changed();
        Ok(())
    }

    /// Keeps many, or none if something goes wrong. Returns how many were new or had another password.
    pub fn save_all(&self, logins: &[Login]) -> Result<usize> {
        let together = self.0.unchecked_transaction()?;
        let mut changed = 0;
        for login in logins {
            let entry = Entry { origin: login.origin.clone(), username: login.username.clone() };
            if self.secret(&entry)?.as_ref() != Some(&login.password) {
                self.save(login)?;
                changed += 1;
            }
        }
        together.commit()?;
        Ok(changed)
    }

    fn entries(&self, filter: &str, value: &str) -> Result<Vec<Entry>> {
        let mut query = self.0.prepare_cached(&format!("SELECT origin, username FROM logins WHERE {filter}"))?;
        let mut all = query.query_map([value], |row| Ok(Entry { origin: row.get(0)?, username: row.get(1)? }))?.collect::<rusqlite::Result<Vec<_>>>()?;
        all.sort_by_cached_key(|e| (site(&e.origin), e.username.to_lowercase()));
        Ok(all)
    }

    /// Every login, sorted by site, without a single password.
    pub fn list(&self) -> Result<Vec<Entry>> {
        self.entries("?1=''", "")
    }

    /// Those of one site.
    pub fn at(&self, origin: &str) -> Result<Vec<Entry>> {
        self.entries("origin=?1", origin)
    }

    /// The password of one login. `None` if there is no such login, or Windows does not open it:
    /// after someone else has reset the password of the Windows account, say.
    pub fn secret(&self, entry: &Entry) -> Result<Option<String>> {
        let mut query = self.0.prepare_cached("SELECT password FROM logins WHERE origin=?1 AND username=?2")?;
        let locked: Option<Vec<u8>> = query.query_row([&entry.origin, &entry.username], |row| row.get(0)).optional()?;
        Ok(locked.and_then(|locked| unlock(&locked, &belongs(&entry.origin, &entry.username))).and_then(|p| String::from_utf8(p).ok()))
    }

    pub fn delete(&self, entry: &Entry) -> Result<()> {
        self.0.execute("DELETE FROM logins WHERE origin=?1 AND username=?2", [&entry.origin, &entry.username])?;
        crate::sync::changed();
        Ok(())
    }

    /// Every login with its password, for a file the user asked for and for sync. Then those that
    /// Windows does not open any more.
    pub fn all(&self) -> Result<(Vec<Login>, Vec<Entry>)> {
        let (mut open, mut locked) = (Vec::new(), Vec::new());
        for entry in self.list()? {
            match self.secret(&entry)? {
                Some(password) => open.push(Login { origin: entry.origin, username: entry.username, password }),
                None => locked.push(entry),
            }
        }
        Ok((open, locked))
    }

    /// Keeps each login with this password, or deletes it. All of them, or none if something goes wrong.
    pub fn change(&self, changes: Vec<(Entry, Option<String>)>) -> Result<()> {
        let together = self.0.unchecked_transaction()?;
        for (entry, password) in changes {
            match password {
                Some(password) => self.save(&Login { origin: entry.origin, username: entry.username, password })?,
                None => self.delete(&entry)?,
            }
        }
        Ok(together.commit()?)
    }
}

/// Puts a password on the clipboard without Windows keeping it in its history (Win+V) or sending it
/// to other computers, and takes it off again after 30 seconds unless something else was copied.
pub fn copy_secret(window: HWND, secret: &str) -> bool {
    fn put(format: u32, bytes: &[u8]) -> bool {
        // SAFETY: the clipboard is open, and takes over the memory if it accepts it.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if memory.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory).cast(), bytes.len());
            GlobalUnlock(memory);
            let taken = !SetClipboardData(format, memory).is_null();
            if !taken {
                GlobalFree(memory);
            }
            taken
        }
    }
    const CF_UNICODETEXT: u32 = 13;
    // Names Microsoft gives for this, each with the number 0 for "no".
    const KEEP_OUT: [&str; 3] = ["ExcludeClipboardContentFromMonitorProcessing", "CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"];
    // SAFETY: the clipboard is closed again before this returns, whatever happens in between.
    let copied = unsafe {
        if OpenClipboard(window) == 0 {
            return false;
        }
        EmptyClipboard();
        for name in KEEP_OUT {
            let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
            put(RegisterClipboardFormatW(name.as_ptr()), &0u32.to_ne_bytes());
        }
        let text: Vec<u8> = secret.encode_utf16().chain([0]).flat_map(u16::to_ne_bytes).collect();
        let copied = put(CF_UNICODETEXT, &text);
        CloseClipboard();
        copied
    };
    // SAFETY: a number that goes up whenever something is copied.
    let since = unsafe { GetClipboardSequenceNumber() };
    let window = window.addr();
    gtk::glib::timeout_add_seconds_local_once(30, move || {
        // SAFETY: as above. Windows refuses a window that is gone, and then nothing happens.
        unsafe {
            if GetClipboardSequenceNumber() == since && OpenClipboard(std::ptr::with_exposed_provenance_mut(window)) != 0 {
                EmptyClipboard();
                CloseClipboard();
            }
        }
    });
    copied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(origin: &str, username: &str, password: &str) -> Login {
        Login { origin: origin.into(), username: username.into(), password: password.into() }
    }

    fn entry(origin: &str, username: &str) -> Entry {
        Entry { origin: origin.into(), username: username.into() }
    }

    #[test]
    fn logins_are_kept_locked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords.db");
        let vault = Vault::open(&path).unwrap();
        assert!(vault.list().unwrap().is_empty());
        for l in [login("https://b.test", "zed", "one"), login("https://b.test", "amy", "zwei-hünter2"), login("https://www.a.test", "", "three")] {
            vault.save(&l).unwrap();
        }
        assert_eq!(vault.list().unwrap(), [entry("https://www.a.test", ""), entry("https://b.test", "amy"), entry("https://b.test", "zed")]);
        assert_eq!(vault.at("https://b.test").unwrap().len(), 2);
        assert!(vault.at("https://c.test").unwrap().is_empty());
        assert_eq!(vault.secret(&entry("https://b.test", "amy")).unwrap().as_deref(), Some("zwei-hünter2"));

        // Saving again replaces.
        vault.save(&login("https://b.test", "amy", "changed")).unwrap();
        assert_eq!(vault.list().unwrap().len(), 3);
        drop(vault);
        // Another start reads them, and the file does not give them away.
        let bytes = std::fs::read(&path).unwrap();
        for secret in ["one", "changed", "three", "hünter2"] {
            assert!(!bytes.windows(secret.len()).any(|part| part == secret.as_bytes()), "{secret} is in the file");
        }
        let vault = Vault::open(&path).unwrap();
        assert_eq!(vault.secret(&entry("https://b.test", "amy")).unwrap().as_deref(), Some("changed"));

        // A password moved to another site's row does not open.
        vault.0.execute("UPDATE logins SET origin='https://evil.test' WHERE username='amy'", []).unwrap();
        assert_eq!(vault.secret(&entry("https://evil.test", "amy")).unwrap(), None);
        let (open, locked) = vault.all().unwrap();
        assert_eq!((open.len(), &locked[..]), (2, &[entry("https://evil.test", "amy")][..]), "one that does not open is told apart from one that is gone");

        vault.delete(&entry("https://b.test", "zed")).unwrap();
        assert_eq!(vault.secret(&entry("https://b.test", "zed")).unwrap(), None);
    }

    #[test]
    fn many_are_kept_at_once_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open(&dir.path().join("passwords.db")).unwrap();
        let many: Vec<Login> = (0..500).map(|n| login(&format!("https://site{n}.test"), "me", &format!("secret {n}"))).collect();
        let begun = std::time::Instant::now();
        assert_eq!(vault.save_all(&many).unwrap(), 500);
        println!("500 logins kept in {:?}", begun.elapsed());
        assert_eq!(vault.save_all(&many).unwrap(), 0, "nothing new the second time");
        assert_eq!(vault.save_all(&[login("https://site7.test", "me", "another")]).unwrap(), 1);
        assert_eq!(vault.all().unwrap().0.len(), 500);
        // As sync does it: one changed, one gone, one new and without a password.
        let change = |n: usize, password: Option<&str>| (entry(&format!("https://site{n}.test"), "me"), password.map(String::from));
        vault.change(vec![change(1, Some("changed")), change(2, None), change(500, Some(""))]).unwrap();
        let (open, locked) = vault.all().unwrap();
        assert_eq!((open.len(), locked.len()), (500, 0));
        let secret = |n: usize| vault.secret(&entry(&format!("https://site{n}.test"), "me")).unwrap();
        assert_eq!((secret(1).as_deref(), secret(2), secret(500).as_deref()), (Some("changed"), None, Some("")));
    }
}
