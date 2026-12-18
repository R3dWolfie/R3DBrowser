//! The keys of sync and what they seal. docs/SYNC.md, "Keys", says why each exists; this file
//! must do exactly what is written there, or devices stop understanding each other.
use anyhow::{Result, anyhow, ensure};
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

pub type Key = [u8; 32];

/// The least the browser accepts from a server: a hostile one must not get an easy hash.
pub const KDF: Kdf = Kdf { m: 64 * 1024, t: 3, p: 1 };

const MOST: Kdf = Kdf { m: 256 * 1024, t: 10, p: 4 };

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kdf {
    /// KiB of memory.
    pub m: u32,
    pub t: u32,
    pub p: u32,
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system has no random numbers");
    bytes
}

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub fn un64(text: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).map_err(|_| anyhow!("not base64url"))
}

fn hkdf(key: &[u8], info: &str) -> Key {
    let mut out = [0; 32];
    Hkdf::<Sha256>::new(None, key).expand(info.as_bytes(), &mut out).expect("32 bytes is a valid length");
    out
}

/// What the password gives: one key to show the server, one to open the sync key.
pub struct PasswordKeys {
    pub auth: Key,
    pub wrap: Key,
}

/// Stretches the password. Takes a fifth of a second and 64 MiB: never on the main thread.
pub fn password_keys(password: &str, salt: &[u8], kdf: Kdf) -> Result<PasswordKeys> {
    ensure!(kdf.m >= KDF.m && kdf.t >= KDF.t && kdf.p >= 1, "the server asked for a weaker password hash than this browser accepts");
    // Nor one so heavy that the browser would hang or run out of memory: 256 MiB, 10 passes
    // and 4 lanes at most, each well above what the server asks today.
    ensure!(kdf.m <= MOST.m && kdf.t <= MOST.t && kdf.p <= MOST.p, "the server asked for a heavier password hash than this browser accepts");
    ensure!(salt.len() >= 16, "the salt is too short");
    let params = argon2::Params::new(kdf.m, kdf.t, kdf.p, Some(32)).map_err(|e| anyhow!("{e}"))?;
    let mut master = [0; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut master)
        .map_err(|e| anyhow!("{e}"))?;
    Ok(PasswordKeys { auth: hkdf(&master, "r3dsync v1 auth"), wrap: hkdf(&master, "r3dsync v1 wrap") })
}

fn seal(key: &Key, aad: &str, plain: &[u8]) -> Vec<u8> {
    let nonce = random::<24>();
    let cipher = XChaCha20Poly1305::new(key.into());
    let sealed = cipher.encrypt(&nonce.into(), Payload { msg: plain, aad: aad.as_bytes() }).expect("sealing in memory does not fail");
    [&nonce[..], &sealed].concat()
}

fn open(key: &Key, aad: &str, sealed: &[u8]) -> Result<Vec<u8>> {
    ensure!(sealed.len() >= 24 + 16, "too short to be sealed");
    let (nonce, sealed) = sealed.split_at(24);
    let nonce: [u8; 24] = nonce.try_into().expect("split at 24");
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher.decrypt(&nonce.into(), Payload { msg: sealed, aad: aad.as_bytes() }).map_err(|_| anyhow!("wrong key, or the data was changed"))
}

fn key_from(bytes: Vec<u8>) -> Result<Key> {
    bytes.try_into().map_err(|_| anyhow!("not a key"))
}

const BY_PASSWORD: &str = "r3dsync v1 wrapped-key password";
const BY_RECOVERY: &str = "r3dsync v1 wrapped-key recovery";
const ESCROW: &str = "r3dsync v1 escrow";

/// The sync key, sealed with the key from the password.
pub fn wrap(wrap_key: &Key, sync_key: &Key) -> Vec<u8> {
    seal(wrap_key, BY_PASSWORD, sync_key)
}

pub fn unwrap(wrap_key: &Key, wrapped: &[u8]) -> Result<Key> {
    key_from(open(wrap_key, BY_PASSWORD, wrapped)?)
}

/// The recovery key: 32 random bytes, shown as 52 letters and digits in groups of four.
#[derive(Clone, PartialEq, Debug)]
pub struct Recovery(pub Key);

/// Without I, L, O and U, so that nothing read aloud or copied by hand is mistaken.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

impl Recovery {
    pub fn new() -> Self {
        Self(random())
    }

    pub fn show(&self) -> String {
        let (mut text, mut bits, mut held) = (String::new(), 0u32, 0);
        let mut letters = 0;
        let mut push = |five: u32, text: &mut String| {
            if letters > 0 && letters % 4 == 0 {
                text.push('-');
            }
            text.push(ALPHABET[five as usize] as char);
            letters += 1;
        };
        for byte in self.0 {
            bits = bits << 8 | byte as u32;
            held += 8;
            while held >= 5 {
                held -= 5;
                push(bits >> held & 31, &mut text);
            }
        }
        // 256 bits are 51 letters and one bit: the last letter carries it, padded with zeros.
        push(bits << (5 - held) & 31, &mut text);
        text
    }

