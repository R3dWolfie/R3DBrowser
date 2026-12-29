//! The window with the saved passwords: finding, showing, changing, importing and exporting them.
//! It holds none: each is unlocked when it is shown, copied or exported. The cards and addresses
//! are here too, on the page the Linux version has for them (widgets/src/wallet.rs).
use crate::browser::Browser;
use crate::import::{self, Kind, Private, Profile};
use crate::passwords::{self, Entry, Login, copy_secret, site};
use crate::wallet::{Address, Card, CardEntry};
use adw::prelude::*;
use anyhow::Context;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_widgets::wallet::{self as wallet_page, Wallet};
use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// More logins than this are not listed at once; the search field finds the rest.
const MOST_SHOWN: usize = 300;
const HIDDEN: &str = "••••••••••";

thread_local! {
    /// There is one of these windows at most.
    static OPEN: RefCell<Weak<Manager>> = const { RefCell::new(Weak::new()) };
}

pub struct Manager {
    browser: Weak<Browser>,
    window: adw::Window,
    toasts: adw::ToastOverlay,
    search: gtk::SearchEntry,
    /// One group for each site.
    list: gtk::Box,
    /// The sites where nothing is offered.
    never: adw::PreferencesGroup,
    never_rows: RefCell<Vec<adw::ActionRow>>,
    wallet: OnceCell<Rc<Wallet<Manager>>>,
}

impl wallet_page::Host for Manager {
    const KEPT: &'static str = "Locked by Windows to your account on this computer";
    const CANNOT_READ: &'static str = "Could not read what is saved";
    const CARD_GONE: &'static str = "This card is no longer saved";

    fn toast(&self, text: &str) {
        Manager::toast(self, text);
    }

    fn toast_with(&self, text: &str, button: &str, clicked: impl Fn() + 'static) {
        let toast = adw::Toast::builder().title(text).use_markup(false).button_label(button).timeout(8).build();
        toast.connect_button_clicked(move |_| clicked());
        self.toasts.add_toast(toast);
    }

    fn window(&self) -> gtk::Widget {
        self.window.clone().into()
    }

    async fn cards(&self) -> anyhow::Result<Vec<CardEntry>> {
        self.wallet_file(|vault| vault.cards())
    }

    async fn card(&self, id: &str) -> anyhow::Result<Option<Card>> {
        self.wallet_file(|vault| vault.card(id))
    }

    async fn save_card(&self, card: &Card) -> anyhow::Result<()> {
        self.wallet_file(|vault| vault.save_card(card))
    }

    async fn delete_card(&self, id: &str) -> anyhow::Result<()> {
        self.wallet_file(|vault| vault.delete_card(id))
    }

    async fn addresses(&self) -> anyhow::Result<Vec<Address>> {
        self.wallet_file(|vault| vault.addresses())
    }

    async fn save_address(&self, address: &Address) -> anyhow::Result<()> {
        self.wallet_file(|vault| vault.save_address(address))
    }

    async fn delete_address(&self, id: &str) -> anyhow::Result<()> {
        self.wallet_file(|vault| vault.delete_address(id))
    }
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build()
}

/// The origin for what someone typed as a site: `example.com` means `https://example.com`.
fn typed_origin(text: &str) -> Option<String> {
    let text = text.trim();
    let address = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    passwords::origin(&address).filter(|origin| origin.contains('.') || origin.contains("localhost"))
}

fn many(count: usize, one: &str) -> String {
    if count == 1 { format!("1 {one}") } else { format!("{count} {one}s") }
}

/// Where a browser that keeps its passwords to itself writes them to a file.
fn export_page(browser: &str) -> &'static str {
    match browser {
        "Edge" => "edge://settings/autofill/passwords",
        "Brave" => "brave://password-manager/settings",
        "Vivaldi" => "vivaldi://password-manager/settings",
        "Opera" | "Opera GX" => "opera://password-manager/settings",
        _ => "chrome://password-manager/settings",
    }
}

