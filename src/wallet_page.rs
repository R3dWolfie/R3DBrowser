//! Payment cards and addresses on the Passwords & Autofill page. A card's number is read from the
//! keyring when the card is edited; the list only knows how it ends.
use crate::password_manager::icon_button;
use crate::preferences::Prefs;
use crate::wallet::{self, Address, Card, CardEntry};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{glib, pango};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub struct Wallet {
    prefs: Weak<Prefs>,
    cards: adw::PreferencesGroup,
    addresses: adw::PreferencesGroup,
    /// What the groups show now.
    rows: RefCell<Vec<adw::ActionRow>>,
}

impl Wallet {
    /// Adds both groups to the page. They fill in a moment.
    pub fn new(prefs: &Rc<Prefs>, page: &adw::PreferencesPage) -> Rc<Self> {
        let this = Rc::new(Self {
            prefs: Rc::downgrade(prefs),
            cards: prefs.group(page, "Payment Cards", "Kept in your system keyring. Security codes are never saved"),
            addresses: prefs.group(page, "Addresses", "Kept in your system keyring"),
            rows: RefCell::default(),
        });
        let add = |group: &adw::PreferencesGroup, what: &str, run: fn(&Rc<Self>)| {
            let add = gtk::Button::builder().label("Add").tooltip_text(what).valign(gtk::Align::Center).build();
            add.connect_clicked(clone!(
                #[weak]
                this,
                move |_| run(&this)
            ));
            group.set_header_suffix(Some(&add));
        };
        add(&this.cards, "Add a card", |this| this.edit_card(None));
        add(&this.addresses, "Add an address", |this| this.edit_address(None));
        glib::spawn_future_local(clone!(
            #[strong]
            this,
            async move { this.reload().await }
        ));
        this
    }

    #[cfg(test)]
    pub fn loaded(&self) -> bool {
        !self.rows.borrow().is_empty()
    }

    fn toast(&self, text: &str) {
        if let Some(prefs) = self.prefs.upgrade() {
            prefs.toast(text);
        }
    }

    /// Reads both lists again and shows them.
    pub async fn reload(self: &Rc<Self>) {
        let (cards, addresses) = match (wallet::cards().await, wallet::addresses().await) {
            (Ok(cards), Ok(addresses)) => (cards, addresses),
            (Err(e), _) | (_, Err(e)) => return self.toast(&format!("Cannot read the system keyring: {e:#}")),
        };
        for row in self.rows.take() {
            if let Some(group) = row.ancestor(adw::PreferencesGroup::static_type()).and_downcast::<adw::PreferencesGroup>() {
                group.remove(&row);
            }
        }
        let empty = |text: &str| adw::ActionRow::builder().title(text).css_classes(["dim-label"]).build();
        let mut rows = Vec::new();
        let mut show = |group: &adw::PreferencesGroup, mut list: Vec<adw::ActionRow>, nothing: &str| {
            if list.is_empty() {
                list.push(empty(nothing));
            }
            list.iter().for_each(|row| group.add(row));
            rows.extend(list);
        };
        show(&self.cards, cards.into_iter().map(|c| self.card_row(c)).collect(), "No cards yet");
        show(&self.addresses, addresses.into_iter().map(|a| self.address_row(a)).collect(), "No addresses yet");
        self.rows.replace(rows);
    }

    fn row(title: &str, subtitle: &str) -> (adw::ActionRow, gtk::Button, gtk::Button) {
        let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
        let (edit, delete) = (icon_button("document-edit-symbolic", "Edit"), icon_button("user-trash-symbolic", "Delete"));
        row.add_suffix(&edit);
        row.add_suffix(&delete);
        (row, edit, delete)
    }

