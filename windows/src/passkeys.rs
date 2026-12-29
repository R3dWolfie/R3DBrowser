//! Passkeys. WebKit for Windows has no WebAuthn, so R3DBrowser is the authenticator itself, as on
//! Linux: core/src/passkeys.rs makes the keys and signs, widgets/src/passkeys.rs asks the user.
//! Here is where they are kept, and what a page may ask.
//!
//! A passkey is kept whole in the file of the logins (`passwords.db`), locked by Windows (DPAPI)
//! for this user of this computer together with its credential ID, like a card (wallet.rs). Not in
//! Windows Hello's own store: from there it could not be synced.
//!
//! `passkeys.js` gives a page `navigator.credentials`. That script is the page's own: all it says
//! is checked here. What the page asks comes through a second script in the world of the forms,
//! which the page cannot reach (`bridge.js` below), over the way that only that world has to the
//! browser, and only from the top document. Who is asking is what WebKit says of that document,
//! never what the message says. The answer is handed to the bridge of the document that asked, by
//! a word that only that one knows: if the tab has moved on, it reaches nobody.
use crate::browser::Browser;
use crate::passwords::Vault;
use crate::shared::Shared;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib;
use r3dbrowser_core::passkeys::{Assertion, Creation, Entry, Error, Passkey, answers, site_of};
use r3dbrowser_widgets::passkeys::{self as asking, Prompt, Store};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

const PASSKEY: &str = "passkey";

/// The script that carries what a page asks to the browser. `passkeys-bridge.js` of the Linux
/// version does the same with a way to the browser that answers by itself, which WebKit's
/// interface for Windows does not have.
pub const BRIDGE: &str = r#"(() => {
  if (!isSecureContext) return; // Pages without encryption have no passkeys.
  // Made anew for every document, and known to nobody else.
  const word = crypto.randomUUID();
  globalThis.r3dPasskeys = (to, answer) => {
    if (to === word && typeof answer === "string") document.dispatchEvent(new CustomEvent("r3d-passkeys-reply", { detail: answer }));
  };
  document.addEventListener("r3d-passkeys", (e) => {
    // A string comes over from the page's world as it is. Anything else is not for us.
    if (typeof e.detail !== "string" || e.detail.length > 262144) return;
    // Whether the user has just clicked or typed in the page is asked here, where the page cannot
    // answer for them.
    const active = navigator.userActivation?.isActive ?? true;
    webkit.messageHandlers.r3dbrowser.postMessage(JSON.stringify({ type: "passkey", word, active, text: e.detail }));
  });
})()"#;

/// The script for the page's own world.
pub const PAGE: &str = include_str!("../../src/passkeys.js");

impl Vault {
    /// Every passkey that opens, and how many do not.
    pub fn passkeys(&self) -> anyhow::Result<(Vec<Passkey>, usize)> {
        self.kept(PASSKEY)
    }

    /// Those without their keys, by site and name.
    pub fn passkey_list(&self) -> anyhow::Result<Vec<Entry>> {
        let mut entries: Vec<Entry> = self.passkeys()?.0.iter().map(Passkey::entry).collect();
        entries.sort_by(|a, b| (&a.rp_id, &a.user_name, a.created).cmp(&(&b.rp_id, &b.user_name, b.created)));
        Ok(entries)
    }

    pub fn save_passkey(&self, passkey: &Passkey) -> anyhow::Result<()> {
        self.keep(PASSKEY, &passkey.id, passkey)
    }

    pub fn delete_passkey(&self, id: &str) -> anyhow::Result<()> {
        self.forget(PASSKEY, id)
    }
}

/// The file of the logins, for the dialogs both versions share.
pub struct Kept(pub PathBuf);

impl Kept {
    pub fn of(shared: &Shared) -> Self {
        Self(shared.data.join("passwords.db"))
    }

    fn with<T>(&self, act: impl FnOnce(&Vault) -> anyhow::Result<T>) -> Result<T, Error> {
        Vault::open(&self.0).and_then(|vault| act(&vault)).map_err(|why| Error::storage("Where the passkeys are kept", why))
    }
}

impl Store for Kept {
    const KEEPS: &'static str = "Windows locks it to your account on this computer.";

    async fn at(&self, rp_id: &str) -> Result<Vec<Entry>, Error> {
        self.with(|vault| Ok(vault.passkey_list()?.into_iter().filter(|entry| entry.rp_id == rp_id).collect()))
    }