/// How to get that file, step by step, with the address to copy.
fn steps(browser: &str) -> adw::PreferencesGroup {
    let address = export_page(browser);
    let first = adw::ActionRow::builder().title(format!("1. Open this in {browser}")).subtitle(address).use_markup(false).subtitle_selectable(true).build();
    let copy = icon_button("edit-copy-symbolic", "Copy the address");
    copy.connect_clicked(move |copy| {
        copy.clipboard().set_text(address);
        copy.set_icon_name("object-select-symbolic");
    });
    first.add_suffix(&copy);
    let place = if browser == "Edge" { "It is in the menu with the three dots, above the list" } else { "It may be called “Download file”" };
    let second = adw::ActionRow::builder().title("2. Choose “Export passwords” and save the file").subtitle(place).use_markup(false).build();
    let third = adw::ActionRow::builder().title("3. Come back here and choose that file").use_markup(false).build();
    let group = adw::PreferencesGroup::new();
    for row in [first, second, third] {
        group.add(&row);
    }
    group
}

pub fn open(browser: &Rc<Browser>) {
    if let Some(open) = OPEN.with_borrow(Weak::upgrade) {
        open.refresh();
        return open.window.present();
    }
    let this = Manager::new(browser);
    OPEN.set(Rc::downgrade(&this));
    this.refresh();
    this.window.present();
    // The window keeps it, until it is closed.
    let window = this.window.clone();
    let kept = RefCell::new(Some(this));
    window.connect_destroy(move |_| drop(kept.take()));
}

impl Manager {
    fn new(browser: &Rc<Browser>) -> Rc<Self> {
        let window = adw::Window::builder().transient_for(browser.window()).title("Passwords").default_width(620).default_height(680).build();
        let this = Rc::new(Self {
            browser: Rc::downgrade(browser),
            toasts: adw::ToastOverlay::new(),
            search: gtk::SearchEntry::builder().placeholder_text("Search logins").hexpand(true).build(),
            list: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).build(),
            never: adw::PreferencesGroup::builder().title("Never Offered On").build(),
            never_rows: RefCell::default(),
            wallet: OnceCell::new(),
            window,
        });

        let page = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::new();
        let switch = |title: &str, subtitle: &str, on: bool, set: fn(&mut crate::settings::Settings, bool)| {
            let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
            row.connect_active_notify(clone!(
                #[weak]
                browser,
                move |row| {
                    set(&mut browser.settings.borrow_mut(), row.is_active());
                    browser.save_settings();
                }
            ));
            group.add(&row);
        };
        let (offer, fill, cards, addresses) = {
            let settings = browser.settings.borrow();
            (settings.offer_passwords, settings.fill_logins, settings.fill_cards, settings.fill_addresses)
        };
        switch("Offer to save passwords", "When you sign in somewhere. Windows locks them to your account on this computer", offer, |s, on| s.offer_passwords = on);
        switch("Fill in passwords", "As a page opens, if you have one login for the site. With more, you choose", fill, |s, on| s.fill_logins = on);
        switch("Fill in payment cards", "Offers your cards when you pay, and to save new ones", cards, |s, on| s.fill_cards = on);
        switch("Fill in addresses", "Offers your addresses in forms, and to save new ones", addresses, |s, on| s.fill_addresses = on);
        page.add(&group);
        let _ = this.wallet.set(Wallet::new(&this, &page));

        let group = adw::PreferencesGroup::builder().title("Saved Logins").build();
        let menu = gio::Menu::new();
        for (label, action) in [("Import from Another Browser…", "import-browser"), ("Import from a File…", "import-file"), ("Export to a File…", "export-file")] {
            menu.append(Some(label), Some(&format!("logins.{action}")));
        }
        let actions = gio::SimpleActionGroup::new();
        let add_action = |name: &str, run: fn(Rc<Manager>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(clone!(
                #[weak]
                this,
                move |_, _| run(this)
            ));
            actions.add_action(&action);
        };
        add_action("import-browser", |this| drop(glib::spawn_future_local(this.import_browser())));
        add_action("import-file", |this| drop(glib::spawn_future_local(this.import_file())));
        add_action("export-file", |this| drop(glib::spawn_future_local(this.export_file())));
        this.window.insert_action_group("logins", Some(&actions));
        let add = gtk::Button::builder().label("Add").css_classes(["suggested-action"]).build();
        let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("Import and export").menu_model(&menu).build();
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        tools.append(&this.search);
        tools.append(&add);
        tools.append(&more);
        group.add(&tools);
        group.add(&this.list);
        page.add(&group);
        let toast = clone!(
            #[weak]
            this,
            move |text: &str| this.toast(text)
        );
        page.add(&crate::passkeys::group(browser, &this.window, toast));
        page.add(&this.never);
        add.connect_clicked(clone!(
            #[weak]
            this,
            move |_| this.edit(None)
        ));
        this.search.connect_search_changed(clone!(
            #[weak]
            this,
            move |_| this.render()
        ));