    fn card_row(self: &Rc<Self>, card: CardEntry) -> adw::ActionRow {
        let gone = wallet::expired(card.month, card.year);
        let until = match card.month {
            0 => String::new(),
            month => format!("{} {month:02}/{}", if gone { "Expired" } else { "Expires" }, card.year),
        };
        let subtitle = [card.name.as_str(), &until].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("  ·  ");
        let (row, edit, delete) = Self::row(&format!("{} •••• {}", card.brand, card.last4), &subtitle);
        if gone {
            row.add_prefix(&gtk::Image::builder().icon_name("dialog-warning-symbolic").tooltip_text("This card has expired").css_classes(["warning"]).build());
        }
        let id = Rc::new(card.id);
        edit.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            id,
            move |_| {
                let id = id.clone();
                glib::spawn_future_local(async move {
                    match wallet::card(&id).await {
                        Ok(Some(card)) => this.edit_card(Some(card)),
                        Ok(None) => this.toast("This card is no longer in the keyring"),
                        Err(e) => this.toast(&format!("Cannot read the system keyring: {e:#}")),
                    }
                });
            }
        ));
        delete.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let id = id.clone();
                glib::spawn_future_local(async move { this.delete_card(&id).await });
            }
        ));
        row
    }

    fn address_row(self: &Rc<Self>, address: Address) -> adw::ActionRow {
        let title = [&address.name, &address.organization, &address.street].into_iter().find(|t| !t.is_empty());
        let title = title.map_or("No name", |t| t.lines().next().unwrap_or_default());
        let (row, edit, delete) = Self::row(title, &summary(&address));
        row.set_subtitle_lines(2);
        edit.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            address,
            move |_| this.edit_address(Some(address.clone()))
        ));
        delete.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let address = address.clone();
                glib::spawn_future_local(async move { this.delete_address(address).await });
            }
        ));
        row
    }

    /// Deletes a card, and offers to bring it back.
    pub async fn delete_card(self: &Rc<Self>, id: &str) {
        let card = wallet::card(id).await.ok().flatten();
        if let Err(e) = wallet::delete_card(id).await {
            return self.toast(&format!("Could not delete the card: {e:#}"));
        }
        self.reload().await;
        let Some(card) = card else { return };
        let what = format!("Deleted the card ending in {}", wallet::last4(&card.number));
        self.offer_undo(&what, move || {
            let card = card.clone();
            async move { wallet::save_card(&card).await }
        });
    }

    pub async fn delete_address(self: &Rc<Self>, address: Address) {
        if let Err(e) = wallet::delete_address(&address.id).await {
            return self.toast(&format!("Could not delete the address: {e:#}"));
        }
        self.reload().await;
        self.offer_undo("Deleted the address", move || {
            let address = address.clone();
            async move { wallet::save_address(&address).await }
        });
    }

    fn offer_undo<F: Future<Output = anyhow::Result<()>> + 'static>(self: &Rc<Self>, what: &str, restore: impl Fn() -> F + 'static) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let this = Rc::downgrade(self);
        prefs.toast_with(what, "Undo", move || {
            let (this, restored) = (this.clone(), restore());
            glib::spawn_future_local(async move {
                let Some(this) = this.upgrade() else { return };
                if let Err(e) = restored.await {
                    this.toast(&format!("{e:#}"));
                }
                this.reload().await;
            });
        });
    }

    /// Stores a card as typed, in place of `old` if that is given. `Err` says what to tell the user.
    pub async fn store_card(self: &Rc<Self>, old: &Card, name: &str, number: &str, expires: &str) -> Result<(), String> {
        if !wallet::valid_number(number) {
            return Err("That is not a card number. A digit is missing or wrong".into());
        }
        let (month, year) = wallet::expiry(expires).ok_or("Type the expiry date as on the card, such as 04/30")?;
        let card = Card { id: old.id.clone(), name: name.trim().into(), number: number.into(), month, year };
        wallet::save_card(&card).await.map_err(|e| format!("{e:#}"))?;
        self.reload().await;
        Ok(())
    }

    /// Asks for a new card, or for changes to one.
    fn edit_card(self: &Rc<Self>, old: Option<Card>) {
        let title = if old.is_some() { "Edit Card" } else { "Add Card" };
        let old = old.unwrap_or_default();
        let number = adw::PasswordEntryRow::builder().title("Card number").text(&old.number).input_purpose(gtk::InputPurpose::Digits).build();
        let expires = adw::EntryRow::builder().title("Expires (month/year)").build();
        if old.month > 0 {
            expires.set_text(&format!("{:02}/{}", old.month, old.year));
        }
        let name = adw::EntryRow::builder().title("Name on card").text(&old.name).build();
        let form = Form::new(title, &[number.upcast_ref(), expires.upcast_ref(), name.upcast_ref()]);
        let hint = "The security code is never saved. Type it when you pay.";
        let check = clone!(
            #[weak(rename_to = verdict)]
            form.verdict,
            move |expires: &adw::EntryRow| match wallet::expiry(&expires.text()) {
                Some((month, year)) if wallet::expired(month, year) => say(&verdict, "This card has expired.", "warning"),
                _ => say(&verdict, hint, "dim-label"),
            }
        );
        check(&expires);
        expires.connect_changed(check);
        let this = self.clone();
        form.run(self, "Card saved", move || {
            let (this, old) = (this.clone(), old.clone());
            let (name, number, expires) = (name.text(), number.text(), expires.text());
            async move { this.store_card(&old, &name, &number, &expires).await }
        });
    }

    pub async fn store_address(self: &Rc<Self>, address: Address) -> Result<(), String> {
        if address.name.is_empty() && address.organization.is_empty() && address.street.is_empty() {
            return Err("An address needs a name or a street".into());
        }
        wallet::save_address(&address).await.map_err(|e| format!("{e:#}"))?;
        self.reload().await;
        Ok(())
    }

    /// Asks for a new address, or for changes to one.
    fn edit_address(self: &Rc<Self>, old: Option<Address>) {
        let title = if old.is_some() { "Edit Address" } else { "Add Address" };
        let old = old.unwrap_or_else(|| Address { country: home_country(), ..Address::default() });
        let field = |title: &str, text: &str| adw::EntryRow::builder().title(title).text(text).build();
        let (first, rest) = old.street.split_once('\n').unwrap_or((&old.street, ""));
        let fields = [
            field("Name", &old.name),
            field("Organization", &old.organization),
            field("Street address", first),
            field("Flat, floor or building", &rest.replace('\n', ", ")),
            field("Town or city", &old.city),
            field("County, state or province", &old.region),
            field("Postcode", &old.postcode),
            field("Phone", &old.phone),
            field("E-mail", &old.email),
        ];
        let codes: Vec<&str> = std::iter::once("").chain(wallet::countries().map(|c| c.0)).collect();
        let names: Vec<&str> = std::iter::once("Not set").chain(wallet::countries().map(|c| c.1)).collect();
        let country = adw::ComboRow::builder()
            .title("Country")
            .model(&gtk::StringList::new(&names))
            .expression(gtk::PropertyExpression::new(gtk::StringObject::static_type(), gtk::Expression::NONE, "string"))
            .enable_search(true)
            .search_match_mode(gtk::StringFilterMatchMode::Substring)
            .selected(codes.iter().position(|code| *code == old.country).unwrap_or_default() as u32)
            .build();
        let mut rows: Vec<&gtk::Widget> = fields.iter().map(|f| f.upcast_ref()).collect();
        rows.insert(7, country.upcast_ref());
        let form = Form::new(title, &rows);
        let this = self.clone();
        form.run(self, "Address saved", move || {
            let [name, organization, first, rest, city, region, postcode, phone, email] = fields.each_ref().map(|f| f.text().trim().to_string());
            let street = [first, rest].into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
            let country = codes[country.selected() as usize].to_string();
            let address = Address { id: old.id.clone(), name, organization, street, city, region, postcode, country, phone, email };
            let this = this.clone();
            async move { this.store_address(address).await }
        });
    }
}

