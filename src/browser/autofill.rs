//! Filling in forms: logins by themselves as a page opens, and a list under a field to pick a
//! login, a card or an address from. `page.js` says which field the user is in and `fill.js` puts
//! the values there. What is saved stays here until the user picks it; the only exception is the
//! one login of a site, which may be filled in unasked.
use super::{Browser, Tab, WORLD, agent};
use crate::passwords::{self, Entry, Login};
use crate::wallet::{self, Address, Card, CardEntry};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib, graphene, pango};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use webkit6::WebView;
use webkit6::prelude::*;

/// A list takes no clicks before it has been on screen this long: a page could otherwise bring it
/// up right under a click that was meant for something else.
const GUARD: Duration = Duration::from_millis(500);

/// What a tab remembers for filling in its forms.
#[derive(Default)]
pub(super) struct State {
    list: RefCell<Option<Rc<List>>>,
    /// Goes up with every list asked for or closed. What is found for an earlier one is dropped.
    request: Cell<u32>,
    /// What the field holds, which the list is filtered by.
    filter: RefCell<String>,
    /// The login filled in last: the one to use when the password is asked for on a second page.
    picked: RefCell<Option<Entry>>,
    /// The keyring stayed locked; not asked for again on this page without the user's doing.
    refused: Cell<bool>,
    typed_card: RefCell<Option<Card>>,
    typed_address: RefCell<Option<Address>>,
}

#[derive(Clone)]
enum Pick {
    Login(Entry),
    /// By its ID.
    Passkey(String),
    NewPassword(String),
    Card(String),
    Address(Address),
    Manage,
}

struct Item {
    title: String,
    subtitle: String,
    icon: &'static str,
    pick: Pick,
}

struct List {
    popover: gtk::Popover,
    rows: gtk::ListBox,
    items: Vec<Item>,
    /// The items in the list now, by their place in `items`.
    shown: RefCell<Vec<usize>>,
    /// The document the list was made for.
    origin: String,
    since: Cell<Instant>,
    /// The field lost the focus while the pointer was in the list, as it may from a click there.
    left: Cell<bool>,
    pointer: gtk::EventControllerMotion,
    keys: gtk::EventControllerKey,
    window: gtk::Window,
    unmap: Cell<Option<glib::SignalHandlerId>>,
    bin: adw::Bin,
}

impl List {
    fn close(&self) {
        self.window.remove_controller(&self.keys);
        if let Some(id) = self.unmap.take() {
            self.bin.disconnect(id);
        }
        self.popover.popdown();
        // Not at once: this may run inside one of the popover's own signals.
        let (popover, bin) = (self.popover.clone(), self.bin.clone());
        glib::idle_add_local_once(move || {
            popover.unparent();
            drop(bin);
        });
    }

    fn show(&self, filter: &str) {
        let wanted = filter.trim().to_lowercase();
        // What is in the field already may be one of these: that is no reason to hide the others.
        let all = wanted.is_empty() || (self.shown.borrow().is_empty() && self.items.iter().any(|i| i.title.to_lowercase() == wanted));
        let has = |text: &str| text.to_lowercase().contains(&wanted);
        let fits = |item: &Item| match item.pick {
            _ if all => true,
            Pick::Manage => true,
            Pick::Card(_) => has(&item.subtitle), // Whoever types a number wants another card.
            _ => has(&item.title) || has(&item.subtitle),
        };
        let shown: Vec<usize> = (0..self.items.len()).filter(|i| fits(&self.items[*i])).collect();
        if shown != *self.shown.borrow() {
            self.rows.remove_all();
            for i in &shown {
                self.rows.append(&row(&self.items[*i]));
            }
            self.shown.replace(shown);
        }
        if self.shown.borrow().iter().all(|i| matches!(self.items[*i].pick, Pick::Manage)) {
            self.popover.popdown();
        } else if !self.popover.is_visible() {
            self.since.set(Instant::now());
            self.popover.popup();
        }
    }

    fn step(&self, by: i32) {
        let count = self.shown.borrow().len() as i32;
        let now = self.rows.selected_row().map(|row| row.index());
        let next = match now {
            None if by > 0 => 0,
            None => count - 1,
            Some(now) => (now + by).rem_euclid(count),
        };
        self.rows.select_row(self.rows.row_at_index(next).as_ref());
    }
}

fn row(item: &Item) -> gtk::ListBoxRow {
    let line = gtk::Box::builder().spacing(10).margin_top(5).margin_bottom(5).build();
    line.append(&gtk::Image::builder().icon_name(item.icon).css_classes(["symbol"]).build());
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
    let label = |text: &str, classes: &[&str]| gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes(classes.to_vec()).build();
    text.append(&label(&item.title, &[]));
    if !item.subtitle.is_empty() {
        text.append(&label(&item.subtitle, &["caption", "hint"]));
    }
    line.append(&text);
    let row = gtk::ListBoxRow::builder().child(&line).can_focus(false).build();
    if matches!(item.pick, Pick::Manage) {
        row.add_css_class("section");
    }
    row
}

/// Whether a login may be filled in here without being asked for: over an encrypted connection,
/// or on this computer or the local network, where routers and the like have no certificates.
fn fills_unasked(origin: &str) -> bool {
    let Ok(uri) = glib::Uri::parse(origin, glib::UriFlags::NONE) else { return false };
    let host = uri.host().unwrap_or_default().to_lowercase();
    let local = || match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        Err(_) => host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local"),
    };
    uri.scheme() == "https" || (uri.scheme() == "http" && local())
}

fn card_title(brand: &str, last4: &str, month: u8, year: u16) -> String {
    format!("{brand} •••• {last4}, {month:02}/{:02}", year % 100)
}

/// Reads what a form holds: "04/30", "4 / 2030", "0430", "2030-04", or a month and a year apart.
fn expiry(values: &Value) -> Option<(u8, u16)> {
    let text = |key: &str| values[key].as_str().unwrap_or_default();
    let numbers = |text: &str| text.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).map(Into::into).collect::<Vec<String>>();
    let mut parts = numbers(text("cc-exp"));
    if parts.is_empty() {
        parts = [numbers(text("cc-exp-month")), numbers(text("cc-exp-year"))].into_iter().filter_map(|n| n.into_iter().next()).collect();
    }
    if let [both] = &parts[..] && [4, 6].contains(&both.len()) {
        parts = vec![both[..2].to_string(), both[2..].to_string()];
    }
    let [a, b] = &parts[..] else { return None };
    let (month, year) = if a.len() == 4 { (b, a) } else { (a, b) };
    let (month, year) = (month.parse::<u8>().ok()?, year.parse::<u16>().ok()?);
    let year = if year < 100 { year + 2000 } else { year };
    ((1..=12).contains(&month) && (2000..2100).contains(&year)).then_some((month, year))
}

fn full_name(values: &Value, whole: &str, given: &str, family: &str) -> String {
    let text = |key: &str| values[key].as_str().unwrap_or_default().trim();
    match text(whole) {
        "" => format!("{} {}", text(given), text(family)).trim().into(),
        name => name.into(),
    }
}

/// The card typed into a form, if it is one that can be saved.
fn card_from(values: &Value) -> Option<Card> {
    let number = values["cc-number"].as_str().filter(|n| wallet::valid_number(n))?;
    let (month, year) = expiry(values)?;
    let name = full_name(values, "cc-name", "cc-given-name", "cc-family-name");
    Some(Card { id: String::new(), name, number: number.chars().filter(char::is_ascii_digit).collect(), month, year })
}

