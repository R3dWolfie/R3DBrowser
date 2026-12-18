//! Passkeys. WebKitGTK has no WebAuthn, so R3DBrowser is the authenticator itself: it makes the
//! keys, keeps them in the system keyring next to the logins, asks the user, and signs. Pages
//! reach it through `passkeys.js`; the browser's own account signs in through `register` and
//! `authenticate` below. Both take the same path.
//!
//! What a page sends is never trusted here: the caller says which origin is asking, from the
//! view's real address, and `site_of` and `check_rp_id` decide what that origin may ask for.
//!
//! # How a passkey is stored
//!
//! One item per passkey in the default keyring collection, through libsecret, with the schema
//! `com.r3dwolfie.r3dbrowser.Passkey`. Its attributes are what lists and searches need, and are
//! not secret:
//!
//! | Attribute | Holds |
//! |---|---|
//! | `kind` | Always `passkey` |
//! | `rp_id` | The relying party ID, such as `github.com` |
//! | `id` | The credential ID, base64url without padding |
//! | `user` | The account's name (`user.name`), for lists |
//! | `created` | Seconds since 1970, in decimal |
//!
//! The item's secret is the JSON of [`Passkey`], which repeats the attributes and adds the rest:
//! `rp_name`, `user_id` (the user handle), `display_name`, `alg` (always -7, ES256), `key` (the
//! P-256 private scalar, 32 bytes) and `prf` (the secret of the PRF extension, 32 bytes). Bytes are
//! base64url without padding. Saving an item with the same `id` replaces it. Sync reads and writes
//! whole passkeys with `list`, `load`, `save` and `delete`.
use adw::prelude::*;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use gtk::glib;
use hmac::{Hmac, KeyInit, Mac};
use libsecret::{Schema, SchemaAttributeType, SchemaFlags, SearchFlags, prelude::*};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

/// Names this authenticator to a site that asks which one made a passkey. Made up once, at random.
pub const AAGUID: [u8; 16] = [0x7c, 0x1d, 0x52, 0x33, 0x64, 0xb0, 0x4e, 0x0f, 0x9a, 0x5e, 0x52, 0x33, 0x44, 0x57, 0x4c, 0x46];
const ES256: i64 = -7;
/// Bits of the authenticator data: the user was there, was verified, the passkey can be backed
/// up, and is. The last two are set because passkeys sync. `ATTESTED` says a new key follows.
const PRESENT: u8 = 0x01;
const VERIFIED: u8 = 0x04;
const BACKUP_ELIGIBLE: u8 = 0x08;
const BACKED_UP: u8 = 0x10;
const ATTESTED: u8 = 0x40;
/// A dialog takes no answer but Cancel before it has been on screen this long: a page could
/// otherwise bring it up right under a click or a key press that was meant for the page.
const GUARD: Duration = Duration::from_millis(500);
/// Names are shown and stored no longer than this.
const LONGEST_NAME: usize = 256;