    async fn load(&self, id: &str) -> Result<Option<Passkey>, Error> {
        self.with(|vault| Ok(vault.passkeys()?.0.into_iter().find(|passkey| passkey.id == id)))
    }

    async fn save(&self, passkey: &Passkey) -> Result<(), Error> {
        self.with(|vault| vault.save_passkey(passkey))
    }

    async fn delete(&self, id: &str) -> Result<(), Error> {
        self.with(|vault| vault.delete_passkey(id))
    }
}

/// What a tab remembers about its page's passkey requests.
#[derive(Default)]
pub struct State {
    /// The dialog that is open for the page, if one is.
    prompt: Prompt,
    /// The request that the dialog answers, as the page numbers it.
    asked: Cell<Option<u64>>,
    /// The user said no to the page's last request. The next one needs a click or a key press in
    /// the page first, or a page could put up one dialog after another.
    declined: Cell<bool>,
    /// The page offers passkeys in its login form: answered when the user picks one there.
    waiting: RefCell<Option<Waiting>>,
}

/// The way back to the document that asked, and to no other.
struct Reply {
    tab: Rc<Tab>,
    word: String,
}

impl Reply {
    fn send(&self, id: u64, result: Result<Value, Error>) {
        let reply = match result {
            Ok(answer) => json!({ "id": id, "ok": answer }),
            Err(e) => json!({ "id": id, "error": { "name": e.name, "message": e.message } }),
        };
        if let Some(view) = self.tab.view() {
            // In the world of the bridge, and never taken for something the user did.
            view.call("globalThis.r3dPasskeys?.(word, answer)", &[("word", &self.word), ("answer", &reply.to_string())], |_| {});
        }
    }
}

struct Waiting {
    reply: Reply,
    id: u64,
    origin: String,
    request: Assertion,
}

/// Closes a dialog of ours, which answers it with a no. Never with `force_close`: for a dialog in a
/// window of its own, libadwaita 1.10 then neither answers nor forgets the window that is gone,
/// and closing it once more, as the next page does, crashed the browser.
fn close(dialog: &adw::AlertDialog) {
    if dialog.parent().is_some() {
        dialog.set_can_close(true);
        dialog.close();
    }
}

impl Tab {
    /// Another document arrives, or the tab sleeps: what the old one asked is void.
    pub fn forget_passkeys(&self) {
        let state = &self.accounts.passkeys;
        state.waiting.take();
        state.declined.set(false);
        self.close_prompt();
    }

    fn close_prompt(&self) {
        let dialog = self.accounts.passkeys.prompt.borrow().clone(); // Closing runs handlers.
        if let Some(dialog) = dialog {
            close(&dialog);
        }
    }

    /// The passkeys to list under a login field of a page at `origin`, if the page offers that.
    pub fn passkeys_offered(&self, vault: &Vault, origin: &str) -> Vec<Entry> {
        let waiting = self.accounts.passkeys.waiting.borrow();
        let Some(waiting) = waiting.as_ref().filter(|waiting| waiting.origin == origin) else { return vec![] };
        let mut found = vault.passkey_list().unwrap_or_default();
        found.retain(|entry| answers(entry, &waiting.request));
        found
    }
}

/// Waits for the answer to a request that asks the user. Its dialog goes when the page is no longer
/// shown: another tab comes to the front, or this one sleeps, closes or moves to another window.
async fn prompted(tab: &Rc<Tab>, id: u64, asking: impl Future<Output = Result<Value, Error>>) -> Result<Value, Error> {
    let state = &tab.accounts.passkeys;
    state.asked.set(Some(id));
    let weak = Rc::downgrade(tab);
    let gone = tab.stack.connect_unmap(move |_| {
        if let Some(tab) = weak.upgrade() {
            tab.close_prompt();
        }
    });
    let result = asking.await;
    tab.stack.disconnect(gone);
    state.asked.set(None);
    state.declined.set(result.is_err());
    result
}

