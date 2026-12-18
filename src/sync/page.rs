//! The Sync page of the settings window. It is drawn again whenever the account or a sync changes.
use super::merge::KINDS;
use super::{account, devices, dialogs};
use crate::app::App;
use crate::preferences::Prefs;
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use std::cell::RefCell;
use std::rc::Rc;

const ABOUT: &str = "Keep your bookmarks, history, passwords, cards, addresses and tabs the same on all your computers. \
                     Everything is encrypted on this computer first: the server cannot read it.";

struct Page {
    app: Rc<App>,
    window: adw::Window,
    page: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    /// The account's passkeys, as last fetched for this window.
    passkeys: RefCell<Vec<(String, String, i64)>>,
}

pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let this = Rc::new(Page {
        app: prefs.app.clone(),
        window: prefs.window.clone(),
        page: adw::PreferencesPage::new(),
        groups: RefCell::default(),
        passkeys: RefCell::default(),
    });
    this.draw();
    // Drawn again after every sync, for as long as the window is there.
    let weak = Rc::downgrade(&this);
    super::watch(&prefs.app, move || weak.upgrade().is_some_and(|page| {
        page.draw();
        true
    }));
    // The devices are asked for when the page is looked at, not when the window opens.
    this.page.connect_map(clone!(
        #[weak]
        this,
        move |_| this.fetch()
    ));
    crate::preferences::keep(&this.page, this.clone());
    this.page.clone()
}

/// "5 minutes ago", for a time in Unix seconds.
pub fn ago(time: i64, now: i64) -> String {
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match now - time {
        seconds if seconds < 60 => "just now".into(),
        seconds if seconds < 3600 => plural(seconds / 60, "minute"),
        seconds if seconds < 24 * 3600 => plural(seconds / 3600, "hour"),
        seconds => plural(seconds / (24 * 3600), "day"),
    }
}

fn button(label: &str) -> gtk::Button {
    gtk::Button::builder().label(label).valign(gtk::Align::Center).build()
}

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build()
}

