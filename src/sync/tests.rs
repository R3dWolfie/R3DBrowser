//! Two browsers and a real server. Run with
//! `scripts/headless.sh 300 cargo test -- --ignored --exact sync::tests::two_devices --nocapture`
//! after building `server/`. The second browser is this same test program, started again with
//! its own profile and keyring: two browsers in one process would share a keyring.
use super::account::{self, Unlock};
use super::crypto::Recovery;
use super::{api::Api, keyring, other_devices, run, signed_in};
use crate::app::App;
use crate::passwords::{self, Entry, Login};
use crate::testing;
use crate::wallet::{self, Address, Card};
use gtk::glib;
use gtk::prelude::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

const EMAIL: &str = "wolf@example.com";
const SITE: &str = "https://shop.test";

/// The sync server, with emails written to a file. Stopped when dropped.
struct Server {
    process: Child,
    mail: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    fn start(dir: &Path) -> Self {
        use std::io::{BufRead, BufReader};
        let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("server");
        let program = server.join("target/debug/r3dsync");
        if !program.exists() {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            let built = Command::new(cargo).arg("build").current_dir(&server).env_remove("CARGO_TARGET_DIR").status().unwrap();
            assert!(built.success(), "could not build the sync server");
        }
        let mail = dir.join("mail.jsonl");
        let mut process = Command::new(program)
            .env("R3DSYNC_LISTEN", "127.0.0.1:0")
            .env("R3DSYNC_DATA", dir.join("server"))
            .env("R3DSYNC_MAIL_CAPTURE", &mail)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // It says where it listens; the rest of what it prints is drained so it never blocks.
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let address = lines.find_map(|line| line.ok()?.split_once("listening on ").map(|(_, address)| address.to_string())).expect("the server started");
        std::thread::spawn(move || lines.for_each(drop));
        // SAFETY: nothing else in this test reads or writes the environment at this point.
        unsafe { std::env::set_var("R3DBROWSER_SYNC_SERVER", format!("http://{address}")) };
        Self { process, mail }
    }

    /// The code in the newest email whose subject has `subject` in it.
    fn code(&self, subject: &str) -> String {
        let mails = std::fs::read_to_string(&self.mail).unwrap_or_default();
        let mut mails = mails.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
        let mail = mails.rfind(|m| m["to"] == EMAIL && m["subject"].as_str().unwrap().contains(subject)).expect("an email with a code");
        let text = mail["text"].as_str().unwrap();
        text.lines().find(|line| line.starts_with("    ")).unwrap().chars().filter(char::is_ascii_digit).collect()
    }
}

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

