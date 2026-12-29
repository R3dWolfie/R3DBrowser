//! Two browsers and a real server. Run with
//! `scripts/headless.sh 300 cargo test -- --ignored --exact sync::tests::two_devices --nocapture`
//! after building `server/`. The second browser is this same test program, started again with
//! its own profile and keyring: two browsers in one process would share a keyring.
use super::account::{self, Unlock};
use super::{api::Api, devices, keyring, other_devices, run, signed_in};
use crate::app::App;
use crate::history::Places;
use crate::passwords::{self, Entry, Login};
use crate::settings::Settings;
use crate::store::Store;
use crate::testing;
use crate::wallet::{self, Address, Card};
use gtk::glib;
use gtk::prelude::*;
use r3dbrowser_core::sync::Host;
use r3dbrowser_core::sync::collections::Logins;
use r3dbrowser_core::sync::crypto::{self, Recovery};
use r3dbrowser_core::sync::merge::Kind;
use r3dbrowser_core::sync::secrets::Secrets;
use r3dbrowser_widgets::sync::dialogs;
use serde_json::Value;
use server::{EMAIL, Server};
use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

#[path = "../../server/testing.rs"]
mod server;

const SITE: &str = "https://shop.test";

/// Runs a step on the second device and waits for it.
fn second_device(dir: &Path, step: &str, password: &str) {
    let profile = dir.join("second");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "sync::tests::second_device_steps", "--nocapture"])
        .env("SYNC_TEST_STEP", step)
        .env("SYNC_TEST_PASSWORD", password)
        .env("SYNC_TEST_PROFILE", &profile)
        .env("XDG_DATA_HOME", profile.join("data"))
        .env("XDG_CACHE_HOME", profile.join("cache"))
        .env("XDG_CONFIG_HOME", profile.join("config"))
        .env("SECRET_FILE_TEST_PATH", profile.join("keyring"))
        .status()
        .unwrap();
    assert!(status.success(), "the second device failed at: {step}");
}

/// Answers the dialog the browser's passkeys ask with, once it shows.
async fn answer(app: &Rc<App>, heading: &str, response: &str) {
    use adw::prelude::*;
    let window = app.front().window.clone();
    testing::until(heading, || window.visible_dialog().is_some()).await;
    let dialog = window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
    assert_eq!(dialog.heading().unwrap(), heading);
    dialog.set_close_response(response);
    dialog.close();
    testing::until("the dialog to go", || window.visible_dialog().is_none()).await;
}

/// Waits for the sync that signing in starts by itself, then syncs once more.
async fn sync(app: &Rc<App>) {
    testing::until("the sync under way to end", || !app.sync.running.get()).await;
    run(app).await.unwrap();
}

fn bookmarks(app: &App) -> Vec<(String, String)> {
    let mut all: Vec<_> = app.store.bookmarks("").unwrap().into_iter().map(|b| (b.url, b.title)).collect();
    all.sort();
    all
}

async fn password(username: &str) -> Option<String> {
    passwords::secret(&Entry { origin: SITE.into(), username: username.into() }).await.unwrap()
}

async fn save_login(password: &str) {
    passwords::save(&Login { origin: SITE.into(), username: "wolf".into(), password: password.into() }).await.unwrap();
}

/// How many records of what is synced the server holds for the account, and whether any of
/// them can be read. The devices' names are not counted: each new session brings one.
async fn on_server() -> (i64, bool) {
    let (api, token) = (Api::new(), keyring::load().await.unwrap().unwrap().token);
    let account = api.get("/v1/account", Some(&token)).await.unwrap();
    let names = api.get("/v1/sync/devices", Some(&token)).await.unwrap()["records"].as_array().unwrap().len() as i64;
    let mut readable = false;
    for name in ["bookmarks", "logins", "history", "cards", "addresses", "tabs"] {
        let records = api.get(&format!("/v1/sync/{name}"), Some(&token)).await.unwrap();
        let text = records.to_string() + &String::from_utf8_lossy(&crypto::un64(records["records"][0]["payload"].as_str().unwrap_or_default()).unwrap());
        readable |= ["shop.test", "first.test", "wolf", "hunter", "4111", "Wolf Street", "passkey-private-key"].iter().any(|secret| text.contains(secret));
    }
    (account["records"].as_i64().unwrap() - names, readable)
}

/// Its key is no key, which is all syncing needs: it travels as the keyring holds it.
fn passkey() -> crate::passkeys::Passkey {
    crate::passkeys::Passkey {
        id: "c3luY2VkLXBhc3NrZXk".into(),
        rp_id: "first.test".into(),
        rp_name: "First".into(),
        user_id: "dXNlcg".into(),
        user_name: "wolf".into(),
        display_name: "Red Wolf".into(),
        alg: -7,
        key: "passkey-private-key".into(),
        prf: "passkey-prf-secret".into(),
        created: 1_766_000_000,
    }
}

fn address() -> Address {
    Address { name: "Red Wolf".into(), street: "1 Wolf Street".into(), city: "Denver".into(), country: "US".into(), ..Default::default() }
}

