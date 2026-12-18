//! The password manager page of the settings window. Passwords are read from the keyring one at
//! a time, when one is shown, copied, checked or exported; the list itself holds none.
use crate::passkeys;
use crate::passwords::{self, Entry, Login};
use crate::preferences::{Prefs, Removable, keep, switch};
use crate::wallet_page::Wallet;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::unix::fs::OpenOptionsExt;
use std::rc::{Rc, Weak};

/// More logins than this are not listed at once; the search field finds the rest.
const MOST_SHOWN: usize = 300;
const HIDDEN: &str = "••••••••••";

pub struct Manager {
    prefs: Weak<Prefs>,
    entries: RefCell<Vec<Entry>>,
    /// What "Check Passwords" found wrong, by login.
    problems: RefCell<HashMap<Entry, String>>,
    wallet: Rc<Wallet>,
    search: gtk::SearchEntry,
    /// One group per site.
    list: gtk::Box,
}

/// Puts a secret on the clipboard, marked so that clipboard managers (KDE's Klipper and those that
/// follow it) do not keep it, and takes it off again after 30 seconds unless something else was
/// copied meanwhile.
pub fn copy_secret(clipboard: &gdk::Clipboard, secret: &str) {
    let hint = gdk::ContentProvider::for_bytes("x-kde-passwordManagerHint", &glib::Bytes::from_static(b"secret"));
    let content = gdk::ContentProvider::new_union(&[gdk::ContentProvider::for_value(&secret.to_value()), hint]);
    if clipboard.set_content(Some(&content)).is_err() {
        return;
    }
    let clipboard = clipboard.clone();
    glib::timeout_add_seconds_local_once(30, move || {
        if clipboard.content().as_ref() == Some(&content) {
            let _ = clipboard.set_content(gdk::ContentProvider::NONE);
        }
    });
}

pub fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).valign(gtk::Align::Center).css_classes(["flat"]).build()
}

pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    manager(prefs).0
}

/// The page and what drives it.
pub fn manager(prefs: &Rc<Prefs>) -> (adw::PreferencesPage, Rc<Manager>) {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();
    let group = prefs.group(&page, "", "");
    group.add(&switch(app, "Offer to save passwords", "When you sign in somewhere. They are kept in your system keyring", |s| s.offer_passwords, |s, on| s.offer_passwords = on));
    group.add(&switch(app, "Fill in passwords", "As a page opens, if you have one login for the site. With more, you choose", |s| s.fill_logins, |s, on| s.fill_logins = on));
    group.add(&switch(app, "Fill in payment cards", "Offers your cards when you pay, and to save new ones", |s| s.fill_cards, |s, on| s.fill_cards = on));
    group.add(&switch(app, "Fill in addresses", "Offers your addresses in forms, and to save new ones", |s| s.fill_addresses, |s, on| s.fill_addresses = on));
    let wallet = Wallet::new(prefs, &page);

    let group = prefs.group(&page, "Saved Logins", "");
    Passkeys::new(prefs, &page);
    let this = Rc::new(Manager {
        prefs: Rc::downgrade(prefs),
        entries: RefCell::default(),
        problems: RefCell::default(),
        wallet,
        search: gtk::SearchEntry::builder().placeholder_text("Search logins").hexpand(true).build(),
        list: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).build(),
    });

    let menu = gio::Menu::new();
    let section = gio::Menu::new();
    section.append(Some("Check for Weak and Reused Passwords"), Some("logins.check"));
    menu.append_section(None, &section);
    let section = gio::Menu::new();
    section.append(Some("Import from Another Browser…"), Some("logins.import-browser"));
    section.append(Some("Import from a File…"), Some("logins.import-file"));
    section.append(Some("Export to a File…"), Some("logins.export-file"));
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
    add_action("check", |this| {
        glib::spawn_future_local(async move { this.check().await });
    });
    add_action("import-browser", |this| import_browser(&this));
    add_action("import-file", |this| {
        glib::spawn_future_local(async move { this.import_file().await });
    });
    add_action("export-file", |this| this.export_file());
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

    let group = prefs.group(&page, "Never Offer to Save On", "");
    let never = adw::EntryRow::builder().title("Add a site, such as bank.example.com").show_apply_button(true).build();
    group.add(&never);
    let list = Removable::new(
        &group,
        "No sites yet",
        clone!(
            #[weak]
            app,
            #[upgrade_or_default]
            move || app.settings.borrow().never_save.iter().map(|origin| (passwords::site(origin), String::new(), origin.clone())).collect()
        ),
        clone!(
            #[weak]
            app,
            move |origin| app.change(|s| {
                s.never_save.remove(origin);
            })
        ),
    );
    never.connect_apply(clone!(
        #[weak]
        prefs,
        move |never| match typed_origin(&never.text()) {
            Some(origin) => {
                prefs.app.change(|s| {
                    s.never_save.insert(origin);
                });
                never.set_text("");
                list.refresh();
            }
            None => prefs.toast("That is not the name of a site"),
        }
    ));

    glib::spawn_future_local(clone!(
        #[strong]
        this,
        async move { this.reload().await }
    ));
    keep(&page, this.clone());
    (page, this)
}