/// Why a request failed, named as the WebAuthn specification names it: `NotAllowedError`,
/// `InvalidStateError`, `SecurityError`, `AbortError`, `NotSupportedError`, `UnknownError`, and
/// `TypeError` for options that make no sense.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub name: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(name: &'static str, message: &str) -> Self {
        Self { name, message: message.into() }
    }

    /// What a site gets when the user says no, and whenever saying more would tell it something.
    pub fn not_allowed() -> Self {
        Self::new("NotAllowedError", "The request was not allowed, or the user cancelled it.")
    }

    fn keyring(e: impl fmt::Display) -> Self {
        Self::new("UnknownError", &format!("The system keyring failed: {e:#}"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

impl std::error::Error for Error {}

fn type_error(message: &str) -> Error {
    Error::new("TypeError", message)
}

/// A passkey, whole. Never printed: it holds the private key.
#[derive(Serialize, Deserialize, Clone)]
pub struct Passkey {
    pub id: String,
    pub rp_id: String,
    #[serde(default)]
    pub rp_name: String,
    pub user_id: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub display_name: String,
    pub alg: i64,
    pub key: String,
    pub prf: String,
    pub created: i64,
}

/// A passkey without its key, for lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub rp_id: String,
    pub user_name: String,
    pub created: i64,
}

/// The salts of the PRF extension: what a site wants a secret made from.
#[derive(Clone, Debug, PartialEq)]
pub struct Salts {
    pub first: Vec<u8>,
    pub second: Option<Vec<u8>>,
}

/// A request for a new passkey, checked.
pub struct Creation {
    pub rp_id: String,
    pub rp_name: String,
    /// As WebAuthn writes it: `https://example.com`, with a port only if it is unusual.
    pub origin: String,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub display_name: String,
    pub challenge: Vec<u8>,
    pub exclude: Vec<Vec<u8>>,
    /// The site asked whether the passkey can be found without naming it. It always can.
    pub cred_props: bool,
    /// The site asked for the PRF extension, with salts or without.
    pub prf: Option<Option<Salts>>,
}

/// A request to sign in with a passkey, checked.
pub struct Assertion {
    pub rp_id: String,
    pub origin: String,
    pub challenge: Vec<u8>,
    /// Empty if any passkey of the site will do.
    pub allow: Vec<Vec<u8>>,
    pub prf: Option<Salts>,
    /// Salts for one passkey in particular, by its ID.
    pub prf_by_credential: Vec<(Vec<u8>, Salts)>,
}

/// Where the dialog that is open is kept while it is, so that whoever asked can close it.
pub type Prompt = RefCell<Option<adw::AlertDialog>>;

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the system has no random numbers");
    bytes
}

// ---- Who may ask for what ----

/// The origin as WebAuthn writes it and its host, if passkeys can be used there at all: only over
/// HTTPS, or on this computer, and only on a site with a name.
pub fn site_of(origin: &str) -> Result<(String, String), Error> {
    let no = |why: &str| Error::new("SecurityError", why);
    let url = url::Url::parse(origin).map_err(|_| no("This is not a web page."))?;
    let Some(url::Host::Domain(host)) = url.host() else { return Err(no("Passkeys need a site with a name.")) };
    if url.scheme() != "https" && !(url.scheme() == "http" && host == "localhost") {
        return Err(no("Passkeys need a secure connection."));
    }
    Ok((url.origin().ascii_serialization(), host.to_string()))
}

/// Whether a page at `origin` may use passkeys of `rp_id`: its own host, or a domain above it
/// that someone can register. So `login.example.com` may use `example.com`, but never `com`,
/// `co.uk` or, on `someone.github.io`, `github.io`. Returns the origin as WebAuthn writes it.
pub fn check_rp_id(origin: &str, rp_id: &str) -> Result<String, Error> {
    let (origin, host) = site_of(origin)?;
    let no = || Error::new("SecurityError", "The relying party ID is not a domain this page belongs to.");
    // Written the one way a host name is written, or two spellings would be two relying parties.
    if !matches!(url::Host::parse(rp_id), Ok(url::Host::Domain(name)) if name == rp_id) {
        return Err(no());
    }
    let public = psl::suffix(rp_id.as_bytes()).is_none_or(|suffix| suffix.as_bytes().len() >= rp_id.len());
    if rp_id == host || (host.ends_with(&format!(".{rp_id}")) && !public) { Ok(origin) } else { Err(no()) }
}

// ---- What a page asks for, read from its JSON ----

fn text_of(value: &Value, what: &str) -> Result<String, Error> {
    let text = value.as_str().ok_or_else(|| type_error(&format!("{what} is missing.")))?;
    Ok(text.chars().take(LONGEST_NAME).collect())
}

fn bytes_of(value: &Value, what: &str) -> Result<Vec<u8>, Error> {
    value.as_str().and_then(unb64).ok_or_else(|| type_error(&format!("{what} is missing or is not base64url.")))
}

/// The IDs in a list of credential descriptors. Entries of a kind unknown here are skipped, as
/// the specification says.
fn ids_of(list: &Value, what: &str) -> Result<Vec<Vec<u8>>, Error> {
    let Some(list) = list.as_array() else { return if list.is_null() { Ok(vec![]) } else { Err(type_error(&format!("{what} is not a list."))) } };
    list.iter().filter(|c| c["type"] == "public-key").map(|c| bytes_of(&c["id"], what)).collect()
}

fn salts_of(value: &Value) -> Result<Salts, Error> {
    let first = bytes_of(&value["first"], "The first PRF salt")?;
    let second = if value["second"].is_null() { None } else { Some(bytes_of(&value["second"], "The second PRF salt")?) };
    Ok(Salts { first, second })
}

impl Creation {
    /// Reads `PublicKeyCredentialCreationOptionsJSON` as a page at `origin` sent it.
    pub fn from_options(origin: &str, options: &Value) -> Result<Self, Error> {
        let (_, host) = site_of(origin)?;
        let rp_id = options["rp"]["id"].as_str().unwrap_or(&host).to_string();
        let origin = check_rp_id(origin, &rp_id)?;
        let user_id = bytes_of(&options["user"]["id"], "user.id")?;
        if !(1..=64).contains(&user_id.len()) {
            return Err(type_error("user.id must be 1 to 64 bytes long."));
        }
        let params = options["pubKeyCredParams"].as_array().ok_or_else(|| type_error("pubKeyCredParams is missing."))?;
        // An empty list means the usual keys. Otherwise ours must be among them.
        if !params.is_empty() && !params.iter().any(|p| p["type"] == "public-key" && p["alg"] == ES256) {
            return Err(Error::new("NotSupportedError", "The site accepts no kind of key that R3DBrowser makes (ES256)."));
        }
        let prf = &options["extensions"]["prf"];
        if !prf["evalByCredential"].is_null() {
            return Err(Error::new("NotSupportedError", "evalByCredential cannot be used when a passkey is made."));
        }
        Ok(Self {
            rp_name: text_of(&options["rp"]["name"], "rp.name")?,
            user_name: text_of(&options["user"]["name"], "user.name")?,
            display_name: text_of(&options["user"]["displayName"], "user.displayName")?,
            challenge: bytes_of(&options["challenge"], "challenge")?,
            exclude: ids_of(&options["excludeCredentials"], "excludeCredentials")?,
            cred_props: options["extensions"]["credProps"] == true,
            prf: if prf.is_object() { Some(if prf["eval"].is_null() { None } else { Some(salts_of(&prf["eval"])?) }) } else { None },
            rp_id,
            origin,
            user_id,
        })
    }
}

impl Assertion {
    /// Reads `PublicKeyCredentialRequestOptionsJSON` as a page at `origin` sent it.
    pub fn from_options(origin: &str, options: &Value) -> Result<Self, Error> {
        let (_, host) = site_of(origin)?;
        let rp_id = options["rpId"].as_str().unwrap_or(&host).to_string();
        let origin = check_rp_id(origin, &rp_id)?;
        let allow = ids_of(&options["allowCredentials"], "allowCredentials")?;
        let prf = &options["extensions"]["prf"];
        let mut prf_by_credential = Vec::new();
        if let Some(by) = prf["evalByCredential"].as_object() {
            if allow.is_empty() && !by.is_empty() {
                return Err(Error::new("NotSupportedError", "evalByCredential needs allowCredentials."));
            }
            for (id, salts) in by {
                let id = unb64(id).filter(|id| allow.contains(id));
                let id = id.ok_or_else(|| Error::new("SyntaxError", "evalByCredential names a passkey that allowCredentials does not."))?;
                prf_by_credential.push((id, salts_of(salts)?));
            }
        }
        Ok(Self {
            challenge: bytes_of(&options["challenge"], "challenge")?,
            prf: if prf["eval"].is_null() { None } else { Some(salts_of(&prf["eval"])?) },
            prf_by_credential,
            rp_id,
            origin,
            allow,
        })
    }
}

// ---- The bytes ----

/// A CBOR head: the kind of thing that follows and its length or value.
fn cbor(out: &mut Vec<u8>, major: u8, n: u64) {
    match n {
        0..24 => out.push(major << 5 | n as u8),
        24..=0xff => out.extend([major << 5 | 24, n as u8]),
        0x100..=0xffff => {
            out.push(major << 5 | 25);
            out.extend((n as u16).to_be_bytes());
        }
        _ => {
            out.push(major << 5 | 26);
            out.extend((n as u32).to_be_bytes());
        }
    }
}

fn cbor_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    cbor(out, 2, bytes.len() as u64);
    out.extend(bytes);
}

fn cbor_text(out: &mut Vec<u8>, text: &str) {
    cbor(out, 3, text.len() as u64);
    out.extend(text.as_bytes());
}

/// A P-256 public key as COSE writes it: `{1: 2, 3: -7, -1: 1, -2: x, -3: y}`.
fn cose_key(x: &[u8], y: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(77);
    cbor(&mut out, 5, 5);
    out.extend([0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21]);
    cbor_bytes(&mut out, x);
    out.push(0x22);
    cbor_bytes(&mut out, y);
    out
}

/// The same key as X.509 writes it, for `getPublicKey()`. `point` is 04, x, y.
fn spki(point: &[u8]) -> Vec<u8> {
    const HEAD: [u8; 26] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
        0x03, 0x42, 0x00,
    ];
    [&HEAD[..], point].concat()
}