#[gtk::test]
#[ignore]
fn two_devices() {
    assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path());
    glib::MainContext::default().block_on(async {
        let app = testing::app(&dir.path().join("first")).await;
        let shots = std::env::var("SYNC_SHOTS").ok();
        assert!(!signed_in(&app));
        assert_eq!(run(&app).await, Err("Not signed in.".into()));
        assert!(!dir.path().join("first/sync.db").exists(), "nothing of sync exists while signed out");
        if let Some(shots) = &shots {
            screenshots(&app, shots, "signed-out").await;
        }

        // An account, with the code from the email.
        assert!(account::check_password("short", "short", EMAIL).is_err());
        assert!(account::check_password("wolf@example.com1", "wolf@example.com1", EMAIL).is_err());
        account::check_password("moon howl seven pines", "moon howl seven pines", EMAIL).unwrap();
        account::sign_up_start(&app, EMAIL).await.unwrap();
        let wrong = account::sign_up_finish(&app, EMAIL, "moon howl seven pines", "00000000").await.unwrap_err();
        assert!(account::explain(&wrong).starts_with("That code is not right"), "{wrong:#}");
        assert!(!signed_in(&app));
        let recovery = account::sign_up_finish(&app, EMAIL, "moon howl seven pines", &server.code("R3D code")).await.unwrap();
        assert_eq!(app.settings.borrow().sync_email, EMAIL);
        sync(&app).await;

        // Something of every kind.
        app.store.toggle_bookmark("https://first.test/", "First").unwrap();
        app.store.visit("https://first.test/visited", "Visited").unwrap();
        save_login("hunter2").await;
        crate::passkeys::save(&passkey()).await.unwrap();
        wallet::save_card(&Card { name: "Red Wolf".into(), number: "4111111111111111".into(), month: 4, year: 2031, ..Default::default() }).await.unwrap();
        wallet::save_address(&address()).await.unwrap();
        sync(&app).await;
        let (records, readable) = on_server().await;
        assert!(records >= 6, "{records} records");
        assert!(!readable, "the server can read what was synced");
        // Neither the mirror nor the settings hold a secret.
        let files = [std::fs::read(dir.path().join("first/sync.db")).unwrap(), std::fs::read(dir.path().join("first/settings.json")).unwrap()].concat();
        for secret in ["hunter2", "4111111111111111", "first.test", "passkey-private-key"] {
            assert!(!files.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret} is in a file of sync");
        }
        // A second sync with nothing changed sends nothing.
        sync(&app).await;
        assert_eq!(on_server().await.0, records);

        // The second device signs in, finds everything, and adds a bookmark and an open tab.
        second_device(dir.path(), "join", "moon howl seven pines");
        sync(&app).await;
        assert_eq!(bookmarks(&app), [("https://first.test/".into(), "First".into()), ("https://second.test/".into(), "Second".into())]);
        let devices = other_devices(&app);
        assert_eq!(devices.len(), 1, "{devices:?}");
        assert!(devices[0].1[0].0.ends_with("/open-on-second") && devices[0].1[0].1 == "Open on Second", "{devices:?}");
        if let Some(shots) = &shots {
            screenshots(&app, shots, "signed-in").await;
        }

        // Both change the login's password. The later change wins, and the other is kept too.
        second_device(dir.path(), "change-login", "");
        save_login("changed-on-first").await;
        app.store.toggle_bookmark("https://first.test/", "First").unwrap();
        sync(&app).await;
        assert_eq!(password("wolf").await.as_deref(), Some("changed-on-first"));
        assert_eq!(password("wolf (other password)").await.as_deref(), Some("changed-on-second"));
        sync(&app).await;

        // Five logins that are all gone at once were lost and not deleted: they come back. One that
        // is deleted stays deleted.
        let entry = |n: usize| Entry { origin: SITE.into(), username: format!("many{n}") };
        for n in 0..3 {
            passwords::save(&Login { origin: SITE.into(), username: format!("many{n}"), password: format!("secret{n}") }).await.unwrap();
        }
        sync(&app).await;
        let others = ["wolf", "wolf (other password)"].map(|username| Entry { origin: SITE.into(), username: username.into() });
        for entry in others.iter().cloned().chain((0..3).map(entry)) {
            passwords::delete(&entry).await.unwrap();
        }
        assert_eq!(password("many1").await, None);
        sync(&app).await;
        assert_eq!((password("many1").await.as_deref(), password("wolf").await.as_deref()), (Some("secret1"), Some("changed-on-first")));
        for n in 0..3 {
            passwords::delete(&entry(n)).await.unwrap();
            sync(&app).await;
            assert_eq!(password(&format!("many{n}")).await, None);
        }
        assert_eq!(password("wolf (other password)").await.as_deref(), Some("changed-on-second"));

        // No passkey for the account yet: the browser says so, and nobody is signed in by it.
        let window: gtk::Window = app.front().window.clone().upcast();
        let none = futures_util::join!(account::sign_in_with_passkey(&app, &window), answer(&app, "No passkey for sync.r3dwolfie.com", "cancel")).0;
        assert_eq!(account::explain(&none.unwrap_err()), "No passkey was used.");
        // Adding one takes the password, then the browser asks before it saves the passkey.
        let wrong = account::add_passkey(&app, &window, "not the password").await.unwrap_err();
        assert_eq!(account::explain(&wrong), "Wrong password.");
        let unsaved = futures_util::join!(account::add_passkey(&app, &window, "moon howl seven pines"), answer(&app, "Save a passkey for sync.r3dwolfie.com?", "cancel")).0;
        assert_eq!(account::explain(&unsaved.unwrap_err()), "No passkey was made.");
        assert!(account::account_passkeys(&app).await.unwrap().is_empty());
        let added = futures_util::join!(account::add_passkey(&app, &window, "moon howl seven pines"), answer(&app, "Save a passkey for sync.r3dwolfie.com?", "yes")).0;
        added.unwrap();
        assert_eq!(account::account_passkeys(&app).await.unwrap().len(), 1);
        assert_eq!(crate::passkeys::at("sync.r3dwolfie.com").await.unwrap()[0].user_name, EMAIL);
        sync(&app).await;
        let sync_key = keyring::load().await.unwrap().unwrap().sync_key;

        // Signed out, and in again with the passkey alone: a session, but no key to the data yet.
        account::sign_out(&app).await;
        assert!(!signed_in(&app) && keyring::load().await.unwrap().is_none());
        let heading = "Sign in to sync.r3dwolfie.com with your passkey?";
        let refused = futures_util::join!(account::sign_in_with_passkey(&app, &window), answer(&app, heading, "cancel")).0;
        assert!(refused.is_err() && !signed_in(&app));
        let locked = futures_util::join!(account::sign_in_with_passkey(&app, &window), answer(&app, heading, "yes")).0;
        assert!(locked.unwrap(), "a passkey must not unlock the synced data");
        assert_eq!(app.settings.borrow().sync_email, EMAIL);
        devices::refresh_now(&app).await.unwrap();
        let devices = app.sync.devices.borrow().clone();
        assert_eq!((devices.len(), devices.iter().filter(|d| d.current).count()), (2, 1), "this computer's new session, and the second device");
        let secrets = keyring::load().await.unwrap().unwrap();
        assert!(secrets.sync_key.is_none());
        assert!(run(&app).await.unwrap_err().contains("unlock"));
        assert!(app.sync.status.borrow().locked);
        assert!(account::unlock(&app, Unlock::Password("not the password")).await.is_err());
        assert!(account::unlock(&app, Unlock::Recovery(&Recovery::new())).await.is_err());
        account::unlock(&app, Unlock::Recovery(&recovery)).await.unwrap();
        assert_eq!(keyring::load().await.unwrap().unwrap().sync_key, sync_key);
        // Unlocking starts a sync by itself: let it end before the keyring is written again.
        testing::pause(300).await;
        sync(&app).await;
        keyring::save(&secrets).await.unwrap();
        account::unlock(&app, Unlock::Password("moon howl seven pines")).await.unwrap();
        assert_eq!(keyring::load().await.unwrap().unwrap().sync_key, sync_key);
        sync(&app).await;
        assert_eq!(account::recovery_key(&app, "moon howl seven pines").await.unwrap(), recovery);
        assert!(account::recovery_key(&app, "not the password").await.is_err());
        // Everything is still here and on the server after signing in afresh.
        assert_eq!(password("wolf").await.as_deref(), Some("changed-on-first"));
        assert_eq!(bookmarks(&app), [("https://second.test/".into(), "Second".into())]);

        // A forgotten password, with the recovery key: the data stays on the server.
        let (records, _) = on_server().await;
        account::reset_start(&app, EMAIL).await.unwrap();
        assert!(account::reset_check(&app, EMAIL, "00000000").await.is_err());
        let ticket = account::reset_check(&app, EMAIL, &server.code("reset code")).await.unwrap();
        assert!(ticket.opens_with(&recovery) && !ticket.opens_with(&Recovery::new()));
        assert_eq!(account::reset_finish(&app, ticket, "river stone nine owls", Some(&recovery)).await.unwrap(), None);
        sync(&app).await;
        assert_eq!(on_server().await.0, records);
        assert_eq!(keyring::load().await.unwrap().unwrap().sync_key, sync_key, "the sync key is the same one");
        // The second device was signed out, signs in with the new password, and has it all.
        second_device(dir.path(), "after-reset", "river stone nine owls");

        // Without the recovery key: the server starts empty, and this device fills it again.
        account::reset_start(&app, EMAIL).await.unwrap();
        let ticket = account::reset_check(&app, EMAIL, &server.code("reset code")).await.unwrap();
        let fresh = account::reset_finish(&app, ticket, "amber fox eleven lakes", None).await.unwrap().expect("a new recovery key");
        assert_ne!(fresh, recovery);
        sync(&app).await;
        assert_ne!(keyring::load().await.unwrap().unwrap().sync_key, sync_key, "what the old key sealed is gone, and so is the key");
        let (again, readable) = on_server().await;
        assert!(again >= 5 && !readable, "{again} records after uploading again");
        assert_eq!(account::recovery_key(&app, "amber fox eleven lakes").await.unwrap(), fresh);
        assert_eq!(bookmarks(&app), [("https://second.test/".into(), "Second".into())]);
        assert_eq!(password("wolf").await.as_deref(), Some("changed-on-first"));
        second_device(dir.path(), "after-erase", "amber fox eleven lakes");

        // A new password from a signed-in device.
        account::change_password(&app, "amber fox eleven lakes", "birch crow twelve hills").await.unwrap();
        assert!(account::change_password(&app, "amber fox eleven lakes", "x").await.is_err());
        sync(&app).await;

        // Signing out leaves the data here, and nothing of sync.
        account::sign_out(&app).await;
        assert!(!signed_in(&app) && keyring::load().await.unwrap().is_none());
        assert!(!dir.path().join("first/sync.db").exists());
        assert!(other_devices(&app).is_empty());
        assert_eq!(bookmarks(&app).len(), 1);
        assert_eq!(password("wolf").await.as_deref(), Some("changed-on-first"));
        // And in again, to delete the account.
        account::sign_in(&app, EMAIL, "birch crow twelve hills").await.unwrap();
        sync(&app).await;
        assert!(account::delete_account(&app, "not the password").await.is_err());
        account::delete_account(&app, "birch crow twelve hills").await.unwrap();
        assert!(!signed_in(&app));
        assert!(account::sign_in(&app, EMAIL, "birch crow twelve hills").await.is_err());
    });
    drop(server);
}

