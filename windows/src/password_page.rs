//! The page of the settings with the saved passwords: finding, showing, changing, checking and
//! exporting them. It holds none: each is unlocked when it is shown, copied or exported. The cards
//! and addresses are here too (widgets/src/wallet.rs).
use crate::browser::Browser;
use crate::passwords::{self, Entry, Login, copy_secret, site};
use crate::settings_window::{self, Prefs};
use crate::wallet::{Address, Card, CardEntry};
use adw::prelude::*;
use anyhow::Context;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_widgets::prefs::{self, Removable};
use r3dbrowser_widgets::wallet::{self as wallet_page, Wallet};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// More logins than this are not listed at once; the search field finds the rest.
const MOST_SHOWN: usize = 300;
const HIDDEN: &str = "••••••••••";

thread_local! {
    /// The page in the open settings window.
    static OPEN: RefCell<Weak<Manager>> = const { RefCell::new(Weak::new()) };
}

pub struct Manager {
    prefs: Weak<Prefs>,
    search: gtk::SearchEntry,
    /// One group for each site.
    list: gtk::Box,
    /// What the last check found wrong with a login.
    problems: RefCell<HashMap<Entry, String>>,
    never: OnceCell<Rc<Removable>>,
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
        if let Some(prefs) = self.prefs.upgrade() {
            prefs.frame.toast_with(text, button, clicked);
        }
    }

    fn window(&self) -> gtk::Widget {
        self.window().expect("the page is in a window").upcast()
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

/// Shows the page: the Passwords command.
pub fn open(browser: &Rc<Browser>) {
    settings_window::open(browser, "passwords");
}

/// The steps to bring over a file of passwords, on the page.
pub fn import_file(browser: &Rc<Browser>) {
    open(browser);
    if let Some(this) = OPEN.with_borrow(Weak::upgrade) {
        glib::spawn_future_local(this.import_file());
    }
}

/// The page may have been open while something was saved.
pub fn changed() {
    if let Some(this) = OPEN.with_borrow(Weak::upgrade) {
        this.refresh();
    }
}

/// The page for the settings. What it lists is read when it is looked at.
pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let host = &prefs.shared;
    let page = adw::PreferencesPage::new();
    let this = Rc::new(Manager {
        prefs: Rc::downgrade(prefs),
        search: gtk::SearchEntry::builder().placeholder_text("Search logins").hexpand(true).build(),
        list: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).build(),
        problems: RefCell::default(),
        never: OnceCell::new(),
        wallet: OnceCell::new(),
    });
    OPEN.set(Rc::downgrade(&this));

    let group = prefs::group(&page, "", "");
    group.add(&prefs::switch(host, "Offer to save passwords", "When you sign in somewhere. Windows locks them to your account on this computer", |s| s.offer_passwords, |s, on| s.offer_passwords = on));
    group.add(&prefs::switch(host, "Fill in passwords", "As a page opens, if you have one login for the site. With more, you choose", |s| s.fill_logins, |s, on| s.fill_logins = on));
    group.add(&prefs::switch(host, "Fill in payment cards", "Offers your cards when you pay, and to save new ones", |s| s.fill_cards, |s, on| s.fill_cards = on));
    group.add(&prefs::switch(host, "Fill in addresses", "Offers your addresses in forms, and to save new ones", |s| s.fill_addresses, |s, on| s.fill_addresses = on));
    let _ = this.wallet.set(Wallet::new(&this, &page));

    let group = prefs::group(&page, "Saved Logins", "");
    if let Some(browser) = prefs.browser() {
        let toast = clone!(
            #[weak]
            this,
            move |text: &str| this.toast(text)
        );
        page.add(&crate::passkeys::group(&browser, &prefs.window, toast));
    }

    let menu = gio::Menu::new();
    let section = gio::Menu::new();
    section.append(Some("Check for Weak and Reused Passwords"), Some("logins.check"));
    menu.append_section(None, &section);
    let section = gio::Menu::new();
    for (label, action) in [("Import from Another Browser…", "import-browser"), ("Import from a File…", "import-file"), ("Export to a File…", "export-file")] {
        section.append(Some(label), Some(&format!("logins.{action}")));
    }
    menu.append_section(None, &section);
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
    add_action("check", |this| this.check());
    add_action("import-browser", |this| {
        if let (Some(browser), Some(window)) = (this.browser(), this.window()) {
            crate::importing::import_over(&browser, window.upcast_ref());
        }
    });
    add_action("import-file", |this| drop(glib::spawn_future_local(this.import_file())));
    add_action("export-file", |this| drop(glib::spawn_future_local(this.export_file())));
    page.insert_action_group("logins", Some(&actions));

    let add = gtk::Button::builder().label("Add").css_classes(["suggested-action"]).build();
    let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text("Check, import and export").menu_model(&menu).build();
    let tools = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    tools.append(&this.search);
    tools.append(&add);
    tools.append(&more);
    group.add(&tools);
    group.add(&this.list);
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

    let group = prefs::group(&page, "Never Offer to Save On", "");
    let never = adw::EntryRow::builder().title("Add a site, such as bank.example.com").show_apply_button(true).build();
    group.add(&never);
    let list = Removable::new(
        &group,
        "No sites yet",
        clone!(
            #[weak]
            host,
            #[upgrade_or_default]
            move || prefs::Host::settings(&*host).never_save.iter().map(|origin| (site(origin), String::new(), origin.clone())).collect()
        ),
        clone!(
            #[weak]
            host,
            move |origin| prefs::Host::change(&host, &|s| {
                s.never_save.remove(origin);
            })
        ),
    );
    never.connect_apply(clone!(
        #[weak]
        prefs,
        #[weak]
        list,
        move |never| match typed_origin(&never.text()) {
            Some(origin) => {
                prefs::Host::change(&prefs.shared, &|s| {
                    s.never_save.insert(origin.clone());
                });
                never.set_text("");
                list.refresh();
            }
            None => prefs.frame.toast("That is not the name of a site"),
        }
    ));
    let _ = this.never.set(list);
    // Each time it is looked at: something may have been saved meanwhile.
    page.connect_map(clone!(
        #[weak]
        this,
        move |_| this.refresh()
    ));
    prefs::keep(&page, this);
    page
}