/// How many records the server holds for the account, and whether any of them can be read.
async fn on_server() -> (i64, bool) {
    let (api, token) = (Api::new(), keyring::load().await.unwrap().unwrap().token);
    let account = api.get("/v1/account", Some(&token)).await.unwrap();
    let mut readable = false;
    for name in ["bookmarks", "logins", "history", "cards", "addresses", "tabs"] {
        let records = api.get(&format!("/v1/sync/{name}"), Some(&token)).await.unwrap();
        let text = records.to_string() + &String::from_utf8_lossy(&super::crypto::un64(records["records"][0]["payload"].as_str().unwrap_or_default()).unwrap());
        readable |= ["shop.test", "first.test", "wolf", "hunter", "4111", "Wolf Street", "passkey-private-key"].iter().any(|secret| text.contains(secret));
    }
    (account["records"].as_i64().unwrap(), readable)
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
        account::sign_up_start(EMAIL).await.unwrap();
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

        // No passkey for the account yet: the browser says so, and nobody is signed in by it.
        let window: gtk::Window = app.front().window.clone().upcast();
        let none = futures_util::join!(account::sign_in_with_passkey(&app, &window), answer(&app, "No passkey for sync.r3dwolfie.com", "cancel")).0;
        assert_eq!(account::explain(&none.unwrap_err()), "No passkey was used.");
        // Adding one takes the password, then the browser asks before it saves the passkey.
        let wrong = account::add_passkey(&window, "not the password").await.unwrap_err();
        assert_eq!(account::explain(&wrong), "Wrong password.");
        let unsaved = futures_util::join!(account::add_passkey(&window, "moon howl seven pines"), answer(&app, "Save a passkey for sync.r3dwolfie.com?", "cancel")).0;
        assert_eq!(account::explain(&unsaved.unwrap_err()), "No passkey was made.");
        assert!(account::account_passkeys().await.unwrap().is_empty());
        let added = futures_util::join!(account::add_passkey(&window, "moon howl seven pines"), answer(&app, "Save a passkey for sync.r3dwolfie.com?", "yes")).0;
        added.unwrap();
        assert_eq!(account::account_passkeys().await.unwrap().len(), 1);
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
        let devices = account::devices().await.unwrap();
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
        assert_eq!(account::recovery_key("moon howl seven pines").await.unwrap(), recovery);
        assert!(account::recovery_key("not the password").await.is_err());
        // Everything is still here and on the server after signing in afresh.
        assert_eq!(password("wolf").await.as_deref(), Some("changed-on-first"));
        assert_eq!(bookmarks(&app), [("https://second.test/".into(), "Second".into())]);

        // A forgotten password, with the recovery key: the data stays on the server.
        let (records, _) = on_server().await;
        account::reset_start(EMAIL).await.unwrap();
        assert!(account::reset_check(EMAIL, "00000000").await.is_err());
        let ticket = account::reset_check(EMAIL, &server.code("reset code")).await.unwrap();
        assert!(ticket.opens_with(&recovery) && !ticket.opens_with(&Recovery::new()));
        assert_eq!(account::reset_finish(&app, ticket, "river stone nine owls", Some(&recovery)).await.unwrap(), None);
        sync(&app).await;
        assert_eq!(on_server().await.0, records);
        assert_eq!(keyring::load().await.unwrap().unwrap().sync_key, sync_key, "the sync key is the same one");
        // The second device was signed out, signs in with the new password, and has it all.
        second_device(dir.path(), "after-reset", "river stone nine owls");

        // Without the recovery key: the server starts empty, and this device fills it again.
        account::reset_start(EMAIL).await.unwrap();
        let ticket = account::reset_check(EMAIL, &server.code("reset code")).await.unwrap();
        let fresh = account::reset_finish(&app, ticket, "amber fox eleven lakes", None).await.unwrap().expect("a new recovery key");
        assert_ne!(fresh, recovery);
        sync(&app).await;
        assert_ne!(keyring::load().await.unwrap().unwrap().sync_key, sync_key, "what the old key sealed is gone, and so is the key");
        let (again, readable) = on_server().await;
        assert!(again >= 5 && !readable, "{again} records after uploading again");
        assert_eq!(account::recovery_key("amber fox eleven lakes").await.unwrap(), fresh);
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
            let form = super::dialogs::create_account(app, &window);
            shot(format!("create-account-{look}")).await;
            form.dialog.force_close();
            let form = super::dialogs::sign_in(app, &window);
            shot(format!("sign-in-{look}")).await;
            form.dialog.force_close();
            let form = super::dialogs::reset(app, &window, "you@example.com".into());
            shot(format!("reset-{look}")).await;
            form.dialog.force_close();
            let dialog = super::dialogs::show_recovery(&window, &Recovery([7; 32]));
            shot(format!("recovery-key-{look}")).await;
            dialog.force_close();
            let form = super::dialogs::unlock(app, &window);
            shot(format!("unlock-{look}")).await;
            form.dialog.force_close();
        } else {
            let form = super::dialogs::add_passkey(app, &window);
            shot(format!("add-passkey-{look}")).await;
            form.dialog.force_close();
            let form = super::dialogs::delete_account(app, &window);
            shot(format!("delete-account-{look}")).await;
            form.dialog.force_close();
        }
        prefs.window.close();
        testing::pause(200).await;
    }
    app.change(|s| s.scheme = Scheme::Dark);
}