/// What the second device sends: a page of the first one's own web server, which the test
/// then opens. Nothing here asks the internet for anything.
fn from_second() -> String {
    std::env::var("SYNC_TEST_PAGE").unwrap()
}

/// Sent the other way, and never opened.
const FROM_FIRST: &str = "https://example.org/from-first";

/// How many sent tabs wait on the server, and whether it could read anything of them or of
/// the devices' names.
async fn sent_tabs_waiting() -> (usize, bool) {
    let (api, token) = (Api::new(), keyring::load().await.unwrap().unwrap().token);
    let (mut waiting, mut readable) = (0, false);
    for name in [devices::SENT, "devices"] {
        let answer = api.get(&format!("/v1/sync/{name}"), Some(&token)).await.unwrap();
        let records = answer["records"].as_array().unwrap();
        if name == devices::SENT {
            waiting = records.iter().filter(|r| r["deleted"] == false).count();
        }
        let payloads: Vec<u8> = records.iter().flat_map(|r| crypto::un64(r["payload"].as_str().unwrap()).unwrap()).collect();
        let text = answer.to_string() + &String::from_utf8_lossy(&payloads);
        readable |= ["example.org", "127.0.0.1", "Sent From", "Laptop", "Den", "R3DBrowser on"].iter().any(|secret| text.contains(secret));
    }
    let listed = api.get("/v1/devices", Some(&token)).await.unwrap().to_string();
    (waiting, readable || ["Laptop", "Den", "R3DBrowser"].iter().any(|name| listed.contains(name)))
}