    /// Reads what `show` wrote, however it was typed: any case, with or without the dashes or
    /// spaces, and with the letters that look like digits.
    pub fn parse(text: &str) -> Option<Self> {
        let (mut bytes, mut bits, mut held, mut letters) = (Vec::new(), 0u32, 0, 0);
        for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            bits = bits << 5 | ALPHABET.iter().position(|a| *a as char == c)? as u32;
            held += 5;
            letters += 1;
            if held >= 8 {
                held -= 8;
                bytes.push((bits >> held) as u8);
            }
        }
        // The four bits of padding must be zero, or two different texts would be one key.
        (letters == 52 && bits & 15 == 0).then(|| bytes.try_into().ok().map(Self))?
    }

    fn wrap_key(&self) -> Key {
        hkdf(&self.0, "r3dsync v1 recovery wrap")
    }

    /// Shown to the server at a password reset, to prove the key is held.
    pub fn auth(&self) -> Key {
        hkdf(&self.0, "r3dsync v1 recovery auth")
    }

    /// What the server keeps to check `auth` against.
    pub fn verifier(&self) -> Vec<u8> {
        Sha256::digest(self.auth()).to_vec()
    }

    pub fn wrap(&self, sync_key: &Key) -> Vec<u8> {
        seal(&self.wrap_key(), BY_RECOVERY, sync_key)
    }

    pub fn unwrap(&self, wrapped: &[u8]) -> Result<Key> {
        key_from(open(&self.wrap_key(), BY_RECOVERY, wrapped)?)
    }

    /// The recovery key itself, sealed with the sync key, so that a signed-in device can show it again.
    pub fn escrow(&self, sync_key: &Key) -> Vec<u8> {
        seal(&hkdf(sync_key, ESCROW), ESCROW, &self.0)
    }

    pub fn from_escrow(sync_key: &Key, escrow: &[u8]) -> Result<Self> {
        Ok(Self(key_from(open(&hkdf(sync_key, ESCROW), ESCROW, escrow)?)?))
    }
}

/// The keys of one collection.
pub struct Collection {
    name: String,
    records: Key,
    ids: Key,
}

impl Collection {
    pub fn new(sync_key: &Key, name: &str) -> Self {
        Self {
            name: name.into(),
            records: hkdf(sync_key, &format!("r3dsync v1 records {name}")),
            ids: hkdf(sync_key, &format!("r3dsync v1 ids {name}")),
        }
    }

