//! R3D accounts and sync as this version has them: requests through Windows' own HTTP client, the
//! session and the sync key in a file locked by Windows (DPAPI), cards, addresses and passkeys in the file
//! of the logins. What sync does is in `core/src/sync/`, its page and dialogs are in `widgets/src/sync/`.
use crate::net::Session;
use crate::passwords::{Entry, Vault, copy_secret, lock, unlock};
use crate::history::Places;
use crate::settings::Settings;
use crate::settings_window;
use crate::shared::Shared;
use anyhow::{Context, Result};
use gtk::gio;
use r3dbrowser_core::sync::Host;
use r3dbrowser_core::sync::api::{Answer, Client, Request};
use r3dbrowser_core::sync::collections::{Item, Logins, blocking};
use r3dbrowser_core::sync::devices::SentTab;
use r3dbrowser_core::sync::merge::Kind;
use r3dbrowser_core::sync::secrets::Secrets;
pub use r3dbrowser_core::sync::{Sync, changed, other_devices, start};
use r3dbrowser_widgets::urlbar;
use std::cell::Ref;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// Holds the secrets of the session, in the profile. Not there while signed out.
const FILE: &str = "sync.key";
/// What the file is locked with besides the user's Windows account, as each login is with its
/// site: neither opens as the other.
const PURPOSE: &[u8] = b"R3DBrowser sync account\0";

pub struct Http(Result<Arc<Session>, String>);

impl Client for Http {
    fn new() -> Self {
        Self(Session::open().map(Arc::new).map_err(|why| format!("{why:#}")))
    }

    async fn send(&self, request: Request) -> Result<Answer, String> {
        let session = self.0.clone()?;
        let sent = gio::spawn_blocking(move || session.send(&request)).await;
        sent.map_err(|_| "the request stopped unexpectedly".to_string())?.map_err(|why| format!("{why:#}"))
    }
}

/// `None` also if Windows does not open the file, as after someone else has reset the password of
/// the Windows account, or when the profile was copied from another computer.
fn load(path: &Path) -> Result<Option<Secrets>> {
    let locked = match std::fs::read(path) {
        Ok(locked) => locked,
        Err(why) if why.kind() == ErrorKind::NotFound => return Ok(None),
        Err(why) => return Err(why).context("could not read what is kept of the sync account"),
    };
    let json = unlock(&locked, PURPOSE).and_then(|json| String::from_utf8(json).ok());
    Ok(json.and_then(|json| Secrets::from_json(&json).ok()))
}

fn save(path: &Path, secrets: &Secrets) -> Result<()> {
    let locked = lock(secrets.to_json()?.as_bytes(), PURPOSE)?;
    let new = path.with_extension("new");
    let mut file = std::fs::File::create(&new)?;
    file.write_all(&locked)?;
    file.sync_all()?;
    drop(file);
    Ok(std::fs::rename(&new, path)?) // So a crash midway cannot leave half a key.
}