/// What the desktop was asked to show: the number given to each notification, its title and its text.
type Shown = Rc<std::cell::RefCell<Vec<(u32, String, String)>>>;

/// Stands in for the desktop's notification service on the test's own bus, and notes what it
/// is asked to show. The second device's notifications come here too.
fn notifications() -> (gtk::gio::DBusConnection, Shown) {
    use gtk::gio;
    const XML: &str = "<node><interface name='org.freedesktop.Notifications'>
        <method name='Notify'>
            <arg type='s' direction='in'/><arg type='u' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/>
            <arg type='s' direction='in'/><arg type='as' direction='in'/><arg type='a{sv}' direction='in'/><arg type='i' direction='in'/>
            <arg type='u' direction='out'/>
        </method>
        <method name='CloseNotification'><arg type='u' direction='in'/></method>
        <signal name='ActionInvoked'><arg type='u'/><arg type='s'/></signal>
        <signal name='NotificationClosed'><arg type='u'/><arg type='u'/></signal>
    </interface></node>";
    let shown = Shown::default();
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let interface = gio::DBusNodeInfo::for_xml(XML).unwrap().lookup_interface("org.freedesktop.Notifications").unwrap();
    let noted = shown.clone();
    let registered = connection.register_object("/org/freedesktop/Notifications", &interface).method_call(move |_, _, _, _, method, parameters, invocation| {
        if method != "Notify" {
            return invocation.return_value(None);
        }
        let text = |at: usize| parameters.child_value(at).get::<String>().unwrap_or_default();
        let id = noted.borrow().len() as u32 + 1;
        noted.borrow_mut().push((id, text(3), text(4)));
        invocation.return_value(Some(&(id,).to_variant()));
    });
    registered.build().unwrap();
    gio::bus_own_name_on_connection(&connection, "org.freedesktop.Notifications", gio::BusNameOwnerFlags::NONE, |_, _| {}, |_, _| {});
    (connection, shown)
}