impl Browser {
    /// What the bridge says a page asked. `message` is ours; its `text` is the page's. `origin`
    /// is that of the top document the message came from, as WebKit names it.
    pub fn passkey_message(self: &Rc<Self>, tab: &Rc<Tab>, origin: &str, message: &Value) {
        let asked = serde_json::from_str::<Value>(message["text"].as_str().unwrap_or_default()).unwrap_or_default();
        let reply = Reply { tab: tab.clone(), word: message["word"].as_str().unwrap_or_default().to_string() };
        // The page that the tab shows, by the tab's own account and by the document's: a page that
        // failed to load, an extension's, one that an AI agent drives and one still on its way have
        // none. A document that a site serves sandboxed has an origin that is no site's.
        let shown = r3dbrowser_core::logins::origin(&tab.uri()).filter(|_| !tab.failed() && tab.extension().is_none() && !tab.accounts.agent.controlled());
        let origin = site_of(origin).ok().map(|(origin, _)| origin).filter(|origin| shown.as_ref().is_some_and(|shown| site_of(shown).is_ok_and(|(shown, _)| shown == *origin)));
        let state = &tab.accounts.passkeys;
        // After a no, only a page the user has just touched may put up another dialog.
        let nags = state.declined.get() && message["active"] != true && asked["conditional"] != true;
        match (asked["type"].as_str(), asked["id"].as_u64()) {
            (Some("abort"), Some(id)) => {
                // The page has told itself already; a request that waits just ends.
                drop(state.waiting.borrow_mut().take_if(|waiting| waiting.id == id));
                let dialog = state.prompt.borrow().clone().filter(|_| state.asked.get() == Some(id));
                if let Some(dialog) = dialog {
                    close(&dialog);
                }
            }
            (Some(kind @ ("create" | "get")), Some(id)) => {
                let (this, tab, create) = (self.clone(), tab.clone(), kind == "create");
                glib::spawn_future_local(async move {
                    match origin.filter(|_| !nags) {
                        Some(origin) if create => reply.send(id, this.passkey_create(&tab, &origin, id, &asked["options"]).await),
                        Some(origin) => this.passkey_get(&tab, &origin, id, &asked, reply).await,
                        None => reply.send(id, Err(Error::not_allowed())),
                    }
                });
            }
            _ => {}
        }
    }

    /// Whether a dialog may be shown for the tab now: it is the one in front, and shows none yet.
    fn may_prompt(&self, tab: &Rc<Tab>) -> bool {
        self.current().is_some_and(|front| Rc::ptr_eq(&front, tab)) && tab.accounts.passkeys.asked.get().is_none()
    }

    async fn passkey_create(&self, tab: &Rc<Tab>, origin: &str, id: u64, options: &Value) -> Result<Value, Error> {
        let request = Creation::from_options(origin, options)?;
        // Nothing done in a private window is kept, and a passkey that is not kept is no passkey.
        if self.private || !self.may_prompt(tab) {
            return Err(Error::not_allowed());
        }
        // A window of its own: nothing GTK draws can be seen on top of the page.
        prompted(tab, id, asking::create(&Kept::of(self), None, &request, Some(&tab.accounts.passkeys.prompt))).await
    }

    async fn passkey_get(&self, tab: &Rc<Tab>, origin: &str, id: u64, asked: &Value, reply: Reply) {
        let request = match Assertion::from_options(origin, &asked["options"]) {
            Ok(request) => request,
            Err(e) => return reply.send(id, Err(e)),
        };
        if asked["conditional"] == true {
            // Answered when the user picks a passkey in the page's form. A page waits with one
            // request at a time; an older one is told that it is over.
            let waiting = Waiting { reply, id, origin: origin.into(), request };
            if let Some(old) = tab.accounts.passkeys.waiting.replace(Some(waiting)) {
                old.reply.send(old.id, Err(Error::new("AbortError", "Another request took this one's place.")));
            }
            return;
        }
        if !self.may_prompt(tab) {
            return reply.send(id, Err(Error::not_allowed()));
        }
        reply.send(id, prompted(tab, id, asking::get(&Kept::of(self), None, &request, Some(&tab.accounts.passkeys.prompt))).await);
    }

    /// The user picked a passkey in the list under a login field of a page at `origin`.
    pub fn passkey_picked(self: &Rc<Self>, tab: &Rc<Tab>, origin: &str, id: &str) {
        let Some(waiting) = tab.accounts.passkeys.waiting.borrow_mut().take_if(|waiting| waiting.origin == origin) else { return };
        let (this, id) = (self.clone(), id.to_string());
        glib::spawn_future_local(async move {
            let result = asking::sign_with(&Kept::of(&this), &waiting.request, &id).await;
            if let Err(e) = &result {
                this.notify(&format!("Cannot sign in with the passkey: {}", e.message), None);
            }
            // To the document that asked: if the page has gone elsewhere meanwhile, to nobody.
            waiting.reply.send(waiting.id, result);
        });
    }
}

// ---- Sync, and the browser's own account ----

