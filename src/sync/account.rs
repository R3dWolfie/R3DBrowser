//! What only this version can do with an account: sign in with a passkey, and make one for it.
//! Everything else is in `core/src/sync/account.rs`.
use crate::app::App;
use crate::passkeys::Keyring;
use anyhow::Result;
use gtk::prelude::*;
pub use r3dbrowser_core::sync::account::*;
use r3dbrowser_widgets::passkeys as asking;
use std::rc::Rc;

/// Signs in with a passkey kept by this browser. Returns whether the synced data still has to
/// be unlocked with the password or the recovery key.
pub async fn sign_in_with_passkey(app: &Rc<App>, window: &gtk::Window) -> Result<bool> {
    asking::sign_in_account(app, &Keyring, Some(window.upcast_ref())).await
}

/// Makes a passkey in this browser and adds it to the account.
pub async fn add_passkey(app: &Rc<App>, window: &gtk::Window, password: &str) -> Result<()> {
    asking::add_to_account(app, &Keyring, Some(window.upcast_ref()), password).await
}