/// The address typed into a form, if there is enough of it to be worth saving.
fn address_from(values: &Value) -> Option<Address> {
    let text = |key: &str| values[key].as_str().unwrap_or_default().trim().to_string();
    let either = |a: &str, b: &str| Some(text(a)).filter(|t| !t.is_empty()).unwrap_or_else(|| text(b));
    let lines = ["address-line1", "address-line2", "address-line3"].map(text);
    let lines: Vec<&str> = lines.iter().map(String::as_str).filter(|l| !l.is_empty()).collect();
    let street = text("street-address").replace("\r\n", "\n");
    let address = Address {
        id: String::new(),
        name: full_name(values, "name", "given-name", "family-name"),
        organization: text("organization"),
        street: if street.is_empty() { lines.join("\n") } else { street },
        city: text("address-level2"),
        region: text("address-level1"),
        postcode: text("postal-code"),
        country: either("country", "country-name"),
        phone: either("tel", "tel-national"),
        email: text("email"),
    };
    let enough = !address.name.is_empty() && !address.street.is_empty() && !(address.city.is_empty() && address.postcode.is_empty());
    enough.then_some(address)
}

/// Whether two addresses are the same place and person, however they are written.
fn same_address(a: &Address, b: &Address) -> bool {
    let key = |a: &Address| -> String {
        [&a.name, &a.street, &a.postcode].map(|t| t.to_lowercase()).concat().chars().filter(|c| c.is_alphanumeric()).collect()
    };
    key(a) == key(b)
}

fn one_line(address: &Address) -> String {
    [&address.street.replace('\n', ", "), &address.city].into_iter().filter(|t| !t.is_empty()).map(String::as_str).collect::<Vec<_>>().join(", ")
}

/// Runs `fill.js` in the view's document, which refuses if that is not of `origin`.
pub(super) async fn fill(view: &WebView, origin: &str, what: &str, data: &Value) -> Option<Value> {
    let args = glib::VariantDict::new(None);
    args.insert("url", origin);
    args.insert("what", what);
    args.insert("data", data.to_string());
    let filled = view.call_async_javascript_function_future(include_str!("../fill.js"), Some(&args.end()), Some(WORLD), None).await;
    serde_json::from_str(&filled.ok()?.to_str()).ok()
}

impl Tab {
    pub(super) fn close_list(&self) {
        self.autofill.request.update(|n| n.wrapping_add(1));
        let list = self.autofill.list.take(); // Ends the borrow: closing runs handlers.
        if let Some(list) = list {
            list.close();
        }
    }

    /// Another document arrives.
    pub(super) fn forget_forms(&self) {
        self.close_list();
        self.forget_passkeys();
        self.autofill.refused.set(false);
    }

    /// The origin of the document in the tab, if its forms may be filled in.
    pub(super) fn fillable_origin(&self) -> Option<String> {
        let origin = self.committed.borrow().clone();
        let page = origin.starts_with("https://") || origin.starts_with("http://");
        let own = self.controlled() || agent::headless() || self.extension.borrow().is_some();
        (page && !own && !self.provisional.get() && self.failed.borrow().is_none()).then_some(origin)
    }

