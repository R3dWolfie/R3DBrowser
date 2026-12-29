//! R3D accounts and sync as this version has them: secrets and logins in the system keyring,
//! passkeys, cards and addresses besides, and tabs that arrive shown on the desktop too. What sync
//! does is in `core/src/sync/`, its page and dialogs are in `widgets/src/sync/`.
pub mod account;
pub mod api;
mod collections;
pub mod devices;
mod keyring;
#[cfg(test)]
mod tests;

use crate::app::App;
use crate::history::Places;
use crate::passwords::Entry;
use crate::settings::Settings;
use anyhow::Result;
use gtk::prelude::*;
use r3dbrowser_core::sync::collections::{Item, Logins};
use r3dbrowser_core::sync::merge::Kind;
use r3dbrowser_core::sync::secrets::Secrets;
pub use r3dbrowser_core::sync::{Sync, changed, other_devices, run, signed_in, start};
use r3dbrowser_core::sync::Host;
use serde_json::Value;
use std::cell::Ref;
use std::path::Path;
use std::rc::Rc;

impl Host for App {
    type Client = api::Http;
    const KINDS: &'static [Kind] = &[Kind::Bookmarks, Kind::History, Kind::Logins, Kind::Passkeys, Kind::Cards, Kind::Addresses, Kind::Tabs];

    fn sync(&self) -> &Sync {
        &self.sync
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    fn change(&self, edit: impl FnOnce(&mut Settings)) {
        App::change(self, edit);
    }

    fn places(&self) -> &Rc<Places> {
        &self.places
    }

    fn toast(&self, text: &str) {
        App::toast(self, text);
    }

    async fn load_secrets(&self) -> Result<Option<Secrets>> {
        keyring::load().await
    }

    async fn save_secrets(&self, secrets: &Secrets) -> Result<()> {
        keyring::save(secrets).await
    }

    async fn clear_secrets(&self) -> Result<()> {
        keyring::clear().await
    }

    async fn logins(&self) -> Result<Logins> {
        collections::logins().await
    }

    async fn change_logins(&self, changes: Vec<(Entry, Option<String>)>) -> Result<()> {
        collections::change_logins(changes).await
    }

    async fn read(&self, kind: Kind) -> Result<Vec<Item>> {
        collections::read(kind).await
    }

    async fn apply(&self, kind: Kind, changes: Vec<(String, Option<Value>)>) -> Result<()> {
        collections::apply(kind, changes).await
    }

    fn open_tabs(&self) -> Vec<(String, String)> {
        let windows = self.windows.borrow().clone();
        // The browser's own windows: not private ones, and not apps.
        windows.iter().filter(|w| w.normal()).flat_map(|w| w.open_pages()).collect()
    }

    fn show_tabs(self: &Rc<Self>, tabs: &[(String, devices::SentTab)], left: usize) {
        devices::announce(self, tabs, left);
    }
}

impl r3dbrowser_widgets::sync::Host for App {
    const WHAT: &'static str = "bookmarks, history, passwords, cards, addresses and tabs";

    fn copy_secret(&self, button: &gtk::Button, secret: &str) -> bool {
        crate::password_manager::copy_secret(&button.clipboard(), secret);
        true
    }

    async fn sign_in_with_passkey(self: &Rc<Self>, over: &gtk::Window) -> Result<bool> {
        account::sign_in_with_passkey(self, over).await
    }

    async fn add_passkey(self: &Rc<Self>, over: &gtk::Window, password: &str) -> Result<()> {
        account::add_passkey(self, over, password).await
    }
}