/// What the page is said to have asked, as JSON in exactly the form the specification gives.
pub fn client_data(kind: &str, challenge: &[u8], origin: &str) -> Vec<u8> {
    let quote = |text: &str| serde_json::to_string(text).expect("text is JSON");
    format!(r#"{{"type":{},"challenge":{},"origin":{},"crossOrigin":false}}"#, quote(kind), quote(&b64(challenge)), quote(origin)).into_bytes()
}

/// The authenticator's own statement: for whom, what was checked, and the new key if there is one.
/// The signature count stays at zero, as it must for passkeys that sync.
pub fn authenticator_data(rp_id: &str, flags: u8, new: Option<(&[u8], &[u8])>) -> Vec<u8> {
    let mut out = Sha256::digest(rp_id.as_bytes()).to_vec();
    out.push(flags);
    out.extend([0u8; 4]);
    if let Some((id, key)) = new {
        out.extend(AAGUID);
        out.extend((id.len() as u16).to_be_bytes());
        out.extend(id);
        out.extend(key);
    }
    out
}

/// The attestation object, vouched for by nobody: `{"fmt": "none", "attStmt": {}, "authData": …}`.
pub fn attestation_object(authenticator_data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(authenticator_data.len() + 32);
    cbor(&mut out, 5, 3);
    cbor_text(&mut out, "fmt");
    cbor_text(&mut out, "none");
    cbor_text(&mut out, "attStmt");
    cbor(&mut out, 5, 0);
    cbor_text(&mut out, "authData");
    cbor_bytes(&mut out, authenticator_data);
    out
}

/// r and s, 32 bytes each, as the ASN.1 sequence of two integers that WebAuthn wants.
fn der_signature(raw: &[u8]) -> Vec<u8> {
    let integer = |bytes: &[u8]| {
        let bytes = &bytes[bytes.iter().take_while(|b| **b == 0).count().min(bytes.len() - 1)..];
        let pad = bytes[0] & 0x80 != 0; // Or it would read as a negative number.
        let mut out = vec![0x02, bytes.len() as u8 + pad as u8];
        out.extend(pad.then_some(0));
        out.extend(bytes);
        out
    };
    let (r, s) = (integer(&raw[..32]), integer(&raw[32..]));
    [&[0x30, (r.len() + s.len()) as u8][..], &r, &s].concat()
}

/// The PRF extension: a secret for the site made from the passkey's own and the site's salt, as
/// an authenticator's hmac-secret makes it.
pub fn prf(secret: &[u8], salt: &[u8]) -> [u8; 32] {
    let salt = Sha256::new().chain_update(b"WebAuthn PRF\0").chain_update(salt).finalize();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("any length is a key");
    mac.update(&salt);
    mac.finalize().into_bytes().into()
}

fn prf_results(secret: &[u8], salts: &Salts) -> Value {
    let mut results = json!({ "first": b64(&prf(secret, &salts.first)) });
    if let Some(second) = &salts.second {
        results["second"] = b64(&prf(secret, second)).into();
    }
    results
}

/// Makes a passkey and the answer to the site: `RegistrationResponseJSON`.
pub fn make(request: &Creation, now: i64) -> (Passkey, Value) {
    // Nearly every 32 bytes are a key; the few that are not are thrown away.
    let (scalar, key) = loop {
        let scalar = random::<32>();
        if let Ok(key) = SigningKey::from_slice(&scalar) {
            break (scalar, key);
        }
    };
    let (id, secret) = (random::<16>(), random::<32>());
    let point = key.verifying_key().to_sec1_point(false);
    let point = point.as_bytes();
    let flags = PRESENT | VERIFIED | BACKUP_ELIGIBLE | BACKED_UP | ATTESTED;
    let authenticator = authenticator_data(&request.rp_id, flags, Some((&id, &cose_key(&point[1..33], &point[33..]))));
    let mut extensions = json!({});
    if request.cred_props {
        extensions["credProps"] = json!({ "rk": true });
    }
    if let Some(salts) = &request.prf {
        extensions["prf"] = json!({ "enabled": true });
        if let Some(salts) = salts {
            extensions["prf"]["results"] = prf_results(&secret, salts);
        }
    }
    let answer = json!({
        "id": b64(&id),
        "rawId": b64(&id),
        "type": "public-key",
        "authenticatorAttachment": "platform",
        "response": {
            "clientDataJSON": b64(&client_data("webauthn.create", &request.challenge, &request.origin)),
            "attestationObject": b64(&attestation_object(&authenticator)),
            "authenticatorData": b64(&authenticator),
            "publicKey": b64(&spki(point)),
            "publicKeyAlgorithm": ES256,
            "transports": ["internal"],
        },
        "clientExtensionResults": extensions,
    });
    let passkey = Passkey {
        id: b64(&id),
        rp_id: request.rp_id.clone(),
        rp_name: request.rp_name.clone(),
        user_id: b64(&request.user_id),
        user_name: request.user_name.clone(),
        display_name: request.display_name.clone(),
        alg: ES256,
        key: b64(&scalar),
        prf: b64(&secret),
        created: now,
    };
    (passkey, answer)
}

/// Signs in with a passkey: `AuthenticationResponseJSON`.
pub fn assert(passkey: &Passkey, request: &Assertion) -> Result<Value, Error> {
    let broken = || Error::new("UnknownError", "The saved passkey cannot be read.");
    let key = unb64(&passkey.key).and_then(|scalar| SigningKey::from_slice(&scalar).ok()).filter(|_| passkey.alg == ES256).ok_or_else(broken)?;
    let id = unb64(&passkey.id).ok_or_else(broken)?;
    let authenticator = authenticator_data(&request.rp_id, PRESENT | VERIFIED | BACKUP_ELIGIBLE | BACKED_UP, None);
    let client = client_data("webauthn.get", &request.challenge, &request.origin);
    let signed = [&authenticator[..], &Sha256::digest(&client)].concat();
    let signature: Signature = key.sign(&signed);
    let salts = request.prf_by_credential.iter().find(|(wanted, _)| *wanted == id).map(|(_, salts)| salts).or(request.prf.as_ref());
    let mut extensions = json!({});
    if let Some(salts) = salts {
        extensions["prf"] = json!({ "results": prf_results(&unb64(&passkey.prf).ok_or_else(broken)?, salts) });
    }
    Ok(json!({
        "id": passkey.id,
        "rawId": passkey.id,
        "type": "public-key",
        "authenticatorAttachment": "platform",
        "response": {
            "clientDataJSON": b64(&client),
            "authenticatorData": b64(&authenticator),
            "signature": b64(&der_signature(&signature.to_bytes())),
            "userHandle": passkey.user_id,
        },
        "clientExtensionResults": extensions,
    }))
}

// ---- The keyring ----

const KIND: (&str, &str) = ("kind", "passkey");

fn schema() -> Schema {
    let text = SchemaAttributeType::String;
    Schema::new(
        "com.r3dwolfie.r3dbrowser.Passkey",
        SchemaFlags::NONE,
        HashMap::from([(KIND.0, text), ("rp_id", text), ("id", text), ("user", text), ("created", text)]),
    )
}

async fn entries(attributes: HashMap<&str, &str>) -> Result<Vec<Entry>, Error> {
    let items = libsecret::password_search_future(Some(&schema()), attributes, SearchFlags::ALL).await.map_err(Error::keyring)?;
    let mut entries: Vec<Entry> = items
        .iter()
        .map(|item| {
            let mut attributes = item.attributes();
            let mut take = |name: &str| attributes.remove(name).unwrap_or_default();
            Entry { id: take("id"), rp_id: take("rp_id"), user_name: take("user"), created: take("created").parse().unwrap_or_default() }
        })
        .collect();
    entries.sort_by_cached_key(|e| (e.rp_id.clone(), e.user_name.to_lowercase(), e.created));
    Ok(entries)
}

/// Every passkey, sorted by site, without reading a single key.
pub async fn list() -> Result<Vec<Entry>, Error> {
    entries(HashMap::from([KIND])).await
}

/// The passkeys of one relying party, without their keys.
pub async fn at(rp_id: &str) -> Result<Vec<Entry>, Error> {
    entries(HashMap::from([("rp_id", rp_id), KIND])).await
}

/// One passkey, whole.
pub async fn load(id: &str) -> Result<Option<Passkey>, Error> {
    let found = libsecret::password_lookup_future(Some(&schema()), HashMap::from([("id", id), KIND])).await.map_err(Error::keyring)?;
    Ok(found.and_then(|json| serde_json::from_str(&json).ok()))
}

/// Adds a passkey, or replaces the one with the same ID.
pub async fn save(passkey: &Passkey) -> Result<(), Error> {
    // Under its ID alone, or a changed name would leave the old item beside the new one.
    delete(&passkey.id).await?;
    let created = passkey.created.to_string();
    let attributes = HashMap::from([("rp_id", passkey.rp_id.as_str()), ("id", &passkey.id), ("user", &passkey.user_name), ("created", &created), KIND]);
    let label = format!("R3DBrowser: passkey for {} ({})", passkey.rp_id, passkey.user_name);
    let json = serde_json::to_string(passkey).expect("a passkey is JSON");
    libsecret::password_store_future(Some(&schema()), attributes, Some(libsecret::COLLECTION_DEFAULT), &label, &json).await.map_err(Error::keyring)?;
    crate::sync::changed();
    Ok(())
}

pub async fn delete(id: &str) -> Result<(), Error> {
    libsecret::password_clear_future(Some(&schema()), HashMap::from([("id", id), KIND])).await.map_err(Error::keyring)?;
    crate::sync::changed();
    Ok(())
}

/// The saved passkeys a request can be answered with.
pub async fn matching(request: &Assertion) -> Result<Vec<Entry>, Error> {
    let mut found = at(&request.rp_id).await?;
    found.retain(|e| request.allow.is_empty() || unb64(&e.id).is_some_and(|id| request.allow.contains(&id)));
    Ok(found)
}

/// Signs in with the passkey the user picked, without asking again.
pub async fn sign_with(request: &Assertion, id: &str) -> Result<Value, Error> {
    let passkey = load(id).await?.filter(|p| p.rp_id == request.rp_id).ok_or_else(Error::not_allowed)?;
    assert(&passkey, request)
}

// ---- Asking the user ----

fn account(name: &str, detail: &str) -> adw::ActionRow {
    let name = if name.is_empty() { "No name" } else { name };
    let row = adw::ActionRow::builder().title(name).subtitle(detail).use_markup(false).title_lines(1).subtitle_lines(1).build();
    row.add_prefix(&gtk::Image::from_icon_name("avatar-default-symbolic"));
    row
}

fn accounts() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).width_request(320).build()
}