/// The passkeys on the page: for which site and account, and since when. Their keys stay in the
/// keyring; a row holds none.
pub struct Passkeys {
    prefs: Weak<Prefs>,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
}

impl Passkeys {
    /// Adds the group to the page. It fills in a moment.
    fn new(prefs: &Rc<Prefs>, page: &adw::PreferencesPage) -> Rc<Self> {
        let group = prefs.group(page, "Passkeys", "Sign you in without a password. Kept in your system keyring");
        let this = Rc::new(Self { prefs: Rc::downgrade(prefs), group, rows: RefCell::default() });
        keep(page, this.clone());
        glib::spawn_future_local(clone!(
            #[strong]
            this,
            async move { this.reload().await }
        ));
        this
    }

    /// Reads the list again and shows it.
    pub async fn reload(self: &Rc<Self>) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let entries = match passkeys::list().await {
            Ok(entries) => entries,
            Err(e) => return prefs.toast(&e.message),
        };
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let mut rows = Vec::new();
        for entry in entries {
            let name = if entry.user_name.is_empty() { "No name" } else { &entry.user_name };
            let subtitle = format!("{name}  ·  Saved {}", passkeys::date(entry.created));
            let row = adw::ActionRow::builder().title(&entry.rp_id).subtitle(subtitle).use_markup(false).build();
            row.add_prefix(&gtk::Image::from_icon_name("auth-fingerprint-symbolic"));
            let delete = icon_button("user-trash-symbolic", "Delete");
            row.add_suffix(&delete);
            delete.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    let entry = entry.clone();
                    glib::spawn_future_local(async move { this.delete(entry).await });
                }
            ));
            rows.push(row);
        }
        if rows.is_empty() {
            rows.push(adw::ActionRow::builder().title("No passkeys yet").css_classes(["dim-label"]).build());
        }
        rows.iter().for_each(|row| self.group.add(row));
        self.rows.replace(rows);
    }

    /// Asks first: a deleted passkey cannot be brought back, and the account may have no other key.
    async fn delete(self: Rc<Self>, entry: passkeys::Entry) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let dialog = adw::AlertDialog::builder()
            .heading(format!("Delete the passkey for {}?", entry.rp_id))
            .body(format!(
                "You will no longer sign in as {} with it. Make sure you have another way in, and remove the passkey from your account on the site as well.",
                if entry.user_name.is_empty() { "this account" } else { &entry.user_name }
            ))
            .close_response("cancel")
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        if dialog.choose_future(Some(&prefs.window)).await != "delete" {
            return;
        }
        if let Err(e) = passkeys::delete(&entry.id).await {
            prefs.toast(&e.message);
        }
        self.reload().await;
    }
}

/// The origin for what someone typed as a site: `example.com` means `https://example.com`.
fn typed_origin(text: &str) -> Option<String> {
    let text = text.trim();
    let address = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    passwords::origin(&address).filter(|origin| origin.contains('.') || origin.contains("localhost"))
}

/// Offers to import from another browser, here rather than on the window behind this one.
fn import_browser(this: &Rc<Manager>) {
    let Some(prefs) = this.prefs.upgrade() else { return };
    let this = Rc::downgrade(this);
    crate::dialogs::import_over(&prefs.app.front(), &prefs.window, move || {
        let Some(this) = this.upgrade() else { return };
        glib::spawn_future_local(async move {
            this.reload().await;
            this.wallet.reload().await;
        });
    });
}