    fn list_key(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        use gdk::ModifierType as Mod;
        let list = self.autofill.list.borrow().clone();
        let Some(list) = list.filter(|l| l.popover.is_visible()) else { return glib::Propagation::Proceed };
        if modifiers.intersects(Mod::CONTROL_MASK | Mod::ALT_MASK | Mod::SUPER_MASK | Mod::SHIFT_MASK) {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::Down | gdk::Key::KP_Down => list.step(1),
            gdk::Key::Up | gdk::Key::KP_Up => list.step(-1),
            gdk::Key::Escape => self.close_list(),
            gdk::Key::Return | gdk::Key::KP_Enter => match list.rows.selected_row() {
                Some(row) => self.choose(&list, row.index()),
                None => return glib::Propagation::Proceed,
            },
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn choose(self: &Rc<Self>, list: &Rc<List>, row: i32) {
        if list.since.get().elapsed() < GUARD {
            return;
        }
        let Some(pick) = list.shown.borrow().get(row as usize).map(|i| list.items[*i].pick.clone()) else { return };
        let origin = list.origin.clone();
        self.close_list();
        if let Some(browser) = self.owner() {
            glib::spawn_future_local(browser.fill_pick(self.clone(), origin, pick));
        }
    }
}

impl Browser {
    /// What `page.js` says about forms other than logins being sent.
    pub(super) fn form_message(self: &Rc<Self>, tab: &Rc<Tab>, message: &Value) {
        let text = |key: &str| message[key].as_str().unwrap_or_default().to_string();
        let state = &tab.autofill;
        match message["type"].as_str() {
            Some("field") => {
                tab.close_list();
                state.filter.replace(text("value"));
                glib::spawn_future_local(self.clone().open_list(tab.clone(), message.clone()));
            }
            Some("field-text") => {
                state.filter.replace(text("value"));
                let list = state.list.borrow().clone();
                // A password being typed is nobody else's choice, and nothing to look for.
                let secret = list.as_ref().is_some_and(|l| l.items.iter().any(|i| matches!(i.pick, Pick::NewPassword(_))));
                let typing = text("value").is_empty() && message["empty"] == false;
                match list {
                    Some(_) if secret || typing => tab.close_list(),
                    Some(list) => list.show(&text("value")),
                    None => {}
                }
            }
            Some("field-gone") if message["blur"] == true => {
                // A click on the list may take the focus from the page, and the page may say so
                // before the pointer is known to be in the list.
                let request = state.request.get();
                glib::timeout_add_local_once(Duration::from_millis(120), clone!(
                    #[weak]
                    tab,
                    move || {
                        let list = tab.autofill.list.borrow().clone();
                        match list.filter(|l| l.pointer.contains_pointer()) {
                            _ if tab.autofill.request.get() != request => {}
                            Some(list) => list.left.set(true),
                            None => tab.close_list(),
                        }
                    }
                ));
            }
            Some("field-gone") => tab.close_list(),
            Some("wallet-typed") => {
                let safe = tab.fillable_origin().is_some_and(|origin| origin.starts_with("https://"));
                let values = &message["values"];
                if message["group"] == "card" {
                    state.typed_card.replace(card_from(values).filter(|_| safe));
                } else {
                    state.typed_address.replace(address_from(values).filter(|_| safe));
                }
            }
            Some("wallet-sent") => {
                let typed = (state.typed_card.take(), state.typed_address.take());
                glib::spawn_future_local(self.clone().offer_wallet(tab.clone(), typed.0, typed.1));
            }
            _ => {}
        }
    }

    /// Fills in the site's only login, or the one that the sign-in began with. `form` is what
    /// `page.js` says about the login form it found.
    pub(super) async fn fill_login(self: Rc<Self>, tab: Rc<Tab>, form: Value) {
        let Some(origin) = tab.fillable_origin().filter(|o| fills_unasked(o)) else { return };
        if !self.app.settings.borrow().fill_logins || tab.autofill.refused.get() {
            return;
        }
        let Ok(mut entries) = passwords::at(&origin).await else { return };
        // Where only a password is asked for, whose it is was settled on the page before.
        let picked = tab.autofill.picked.borrow().clone().filter(|_| form["user"] == false);
        match form["name"].as_str() {
            Some(name) if !name.is_empty() => entries.retain(|e| e.username == name),
            _ => {
                if let Some(picked) = picked.filter(|p| entries.contains(p)) {
                    entries = vec![picked];
                }
            }
        }
        let [entry] = &entries[..] else { return };
        let Ok(Some(password)) = passwords::secret(entry).await else { return tab.autofill.refused.set(true) };
        if tab.fillable_origin().as_ref() != Some(&origin) {
            return; // Gone elsewhere while the keyring was asked.
        }
        let Some(view) = tab.view() else { return };
        fill(&view, &origin, "login-auto", &json!({ "username": entry.username, "password": password })).await;
    }

    async fn open_list(self: Rc<Self>, tab: Rc<Tab>, field: Value) {
        let Some(origin) = tab.fillable_origin() else { return };
        let request = tab.autofill.request.get();
        let items = self.items(&tab, &field, &origin).await;
        let Some(view) = tab.view() else { return };
        let current = tab.autofill.request.get() == request && tab.fillable_origin().as_ref() == Some(&origin);
        let window = tab.bin.root().and_downcast::<gtk::Window>();
        let (Some(window), false) = (window, items.is_empty() || !current || !tab.bin.is_mapped()) else { return };

        // From the page's pixels to ours: zoom, and whatever else lies between the two.
        let number = |key: &str| field[key].as_f64().unwrap_or_default();
        let scale = view.width() as f64 / number("view").max(1.0) * number("scale").max(0.01);
        let place = |key: &str| (number(key) * scale) as f32;
        let place = graphene::Rect::new(place("left"), place("top"), place("width"), place("height"));
        let visible = graphene::Rect::new(0.0, 0.0, view.width() as f32, view.height() as f32);
        let Some(place) = place.intersection(&visible) else { return };
        let pointing = gdk::Rectangle::new(place.x() as i32, place.y() as i32, place.width() as i32, place.height().ceil() as i32);

        let rows = gtk::ListBox::builder().css_classes(["suggestions"]).can_focus(false).selection_mode(gtk::SelectionMode::Browse).build();
        rows.set_size_request((place.width() as i32).clamp(260, 420), -1);
        let popover = gtk::Popover::builder()
            .child(&rows)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .position(gtk::PositionType::Bottom)
            .halign(gtk::Align::Start)
            .pointing_to(&pointing)
            .css_classes(["form-fill"])
            .build();
        popover.set_parent(&tab.bin);
        let pointer = gtk::EventControllerMotion::new();
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let list = Rc::new(List {
            popover,
            rows,
            items,
            shown: RefCell::default(),
            origin,
            since: Cell::new(Instant::now()),
            left: Cell::default(),
            pointer,
            keys,
            window,
            unmap: Cell::default(),
            bin: tab.bin.clone(),
        });
        list.popover.add_controller(list.pointer.clone());
        list.pointer.connect_leave(clone!(
            #[weak]
            list,
            #[weak]
            tab,
            move |_| {
                if list.left.get() {
                    tab.close_list();
                }
            }
        ));
        // The keys stay with the page, where typing goes on; only these few are taken from it.
        list.keys.connect_key_pressed(clone!(
            #[weak]
            tab,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| tab.list_key(key, modifiers)
        ));
        list.window.add_controller(list.keys.clone());
        list.rows.connect_row_activated(clone!(
            #[weak]
            list,
            #[weak]
            tab,
            move |_, row| tab.choose(&list, row.index())
        ));
        // Another tab comes to the front, or this one sleeps or closes.
        list.unmap.set(Some(tab.bin.connect_unmap(clone!(
            #[weak]
            tab,
            move |_| tab.close_list()
        ))));
        tab.autofill.list.replace(Some(list.clone()));
        let filter = tab.autofill.filter.borrow().clone();
        list.show(&filter);
    }

    /// What can be filled into a field, with a way to the settings at the end; or nothing.
    async fn items(&self, tab: &Tab, field: &Value, origin: &str) -> Vec<Item> {
        let (offer, cards, addresses) = {
            let settings = self.app.settings.borrow();
            let offer = settings.offer_passwords && !settings.never_save.contains(origin) && !self.private;
            (offer, settings.fill_cards, settings.fill_addresses)
        };
        let secure = origin.starts_with("https://");
        let mut items = Vec::new();
        let mut manage = "Manage Passwords";
        match field["group"].as_str() {
            Some("login") if field["secret"] == false || field["empty"] == true => {
                // Only where the page said that its form takes them.
                for passkey in tab.passkeys_offered(origin).await {
                    items.push(Item {
                        title: if passkey.user_name.is_empty() { "No name".into() } else { passkey.user_name },
                        subtitle: format!("Passkey for {}", passkey.rp_id),
                        icon: "auth-fingerprint-symbolic",
                        pick: Pick::Passkey(passkey.id),
                    });
                }
                for entry in passwords::at(origin).await.unwrap_or_default() {
                    items.push(Item {
                        title: if entry.username.is_empty() { "No username".into() } else { entry.username.clone() },
                        subtitle: format!("{}  ••••••••", passwords::site(origin)),
                        icon: "dialog-password-symbolic",
                        pick: Pick::Login(entry),
                    });
                }
            }
            // Only where saving it will be offered: a password nobody knows would lock the user out.
            // Nor where it cannot be a long one.
            Some("new-password") if offer && field["empty"] == true && !(0..12).contains(&field["most"].as_i64().unwrap_or(-1)) => {
                let most = field["most"].as_u64().unwrap_or(20).min(20);
                let password = passwords::generate(most as usize);
                items.push(Item {
                    title: "Use a Strong Password".into(),
                    subtitle: password.clone(),
                    icon: "dialog-password-symbolic",
                    pick: Pick::NewPassword(password),
                });
            }
            Some("card") if cards && secure => {
                manage = "Manage Cards";
                for CardEntry { id, name, brand, last4, month, year } in wallet::cards().await.unwrap_or_default() {
                    items.push(Item {
                        title: card_title(brand, &last4, month, year),
                        subtitle: name,
                        icon: "payment-card-symbolic",
                        pick: Pick::Card(id),
                    });
                }
            }
            Some("address") if addresses && secure => {
                manage = "Manage Addresses";
                for address in wallet::addresses().await.unwrap_or_default() {
                    let names = [&address.name, &address.organization, &address.email, &address.phone];
                    let title = names.into_iter().find(|n| !n.is_empty()).cloned().unwrap_or_default();
                    items.push(Item {
                        title,
                        subtitle: one_line(&address),
                        icon: "mark-location-symbolic",
                        pick: Pick::Address(address),
                    });
                }
            }
            _ => {}
        }
        if !items.is_empty() {
            items.push(Item { title: manage.into(), subtitle: String::new(), icon: "preferences-system-symbolic", pick: Pick::Manage });
        }
        items
    }

    async fn fill_pick(self: Rc<Self>, tab: Rc<Tab>, origin: String, pick: Pick) {
        let problem = |e: anyhow::Error| self.toast(&format!("Cannot read the system keyring: {e:#}"));
        let (what, data) = match &pick {
            Pick::Login(entry) => match passwords::secret(entry).await {
                Ok(Some(password)) => ("login", json!({ "username": entry.username, "password": password })),
                Ok(None) => return,
                Err(e) => return problem(e),
            },
            Pick::Passkey(id) => return self.passkey_picked(&tab, &origin, id).await,
            Pick::NewPassword(password) => ("new-password", json!({ "password": password })),
            Pick::Card(id) => match wallet::card(id).await {
                Ok(Some(card)) => ("card", json!({ "name": card.name, "number": card.number, "month": card.month, "year": card.year })),
                Ok(None) => return,
                Err(e) => return problem(e),
            },
            Pick::Address(address) => ("address", json!(address)),
            Pick::Manage => {
                crate::preferences::open(&self, "passwords");
                return;
            }
        };
        // The keyring may have asked for its password meanwhile, and the page gone elsewhere.
        if tab.fillable_origin().as_ref() != Some(&origin) {
            return;
        }
        let Some(view) = tab.view() else { return };
        let filled = fill(&view, &origin, what, &data).await;
        match (pick, filled) {
            (Pick::Login(entry), Some(_)) => drop(tab.autofill.picked.replace(Some(entry))),
            (Pick::NewPassword(password), Some(filled)) => {
                let username = filled["username"].as_str().unwrap_or_default().to_string();
                tab.typed_login.replace(Some(Login { origin, username, password }));
            }
            _ => {}
        }
    }

    /// Offers to keep a card or an address that was just sent, unless it is known already.
    async fn offer_wallet(self: Rc<Self>, tab: Rc<Tab>, card: Option<Card>, address: Option<Address>) {
        if self.private || tab.controlled() {
            return;
        }
        let (cards, addresses) = {
            let settings = self.app.settings.borrow();
            (settings.fill_cards, settings.fill_addresses)
        };
        if let Some(mut card) = card.filter(|_| cards) {
            let last4 = wallet::last4(&card.number);
            let mut known = None;
            for entry in wallet::cards().await.unwrap_or_default().into_iter().filter(|c| c.last4 == last4) {
                known = known.or(wallet::card(&entry.id).await.ok().flatten().filter(|c| c.number == card.number));
            }
            let heading = if known.is_some() { "Update Card?" } else { "Save Card?" };
            let changed = known.as_ref().is_none_or(|k| (k.month, k.year) != (card.month, card.year));
            if let Some(known) = known.filter(|_| card.name.is_empty()) {
                card.name = known.name;
            }
            if changed {
                let text = format!("{}. It goes to your system keyring, without the security code.", card_title(wallet::brand(&card.number), &last4, card.month, card.year));
                let save = self.saving(move || {
                    let card = card.clone();
                    async move { wallet::save_card(&card).await }
                });
                tab.show_panel("card", heading, &text, vec![("Save", save), ("Not Now", Box::new(|| {}))]);
            }
        }
        if let Some(address) = address.filter(|_| addresses) {
            let known = wallet::addresses().await.unwrap_or_default();
            if !known.iter().any(|k| same_address(k, &address)) {
                let text = format!("{}, {}", address.name, one_line(&address));
                let save = self.saving(move || {
                    let address = address.clone();
                    async move { wallet::save_address(&address).await }
                });
                tab.show_panel("address", "Save Address?", &text, vec![("Save", save), ("Not Now", Box::new(|| {}))]);
            }
        }
    }

    /// A button's action that saves something and says so if it fails.
    fn saving<F: Future<Output = anyhow::Result<()>> + 'static>(self: &Rc<Self>, save: impl Fn() -> F + 'static) -> Box<dyn Fn()> {
        let this = Rc::downgrade(self);
        Box::new(move || {
            let (this, saved) = (this.clone(), save());
            glib::spawn_future_local(async move {
                if let (Err(e), Some(this)) = (saved.await, this.upgrade()) {
                    this.toast(&format!("{e:#}"));
                }
            });
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, button, js, page, pause, serve, until};
    use std::ffi::{c_int, c_uint, c_ulong, c_void};

    #[test]
    fn logins_are_filled_unasked_only_where_it_is_safe() {
        for yes in ["https://a.test", "http://localhost:3000", "http://router.local", "http://192.168.1.1", "http://10.0.0.1", "http://127.0.0.1:81", "http://[::1]:80", "http://[fd00::1]"] {
            assert!(fills_unasked(yes), "{yes}");
        }
        for no in ["http://a.test", "http://8.8.8.8", "http://local", "http://localhost.evil.test", "http://10.0.0.1.evil.test", "file:///etc/passwd", "about:blank", ""] {
            assert!(!fills_unasked(no), "{no}");
        }
    }

    #[test]
    fn cards_and_addresses_are_read_from_forms() {
        for (values, wanted) in [
            (json!({ "cc-exp": "04/30" }), Some((4, 2030))),
            (json!({ "cc-exp": "4 / 2030" }), Some((4, 2030))),
            (json!({ "cc-exp": "0430" }), Some((4, 2030))),
            (json!({ "cc-exp": "2030-04" }), Some((4, 2030))),
            (json!({ "cc-exp-month": "04 - April", "cc-exp-year": "2030" }), Some((4, 2030))),
            (json!({ "cc-exp": "14/30" }), None),
            (json!({ "cc-exp": "04" }), None),
            (json!({}), None),
        ] {
            assert_eq!(expiry(&values), wanted, "{values}");
        }
        let card = card_from(&json!({ "cc-number": "4111 1111 1111 1111", "cc-exp": "04/30", "cc-given-name": "R3d", "cc-family-name": "Wolfie" })).unwrap();
        assert!(card.number == "4111111111111111" && card.name == "R3d Wolfie");
        assert!(card_from(&json!({ "cc-number": "4111 1111 1111 1112", "cc-exp": "04/30" })).is_none());

        assert_eq!(card_title("Visa", "1234", 4, 2030), "Visa •••• 1234, 04/30");

        let form = json!({ "given-name": "R3d", "family-name": "Wolfie", "address-line1": "1 Road", "address-line2": "Flat 2", "address-level2": "Cork", "country": "IE" });
        let address = address_from(&form).unwrap();
        assert_eq!((address.name.as_str(), address.street.as_str(), address.country.as_str()), ("R3d Wolfie", "1 Road\nFlat 2", "IE"));
        assert!(same_address(&address, &Address { street: "1 road, flat 2".into(), ..address.clone() }));
        assert!(!same_address(&address, &Address { street: "2 Road".into(), ..address.clone() }));
        assert_eq!(address_from(&json!({ "name": "R3d", "email": "r@a.test" })), None);
    }

    /// Real clicks and key presses on the virtual display. A page, and `page.js`, can tell them
    /// from what a script makes up.
    struct Hands {
        x11: libloading::Library,
        xtst: libloading::Library,
        display: *mut c_void,
        window: gtk::Window,
    }

    impl Hands {
        fn new(window: &impl IsA<gtk::Window>) -> Self {
            assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to click on a real desktop");
            // SAFETY: both libraries have these functions with these types.
            unsafe {
                let x11 = libloading::Library::new("libX11.so.6").unwrap();
                let xtst = libloading::Library::new("libXtst.so.6").unwrap();
                let open: libloading::Symbol<unsafe extern "C" fn(*const u8) -> *mut c_void> = x11.get(b"XOpenDisplay").unwrap();
                let display = open(std::ptr::null());
                assert!(!display.is_null());
                // Nobody manages windows on this display, so the keys would go to whatever is
                // under the pointer. Give them to our window, as a desktop does.
                let root: libloading::Symbol<unsafe extern "C" fn(*mut c_void) -> c_ulong> = x11.get(b"XDefaultRootWindow").unwrap();
                let warp: libloading::Symbol<unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong, c_int, c_int, c_uint, c_uint, c_int, c_int) -> c_int> = x11.get(b"XWarpPointer").unwrap();
                type Query = unsafe extern "C" fn(*mut c_void, c_ulong, *mut c_ulong, *mut c_ulong, *mut c_int, *mut c_int, *mut c_int, *mut c_int, *mut c_uint) -> c_int;
                let query: libloading::Symbol<Query> = x11.get(b"XQueryPointer").unwrap();
                let focus: libloading::Symbol<unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_ulong) -> c_int> = x11.get(b"XSetInputFocus").unwrap();
                let (root, mut seen, mut ours) = (root(display), 0, 0);
                let (mut a, mut b, mut c, mut d, mut mask) = (0, 0, 0, 0, 0);
                warp(display, 0, root, 0, 0, 0, 0, 900, 700);
                query(display, root, &mut seen, &mut ours, &mut a, &mut b, &mut c, &mut d, &mut mask);
                assert_ne!(ours, 0, "the window is not where the pointer is");
                focus(display, ours, 1, 0);
                let hands = Self { x11, xtst, display, window: window.clone().upcast() };
                hands.flush();
                hands
            }
        }

        fn flush(&self) {
            // SAFETY: as in `new`.
            unsafe { self.x11.get::<unsafe extern "C" fn(*mut c_void) -> c_int>(b"XFlush").unwrap()(self.display) };
        }

        async fn move_to(&self, x: f64, y: f64) {
            // SAFETY: as in `new`.
            unsafe {
                let go: libloading::Symbol<unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_ulong) -> c_int> = self.xtst.get(b"XTestFakeMotionEvent").unwrap();
                go(self.display, -1, x as c_int, y as c_int, 0);
            }
            self.flush();
            pause(60).await;
        }

        async fn press(&self) {
            for down in [1, 0] {
                // SAFETY: as in `new`.
                unsafe {
                    let click: libloading::Symbol<unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int> = self.xtst.get(b"XTestFakeButtonEvent").unwrap();
                    click(self.display, 1, down, 0);
                }
                self.flush();
                pause(30).await;
            }
        }

        async fn key(&self, key: gdk::Key) {
            use gtk::glib::translate::IntoGlib;
            for down in [1, 0] {
                // SAFETY: as in `new`.
                unsafe {
                    let code: libloading::Symbol<unsafe extern "C" fn(*mut c_void, c_ulong) -> u8> = self.x11.get(b"XKeysymToKeycode").unwrap();
                    let send: libloading::Symbol<unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int> = self.xtst.get(b"XTestFakeKeyEvent").unwrap();
                    send(self.display, code(self.display, key.into_glib() as c_ulong) as c_uint, down, 0);
                }
                self.flush();
                pause(25).await;
            }
        }

        async fn text(&self, text: &str) {
            for c in text.chars() {
                self.key(gdk::Key::from_name(match c {
                    ' ' => "space".to_string(),
                    '/' => "slash".to_string(),
                    c => c.to_string(),
                }).unwrap()).await;
            }
        }

        /// The middle of an element of the page, clicked.
        async fn click(&self, view: &WebView, element: &str) {
            let at = js(view, &format!("(() => {{ const b = {element}.getBoundingClientRect(); return [b.left + b.width / 2, b.top + b.height / 2].join() }})()")).await;
            let (x, y) = at.split_once(',').unwrap();
            let zoom = view.zoom_level();
            let point = graphene::Point::new((x.parse::<f64>().unwrap() * zoom) as f32, (y.parse::<f64>().unwrap() * zoom) as f32);
            let point = view.compute_point(&self.window, &point).unwrap();
            let (dx, dy) = self.window.surface_transform();
            self.move_to(point.x() as f64 + dx, point.y() as f64 + dy).await;
            self.press().await;
            // Keys sent before the click has given the field the focus are lost on a busy machine.
            holds(view, "the clicked field to have the focus", &format!("String(document.activeElement === {element})"), "true").await;
        }

        /// The pointer, brought to a row of the list.
        async fn reach(&self, list: &List, row: i32) {
            let row = list.rows.row_at_index(row).unwrap();
            let point = row.compute_point(&list.popover, &graphene::Point::new(20.0, row.height() as f32 / 2.0)).unwrap();
            let popup = list.popover.surface().and_downcast::<gdk::Popup>().unwrap();
            let (dx, dy) = list.popover.surface_transform();
            let (x, y) = (point.x() as f64 + dx + popup.position_x() as f64, point.y() as f64 + dy + popup.position_y() as f64);
            // As a hand does it: GTK places a click by the movements inside the list before it.
            for step in 0..4 {
                self.move_to(x + step as f64, y).await;
            }
        }
    }