impl Page {
    fn group(&self, title: &str, description: &str) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder().title(title).build();
        if !description.is_empty() {
            group.set_description(Some(description));
        }
        self.page.add(&group);
        self.groups.borrow_mut().push(group.clone());
        group
    }

    /// A row with a button that opens something over the settings window.
    fn opens(self: &Rc<Self>, group: &adw::PreferencesGroup, title: &str, subtitle: &str, label: &str, open: impl Fn(&Rc<App>, &gtk::Window) + 'static) -> gtk::Button {
        let (line, button) = (row(title, subtitle), button(label));
        button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| open(&this.app, this.window.upcast_ref())
        ));
        line.add_suffix(&button);
        group.add(&line);
        button
    }

    /// Runs something that talks to the server, says what went wrong, and looks again.
    fn act<F: Future<Output = anyhow::Result<()>> + 'static>(self: &Rc<Self>, work: F) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Err(e) = work.await {
                this.app.toast(&account::explain(&e));
            }
            this.fetch();
        });
    }

    fn fetch(self: &Rc<Self>) {
        if !super::signed_in(&self.app) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            // The devices are kept by the browser, which draws this page again when they change.
            let _ = devices::refresh_now(&this.app).await;
            let Ok(passkeys) = account::account_passkeys().await else { return };
            this.passkeys.replace(passkeys);
            this.draw();
        });
    }

    fn draw(self: &Rc<Self>) {
        for group in self.groups.take() {
            self.page.remove(&group);
        }
        let email = self.app.settings.borrow().sync_email.clone();
        if email.is_empty() {
            let group = self.group("Sync", ABOUT);
            self.opens(&group, "Sign in", "To an R3D account you already have", "Sign In", |app, over| drop(dialogs::sign_in(app, over)));
            self.opens(&group, "Create an account", "Free, with your email address", "Create Account", |app, over| drop(dialogs::create_account(app, over)));
            return;
        }
        let status = self.app.sync.status.borrow().clone();
        let now = glib::real_time() / 1_000_000;

        let group = self.group("Sync", ABOUT);
        let state = match (&status.problem, status.last) {
            (Some(problem), _) => problem.clone(),
            (None, Some(last)) => format!("Last synced {}", ago(last, now)),
            (None, None) => "Not synced yet".into(),
        };
        let account = row(&email, &state);
        if status.locked {
            let unlock = button("Unlock");
            unlock.add_css_class("suggested-action");
            unlock.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| drop(dialogs::unlock(&this.app, this.window.upcast_ref()))
            ));
            account.add_suffix(&unlock);
        } else {
            let sync = button("Sync Now");
            sync.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |sync| {
                    sync.set_sensitive(false);
                    sync.set_label("Syncing…");
                    // The page is drawn again when it is done, with what happened.
                    glib::spawn_future_local(async move { drop(super::run(&this.app).await) });
                }
            ));
            account.add_suffix(&sync);
        }
        group.add(&account);

        let group = self.group("What Syncs", "");
        for (_, name, title, subtitle) in KINDS {
            let switch = adw::SwitchRow::builder().title(*title).subtitle(*subtitle).active(!self.app.settings.borrow().sync_off.contains(*name)).build();
            switch.connect_active_notify(clone!(
                #[weak(rename_to = app)]
                self.app,
                move |switch| {
                    app.change(|s| {
                        if switch.is_active() { s.sync_off.remove(*name) } else { s.sync_off.insert(name.to_string()) };
                    });
                    super::changed();
                }
            ));
            group.add(&switch);
        }

        let group = self.group("Devices", "The computers signed in to this account. You can send a tab to any of them. Their names are encrypted like everything else.");
        let name = adw::EntryRow::builder().title("This computer's name").text(devices::own_name(&self.app.settings.borrow())).show_apply_button(true).build();
        name.connect_apply(clone!(
            #[weak(rename_to = this)]
            self,
            move |name| {
                // The name it has without one being chosen follows the computer's own name.
                let chosen = Some(name.text().trim().to_string()).filter(|chosen| *chosen != devices::default_name());
                this.app.change(|s| s.device_name = chosen.unwrap_or_default());
                name.set_text(&devices::own_name(&this.app.settings.borrow()));
                this.fetch();
            }
        ));
        group.add(&name);
        let devices = self.app.sync.devices.borrow().clone();
        // This computer is the row above.
        for device in devices.iter().filter(|device| !device.current) {
            let line = row(device.label(), &format!("Last seen {}", ago(device.seen, now)));
            let out = button("Sign Out");
            let id = device.id.clone();
            out.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    let id = id.clone();
                    this.act(async move { account::sign_out_device(&id).await });
                }
            ));
            line.add_suffix(&out);
            group.add(&line);
        }
        if devices.len() > 1 {
            let line = row("Sign out all other devices", "They keep what was synced to them");
            let out = button("Sign Out Others");
            out.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    let app = this.app.clone();
                    this.act(async move { account::sign_out_others(&app).await });
                }
            ));
            line.add_suffix(&out);
            group.add(&line);
        }

        let group = self.group("Signing In", "");
        self.opens(&group, "Passkey", "Sign in on this computer without typing your password", "Add a Passkey", |app, over| drop(dialogs::add_passkey(app, over)));
        for (id, name, created) in self.passkeys.borrow().iter() {
            // One added by an earlier version is named after its computer.
            let title = if name == "R3DBrowser" { "Passkey".to_string() } else { format!("Passkey of {name}") };
            let line = row(&title, &format!("Added {}", ago(*created, now)));
            let remove = crate::password_manager::icon_button("user-trash-symbolic", "Remove");
            let id = id.clone();
            remove.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    let id = id.clone();
                    this.act(async move { account::remove_passkey(&id).await });
                }
            ));
            line.add_suffix(&remove);
            group.add(&line);
        }
        self.opens(&group, "Password", "It also encrypts what you sync", "Change Password", |app, over| drop(dialogs::change_password(app, over)));
        self.opens(&group, "Recovery key", "Keeps your data if you forget your password", "Show Recovery Key", |_, over| drop(dialogs::recovery_key(over)));

        let group = self.group("Account", "");
        let line = row("Sign out", "What was synced to this computer stays on it");
        let out = button("Sign Out");
        out.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |out| {
                out.set_sensitive(false);
                glib::spawn_future_local(async move { account::sign_out(&this.app).await });
            }
        ));
        line.add_suffix(&out);
        group.add(&line);
        let delete = self.opens(&group, "Delete account", "Removes everything from the server, for all your devices", "Delete Account", |app, over| {
            drop(dialogs::delete_account(app, over))
        });
        delete.add_css_class("destructive-action");
    }
}