/// `scripts/headless.sh 300 cargo test -- --ignored --exact sync::tests::sent_tabs --nocapture`.
/// With `SHOTS` set to a folder, pictures of the arriving tab and the devices go there.
#[gtk::test]
#[ignore]
fn sent_tabs() {
    assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path());
    glib::MainContext::default().block_on(async {
        let (bus, shown) = notifications();
        let (_pages, base, _) = testing::serve(|_, message| testing::page(message, "<title>Sent From Second</title><h1>A page worth sending</h1>"));
        // SAFETY: nothing else in this test reads or writes the environment at this point.
        unsafe { std::env::set_var("SYNC_TEST_PAGE", format!("{base}/from-second?x=1")) };
        let sent = from_second();
        let app = testing::app(&dir.path().join("first")).await;
        let browser = app.front();
        let shots = std::env::var("SHOTS").is_ok();
        account::sign_up_start(&app, EMAIL).await.unwrap();
        account::sign_up_finish(&app, EMAIL, "moon howl seven pines", &server.code("R3D code")).await.unwrap();
        sync(&app).await;

        // The one device there is: this one, under the name it has when none was chosen.
        testing::until("this device to be listed", || app.sync.devices.borrow().len() == 1).await;
        let me = app.sync.devices.borrow()[0].clone();
        assert!(me.current && me.name == devices::default_name() && me.name.starts_with("R3DBrowser on "), "{me:?}");
        assert!(browser.send_targets().is_empty(), "nobody to send to yet");
        // Renamed, as the settings do it.
        app.change(|s| s.device_name = "Den".into());
        devices::refresh_now(&app).await.unwrap();
        assert_eq!(app.sync.devices.borrow()[0].name, "Den");
        // By now this device waits to be told of news, which is how the tab arrives below.
        testing::pause(4500).await;

        // The second device joins and sends a tab here. It arrives without a sync.
        second_device(dir.path(), "send", "moon howl seven pines");
        let start = std::time::Instant::now();
        testing::until("the sent tab to arrive", || browser.open_pages().iter().any(|(url, title)| *url == sent && title == "Sent From Second")).await;
        println!("the sent tab arrived {:?} after this browser went on", start.elapsed());
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
        testing::shot("arrived-dark").await;
        // In the background, asleep, and once.
        let tab = browser.pages().into_iter().find(|tab| tab.uri() == sent).unwrap();
        assert!(tab.view.borrow().is_none() && !Rc::ptr_eq(&browser.current().unwrap(), &tab));
        assert!(!browser.open_pages().iter().any(|(url, _)| url.starts_with("file:")), "only web pages are sent");
        // The desktop was told, and a click there goes to the tab.
        testing::until("the notification", || shown.borrow().iter().any(|n| n.1 == "Tab from Second Laptop" && n.2 == "Sent From Second")).await;
        let id = shown.borrow().iter().find(|n| n.2 == "Sent From Second").unwrap().0;
        bus.emit_signal(None, "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "ActionInvoked", Some(&(id, "default").to_variant())).unwrap();
        testing::until("the notification's tab to come to the front", || Rc::ptr_eq(&browser.current().unwrap(), &tab)).await;
        // It is taken off the server, which never could read it or the devices' names.
        let mut waiting = 0;
        while sent_tabs_waiting().await.0 > 0 {
            waiting += 1;
            assert!(waiting < 100, "the tab stayed on the server");
            testing::pause(50).await;
        }
        assert!(!sent_tabs_waiting().await.1, "the server can read a sent tab or a device's name");
        assert_eq!(browser.open_pages().iter().filter(|(url, _)| *url == sent).count(), 1);

        // Both devices are listed by name. A private window sends nothing.
        devices::refresh_now(&app).await.unwrap();
        let others = browser.send_targets();
        assert_eq!(others.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Second Laptop"]);
        let private = app.open_window(true);
        assert!(private.send_targets().is_empty());
        private.window.close();
        if shots {
            use crate::settings::Scheme;
            for (scheme, look) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                if look == "light" {
                    // The same words, again: the first ones have faded by now.
                    browser.toast("Tab from Second Laptop: Sent From Second");
                    testing::shot("arrived-light").await;
                }
                let prefs = crate::preferences::open(&browser, "sync");
                testing::pause(600).await;
                // Down to the devices, which are below what fits.
                let mut widgets = vec![prefs.window.clone().upcast::<gtk::Widget>()];
                while let Some(widget) = widgets.pop() {
                    widgets.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                    if let Some(scroll) = widget.downcast_ref::<gtk::ScrolledWindow>().filter(|s| s.is_mapped()) {
                        scroll.vadjustment().set_value(420.0);
                    }
                }
                testing::shot(&format!("devices-{look}")).await;
                prefs.window.close();
                testing::pause(200).await;
            }
            app.change(|s| s.scheme = Scheme::Dark);
        }

        // A tab sent to a device that is away waits for it.
        assert_eq!(devices::send(&app, &others[0].id, &[(FROM_FIRST.into(), "Sent From First".into())]).await.unwrap(), 1);
        testing::pause(500).await;
        assert_eq!(sent_tabs_waiting().await.0, 1);
        assert!(!browser.open_pages().iter().any(|(url, _)| url == FROM_FIRST), "a device opened what it sent to another");
        second_device(dir.path(), "receive", "");
        testing::until("the second device's notification", || shown.borrow().iter().any(|n| n.1 == "Tab from Den" && n.2 == "Sent From First")).await;
        assert_eq!(sent_tabs_waiting().await.0, 0);

        // Signing the other device out from here takes its name off the server too.
        account::sign_out_device(&app, &others[0].id).await.unwrap();
        devices::refresh_now(&app).await.unwrap();
        assert_eq!(app.sync.devices.borrow().iter().map(|d| d.name.clone()).collect::<Vec<_>>(), ["Den"]);
        let (api, token) = (Api::new(), keyring::load().await.unwrap().unwrap().token);
        let names = api.get("/v1/sync/devices", Some(&token)).await.unwrap();
        assert_eq!(names["records"].as_array().unwrap().iter().filter(|r| r["deleted"] == false).count(), 1);
        // Signed out, nothing of it is left here.
        account::sign_out(&app).await;
        assert!(app.sync.devices.borrow().is_empty() && browser.send_targets().is_empty());
    });
    drop(server);
}