/// Shows a dialog and waits for its answer. Closing it any other way is the answer "cancel".
async fn ask(parent: &gtk::Window, dialog: &adw::AlertDialog, yes: Option<&str>, prompt: Option<&Prompt>) -> bool {
    dialog.add_response("cancel", if yes.is_some() { "Cancel" } else { "OK" });
    dialog.set_close_response("cancel");
    if let Some(yes) = yes {
        dialog.add_response("yes", yes);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("yes", false);
        let dialog = dialog.downgrade();
        glib::timeout_add_local_once(GUARD, move || {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled("yes", true);
            }
        });
    }
    if let Some(prompt) = prompt {
        prompt.replace(Some(dialog.clone()));
    }
    let answer = dialog.clone().choose_future(Some(parent)).await;
    if let Some(prompt) = prompt {
        prompt.take();
    }
    answer == "yes"
}

/// Asks, makes the passkey and saves it.
pub async fn create(parent: &gtk::Window, request: &Creation, prompt: Option<&Prompt>) -> Result<Value, Error> {
    let known = at(&request.rp_id).await?;
    if known.iter().any(|e| unb64(&e.id).is_some_and(|id| request.exclude.contains(&id))) {
        // Said to the site only once the user has seen it, or a page could learn in silence
        // which accounts this browser holds.
        let dialog = adw::AlertDialog::builder()
            .heading(format!("You already have a passkey for {}", request.rp_id))
            .body("It is kept in R3DBrowser. Sign in with it instead of making another.")
            .build();
        ask(parent, &dialog, None, prompt).await;
        return Err(Error::new("InvalidStateError", "A passkey for this account is already saved."));
    }
    let list = accounts();
    let other_name = Some(request.display_name.as_str()).filter(|name| *name != request.user_name);
    list.append(&account(&request.user_name, other_name.unwrap_or_default()));
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Save a passkey for {}?", request.rp_id))
        .body("It signs you in to this site without a password. R3DBrowser keeps it in your system keyring.")
        .extra_child(&list)
        .build();
    if !ask(parent, &dialog, Some("Save"), prompt).await {
        return Err(Error::not_allowed());
    }
    let now = glib::DateTime::now_utc().map_or(0, |now| now.to_unix());
    let (passkey, answer) = make(request, now);
    save(&passkey).await?;
    // An account has one passkey here: the new one takes the place of the old.
    for old in known {
        if load(&old.id).await?.is_some_and(|old| old.user_id == passkey.user_id) {
            delete(&old.id).await?;
        }
    }
    Ok(answer)
}