        this.toasts.set_child(Some(&page));
        let content = adw::ToolbarView::builder().content(&this.toasts).build();
        content.add_top_bar(&adw::HeaderBar::new());
        this.window.set_content(Some(&content));
        this
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    /// Runs something with the logins, and tells the user if it fails.
    fn with<T>(&self, act: impl FnOnce(&passwords::Vault) -> anyhow::Result<T>) -> Option<T> {
        let browser = self.browser.upgrade()?;
        browser.vault().and_then(act).map_err(|why| self.toast(&format!("Could not use the saved passwords: {why:#}"))).ok()
    }

    /// Runs something with the file of the logins, which has the cards and addresses too.
    fn wallet_file<T>(&self, act: impl FnOnce(&passwords::Vault) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let browser = self.browser.upgrade().context("the browser's window was closed")?;
        browser.vault().and_then(act)
    }

    /// Shows everything anew.
    pub fn refresh(self: &Rc<Self>) {
        self.render();
        if let Some(wallet) = self.wallet.get().cloned() {
            glib::spawn_future_local(async move { wallet.reload().await });
        }
        let Some(browser) = self.browser.upgrade() else { return };
        for row in self.never_rows.take() {
            self.never.remove(&row);
        }
        let sites: Vec<String> = browser.settings.borrow().never_save.iter().cloned().collect();
        self.never.set_visible(!sites.is_empty());
        let rows = sites.into_iter().map(|origin| {
            let row = adw::ActionRow::builder().title(site(&origin)).use_markup(false).build();
            let remove = icon_button("user-trash-symbolic", "Offer again on this site");
            row.add_suffix(&remove);
            remove.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                browser,
                move |_| {
                    browser.settings.borrow_mut().never_save.remove(&origin);
                    browser.save_settings();
                    this.refresh();
                }
            ));
            self.never.add(&row);
            row
        });
        self.never_rows.replace(rows.collect());
    }

    fn render(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let entries = self.with(|vault| vault.list()).unwrap_or_default();
        let words: Vec<String> = self.search.text().to_lowercase().split_whitespace().map(Into::into).collect();
        let fits = |e: &&Entry| {
            let text = format!("{} {}", e.origin, e.username).to_lowercase();
            words.iter().all(|w| text.contains(w))
        };
        let found: Vec<&Entry> = entries.iter().filter(fits).collect();
        if found.is_empty() {
            let (title, text) = if entries.is_empty() {
                ("No Saved Logins", "Sign in somewhere and R3DBrowser offers to remember it, or bring them over from the browser you used before.")
            } else {
                ("Nothing Found", "No saved login has these words.")
            };
            let empty = adw::StatusPage::builder().icon_name("dialog-password-symbolic").title(title).description(text).css_classes(["compact"]).build();
            if entries.is_empty() {
                let bring = gtk::Button::builder().label("Import…").halign(gtk::Align::Center).css_classes(["pill", "suggested-action"]).action_name("logins.import-browser").build();
                empty.set_child(Some(&bring));
            }
            return self.list.append(&empty);
        }
        // The list is sorted by site, so the logins of one site follow each other.
        for logins in found[..found.len().min(MOST_SHOWN)].chunk_by(|a, b| a.origin == b.origin) {
            let group = adw::PreferencesGroup::builder().title(glib::markup_escape_text(&site(&logins[0].origin))).build();
            if logins[0].origin.starts_with("http://") {
                group.set_description(Some("Not secure: this site is signed in to without HTTPS"));
            }
            logins.iter().for_each(|entry| group.add(&self.row(entry)));
            self.list.append(&group);
        }
        if found.len() > MOST_SHOWN {
            let more = format!("{} more. Search to find them.", found.len() - MOST_SHOWN);
            self.list.append(&gtk::Label::builder().label(more).css_classes(["dim-label"]).build());
        }
    }

    /// The password of a login, or `None` after telling the user why not.
    fn secret(&self, entry: &Entry) -> Option<String> {
        let secret = self.with(|vault| vault.secret(entry))?;
        if secret.is_none() {
            self.toast("Windows does not open this password for you");
        }
        secret
    }

    fn row(self: &Rc<Self>, entry: &Entry) -> adw::ActionRow {
        let name = if entry.username.is_empty() { "No username" } else { &entry.username };
        let row = adw::ActionRow::builder().title(name).subtitle(HIDDEN).use_markup(false).css_classes(["login"]).build();
        let reveal = gtk::ToggleButton::builder().icon_name("view-reveal-symbolic").tooltip_text("Show the password").valign(gtk::Align::Center).css_classes(["flat"]).build();
        let copy_name = icon_button("avatar-default-symbolic", "Copy the username");
        let copy = icon_button("edit-copy-symbolic", "Copy the password");
        let edit = icon_button("document-edit-symbolic", "Edit");
        let delete = icon_button("user-trash-symbolic", "Delete");
        for button in [reveal.upcast_ref::<gtk::Widget>(), copy_name.upcast_ref(), copy.upcast_ref(), edit.upcast_ref(), delete.upcast_ref()] {
            row.add_suffix(button);
        }
        copy_name.set_sensitive(!entry.username.is_empty());
        reveal.connect_toggled(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            row,
            #[strong]
            entry,
            move |reveal| {
                let shown = reveal.is_active().then(|| this.secret(&entry)).flatten();
                reveal.set_icon_name(if shown.is_some() { "view-conceal-symbolic" } else { "view-reveal-symbolic" });
                row.set_subtitle(shown.as_deref().unwrap_or(HIDDEN));
            }
        ));
        copy_name.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            entry,
            move |button| {
                button.clipboard().set_text(&entry.username);
                this.toast("Username copied");
            }
        ));
        copy.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            entry,
            move |_| {
                let (Some(secret), Some(browser)) = (this.secret(&entry), this.browser.upgrade()) else { return };
                let copied = copy_secret(browser.hwnd(), &secret);
                this.toast(if copied { "Password copied. It leaves the clipboard in 30 seconds" } else { "Another program is using the clipboard. Try again" });
            }
        ));
        edit.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            entry,
            move |_| this.edit(Some(entry.clone()))
        ));
        delete.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            entry,
            move |_| this.delete(&entry)
        ));
        row
    }

    /// Deletes a login, and offers to bring it back.
    fn delete(self: &Rc<Self>, entry: &Entry) {
        let secret = self.with(|vault| vault.secret(entry)).flatten();
        if self.with(|vault| vault.delete(entry)).is_none() {
            return;
        }
        self.render();
        let toast = adw::Toast::builder().title(format!("Deleted the login for {}", site(&entry.origin))).use_markup(false).build();
        if let Some(password) = secret {
            let login = Login { origin: entry.origin.clone(), username: entry.username.clone(), password };
            toast.set_button_label(Some("Undo"));
            toast.connect_button_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.with(|vault| vault.save(&login));
                    this.render();
                }
            ));
        }
        self.toasts.add_toast(toast);
    }

    /// Keeps a login, in place of `old` if that is given. `Err` says what to tell the user.
    pub fn store(self: &Rc<Self>, old: Option<&Entry>, site: &str, username: &str, password: &str) -> Result<(), String> {
        let origin = typed_origin(site).ok_or("That is not the address of a site")?;
        if password.is_empty() {
            return Err("A login needs a password".into());
        }
        let entry = Entry { origin: origin.clone(), username: username.into() };
        let browser = self.browser.upgrade().ok_or("The browser is closing")?;
        let vault = browser.vault().map_err(|why| format!("{why:#}"))?;
        let kept = |why: anyhow::Error| format!("{why:#}");
        if old != Some(&entry) && vault.at(&origin).map_err(kept)?.contains(&entry) {
            return Err(format!("There is a login for {username} on {} already", passwords::site(&origin)));
        }
        vault.save(&Login { origin, username: username.into(), password: password.into() }).map_err(kept)?;
        if let Some(old) = old.filter(|old| **old != entry) {
            vault.delete(old).map_err(kept)?;
        }
        self.render();
        Ok(())
    }

    /// Asks for a new login, or for changes to one.
    fn edit(self: &Rc<Self>, old: Option<Entry>) {
        let at = |part: fn(&Entry) -> &String| old.as_ref().map_or(String::new(), |entry| part(entry).clone());
        let place = adw::EntryRow::builder().title("Site").text(at(|e| &e.origin)).input_purpose(gtk::InputPurpose::Url).build();
        let username = adw::EntryRow::builder().title("Username").text(at(|e| &e.username)).build();
        let password = adw::PasswordEntryRow::builder().title("Password").build();
        if let Some(secret) = old.as_ref().and_then(|old| self.secret(old)) {
            password.set_text(&secret);
        }
        let generate = icon_button("view-refresh-symbolic", "Make a strong password");
        password.add_suffix(&generate);
        let verdict = gtk::Label::builder().xalign(0.0).wrap(true).margin_top(8).margin_start(4).css_classes(["caption"]).build();
        let group = adw::PreferencesGroup::new();
        for widget in [place.upcast_ref::<gtk::Widget>(), username.upcast_ref(), password.upcast_ref(), verdict.upcast_ref()] {
            group.add(widget);
        }
        let dialog = adw::AlertDialog::builder().heading(if old.is_some() { "Edit Login" } else { "Add Login" }).extra_child(&group).close_response("cancel").default_response("save").build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("save", "Save");
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        password.connect_changed(clone!(
            #[weak]
            verdict,
            #[weak]
            username,
            move |password| {
                let weak = passwords::weakness(&password.text(), &username.text()).filter(|_| !password.text().is_empty());
                verdict.set_label(&weak.map(|why| format!("Easy to guess: {}", why.to_lowercase())).unwrap_or_default());
            }
        ));
        generate.connect_clicked(clone!(
            #[weak]
            password,
            #[weak]
            verdict,
            move |_| {
                password.set_text(&passwords::generate(20));
                verdict.set_label("A new random password. Remember to change it on the site too.");
            }
        ));
        dialog.connect_response(Some("save"), clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _| {
                if let Err(why) = this.store(old.as_ref(), &place.text(), &username.text(), &password.text()) {
                    this.toast(&why);
                }
            }
        ));
        dialog.present(Some(&self.window));
    }

    // ---- Import and export ----

    /// Asks something with a few answers, and gives the one that was picked.
    async fn ask(&self, heading: &str, body: &str, extra: Option<&gtk::Widget>, answers: &[(&str, &str, adw::ResponseAppearance)]) -> String {
        let dialog = adw::AlertDialog::builder().heading(heading).body(body).close_response(answers[0].0).build();
        dialog.set_extra_child(extra);
        for (id, label, looks) in answers {
            dialog.add_response(id, label);
            dialog.set_response_appearance(id, *looks);
        }
        dialog.set_default_response(answers.last().map(|answer| answer.0));
        dialog.choose_future(Some(&self.window)).await.into()
    }

    fn kept(self: &Rc<Self>, logins: &[Login], from: &str) {
        if let Some(new) = self.with(|vault| vault.save_all(logins)) {
            let known = logins.len() - new;
            let known = if known > 0 { format!(", {known} were here already") } else { String::new() };
            self.toast(&format!("Imported {} from {from}{known}", many(new, "login")));
            self.render();
        }
    }

    async fn import_browser(self: Rc<Self>) {
        use adw::ResponseAppearance::{Default, Suggested};
        let profiles = import::profiles(&import::folders());
        if profiles.is_empty() {
            let why = "No other browser on this computer has saved passwords. If you have them in a file, from a password manager say, import that.";
            if self.ask("Nothing to Import", why, None, &[("close", "Close", Default), ("file", "Choose a File…", Suggested)]).await == "file" {
                self.import_file().await;
            }
            return;
        }
        let group = adw::PreferencesGroup::new();
        let choices: Vec<gtk::CheckButton> = profiles.iter().map(|_| gtk::CheckButton::new()).collect();
        for (profile, choice) in profiles.iter().zip(&choices) {
            choice.set_group(Some(&choices[0]).filter(|first| *first != choice));
            let row = adw::ActionRow::builder().title(profile.browser).subtitle(&profile.name).use_markup(false).activatable_widget(choice).build();
            row.add_prefix(choice);
            group.add(&row);
        }
        choices[0].set_active(true);
        let body = "The passwords stay where they are, and are copied to R3DBrowser.";
        if self.ask("Import Passwords", body, Some(group.upcast_ref()), &[("cancel", "Cancel", Default), ("import", "Import", Suggested)]).await != "import" {
            return;
        }
        let picked = choices.iter().position(|choice| choice.is_active()).unwrap_or(0);
        self.import_from(&profiles[picked]).await;
    }

    async fn import_from(self: &Rc<Self>, profile: &Profile) {
        use adw::ResponseAppearance::{Default, Suggested};
        let Some(data) = self.browser.upgrade().map(|browser| browser.data().to_path_buf()) else { return };
        let mut primary = String::new();
        let found = loop {
            let (data, from, with) = (data.clone(), profile.clone(), primary.clone());
            let read = move || {
                let private = Private::new(&data)?;
                import::read(&from, private.path(), &with)
            };
            match gio::spawn_blocking(read).await {
                Ok(Ok(found)) => break found,
                Ok(Err(why)) if profile.kind == Kind::Firefox && why.to_string().contains("primary password") => {
                    let entry = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build();
                    let body = if primary.is_empty() { "Firefox locks its passwords with a primary password." } else { "That was not it. Try again." };
                    if self.ask("Firefox's Primary Password", body, Some(entry.upcast_ref()), &[("cancel", "Cancel", Default), ("go", "Import", Suggested)]).await != "go" {
                        return;
                    }
                    primary = entry.text().into();
                }
                Ok(Err(why)) => return self.toast(&format!("{}: {why:#}", profile.browser)),
                Err(_) => return self.toast(&format!("Could not read the passwords of {}", profile.browser)),
            }
        };
        if !found.logins.is_empty() || found.kept_back + found.locked == 0 {
            self.kept(&found.logins, profile.browser);
        }
        self.keep_wallet(&found, profile.browser);
        self.keep_cookies(&found, profile.browser).await;
        if found.kept_back > 0 {
            let browser = profile.browser;
            let heading = format!("{browser} Keeps Its Passwords to Itself");
            let body = format!("It lets no other program read them, but it can put your {} into a file.", many(found.kept_back, "password"));
            let steps = steps(browser);
            if self.ask(&heading, &body, Some(steps.upcast_ref()), &[("later", "Later", Default), ("file", "Choose the File…", Suggested)]).await == "file" {
                self.clone().import_file().await;
            }
        } else if found.locked > 0 {
            self.toast(&format!("{} of {} could not be unlocked", many(found.locked, "password"), profile.browser));
        }
    }

    /// Offers to take the cookies of the other browser along, which keep the user signed in.
    async fn keep_cookies(self: &Rc<Self>, found: &import::Found, browser: &str) {
        use adw::ResponseAppearance::{Default, Suggested};
        let Some(window) = self.browser.upgrade().filter(|_| !found.cookies.is_empty()) else { return };
        let body = format!("{} of {browser}. They keep you signed in to most sites.", many(found.cookies.len(), "cookie"));
        if self.ask("Import the Cookies Too?", &body, None, &[("no", "Not Now", Default), ("yes", "Import", Suggested)]).await != "yes" {
            return;
        }
        found.cookies.iter().for_each(|cookie| window.engine().set_cookie(cookie, || {}));
        self.toast(&format!("Imported {} from {browser}", many(found.cookies.len(), "cookie")));
    }

    /// Keeps the addresses and cards that came with an import, and says what did not come.
    fn keep_wallet(self: &Rc<Self>, found: &import::Found, browser: &str) {
        let kept = self.with(|vault| {
            let before = (vault.addresses()?.len(), vault.cards()?.len());
            found.addresses.iter().try_for_each(|address| vault.save_address(address))?;
            found.cards.iter().try_for_each(|card| vault.save_card(card))?;
            Ok((vault.addresses()?.len() - before.0, vault.cards()?.len() - before.1))
        });
        if let Some((addresses, cards)) = kept.filter(|new| *new != (0, 0)) {
            let parts = [(addresses, "address"), (cards, "card")].into_iter().filter(|(count, _)| *count > 0).map(|(count, one)| if one == "address" && count != 1 { format!("{count} addresses") } else { many(count, one) });
            self.toast(&format!("Imported {} from {browser}", parts.collect::<Vec<_>>().join(" and ")));
            self.refresh();
        }
        if found.cards_left > 0 {
            self.toast(&format!("{browser} keeps {} to itself. No other program can read {}", many(found.cards_left, "card"), if found.cards_left == 1 { "it" } else { "them" }));
        }
    }

    async fn import_file(self: Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Exported passwords (CSV)"));
        filter.add_suffix("csv");
        let filters = gio::ListStore::from_iter([filter]);
        let dialog = gtk::FileDialog::builder().title("Import Passwords").filters(&filters).build();
        let Some(path) = dialog.open_future(Some(&self.window)).await.ok().and_then(|file| file.path()) else { return };
        self.import_from_file(&path).await;
    }

    async fn import_from_file(self: &Rc<Self>, path: &Path) {
        use adw::ResponseAppearance::{Default, Destructive};
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let read = std::fs::read(path).map_err(anyhow::Error::from).and_then(|bytes| passwords::from_csv(&String::from_utf8_lossy(&bytes)));
        let (logins, skipped) = match read {
            Ok(read) => read,
            Err(why) => return self.toast(&format!("{name}: {why:#}")),
        };
        self.kept(&logins, &name);
        if skipped > 0 {
            self.toast(&format!("{} in the file had no site or no password", many(skipped, "line")));
        }
        if logins.is_empty() {
            return;
        }
        let body = format!("Anyone who opens {name} can read your passwords. They are in R3DBrowser now, locked by Windows.");
        if self.ask("Delete the File?", &body, None, &[("keep", "Keep It", Default), ("delete", "Delete", Destructive)]).await == "delete" {
            match std::fs::remove_file(path) {
                Ok(()) => self.toast(&format!("{name} is deleted")),
                Err(why) => self.toast(&format!("Could not delete {name}: {why}")),
            }
        }
    }

    async fn export_file(self: Rc<Self>) {
        use adw::ResponseAppearance::{Default, Destructive};
        let body = "The file holds all your passwords as plain text. Anyone who opens it can read them, so delete it once you are done with it.";
        if self.ask("Export Passwords?", body, None, &[("cancel", "Cancel", Default), ("export", "Export…", Destructive)]).await != "export" {
            return;
        }
        let dialog = gtk::FileDialog::builder().title("Export Passwords").initial_name("passwords.csv").build();
        let Some(path): Option<PathBuf> = dialog.save_future(Some(&self.window)).await.ok().and_then(|file| file.path()) else { return };
        let Some((logins, _)) = self.with(|vault| vault.all()) else { return };
        match std::fs::write(&path, passwords::to_csv(&logins)) {
            Ok(()) => self.toast(&format!("Exported {}", many(logins.len(), "login"))),
            Err(why) => self.toast(&format!("Could not write the file: {why}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_are_understood_as_they_are_typed() {
        for (typed, origin) in [("example.com", Some("https://example.com")), (" http://a.test/login ", Some("http://a.test")), ("localhost:3000", Some("https://localhost:3000")), ("not a site", None), ("", None), ("word", None)] {
            assert_eq!(typed_origin(typed).as_deref(), origin, "{typed}");
        }
    }
}