/// The passkeys, whole, for sync. Fails while one of them does not open: it would count as
/// deleted here, and be deleted on every other device.
pub fn read(vault: &Vault) -> anyhow::Result<Vec<r3dbrowser_core::sync::collections::Item>> {
    let (passkeys, locked) = vault.passkeys()?;
    anyhow::ensure!(locked == 0, "Windows does not open {locked} of the passkeys saved here");
    passkeys.iter().map(|passkey| Ok(r3dbrowser_core::sync::collections::item(passkey.id.clone(), serde_json::to_value(passkey)?))).collect()
}

/// Writes what another device changed of one passkey: a value to set, or none to delete.
pub fn apply(vault: &Vault, id: String, value: Option<Value>) -> anyhow::Result<()> {
    match value {
        Some(value) => {
            let passkey: Passkey = serde_json::from_value(value).map_err(|_| anyhow::anyhow!("a passkey that cannot be read"))?;
            // The id it is filed under is the one its record is named by, or it could replace another.
            anyhow::ensure!(passkey.id == id, "a passkey under another one's name");
            vault.save_passkey(&passkey)
        }
        None => vault.delete_passkey(&id),
    }
}

// ---- The list in the window with the passwords ----

/// The passkeys there are: for which site and account, and since when. A row holds no key.
pub fn group(browser: &Rc<Browser>, window: &adw::Window, toast: impl Fn(&str) + Clone + 'static) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title("Passkeys").description("Sign you in without a password. Locked by Windows to your account on this computer").build();
    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    fill(browser, window, &group, &rows, toast);
    group
}

fn fill(browser: &Rc<Browser>, window: &adw::Window, group: &adw::PreferencesGroup, rows: &Rc<RefCell<Vec<adw::ActionRow>>>, toast: impl Fn(&str) + Clone + 'static) {
    for row in rows.take() {
        group.remove(&row);
    }
    let entries = browser.vault().and_then(|vault| vault.passkey_list()).unwrap_or_else(|why| {
        toast(&format!("Could not read the passkeys: {why:#}"));
        vec![]
    });
    let mut shown = Vec::new();
    for entry in entries {
        let name = if entry.user_name.is_empty() { "No name" } else { &entry.user_name };
        let subtitle = format!("{name}  ·  Saved {}", r3dbrowser_core::passkeys::date(entry.created));
        let row = adw::ActionRow::builder().title(&entry.rp_id).subtitle(subtitle).use_markup(false).build();
        row.add_prefix(&gtk::Image::from_icon_name("dialog-password-symbolic"));
        let delete = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Delete").valign(gtk::Align::Center).css_classes(["flat"]).build();
        row.add_suffix(&delete);
        let (browser, window, group, rows, toast) = (Rc::downgrade(browser), window.downgrade(), group.downgrade(), rows.clone(), toast.clone());
        delete.connect_clicked(move |_| {
            let (Some(browser), Some(window), Some(group)) = (browser.upgrade(), window.upgrade(), group.upgrade()) else { return };
            let (entry, rows, toast) = (entry.clone(), rows.clone(), toast.clone());
            glib::spawn_future_local(async move {
                // Asked first: a deleted passkey cannot be brought back, and the account may have no other key.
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
                if dialog.choose_future(Some(&window)).await != "delete" {
                    return;
                }
                if let Err(why) = browser.vault().and_then(|vault| vault.delete_passkey(&entry.id)) {
                    toast(&format!("Could not delete the passkey: {why:#}"));
                }
                fill(&browser, &window, &group, &rows, toast);
            });
        });
        shown.push(row);
    }
    if shown.is_empty() {
        shown.push(adw::ActionRow::builder().title("No passkeys yet").css_classes(["dim-label"]).build());
    }
    shown.iter().for_each(|row| group.add(row));
    rows.replace(shown);
}

#[cfg(test)]
mod tests {
    use super::*;
    use r3dbrowser_core::passkeys::{make, unb64};

    fn creation(user: &str) -> Creation {
        Creation {
            rp_id: "example.com".into(),
            rp_name: "Example".into(),
            origin: "https://login.example.com".into(),
            user_id: user.as_bytes().to_vec(),
            user_name: user.into(),
            display_name: String::new(),
            challenge: b"c".to_vec(),
            exclude: vec![],
            cred_props: false,
            prf: None,
        }
    }