/// The other browser of `two_devices`. Does nothing when run by itself.
#[gtk::test]
#[ignore]
fn second_device_steps() {
    let Ok(step) = std::env::var("SYNC_TEST_STEP") else { return };
    assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
    let profile = PathBuf::from(std::env::var("SYNC_TEST_PROFILE").unwrap());
    let new_password = std::env::var("SYNC_TEST_PASSWORD").unwrap();
    glib::MainContext::default().block_on(async {
        let app = testing::app(&profile.join("profile")).await;
        let everything = || async {
            assert_eq!(password("wolf").await.as_deref(), Some("changed-on-first"));
            assert_eq!(password("wolf (other password)").await.as_deref(), Some("changed-on-second"));
            assert_eq!(bookmarks(&app), [("https://second.test/".into(), "Second".into())], "the bookmark deleted on the first device is gone");
            assert_eq!(wallet::cards().await.unwrap().len(), 1);
            assert_eq!(wallet::addresses().await.unwrap().len(), 1);
        };
        match step.as_str() {
            "join" => {
                assert!(account::sign_in(&app, EMAIL, "not the password").await.is_err());
                assert!(!signed_in(&app));
                account::sign_in(&app, EMAIL, &new_password).await.unwrap();
                sync(&app).await;
                assert_eq!(bookmarks(&app), [("https://first.test/".into(), "First".into())]);
                assert_eq!(password("wolf").await.as_deref(), Some("hunter2"));
                let synced = crate::passkeys::load(&passkey().id).await.unwrap().expect("the passkey came along");
                assert_eq!((synced.rp_id.as_str(), synced.user_name.as_str(), synced.key.as_str()), ("first.test", "wolf", "passkey-private-key"));
                let cards = wallet::cards().await.unwrap();
                assert_eq!((cards[0].last4.as_str(), cards[0].year), ("1111", 2031));
                let addresses = wallet::addresses().await.unwrap();
                assert_eq!(Address { id: String::new(), ..addresses[0].clone() }, address());
                assert!(app.store.visited_since(0).unwrap().contains(&"https://first.test/visited".to_string()));

                app.store.toggle_bookmark("https://second.test/", "Second").unwrap();
                let (_server, base, _) = testing::serve(|_, message| testing::page(message, "<title>Open on Second</title>"));
                let browser = app.front();
                browser.open(&format!("{base}/open-on-second"), true);
                testing::until("the page to open", || browser.open_pages().iter().any(|(_, title)| title == "Open on Second")).await;
                sync(&app).await;
                // The first device has only a blank tab open: nothing to list.
                assert!(other_devices(&app).is_empty());
            }
            "change-login" => {
                sync(&app).await;
                save_login("changed-on-second").await;
                sync(&app).await;
            }
            "after-reset" | "after-erase" => {
                // The reset ended this session. The device notices, and keeps its data.
                assert!(signed_in(&app));
                testing::until("the sync under way to end", || !app.sync.running.get()).await;
                assert!(run(&app).await.is_err());
                assert!(!signed_in(&app), "still signed in after the password was reset elsewhere");
                account::sign_in(&app, EMAIL, &new_password).await.unwrap();
                sync(&app).await;
                everything().await;
                sync(&app).await;
                everything().await;
            }
            // For `sent_tabs`: joins the account under a name of its own and sends a tab to the first device.
            "send" => {
                app.change(|s| s.device_name = "Second Laptop".into());
                account::sign_in(&app, EMAIL, &new_password).await.unwrap();
                sync(&app).await;
                devices::refresh_now(&app).await.unwrap();
                let browser = app.front();
                let others = browser.send_targets();
                assert_eq!(others.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Den"]);
                assert!(app.sync.devices.borrow().iter().any(|d| d.current && d.name == "Second Laptop"));
                browser.send_to(&others[0].id, vec![(from_second(), "Sent From Second".into()), ("file:///etc/hosts".into(), "Not This".into())]);
                let mut waiting = 0;
                while sent_tabs_waiting().await.0 == 0 {
                    waiting += 1;
                    assert!(waiting < 100, "the tab was not sent");
                    testing::pause(50).await;
                }
                // Not for this device: it stays where it is.
                testing::pause(500).await;
                assert_eq!(sent_tabs_waiting().await, (1, false));
                assert!(!browser.open_pages().iter().any(|(url, _)| *url == from_second()));
            }
            // Starts signed in, and finds the tab that was sent while it was away.
            "receive" => {
                let browser = app.front();
                testing::until("the tab sent while away to arrive", || browser.open_pages().iter().any(|(url, title)| url == FROM_FIRST && title == "Sent From First")).await;
                let mut waiting = 0;
                while sent_tabs_waiting().await.0 > 0 {
                    waiting += 1;
                    assert!(waiting < 100, "the tab stayed on the server");
                    testing::pause(50).await;
                }
            }
            other => panic!("no such step: {other}"),
        }
    });
}

/// Pictures of the settings page and the dialogs, in both schemes, into `dir`.
async fn screenshots(app: &Rc<App>, dir: &str, state: &str) {
    use crate::settings::Scheme;
    use adw::prelude::*;
    let shot = |name: String| async move {
        testing::pause(700).await;
        let display = std::env::var("DISPLAY").unwrap();
        let file = format!("{dir}/{name}.png");
        let taken = Command::new("ffmpeg").args(["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", "1280x900", "-i", &display, "-frames:v", "1", &file]).status();
        assert!(taken.is_ok_and(|s| s.success()), "ffmpeg could not take {file}");
    };
    let browser = app.front();
    for (scheme, look) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
        app.change(|s| s.scheme = scheme);
        let prefs = crate::preferences::open(&browser, "sync");
        let window: gtk::Window = prefs.window.clone().upcast();
        shot(format!("{state}-page-{look}")).await;
        if state == "signed-out" {
            let form = dialogs::create_account(app, &window);
            shot(format!("create-account-{look}")).await;
            form.dialog.force_close();
            let form = dialogs::sign_in(app, &window);
            shot(format!("sign-in-{look}")).await;
            form.dialog.force_close();
            let form = dialogs::reset(app, &window, "you@example.com".into());
            shot(format!("reset-{look}")).await;
            form.dialog.force_close();
            let dialog = dialogs::show_recovery(app, &window, &Recovery([7; 32]));
            shot(format!("recovery-key-{look}")).await;
            dialog.force_close();
            let form = dialogs::unlock(app, &window);
            shot(format!("unlock-{look}")).await;
            form.dialog.force_close();
        } else {
            let form = dialogs::add_passkey(app, &window);
            shot(format!("add-passkey-{look}")).await;
            form.dialog.force_close();
            let form = dialogs::delete_account(app, &window);
            shot(format!("delete-account-{look}")).await;
            form.dialog.force_close();
        }
        prefs.window.close();
        testing::pause(200).await;
    }
    app.change(|s| s.scheme = Scheme::Dark);
}

/// A version of the browser with only the kinds that every version has, as the one for Windows is.
/// Its secrets and logins are in memory; its requests go to the real server.
struct Little {
    data: tempfile::TempDir,
    settings: RefCell<Settings>,
    sync: super::Sync,
    store: Store,
    places: Rc<Places>,
    secrets: RefCell<Option<Secrets>>,
    logins: RefCell<BTreeMap<String, String>>,
    /// The username of a login whose password does not open.
    locked: RefCell<Option<String>>,
    said: RefCell<Vec<String>>,
    /// The tabs that arrived, or none if there is no window for them.
    arrived: RefCell<Option<Vec<String>>>,
}