impl Manager {
    fn toast(&self, text: &str) {
        if let Some(prefs) = self.prefs.upgrade() {
            prefs.toast(text);
        }
    }

    /// Reads the list of logins again, without their passwords, and shows it.
    pub async fn reload(self: &Rc<Self>) {
        match passwords::list().await {
            Ok(entries) => {
                self.problems.borrow_mut().retain(|entry, _| entries.contains(entry));
                self.entries.replace(entries);
            }
            Err(e) => self.toast(&format!("Cannot read the system keyring: {e:#}")),
        }
        self.render();
    }

    #[cfg(test)]
    pub fn wallet(&self) -> &Rc<Wallet> {
        &self.wallet
    }

    #[cfg(test)]
    pub fn problems_for_test(&self) -> HashMap<Entry, String> {
        self.problems.borrow().clone()
    }

    #[cfg(test)]
    pub fn search_for_test(&self, text: &str) {
        self.search.set_text(text);
        self.search.emit_by_name::<()>("search-changed", &[]); // Otherwise sent after a short delay.
    }

    /// How many logins the list shows now.
    #[cfg(test)]
    pub fn shown(&self) -> usize {
        let mut rows = 0;
        let mut group = self.list.first_child();
        while let Some(widget) = group {
            rows += widget.widget_name().parse::<usize>().unwrap_or(0);
            group = widget.next_sibling();
        }
        rows
    }

    fn render(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let words: Vec<String> = self.search.text().to_lowercase().split_whitespace().map(Into::into).collect();
        let entries = self.entries.borrow();
        let matching = |e: &&Entry| {
            let text = format!("{} {}", e.origin, e.username).to_lowercase();
            words.iter().all(|w| text.contains(w))
        };
        let found: Vec<&Entry> = entries.iter().filter(matching).collect();
        if found.is_empty() {
            let (title, text) = if entries.is_empty() {
                ("No Saved Logins", "Sign in somewhere and R3DBrowser offers to remember it, or add one here.")
            } else {
                ("Nothing Found", "No saved login has these words.")
            };
            let empty = adw::StatusPage::builder().icon_name("dialog-password-symbolic").title(title).description(text).build();
            empty.add_css_class("compact");
            self.list.append(&empty);
            return;
        }
        // The list is sorted by site, so the logins of one site follow each other.
        for site in found[..found.len().min(MOST_SHOWN)].chunk_by(|a, b| a.origin == b.origin) {
            let group = adw::PreferencesGroup::builder().title(glib::markup_escape_text(&passwords::site(&site[0].origin))).build();
            group.set_widget_name(&site.len().to_string());
            if site[0].origin.starts_with("http://") {
                group.set_description(Some("Not secure: this site is signed in to without HTTPS"));
            }
            site.iter().for_each(|entry| group.add(&self.row(entry)));
            self.list.append(&group);
        }
        if found.len() > MOST_SHOWN {
            let more = format!("{} more. Search to find them.", found.len() - MOST_SHOWN);
            self.list.append(&gtk::Label::builder().label(more).css_classes(["dim-label"]).build());
        }
    }

