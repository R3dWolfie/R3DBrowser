//! R3D accounts and sync in the settings: the Sync page, and the dialogs it opens.
pub mod dialogs;
mod page;

use anyhow::{Result, bail};
pub use page::page;
use r3dbrowser_core::sync;
use std::rc::Rc;

/// What the page and its dialogs ask of a version of the browser beyond what sync itself does.
pub trait Host: sync::Host {
    /// What it syncs, for "Keep your ... the same on all your computers".
    const WHAT: &'static str;
    /// Puts a secret on the clipboard for a short while. Returns whether it is there.
    fn copy_secret(&self, button: &gtk::Button, secret: &str) -> bool;
    /// Returns whether the synced data still has to be unlocked. This and the next are only
    /// offered by a version with passkeys among its `KINDS`.
    fn sign_in_with_passkey(self: &Rc<Self>, _over: &gtk::Window) -> impl Future<Output = Result<bool>> {
        async { bail!("This version has no passkeys.") }
    }
    /// Makes a passkey and adds it to the account.
    fn add_passkey(self: &Rc<Self>, _over: &gtk::Window, _password: &str) -> impl Future<Output = Result<()>> {
        async { bail!("This version has no passkeys.") }
    }
}

fn has_passkeys<H: Host>() -> bool {
    H::KINDS.contains(&sync::merge::Kind::Passkeys)
}
