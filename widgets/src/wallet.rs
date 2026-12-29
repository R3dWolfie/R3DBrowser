//! Payment cards and addresses, as two groups on the page with the passwords. A card's number is
//! read from where it is kept when the card is edited; the list only knows how it ends.
use adw::prelude::*;
use r3dbrowser_core::wallet::{self, Address, Card, CardEntry};
use gtk::glib::clone;
use anyhow::Result;
use gtk::{glib, pango};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// The settings around the two groups, and where a version keeps what they show.
pub trait Host: Sized + 'static {
    /// Where they are kept, as the groups say it: "Kept in your system keyring".
    const KEPT: &'static str;
    /// What begins the message when they cannot be read: "Cannot read the system keyring".
    const CANNOT_READ: &'static str;
    /// Said of a card that was deleted elsewhere while its row was shown.
    const CARD_GONE: &'static str;

    fn toast(&self, text: &str);
    /// A message with a button, as for "Undo".
    fn toast_with(&self, text: &str, button: &str, clicked: impl Fn() + 'static);
    /// The window the forms open over.
    fn window(&self) -> gtk::Widget;

    /// Every card, without its number.
    fn cards(&self) -> impl Future<Output = Result<Vec<CardEntry>>>;
    fn card(&self, id: &str) -> impl Future<Output = Result<Option<Card>>>;
    /// Adds a card, or replaces the one with the same id or, for a new one, the same number.
    fn save_card(&self, card: &Card) -> impl Future<Output = Result<()>>;
    fn delete_card(&self, id: &str) -> impl Future<Output = Result<()>>;
    fn addresses(&self) -> impl Future<Output = Result<Vec<Address>>>;
    /// Adds an address, or replaces the one with the same id.
    fn save_address(&self, address: &Address) -> impl Future<Output = Result<()>>;
    fn delete_address(&self, id: &str) -> impl Future<Output = Result<()>>;
}

pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).valign(gtk::Align::Center).css_classes(["flat"]).build()
}

pub struct Wallet<H: Host> {
    host: Weak<H>,
    pub cards: adw::PreferencesGroup,
    pub addresses: adw::PreferencesGroup,
    /// What the groups show now.
    pub rows: RefCell<Vec<adw::ActionRow>>,
}

impl<H: Host> Wallet<H> {
    /// Adds both groups to the page. They fill in a moment.
    pub fn new(host: &Rc<H>, page: &adw::PreferencesPage) -> Rc<Self> {
        let group = |title: &str, description: &str| {
            let group = adw::PreferencesGroup::builder().title(title).description(description).build();
            page.add(&group);
            group
        };
        let this = Rc::new(Self {
            host: Rc::downgrade(host),
            cards: group("Payment Cards", &format!("{}. Security codes are never saved", H::KEPT)),
            addresses: group("Addresses", H::KEPT),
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

    /// Whether both lists were read and are shown.
    pub fn loaded(&self) -> bool {
        !self.rows.borrow().is_empty()
    }

    fn toast(&self, text: &str) {
        if let Some(host) = self.host.upgrade() {
            host.toast(text);
        }
    }

    /// Reads both lists again and shows them.
    pub async fn reload(self: &Rc<Self>) {
        let Some(host) = self.host.upgrade() else { return };
        let (cards, addresses) = match (host.cards().await, host.addresses().await) {
            (Ok(cards), Ok(addresses)) => (cards, addresses),
            (Err(e), _) | (_, Err(e)) => return self.toast(&format!("{}: {e:#}", H::CANNOT_READ)),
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
                    let Some(host) = this.host.upgrade() else { return };
                    match host.card(&id).await {
                        Ok(Some(card)) => this.edit_card(Some(card)),
                        Ok(None) => this.toast(H::CARD_GONE),
                        Err(e) => this.toast(&format!("{}: {e:#}", H::CANNOT_READ)),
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
        let (row, edit, delete) = Self::row(title, &wallet::summary(&address));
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
        let Some(host) = self.host.upgrade() else { return };
        let card = host.card(id).await.ok().flatten();
        if let Err(e) = host.delete_card(id).await {
            return self.toast(&format!("Could not delete the card: {e:#}"));
        }
        self.reload().await;
        let Some(card) = card else { return };
        let what = format!("Deleted the card ending in {}", wallet::last4(&card.number));
        let host = self.host.clone();
        self.offer_undo(&what, move || {
            let (host, card) = (host.clone(), card.clone());
            async move {
                match host.upgrade() {
                    Some(host) => host.save_card(&card).await,
                    None => Ok(()),
                }
            }
        });
    }

    pub async fn delete_address(self: &Rc<Self>, address: Address) {
        let Some(host) = self.host.upgrade() else { return };
        if let Err(e) = host.delete_address(&address.id).await {
            return self.toast(&format!("Could not delete the address: {e:#}"));
        }
        self.reload().await;
        let host = self.host.clone();
        self.offer_undo("Deleted the address", move || {
            let (host, address) = (host.clone(), address.clone());
            async move {
                match host.upgrade() {
                    Some(host) => host.save_address(&address).await,
                    None => Ok(()),
                }
            }
        });
    }

    fn offer_undo<F: Future<Output = anyhow::Result<()>> + 'static>(self: &Rc<Self>, what: &str, restore: impl Fn() -> F + 'static) {
        let Some(host) = self.host.upgrade() else { return };
        let this = Rc::downgrade(self);
        host.toast_with(what, "Undo", move || {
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
    pub async fn store_card(self: &Rc<Self>, old: &Card, name: &str, number: &str, expires: &str) -> std::result::Result<(), String> {
        if !wallet::valid_number(number) {
            return Err("That is not a card number. A digit is missing or wrong".into());
        }
        let (month, year) = wallet::expiry(expires).ok_or("Type the expiry date as on the card, such as 04/30")?;
        let card = Card { id: old.id.clone(), name: name.trim().into(), number: number.into(), month, year };
        let host = self.host.upgrade().ok_or("The settings were closed")?;
        host.save_card(&card).await.map_err(|e| format!("{e:#}"))?;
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

    pub async fn store_address(self: &Rc<Self>, address: Address) -> std::result::Result<(), String> {
        if address.name.is_empty() && address.organization.is_empty() && address.street.is_empty() {
            return Err("An address needs a name or a street".into());
        }
        let host = self.host.upgrade().ok_or("The settings were closed")?;
        host.save_address(&address).await.map_err(|e| format!("{e:#}"))?;
        self.reload().await;
        Ok(())
    }

    /// Asks for a new address, or for changes to one.
    fn edit_address(self: &Rc<Self>, old: Option<Address>) {
        let title = if old.is_some() { "Edit Address" } else { "Add Address" };
        let old = old.unwrap_or_else(|| Address { country: wallet::home_country(), ..Address::default() });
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
    fn run<H: Host, F: Future<Output = std::result::Result<(), String>> + 'static>(&self, wallet: &Rc<Wallet<H>>, saved: &'static str, store: impl Fn() -> F + 'static) {
        let Some(prefs) = wallet.host.upgrade() else { return };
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
        self.dialog.present(Some(&prefs.window()));
        self.first.grab_focus();
    }
}