/// Asks which passkey to sign in with, and signs.
pub async fn get(parent: &gtk::Window, request: &Assertion, prompt: Option<&Prompt>) -> Result<Value, Error> {
    let found = matching(request).await?;
    if found.is_empty() {
        // A dialog here too: an answer at once would tell the page that there is none.
        let dialog = adw::AlertDialog::builder()
            .heading(format!("No passkey for {}", request.rp_id))
            .body("R3DBrowser has none saved for this site. Passkeys kept on a phone or a security key cannot be used here yet.")
            .build();
        ask(parent, &dialog, None, prompt).await;
        return Err(Error::not_allowed());
    }
    let list = accounts();
    let mut choices: Vec<gtk::CheckButton> = Vec::new();
    for entry in &found {
        let row = account(&entry.user_name, &format!("Passkey saved {}", date(entry.created)));
        if found.len() > 1 {
            let choice = gtk::CheckButton::builder().valign(gtk::Align::Center).active(choices.is_empty()).build();
            choice.set_group(choices.first());
            row.add_suffix(&choice);
            row.set_activatable_widget(Some(&choice));
            choices.push(choice);
        }
        list.append(&row);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(320)
        .build();
    let dialog = adw::AlertDialog::builder().heading(format!("Sign in to {} with your passkey?", request.rp_id)).extra_child(&scroll).build();
    if !ask(parent, &dialog, Some("Sign In"), prompt).await {
        return Err(Error::not_allowed());
    }
    let chosen = choices.iter().position(|choice| choice.is_active()).unwrap_or(0);
    sign_with(request, &found[chosen].id).await
}

/// "3 March 2026", for lists.
pub fn date(created: i64) -> String {
    let date = glib::DateTime::from_unix_local(created).and_then(|date| date.format("%e %B %Y"));
    date.map(|text| text.trim().to_string()).unwrap_or_default()
}

/// Makes a passkey for the browser's own use, as a page at `origin` would through
/// `navigator.credentials.create`. Returns `RegistrationResponseJSON`. Sync signs up with it.
#[allow(clippy::too_many_arguments, dead_code)]
pub async fn register(
    parent: &gtk::Window,
    rp_id: &str,
    rp_name: &str,
    origin: &str,
    user_id: &[u8],
    user_name: &str,
    display_name: &str,
    challenge: &[u8],
    exclude: &[Vec<u8>],
) -> Result<Value, Error> {
    if !(1..=64).contains(&user_id.len()) {
        return Err(type_error("user.id must be 1 to 64 bytes long."));
    }
    let short = |text: &str| text.chars().take(LONGEST_NAME).collect::<String>();
    let request = Creation {
        origin: check_rp_id(origin, rp_id)?,
        rp_id: rp_id.into(),
        rp_name: short(rp_name),
        user_id: user_id.into(),
        user_name: short(user_name),
        display_name: short(display_name),
        challenge: challenge.into(),
        exclude: exclude.into(),
        cred_props: false,
        prf: None,
    };
    create(parent, &request, None).await
}

/// Signs in with a passkey for the browser's own use, as a page at `origin` would through
/// `navigator.credentials.get`. Returns `AuthenticationResponseJSON`. Sync signs in with it.
#[allow(dead_code)]
pub async fn authenticate(parent: &gtk::Window, rp_id: &str, origin: &str, challenge: &[u8], allow: &[Vec<u8>]) -> Result<Value, Error> {
    let request = Assertion {
        origin: check_rp_id(origin, rp_id)?,
        rp_id: rp_id.into(),
        challenge: challenge.into(),
        allow: allow.into(),
        prf: None,
        prf_by_credential: vec![],
    };
    get(parent, &request, None).await
}

/// What a site's server does with an answer, for tests: every check the specification asks of it.
#[cfg(test)]
pub mod server {
    use super::*;
    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::Verifier;

    /// One CBOR item from the front of `bytes`, which is moved past it.
    #[derive(Debug, PartialEq)]
    pub enum Item {
        Number(i64),
        Bytes(Vec<u8>),
        Text(String),
        Map(Vec<(Item, Item)>),
    }

    pub fn read(bytes: &mut &[u8]) -> Item {
        let (major, info) = (bytes[0] >> 5, bytes[0] & 31);
        *bytes = &bytes[1..];
        let mut take = |n: usize| {
            let (taken, rest) = bytes.split_at(n);
            *bytes = rest;
            taken.to_vec()
        };
        let n = match info {
            0..24 => info as u64,
            24..=26 => take(1 << (info - 24)).iter().fold(0, |n, b| n << 8 | *b as u64),
            _ => panic!("CBOR that an authenticator does not write"),
        };
        match major {
            0 => Item::Number(n as i64),
            1 => Item::Number(-1 - n as i64),
            2 => Item::Bytes(take(n as usize)),
            3 => Item::Text(String::from_utf8(take(n as usize)).unwrap()),
            5 => Item::Map((0..n).map(|_| (read(bytes), read(bytes))).collect()),
            _ => panic!("CBOR that an authenticator does not write"),
        }
    }

    impl Item {
        pub fn get(&self, key: Item) -> &Item {
            let Item::Map(pairs) = self else { panic!("not a map") };
            &pairs.iter().find(|(k, _)| *k == key).expect("the key is there").1
        }

        pub fn bytes(&self) -> &[u8] {
            let Item::Bytes(bytes) = self else { panic!("not bytes") };
            bytes
        }
    }

    fn field(answer: &Value, name: &str) -> Vec<u8> {
        unb64(answer["response"][name].as_str().unwrap_or_else(|| panic!("no {name}"))).unwrap()
    }

    /// Checks what the browser says the page asked, and the head of the authenticator data.
    fn check(answer: &Value, authenticator: &[u8], kind: &str, challenge: &[u8], origin: &str, rp_id: &str) -> Result<(), String> {
        let client: Value = serde_json::from_slice(&field(answer, "clientDataJSON")).map_err(|e| e.to_string())?;
        if client["type"] != kind {
            return Err(format!("the type is {}", client["type"]));
        }
        if client["challenge"] != b64(challenge) {
            return Err("another challenge".into());
        }
        if client["origin"] != origin {
            return Err(format!("the origin is {}", client["origin"]));
        }
        if client["crossOrigin"] != false {
            return Err("from another origin's frame".into());
        }
        if authenticator[..32] != Sha256::digest(rp_id.as_bytes())[..] {
            return Err("made for another relying party".into());
        }
        let flags = authenticator[32];
        if flags & PRESENT == 0 || flags & VERIFIED == 0 {
            return Err(format!("the user was not there or not verified: {flags:#x}"));
        }
        if flags & BACKED_UP != 0 && flags & BACKUP_ELIGIBLE == 0 {
            return Err("backed up without being allowed to".into());
        }
        if authenticator[33..37] != [0; 4] {
            return Err("the count is not zero".into());
        }
        Ok(())
    }

    /// Accepts a new passkey as a server would. Returns its ID and its public key (04, x, y).
    pub fn registered(answer: &Value, challenge: &[u8], origin: &str, rp_id: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
        let object = field(answer, "attestationObject");
        let object = read(&mut &object[..]);
        if *object.get(Item::Text("fmt".into())) != Item::Text("none".into()) || *object.get(Item::Text("attStmt".into())) != Item::Map(vec![]) {
            return Err("vouched for by someone".into());
        }
        let authenticator = object.get(Item::Text("authData".into())).bytes();
        check(answer, authenticator, "webauthn.create", challenge, origin, rp_id)?;
        if authenticator[32] & ATTESTED == 0 || authenticator[37..53] != AAGUID {
            return Err("no new key in it".into());
        }
        let length = u16::from_be_bytes([authenticator[53], authenticator[54]]) as usize;
        let id = authenticator[55..55 + length].to_vec();
        let mut rest = &authenticator[55 + length..];
        let key = read(&mut rest);
        if !rest.is_empty() {
            return Err("something follows the key".into());
        }
        let number = |n: i64| key.get(Item::Number(n));
        if (number(1), number(3), number(-1)) != (&Item::Number(2), &Item::Number(-7), &Item::Number(1)) {
            return Err("not a P-256 key for ES256".into());
        }
        let point = [&[4u8][..], number(-2).bytes(), number(-3).bytes()].concat();
        VerifyingKey::from_sec1_bytes(&point).map_err(|_| "the key is not on the curve")?;
        // What the answer repeats outside the attestation object must say the same.
        if answer["id"] != b64(&id) || answer["rawId"] != b64(&id) || answer["type"] != "public-key" {
            return Err("the ID is told two ways".into());
        }
        if field(answer, "authenticatorData") != authenticator || field(answer, "publicKey") != spki(&point) {
            return Err("the key is told two ways".into());
        }
        Ok((id, point))
    }

    /// Accepts a sign-in as a server would, with the public key it kept from the registration.
    pub fn signed_in(answer: &Value, key: &[u8], challenge: &[u8], origin: &str, rp_id: &str) -> Result<(), String> {
        let authenticator = field(answer, "authenticatorData");
        check(answer, &authenticator, "webauthn.get", challenge, origin, rp_id)?;
        // The signature is two ASN.1 integers; a server's library reads them back to r and s.
        let der = field(answer, "signature");
        if der[0] != 0x30 || der[1] as usize != der.len() - 2 {
            return Err("the signature is not a sequence".into());
        }
        let mut rest = &der[2..];
        let mut raw = Vec::new();
        for _ in 0..2 {
            let length = rest[1] as usize;
            let number = &rest[2..2 + length];
            if rest[0] != 2 || number[0] & 0x80 != 0 || (number.len() > 1 && number[0] == 0 && number[1] & 0x80 == 0) {
                return Err("the signature holds a badly written integer".into());
            }
            let number = &number[number.len().saturating_sub(32)..];
            raw.extend(std::iter::repeat_n(0, 32 - number.len()));
            raw.extend(number);
            rest = &rest[2 + length..];
        }
        let signature = Signature::from_slice(&raw).map_err(|e| e.to_string())?;
        let signed = [&authenticator[..], &Sha256::digest(field(answer, "clientDataJSON"))].concat();
        VerifyingKey::from_sec1_bytes(key).unwrap().verify(&signed, &signature).map_err(|_| "the signature is wrong".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::server::{Item, read, registered, signed_in};
    use super::*;

    fn creation(prf: Option<Option<Salts>>) -> Creation {
        Creation {
            rp_id: "example.com".into(),
            rp_name: "Example".into(),
            origin: "https://login.example.com".into(),
            user_id: vec![1, 2, 3],
            user_name: "wolfie".into(),
            display_name: "R3d Wolfie".into(),
            challenge: b"a challenge".to_vec(),
            exclude: vec![],
            cred_props: true,
            prf,
        }
    }

    fn assertion(challenge: &[u8]) -> Assertion {
        Assertion {
            rp_id: "example.com".into(),
            origin: "https://login.example.com".into(),
            challenge: challenge.into(),
            allow: vec![],
            prf: None,
            prf_by_credential: vec![],
        }
    }

    #[test]
    fn client_data_is_written_as_the_specification_says() {
        let data = client_data("webauthn.create", &[0xfb, 0xff, 0xfe], "https://example.com");
        assert_eq!(String::from_utf8(data).unwrap(), r#"{"type":"webauthn.create","challenge":"-__-","origin":"https://example.com","crossOrigin":false}"#);
    }

    #[test]
    fn authenticator_data_bytes() {
        let plain = authenticator_data("example.com", PRESENT | VERIFIED | BACKUP_ELIGIBLE | BACKED_UP, None);
        assert_eq!(plain.len(), 37);
        // SHA-256 of "example.com".
        assert_eq!(plain[..4], [0xa3, 0x79, 0xa6, 0xf6]);
        assert_eq!(plain[32], 0x1d);
        assert_eq!(plain[33..], [0, 0, 0, 0]);

        let key = cose_key(&[7; 32], &[9; 32]);
        assert_eq!(key.len(), 77);
        assert_eq!(key[..10], [0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        assert_eq!(key[42..45], [0x22, 0x58, 0x20]);
        let new = authenticator_data("example.com", ATTESTED | PRESENT, Some((&[5; 16], &key)));
        assert_eq!(new.len(), 37 + 16 + 2 + 16 + 77);
        assert_eq!(new[32], 0x41);
        assert_eq!(new[37..53], AAGUID);
        assert_eq!(new[53..55], [0, 16]);
        assert_eq!(new[55..71], [5; 16]);
        assert_eq!(new[71..], key[..]);
    }

    #[test]
    fn the_attestation_object_is_cbor_that_vouches_for_nothing() {
        let object = attestation_object(&[1, 2, 3]);
        assert_eq!(object, b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x43\x01\x02\x03");
        // Long enough to need a length of two bytes, as real ones are.
        let long = attestation_object(&[8; 300]);
        let read = read(&mut &long[..]);
        assert_eq!(read.get(Item::Text("authData".into())).bytes(), [8; 300]);
        assert_eq!(*read.get(Item::Text("fmt".into())), Item::Text("none".into()));
    }

    #[test]
    fn signatures_are_written_as_two_integers() {
        let mut raw = [0u8; 64];
        raw[31] = 0x7f;
        raw[32] = 0x80;
        // A small number loses its zeros; one that starts with a high bit gets a zero in front.
        let mut wanted = vec![0x30, 38, 0x02, 1, 0x7f, 0x02, 33, 0x00, 0x80];
        wanted.extend([0; 31]);
        assert_eq!(der_signature(&raw), wanted);
    }

    #[test]
    fn a_passkey_registers_and_signs_in_as_a_server_checks_it() {
        let request = creation(None);
        let (passkey, answer) = make(&request, 1_800_000_000);
        let (id, key) = registered(&answer, b"a challenge", "https://login.example.com", "example.com").unwrap();
        assert_eq!((b64(&id), id.len()), (passkey.id.clone(), 16));
        assert_eq!(answer["clientExtensionResults"], json!({ "credProps": { "rk": true } }));
        assert_eq!(answer["response"]["transports"], json!(["internal"]));
        assert_eq!((answer["response"]["publicKeyAlgorithm"].as_i64(), answer["authenticatorAttachment"].as_str()), (Some(-7), Some("platform")));
        assert_eq!((passkey.user_id.as_str(), passkey.created, passkey.alg), ("AQID", 1_800_000_000, -7));

        // Every check that makes a server refuse: another challenge, origin or relying party.
        assert!(registered(&answer, b"another", "https://login.example.com", "example.com").is_err());
        assert!(registered(&answer, b"a challenge", "https://example.com.evil.test", "example.com").is_err());
        assert!(registered(&answer, b"a challenge", "https://login.example.com", "login.example.com").is_err());

        let signed = assert(&passkey, &assertion(b"sign this")).unwrap();
        signed_in(&signed, &key, b"sign this", "https://login.example.com", "example.com").unwrap();
        assert_eq!(signed["response"]["userHandle"], "AQID");
        assert_eq!(signed["id"], passkey.id);
        assert_eq!(unb64(signed["response"]["authenticatorData"].as_str().unwrap()).unwrap()[32], 0x1d, "present, verified, synced; no new key");
        assert!(signed_in(&signed, &key, b"sign that", "https://login.example.com", "example.com").is_err());
        assert!(signed_in(&signed, &key, b"sign this", "https://example.com", "example.com").is_err());
        assert!(signed_in(&signed, &key, b"sign this", "https://login.example.com", "evil.test").is_err());
        // Another passkey's key does not open this one's account.
        let (_, other) = make(&request, 0);
        let (_, other_key) = registered(&other, b"a challenge", "https://login.example.com", "example.com").unwrap();
        assert!(signed_in(&signed, &other_key, b"sign this", "https://login.example.com", "example.com").is_err());
        // Nor does a signature that was changed on the way.
        let mut forged = signed.clone();
        forged["response"]["authenticatorData"] = b64(&authenticator_data("example.com", PRESENT | VERIFIED, None)).into();
        assert!(signed_in(&forged, &key, b"sign this", "https://login.example.com", "example.com").is_err());
        // Passkeys differ, and so do two signatures' challenges; a key never leaves in an answer.
        assert_ne!(make(&request, 0).0.key, passkey.key);
        assert!(!answer.to_string().contains(&passkey.key) && !signed.to_string().contains(&passkey.key));
    }

    #[test]
    fn relying_party_ids_must_belong_to_the_page() {
        let ok = |origin: &str, rp_id: &str| check_rp_id(origin, rp_id);
        assert_eq!(ok("https://example.com", "example.com").unwrap(), "https://example.com");
        assert_eq!(ok("https://login.example.com:8443/path?x", "example.com").unwrap(), "https://login.example.com:8443");
        assert_eq!(ok("https://a.b.example.co.uk", "example.co.uk").unwrap(), "https://a.b.example.co.uk");
        assert_eq!(ok("https://a.b.example.co.uk", "b.example.co.uk").unwrap(), "https://a.b.example.co.uk");
        assert_eq!(ok("http://localhost:3000", "localhost").unwrap(), "http://localhost:3000");
        assert_eq!(ok("https://xn--bcher-kva.example", "xn--bcher-kva.example").unwrap(), "https://xn--bcher-kva.example");
        // A site's own name is always its own, even where the public suffix list has it.
        assert!(ok("https://github.io", "github.io").is_ok());
        assert!(ok("https://www.ck", "www.ck").is_ok());

        for (origin, rp_id) in [
            // Suffixes nobody owns: the plain ones, those of two labels, and those with a star.
            ("https://example.com", "com"),
            ("https://example.co.uk", "co.uk"),
            ("https://example.co.uk", "uk"),
            ("https://someone.github.io", "github.io"),
            ("https://a.b.kawasaki.jp", "b.kawasaki.jp"),
            ("https://a.example.unknowntld", "unknowntld"),
            ("https://a.localhost", "localhost"),
            // Someone else's name, however alike.
            ("https://example.com", "login.example.com"),
            ("https://example.com", "evil.com"),
            ("https://evilexample.com", "example.com"),
            ("https://example.com.evil.test", "example.com"),
            ("https://example.com", "ample.com"),
            // Not a name written the one way names are.
            ("https://example.com", ""),
            ("https://example.com", "Example.com"),
            ("https://example.com", "example.com."),
            ("https://example.com", ".example.com"),
            ("https://example.com", "example.com:443"),
            ("https://example.com", "https://example.com"),
            ("https://example.com", "exa mple.com"),
            // Not a place for passkeys at all.
            ("http://example.com", "example.com"),
            ("http://127.0.0.1:8000", "127.0.0.1"),
            ("https://127.0.0.1", "127.0.0.1"),
            ("https://[::1]", "[::1]"),
            ("http://sub.localhost", "sub.localhost"),
            ("file:///home/someone/page.html", "localhost"),
            ("about:blank", "example.com"),
            ("null", "example.com"),
            ("", "example.com"),
        ] {
            assert_eq!(ok(origin, rp_id).unwrap_err().name, "SecurityError", "{origin} asked for {rp_id:?}");
        }
        // The exception to a starred rule can be registered, so pages below it may share it.
        assert!(ok("https://a.city.kawasaki.jp", "city.kawasaki.jp").is_ok());
    }

    #[test]
    fn prf_outputs() {
        // HMAC-SHA-256 of SHA-256("WebAuthn PRF" 00 salt), with the passkey's secret as the key.
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(&Sha256::digest(b"WebAuthn PRF\0salt")), hex(&Sha256::new().chain_update(b"WebAuthn PRF\0").chain_update(b"salt").finalize()));
        let mut mac = Hmac::<Sha256>::new_from_slice(&[1; 32]).unwrap();
        mac.update(&Sha256::digest(b"WebAuthn PRF\0salt"));
        assert_eq!(prf(&[1; 32], b"salt"), <[u8; 32]>::from(mac.finalize().into_bytes()));
        // RFC 4231's second test of HMAC-SHA-256 itself, so the line above is not all there is.
        let mut mac = Hmac::<Sha256>::new_from_slice(b"Jefe").unwrap();
        mac.update(b"what do ya want for nothing?");
        assert_eq!(hex(&mac.finalize().into_bytes()), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        assert_ne!(prf(&[1; 32], b"salt"), prf(&[2; 32], b"salt"));
        assert_ne!(prf(&[1; 32], b"salt"), prf(&[1; 32], b"pepper"));

        // When a passkey is made: asked for without salts, with them, and not at all.
        let salts = Salts { first: b"one".to_vec(), second: Some(b"two".to_vec()) };
        let (_, bare) = make(&creation(Some(None)), 0);
        assert_eq!(bare["clientExtensionResults"]["prf"], json!({ "enabled": true }));
        let (passkey, with) = make(&creation(Some(Some(salts.clone()))), 0);
        let secret = unb64(&passkey.prf).unwrap();
        let wanted = json!({ "first": b64(&prf(&secret, b"one")), "second": b64(&prf(&secret, b"two")) });
        assert_eq!(with["clientExtensionResults"]["prf"], json!({ "enabled": true, "results": wanted }));
        assert!(make(&creation(None), 0).1["clientExtensionResults"]["prf"].is_null());

        // When signing in: the same salts give the same secret every time, and a passkey named
        // in evalByCredential gets its own.
        let mut request = assertion(b"c");
        assert_eq!(assert(&passkey, &request).unwrap()["clientExtensionResults"], json!({}));
        request.prf = Some(salts);
        assert_eq!(assert(&passkey, &request).unwrap()["clientExtensionResults"]["prf"]["results"], wanted);
        request.prf_by_credential = vec![(vec![0; 16], Salts { first: b"x".to_vec(), second: None }), (unb64(&passkey.id).unwrap(), Salts { first: b"mine".to_vec(), second: None })];
        assert_eq!(assert(&passkey, &request).unwrap()["clientExtensionResults"]["prf"]["results"], json!({ "first": b64(&prf(&secret, b"mine")) }));
    }

    #[test]
    fn options_from_a_page_are_checked() {
        let good = json!({
            "rp": { "name": "Example" },
            "user": { "id": "AQID", "name": "wolfie", "displayName": "R3d" },
            "challenge": "Y2hhbGxlbmdl",
            "pubKeyCredParams": [{ "type": "public-key", "alg": -257 }, { "type": "public-key", "alg": -7 }],
            "excludeCredentials": [{ "type": "public-key", "id": "AAEC" }, { "type": "something-new", "id": 7 }],
            "extensions": { "credProps": true, "prf": {} },
        });
        let read = Creation::from_options("https://login.example.com/x", &good).unwrap();
        assert_eq!((read.rp_id.as_str(), read.origin.as_str()), ("login.example.com", "https://login.example.com"), "the page's own host unless it names another");
        assert_eq!((read.user_id, read.challenge, read.exclude), (vec![1, 2, 3], b"challenge".to_vec(), vec![vec![0, 1, 2]]));
        assert!(read.cred_props && read.prf == Some(None));

        let change = |path: &[&str], to: Value| {
            let mut options = good.clone();
            let mut at = &mut options;
            for key in path {
                at = &mut at[*key];
            }
            *at = to;
            Creation::from_options("https://login.example.com", &options).map(|read| read.rp_id).map_err(|e| e.name)
        };
        assert_eq!(change(&["rp", "id"], "example.com".into()), Ok("example.com".into()));
        assert_eq!(change(&["rp", "id"], "com".into()), Err("SecurityError"));
        assert_eq!(change(&["rp", "id"], "other.test".into()), Err("SecurityError"));
        assert_eq!(change(&["user", "id"], "".into()), Err("TypeError"));
        assert_eq!(change(&["user", "id"], b64(&[0; 65]).into()), Err("TypeError"));
        assert_eq!(change(&["user", "id"], "not base64!".into()), Err("TypeError"));
        assert_eq!(change(&["user", "name"], Value::Null), Err("TypeError"));
        assert_eq!(change(&["user", "displayName"], 5.into()), Err("TypeError"));
        assert_eq!(change(&["rp", "name"], Value::Null), Err("TypeError"));
        assert_eq!(change(&["challenge"], Value::Null), Err("TypeError"));
        assert_eq!(change(&["pubKeyCredParams"], Value::Null), Err("TypeError"));
        assert_eq!(change(&["pubKeyCredParams"], json!([])), Ok("login.example.com".into()));
        assert_eq!(change(&["pubKeyCredParams"], json!([{ "type": "public-key", "alg": -257 }])), Err("NotSupportedError"));
        assert_eq!(change(&["excludeCredentials"], "all".into()), Err("TypeError"));
        assert_eq!(change(&["extensions", "prf"], json!({ "evalByCredential": {} })), Err("NotSupportedError"));
        assert_eq!(Creation::from_options("http://login.example.com", &good).err().map(|e| e.name), Some("SecurityError"));
        // A name as long as a page likes is cut, not kept.
        let long = change(&["user", "name"], "n".repeat(5000).into());
        assert!(long.is_ok());
        let mut options = good.clone();
        options["user"]["name"] = "n".repeat(5000).into();
        assert_eq!(Creation::from_options("https://login.example.com", &options).unwrap().user_name.len(), LONGEST_NAME);

        let get = |options: Value| Assertion::from_options("https://login.example.com", &options).map_err(|e| e.name);
        let read = get(json!({ "challenge": "Yw", "rpId": "example.com", "allowCredentials": [{ "type": "public-key", "id": "AAEC" }],
            "extensions": { "prf": { "eval": { "first": "AQ" }, "evalByCredential": { "AAEC": { "first": "Ag", "second": "Aw" } } } } }))
        .unwrap();
        assert_eq!((read.rp_id.as_str(), read.allow, read.prf), ("example.com", vec![vec![0, 1, 2]], Some(Salts { first: vec![1], second: None })));
        assert_eq!(read.prf_by_credential, [(vec![0, 1, 2], Salts { first: vec![2], second: Some(vec![3]) })]);
        assert_eq!(get(json!({ "challenge": "Yw" })).unwrap().rp_id, "login.example.com");
        assert_eq!(get(json!({})).err(), Some("TypeError"));
        assert_eq!(get(json!({ "challenge": "Yw", "rpId": "co.uk" })).err(), Some("SecurityError"));
        assert_eq!(get(json!({ "challenge": "Yw", "extensions": { "prf": { "evalByCredential": { "AAEC": { "first": "Ag" } } } } })).err(), Some("NotSupportedError"));
        let unnamed = json!({ "challenge": "Yw", "allowCredentials": [{ "type": "public-key", "id": "AAEC" }], "extensions": { "prf": { "evalByCredential": { "BBBB": { "first": "Ag" } } } } });
        assert_eq!(get(unnamed).err(), Some("SyntaxError"));
    }

    /// Runs against libsecret's file backend: `scripts/headless.sh 60 cargo test passkeys_in_the_keyring -- --ignored`.
    #[gtk::test]
    #[ignore]
    fn passkeys_in_the_keyring() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        glib::MainContext::default().block_on(async {
            let (first, answer) = make(&creation(None), 1_800_000_000);
            let (_, key) = registered(&answer, b"a challenge", "https://login.example.com", "example.com").unwrap();
            let mut other = creation(None);
            (other.rp_id, other.user_name) = ("other.test".into(), "amy".into());
            let (second, _) = make(&other, 5);
            save(&first).await.unwrap();
            save(&second).await.unwrap();
            let all = list().await.unwrap();
            let entry = |p: &Passkey| Entry { id: p.id.clone(), rp_id: p.rp_id.clone(), user_name: p.user_name.clone(), created: p.created };
            assert_eq!(all, [entry(&first), entry(&second)]);
            assert_eq!(at("example.com").await.unwrap(), [entry(&first)]);
            assert!(at("com").await.unwrap().is_empty());
            // Logins and passkeys do not show up in each other's lists.
            assert!(crate::passwords::list().await.unwrap().is_empty());

            // What comes back from the keyring still signs.
            let request = assertion(b"c");
            assert_eq!(matching(&request).await.unwrap(), [entry(&first)]);
            let signed = sign_with(&request, &first.id).await.unwrap();
            signed_in(&signed, &key, b"c", "https://login.example.com", "example.com").unwrap();
            // Never with the passkey of another site, whatever ID is asked for.
            assert_eq!(sign_with(&request, &second.id).await.unwrap_err().name, "NotAllowedError");
            assert_eq!(sign_with(&request, "none").await.unwrap_err().name, "NotAllowedError");
            let mut named = assertion(b"c");
            named.allow = vec![vec![9; 16]];
            assert!(matching(&named).await.unwrap().is_empty());
            named.allow.push(unb64(&first.id).unwrap());
            assert_eq!(matching(&named).await.unwrap().len(), 1);

            // Saving again replaces, also under a new name, as sync does.
            let renamed = Passkey { user_name: "red".into(), ..first.clone() };
            save(&renamed).await.unwrap();
            assert_eq!(list().await.unwrap().iter().map(|e| e.user_name.as_str()).collect::<Vec<_>>(), ["red", "amy"]);
            assert_eq!(load(&first.id).await.unwrap().unwrap().key, first.key);
            delete(&first.id).await.unwrap();
            assert!(load(&first.id).await.unwrap().is_none());
            delete(&second.id).await.unwrap();
            assert!(list().await.unwrap().is_empty());
        });
    }
}