impl Manager {
    fn browser(&self) -> Option<Rc<Browser>> {
        self.prefs.upgrade()?.browser()
    }

    fn window(&self) -> Option<adw::Window> {
        Some(self.prefs.upgrade()?.window.clone())
    }

    fn toast(&self, text: &str) {
        if let Some(prefs) = self.prefs.upgrade() {
            prefs.frame.toast(text);
        }
    }

    /// Looks for passwords that are easy to guess or used twice, and marks them in the list.
    fn check(self: Rc<Self>) {
        let Some((logins, _)) = self.with(|vault| vault.all()) else { return };
        let mut check = passwords::Check::new();
        for login in logins {
            check.add(Entry { origin: login.origin, username: login.username }, &login.password);
        }
        let (problems, says) = check.found();
        self.problems.replace(problems);
        self.render();
        self.toast(&says);
    }

    /// Runs something with the logins, and tells the user if it fails.
    fn with<T>(&self, act: impl FnOnce(&passwords::Vault) -> anyhow::Result<T>) -> Option<T> {
        let browser = self.browser()?;
        browser.vault().and_then(act).map_err(|why| self.toast(&format!("Could not use the saved passwords: {why:#}"))).ok()
    }

    /// Runs something with the file of the logins, which has the cards and addresses too.
    fn wallet_file<T>(&self, act: impl FnOnce(&passwords::Vault) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let browser = self.browser().context("the browser's window was closed")?;
        browser.vault().and_then(act)
    }

