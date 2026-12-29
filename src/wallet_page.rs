//! Payment cards and addresses on the Passwords & Autofill page: the page itself is shared with
//! the Windows version (widgets/src/wallet.rs); here is what it asks of this one.
use crate::preferences::Prefs;
use crate::wallet::{self, Address, Card, CardEntry};
use anyhow::Result;
use r3dbrowser_widgets::wallet::Host;

pub type Wallet = r3dbrowser_widgets::wallet::Wallet<Prefs>;

impl Host for Prefs {
    const KEPT: &'static str = "Kept in your system keyring";
    const CANNOT_READ: &'static str = "Cannot read the system keyring";
    const CARD_GONE: &'static str = "This card is no longer in the keyring";

    fn toast(&self, text: &str) {
        Prefs::toast(self, text);
    }

    fn toast_with(&self, text: &str, button: &str, clicked: impl Fn() + 'static) {
        Prefs::toast_with(self, text, button, clicked);
    }

    fn window(&self) -> gtk::Widget {
        self.window.clone().into()
    }

    async fn cards(&self) -> Result<Vec<CardEntry>> {
        wallet::cards().await
    }

    async fn card(&self, id: &str) -> Result<Option<Card>> {
        wallet::card(id).await
    }

    async fn save_card(&self, card: &Card) -> Result<()> {
        wallet::save_card(card).await
    }

    async fn delete_card(&self, id: &str) -> Result<()> {
        wallet::delete_card(id).await
    }

    async fn addresses(&self) -> Result<Vec<Address>> {
        wallet::addresses().await
    }

    async fn save_address(&self, address: &Address) -> Result<()> {
        wallet::save_address(address).await
    }

    async fn delete_address(&self, id: &str) -> Result<()> {
        wallet::delete_address(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, button, pause, until};
    use adw::prelude::*;
    use gtk::glib;

    /// The group with this title on the page that is open, rather than one made for the test.
    fn open_group(root: &gtk::Widget, title: &str) -> Option<adw::PreferencesGroup> {
        let mut children = std::iter::successors(root.first_child(), |c| c.next_sibling());
        children.find_map(|child| match child.downcast::<adw::PreferencesGroup>() {
            Ok(group) if group.title() == title => Some(group),
            Ok(_) => None,
            Err(child) => open_group(&child, title),
        })
    }

    fn has_row(root: &gtk::Widget, title: &str) -> bool {
        let mut children = std::iter::successors(root.first_child(), |c| c.next_sibling());
        children.any(|child| child.downcast_ref::<adw::ActionRow>().is_some_and(|row| row.title() == title) || has_row(&child, title))
    }

    /// The rows in a group, as title and subtitle.
    fn shown(group: &adw::PreferencesGroup, wallet: &Wallet) -> Vec<(String, String)> {
        let rows = wallet.rows.borrow();
        let mine = rows.iter().filter(|row| row.is_ancestor(group));
        mine.map(|row| (row.title().into(), row.subtitle().unwrap_or_default().into())).collect()
    }

    /// Runs with libsecret's file backend, as scripts/headless.sh sets it up.
    #[gtk::test]
    #[ignore]
    fn cards_and_addresses_are_kept_and_imported_over_settings() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        let home = data.path().join("home");
        // The import must find this made-up profile, never the real ones.
        unsafe { std::env::set_var("HOME", &home) };
        assert_eq!(glib::home_dir(), home);
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let prefs = crate::preferences::open(&browser, "passwords");
            until("the settings window", || prefs.window.is_mapped()).await;
            let (_page, manager) = crate::password_manager::manager(&prefs);
            let wallet = manager.wallet().clone();
            until("the cards and addresses to be read", || wallet.loaded()).await;
            assert_eq!(shown(&wallet.cards, &wallet), [("No cards yet".into(), String::new())]);

            // Adding: what is wrong is said, and the number never shows.
            let new = Card::default();
            assert!(wallet.store_card(&new, "R3d Wolfie", "4111 1111 1111 1112", "04/30").await.is_err());
            assert!(wallet.store_card(&new, "R3d Wolfie", "4111 1111 1111 1111", "30").await.is_err());
            wallet.store_card(&new, "R3d Wolfie", "4111 1111 1111 1111", "04/2090").await.unwrap();
            wallet.store_card(&new, "", "5555 5555 5555 4444", "1/20").await.unwrap();
            let visa = ("Visa •••• 1111".to_string(), "R3d Wolfie  ·  Expires 04/2090".to_string());
            let cards = [("Mastercard •••• 4444".to_string(), "Expired 01/2020".to_string()), visa.clone()];
            assert_eq!(shown(&wallet.cards, &wallet), cards);

            // Editing keeps the card, deleting can be undone.
            let entry = wallet::cards().await.unwrap().remove(1);
            let card = wallet::card(&entry.id).await.unwrap().unwrap();
            wallet.store_card(&card, "Red", &card.number, "05/91").await.unwrap();
            assert_eq!(shown(&wallet.cards, &wallet)[1].1, "Red  ·  Expires 05/2091");
            wallet.delete_card(&entry.id).await;
            assert_eq!(shown(&wallet.cards, &wallet).len(), 1);
            until("the offer to undo", || button(&prefs.window, "Undo").is_some()).await;
            button(&prefs.window, "Undo").unwrap().emit_clicked();
            until("the card to come back", || shown(&wallet.cards, &wallet).len() == 2).await;

            assert!(wallet.store_address(Address { city: "Cork".into(), ..Address::default() }).await.is_err());
            wallet.store_address(Address { name: "Red".into(), city: "Cork".into(), country: "IE".into(), ..Address::default() }).await.unwrap();
            assert_eq!(shown(&wallet.addresses, &wallet), [("Red".into(), "Cork, Ireland".into())]);

            // The dialogs are on the settings window. The one for a card fills in, number hidden.
            let row = wallet.rows.borrow()[1].clone();
            button(&row, "Edit").unwrap().emit_clicked();
            until("the card dialog", || prefs.window.visible_dialog().is_some_and(|d| d.title() == "Edit Card")).await;
            prefs.window.visible_dialog().unwrap().force_close();

            // So are the import and its result, and the page shows what was imported.
            let profile = home.join(".mozilla/firefox/made.up");
            std::fs::create_dir_all(&profile).unwrap();
            std::fs::write(profile.join("places.sqlite"), "").unwrap();
            let json = r#"{"addresses": [{"name": "Imported", "street-address": "2 Lane", "country": "FR"}]}"#;
            std::fs::write(profile.join("autofill-profiles.json"), json).unwrap();
            until("no dialog", || prefs.window.visible_dialog().is_none()).await;
            let open = open_group(prefs.window.upcast_ref(), "Addresses").unwrap();
            assert!(!has_row(open.upcast_ref(), "Imported"));
            WidgetExt::activate_action(&open, "logins.import-browser", None).unwrap();
            let dialog = prefs.window.visible_dialog().expect("the import is not over Settings");
            assert_eq!(dialog.title(), "Import");
            assert!(browser.window.visible_dialog().is_none(), "the import is behind Settings");
            pause(300).await;
            button(&dialog, "Import").unwrap().emit_clicked();
            until("the result", || prefs.window.visible_dialog().is_some_and(|d| d.is::<adw::AlertDialog>())).await;
            assert!(browser.window.visible_dialog().is_none());
            until("the imported address", || has_row(open.upcast_ref(), "Imported")).await;
            assert!(has_row(open.upcast_ref(), "Red"), "the list is read again as a whole");
        });
    }
}