    async fn holds(view: &WebView, what: &str, script: &str, wanted: &str) {
        for _ in 0..100 {
            if js(view, script).await == wanted {
                return;
            }
            pause(50).await;
        }
        panic!("{what}: {script} is {:?}, not {wanted:?}", js(view, script).await);
    }

    fn titles(tab: &Tab) -> Vec<String> {
        let list = tab.autofill.list.borrow().clone();
        list.filter(|l| l.popover.is_visible()).map_or(vec![], |l| l.shown.borrow().iter().map(|i| l.items[*i].title.clone()).collect())
    }

    async fn list(tab: &Tab, wanted: &[&str]) -> Rc<List> {
        for _ in 0..60 {
            if titles(tab) == wanted {
                break;
            }
            pause(50).await;
        }
        assert_eq!(titles(tab), wanted);
        tab.autofill.list.borrow().clone().unwrap()
    }

    async fn hidden(tab: &Tab) {
        until("the list to go", || titles(tab).is_empty()).await;
    }

    /// Saved as a picture when SHOTS names a folder, to look at.
    fn shoot(name: &str) {
        if let Ok(folder) = std::env::var("SHOTS") {
            let display = std::env::var("DISPLAY").unwrap();
            let to = format!("{folder}/{name}.png");
            std::process::Command::new("ffmpeg").args(["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", "1280x900", "-i", &display, "-frames:v", "1", &to]).status().unwrap();
        }
    }

