//! Asking the user about passkeys, for both versions: the dialogs that name the site and the
//! account before anything is saved or signed, and signing in to the browser's own account. The
//! authenticator is in core/src/passkeys.rs; where the passkeys are kept, a version says as `Store`.
//!
//! A dialog is laid over `parent`. Without one it is a window of its own, as it has to be where
//! nothing can be drawn over a page.
use adw::prelude::*;
use anyhow::anyhow;
use gtk::glib;
use r3dbrowser_core::passkeys::*;
use r3dbrowser_core::sync;
use r3dbrowser_core::sync::account::{DEVICE, bytes, derive_here, session, signed_in};
use r3dbrowser_core::sync::api::Api;
use r3dbrowser_core::sync::crypto::{b64, un64};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// A dialog takes no answer but Cancel before it has been on screen this long: a page could
/// otherwise bring it up right under a click or a key press that was meant for the page.
pub const GUARD: Duration = Duration::from_millis(500);

/// Where the dialog that is open is kept while it is, so that whoever asked can close it.
pub type Prompt = RefCell<Option<adw::AlertDialog>>;

/// Where a version keeps the passkeys.
pub trait Store {
    /// Said of a passkey about to be saved: "R3DBrowser keeps it in your system keyring."
    const KEEPS: &'static str;
    /// Those of one relying party.
    fn at(&self, rp_id: &str) -> impl Future<Output = Result<Vec<Entry>, Error>>;
    fn load(&self, id: &str) -> impl Future<Output = Result<Option<Passkey>, Error>>;
    /// Saving one with the same `id` replaces it.
    fn save(&self, passkey: &Passkey) -> impl Future<Output = Result<(), Error>>;
    fn delete(&self, id: &str) -> impl Future<Output = Result<(), Error>>;
}

/// The saved passkeys a request can be answered with.
pub async fn matching<S: Store>(store: &S, request: &Assertion) -> Result<Vec<Entry>, Error> {
    let mut found = store.at(&request.rp_id).await?;
    found.retain(|e| request.allow.is_empty() || unb64(&e.id).is_some_and(|id| request.allow.contains(&id)));
    Ok(found)
}

/// Signs in with the passkey the user picked, without asking again.
pub async fn sign_with<S: Store>(store: &S, request: &Assertion, id: &str) -> Result<Value, Error> {
    let passkey = store.load(id).await?.filter(|p| p.rp_id == request.rp_id).ok_or_else(Error::not_allowed)?;
    assert(&passkey, request)
}

// ---- Asking the user ----

fn account(name: &str, detail: &str) -> adw::ActionRow {
    let name = if name.is_empty() { "No name" } else { name };
    let row = adw::ActionRow::builder().title(name).subtitle(detail).use_markup(false).title_lines(1).subtitle_lines(1).build();
    row.add_prefix(&gtk::Image::from_icon_name("avatar-default-symbolic"));
    row
}

fn accounts() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).width_request(320).build()
}

/// Shows a dialog and waits for its answer. Closing it any other way is the answer "cancel".
async fn ask(parent: Option<&gtk::Widget>, dialog: &adw::AlertDialog, yes: Option<&str>, prompt: Option<&Prompt>) -> bool {
    dialog.add_response("cancel", if yes.is_some() { "Cancel" } else { "OK" });
    dialog.set_close_response("cancel");
    if let Some(yes) = yes {
        dialog.add_response("yes", yes);
        dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("yes", false);
        let dialog = dialog.downgrade();
        glib::timeout_add_local_once(GUARD, move || {
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_enabled("yes", true);
            }
        });
    }
    if let Some(prompt) = prompt {
        prompt.replace(Some(dialog.clone()));
    }
    let answer = dialog.clone().choose_future(parent).await;
    if let Some(prompt) = prompt {
        prompt.take();
    }
    answer == "yes"
}