    fn row(self: &Rc<Self>, entry: &Entry) -> adw::ActionRow {
        let name = if entry.username.is_empty() { "No username" } else { &entry.username };
        let row = adw::ActionRow::builder().title(name).subtitle(HIDDEN).use_markup(false).build();
        row.add_css_class("login");
        if let Some(problem) = self.problems.borrow().get(entry) {
            let warning = gtk::Image::builder().icon_name("dialog-warning-symbolic").tooltip_text(problem).css_classes(["warning"]).build();
            row.add_suffix(&warning);
            row.set_subtitle(&format!("{HIDDEN}  ·  {problem}"));
        }
        let reveal = gtk::ToggleButton::builder()
            .icon_name("view-reveal-symbolic")
            .tooltip_text("Show the password")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let copy_name = icon_button("avatar-default-symbolic", "Copy the username");
        let copy = icon_button("edit-copy-symbolic", "Copy the password");
        let edit = icon_button("document-edit-symbolic", "Edit");
        let delete = icon_button("user-trash-symbolic", "Delete");
        for button in [reveal.upcast_ref::<gtk::Widget>(), copy_name.upcast_ref(), copy.upcast_ref(), edit.upcast_ref(), delete.upcast_ref()] {
            row.add_suffix(button);
        }
        copy_name.set_sensitive(!entry.username.is_empty());

        // Runs `then` with the password of this row's login, read from the keyring just now.
        let with_secret = {
            let (this, entry) = (Rc::downgrade(self), entry.clone());
            move |then: Box<dyn FnOnce(&Rc<Manager>, String)>| {
                let (this, entry) = (this.clone(), entry.clone());
                glib::spawn_future_local(async move {
                    let Some(this) = this.upgrade() else { return };
                    match passwords::secret(&entry).await {
                        Ok(Some(secret)) => then(&this, secret),
                        Ok(None) => this.toast("This login is no longer in the keyring"),
                        Err(e) => this.toast(&format!("Cannot read the system keyring: {e:#}")),
                    }
                });
            }
        };
        reveal.connect_toggled(clone!(
            #[weak]
            row,
            #[strong]
            with_secret,
            move |reveal| {
                reveal.set_icon_name(if reveal.is_active() { "view-conceal-symbolic" } else { "view-reveal-symbolic" });
                reveal.set_tooltip_text(Some(if reveal.is_active() { "Hide the password" } else { "Show the password" }));
                if !reveal.is_active() {
                    row.set_subtitle(HIDDEN);
                    row.remove_css_class("revealed");
                    return;
                }
                let reveal = reveal.clone();
                with_secret(Box::new(move |_, secret| {
                    if reveal.is_active() {
                        row.set_subtitle(&secret);
                        row.add_css_class("revealed");
                    }
                }));
            }
        ));
        copy.connect_clicked(clone!(
            #[strong]
            with_secret,
            move |copy| {
                let clipboard = copy.clipboard();
                with_secret(Box::new(move |this, secret| {
                    copy_secret(&clipboard, &secret);
                    this.toast("Password copied. It leaves the clipboard in 30 seconds");
                }));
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
            move |_| {
                let entry = entry.clone();
                glib::spawn_future_local(async move { this.delete(&entry).await });
            }
        ));
        row
    }

    /// Stores a login, in place of `old` if that is given. `Err` says what to tell the user.
    pub async fn store(self: &Rc<Self>, old: Option<&Entry>, site: &str, username: &str, password: &str) -> Result<Entry, String> {
        let origin = typed_origin(site).ok_or("That is not the address of a site")?;
        if password.is_empty() {
            return Err("A login needs a password".into());
        }
        let entry = Entry { origin: origin.clone(), username: username.into() };
        if old != Some(&entry) && self.entries.borrow().contains(&entry) {
            return Err(format!("There is a login for {username} on {} already", passwords::site(&origin)));
        }
        let login = Login { origin, username: username.into(), password: password.into() };
        passwords::save(&login).await.map_err(|e| format!("{e:#}"))?;
        if let Some(old) = old.filter(|old| **old != entry) {
            passwords::delete(old).await.map_err(|e| format!("{e:#}"))?;
        }
        self.problems.borrow_mut().remove(&entry);
        self.reload().await;
        Ok(entry)
    }

    /// Deletes a login, and offers to bring it back.
    pub async fn delete(self: &Rc<Self>, entry: &Entry) {
        let secret = passwords::secret(entry).await.ok().flatten();
        if let Err(e) = passwords::delete(entry).await {
            return self.toast(&format!("Could not delete the login: {e:#}"));
        }
        self.reload().await;
        let (Some(prefs), Some(password)) = (self.prefs.upgrade(), secret) else { return };
        let login = Rc::new(Login { origin: entry.origin.clone(), username: entry.username.clone(), password });
        let this = Rc::downgrade(self);
        prefs.toast_with(&format!("Deleted the login for {}", passwords::site(&entry.origin)), "Undo", move || {
            let (this, login) = (this.clone(), login.clone());
            glib::spawn_future_local(async move {
                let Some(this) = this.upgrade() else { return };
                if let Err(e) = passwords::save(&login).await {
                    this.toast(&format!("{e:#}"));
                }
                this.reload().await;
            });
        });
    }

    /// Asks for a new login, or for changes to one.
    fn edit(self: &Rc<Self>, old: Option<Entry>) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let site = adw::EntryRow::builder().title("Site").text(old.as_ref().map_or("", |e| &e.origin)).input_purpose(gtk::InputPurpose::Url).build();
        let username = adw::EntryRow::builder().title("Username").text(old.as_ref().map_or("", |e| &e.username)).build();
        let password = adw::PasswordEntryRow::builder().title("Password").build();
        let generate = icon_button("view-refresh-symbolic", "Make a strong password");
        password.add_suffix(&generate);
        let verdict = gtk::Label::builder().xalign(0.0).wrap(true).margin_top(8).margin_start(4).css_classes(["caption"]).build();
        let group = adw::PreferencesGroup::new();
        group.add(&site);
        group.add(&username);
        group.add(&password);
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
        let title = if old.is_some() { "Edit Login" } else { "Add Login" };
        let first: gtk::Widget = if old.is_some() { password.clone().upcast() } else { site.clone().upcast() };
        let dialog = adw::Dialog::builder().title(title).content_width(460).child(&toolbar).default_widget(&save).build();

        let judge = clone!(
            #[weak]
            verdict,
            #[weak]
            username,
            move |password: &adw::PasswordEntryRow| {
                let weak = passwords::weakness(&password.text(), &username.text()).filter(|_| !password.text().is_empty());
                verdict.set_label(&weak.map(|why| format!("Easy to guess: {}", why.to_lowercase())).unwrap_or_default());
                verdict.set_css_classes(&["caption", "warning"]);
            }
        );
        password.connect_changed(judge);
        generate.connect_clicked(clone!(
            #[weak]
            password,
            #[weak]
            verdict,
            move |_| {
                password.set_text(&passwords::generate(20));
                verdict.set_label("A new random password. Remember to change it on the site too.");
                verdict.set_css_classes(&["caption", "dim-label"]);
            }
        ));
        cancel.connect_clicked(clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        // The password of the login being edited is fetched once the dialog shows.
        if let Some(old) = old.clone() {
            glib::spawn_future_local(clone!(
                #[weak]
                password,
                async move {
                    if let Ok(Some(secret)) = passwords::secret(&old).await {
                        password.set_text(&secret);
                    }
                }
            ));
        }
        save.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            move |_| {
                let old = old.clone();
                let typed = (site.text(), username.text(), password.text());
                let verdict = verdict.clone();
                glib::spawn_future_local(async move {
                    match this.store(old.as_ref(), &typed.0, &typed.1, &typed.2).await {
                        Ok(_) => {
                            dialog.close();
                            this.toast("Login saved");
                        }
                        Err(why) => {
                            verdict.set_label(&why);
                            verdict.set_css_classes(&["caption", "error"]);
                        }
                    }
                });
            }
        ));
        dialog.present(Some(&prefs.window));
        first.grab_focus();
    }

    /// Looks at every password, one at a time, for ones that are easy to guess or used twice.
    /// Only a salted fingerprint of each is kept while comparing.
    pub async fn check(self: &Rc<Self>) {
        let entries = self.entries.borrow().clone();
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).expect("the system has no random numbers");
        let mut seen: HashMap<[u8; 32], Vec<Entry>> = HashMap::new();
        let mut problems = HashMap::new();
        for entry in entries {
            let Ok(Some(secret)) = passwords::secret(&entry).await else { continue };
            if let Some(why) = passwords::weakness(&secret, &entry.username) {
                problems.insert(entry.clone(), why.to_string());
            }
            seen.entry(passwords::fingerprint(&salt, &secret)).or_default().push(entry);
        }
        let (weak, mut reused) = (problems.len(), 0);
        for same in seen.values().filter(|same| same.len() > 1) {
            reused += same.len();
            for entry in same {
                let others: Vec<String> = same.iter().filter(|e| *e != entry).map(|e| passwords::site(&e.origin)).collect();
                let also = format!("Also the password for {}", others.join(", "));
                problems.entry(entry.clone()).and_modify(|why| *why = format!("{why}. {also}")).or_insert(also);
            }
        }
        self.problems.replace(problems);
        self.render();
        self.toast(&match (weak, reused) {
            (0, 0) => "No weak or reused passwords found".to_string(),
            _ => format!("{weak} easy to guess, {reused} used more than once. They are marked in the list"),
        });
    }

    pub async fn import_csv(self: &Rc<Self>, text: &str) -> Result<(usize, usize), String> {
        let (logins, skipped) = passwords::from_csv(text).map_err(|e| format!("{e:#}"))?;
        let mut saved = 0;
        for login in &logins {
            passwords::save(login).await.map_err(|e| format!("{e:#}"))?;
            saved += 1;
        }
        self.reload().await;
        Ok((saved, skipped))
    }

    async fn import_file(self: Rc<Self>) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let csv = gtk::FileFilter::new();
        csv.set_name(Some("Password tables (CSV)"));
        csv.add_suffix("csv");
        let dialog = gtk::FileDialog::builder().title("Import Logins").default_filter(&csv).build();
        let Ok(file) = dialog.open_future(Some(&prefs.window)).await else { return };
        let text = match file.load_contents_future().await {
            Ok((bytes, _)) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => return self.toast(&format!("Could not read the file: {}", e.message())),
        };
        let (title, body) = match self.import_csv(&text).await {
            Ok((saved, skipped)) => {
                let skipped = if skipped > 0 { format!(" {skipped} rows had no usable address or password.") } else { String::new() };
                ("Import Finished", format!("{saved} logins are now in your keyring.{skipped}\n\nThe file still holds every password, unencrypted. Delete it if you no longer need it."))
            }
            Err(why) => ("Import Failed", why),
        };
        let done = adw::AlertDialog::new(Some(title), Some(&body));
        done.add_response("ok", "OK");
        done.present(Some(&prefs.window));
    }

    /// Every login with its password, as a table. They are read one at a time.
    pub async fn export_csv(&self) -> Result<String, String> {
        let entries = self.entries.borrow().clone();
        let mut logins = Vec::new();
        for entry in entries {
            match passwords::secret(&entry).await {
                Ok(Some(password)) => logins.push(Login { origin: entry.origin, username: entry.username, password }),
                Ok(None) => {}
                Err(e) => return Err(format!("{e:#}")),
            }
        }
        Ok(passwords::to_csv(&logins))
    }

    fn export_file(self: Rc<Self>) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let warning = adw::AlertDialog::new(
            Some("Export Passwords Unencrypted?"),
            Some("The file will hold every password as plain text. Anyone, and any program, that can open the file can read them all. Keep it somewhere safe and delete it when you are done."),
        );
        warning.add_responses(&[("cancel", "Cancel"), ("export", "Export…")]);
        warning.set_response_appearance("export", adw::ResponseAppearance::Destructive);
        let window = prefs.window.clone();
        warning.connect_response(Some("export"), move |_, _| {
            let (this, window) = (self.clone(), window.clone());
            glib::spawn_future_local(async move {
                let dialog = gtk::FileDialog::builder().title("Export Logins").initial_name("R3DBrowser passwords.csv").build();
                let Ok(file) = dialog.save_future(Some(&window)).await else { return };
                let Some(path) = file.path() else { return this.toast("Choose a place on this computer") };
                let written = match this.export_csv().await {
                    Ok(csv) => write_private(&path, csv.as_bytes()).map_err(|e| e.to_string()),
                    Err(why) => Err(why),
                };
                match written {
                    Ok(()) => this.toast("Passwords exported. The file is not encrypted"),
                    Err(why) => this.toast(&format!("Could not export: {why}")),
                }
            });
        });
        warning.present(Some(&prefs.window));
    }
}