    const LOOK: &str = "<!doctype html><meta name=viewport content='width=device-width'><style>body{font:16px sans-serif;margin:60px}input,select,textarea{display:block;width:300px;height:30px;margin:10px 0}</style>";
    const LOGIN: &str = "<form action=/welcome><input name=u id=u><input type=password name=p id=p><button>Go</button></form>";
    const BOTH: &str = "[...document.querySelectorAll('input')].map((i) => i.value).join('|')";

    /// Runs with libsecret's file backend, as scripts/headless.sh sets it up.
    #[gtk::test]
    #[ignore]
    fn logins_fill_by_themselves_and_from_a_list() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve(|path, message| {
            let body = match path {
                "/login" | "/agent" => LOGIN.into(),
                "/late" => format!("<div id=d></div><script>setTimeout(() => d.innerHTML = `{LOGIN}`, 900)</script>"),
                "/fades" => format!("<div id=d style='opacity:0'>{LOGIN}</div><script>setTimeout(() => d.style.opacity = 1, 900)</script>"),
                "/hidden" => format!("<div style='display:none'>{LOGIN}</div><div style='opacity:0'>{LOGIN}</div><div style='position:absolute;left:-900px'>{LOGIN}</div><div style='height:0;overflow:hidden'>{LOGIN}</div>"),
                "/prefilled" => LOGIN.replace("id=u", "id=u value=someone"),
                "/insecure" => LOGIN.replace("/welcome", "http://elsewhere.test/"),
                "/step2" => "<form><input type=password name=p id=p></form>".into(),
                "/code" => "<form><input name=u id=u><input type=password name=otp id=p autocomplete=one-time-code></form>".into(),
                "/grows" => "<form><input name=username id=u autocomplete=username></form><script>u.oninput = () => setTimeout(() => { if (!document.forms[0].p) document.forms[0].insertAdjacentHTML('beforeend', '<input type=password name=p id=p>') }, 500)</script>".into(),
                _ => "<p>nothing to fill in</p>".to_string(),
            };
            page(message, &format!("{LOOK}<title>{}</title>{body}<div style='height:3000px'></div>", &path[1..]));
        });
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let login = |username: &str, password: &str| Login { origin: base.clone(), username: username.into(), password: password.into() };
            passwords::save(&login("me", "pw1")).await.unwrap();
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let go = async |address: &str, title: &str| {
                browser.navigate(address);
                let view = browser.current_view().unwrap();
                until(title, || view.title().is_some_and(|t| t == title) && !view.is_loading() && view.uri().is_some_and(|u| u == address)).await;
                view
            };
            let at = |path: &str| format!("{base}/{path}");