    #[test]
    fn passkeys_are_kept_locked_and_sync_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("passwords.db");
        let vault = Vault::open(&path).unwrap();
        assert!(vault.passkey_list().unwrap().is_empty());
        let (zed, amy) = (make(&creation("zed"), 1_700_000_000).0, make(&creation("amy"), 1_700_000_001).0);
        vault.save_passkey(&zed).unwrap();
        vault.save_passkey(&amy).unwrap();
        vault.save_passkey(&zed).unwrap();
        assert_eq!(vault.passkey_list().unwrap().iter().map(|entry| entry.user_name.as_str()).collect::<Vec<_>>(), ["amy", "zed"]);
        drop(vault);
        // The file gives away neither the keys nor whose they are.
        let bytes = std::fs::read(&path).unwrap();
        let key = unb64(&zed.key).unwrap();
        for secret in [zed.key.as_bytes(), &key[..], b"example.com", b"zed"] {
            assert!(!bytes.windows(secret.len()).any(|part| part == secret), "something of a passkey is in the file");
        }
        let vault = Vault::open(&path).unwrap();
        // As sync reads and writes them: whole, under their own names only.
        let items = read(&vault).unwrap();
        assert_eq!(items.len(), 2);
        let sent = items.iter().find(|item| item.natural == zed.id).unwrap();
        assert_eq!(sent.value["key"], zed.key);
        assert!(apply(&vault, amy.id.clone(), Some(sent.value.clone())).is_err(), "a passkey was filed under another one's name");
        apply(&vault, zed.id.clone(), None).unwrap();
        assert_eq!(vault.passkey_list().unwrap().len(), 1);
        apply(&vault, zed.id.clone(), Some(sent.value.clone())).unwrap();
        assert!(vault.passkeys().unwrap().0.iter().any(|passkey| passkey.id == zed.id && passkey.key == zed.key));
        // One that does not open is not taken for gone.
        vault.db().execute("UPDATE kept SET id='other' WHERE id=?1", [&amy.id]).unwrap();
        assert_eq!(vault.passkeys().unwrap().1, 1);
        assert!(read(&vault).is_err());
    }

    /// A page that asks for passkeys the way sites do, and says what came of it.
    const SITE: &str = r#"<!doctype html><title>Passkeys ?QUERY</title><body>
<script>
const text = (s) => new TextEncoder().encode(s);
const told = async (asked) => {
  try {
    return JSON.stringify((await asked).toJSON());
  } catch (e) {
    return `${e.name}`;
  }
};
const register = (name = "wolfie") => told(navigator.credentials.create({ publicKey: {
  rp: { name: "Test Site" }, user: { id: text("user-1"), name, displayName: "R3d Wolfie" }, challenge: text("register me"),
  pubKeyCredParams: [{ type: "public-key", alg: -257 }, { type: "public-key", alg: -7 }] } }));
