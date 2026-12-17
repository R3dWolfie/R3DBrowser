//! Makes the key that releases are signed with, and signs them. Signatures are in minisign's
//! format, so anyone can check a download with `minisign -V -p data/update.pub -m FILE`.
//!
//!     cargo run --example release -- key FILE     once: the secret key goes to FILE,
//!                                                 the public one to data/update.pub
//!     cargo run --example release -- sign FILES   with the secret key in $UPDATE_SIGNING_KEY
use anyhow::{Context, Result, bail, ensure};
use minisign::{KeyAlgorithm, KeyPair, SecretKeyBox};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

/// Read from the directory it is run in, the top of the repository.
const PUBLIC_KEY: &str = "data/update.pub";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["key", secret] => make_key(secret),
        ["sign", _, ..] => sign(&args[1..]),
        _ => bail!("usage: release key FILE | release sign FILES"),
    }
}

fn make_key(secret: &str) -> Result<()> {
    // Installed copies only accept the key they were built with. Replacing it would cut every
    // one of them off from updates, so that is never done by accident.
    let has_key = std::fs::read_to_string(PUBLIC_KEY)?.lines().any(|l| !l.trim().is_empty() && !l.starts_with('#'));
    ensure!(!has_key, "data/update.pub already holds a key; installed copies depend on it");
    let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519)?;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(secret).context(secret.to_string())?;
    file.write_all(keys.sk.to_box(Some("R3DBrowser release key. Keep it secret."))?.into_string().as_bytes())?;
    std::fs::write(PUBLIC_KEY, keys.pk.to_box()?.into_string())?;
    Ok(())
}

fn sign(files: &[String]) -> Result<()> {
    let secret = std::env::var("UPDATE_SIGNING_KEY").context("$UPDATE_SIGNING_KEY is not set")?;
    let secret = SecretKeyBox::from_string(secret.trim())?.into_unencrypted_secret_key()?;
    let public = minisign_verify::PublicKey::decode(std::fs::read_to_string(PUBLIC_KEY)?.trim())
        .ok()
        .context("data/update.pub holds no key")?;
    for path in files {
        let content = std::fs::read(path).context(path.clone())?;
        let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).context("a file name")?;
        // The updater reads this comment, which the signature covers: it refuses a release
        // that is not newer than itself, or that is another file under this one's name.
        let comment = format!("version:{} file:{name}", env!("CARGO_PKG_VERSION"));
        let signature = minisign::sign(None, &secret, &content[..], Some(&comment), None)?.into_string();
        // Checked the way the browser will, against the key the browser has. A release signed
        // with any other key would be refused by every installed copy.
        let decoded = minisign_verify::Signature::decode(&signature).ok().context("unreadable signature")?;
        ensure!(public.verify(&content, &decoded, false).is_ok(), "$UPDATE_SIGNING_KEY is not the key in data/update.pub");
        std::fs::write(format!("{path}.minisig"), signature)?;
        println!("signed {name} ({comment})");
    }
    Ok(())
}