/// The address on one line, without its name.
fn summary(address: &Address) -> String {
    let country = wallet::countries().find(|c| c.0 == address.country).map_or(address.country.as_str(), |c| c.1);
    let street = address.street.replace('\n', ", ");
    let parts = [&street, &address.city, &address.region, &address.postcode, country];
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(", ")
}

/// The country of the system's language settings: "IE" for `en_IE.UTF-8`.
fn home_country() -> String {
    let language = glib::language_names().first().cloned().unwrap_or_default();
    let code = language.split_once('_').and_then(|(_, rest)| rest.get(..2)).unwrap_or_default();
    wallet::countries().find(|c| c.0 == code).map_or("", |c| c.0).into()
}

fn say(verdict: &gtk::Label, text: &str, class: &str) {
    verdict.set_label(text);
    verdict.set_css_classes(&["caption", class]);
}

/// A small dialog with fields, Cancel and Save, and a line for what is wrong.
struct Form {
    dialog: adw::Dialog,
    save: gtk::Button,
    verdict: gtk::Label,
    first: gtk::Widget,
}

impl Form {
    fn new(title: &str, rows: &[&gtk::Widget]) -> Self {
        let verdict = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).margin_top(8).margin_start(4).css_classes(["caption"]).build();
        let group = adw::PreferencesGroup::new();
        rows.iter().for_each(|row| group.add(*row));
        group.add(&verdict);
        let save = gtk::Button::builder().label("Save").css_classes(["suggested-action"]).build();
        let cancel = gtk::Button::builder().label("Cancel").build();
        let header = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
        header.pack_start(&cancel);
        header.pack_end(&save);
        let page = adw::PreferencesPage::new();
        page.add(&group);
        let toolbar = adw::ToolbarView::builder().content(&page).build();
        toolbar.add_top_bar(&header);
        let dialog = adw::Dialog::builder().title(title).content_width(460).child(&toolbar).default_widget(&save).build();
        cancel.connect_clicked(clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        Self { dialog, save, verdict, first: rows[0].clone() }
    }

    /// Shows the form. Save runs `store`, and closes it unless that says what is wrong.
    fn run<F: Future<Output = Result<(), String>> + 'static>(&self, wallet: &Rc<Wallet>, saved: &'static str, store: impl Fn() -> F + 'static) {
        let Some(prefs) = wallet.prefs.upgrade() else { return };
        let (dialog, verdict, weak_prefs) = (self.dialog.downgrade(), self.verdict.downgrade(), Rc::downgrade(&prefs));
        self.save.connect_clicked(move |_| {
            let (dialog, verdict, prefs, stored) = (dialog.clone(), verdict.clone(), weak_prefs.clone(), store());
            glib::spawn_future_local(async move {
                let result = stored.await;
                let (Some(dialog), Some(verdict)) = (dialog.upgrade(), verdict.upgrade()) else { return };
                match result {
                    Ok(()) => {
                        dialog.close();
                        if let Some(prefs) = prefs.upgrade() {
                            prefs.toast(saved);
                        }
                    }
                    Err(why) => say(&verdict, &why, "error"),
                }
            });
        });
        self.dialog.present(Some(&prefs.window));
        self.first.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, button, pause, until};

    #[test]
    fn addresses_fit_on_one_line() {
        let address = Address { street: "1 Road\nFlat 2".into(), city: "Cork".into(), country: "IE".into(), ..Address::default() };
        assert_eq!(summary(&address), "1 Road, Flat 2, Cork, Ireland");
        assert_eq!(summary(&Address { country: "ZZ".into(), ..Address::default() }), "ZZ");
    }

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