/// Asks, makes the passkey and saves it.
pub async fn create<S: Store>(store: &S, parent: Option<&gtk::Widget>, request: &Creation, prompt: Option<&Prompt>) -> Result<Value, Error> {
    let known = store.at(&request.rp_id).await?;
    if known.iter().any(|e| unb64(&e.id).is_some_and(|id| request.exclude.contains(&id))) {
        // Said to the site only once the user has seen it, or a page could learn in silence
        // which accounts this browser holds.
        let dialog = adw::AlertDialog::builder()
            .heading(format!("You already have a passkey for {}", request.rp_id))
            .body("It is kept in R3DBrowser. Sign in with it instead of making another.")
            .build();
        ask(parent, &dialog, None, prompt).await;
        return Err(Error::new("InvalidStateError", "A passkey for this account is already saved."));
    }
    let list = accounts();
    let other_name = Some(request.display_name.as_str()).filter(|name| *name != request.user_name);
    list.append(&account(&request.user_name, other_name.unwrap_or_default()));
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Save a passkey for {}?", request.rp_id))
        .body(format!("It signs you in to this site without a password. {}", S::KEEPS))
        .extra_child(&list)
        .build();
    if !ask(parent, &dialog, Some("Save"), prompt).await {
        return Err(Error::not_allowed());
    }
    let now = glib::DateTime::now_utc().map_or(0, |now| now.to_unix());
    let (passkey, answer) = make(request, now);
    store.save(&passkey).await?;
    // An account has one passkey here: the new one takes the place of the old.
    for old in known {
        if store.load(&old.id).await?.is_some_and(|old| old.user_id == passkey.user_id) {
            store.delete(&old.id).await?;
        }
    }
    Ok(answer)
}

