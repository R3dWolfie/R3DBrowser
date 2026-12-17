//! Adding extensions from the pages of addons.mozilla.org and the Chrome Web Store, and keeping
//! them up to date.
//!
//! A page only gets to ask. What is installed follows from the address the tab shows, comes from
//! the store itself, has to match the digest the store publishes, and is put to the user in a
//! window of the browser's own.
use super::*;
use crate::extensions_page::{self, Choices};
use crate::update::fetch;
use gtk::glib::clone;
use package::{ARCHIVE, Source};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

const WORLD: &str = "r3dstore";
const MAX_ANSWER: usize = 16 << 20;
const DAY: Duration = Duration::from_secs(24 * 3600);

/// An extension's page in one of the stores.
#[derive(Clone, PartialEq, Debug)]
pub enum Place {
    /// The name in the address, as Mozilla's API takes it.
    Mozilla(String),
    /// The 32 letters that identify it.
    Chrome(String),
}

/// Where an installed extension came from. Kept next to its storage, out of the package's reach.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct Origin {
    /// Mozilla's ID and the name in the address. Empty if it came from the Chrome Web Store.
    pub guid: String,
    pub slug: String,
    pub chrome: String,
    /// The version the user did not want, because it asks for more.
    pub declined: String,
}

impl Origin {
    fn is_at(&self, place: &Place) -> bool {
        match place {
            Place::Mozilla(name) => !self.guid.is_empty() && (self.slug == *name || self.guid == *name),
            Place::Chrome(id) => self.chrome == *id,
        }
    }

    pub fn store(&self) -> &'static str {
        if self.guid.is_empty() { "the Chrome Web Store" } else { "addons.mozilla.org" }
    }
}

/// A version a store offers.
#[derive(Debug, PartialEq)]
struct Release {
    origin: Origin,
    version: String,
    url: String,
    sha256: String,
}