            // The only login of a site, by itself: at once, or when the form arrives or shows.
            let view = go(&at("login"), "login").await;
            let tab = browser.current().unwrap();
            holds(&view, "an ordinary form", BOTH, "me|pw1").await;
            assert_eq!(js(&view, "typeof r3dforms").await, "undefined", "pages can reach our script");
            go(&at("late"), "late").await;
            holds(&view, "a form that comes later", BOTH, "me|pw1").await;
            go(&at("fades"), "fades").await;
            holds(&view, "a form that fades in", BOTH, "me|pw1").await;
            go(&at("step2"), "step2").await;
            holds(&view, "a password asked for on its own", BOTH, "pw1").await;
            assert!(tab.panel("password").is_none(), "offered to save what it filled in itself");

            // And not: what nobody sees, what holds something else, codes, other sites, agents.
            for (path, left) in [("hidden", "|||||||"), ("prefilled", "someone|"), ("code", "|")] {
                go(&at(path), path).await;
                pause(1500).await;
                assert_eq!(js(&view, BOTH).await, left, "{path}");
            }
            go(&format!("{other}/login"), "login").await;
            pause(700).await;
            assert_eq!(js(&view, BOTH).await, "|", "filled in on another origin");
            app.change(|s| s.fill_logins = false);
            go(&at("login"), "login").await;
            pause(700).await;
            assert_eq!(js(&view, BOTH).await, "|", "filled in although switched off");
            app.change(|s| s.fill_logins = true);
            assert_eq!(requests.borrow().iter().filter(|r| *r == "/welcome").count(), 0, "a form was sent");

            // The user is signing in as somebody else: the password that then appears stays empty.
            let hands = Hands::new(&browser.window);
            go(&at("grows"), "grows").await;
            holds(&view, "the first step", BOTH, "me").await;
            js(&view, "u.value = ''").await;
            hands.click(&view, "u").await;
            hands.text("zz").await;
            holds(&view, "the second step", "String(!!document.querySelector('#p'))", "true").await;
            pause(700).await;
            assert_eq!(js(&view, BOTH).await, "zz|", "overwrote what was typed");

            // Two logins: nothing by itself, but a list, and only for the user's own focus.
            passwords::save(&login("amy", "pw2")).await.unwrap();
            go(&at("login"), "login").await;
            pause(600).await;
            assert_eq!(js(&view, BOTH).await, "|");
            js(&view, "u.focus()").await;
            pause(1200).await;
            js(&view, "p.focus(); u.focus(); u.click()").await;
            pause(400).await;
            assert!(titles(&tab).is_empty(), "a page opened the list by itself");
            hands.click(&view, "u").await; // It has the focus already.
            let all = ["amy", "me", "Manage Passwords"];
            let shown = list(&tab, &all).await;
            shoot("logins");
            assert_eq!(js(&view, BOTH).await, "|", "the page was told before a choice was made");

            // Under the field, also when the page is zoomed.
            let under = async |list: &List| {
                let bottom: f64 = js(&view, "String(u.getBoundingClientRect().bottom)").await.parse().unwrap();
                let left: f64 = js(&view, "String(u.getBoundingClientRect().left)").await.parse().unwrap();
                let place = list.popover.pointing_to().1;
                let zoom = view.zoom_level();
                assert!((place.x() as f64 - left * zoom).abs() < 3.0, "{place:?}, field at {left} × {zoom}");
                assert!(((place.y() + place.height()) as f64 - bottom * zoom).abs() < 3.0, "{place:?}, field ends at {bottom} × {zoom}");
            };
            under(&shown).await;

            // A click that comes too soon is not for the list. A later one is, and typing filters.
            shown.since.set(Instant::now());
            hands.reach(&shown, 1).await;
            hands.press().await;
            pause(150).await;
            assert_eq!(js(&view, BOTH).await, "|", "a click right after the list appeared was taken");
            assert_eq!(titles(&tab), all);
            hands.text("a").await;
            list(&tab, &["amy", "Manage Passwords"]).await;
            assert_eq!(js(&view, "u.value").await, "a", "typing goes on in the page");
            hands.text("q").await;
            hidden(&tab).await;
            hands.key(gdk::Key::BackSpace).await;
            hands.key(gdk::Key::BackSpace).await;
            let shown = list(&tab, &all).await;
            pause(600).await;
            hands.reach(&shown, 0).await;
            hands.press().await;
            holds(&view, "the login clicked", BOTH, "amy|pw2").await;
            assert!(titles(&tab).is_empty());
            assert_eq!(js(&view, "document.activeElement.id").await, "u");

            // The same login is used where the password is asked for on another page.
            go(&at("step2"), "step2").await;
            holds(&view, "the second page of a sign-in", BOTH, "pw2").await;
            hands.click(&view, "p").await;
            list(&tab, &all).await; // Filled in, but not typed: the others are still on offer.

            // With the keys alone; Escape only closes the list.
            go(&at("login"), "login").await;
            hands.click(&view, "p").await;
            list(&tab, &all).await;
            hands.key(gdk::Key::Escape).await;
            hidden(&tab).await;
            hands.key(gdk::Key::Down).await;
            list(&tab, &all).await;
            pause(600).await;
            hands.key(gdk::Key::Down).await;
            hands.key(gdk::Key::Down).await;
            hands.key(gdk::Key::Return).await;
            holds(&view, "the login chosen with the keys", BOTH, "me|pw1").await;
            assert!(view.uri().unwrap().ends_with("/login"), "Enter sent the form");

            // It goes when the field moves, the focus leaves, or another tab or page comes.
            browser.zoom(Some(1.5));
            go(&at("login"), "login").await;
            for reason in ["zoomed", "scroll", "blur", "removed", "tab", "page"] {
                js(&view, "scrollTo(0, 0)").await;
                pause(100).await;
                hands.click(&view, "u").await;
                let shown = list(&tab, &all).await;
                pause(100).await;
                match reason {
                    "zoomed" => {
                        under(&shown).await;
                        hands.key(gdk::Key::Escape).await;
                    }
                    "scroll" => drop(js(&view, "scrollTo(0, 40)").await),
                    "blur" => drop(js(&view, "u.blur()").await),
                    "removed" => drop(js(&view, "u.style.display = 'none'; document.body.append('x')").await),
                    "tab" => {
                        browser.open(&at("plain"), true);
                        until("the other tab", || titles(&tab).is_empty()).await;
                        browser.close_tab();
                        until("the tab again", || tab.page.is_selected()).await;
                    }
                    _ => drop(go(&at("plain"), "plain").await),
                }
                hidden(&tab).await;
                js(&view, "document.querySelector('#u') && (u.style.display = '', u.blur())").await;
            }
            // A closed list leaves the tab when the main loop is next idle, which a busy machine delays.
            until("a closed list to leave nothing behind", || {
                tab.autofill.list.borrow().is_none() && tab.bin.first_child() == tab.bin.child() && tab.bin.last_child() == tab.bin.child()
            })
            .await;

