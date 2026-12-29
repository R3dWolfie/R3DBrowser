//! The account's dialogs: creating one, the emailed code, signing in, a forgotten password, the
//! recovery key. Each is a short form over the window it was asked from.
use super::{Host, has_passkeys};
use adw::prelude::*;
use anyhow::{Result, bail};
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::sync::account::{self, Ticket, Unlock};
use r3dbrowser_core::sync::crypto::Recovery;
use r3dbrowser_core::sync::notify;
use std::cell::RefCell;
use std::rc::Rc;

/// A dialog with a few fields, a line for what went wrong, and one button that does the work.
pub struct Form {
    pub dialog: adw::Dialog,
    group: adw::PreferencesGroup,
    extras: gtk::Box,
    problem: gtk::Label,
    go: gtk::Button,
}

impl Form {
    fn new(title: &str, text: &str, go: &str) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder().description(text).build();
        let problem = gtk::Label::builder().wrap(true).xalign(0.0).visible(false).css_classes(["error"]).build();
        let extras = gtk::Box::builder().spacing(6).halign(gtk::Align::Start).build();
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).build();
        for margin in [gtk::Box::set_margin_top, gtk::Box::set_margin_bottom, gtk::Box::set_margin_start, gtk::Box::set_margin_end] {
            margin(&content, 18);
        }
        content.append(&group);
        content.append(&problem);
        content.append(&extras);
        let go = gtk::Button::builder().label(go).css_classes(["suggested-action"]).build();
        let header = adw::HeaderBar::new();
        header.pack_end(&go);
        let toolbar = adw::ToolbarView::builder().content(&content).build();
        toolbar.add_top_bar(&header);
        let dialog = adw::Dialog::builder().title(title).content_width(480).child(&toolbar).build();
        Rc::new(Self { dialog, group, extras, problem, go })
    }

    fn entry(&self, title: &str) -> adw::EntryRow {
        let row = adw::EntryRow::builder().title(title).build();
        row.connect_entry_activated(clone!(
            #[weak(rename_to = go)]
            self.go,
            move |_| go.emit_clicked()
        ));
        self.group.add(&row);
        row
    }

    fn password(&self, title: &str) -> adw::PasswordEntryRow {
        let row = adw::PasswordEntryRow::builder().title(title).build();
        row.connect_entry_activated(clone!(
            #[weak(rename_to = go)]
            self.go,
            move |_| go.emit_clicked()
        ));
        self.group.add(&row);
        row
    }

    /// A quieter thing to do instead, under the fields.
    fn link(&self, label: &str, clicked: impl Fn() + 'static) {
        let button = gtk::Button::builder().label(label).css_classes(["flat"]).build();
        button.connect_clicked(move |_| clicked());
        self.extras.append(&button);
    }

    fn fail(&self, text: &str) {
        self.problem.set_label(text);
        self.problem.set_visible(true);
    }

    /// Runs `work` when the button is pressed, with the form held still meanwhile. What it
    /// returns as an error is shown; when it succeeds it has closed the dialog or moved on.
    fn on_go<F: Future<Output = Result<()>> + 'static>(self: &Rc<Self>, work: impl Fn(Rc<Form>) -> F + 'static) {
        self.go.connect_clicked(clone!(
            #[weak(rename_to = form)]
            self,
            move |_| {
                form.problem.set_visible(false);
                form.dialog.set_sensitive(false);
                let work = work(form.clone());
                glib::spawn_future_local(async move {
                    let result = work.await;
                    form.dialog.set_sensitive(true);
                    if let Err(e) = result {
                        form.fail(&account::explain(&e));
                    }
                });
            }
        ));
    }

    fn present(&self, over: &gtk::Window) {
        self.dialog.present(crate::over(over));
    }
}