    /// Shows everything anew.
    pub fn refresh(self: &Rc<Self>) {
        self.render();
        if let Some(wallet) = self.wallet.get().cloned() {
            glib::spawn_future_local(async move { wallet.reload().await });
        }
        if let Some(never) = self.never.get() {
            never.refresh();
        }
    }

    fn render(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let entries = self.with(|vault| vault.list()).unwrap_or_default();
        self.problems.borrow_mut().retain(|entry, _| entries.contains(entry));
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
            // Not an `adw::StatusPage`: that scrolls by itself, and is squeezed in a page that does too.
            let empty = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(24).margin_bottom(24).build();
            empty.append(&gtk::Image::builder().icon_name("dialog-password-symbolic").pixel_size(64).css_classes(["dim-label"]).build());
            empty.append(&gtk::Label::builder().label(title).css_classes(["title-2"]).build());
            empty.append(&gtk::Label::builder().label(text).wrap(true).max_width_chars(50).justify(gtk::Justification::Center).build());
            if entries.is_empty() {
                let bring = gtk::Button::builder().label("Import…").halign(gtk::Align::Center).margin_top(6).css_classes(["pill", "suggested-action"]).action_name("logins.import-browser").build();
                empty.append(&bring);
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
        let problem = self.problems.borrow().get(entry).cloned();
        let hidden = problem.as_ref().map_or(HIDDEN.to_string(), |problem| format!("{HIDDEN}  ·  {problem}"));
        row.set_subtitle(&hidden);
        if let Some(problem) = problem {
            row.add_suffix(&gtk::Image::builder().icon_name("dialog-warning-symbolic").tooltip_text(problem).css_classes(["warning"]).build());
        }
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
                reveal.set_tooltip_text(Some(if shown.is_some() { "Hide the password" } else { "Show the password" }));
                row.set_subtitle(shown.as_deref().unwrap_or(&hidden));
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
                let (Some(secret), Some(browser)) = (this.secret(&entry), this.browser()) else { return };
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
        let deleted = format!("Deleted the login for {}", site(&entry.origin));
        let Some(password) = secret else { return self.toast(&deleted) };
        let login = Login { origin: entry.origin.clone(), username: entry.username.clone(), password };
        wallet_page::Host::toast_with(&**self, &deleted, "Undo", clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                this.with(|vault| vault.save(&login));
                this.render();
            }
        ));
    }

    /// Keeps a login, in place of `old` if that is given. `Err` says what to tell the user.
    pub fn store(self: &Rc<Self>, old: Option<&Entry>, site: &str, username: &str, password: &str) -> Result<(), String> {
        let origin = typed_origin(site).ok_or("That is not the address of a site")?;
        if password.is_empty() {
            return Err("A login needs a password".into());
        }
        let entry = Entry { origin: origin.clone(), username: username.into() };
        let browser = self.browser().ok_or("The browser is closing")?;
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
        dialog.present(self.window().as_ref());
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
        dialog.choose_future(self.window().as_ref()).await.into()
    }

    fn kept(self: &Rc<Self>, logins: &[Login], from: &str) {
        if let Some(new) = self.with(|vault| vault.save_all(logins)) {
            let known = logins.len() - new;
            let known = if known > 0 { format!(", {known} were here already") } else { String::new() };
            self.toast(&format!("Imported {} from {from}{known}", many(new, "login")));
            self.render();
        }
    }

    async fn import_file(self: Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Exported passwords (CSV)"));
        filter.add_suffix("csv");
        let filters = gio::ListStore::from_iter([filter]);
        let dialog = gtk::FileDialog::builder().title("Import Passwords").filters(&filters).build();
        let Some(path) = dialog.open_future(self.window().as_ref()).await.ok().and_then(|file| file.path()) else { return };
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
        let Some(path): Option<PathBuf> = dialog.save_future(self.window().as_ref()).await.ok().and_then(|file| file.path()) else { return };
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