impl Little {
    fn new() -> Rc<Self> {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("browser.db");
        let store = Store::open(&file).unwrap();
        Rc::new(Self {
            places: Places::new(&file).unwrap(),
            store,
            data,
            settings: RefCell::default(),
            sync: Default::default(),
            secrets: RefCell::default(),
            logins: RefCell::default(),
            locked: RefCell::default(),
            said: RefCell::default(),
            arrived: RefCell::default(),
        })
    }

    async fn sync_twice(self: &Rc<Self>) {
        testing::until("the sync under way to end", || !self.sync.running.get()).await;
        run(self).await.unwrap();
        run(self).await.unwrap();
    }
}

impl Host for Little {
    type Client = super::api::Http;
    const KINDS: &'static [Kind] = Kind::EVERYWHERE;

    fn sync(&self) -> &super::Sync {
        &self.sync
    }

    fn data_dir(&self) -> &Path {
        self.data.path()
    }

    fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    fn change(&self, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.settings.borrow_mut());
    }

    fn places(&self) -> &Rc<Places> {
        &self.places
    }

    fn toast(&self, text: &str) {
        self.said.borrow_mut().push(text.into());
    }

    async fn load_secrets(&self) -> anyhow::Result<Option<Secrets>> {
        Ok(self.secrets.borrow().clone())
    }

    async fn save_secrets(&self, secrets: &Secrets) -> anyhow::Result<()> {
        self.secrets.replace(Some(secrets.clone()));
        Ok(())
    }

    async fn clear_secrets(&self) -> anyhow::Result<()> {
        self.secrets.take();
        Ok(())
    }

    async fn logins(&self) -> anyhow::Result<Logins> {
        let locked = self.locked.borrow().clone();
        let (locked, open): (Vec<_>, Vec<_>) = self.logins.borrow().clone().into_iter().partition(|login| Some(&login.0) == locked.as_ref());
        Ok(Logins {
            open: open.into_iter().map(|(username, password)| Login { origin: SITE.into(), username, password }).collect(),
            locked: locked.into_iter().map(|(username, _)| Entry { origin: SITE.into(), username }).collect(),
        })
    }

    async fn change_logins(&self, changes: Vec<(Entry, Option<String>)>) -> anyhow::Result<()> {
        for (entry, password) in changes {
            self.locked.borrow_mut().take_if(|locked| *locked == entry.username);
            match password {
                Some(password) => self.logins.borrow_mut().insert(entry.username, password),
                None => self.logins.borrow_mut().remove(&entry.username),
            };
        }
        Ok(())
    }

    fn open_tabs(&self) -> Vec<(String, String)> {
        vec![("https://little.test/".into(), "Open on Little".into())]
    }

    fn can_show_tabs(&self) -> bool {
        self.arrived.borrow().is_some()
    }

    fn show_tabs(self: &Rc<Self>, tabs: &[(String, devices::SentTab)], _left: usize) {
        self.arrived.borrow_mut().as_mut().unwrap().extend(tabs.iter().map(|(_, tab)| tab.url.clone()));
    }
}

impl r3dbrowser_widgets::sync::Host for Little {
    const WHAT: &'static str = "bookmarks, history, passwords and tabs";

    fn copy_secret(&self, _button: &gtk::Button, _secret: &str) -> bool {
        false
    }
}

/// What the server has of the kinds the little version lacks, to the last byte.
async fn on_server_of_others() -> Vec<Value> {
    let (api, token) = (Api::new(), keyring::load().await.unwrap().unwrap().token);
    let mut all = vec![];
    for name in ["cards", "addresses", "passkeys"] {
        let answer = api.get(&format!("/v1/sync/{name}"), Some(&token)).await.unwrap();
        let records = answer["records"].as_array().unwrap().clone();
        assert!(!records.is_empty() && records.iter().all(|r| r["deleted"] == false), "{name}: {records:?}");
        all.extend(records);
    }
    all
}

