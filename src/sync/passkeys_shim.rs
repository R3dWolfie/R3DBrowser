//! TEMPORARY STAND-IN for `src/passkeys.rs`, which is being written on another branch.
//!
//! When merging: delete this file, remove `mod passkeys_shim` from `src/sync/mod.rs`, and change
//! the one `use super::passkeys_shim as passkeys;` in `src/sync/account.rs` to `use crate::passkeys;`.
//! The two functions below have exactly the signatures agreed for the real ones. Until then no
//! passkey can be made or used, and both say so.
use gtk::prelude::*;

#[derive(Debug)]
pub enum Error {
    NotAllowedError,
}

#[allow(clippy::too_many_arguments)]
pub async fn register(
    _parent: &gtk::Window,
    _rp_id: &str,
    _rp_name: &str,
    _origin: &str,
    _user_id: &[u8],
    _user_name: &str,
    _display_name: &str,
    _challenge: &[u8],
    _exclude: &[Vec<u8>],
) -> Result<serde_json::Value, Error> {
    Err(Error::NotAllowedError)
}

pub async fn authenticate(_parent: &gtk::Window, _rp_id: &str, _origin: &str, _challenge: &[u8], _allow: &[Vec<u8>]) -> Result<serde_json::Value, Error> {
    let _ = _parent.is_visible();
    Err(Error::NotAllowedError)
}