            // A tab an agent drives is never told anything.
            passwords::delete(&Entry { origin: base.clone(), username: "amy".into() }).await.unwrap();
            go(&at("login"), "login").await;
            holds(&view, "the only login again", BOTH, "me|pw1").await;
            tab.mark_controlled();
            go(&at("agent"), "agent").await;
            pause(700).await;
            hands.click(&view, "u").await;
            pause(500).await;
            assert!(titles(&tab).is_empty() && js(&view, BOTH).await == "|");
        });
    }

    #[gtk::test]
    #[ignore]
    fn a_strong_password_is_offered_for_new_accounts_and_then_saved() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| {
            let form = "<form action=/done><input name=email id=u><input type=password id=p name=password><input type=password id=r name=confirm></form>";
            page(message, &format!("{LOOK}<title>{}</title>{form}", &path[1..]));
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&format!("{base}/new"));
            let (tab, view) = (browser.current().unwrap(), browser.current_view().unwrap());
            until("the page", || view.title().is_some_and(|t| t == "new") && !view.is_loading()).await;
            let hands = Hands::new(&browser.window);
            hands.click(&view, "u").await;
            hands.text("me").await;
            hands.click(&view, "p").await;
            let shown = list(&tab, &["Use a Strong Password", "Manage Passwords"]).await;
            shoot("strong");
            pause(600).await;
            hands.reach(&shown, 0).await;
            hands.press().await;
            holds(&view, "both fields", "String(p.value.length) + (p.value === r.value) + u.value", "20trueme").await;
            let made = js(&view, "p.value").await;
            assert!(tab.panel("password").is_none());
            js(&view, "document.forms[0].requestSubmit()").await;
            until("the offer", || tab.panel("password").is_some()).await;
            button(&tab.cover, "Save").unwrap().emit_clicked();
            pause(500).await;
            let saved = passwords::find(&base).await.unwrap();
            assert_eq!((saved.len(), saved[0].username.as_str(), saved[0].password == made), (1, "me", true));

            // Where it would not be saved, it is not offered.
            app.change(|s| _ = s.never_save.insert(base.clone()));
            browser.navigate(&format!("{base}/again"));
            until("the next page", || view.title().is_some_and(|t| t == "again") && !view.is_loading()).await;
            hands.click(&view, "p").await;
            pause(600).await;
            assert!(titles(&tab).is_empty());
        });
    }

    #[gtk::test]
    #[ignore]
    fn cards_and_addresses_fill_and_are_offered_for_saving() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        let respond = |path: &str, message: &soup::ServerMessage| {
            let body = match path {
                // As written by someone who read the standard, and by someone who did not.
                "/card" => "<input id=n autocomplete=cc-name><input id=c autocomplete=cc-number><input id=e autocomplete=cc-exp placeholder='MM / YYYY'><input id=v autocomplete=cc-csc>
                    <input autocomplete=given-name style='position:absolute;left:-900px'>",
                "/guess" => "<label>Name on card<input id=n name=holder></label><input id=c name=cardNumber><select id=m name=expMonth><option value=''>Month<option value=3>March<option value=4>April</select>
                    <select id=y name=expYear><option value=''>Year<option>2029<option>2030</select><input id=v name=cvv type=password>",
                "/address" => "<input id=g name=firstName><input id=f name=lastName><input id=a name=address1><input id=b name=address2><input id=t name=city><input id=z name=zipCode>
                    <select id=o name=country><option value=''>Pick<option value=1>France<option value=2>Ireland</select><input id=l type=tel name=phone><input id=m type=email name=email>",
                "/full" => "<input id=g autocomplete=name><textarea id=a autocomplete=street-address></textarea><input id=t autocomplete=address-level2><select id=o autocomplete=country><option>FR<option>IE</select>",
                "/search" => "<input id=c name=name><input id=n name=cardnumber placeholder='Library card number'>",
                _ => "done",
            };
            page(message, &format!("{LOOK}<title>{}</title><form action=/done>{body}</form>", &path[1..]));
        };
        let (_plain, plain, _) = serve(respond);
        let secure = soup::Server::builder().build();
        secure.set_tls_certificate(&gtk::gio::TlsCertificate::from_pem(include_str!("test-certificate.pem")).unwrap());
        secure.add_handler(None, move |_, message, path, _| {
            message.set_status(200, None);
            respond(path, message);
        });
        secure.listen_local(0, soup::ServerListenOptions::IPV4_ONLY | soup::ServerListenOptions::HTTPS).unwrap();
        let base = format!("https://127.0.0.1:{}", secure.uris()[0].port());
        glib::MainContext::default().block_on(async {
            wallet::save_card(&Card { name: "R3d Wolfie".into(), number: "4111111111111111".into(), month: 4, year: 2030, ..Default::default() }).await.unwrap();
            let home = Address { name: "R3d van Wolfie".into(), street: "1 Road\nFlat 2".into(), city: "Cork".into(), postcode: "T12 ABC".into(), country: "IE".into(), phone: "021 555".into(), email: "r@a.test".into(), ..Default::default() };
            wallet::save_address(&home).await.unwrap();
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&format!("{base}/card"));
            let tab = browser.current().unwrap();
            until("the certificate error", || tab.failed.borrow().is_some()).await;
            button(&tab.cover, "Continue to 127.0.0.1").unwrap().emit_clicked();
            let view = tab.view().unwrap();
            let arrive = async |title: &str| until(title, || view.title().is_some_and(|t| t == title) && !view.is_loading()).await;
            let hands = Hands::new(&browser.window);
            let values = "[...document.querySelectorAll('input, select, textarea')].map((i) => i.value).join('|')";
            let choose = async |field: &str, wanted: &[&str]| {
                hands.click(&view, field).await;
                let shown = list(&tab, wanted).await;
                pause(600).await;
                hands.reach(&shown, 0).await;
                hands.press().await;
            };
            let card = ["Visa •••• 1111, 04/30", "Manage Cards"];
            let address = ["R3d van Wolfie", "Manage Addresses"];

            // Never the security code, and never a field that cannot be seen.
            arrive("card").await;
            hands.click(&view, "c").await;
            list(&tab, &card).await;
            shoot("cards");
            hands.key(gdk::Key::Escape).await;
            choose("n", &card).await;
            holds(&view, "a card form", values, "R3d Wolfie|4111111111111111|04 / 2030||").await;
            hands.click(&view, "v").await;
            pause(500).await;
            assert!(titles(&tab).is_empty(), "offered something for the security code");
            browser.navigate(&format!("{base}/guess"));
            arrive("guess").await;
            choose("c", &card).await;
            holds(&view, "a card form without autocomplete", values, "R3d Wolfie|4111111111111111|4|2030|").await;

            browser.navigate(&format!("{base}/address"));
            arrive("address").await;
            hands.click(&view, "t").await;
            hands.text("x").await;
            hands.key(gdk::Key::Escape).await;
            choose("g", &address).await;
            holds(&view, "an address form", values, "R3d van|Wolfie|1 Road|Flat 2|x|T12 ABC|2|021 555|r@a.test").await;
            shoot("address");
            browser.navigate(&format!("{base}/full"));
            arrive("full").await;
            choose("g", &address).await;
            holds(&view, "an address in one field", values, "R3d van Wolfie|1 Road\nFlat 2|Cork|IE").await;

            // Other fields get no list, and nothing is offered without encryption or when off.
            browser.navigate(&format!("{base}/search"));
            arrive("search").await;
            for field in ["n", "c"] {
                hands.click(&view, field).await;
                pause(400).await;
                assert!(titles(&tab).is_empty(), "{field}");
            }
            browser.navigate(&format!("{plain}/card"));
            until("the page without encryption", || view.uri().is_some_and(|u| u.starts_with("http://")) && !view.is_loading()).await;
            hands.click(&view, "c").await;
            pause(600).await;
            assert!(titles(&tab).is_empty(), "offered a card without encryption");

            // A card that was typed is offered for saving, once; a known one is not.
            let pay = async |number: &str| {
                browser.navigate(&format!("{base}/card"));
                arrive("card").await;
                for (field, text) in [("c", number), ("e", "05/31"), ("n", "some one"), ("v", "123")] {
                    hands.click(&view, field).await;
                    hands.text(text).await;
                    // As whoever types it all: the list of what is saved would cover the next field.
                    hands.key(gdk::Key::Escape).await;
                }
                hands.key(gdk::Key::Return).await;
                js(&view, "document.forms[0]?.requestSubmit()").await;
                arrive("done").await;
                pause(500).await;
            };
            pay("5555555555554444").await;
            until("the offer", || tab.panel("card").is_some()).await;
            shoot("save-card");
            button(&tab.cover, "Save").unwrap().emit_clicked();
            pause(500).await;
            let cards = wallet::cards().await.unwrap();
            assert_eq!(cards.iter().map(|c| (c.last4.as_str(), c.month, c.year, c.name.as_str())).collect::<Vec<_>>(), [("1111", 4, 2030, "R3d Wolfie"), ("4444", 5, 2031, "some one")]);
            pay("5555555555554444").await;
            assert!(tab.panel("card").is_none(), "offered a card that is saved already");
            pay("5555555555554445").await;
            assert!(tab.panel("card").is_none(), "offered a number that cannot be a card");

            // The same for an address.
            let live = async |street: &str| {
                browser.navigate(&format!("{base}/address"));
                arrive("address").await;
                for (field, text) in [("g", "some"), ("f", "one"), ("a", street), ("t", "lyon")] {
                    hands.click(&view, field).await;
                    hands.text(text).await;
                    // As whoever types it all: the list of what is saved would cover the next field.
                    hands.key(gdk::Key::Escape).await;
                }
                js(&view, "o.value = 1; document.forms[0].requestSubmit()").await;
                arrive("done").await;
                pause(500).await;
            };
            live("2 rue").await;
            until("the offer of an address", || tab.panel("address").is_some()).await;
            button(&tab.cover, "Save").unwrap().emit_clicked();
            pause(500).await;
            let known = wallet::addresses().await.unwrap();
            assert!(known.len() == 2 && known.iter().any(|a| a.name == "some one" && a.street == "2 rue" && a.city == "lyon"), "{known:?}");
            live("2 rue").await;
            assert!(tab.panel("address").is_none(), "offered an address that is saved already");

            // Switched off, or in a private window: no offers.
            app.change(|s| (s.fill_cards, s.fill_addresses) = (false, false));
            browser.navigate(&format!("{base}/card"));
            arrive("card").await;
            hands.click(&view, "c").await;
            pause(500).await;
            assert!(titles(&tab).is_empty());
            app.change(|s| (s.fill_cards, s.fill_addresses) = (true, true));
            let private = app.open_window(true);
            let new = Card { number: "378282246310005".into(), month: 1, year: 2033, ..Default::default() };
            private.start(crate::settings::Startup::NewTab);
            private.clone().offer_wallet(private.current().unwrap(), Some(new), Some(Address { name: "x".into(), ..home.clone() })).await;
            let tab = private.current().unwrap();
            assert!(tab.panel("card").is_none() && tab.panel("address").is_none());
        });
    }

    /// A page that offers passkeys in its login form (`mediation: "conditional"`) gets one when
    /// the user picks it from the list under the field, and only then.
    #[gtk::test]
    #[ignore]
    fn passkeys_are_offered_under_a_login_field() {
        use crate::passkeys::{self, Creation, server};
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        const ASKS: &str = "<script>const stop = new AbortController();
            navigator.credentials.get({ mediation: 'conditional', signal: stop.signal, publicKey: { challenge: new TextEncoder().encode('in the form') } })
                .then((c) => document.title = JSON.stringify(c.toJSON()), (e) => document.title = e.name)</script>";
        let secure = soup::Server::builder().build();
        secure.set_tls_certificate(&gtk::gio::TlsCertificate::from_pem(include_str!("test-certificate.pem")).unwrap());
        secure.add_handler(None, move |_, message, path, _| {
            message.set_status(200, None);
            let form = "<form><input id=u autocomplete='username webauthn'><input type=password id=p></form>";
            page(message, &format!("{LOOK}<title>{}</title>{form}{}", &path[1..], if path == "/asks" { ASKS } else { "" }));
        });
        secure.listen_local(0, soup::ServerListenOptions::IPV4_ONLY | soup::ServerListenOptions::HTTPS).unwrap();
        let origin = format!("https://localhost:{}", secure.uris()[0].port());
        glib::MainContext::default().block_on(async {
            let request = Creation {
                rp_id: "localhost".into(),
                rp_name: "Test".into(),
                origin: origin.clone(),
                user_id: b"user-1".to_vec(),
                user_name: "wolfie".into(),
                display_name: "R3d Wolfie".into(),
                challenge: b"made here".to_vec(),
                exclude: vec![],
                cred_props: false,
                prf: None,
            };
            let (passkey, made) = passkeys::make(&request, 1_800_000_000);
            let (_, key) = server::registered(&made, b"made here", &origin, "localhost").unwrap();
            passkeys::save(&passkey).await.unwrap();
            // Two logins, so that neither is filled in unasked.
            for name in ["amy", "me"] {
                passwords::save(&Login { origin: origin.clone(), username: name.into(), password: "pw".into() }).await.unwrap();
            }
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&format!("{origin}/plain"));
            let tab = browser.current().unwrap();
            until("the certificate error", || tab.failed.borrow().is_some()).await;
            button(&tab.cover, "Continue to localhost").unwrap().emit_clicked();
            let view = tab.view().unwrap();
            let arrive = async |title: &str| until(title, || view.title().is_some_and(|t| t == title) && !view.is_loading() && tab.failed.borrow().is_none()).await;
            arrive("plain").await;
            let hands = Hands::new(&browser.window);

            // A form that did not ask lists the logins and no passkey.
            hands.click(&view, "u").await;
            list(&tab, &["amy", "me", "Manage Passwords"]).await;
            // One that did lists the passkey first, and nothing happens until it is picked.
            browser.navigate(&format!("{origin}/asks"));
            arrive("asks").await;
            hands.click(&view, "u").await;
            let shown = list(&tab, &["wolfie", "amy", "me", "Manage Passwords"]).await;
            assert_eq!(shown.items[0].subtitle, "Passkey for localhost");
            shoot("passkey-in-list");
            pause(600).await;
            assert_eq!(view.title().unwrap(), "asks");
            assert!(browser.window.visible_dialog().is_none(), "picking it is the answer; nothing else asks");
            hands.reach(&shown, 0).await;
            hands.press().await;
            until("the page to be signed in", || view.title().is_some_and(|t| t.starts_with('{'))).await;
            let signed: Value = serde_json::from_str(&view.title().unwrap()).unwrap();
            server::signed_in(&signed, &key, b"in the form", &origin, "localhost").unwrap();
            assert_eq!(js(&view, BOTH).await, "|", "a passkey fills in no field");
            // It was the answer to that one request: the list is back to the logins.
            hands.click(&view, "p").await;
            list(&tab, &["amy", "me", "Manage Passwords"]).await;

            // A page that calls its request off offers none.
            browser.navigate(&format!("{origin}/asks?again"));
            until("the page again", || view.uri().is_some_and(|u| u.ends_with("again")) && !view.is_loading()).await;
            js(&view, "stop.abort(); 0").await;
            until("the page to hear of it", || view.title().is_some_and(|t| t == "AbortError")).await;
            hands.click(&view, "u").await;
            list(&tab, &["amy", "me", "Manage Passwords"]).await;
        });
    }
}