/// The one thing that must never happen: what a version of the browser does not have is missing
/// in it, but was not deleted there. `scripts/headless.sh 300 cargo test -- --ignored --exact
/// sync::tests::a_version_without_cards_leaves_them_alone --nocapture`. With `SHOTS` set to a
/// folder, pictures of its Sync page go there.
#[gtk::test]
#[ignore]
fn a_version_without_cards_leaves_them_alone() {
    use adw::prelude::*;
    assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(dir.path());
    const PASSWORD: &str = "moon howl seven pines";
    glib::MainContext::default().block_on(async {
        let app = testing::app(&dir.path().join("first")).await;
        account::sign_up_start(&app, EMAIL).await.unwrap();
        account::sign_up_finish(&app, EMAIL, PASSWORD, &server.code("R3D code")).await.unwrap();
        sync(&app).await;
        app.store.toggle_bookmark("https://first.test/", "First").unwrap();
        save_login("hunter2").await;
        crate::passkeys::save(&passkey()).await.unwrap();
        wallet::save_card(&Card { name: "Red Wolf".into(), number: "4111111111111111".into(), month: 4, year: 2031, ..Default::default() }).await.unwrap();
        wallet::save_address(&address()).await.unwrap();
        sync(&app).await;
        let before = on_server_of_others().await;
        let mine = async |before: &Vec<Value>| {
            assert!(on_server_of_others().await == *before, "the other version touched what it does not have");
            sync(&app).await;
            assert_eq!(wallet::cards().await.unwrap().len(), 1);
            assert_eq!(wallet::addresses().await.unwrap().len(), 1);
            assert!(crate::passkeys::load(&passkey().id).await.unwrap().is_some());
        };

        // It takes what it has a place for, and sends its own.
        let little = Little::new();
        account::sign_in(&little, EMAIL, PASSWORD).await.unwrap();
        little.sync_twice().await;
        assert!(little.store.is_bookmarked("https://first.test/"));
        assert_eq!(little.logins.borrow().get("wolf").map(String::as_str), Some("hunter2"));
        little.store.toggle_bookmark("https://little.test/", "Little").unwrap();
        little.logins.borrow_mut().insert("little".into(), "from-little".into());
        little.sync_twice().await;
        mine(&before).await;
        assert!(app.store.is_bookmarked("https://little.test/"));
        assert_eq!(password("little").await.as_deref(), Some("from-little"));
        assert_eq!(other_devices(&app)[0].1, [("https://little.test/".to_string(), "Open on Little".to_string())]);

        // One it has and cannot open is not deleted either. One it does delete is.
        little.locked.replace(Some("wolf".into()));
        little.logins.borrow_mut().remove("little");
        little.sync_twice().await;
        mine(&before).await;
        assert_eq!((password("wolf").await.as_deref(), password("little").await), (Some("hunter2"), None));

        // The server forgets everything and is filled again by both: still nothing is missing.
        account::reset_start(&app, EMAIL).await.unwrap();
        let ticket = account::reset_check(&app, EMAIL, &server.code("reset code")).await.unwrap();
        account::reset_finish(&app, ticket, "river stone nine owls", None).await.unwrap().unwrap();
        sync(&app).await;
        let before = on_server_of_others().await;
        assert!(run(&little).await.is_err() && !signed_in(&little));
        assert!(little.secrets.borrow().is_none() && !little.data.path().join("sync.db").exists());
        account::sign_in(&little, EMAIL, "river stone nine owls").await.unwrap();
        little.sync_twice().await;
        assert!(on_server_of_others().await == before);

        // What it keeps of the session does not open any more: it is signed out, says so, and
        // deletes nothing. Signed in again, it gets the password back that it could not open.
        assert!(little.locked.borrow().is_none(), "signing in again mended the login");
        little.locked.replace(Some("wolf".into()));
        little.secrets.take();
        little.said.take();
        assert!(run(&little).await.is_err() && !signed_in(&little));
        assert_eq!(little.said.borrow()[..], ["Sync was signed out on this computer. Sign in again in Settings."]);
        assert!(on_server_of_others().await == before);
        sync(&app).await;
        assert_eq!(password("wolf").await.as_deref(), Some("hunter2"));
        account::sign_in(&little, EMAIL, "river stone nine owls").await.unwrap();
        little.sync_twice().await;
        assert!(little.locked.borrow().is_none() && little.logins.borrow()["wolf"] == "hunter2");

        // Without a window to show it in, a tab that is sent waits on the server.
        devices::refresh_now(&app).await.unwrap();
        let target = devices::others(&app).into_iter().find(|d| d.id == little.settings.borrow().sync_session).unwrap();
        devices::send(&app, &target.id, &[(FROM_FIRST.into(), "Sent From First".into())]).await.unwrap();
        testing::pause(4500).await;
        assert_eq!(sent_tabs_waiting().await.0, 1);
        account::sign_out(&little).await;
        little.arrived.replace(Some(vec![]));
        assert!(little.secrets.borrow().is_none() && !little.data.path().join("sync.db").exists());
        assert!(on_server_of_others().await == before, "signing out touched what it does not have");

        // The page, as such a version shows it: no passkey to sign in with, no switch for what it lacks.
        let window = adw::Window::builder().title("Settings").default_width(640).default_height(720).build();
        let toolbar = adw::ToolbarView::builder().content(&r3dbrowser_widgets::sync::page(&little, &window)).build();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        window.set_content(Some(&toolbar));
        window.present();
        testing::shot("little-signed-out").await;
        let form = dialogs::sign_in(&little, window.upcast_ref());
        testing::pause(300).await;
        assert!(texts(window.upcast_ref()).iter().any(|text| text == "Forgot password?"));
        assert!(!texts(window.upcast_ref()).iter().any(|text| text.contains("passkey")));
        testing::shot("little-sign-in").await;
        form.dialog.force_close();
        // Closing the window does not take the recovery key away before the user has it.
        let key = dialogs::show_recovery(&little, window.upcast_ref(), &Recovery([7; 32]));
        testing::pause(300).await;
        window.close();
        testing::pause(300).await;
        assert!(window.is_visible() && window.visible_dialog().as_ref() == Some(&key));
        key.force_close();
        account::sign_in(&little, EMAIL, "river stone nine owls").await.unwrap();
        little.sync_twice().await;
        testing::pause(600).await;
        let shown = texts(window.upcast_ref());
        for there in ["What Syncs", "Bookmarks", "Passwords", "Open tabs", "Change Password", "Sign Out"] {
            assert!(shown.iter().any(|text| text == there), "no {there} in {shown:?}");
        }
        for missing in ["Payment cards", "Addresses", "Passkeys", "Add a Passkey"] {
            assert!(!shown.iter().any(|text| text == missing), "{missing} is offered");
        }
        testing::shot("little-signed-in").await;
        window.close();
        let gone = window.downgrade();
        drop((toolbar, form, key, window));
        testing::pause(600).await;
        assert!(gone.upgrade().is_none(), "the closed settings are still there");
        account::sign_out(&little).await;
        mine(&before).await;
    });
    drop(server);
}

/// The texts of all labels under a widget.
fn texts(under: &gtk::Widget) -> Vec<String> {
    let mut texts = vec![];
    let mut widgets = vec![under.clone()];
    while let Some(widget) = widgets.pop() {
        widgets.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
        texts.extend(widget.downcast_ref::<gtk::Label>().filter(|l| l.is_mapped()).map(|l| l.label().to_string()));
    }
    texts
}