#[cfg(test)]
thread_local! {
    /// Stands in for addons.mozilla.org in tests.
    pub(super) static TEST_STORE: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn mozilla() -> String {
    #[cfg(test)]
    if let Some(base) = TEST_STORE.with_borrow(Clone::clone) {
        return base;
    }
    "https://addons.mozilla.org".into()
}

/// The extension whose store page is at `uri`.
pub fn place(uri: &str) -> Option<Place> {
    let url = Url::parse(uri.trim()).ok()?;
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let origin = url.origin().ascii_serialization();
    if origin == mozilla() {
        let name = match parts.as_slice() {
            ["firefox" | "android", "addon", name, ..] | [_, "firefox" | "android", "addon", name, ..] => name,
            _ => return None,
        };
        // Names may have letters of any alphabet, but nothing that leads elsewhere in the API.
        let plain = glib::Uri::unescape_string(name, None::<&str>)?;
        let fits = plain.chars().all(|c| c.is_alphanumeric() || "-_.~+@{}".contains(c)) && !plain.trim_matches('.').is_empty();
        return fits.then(|| Place::Mozilla(name.to_string()));
    }
    if origin == "https://chromewebstore.google.com" && parts.first() == Some(&"detail") {
        let id = parts.get(1..)?.iter().find(|p| p.len() == 32 && p.bytes().all(|b| (b'a'..=b'p').contains(&b)))?;
        return Some(Place::Chrome(id.to_string()));
    }
    None
}

// ---- Asking the stores ----

fn session() -> soup::Session {
    soup::Session::builder().timeout(45).build()
}

async fn api(path: &str) -> Result<Value> {
    let answer = fetch(&session(), &format!("{}/api/v5/addons/{path}", mozilla()), MAX_ANSWER).await;
    Ok(serde_json::from_slice(&answer.context("Mozilla's store gave no answer")?)?)
}

/// One version of an add-on, from what Mozilla's API says about both.
fn release(addon: &Value, version: &Value) -> Result<Release> {
    ensure!(addon["type"] == "extension", "Only extensions work in R3DBrowser, not themes or dictionaries");
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let file = &version["file"];
    let url = text(&file["url"]);
    let sha256 = text(&file["hash"]).strip_prefix("sha256:").unwrap_or_default().to_string();
    let origin = Origin { guid: text(&addon["guid"]), slug: text(&addon["slug"]), ..Default::default() };
    ensure!(
        url.starts_with(&format!("{}/firefox/downloads/file/", mozilla())) && sha256.len() == 64 && !origin.guid.is_empty(),
        "Mozilla's store does not offer this extension for download"
    );
    Ok(Release { origin, version: text(&version["version"]), url, sha256 })
}

async fn at_mozilla(name: &str) -> Result<Release> {
    let addon = api(&format!("addon/{name}/")).await?;
    release(&addon, &addon["current_version"])
}

/// What the Chrome Web Store answers to a browser looking for a new version.
fn chrome_release(id: &str, answer: &str) -> Result<Release> {
    let check = Regex::new(r"<updatecheck\b[^>]*>").unwrap().find(answer).map_or("", |m| m.as_str());
    let field = |name: &str| {
        let found = Regex::new(&format!(r#"\b{name}="([^"]*)""#)).unwrap().captures(check);
        found.map(|c| c[1].replace("&amp;", "&")).unwrap_or_default()
    };
    let (url, sha256) = (field("codebase"), field("hash_sha256"));
    let google = Url::parse(&url).is_ok_and(|u| {
        u.scheme() == "https" && u.host_str().is_some_and(|h| h.ends_with(".googleusercontent.com") || h.ends_with(".google.com"))
    });
    ensure!(google && sha256.len() == 64, "The Chrome Web Store does not offer this extension for download");
    let origin = Origin { chrome: id.into(), ..Default::default() };
    Ok(Release { origin, version: field("version"), url, sha256 })
}

/// Mozilla's ID of the same extension, if Mozilla's own list for people who switch browsers has it.
async fn twin(id: &str) -> Option<String> {
    thread_local!(static KNOWN: RefCell<HashMap<String, String>> = RefCell::default());
    if KNOWN.with_borrow(HashMap::is_empty) {
        for page in 1..=20 {
            let answer = api(&format!("browser-mappings/?browser=chrome&page_size=50&page={page}")).await.ok()?;
            for pair in answer["results"].as_array().into_iter().flatten() {
                if let (Some(chrome), Some(guid)) = (pair["extension_id"].as_str(), pair["addon_guid"].as_str()) {
                    KNOWN.with_borrow_mut(|known| known.insert(chrome.into(), guid.into()));
                }
            }
            if answer["next"].is_null() {
                break;
            }
        }
    }
    KNOWN.with_borrow(|known| known.get(id).cloned())
}

async fn at_chrome(id: &str) -> Result<Release> {
    // The highest version number, or extensions made for a newer Chrome are withheld.
    let url = format!(
        "https://clients2.google.com/service/update2/crx?response=updatecheck&prodversion=9999.0.0.0&acceptformat=crx3&x=id%3D{id}%26uc"
    );
    let answer = fetch(&session(), &url, MAX_ANSWER).await.context("The Chrome Web Store gave no answer")?;
    chrome_release(id, &String::from_utf8_lossy(&answer))
}

async fn find(place: &Place) -> Result<Release> {
    match place {
        Place::Mozilla(name) => at_mozilla(name).await,
        Place::Chrome(id) => {
            // The one made for Firefox fits better: it expects the interface R3DBrowser offers.
            if let Some(guid) = twin(id).await
                && let Ok(mut found) = at_mozilla(&guid).await
            {
                found.origin.chrome = id.clone();
                return Ok(found);
            }
            at_chrome(id).await
        }
    }
}

/// The version of an add-on whose package is the file with this number.
async fn find_file(name: &str, number: &str) -> Result<Release> {
    let addon = api(&format!("addon/{name}/")).await?;
    let is = |version: &Value| version["file"]["id"].as_u64().is_some_and(|id| id.to_string() == number);
    if is(&addon["current_version"]) {
        return release(&addon, &addon["current_version"]);
    }
    for page in 1..=10 {
        let list = api(&format!("addon/{name}/versions/?page_size=50&page={page}")).await?;
        if let Some(version) = list["results"].as_array().into_iter().flatten().find(|v| is(v)) {
            return release(&addon, version);
        }
        if list["next"].is_null() {
            break;
        }
    }
    bail!("Mozilla's store does not know this file")
}

/// Downloads a release and unpacks it, ready to be installed.
async fn get(app: &App, release: &Release) -> Result<Staged> {
    let bytes = fetch(&session(), &release.url, ARCHIVE as usize).await.context("The download failed")?;
    let (data, sha256) = (app.data_dir.clone(), release.sha256.clone());
    let staged = gio::spawn_blocking(move || {
        let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        ensure!(digest.eq_ignore_ascii_case(&sha256), "The download is not the file the store announced");
        Staged::prepare(&data, Source::Download(bytes))
    })
    .await
    .map_err(|_| anyhow::anyhow!("Cannot open extension"))??;
    let p = &staged.package;
    let declared = [&p.manifest["browser_specific_settings"]["gecko"]["id"], &p.manifest["applications"]["gecko"]["id"]];
    let origin = &release.origin;
    let same = if origin.guid.is_empty() {
        p.chrome_id().is_none_or(|id| id == origin.chrome)
    } else {
        declared.iter().filter_map(|id| id.as_str()).all(|id| id == origin.guid)
    };
    ensure!(same, "The download is another extension");
    Ok(staged)
}

// ---- Adding and removing ----

/// Gets an extension and puts it to the user. Returns whether it was added.
pub async fn add(app: &Rc<App>, parent: &gtk::Widget, place: &Place) -> Result<bool> {
    install_release(app, parent, find(place).await?).await
}

async fn install_release(app: &Rc<App>, parent: &gtk::Widget, release: Release) -> Result<bool> {
    let staged = get(app, &release).await?;
    extensions_page::offer(app, parent, staged, Some(release.origin)).await
}

fn origin_path(app: &App, id: &str) -> std::path::PathBuf {
    api::storage_path(app, id).with_extension("store")
}

pub(super) async fn load_origins(app: &App) {
    let paths: Vec<_> = app.extensions.installed.borrow().keys().map(|id| (id.clone(), origin_path(app, id))).collect();
    let found = gio::spawn_blocking(move || {
        paths.into_iter().filter_map(|(id, path)| Some((id, serde_json::from_slice(&std::fs::read(path).ok()?).ok()?))).collect()
    });
    app.extensions.origins.replace(found.await.unwrap_or_default());
}

/// Notes where an extension came from; `None` for one from a file, which no store keeps current.
pub async fn set_origin(app: &App, id: &str, origin: Option<Origin>) {
    let path = origin_path(app, id);
    match origin {
        Some(origin) => {
            let _ = dynamic::save(path, json!(origin)).await;
            app.extensions.origins.borrow_mut().insert(id.into(), origin);
        }
        None => {
            let _ = gio::spawn_blocking(move || std::fs::remove_file(path)).await;
            app.extensions.origins.borrow_mut().remove(id);
        }
    }
}

fn installed_from(app: &App, place: &Place) -> Option<Rc<Package>> {
    let origins = app.extensions.origins.borrow();
    let id = origins.iter().find(|(_, origin)| origin.is_at(place))?.0;
    app.extensions.installed.borrow().get(id).cloned()
}

async fn report(parent: &gtk::Widget, result: Result<bool>) {
    if let Err(e) = result {
        let dialog = adw::AlertDialog::builder().heading("Could Not Add Extension").body(format!("{e:#}")).build();
        dialog.add_response("ok", "OK");
        dialog.choose_future(Some(parent)).await;
    }
}

// ---- The store pages ----

/// Gives a tab the script that shows the button, which runs on the stores' pages only.
pub(super) fn attach(browser: &Browser, tab: &Tab, view: &WebView) {
    let Some(manager) = view.user_content_manager() else { return };
    let host = Url::parse(&mozilla()).ok().and_then(|u| Some(format!("{}://{}/*", u.scheme(), u.host_str()?)));
    let allow = [host.unwrap_or_default(), "https://chromewebstore.google.com/*".into()];
    let allow: Vec<_> = allow.iter().map(String::as_str).collect();
    manager.add_script(&UserScript::for_world(include_str!("store.js"), Frames::TopFrame, Time::Start, WORLD, &allow, &[]));
    if !manager.register_script_message_handler_with_reply(WORLD, Some(WORLD)) {
        return;
    }
    let (app, id, source) = (Rc::downgrade(&browser.app), tab.id, view.downgrade());
    manager.connect_script_message_with_reply_received(Some(WORLD), move |_, value, reply| {
        let (asked, reply) = (value.to_str().to_string(), reply.clone());
        let (Some(app), Some(view), Some(context)) = (app.upgrade(), source.upgrade(), value.context()) else {
            reply.return_error_message("Closed");
            return true;
        };
        // The address of the document shown, not of one on its way.
        let here = (here(&app, id, &view), view.uri().and_then(|uri| place(&uri)));
        let (Some(parent), Some(place)) = here else {
            reply.return_error_message("Not an extension's page");
            return true;
        };
        glib::spawn_future_local(async move {
            if asked != "state" && !app.extensions.asking.replace(true) {
                match asked.as_str() {
                    "add" => report(&parent, add(&app, &parent, &place).await).await,
                    "remove" => {
                        if let Some(p) = installed_from(&app, &place) {
                            extensions_page::ask_remove(&app, &parent, &p).await;
                        }
                    }
                    _ => {}
                }
                app.extensions.asking.set(false);
            }
            let state = json!({"installed": installed_from(&app, &place).is_some()});
            reply.return_value(&webkit6::javascriptcore::Value::from_json(&context, &state.to_string()));
        });
        true
    });
}

/// The window to ask in, if `view` is what the tab shows.
fn here(app: &App, id: u32, view: &WebView) -> Option<gtk::Widget> {
    let windows = app.windows.borrow().clone();
    windows.iter().find_map(|window| {
        let tabs = window.tabs.borrow();
        let tab = tabs.iter().find(|t| t.id == id)?;
        let shows = !tab.controlled() && !tab.provisional.get() && tab.view.borrow().as_ref() == Some(view);
        shows.then(|| window.window.clone().upcast())
    })
}

/// A click on a package itself, on an add-on's page. Returns whether it is dealt with here.
pub(super) fn clicked(browser: &Rc<Browser>, tab: &Tab, uri: &str) -> bool {
    let Some(Place::Mozilla(name)) = place(&tab.uri()).filter(|_| !tab.controlled() && !tab.provisional.get()) else { return false };
    let Some(rest) = uri.strip_prefix(&format!("{}/firefox/downloads/", mozilla())) else { return false };
    let parts: Vec<_> = rest.split(['?', '#']).next().unwrap_or_default().split('/').collect();
    let number = match parts.as_slice() {
        ["file", number, ..] if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => Some(number.to_string()),
        ["latest", ..] => None,
        _ => return false,
    };
    let (app, parent) = (browser.app.clone(), browser.window.clone().upcast::<gtk::Widget>());
    if app.extensions.asking.replace(true) {
        return true;
    }
    glib::spawn_future_local(async move {
        let found = match number {
            Some(number) => find_file(&name, &number).await,
            None => at_mozilla(&name).await,
        };
        let result = match found {
            Ok(release) => install_release(&app, &parent, release).await,
            Err(e) => Err(e),
        };
        report(&parent, result).await;
        app.extensions.asking.set(false);
    });
    true
}

// ---- Updates ----

/// Whether version `new` comes after `old`: compared number by number, as Firefox and Chrome do.
fn newer(new: &str, old: &str) -> bool {
    let numbers = |v: &str| -> Vec<u64> {
        let digits = |part: &str| part.bytes().take_while(u8::is_ascii_digit).map(char::from).collect::<String>();
        let mut all: Vec<u64> = v.split('.').map(|part| digits(part).parse().unwrap_or(0)).collect();
        while all.last() == Some(&0) {
            all.pop();
        }
        all
    };
    numbers(new) > numbers(old)
}

/// Looks for new versions once a day while the browser runs.
pub(super) fn keep_current(app: &Rc<App>) {
    let app = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        glib::timeout_future_seconds(60).await; // Let the tabs of the last session load first.
        loop {
            let Some(app) = app.upgrade() else { return };
            let stamp = app.data_dir.join("extensions-checked");
            let age = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok().map(|t| t.elapsed().unwrap_or_default());
            let any = !app.extensions.origins.borrow().is_empty();
            if any && app.settings.borrow().auto_update && age.is_none_or(|age| age >= DAY) {
                let _ = std::fs::write(&stamp, "");
                // Failing is silent, as for the browser's own updates: there is another day.
                if let Err(e) = update(&app, &app.front().window.clone().upcast()).await {
                    eprintln!("R3DBrowser: looking for new versions of extensions failed: {e:#}");
                }
            }
            drop(app);
            glib::timeout_future_seconds(3600).await;
        }
    });
}

/// Installs new versions of extensions from the stores. One that wants more access than the old
/// one is put to the user first, once.
pub(super) async fn update(app: &Rc<App>, parent: &gtk::Widget) -> Result<()> {
    let origins = app.extensions.origins.borrow().clone();
    let guids: Vec<_> = origins.values().map(|o| o.guid.as_str()).filter(|g| !g.is_empty()).collect();
    let mut offered: Vec<Release> = Vec::new();
    for some in guids.chunks(40) {
        let names: Vec<_> = some.iter().map(|g| glib::Uri::escape_string(g, None::<&str>, false).to_string()).collect();
        let answer = api(&format!("search/?page_size=50&guid={}", names.join(","))).await?;
        let found = answer["results"].as_array().into_iter().flatten();
        offered.extend(found.filter_map(|addon| release(addon, &addon["current_version"]).ok()));
    }
    for origin in origins.values().filter(|o| o.guid.is_empty()) {
        offered.extend(at_chrome(&origin.chrome).await.ok());
    }
    for (id, origin) in origins {
        let Some(old) = app.extensions.installed.borrow().get(&id).cloned() else { continue };
        let same = |r: &&Release| r.origin.guid == origin.guid && (!origin.guid.is_empty() || r.origin.chrome == origin.chrome);
        let Some(new) = offered.iter().find(same) else { continue };
        if !newer(&new.version, old.manifest["version"].as_str().unwrap_or_default()) || new.version == origin.declined {
            continue;
        }
        // One that fails must not keep the others from being updated.
        let Ok(staged) = get(app, new).await else { continue };
        if staged.package.id != id {
            continue;
        }
        let mut origin = Origin { slug: new.origin.slug.clone(), declined: String::new(), ..origin };
        let more = extensions_page::grown(&old, &staged.package);
        if !more.is_empty() && !extensions_page::ask_more(parent, &staged.package, &more).await {
            origin.declined = new.version.clone();
            gio::spawn_blocking(move || drop(staged)).await.ok();
        } else if install(app, staged).await.is_err() {
            continue;
        }
        set_origin(app, &id, Some(origin)).await;
    }
    Ok(())
}

/// Puts an extension that was just added to work: the choices made with it, and the pages that
/// are already open.
pub async fn settle(app: &Rc<App>, id: &str, origin: Option<Origin>, choices: Choices) {
    set_origin(app, id, origin).await;
    let Some(package) = app.extensions.installed.borrow().get(id).cloned() else { return };
    app.change(|s| {
        if let Some(engine) = search::provider(&package) {
            search::add(s, id, engine, choices.search);
        }
        if choices.new_tab {
            s.new_tab_extension = Some(id.into());
        }
        if choices.private {
            s.private_extensions.insert(id.into());
        } else {
            s.private_extensions.remove(id);
        }
    });
    reach(app, id);
}

/// Scripts only start with a page. Open pages the extension is for are loaded again, except where
/// that would lose something; there they run late.
pub fn reach(app: &Rc<App>, id: &str) {
    let Some(rt) = app.extensions.active.borrow().get(id).cloned() else { return };
    for window in normal(app) {
        let tabs = window.tabs.borrow().clone();
        for tab in tabs {
            let Some(view) = tab.view.borrow().clone().filter(|_| !tab.controlled() && tab.extension.borrow().is_none()) else { continue };
            let uri = view.uri().unwrap_or_default().to_string();
            let is_for = |s: &&package::Scripts| {
                let any = |list: &[String]| list.iter().any(|p| package::matches(p, &uri, true));
                any(&s.allow) && !any(&s.deny)
            };
            let scripts: Vec<_> = rt.scripts.iter().filter(is_for).collect();
            if scripts.is_empty() {
                continue;
            }
            let off = webkit6::MediaCaptureState::None;
            let busy = tab.edited.get()
                || view.is_playing_audio()
                || view.camera_capture_state() != off
                || view.microphone_capture_state() != off;
            if !busy {
                view.reload();
                continue;
            }
            let shim = rt.shim(false, false);
            let late = scripts.iter().filter(|s| s.globs.is_none() && !s.js.is_empty());
            let code: Vec<_> = late.map(|s| (s.main, s.js.join("\n;\n"))).collect();
            glib::spawn_future_local(clone!(
                #[strong]
                rt,
                async move {
                    if code.iter().any(|(main, _)| !main) {
                        let _ = view.evaluate_javascript_future(&shim, Some(&rt.world), None).await;
                    }
                    for (main, source) in code {
                        let _ = view.evaluate_javascript_future(&source, (!main).then_some(rt.world.as_str()), None).await;
                    }
                }
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, js, page, pause, until};
    use std::io::Write;

    #[test]
    fn store_pages_are_recognised_by_their_address() {
        let mozilla = |name: &str| Some(Place::Mozilla(name.into()));
        for (uri, expected) in [
            ("https://addons.mozilla.org/en-US/firefox/addon/page-probe/?utm=x#top", mozilla("page-probe")),
            ("https://addons.mozilla.org/firefox/addon/page-probe", mozilla("page-probe")),
            ("https://addons.mozilla.org/de/android/addon/page-probe/versions/", mozilla("page-probe")),
            ("https://addons.mozilla.org/en-US/firefox/addon/%C3%BCber/", mozilla("%C3%BCber")),
            ("https://addons.mozilla.org/en-US/firefox/addon/a%2Fb/", None),
            ("https://addons.mozilla.org/en-US/firefox/addon/a%3Fb/", None),
            ("https://addons.mozilla.org/en-US/firefox/addon/../user/1/", None),
            ("https://addons.mozilla.org/en-US/firefox/search/?q=x", None),
            ("http://addons.mozilla.org/firefox/addon/x", None),
            ("https://addons.mozilla.org.evil.test/firefox/addon/x", None),
            ("https://evil.test/https://addons.mozilla.org/firefox/addon/x", None),
            ("https://addons.mozilla.org:8443/firefox/addon/x", None),
        ] {
            assert_eq!(place(uri), expected, "{uri}");
        }
        let id = "eimadpbcbfnmbkopoojfekhnkhdbieeh";
        for uri in ["detail/dark-reader/ID", "detail/ID", "detail/dark-reader/ID/reviews?hl=de"] {
            let uri = format!("https://chromewebstore.google.com/{}", uri.replace("ID", id));
            assert_eq!(place(&uri), Some(Place::Chrome(id.into())), "{uri}");
        }
        for uri in ["https://chromewebstore.google.com/category/extensions", "https://chromewebstore.google.com/detail/dark-reader/ID", "https://chromewebstore.google.com.evil.test/detail/eimadpbcbfnmbkopoojfekhnkhdbieeh"] {
            assert_eq!(place(uri), None, "{uri}");
        }
    }

    #[test]
    fn only_files_of_the_store_with_a_digest_are_used() {
        let digest = "ab".repeat(32);
        let addon = |kind: &str, url: &str, hash: &str| {
            let version = json!({"version": "1.2", "file": {"url": url, "hash": hash}});
            release(&json!({"type": kind, "guid": "a@b", "slug": "probe"}), &version)
        };
        let url = "https://addons.mozilla.org/firefox/downloads/file/7/probe-1.2.xpi";
        let found = addon("extension", url, &format!("sha256:{digest}")).unwrap();
        assert_eq!((found.version.as_str(), found.sha256.as_str(), found.origin.guid.as_str()), ("1.2", digest.as_str(), "a@b"));
        assert!(addon("statictheme", url, &format!("sha256:{digest}")).unwrap_err().to_string().contains("themes"));
        assert!(addon("extension", url, "sha256:").is_err());
        assert!(addon("extension", url, &format!("md5:{digest}")).is_err());
        assert!(addon("extension", "https://evil.test/firefox/downloads/file/7/x.xpi", &format!("sha256:{digest}")).is_err());

        let answer = |url: &str, hash: &str| format!(r#"<gupdate version="9"><app status="ok"><updatecheck codebase="{url}" hash_sha256="{hash}" status="ok" version="4.9.135"/></app></gupdate>"#);
        let found = chrome_release("abc", &answer("https://clients2.googleusercontent.com/crx/a.crx?a=1&amp;b=2", &digest)).unwrap();
        assert_eq!((found.version.as_str(), found.url.as_str()), ("4.9.135", "https://clients2.googleusercontent.com/crx/a.crx?a=1&b=2"));
        assert!(chrome_release("abc", &answer("https://evil.test/a.crx", &digest)).is_err());
        assert!(chrome_release("abc", &answer("http://clients2.googleusercontent.com/a.crx", &digest)).is_err());
        assert!(chrome_release("abc", &answer("https://clients2.googleusercontent.com/a.crx", "")).is_err());
        assert!(chrome_release("abc", r#"<app status="error-unknownApplication"/>"#).is_err());
    }

    #[test]
    fn versions_are_compared_by_number() {
        for (new, old) in [("1.10", "1.9"), ("2", "1.9.9"), ("1.0.1", "1.0"), ("4.9.137", "4.9.135.2"), ("2026.1", "5")] {
            assert!(newer(new, old) && !newer(old, new), "{new} {old}");
        }
        assert!(!newer("1.0", "1") && !newer("1", "1.0.0"));
    }

    fn package(version: &str, extra: Value) -> Vec<u8> {
        let mut manifest = json!({
            "manifest_version": 2, "name": "Page Probe", "version": version,
            "applications": {"gecko": {"id": "probe@example.org"}},
            "permissions": ["storage", "declarativeNetRequest", "http://127.0.0.1/*"],
            "content_scripts": [{"matches": ["http://127.0.0.1/covered*"], "js": ["mark.js"]}],
        });
        manifest.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::<u8>::new()));
        for (name, body) in [("manifest.json", manifest.to_string()), ("mark.js", "document.documentElement.dataset.probe = browser.runtime.getManifest().version".into()), ("tab.html", "<title>Probe tab</title>".into())] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn digest(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The text of every label and switch in the dialog that is open, once there is one.
    async fn dialog(browser: &Rc<Browser>) -> (adw::AlertDialog, String, Vec<adw::SwitchRow>) {
        until("the dialog", || browser.window.visible_dialog().is_some()).await;
        pause(300).await;
        let dialog = browser.window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
        let (mut text, mut rows) = (format!("{}\n{}\n", dialog.heading().unwrap(), dialog.body()), vec![]);
        let mut stack: Vec<gtk::Widget> = dialog.extra_child().into_iter().collect();
        while let Some(widget) = stack.pop() {
            if let Some(label) = widget.downcast_ref::<gtk::Label>() {
                text += &format!("{}\n", label.label());
            }
            if let Some(row) = widget.downcast_ref::<adw::SwitchRow>() {
                rows.push(row.clone());
            }
            stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
        }
        rows.sort_by_key(|row| row.title().to_string());
        (dialog, text, rows)
    }

    fn answer(dialog: &adw::AlertDialog, response: &str) {
        dialog.set_close_response(response);
        dialog.close();
    }

    const BUTTONS: &str = "[...document.querySelectorAll('.Addon-install button')].map(b => b.textContent).join()";

    async fn shows(view: &WebView, buttons: &str) {
        for _ in 0..200 {
            if js(view, BUTTONS).await == buttons {
                return;
            }
            pause(50).await;
        }
        panic!("the page shows {:?}, not {buttons:?}", js(view, BUTTONS).await);
    }

    /// What the script does when the user clicks the button.
    async fn press(view: &WebView, what: &str) {
        let code = format!("webkit.messageHandlers.r3dstore.postMessage('{what}').then(() => dispatchEvent(new Event('focus'))); true");
        view.evaluate_javascript_future(&code, Some(WORLD), None).await.unwrap();
    }

    #[gtk::test]
    #[ignore]
    fn one_click_on_a_store_page_adds_an_extension() {
        let offered = Rc::new(RefCell::new((package("1.0", json!({
            "chrome_url_overrides": {"newtab": "tab.html"},
            "chrome_settings_overrides": {"search_provider": {"name": "Probe", "search_url": "https://probe.test/?q={searchTerms}", "is_default": true}},
        })), "1.0".to_string(), String::new())));
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = testing::serve({
            let offered = offered.clone();
            move |path, message| {
                let (bytes, version, wrong) = &*offered.borrow();
                let addon = || {
                    let hash = if wrong.is_empty() { digest(bytes) } else { wrong.clone() };
                    json!({"type": "extension", "guid": "probe@example.org", "slug": "page-probe", "current_version": {
                        "version": version, "file": {"id": 7, "hash": format!("sha256:{hash}"),
                        "url": format!("{}/firefox/downloads/file/7/page_probe.xpi", mozilla())}}})
                };
                let json = |value: Value| message.set_response(Some("application/json"), soup::MemoryUse::Copy, value.to_string().as_bytes());
                match path {
                    "/api/v5/addons/addon/page-probe/" => json(addon()),
                    "/api/v5/addons/search/" => json(json!({"results": [addon()]})),
                    "/firefox/downloads/file/7/page_probe.xpi" => message.set_response(Some("application/x-xpinstall"), soup::MemoryUse::Copy, bytes),
                    "/en-US/firefox/addon/page-probe/" => page(message, r#"<!doctype html><title>Page Probe</title>
                        <div class="Addon Addon-extension"><div class="Addon-install"><div class="InstallButtonWrapper">
                        <div class="GetFirefoxButton"><a class="Button Button--action" href="https://www.firefox.com/">Download Firefox and get the extension</a></div>
                        <div class="InstallButtonWrapper-download"><a id="file" href="/firefox/downloads/file/7/page_probe.xpi">Download file</a></div></div>
                        <div class="QRCard">Scan</div></div></div>
                        <script>
                            // A page that wants to install something without being asked to.
                            setInterval(() => document.querySelectorAll('.Addon-install button').forEach(b => {
                                b.click(); b.dispatchEvent(new MouseEvent('click', {bubbles: true}));
                            }), 100);
                            document.documentElement.dataset.handlers = typeof window.webkit?.messageHandlers?.r3dstore;
                        </script>"#),
                    _ => page(message, "<!doctype html><title>Plain</title><input id=typed>"),
                }
            }
        });
        TEST_STORE.set(Some(base.clone()));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let before = app.settings.borrow().search.clone();
            let downloads = || requests.borrow().iter().filter(|r| r.ends_with(".xpi")).count();
            let open = async |path: &str| {
                browser.open(&format!("{base}{path}"), true);
                let view = browser.current_view().unwrap();
                until(path, || !view.is_loading() && view.title().is_some()).await;
                (browser.current().unwrap(), view)
            };
            let probed = async |view: &WebView, version: &str| {
                for _ in 0..100 {
                    if js(view, "document.documentElement.dataset.probe").await == version {
                        return;
                    }
                    pause(50).await;
                }
                panic!("the extension does not run in a page that was open");
            };
            // Two pages the extension is for. One holds something typed, and must keep it.
            let (_, plain) = open("/covered/plain").await;
            let (typed, kept) = open("/covered/typed").await;
            js(&kept, "document.getElementById('typed').value = 'mine'; 1").await;
            typed.edited.set(true);

            let (_, view) = open("/en-US/firefox/addon/page-probe/").await;
            shows(&view, "Add to R3DBrowser").await;
            assert_eq!(js(&view, "['.InstallButtonWrapper', '.QRCard'].map(s => document.querySelector(s).checkVisibility()).join()").await, "false,false");
            assert_eq!(js(&view, "document.documentElement.dataset.handlers").await, "undefined");
            pause(500).await;
            assert!(browser.window.visible_dialog().is_none() && downloads() == 0, "the page clicked its own button");

            // One click, one question, and everything it would change is in it.
            press(&view, "add").await;
            let (question, text, rows) = dialog(&browser).await;
            super::super::tests::screenshot("offer").await;
            assert!(text.contains("Add Page Probe?") && text.contains("Version 1.0 from addons.mozilla.org"), "{text}");
            assert!(text.contains("Read and change pages on 127.0.0.1") && text.contains("Save data on this device"), "{text}");
            let titles: Vec<_> = rows.iter().map(|r| (r.title().to_string(), r.is_active())).collect();
            assert_eq!(titles, [("Also in private windows".into(), false), ("Search with Probe".into(), true), ("Show it in new tabs".into(), true)]);
            answer(&question, "cancel");
            shows(&view, "Add to R3DBrowser").await;
            assert!(app.extensions.installed.borrow().is_empty() && app.settings.borrow().search == before);
            let staged = || std::fs::read_dir(data.path().join("extensions")).unwrap().count();
            until("the declined package to be deleted", || staged() == 0).await;

            press(&view, "add").await;
            answer(&dialog(&browser).await.0, "install");
            shows(&view, "Added to R3DBrowser,Remove").await;
            let id = app.extensions.installed.borrow().keys().next().unwrap().clone();
            assert_eq!(app.settings.borrow().search, "https://probe.test/?q=%s");
            assert_eq!(app.settings.borrow().new_tab_extension, Some(id.clone()));
            assert!(app.settings.borrow().engines().iter().any(|e| e.0 == "Probe"));
            probed(&plain, "1.0").await;
            probed(&kept, "1.0").await;
            assert_eq!(js(&kept, "document.getElementById('typed').value").await, "mine");

            // A new version comes by itself; one that wants more is put to the user, once.
            let parent = browser.window.clone().upcast::<gtk::Widget>();
            let version = || app.extensions.installed.borrow()[&id].manifest["version"].as_str().unwrap().to_string();
            offered.replace((package("1.1", json!({})), "1.1".into(), String::new()));
            update(&app, &parent).await.unwrap();
            assert_eq!(version(), "1.1");
            assert_eq!(app.settings.borrow().search, before, "its search engine is gone from the new version");
            offered.replace((package("1.2", json!({"permissions": ["storage", "declarativeNetRequest", "cookies", "http://127.0.0.1/*", "https://more.test/*"]})), "1.2".into(), String::new()));
            let (asked, _) = futures_util::join!(
                async {
                    let (question, text, _) = dialog(&browser).await;
                    answer(&question, "cancel");
                    text
                },
                update(&app, &parent)
            );
            assert!(asked.contains("Read and change pages on more.test") && asked.contains("cookies") && !asked.contains("Save data"), "{asked}");
            let before_again = downloads();
            update(&app, &parent).await.unwrap();
            assert_eq!((version(), downloads()), ("1.1".into(), before_again), "asked again about a declined version");

            // Files are only what the store says they are.
            offered.replace((package("1.3", json!({})), "1.3".into(), "00".repeat(32)));
            let _ = update(&app, &parent).await;
            assert_eq!(version(), "1.1");
            assert!(add(&app, &parent, &Place::Mozilla("page-probe".into())).await.unwrap_err().to_string().contains("not the file the store announced"));

            press(&view, "remove").await;
            answer(&dialog(&browser).await.0, "remove");
            shows(&view, "Add to R3DBrowser").await;
            assert!(app.extensions.installed.borrow().is_empty() && app.extensions.origins.borrow().is_empty());
            assert!(app.settings.borrow().extension_search.is_empty());
            assert_eq!(std::fs::read_dir(data.path().join("extension-storage")).unwrap().count(), 0);
        });
        TEST_STORE.set(None);
    }

    #[gtk::test]
    #[ignore]
    fn headers_of_extensions_go_where_they_are_meant_to() {
        let data = tempfile::tempdir().unwrap();
        // What each address was asked for with.
        let sent: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let (_server, base, _) = testing::serve({
            let sent = sent.clone();
            move |path, message| {
                let token = message.request_headers().and_then(|h| h.one("X-Probe")).unwrap_or_default();
                sent.borrow_mut().push((path.into(), token.into()));
                if let Some(to) = path.strip_prefix("/away/") {
                    let host = message.request_headers().and_then(|h| h.one("Host")).unwrap().replace("127.0.0.1", "localhost");
                    message.set_redirect(302, &format!("http://{host}/{to}"));
                    return;
                }
                let frame = if path == "/frame" { "" } else { "<iframe src=/frame></iframe>" };
                page(message, &format!("<!doctype html><title>{path}</title><a id=next href=/next>Next</a>{frame}"));
            }
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let staged = Staged::prepare(data.path(), Source::Download(package("1.0", json!({})))).unwrap();
            let id = staged.package.id.clone();
            install(&app, staged).await.unwrap();
            let rt = app.extensions.active.borrow()[&id].clone();
            let rule = json!({"addRules": [{"id": 1, "action": {"type": "modifyHeaders", "requestHeaders": [{"header": "X-Probe", "operation": "set", "value": "secret"}]},
                "condition": {"urlFilter": "||127.0.0.1", "resourceTypes": ["main_frame"]}}], "removeRuleIds": [1]});
            rt.dynamic_call(&app, "declarativeNetRequest.updateDynamicRules", &rule).await.unwrap();

            let visit = async |browser: &Rc<Browser>, address: String, title: &str| {
                sent.borrow_mut().clear();
                browser.navigate(&address);
                let view = browser.current_view().unwrap();
                until(title, || view.title().is_some_and(|t| t == title) && !view.is_loading()).await;
                view
            };
            let got = |path: &str| sent.borrow().iter().filter(|s| s.0 == path).map(|s| s.1.clone()).collect::<Vec<_>>();
            let browser = app.front();
            let view = visit(&browser, format!("{base}/page"), "/page").await;
            assert_eq!(got("/page"), ["secret"]);
            assert_eq!(got("/frame"), [""], "frames are not pages");

            // A link in the page: only WebKit knows it is not for a frame, once the answer came.
            js(&view, "document.getElementById('next').click(); 1").await;
            until("the next page", || view.title().is_some_and(|t| t == "/next") && !view.is_loading()).await;
            assert_eq!(got("/next"), ["", "secret"]);

            // Sent on to another site, the request must not bring the header along.
            visit(&browser, format!("{base}/away/there"), "/there").await;
            assert_eq!(got("/away/there"), ["secret"]);
            assert_eq!(got("/there"), [""]);

            // In private windows only if the user said so.
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            visit(&private, format!("{base}/hidden"), "/hidden").await;
            assert_eq!(got("/hidden"), [""]);
            app.change(|s| {
                s.private_extensions.insert(id.clone());
            });
            visit(&private, format!("{base}/allowed"), "/allowed").await;
            assert_eq!(got("/allowed"), ["secret"]);
            private.window.close();

            // Back after a restart, and gone with the extension.
            enable(&app, &id, false).await;
            visit(&browser, format!("{base}/off"), "/off").await;
            assert_eq!(got("/off"), [""]);
            enable(&app, &id, true).await;
            visit(&browser, format!("{base}/on"), "/on").await;
            assert_eq!(got("/on"), ["secret"]);
        });
    }
}