const signIn = () => told(navigator.credentials.get({ publicKey: { challenge: text("sign me in") } }));
</script>"#;

    /// usage: cargo test -- --ignored --nocapture pages_register_and_sign_in_with_passkeys
    #[test]
    #[ignore]
    fn pages_register_and_sign_in_with_passkeys() {
        use crate::accounts_tests::{go, passed, pause, serve, start, until};
        use crate::containers::all_under;
        use r3dbrowser_core::passkeys::server::{registered, signed_in};
        let (_data, _app, browser) = start();
        let site = serve(|path, _| (String::new(), SITE.replace("QUERY", path.split_once('?').map_or("", |(_, query)| query))));
        // A site on this computer may use passkeys without encryption, by its name and not its number.
        let origin = site.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            browser.open("", true);
            go(&browser, &format!("{origin}/page?1")).await;
            let tab = browser.current().unwrap();
            // Runs the body of an async function in the page, as the page itself would, and
            // gives a place where what it returns turns up.
            let run = |tab: &Rc<Tab>, body: &str| {
                let said: Rc<RefCell<Option<String>>> = Rc::default();
                let heard = said.clone();
                tab.view().unwrap().call_in(None, body, &[], move |text| drop(heard.replace(Some(text.unwrap_or_else(|| "nothing".into())))));
                said
            };
            let dialog = |heading: &str| {
                let all = gtk::Window::list_toplevels().into_iter().flat_map(|window| all_under(&window));
                all.filter_map(|widget| widget.downcast::<adw::AlertDialog>().ok()).find(|dialog| dialog.heading().as_deref() == Some(heading) && dialog.is_mapped())
            };
            let answer = |dialog: &adw::AlertDialog, response: &str| {
                dialog.set_close_response(response);
                dialog.close();
            };
            let json = |text: &str| serde_json::from_str::<Value>(text).unwrap_or_else(|_| panic!("the page got {text}"));

            let there = run(&tab, "return [typeof PublicKeyCredential, typeof navigator.credentials?.create, typeof r3dPasskeys, typeof r3dforms, typeof window.webkit?.messageHandlers?.r3dbrowser].join()");
            until("the page says what it has", || there.borrow().is_some()).await;
            assert_eq!(there.borrow().as_deref(), Some("function,function,undefined,undefined,undefined"), "a page has passkeys, and nothing of the way to the browser");

            // Registering: the window names the site, and waits a moment before it takes Save.
            let made = run(&tab, "return register()");
            until("saving a passkey is asked about", || dialog("Save a passkey for localhost?").is_some()).await;
            let asked = dialog("Save a passkey for localhost?").unwrap();
            assert!(!asked.is_response_enabled("yes"), "Save can be clicked at once");
            assert!(browser.vault().unwrap().passkey_list().unwrap().is_empty() && made.borrow().is_none(), "nothing is made before the answer");
            until("Save is allowed", || asked.is_response_enabled("yes")).await;
            answer(&asked, "yes");
            until("the page has its passkey", || made.borrow().is_some()).await;
            let (id, key) = registered(&json(made.borrow().as_deref().unwrap()), b"register me", &origin, "localhost").unwrap();
            let kept = browser.vault().unwrap().passkey_list().unwrap();
            assert_eq!(kept.iter().map(|entry| (entry.rp_id.as_str(), entry.user_name.as_str())).collect::<Vec<_>>(), [("localhost", "wolfie")]);
            assert_eq!(unb64(&kept[0].id).unwrap(), id);

            // Signing in with it, as a server checks it.
            let signed = run(&tab, "return signIn()");
            until("signing in is asked about", || dialog("Sign in to localhost with your passkey?").is_some()).await;
            let asked = dialog("Sign in to localhost with your passkey?").unwrap();
            until("Sign In is allowed", || asked.is_response_enabled("yes")).await;
            answer(&asked, "yes");
            until("the page is signed in", || signed.borrow().is_some()).await;
            signed_in(&json(signed.borrow().as_deref().unwrap()), &key, b"sign me in", &origin, "localhost").unwrap();

            // A no is a no, and a page that asks again untouched gets it without a window.
            let refused = run(&tab, "return signIn()");
            until("it asks again", || dialog("Sign in to localhost with your passkey?").is_some()).await;
            answer(&dialog("Sign in to localhost with your passkey?").unwrap(), "cancel");
            until("the page hears the no", || refused.borrow().as_deref() == Some("NotAllowedError")).await;
            let nagging = run(&tab, "return signIn()");
            until("a page that nags hears no at once", || nagging.borrow().as_deref() == Some("NotAllowedError")).await;
            assert!(dialog("Sign in to localhost with your passkey?").is_none(), "a page put up a window again without being touched");

            // The window goes with its page, and what it asked reaches nobody.
            go(&browser, &format!("{origin}/page?2")).await;
            let left = run(&tab, "return register('amy')");
            until("the new page asks", || dialog("Save a passkey for localhost?").is_some()).await;
            go(&browser, &format!("{origin}/page?3")).await;
            until("its window closes when the page goes elsewhere", || dialog("Save a passkey for localhost?").is_none()).await;
            pause(500).await;
            assert_eq!(browser.vault().unwrap().passkey_list().unwrap().len(), 1, "a passkey was made for a page that is gone");
            drop(left);

            // By its number the same site is no place for passkeys, and a private window makes none.
            go(&browser, &format!("{site}/page?4")).await;
            let numbered = run(&tab, "return register()");
            until("a site without a name is refused", || numbered.borrow().is_some()).await;
            assert!(dialog("Save a passkey for localhost?").is_none() && browser.vault().unwrap().passkey_list().unwrap().len() == 1, "{:?}", numbered.borrow());
            let private = browser.open_window(true);
            go(&private, &format!("{origin}/page?5")).await;
            let secret = run(&private.current().unwrap(), "return register('secret')");
            until("a private window makes no passkey", || secret.borrow().as_deref() == Some("NotAllowedError")).await;
            assert_eq!(browser.vault().unwrap().passkey_list().unwrap().len(), 1);
        });
        passed("pages_register_and_sign_in_with_passkeys");
    }
}