pub fn create_account<H: Host>(app: &Rc<H>, over: &gtk::Window) -> Rc<Form> {
    let about = format!(
        "One account keeps your {} the same on all your computers. Everything is encrypted with your password before it leaves this one.",
        H::WHAT
    );
    let form = Form::new("Create Account", &about, "Continue");
    let (email, password, again) = (form.entry("Email"), form.password("Password"), form.password("Password again"));
    form.on_go(clone!(
        #[weak]
        app,
        #[weak]
        over,
        #[upgrade_or_panic]
        move |form| {
            let (email, password, again) = (email.clone(), password.clone(), again.clone());
            async move {
                let address = account::check_email(&email.text())?;
                account::check_password(&password.text(), &again.text(), &address)?;
                account::sign_up_start(&app, &address).await?;
                form.dialog.close();
                verify(&app, &over, address, password.text().into());
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

fn verify<H: Host>(app: &Rc<H>, over: &gtk::Window, email: String, password: String) {
    let form = Form::new("Check Your Email", &format!("We sent a code to {email}. It works for 15 minutes."), "Create Account");
    let code = form.entry("Code");
    form.link("Send a new code", {
        let (app, form, email) = (app.clone(), Rc::downgrade(&form), email.clone());
        move || {
            let (app, form, email) = (app.clone(), form.clone(), email.clone());
            glib::spawn_future_local(async move {
                let sent = account::sign_up_start(&app, &email).await;
                if let Some(form) = form.upgrade() {
                    form.fail(&sent.map_or_else(|e| account::explain(&e), |_| "A new code is on its way. The old one no longer works.".into()));
                }
            });
        }
    });
    form.on_go(clone!(
        #[weak]
        app,
        #[weak]
        over,
        #[upgrade_or_panic]
        move |form| {
            let (email, password, code) = (email.clone(), password.clone(), code.clone());
            async move {
                let recovery = account::sign_up_finish(&app, &email, &password, &code.text()).await?;
                form.dialog.close();
                show_recovery(&app, &over, &recovery);
                Ok(())
            }
        }
    ));
    form.present(over);
}

const KEEP_IT: &str = "If you forget your password, this key is the only way to keep your synced data. \
                       Save it somewhere safe, such as a password manager or on paper. Anyone who has it and your email can read your data.";

/// Shows the recovery key, and does not go away until the user says it is saved.
pub fn show_recovery<H: Host>(app: &Rc<H>, over: &gtk::Window, recovery: &Recovery) -> adw::Dialog {
    let shown = recovery.show();
    // Four groups to a line, so it can be read off and typed in.
    let lines: Vec<String> = shown.split('-').collect::<Vec<_>>().chunks(4).map(|line| line.join("  ")).collect();
    let key = gtk::Label::builder().label(lines.join("\n")).selectable(true).justify(gtk::Justification::Center).css_classes(["recovery-key"]).build();
    let text = gtk::Label::builder().label(KEEP_IT).wrap(true).xalign(0.0).build();
    let copy = gtk::Button::builder().label("Copy").build();
    let copy_button = copy.clone();
    let save = gtk::Button::builder().label("Save to File…").build();
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).build();
    buttons.append(&copy);
    buttons.append(&save);
    let saved = gtk::CheckButton::builder().label("I saved my recovery key").halign(gtk::Align::Center).build();
    let done = gtk::Button::builder().label("Done").sensitive(false).css_classes(["suggested-action"]).build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
    for margin in [gtk::Box::set_margin_top, gtk::Box::set_margin_bottom, gtk::Box::set_margin_start, gtk::Box::set_margin_end] {
        margin(&content, 18);
    }
    for widget in [text.upcast_ref::<gtk::Widget>(), key.upcast_ref(), buttons.upcast_ref(), saved.upcast_ref()] {
        content.append(widget);
    }
    let header = adw::HeaderBar::builder().show_start_title_buttons(false).show_end_title_buttons(false).build();
    header.pack_end(&done);
    let toolbar = adw::ToolbarView::builder().content(&content).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title("Save Your Recovery Key").content_width(480).can_close(false).child(&toolbar).build();

    saved.connect_toggled(clone!(
        #[weak]
        done,
        move |saved| done.set_sensitive(saved.is_active())
    ));
    done.connect_clicked(clone!(
        #[weak]
        dialog,
        move |_| dialog.force_close()
    ));
    copy.connect_clicked({
        let (app, shown) = (app.clone(), shown.clone());
        move |copy| copy.set_label(if app.copy_secret(copy, &shown) { "Copied" } else { "Could Not Copy" })
    });
    save.connect_clicked(clone!(
        #[weak]
        over,
        move |save| {
            let (shown, save) = (shown.clone(), save.clone());
            glib::spawn_future_local(async move {
                let chooser = gtk::FileDialog::builder().title("Save Recovery Key").initial_name("R3D recovery key.txt").build();
                let Ok(file) = chooser.save_future(Some(&over)).await else { return };
                let Some(path) = file.path() else { return };
                let text = format!("R3D recovery key\n\n{shown}\n\nWith this key and a code sent to your email, your R3D password can be reset without losing your synced data.\nKeep it secret.\n");
                let written = gio::spawn_blocking(move || {
                    use std::io::Write;
                    let _ = std::fs::remove_file(&path);
                    let mut new = std::fs::OpenOptions::new();
                    new.write(true).create_new(true);
                    // Only its owner may read it. On Windows the folder it is in sees to that.
                    #[cfg(unix)]
                    std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o600);
                    new.open(&path)?.write_all(text.as_bytes())
                });
                save.set_label(if matches!(written.await, Ok(Ok(()))) { "Saved" } else { "Could Not Save" });
            });
        }
    ));
    dialog.present(crate::over(over));
    // Not the key itself, which would show selected from end to end.
    dialog.set_focus(Some(&copy_button));
    dialog
}

pub fn sign_in<H: Host>(app: &Rc<H>, over: &gtk::Window) -> Rc<Form> {
    let form = Form::new("Sign In", "Sign in to your R3D account to sync this computer.", "Sign In");
    let (email, password) = (form.entry("Email"), form.password("Password"));
    if has_passkeys::<H>() {
        form.link("Sign in with a passkey", clone!(
            #[weak]
            app,
            #[weak]
            over,
            #[weak]
            form,
            move || {
                glib::spawn_future_local(async move {
                    match app.sign_in_with_passkey(&over).await {
                        Ok(locked) => {
                            form.dialog.close();
                            if locked {
                                unlock(&app, &over);
                            }
                        }
                        Err(e) => form.fail(&account::explain(&e)),
                    }
                });
            }
        ));
    }
    form.link("Forgot password?", clone!(
        #[weak]
        app,
        #[weak]
        over,
        #[weak]
        form,
        #[weak]
        email,
        move || {
            form.dialog.close();
            forgot(&app, &over, &email.text());
        }
    ));
    form.on_go(clone!(
        #[weak]
        app,
        #[upgrade_or_panic]
        move |form| {
            let (email, password) = (email.clone(), password.clone());
            async move {
                let address = account::check_email(&email.text())?;
                if password.text().is_empty() {
                    bail!("Enter your password.");
                }
                account::sign_in(&app, &address, &password.text()).await?;
                form.dialog.close();
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

pub fn forgot<H: Host>(app: &Rc<H>, over: &gtk::Window, email: &str) -> Rc<Form> {
    let form = Form::new("Reset Password", "We email you a code to set a new password.", "Send Code");
    let address = form.entry("Email");
    address.set_text(email);
    form.on_go(clone!(
        #[weak]
        app,
        #[weak]
        over,
        #[upgrade_or_panic]
        move |form| {
            let address = address.clone();
            async move {
                let email = account::check_email(&address.text())?;
                account::reset_start(&app, &email).await?;
                form.dialog.close();
                reset(&app, &over, email);
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

const RESET: &str = "With your recovery key, your synced data stays.\n\n\
                     Without it, the synced data on the server is erased. What is on this computer stays, and is uploaded again once you are signed in. \
                     Either way your other devices are signed out.";

pub fn reset<H: Host>(app: &Rc<H>, over: &gtk::Window, email: String) -> Rc<Form> {
    let form = Form::new("Reset Password", &format!("Enter the code we sent to {email} and choose a new password.\n\n{RESET}"), "Reset Password");
    let (code, password, again) = (form.entry("Code"), form.password("New password"), form.password("New password again"));
    let key = form.entry("Recovery key, if you have it");
    // A right code is used up by checking it: what it gave is kept for a second try.
    let ticket: Rc<RefCell<Option<Ticket>>> = Rc::default();
    form.on_go(clone!(
        #[weak]
        app,
        #[weak]
        over,
        #[upgrade_or_panic]
        move |form| {
            let (email, ticket) = (email.clone(), ticket.clone());
            let (code, password, again, key) = (code.clone(), password.clone(), again.clone(), key.clone());
            async move {
                account::check_password(&password.text(), &again.text(), &email)?;
                let typed = key.text();
                let recovery = match typed.trim() {
                    "" => None,
                    typed => match Recovery::parse(typed) {
                        Some(recovery) => Some(recovery),
                        None => bail!("That is not a recovery key: one has 52 letters and digits."),
                    },
                };
                if ticket.borrow().is_none() {
                    ticket.replace(Some(account::reset_check(&app, &email, &code.text()).await?));
                }
                if let Some(recovery) = &recovery
                    && !ticket.borrow().as_ref().is_some_and(|t| t.opens_with(recovery))
                {
                    bail!("That recovery key does not belong to this account.");
                }
                if recovery.is_none() && !confirm_erase(&form.dialog).await {
                    return Ok(());
                }
                let Some(taken) = ticket.take() else { return Ok(()) };
                let fresh = account::reset_finish(&app, taken, &password.text(), recovery.as_ref()).await?;
                form.dialog.close();
                if let Some(fresh) = fresh {
                    show_recovery(&app, &over, &fresh);
                }
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

async fn confirm_erase(over: &adw::Dialog) -> bool {
    let text = "Without your recovery key, everything synced to the server is erased and your other devices are signed out. \
                What is on this computer stays and is uploaded again.";
    let alert = adw::AlertDialog::new(Some("Erase Synced Data?"), Some(text));
    alert.add_responses(&[("cancel", "Cancel"), ("erase", "Erase and Reset")]);
    alert.set_response_appearance("erase", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");
    alert.choose_future(Some(over)).await == "erase"
}

pub fn unlock<H: Host>(app: &Rc<H>, over: &gtk::Window) -> Rc<Form> {
    let text = "A passkey signs you in, but your synced data is encrypted with your password. \
                Enter your password or your recovery key once, and this computer can read it.";
    let form = Form::new("Unlock Your Synced Data", text, "Unlock");
    let (password, key) = (form.password("Password"), form.entry("Or your recovery key"));
    form.on_go(clone!(
        #[weak]
        app,
        #[upgrade_or_panic]
        move |form| {
            let (password, key) = (password.clone(), key.clone());
            async move {
                let (password, typed) = (password.text(), key.text());
                if !typed.trim().is_empty() {
                    let Some(recovery) = Recovery::parse(&typed) else { bail!("That is not a recovery key: one has 52 letters and digits.") };
                    account::unlock(&app, Unlock::Recovery(&recovery)).await?;
                } else if !password.is_empty() {
                    account::unlock(&app, Unlock::Password(&password)).await?;
                } else {
                    bail!("Enter your password or your recovery key.");
                }
                form.dialog.close();
                notify(&app);
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

pub fn change_password<H: Host>(app: &Rc<H>, over: &gtk::Window) -> Rc<Form> {
    let form = Form::new("Change Password", "Your other devices are signed out and need the new password. Your recovery key stays the same.", "Change Password");
    let (old, new, again) = (form.password("Current password"), form.password("New password"), form.password("New password again"));
    form.on_go(clone!(
        #[weak]
        app,
        #[upgrade_or_panic]
        move |form| {
            let (old, new, again) = (old.clone(), new.clone(), again.clone());
            async move {
                account::check_password(&new.text(), &again.text(), &app.settings().sync_email.clone())?;
                account::change_password(&app, &old.text(), &new.text()).await?;
                form.dialog.close();
                app.toast("Password changed");
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

pub fn add_passkey<H: Host>(app: &Rc<H>, over: &gtk::Window) -> Rc<Form> {
    let text = "A passkey signs you in to your R3D account on this computer without typing your password. \
                R3DBrowser keeps it in your system keyring. Enter your password to add one.";
    let form = Form::new("Add a Passkey", text, "Continue");
    let password = form.password("Password");
    form.on_go(clone!(
        #[weak]
        app,
        #[weak]
        over,
        #[upgrade_or_panic]
        move |form| {
            let password = password.clone();
            async move {
                // The dialog that saves the passkey shows over this one, which stays until it is done.
                app.add_passkey(&over, &password.text()).await?;
                form.dialog.close();
                app.toast("Passkey added");
                notify(&app);
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

pub fn recovery_key<H: Host>(app: &Rc<H>, over: &gtk::Window) -> Rc<Form> {
    let form = Form::new("Show Recovery Key", "Enter your password to see your recovery key.", "Show");
    let password = form.password("Password");
    form.on_go(clone!(
        #[weak]
        app,
        #[weak]
        over,
        #[upgrade_or_panic]
        move |form| {
            let password = password.clone();
            async move {
                let recovery = account::recovery_key(&app, &password.text()).await?;
                form.dialog.close();
                show_recovery(&app, &over, &recovery);
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}

pub fn delete_account<H: Host>(app: &Rc<H>, over: &gtk::Window) -> Rc<Form> {
    let text = "This deletes your account and everything synced to the server, for all your devices. It cannot be undone. \
                What is on this computer stays.";
    let form = Form::new("Delete Account", text, "Delete Account");
    form.go.remove_css_class("suggested-action");
    form.go.add_css_class("destructive-action");
    let password = form.password("Password");
    form.on_go(clone!(
        #[weak]
        app,
        #[upgrade_or_panic]
        move |form| {
            let password = password.clone();
            async move {
                account::delete_account(&app, &password.text()).await?;
                form.dialog.close();
                app.toast("Account deleted");
                Ok(())
            }
        }
    ));
    form.present(over);
    form
}