/// Asks which passkey to sign in with, and signs.
pub async fn get<S: Store>(store: &S, parent: Option<&gtk::Widget>, request: &Assertion, prompt: Option<&Prompt>) -> Result<Value, Error> {
    let found = matching(store, request).await?;
    if found.is_empty() {
        // A dialog here too: an answer at once would tell the page that there is none.
        let dialog = adw::AlertDialog::builder()
            .heading(format!("No passkey for {}", request.rp_id))
            .body("R3DBrowser has none saved for this site. Passkeys kept on a phone or a security key cannot be used here yet.")
            .build();
        ask(parent, &dialog, None, prompt).await;
        return Err(Error::not_allowed());
    }
    let list = accounts();
    let mut choices: Vec<gtk::CheckButton> = Vec::new();
    for entry in &found {
        let row = account(&entry.user_name, &format!("Passkey saved {}", date(entry.created)));
        if found.len() > 1 {
            let choice = gtk::CheckButton::builder().valign(gtk::Align::Center).active(choices.is_empty()).build();
            choice.set_group(choices.first());
            row.add_suffix(&choice);
            row.set_activatable_widget(Some(&choice));
            choices.push(choice);
        }
        list.append(&row);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(320)
        .build();
    let dialog = adw::AlertDialog::builder().heading(format!("Sign in to {} with your passkey?", request.rp_id)).extra_child(&scroll).build();
    if !ask(parent, &dialog, Some("Sign In"), prompt).await {
        return Err(Error::not_allowed());
    }
    let chosen = choices.iter().position(|choice| choice.is_active()).unwrap_or(0);
    sign_with(store, request, &found[chosen].id).await
}

/// Makes a passkey for the browser's own use, as a page at `origin` would through
/// `navigator.credentials.create`. Returns `RegistrationResponseJSON`. Sync signs up with it.
#[allow(clippy::too_many_arguments)]
pub async fn register<S: Store>(
    store: &S,
    parent: Option<&gtk::Widget>,
    rp_id: &str,
    rp_name: &str,
    origin: &str,
    user_id: &[u8],
    user_name: &str,
    display_name: &str,
    challenge: &[u8],
    exclude: &[Vec<u8>],
) -> Result<Value, Error> {
    if !(1..=64).contains(&user_id.len()) {
        return Err(type_error("user.id must be 1 to 64 bytes long."));
    }
    let short = |text: &str| text.chars().take(LONGEST_NAME).collect::<String>();
    let request = Creation {
        origin: check_rp_id(origin, rp_id)?,
        rp_id: rp_id.into(),
        rp_name: short(rp_name),
        user_id: user_id.into(),
        user_name: short(user_name),
        display_name: short(display_name),
        challenge: challenge.into(),
        exclude: exclude.into(),
        cred_props: false,
        prf: None,
    };
    create(store, parent, &request, None).await
}

/// Signs in with a passkey for the browser's own use, as a page at `origin` would through
/// `navigator.credentials.get`. Returns `AuthenticationResponseJSON`. Sync signs in with it.
pub async fn authenticate<S: Store>(store: &S, parent: Option<&gtk::Widget>, rp_id: &str, origin: &str, challenge: &[u8], allow: &[Vec<u8>]) -> Result<Value, Error> {
    let request = Assertion {
        origin: check_rp_id(origin, rp_id)?,
        rp_id: rp_id.into(),
        challenge: challenge.into(),
        allow: allow.into(),
        prf: None,
        prf_by_credential: vec![],
    };
    get(store, parent, &request, None).await
}

// ---- The browser's own account ----

/// Who the account's passkeys are for. Fixed here: the server does not get to say, or it could
/// ask for the passkey of another site.
const RP_ID: &str = "sync.r3dwolfie.com";
const RP_NAME: &str = "R3D Sync";
const ORIGIN: &str = "https://sync.r3dwolfie.com";

/// Signs in to the account with a passkey kept by this browser. Returns whether the synced data
/// still has to be unlocked with the password or the recovery key.
pub async fn sign_in_account<H: sync::Host, S: Store>(app: &Rc<H>, store: &S, over: Option<&gtk::Widget>) -> anyhow::Result<bool> {
    let api = Api::<H::Client>::new();
    let start = api.post("/v1/passkeys/login/start", None, json!({})).await?;
    let challenge = bytes(&start["options"]["publicKey"], "challenge")?;
    let credential = authenticate(store, over, RP_ID, ORIGIN, &challenge, &[]).await.map_err(|_| anyhow!("No passkey was used."))?;
    let answer = api.post("/v1/passkeys/login/finish", None, json!({ "id": start["id"], "credential": credential, "device": DEVICE })).await?;
    // A passkey proves who signs in, and opens nothing: the sync key has to be unlocked.
    signed_in(app, &answer, None).await?;
    Ok(true)
}

/// Makes a passkey in this browser and adds it to the account.
/// The server asks for the password again: a passkey outlives the session that adds it.
pub async fn add_to_account<H: sync::Host, S: Store>(app: &Rc<H>, store: &S, over: Option<&gtk::Widget>, password: &str) -> anyhow::Result<()> {
    let (api, secrets) = session(app).await?;
    let (keys, _) = derive_here(&api, &secrets.token, password).await?;
    let start = api.post("/v1/passkeys/register/start", Some(&secrets.token), json!({ "auth_key": b64(&keys.auth) })).await?;
    let options = &start["options"]["publicKey"];
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let exclude: Vec<Vec<u8>> = options["excludeCredentials"].as_array().into_iter().flatten().filter_map(|c| un64(c["id"].as_str()?).ok()).collect();
    let (user, name, display) = (bytes(&options["user"], "id")?, text(&options["user"]["name"]), text(&options["user"]["displayName"]));
    let made = register(store, over, RP_ID, RP_NAME, ORIGIN, &user, &name, &display, &bytes(options, "challenge")?, &exclude).await;
    let credential = made.map_err(|_| anyhow!("No passkey was made."))?;
    api.post("/v1/passkeys/register/finish", Some(&secrets.token), json!({ "id": start["id"], "credential": credential, "name": DEVICE })).await?;
    Ok(())
}