    fn mac(&self, purpose: &[u8], text: &str) -> [u8; 16] {
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&self.ids).expect("HMAC takes a key of any length");
        mac.update(purpose);
        mac.update(text.as_bytes());
        mac.finalize().into_bytes()[..16].try_into().expect("16 of 32 bytes")
    }

    /// What the server knows a record by: nothing of its natural id can be read from it.
    pub fn id(&self, natural: &str) -> String {
        b64(&self.mac(b"", natural))
    }

    /// Stands for a record's content in the mirror kept on disk, which must hold no secrets.
    pub fn fingerprint(&self, content: &str) -> Vec<u8> {
        self.mac(b"fingerprint\0", content).to_vec()
    }

    fn aad(&self, id: &str) -> String {
        format!("r3dsync v1 record {}/{id}", self.name)
    }

    pub fn seal(&self, id: &str, plain: &[u8]) -> Vec<u8> {
        seal(&self.records, &self.aad(id), plain)
    }

    /// Fails for a record that was made for another id or collection, or changed on the way.
    pub fn open(&self, id: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        open(&self.records, &self.aad(id), sealed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_keys_are_the_documented_ones() {
        // Fixed values, worked out with libsodium and Python, so that a change to the derivation
        // cannot slip in: it would lock everyone out.
        let keys = password_keys("correct horse battery staple", b"0123456789abcdef", KDF).unwrap();
        assert_eq!(b64(&keys.auth), "GoQ5Gv8h7rzqsMwT4y_11p3RBT6rBpVGsrffsRH8BXw");
        assert_eq!(b64(&keys.wrap), "9f2ULFKLXYDaRMXrPIF7LDbbliZ2VBBNwojvVDnh1ck");
        let other = password_keys("correct horse battery staple", b"0123456789abcdeF", KDF).unwrap();
        assert_ne!(keys.auth, other.auth);
        assert_ne!(keys.auth, keys.wrap);

        // A server cannot talk the browser into a cheap hash, nor into one that would stall it.
        for weak in [Kdf { m: 1024, ..KDF }, Kdf { t: 1, ..KDF }, Kdf { p: 0, ..KDF }, Kdf { m: 8 << 20, ..KDF }, Kdf { m: 256 * 1024 + 1, ..KDF }, Kdf { t: 11, ..KDF }, Kdf { p: 5, ..KDF }] {
            assert!(password_keys("x", b"0123456789abcdef", weak).is_err(), "{weak:?}");
        }
        assert!(password_keys("x", b"short", KDF).is_err());
    }

    #[test]
    fn the_sync_key_opens_with_the_password_or_the_recovery_key_only() {
        let (sync_key, wrap_key, recovery) = (random::<32>(), random::<32>(), Recovery::new());
        let wrapped = wrap(&wrap_key, &sync_key);
        assert_eq!(wrapped.len(), 72);
        assert_eq!(unwrap(&wrap_key, &wrapped).unwrap(), sync_key);
        assert!(unwrap(&random(), &wrapped).is_err());
        assert_ne!(wrapped, wrap(&wrap_key, &sync_key), "a nonce is never used twice");

        let by_recovery = recovery.wrap(&sync_key);
        assert_eq!(recovery.unwrap(&by_recovery).unwrap(), sync_key);
        assert!(Recovery::new().unwrap(&by_recovery).is_err());
        // One box does not pass for the other, even with the right key bytes.
        assert!(recovery.unwrap(&wrapped).is_err());
        assert!(unwrap(&recovery.wrap_key(), &by_recovery).is_err());
        let mut changed = wrapped.clone();
        changed[40] ^= 1;
        assert!(unwrap(&wrap_key, &changed).is_err());
        assert!(unwrap(&wrap_key, &wrapped[..30]).is_err());

        let escrow = recovery.escrow(&sync_key);
        assert_eq!(Recovery::from_escrow(&sync_key, &escrow).unwrap(), recovery);
        assert!(Recovery::from_escrow(&random(), &escrow).is_err());
        assert_eq!(recovery.verifier(), Sha256::digest(recovery.auth()).to_vec());
        assert_ne!(recovery.auth(), recovery.wrap_key());
    }

    #[test]
    fn the_recovery_key_reads_back_however_it_is_typed() {
        for _ in 0..200 {
            let key = Recovery::new();
            let shown = key.show();
            assert_eq!(shown.len(), 52 + 12, "{shown}");
            assert!(shown.split('-').all(|group| group.len() == 4), "{shown}");
            assert_eq!(Recovery::parse(&shown).as_ref(), Some(&key));
            let sloppy = shown.to_lowercase().replace('-', " ").replace('0', "o").replace('1', "l");
            assert_eq!(Recovery::parse(&format!("  {sloppy}\n")), Some(key));
        }
        let shown = Recovery([0xff; 32]).show();
        assert!(shown.starts_with("ZZZZ-ZZZZ") && shown.ends_with("ZZZG"), "{shown}");
        assert_eq!(Recovery::parse(&shown[..shown.len() - 1]), None, "too short");
        assert_eq!(Recovery::parse(&format!("{shown}0")), None, "too long");
        assert_eq!(Recovery::parse(&shown.replace("ZZZG", "ZZZZ")), None, "bits that are not part of the key");
        assert_eq!(Recovery::parse(&shown.replace("ZZZG", "ZZU!")), None);
        assert_eq!(Recovery::parse(""), None);
    }

    #[test]
    fn records_are_bound_to_their_place() {
        let sync_key = random::<32>();
        let (bookmarks, logins) = (Collection::new(&sync_key, "bookmarks"), Collection::new(&sync_key, "logins"));
        let id = bookmarks.id("https://example.com/");
        assert_eq!(id.len(), 22);
        assert_eq!(id, bookmarks.id("https://example.com/"));
        assert_ne!(id, bookmarks.id("https://example.com/2"));
        assert_ne!(id, logins.id("https://example.com/"), "the same address in two collections cannot be matched up");
        assert_ne!(id, Collection::new(&random(), "bookmarks").id("https://example.com/"));
        assert_ne!(un64(&id).unwrap(), bookmarks.fingerprint("https://example.com/"));

        let sealed = bookmarks.seal(&id, b"{\"title\":\"Example\"}");
        assert_eq!(bookmarks.open(&id, &sealed).unwrap(), b"{\"title\":\"Example\"}");
        assert!(!sealed.windows(7).any(|w| w == b"Example"));
        // Moved to another id or collection, or opened with another account's key: refused.
        assert!(bookmarks.open(&bookmarks.id("https://other.test/"), &sealed).is_err());
        assert!(logins.open(&id, &sealed).is_err());
        assert!(Collection::new(&random(), "bookmarks").open(&id, &sealed).is_err());
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(bookmarks.open(&id, &changed).is_err());
        assert!(bookmarks.open(&id, b"").is_err());
    }
}