fn clear(path: &Path) -> Result<()> {
    for path in [path, &path.with_extension("new")] {
        if path.exists() {
            // Emptied first: another program that has it open can keep it from being removed.
            drop(std::fs::File::create(path)?);
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

impl Host for Shared {
    type Client = Http;
    const KINDS: &'static [Kind] = &[Kind::Bookmarks, Kind::History, Kind::Logins, Kind::Passkeys, Kind::Cards, Kind::Addresses, Kind::Tabs];

    fn sync(&self) -> &Sync {
        &self.sync
    }

    fn data_dir(&self) -> &Path {
        &self.data
    }

    fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    fn change(&self, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.settings.borrow_mut());
        self.save_settings();
    }

    fn places(&self) -> &Rc<Places> {
        &self.places
    }

    fn toast(&self, text: &str) {
        if settings_window::toast(text) {
            return;
        }
        let any = self.windows.borrow().last().cloned();
        if let Some(window) = self.front().or(any) {
            window.notify(text, None);
        }
    }

    async fn load_secrets(&self) -> Result<Option<Secrets>> {
        let path = self.data.join(FILE);
        blocking(move || load(&path)).await
    }

    async fn save_secrets(&self, secrets: &Secrets) -> Result<()> {
        let (path, secrets) = (self.data.join(FILE), secrets.clone());
        blocking(move || save(&path, &secrets)).await.context("Could not keep the key to your synced data on this computer")
    }

    async fn clear_secrets(&self) -> Result<()> {
        let path = self.data.join(FILE);
        blocking(move || clear(&path)).await
    }

    async fn logins(&self) -> Result<Logins> {
        let path = self.data.join("passwords.db");
        let (open, locked) = blocking(move || Vault::open(&path)?.all()).await?;
        Ok(Logins { open, locked })
    }

    async fn change_logins(&self, changes: Vec<(Entry, Option<String>)>) -> Result<()> {
        let path = self.data.join("passwords.db");
        blocking(move || Vault::open(&path)?.change(changes)).await
    }

    async fn read(&self, kind: Kind) -> Result<Vec<Item>> {
        let path = self.data.join("passwords.db");
        blocking(move || crate::wallet::read(&path, kind)).await
    }

    async fn apply(&self, kind: Kind, changes: Vec<(String, Option<serde_json::Value>)>) -> Result<()> {
        let path = self.data.join("passwords.db");
        blocking(move || crate::wallet::apply(&path, kind, changes)).await
    }

    fn open_tabs(&self) -> Vec<(String, String)> {
        self.windows.borrow().iter().filter(|window| !window.private).flat_map(|window| urlbar::Host::open_pages(&**window)).collect()
    }

    fn can_show_tabs(&self) -> bool {
        self.front().is_some()
    }

    fn show_tabs(self: &Rc<Self>, tabs: &[(String, SentTab)], left: usize) {
        if let Some(window) = self.front() {
            window.add_sent_tabs(tabs, left);
        }
    }
}

impl r3dbrowser_widgets::sync::Host for Shared {
    const WHAT: &'static str = "bookmarks, history, passwords, cards, addresses and tabs";

    fn copy_secret(&self, _button: &gtk::Button, secret: &str) -> bool {
        // For the window that is there longest, as it has to clear the clipboard again.
        let window = self.windows.borrow().last().cloned();
        window.is_some_and(|window| copy_secret(window.hwnd(), secret))
    }

    async fn sign_in_with_passkey(self: &Rc<Self>, over: &gtk::Window) -> Result<bool> {
        r3dbrowser_widgets::passkeys::sign_in_account(self, &crate::passkeys::Kept::of(self), Some(gtk::prelude::Cast::upcast_ref(over))).await
    }

    async fn add_passkey(self: &Rc<Self>, over: &gtk::Window, password: &str) -> Result<()> {
        r3dbrowser_widgets::passkeys::add_to_account(self, &crate::passkeys::Kept::of(self), Some(gtk::prelude::Cast::upcast_ref(over)), password).await
    }
}

#[cfg(test)]
#[path = "../../server/testing.rs"]
mod server;

#[cfg(test)]
mod tests {
    use super::server::{EMAIL, Server};
    use super::*;
    use crate::browser::Browser;
    use crate::passwords::Login;
    use adw::prelude::*;
    use gtk::glib;
    use r3dbrowser_core::sync::account::{self, session};
    use r3dbrowser_core::sync::crypto::{Collection, b64, random, un64};
    use r3dbrowser_core::sync::{devices, run, signed_in};
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    #[test]
    fn the_secrets_open_only_as_what_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        assert!(load(&path).unwrap().is_none(), "signed out there is no file");
        clear(&path).unwrap();
        let secrets = Secrets { email: "a@example.test".into(), token: "token-of-the-session".into(), sync_key: Some(random()) };
        save(&path, &Secrets { sync_key: None, ..secrets.clone() }).unwrap();
        save(&path, &secrets).unwrap();
        let kept = load(&path).unwrap().unwrap();
        assert_eq!((kept.email, kept.token, kept.sync_key), (secrets.email.clone(), secrets.token.clone(), secrets.sync_key));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing is left beside it");
        let file = std::fs::read(&path).unwrap();
        let key = secrets.sync_key.unwrap();
        for secret in [secrets.email.as_bytes(), secrets.token.as_bytes(), &key, b64(&key).as_bytes()] {
            assert!(!file.windows(secret.len()).any(|part| part == secret), "a secret is in the file");
        }
        // Locked for another purpose, changed, or not ours at all: it does not open, and that is no error.
        let json = secrets.to_json().unwrap();
        for other in [lock(json.as_bytes(), b"R3DBrowser login\0https://a.test\0me").unwrap(), file[..file.len() - 1].to_vec(), b"something else".to_vec(), vec![]] {
            std::fs::write(&path, other).unwrap();
            assert!(load(&path).unwrap().is_none());
        }
        assert_eq!(unlock(&file, b"R3DBrowser login\0https://a.test\0me"), None, "nor does it pass for a password");
        clear(&path).unwrap();
        assert!(!path.exists());
        // A login can have an empty password.
        assert_eq!(unlock(&lock(b"", b"x").unwrap(), b"x"), Some(vec![]));
    }

    /// Every kind has a place here, with `read` and `apply`: a kind that reads as empty is
    /// deleted on every other device.
    #[test]
    fn everything_syncs_here() {
        assert!(r3dbrowser_core::sync::merge::KINDS.iter().all(|kind| Shared::KINDS.contains(&kind.0)));
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(30), "timed out: {what}");
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        println!("ok: {what}");
    }

    /// Waits for the sync that signing in starts by itself, then syncs once more.
    async fn sync(profile: &Rc<Shared>) {
        until("the sync under way ends", || !profile.sync.running.get()).await;
        run(profile).await.unwrap();
    }

    fn texts(under: &gtk::Widget) -> Vec<String> {
        let mut texts: Vec<String> = under.downcast_ref::<gtk::Label>().map(|label| label.label().into()).into_iter().collect();
        texts.extend(std::iter::successors(under.first_child(), |child| child.next_sibling()).flat_map(|child| self::texts(&child)));
        texts
    }

    /// Two profiles in one program, and the real server on this computer. Opens windows for some
    /// seconds; loads no page. usage: cargo build in server/, then cargo test -- --ignored two_profiles_sync
    #[test]
    #[ignore]
    fn two_profiles_sync() {
        // A failure stops the process where it stands, as in the tests with pages.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let server = Server::start(dir.path());
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let open = |name: &str| {
            let data = dir.path().join(name);
            std::fs::create_dir(&data).unwrap();
            let browser = Browser::new(&app, &data);
            browser.present();
            let profile: Rc<Shared> = Rc::clone(&browser);
            (browser, profile)
        };
        const SITE: &str = "https://shop.test";
        const PASSWORD: &str = "moon howl seven pines";
        const NEW_PASSWORD: &str = "river stone nine owls";
        let login = || Entry { origin: SITE.into(), username: "wolf".into() };
        glib::MainContext::default().block_on(async {
            let ((one, first), (two, second)) = (open("first"), open("second"));
            start(&first);
            assert_eq!(run(&first).await, Err("Not signed in.".into()));
            let there = |profile: &Rc<Shared>, name: &str| profile.data.join(name).exists();
            assert!(!there(&first, FILE) && !there(&first, "sync.db"), "nothing of sync exists while signed out");

            // An account, with the code from the email.
            account::sign_up_start(&first, EMAIL).await.unwrap();
            assert!(account::sign_up_finish(&first, EMAIL, PASSWORD, "00000000").await.is_err());
            let recovery = account::sign_up_finish(&first, EMAIL, PASSWORD, &server.code("R3D code")).await.unwrap();
            first.store.toggle_bookmark("https://first.test/", "First").unwrap();
            first.store.visit("https://first.test/visited", "Visited").unwrap();
            one.vault().unwrap().save(&Login { origin: SITE.into(), username: "wolf".into(), password: "hunter2".into() }).unwrap();
            sync(&first).await;
            let (api, secrets) = session(&first).await.unwrap();
            let files = ["settings.json", FILE, "sync.db"].map(|name| std::fs::read(first.data.join(name)).unwrap()).concat();
            let key = secrets.sync_key.unwrap();
            for secret in [secrets.token.as_bytes(), &key, b64(&key).as_bytes(), b"hunter2", b"first.test"] {
                assert!(!files.windows(secret.len()).any(|part| part == secret), "a secret is in a file of sync");
            }
            println!("ok: signed up");

            // A card, as a computer with Linux sends it.
            let keys = Collection::new(&key, "cards");
            let id = keys.id("4111111111111111");
            let sealed = keys.seal(&id, json!({ "id": "4111111111111111", "t": 1, "v": { "name": "Red Wolf", "number": "4111111111111111", "month": 4, "year": 2031 } }).to_string().as_bytes());
            let card = json!({ "id": id, "base": 0, "deleted": false, "payload": b64(&sealed) });
            api.post("/v1/sync/cards", Some(&secrets.token), json!({ "records": [card] })).await.unwrap();
            let on_server = async |name: &str, token: &str| api.get(&format!("/v1/sync/{name}"), Some(token)).await.unwrap()["records"].clone();
            let cards = on_server("cards", &secrets.token).await;
            assert_eq!(cards.as_array().map(Vec::len), Some(1));
            for name in ["bookmarks", "history", "logins", "tabs", "devices"] {
                let records = on_server(name, &secrets.token).await;
                let records = records.as_array().filter(|records| !records.is_empty()).unwrap_or_else(|| panic!("no {name}"));
                let sealed = |record: &Value| String::from_utf8_lossy(&un64(record["payload"].as_str().unwrap()).unwrap()).into_owned();
                assert!(!records.iter().any(|record| ["first.test", "hunter2", "R3DBrowser on"].iter().any(|plain| sealed(record).contains(plain))), "the server can read {name}");
            }

            // The second one finds everything, and what it deletes and adds comes back.
            second.change(|settings| settings.device_name = "Second".into());
            let wrong = account::sign_in(&second, EMAIL, "not the password").await.unwrap_err();
            assert_eq!(account::explain(&wrong), "Wrong email or password.");
            account::sign_in(&second, EMAIL, PASSWORD).await.unwrap();
            sync(&second).await;
            assert!(second.store.is_bookmarked("https://first.test/"));
            assert!(second.store.visited_since(0).unwrap().contains(&"https://first.test/visited".to_string()));
            assert_eq!(two.vault().unwrap().secret(&login()).unwrap().as_deref(), Some("hunter2"));
            let ends = |browser: &Rc<Browser>| browser.vault().unwrap().cards().unwrap().iter().map(|card| format!("{} {} {}/{}", card.name, card.last4, card.month, card.year)).collect::<Vec<_>>();
            assert_eq!(ends(&two), ["Red Wolf 1111 4/2031"], "the card of the computer with Linux");
            two.vault().unwrap().save_address(&crate::wallet::Address { name: "Red Wolf".into(), street: "1 Den Road".into(), city: "Cork".into(), country: "IE".into(), ..Default::default() }).unwrap();
            two.vault().unwrap().delete(&login()).unwrap();
            second.store.toggle_bookmark("https://second.test/", "Second").unwrap();
            sync(&second).await;
            sync(&first).await;
            assert!(first.store.is_bookmarked("https://second.test/"));
            assert_eq!(one.vault().unwrap().secret(&login()).unwrap(), None);
            assert_eq!(ends(&one), ["Red Wolf 1111 4/2031"]);
            assert_eq!(one.vault().unwrap().addresses().unwrap().iter().map(|address| address.street.clone()).collect::<Vec<_>>(), ["1 Den Road"]);
            assert!(on_server("cards", &secrets.token).await == cards, "a card that is the same here was sent again");
            let addresses = on_server("addresses", &secrets.token).await;
            let sealed = String::from_utf8_lossy(&un64(addresses[0]["payload"].as_str().unwrap()).unwrap()).into_owned();
            assert!(addresses.as_array().map(Vec::len) == Some(1) && !sealed.contains("Den Road"), "the server can read addresses");
            println!("ok: both have the same");

            // A tab for the second one: it arrives by itself, asleep, with a word about it.
            devices::refresh_now(&first).await.unwrap();
            let others = devices::others(&first);
            assert_eq!(others.iter().map(|device| device.label()).collect::<Vec<_>>(), ["Second"]);
            devices::send(&first, &others[0].id, &[("https://sent.test/page".into(), "Worth Reading".into())]).await.unwrap();
            let sent = || two.all.borrow().iter().find(|tab| tab.uri() == "https://sent.test/page").cloned();
            until("the tab arrives", || sent().is_some()).await;
            assert!(sent().unwrap().view().is_none() && !Rc::ptr_eq(&sent().unwrap(), &two.current().unwrap()));
            assert!(!one.all.borrow().iter().any(|tab| tab.uri().contains("sent.test")));
            let word = format!("Tab from {}: Worth Reading", devices::default_name());
            assert!(texts(two.window().upcast_ref()).contains(&word), "{word}: {:?}", texts(two.window().upcast_ref()));

            // The settings, with what there is here and nothing else.
            settings_window::open(&two, "general");
            let settings = gtk::Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<adw::Window>().ok()).find(|window| window.title().as_deref() == Some("Settings")).unwrap();
            until("the settings show the account", || texts(settings.upcast_ref()).iter().any(|text| text == EMAIL)).await;
            let shown = texts(settings.upcast_ref());
            assert!(["Bookmarks", "Passwords", "Payment cards", "Addresses", "Open tabs", "Sync Now", "Show Recovery Key"].iter().all(|wanted| shown.iter().any(|text| text == wanted)), "{shown:?}");
            assert!(shown.iter().any(|text| text == "Passkeys"), "{shown:?}");

            // Its key does not open any more: signed out here, and nothing is deleted there.
            let bookmarks = on_server("bookmarks", &secrets.token).await;
            std::fs::write(second.data.join(FILE), b"not a key").unwrap();
            assert!(run(&second).await.is_err() && !signed_in(&second));
            assert!(!there(&second, FILE) && second.settings.borrow().sync_session.is_empty());
            assert!(second.store.is_bookmarked("https://second.test/") && ends(&two).len() == 1, "what was synced stays");
            assert!(on_server("bookmarks", &secrets.token).await == bookmarks && on_server("cards", &secrets.token).await == cards);
            until("the settings offer to sign in", || texts(settings.upcast_ref()).iter().any(|text| text == "Create Account")).await;
            settings.close();
            let gone = settings.downgrade();
            drop(settings);
            until("the closed settings are gone", || gone.upgrade().is_none()).await;

            // A forgotten password, with the recovery key: the data stays, the first one is signed out.
            account::reset_start(&second, EMAIL).await.unwrap();
            let ticket = account::reset_check(&second, EMAIL, &server.code("reset code")).await.unwrap();
            assert!(account::reset_finish(&second, ticket, NEW_PASSWORD, Some(&recovery)).await.unwrap().is_none());
            sync(&second).await;
            let (_, secrets) = session(&second).await.unwrap();
            assert_eq!(secrets.sync_key, Some(key), "the sync key is the same one");
            assert!(on_server("cards", &secrets.token).await == cards);
            until("the sync under way ends", || !first.sync.running.get()).await;
            assert!(run(&first).await.is_err() && !signed_in(&first) && !there(&first, FILE));
            assert_eq!(account::recovery_key(&second, NEW_PASSWORD).await.unwrap(), recovery);

            account::sign_out(&second).await;
            assert!(!signed_in(&second) && !there(&second, FILE));
            // In again, to delete the account.
            account::sign_in(&second, EMAIL, NEW_PASSWORD).await.unwrap();
            sync(&second).await;
            assert!(on_server("cards", &session(&second).await.unwrap().1.token).await == cards, "a card was touched by signing out");
            account::delete_account(&second, NEW_PASSWORD).await.unwrap();
            assert!(!signed_in(&second) && account::sign_in(&second, EMAIL, NEW_PASSWORD).await.is_err());
            drop((one, two));
        });
        drop(server);
        println!("two_profiles_sync passed");
        std::process::exit(0); // As in the tests with pages: WebKit may keep the test's thread.
    }
}
