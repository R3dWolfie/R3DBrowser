//! What the updaters of both versions share: version numbers, the key releases are signed with,
//! and what a signature says it is for. Fetching a release and putting it in place is each
//! version's own.
use anyhow::{Context, Result, ensure};
use minisign_verify::{PublicKey, Signature};

/// Made by scripts/make-update-key.sh. While it holds no key, updating is off.
pub const PUBLIC_KEY: &str = include_str!("../../data/update.pub");
pub const RELEASES: &str = "https://github.com/R3dWolfie/R3DBrowser/releases";

pub type Version = (u32, u32, u32);

/// `1.2.3`, and nothing else: test builds and release candidates are never installed.
pub fn version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(|p| p.parse().ok().filter(|_| !p.starts_with('+')));
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

pub fn show((major, minor, patch): Version) -> String {
    format!("{major}.{minor}.{patch}")
}

/// The key from a minisign public key file: its last line that is not a comment.
pub fn public_key(file: &str) -> Option<PublicKey> {
    let line = file.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.contains(' ') && !l.starts_with('#'))?;
    PublicKey::from_base64(line).ok()
}

/// Releases are signed with the comment `version:1.2.3 file:R3DBrowser-linux-x86_64`. The file
/// name stops a release for another kind of computer from being passed off as ours.
pub fn signed_version(signature: &Signature, asset: &str) -> Result<Version> {
    let comment = signature.trusted_comment();
    let field = |name: &str| comment.split(' ').find_map(|part| part.strip_prefix(name));
    ensure!(field("file:") == Some(asset), "the signature is for another file: {comment}");
    field("version:").and_then(version).with_context(|| format!("the signature names no version: {comment}"))
}