/// Writes a file that only the user can read.
fn write_private(path: &std::path::Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path); // Or an existing file would keep its permissions.
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn exports_are_private_and_sites_are_understood() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.csv");
        std::fs::write(&path, "old, readable by all").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

        assert_eq!(typed_origin(" Example.com/login ").as_deref(), Some("https://example.com"));
        assert_eq!(typed_origin("http://localhost:3000").as_deref(), Some("http://localhost:3000"));
        assert_eq!(typed_origin("ftp://example.com"), None);
        assert_eq!(typed_origin("just words"), None);
        assert_eq!(typed_origin(""), None);
    }

    /// Runs with libsecret's file backend, as scripts/headless.sh sets it up.
    #[gtk::test]
    #[ignore]
    fn passkeys_are_listed_and_deleted_after_asking() {
        use crate::testing::{self, button, pause, until};
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            for (rp_id, user_name, created) in [("github.com", "r3dwolfie", 1_797_000_000), ("example.org", "", 1_750_000_000)] {
                let request = passkeys::Creation {
                    rp_id: rp_id.into(),
                    rp_name: String::new(),
                    origin: format!("https://{rp_id}"),
                    user_id: vec![1],
                    user_name: user_name.into(),
                    display_name: String::new(),
                    challenge: vec![],
                    exclude: vec![],
                    cred_props: false,
                    prf: None,
                };
                passkeys::save(&passkeys::make(&request, created).0).await.unwrap();
            }
            let app = testing::app(data.path()).await;
            let prefs = crate::preferences::open(&app.front(), "passwords");
            let list = Passkeys::new(&prefs, &adw::PreferencesPage::new());
            let shown = || list.rows.borrow().iter().map(|row| (row.title().to_string(), row.subtitle().unwrap_or_default().to_string())).collect::<Vec<_>>();
            until("the passkeys", || shown().len() == 2).await;
            let rows = shown();
            assert_eq!(rows[0].0, "example.org");
            assert!(rows[0].1.starts_with("No name  ·  Saved ") && rows[0].1.ends_with(" 2025"), "{}", rows[0].1);
            assert_eq!(rows[1].0, "github.com");
            assert!(rows[1].1.starts_with("r3dwolfie  ·  Saved ") && rows[1].1.ends_with("December 2026"), "{}", rows[1].1);
            if let Ok(folder) = std::env::var("SHOTS") {
                // The settings window itself, scrolled to the passkeys, once light and once dark.
                let style = adw::StyleManager::default();
                for (scheme, look) in [(adw::ColorScheme::ForceLight, "light"), (adw::ColorScheme::ForceDark, "dark")] {
                    style.set_color_scheme(scheme);
                    let mut group = prefs.window.child();
                    let mut stack: Vec<gtk::Widget> = group.take().into_iter().collect();
                    while let Some(widget) = stack.pop() {
                        if widget.downcast_ref::<adw::PreferencesGroup>().is_some_and(|g| g.title() == "Passkeys" && g.is_mapped()) {
                            let middle = gtk::graphene::Point::new(0.0, 300.0);
                            let scroll = widget.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
                            let at = widget.compute_point(&scroll, &middle).unwrap();
                            scroll.vadjustment().set_value(scroll.vadjustment().value() + at.y() as f64 - 400.0);
                        }
                        stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                    }
                    pause(700).await;
                    let display = std::env::var("DISPLAY").unwrap();
                    let to = format!("{folder}/passkeys-page-{look}.png");
                    std::process::Command::new("ffmpeg").args(["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", "1280x900", "-i", &display, "-frames:v", "1", &to]).status().unwrap();
                }
            }

            // Deleting asks first, and Cancel keeps the passkey.
            let delete = || button(&list.rows.borrow()[1], "Delete").unwrap().emit_clicked();
            let asked = async |answer: &str| {
                until("the question", || prefs.window.visible_dialog().is_some()).await;
                let dialog = prefs.window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
                assert_eq!(dialog.heading().unwrap(), "Delete the passkey for github.com?");
                assert!(dialog.body().contains("as r3dwolfie"));
                dialog.set_close_response(answer);
                dialog.close();
                until("the question to go", || prefs.window.visible_dialog().is_none()).await;
            };
            delete();
            asked("cancel").await;
            pause(200).await;
            assert_eq!(passkeys::list().await.unwrap().len(), 2);
            delete();
            asked("delete").await;
            until("the passkey to go", || shown().len() == 1).await;
            let left = passkeys::list().await.unwrap();
            assert_eq!((left.len(), left[0].rp_id.as_str()), (1, "example.org"));
        });
    }
}
