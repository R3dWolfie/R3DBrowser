//! Adding extensions from the pages of addons.mozilla.org and the Chrome Web Store, and keeping
//! them up to date.
//!
//! A page only gets to ask. What is installed follows from the address the tab shows, comes from
//! the store itself, has to match the digest the store publishes, and is put to the user in a
//! window of the browser's own.
use super::*;
use access::{Choices, grown};
use package::{ARCHIVE, Source};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// Shows the button on the stores' pages, and passes on a click. For a script world and a message
/// handler of this name, on the pages of `sites`.
pub const SCRIPT: &str = include_str!("store.js");
pub const WORLD: &str = "r3dstore";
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

/// The pages of the stores, as patterns.
pub fn sites<H: Host>() -> [String; 2] {
    let host = Url::parse(&H::mozilla()).ok().and_then(|u| Some(format!("{}://{}/*", u.scheme(), u.host_str()?)));
    [host.unwrap_or_default(), "https://chromewebstore.google.com/*".into()]
}

/// The extension whose store page is at `uri`.
pub fn place<H: Host>(uri: &str) -> Option<Place> {
    place_in(&H::mozilla(), uri)
}

fn place_in(mozilla: &str, uri: &str) -> Option<Place> {
    let url = Url::parse(uri.trim()).ok()?;
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let origin = url.origin().ascii_serialization();
    if origin == mozilla {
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

async fn api<H: Host>(path: &str) -> Result<Value> {
    let answer = H::fetch(&format!("{}/api/v5/addons/{path}", H::mozilla()), MAX_ANSWER).await;
    Ok(serde_json::from_slice(&answer.context("Mozilla's store gave no answer")?)?)
}

/// One version of an add-on, from what Mozilla's API says about both.
fn release(mozilla: &str, addon: &Value, version: &Value) -> Result<Release> {
    ensure!(addon["type"] == "extension", "Only extensions work in R3DBrowser, not themes or dictionaries");
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let file = &version["file"];
    let url = text(&file["url"]);
    let sha256 = text(&file["hash"]).strip_prefix("sha256:").unwrap_or_default().to_string();
    let origin = Origin { guid: text(&addon["guid"]), slug: text(&addon["slug"]), ..Default::default() };
    ensure!(
        url.starts_with(&format!("{mozilla}/firefox/downloads/file/")) && sha256.len() == 64 && !origin.guid.is_empty(),
        "Mozilla's store does not offer this extension for download"
    );
    Ok(Release { origin, version: text(&version["version"]), url, sha256 })
}

async fn at_mozilla<H: Host>(name: &str) -> Result<Release> {
    let addon = api::<H>(&format!("addon/{name}/")).await?;
    release(&H::mozilla(), &addon, &addon["current_version"])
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
async fn twin<H: Host>(id: &str) -> Option<String> {
    thread_local!(static KNOWN: RefCell<HashMap<String, String>> = RefCell::default());
    if KNOWN.with_borrow(HashMap::is_empty) {
        for page in 1..=20 {
            let answer = api::<H>(&format!("browser-mappings/?browser=chrome&page_size=50&page={page}")).await.ok()?;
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

async fn at_chrome<H: Host>(id: &str) -> Result<Release> {
    // The highest version number, or extensions made for a newer Chrome are withheld.
    let url = format!(
        "https://clients2.google.com/service/update2/crx?response=updatecheck&prodversion=9999.0.0.0&acceptformat=crx3&x=id%3D{id}%26uc"
    );
    let answer = H::fetch(&url, MAX_ANSWER).await.context("The Chrome Web Store gave no answer")?;
    chrome_release(id, &String::from_utf8_lossy(&answer))
}

async fn find<H: Host>(place: &Place) -> Result<Release> {
    match place {
        Place::Mozilla(name) => at_mozilla::<H>(name).await,
        Place::Chrome(id) => {
            // The one made for Firefox fits better: it expects the interface R3DBrowser offers.
            if let Some(guid) = twin::<H>(id).await
                && let Ok(mut found) = at_mozilla::<H>(&guid).await
            {
                found.origin.chrome = id.clone();
                return Ok(found);
            }
            at_chrome::<H>(id).await
        }
    }
}

/// The version of an add-on whose package is the file with this number.
async fn find_file<H: Host>(name: &str, number: &str) -> Result<Release> {
    let addon = api::<H>(&format!("addon/{name}/")).await?;
    let is = |version: &Value| version["file"]["id"].as_u64().is_some_and(|id| id.to_string() == number);
    if is(&addon["current_version"]) {
        return release(&H::mozilla(), &addon, &addon["current_version"]);
    }
    for page in 1..=10 {
        let list = api::<H>(&format!("addon/{name}/versions/?page_size=50&page={page}")).await?;
        if let Some(version) = list["results"].as_array().into_iter().flatten().find(|v| is(v)) {
            return release(&H::mozilla(), &addon, version);
        }
        if list["next"].is_null() {
            break;
        }
    }
    bail!("Mozilla's store does not know this file")
}

/// Downloads a release and unpacks it, ready to be installed.
async fn get<H: Host>(app: &H, release: &Release) -> Result<Staged> {
    let bytes = H::fetch(&release.url, ARCHIVE as usize).await.context("The download failed")?;
    let (data, sha256) = (app.data_dir().to_path_buf(), release.sha256.clone());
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
pub async fn add<H: Host>(app: &Rc<H>, over: &H::Place, place: &Place) -> Result<bool> {
    install_release(app, over, find::<H>(place).await?).await
}

async fn install_release<H: Host>(app: &Rc<H>, over: &H::Place, release: Release) -> Result<bool> {
    let staged = get(&**app, &release).await?;
    app.offer(over, staged, Some(release.origin)).await
}

fn origin_path<H: Host>(app: &H, id: &str) -> std::path::PathBuf {
    api::storage_path(app, id).with_extension("store")
}

pub(super) async fn load_origins<H: Host>(app: &H) {
    let paths: Vec<_> = app.extensions().installed.borrow().keys().map(|id| (id.clone(), origin_path(app, id))).collect();
    let found = gio::spawn_blocking(move || {
        paths.into_iter().filter_map(|(id, path)| Some((id, serde_json::from_slice(&std::fs::read(path).ok()?).ok()?))).collect()
    });
    app.extensions().origins.replace(found.await.unwrap_or_default());
}

/// Notes where an extension came from; `None` for one from a file, which no store keeps current.
pub async fn set_origin<H: Host>(app: &H, id: &str, origin: Option<Origin>) {
    let path = origin_path(app, id);
    match origin {
        Some(origin) => {
            let _ = dynamic::save(path, json!(origin)).await;
            app.extensions().origins.borrow_mut().insert(id.into(), origin);
        }
        None => {
            let _ = gio::spawn_blocking(move || std::fs::remove_file(path)).await;
            app.extensions().origins.borrow_mut().remove(id);
        }
    }
}

fn installed_from<H: Host>(app: &H, place: &Place) -> Option<Rc<Package>> {
    let origins = app.extensions().origins.borrow();
    let id = origins.iter().find(|(_, origin)| origin.is_at(place))?.0;
    app.extensions().installed.borrow().get(id).cloned()
}

async fn report<H: Host>(over: &H::Place, result: Result<bool>) {
    if let Err(e) = result {
        H::say_not_added(over, &format!("{e:#}")).await;
    }
}

// ---- The store pages ----

/// Does what the script on a store's page asks for: `add` and `remove` after a click, `state` to
/// know what the button should say, which is also what it hears in the end. `place` is that of
/// the address the tab shows, never what the page says.
pub async fn asked<H: Host>(app: &Rc<H>, over: &H::Place, place: &Place, what: &str) -> Value {
    if what != "state" && !app.extensions().asking.replace(true) {
        match what {
            "add" => report::<H>(over, add(app, over, place).await).await,
            "remove" => {
                if let Some(p) = installed_from(&**app, place) {
                    app.ask_remove(over, &p).await;
                }
            }
            _ => {}
        }
        app.extensions().asking.set(false);
    }
    json!({"installed": installed_from(&**app, place).is_some()})
}

/// A click on a package itself, on the page of an add-on at `shown`. Returns whether it is dealt
/// with here.
pub fn clicked<H: Host>(app: &Rc<H>, over: impl FnOnce() -> H::Place, shown: &str, uri: &str) -> bool {
    let Some(Place::Mozilla(name)) = place::<H>(shown) else { return false };
    let Some(rest) = uri.strip_prefix(&format!("{}/firefox/downloads/", H::mozilla())) else { return false };
    let parts: Vec<_> = rest.split(['?', '#']).next().unwrap_or_default().split('/').collect();
    let number = match parts.as_slice() {
        ["file", number, ..] if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => Some(number.to_string()),
        ["latest", ..] => None,
        _ => return false,
    };
    if app.extensions().asking.replace(true) {
        return true;
    }
    let (app, over) = (app.clone(), over());
    glib::spawn_future_local(async move {
        let found = match number {
            Some(number) => find_file::<H>(&name, &number).await,
            None => at_mozilla::<H>(&name).await,
        };
        let result = match found {
            Ok(release) => install_release(&app, &over, release).await,
            Err(e) => Err(e),
        };
        report::<H>(&over, result).await;
        app.extensions().asking.set(false);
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
pub(super) fn keep_current<H: Host>(app: &Rc<H>) {
    let app = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        glib::timeout_future_seconds(60).await; // Let the tabs of the last session load first.
        loop {
            let Some(app) = app.upgrade() else { return };
            let stamp = app.data_dir().join("extensions-checked");
            let age = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok().map(|t| t.elapsed().unwrap_or_default());
            let any = !app.extensions().origins.borrow().is_empty();
            if any && app.settings().auto_update && age.is_none_or(|age| age >= DAY) {
                let _ = std::fs::write(&stamp, "");
                // Failing is silent, as for the browser's own updates: there is another day.
                if let Err(e) = update(&app, &app.anywhere()).await {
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
pub async fn update<H: Host>(app: &Rc<H>, over: &H::Place) -> Result<()> {
    let origins = app.extensions().origins.borrow().clone();
    let guids: Vec<_> = origins.values().map(|o| o.guid.as_str()).filter(|g| !g.is_empty()).collect();
    let mut offered: Vec<Release> = Vec::new();
    for some in guids.chunks(40) {
        let names: Vec<_> = some.iter().map(|g| glib::Uri::escape_string(g, None::<&str>, false).to_string()).collect();
        let answer = api::<H>(&format!("search/?page_size=50&guid={}", names.join(","))).await?;
        let found = answer["results"].as_array().into_iter().flatten();
        offered.extend(found.filter_map(|addon| release(&H::mozilla(), addon, &addon["current_version"]).ok()));
    }
    for origin in origins.values().filter(|o| o.guid.is_empty()) {
        offered.extend(at_chrome::<H>(&origin.chrome).await.ok());
    }
    for (id, origin) in origins {
        let Some(old) = app.extensions().installed.borrow().get(&id).cloned() else { continue };
        let same = |r: &&Release| r.origin.guid == origin.guid && (!origin.guid.is_empty() || r.origin.chrome == origin.chrome);
        let Some(new) = offered.iter().find(same) else { continue };
        if !newer(&new.version, old.manifest["version"].as_str().unwrap_or_default()) || new.version == origin.declined {
            continue;
        }
        // One that fails must not keep the others from being updated.
        let Ok(staged) = get(&**app, new).await else { continue };
        if staged.package.id != id {
            continue;
        }
        let mut origin = Origin { slug: new.origin.slug.clone(), declined: String::new(), ..origin };
        let more = grown(&old, &staged.package);
        if !more.is_empty() && !H::ask_more(over, &staged.package, &more).await {
            origin.declined = new.version.clone();
            gio::spawn_blocking(move || drop(staged)).await.ok();
        } else if install(app, staged).await.is_err() {
            continue;
        }
        set_origin(&**app, &id, Some(origin)).await;
    }
    Ok(())
}

/// Puts an extension that was just added to work: the choices made with it, and the pages that
/// are already open.
pub async fn settle<H: Host>(app: &Rc<H>, id: &str, origin: Option<Origin>, choices: Choices) {
    set_origin(&**app, id, origin).await;
    let Some(package) = app.extensions().installed.borrow().get(id).cloned() else { return };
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
pub fn reach<H: Host>(app: &Rc<H>, id: &str) {
    let Some(rt) = app.extensions().active.borrow().get(id).cloned() else { return };
    for tab in app.windows().iter().flat_map(|window| window.tabs()) {
        let Some(page) = tab.page().filter(|_| !tab.controlled() && tab.extension().is_none()) else { continue };
        let uri = H::address(&page);
        let is_for = |s: &&package::Scripts| {
            let any = |list: &[String]| list.iter().any(|p| package::matches(p, &uri, true));
            any(&s.allow) && !any(&s.deny)
        };
        let scripts: Vec<_> = rt.scripts.iter().filter(is_for).collect();
        if scripts.is_empty() {
            continue;
        }
        if !tab.edited() && !H::is_in_use(&page) {
            H::reload(&page);
            continue;
        }
        let shim = rt.shim(false, false);
        let late = scripts.iter().filter(|s| s.globs.is_none() && !s.js.is_empty());
        let code: Vec<_> = late.map(|s| (s.main, s.js.join("\n;\n"))).collect();
        let rt = rt.clone();
        glib::spawn_future_local(async move {
            if code.iter().any(|(main, _)| !main) {
                let _ = H::run(&page, &shim, Some(&rt.world)).await;
            }
            for (main, source) in code {
                let _ = H::run(&page, &source, (!main).then_some(rt.world.as_str())).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOZILLA: &str = "https://addons.mozilla.org";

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
            assert_eq!(place_in(MOZILLA, uri), expected, "{uri}");
        }
        let id = "eimadpbcbfnmbkopoojfekhnkhdbieeh";
        for uri in ["detail/dark-reader/ID", "detail/ID", "detail/dark-reader/ID/reviews?hl=de"] {
            let uri = format!("https://chromewebstore.google.com/{}", uri.replace("ID", id));
            assert_eq!(place_in(MOZILLA, &uri), Some(Place::Chrome(id.into())), "{uri}");
        }
        for uri in ["https://chromewebstore.google.com/category/extensions", "https://chromewebstore.google.com/detail/dark-reader/ID", "https://chromewebstore.google.com.evil.test/detail/eimadpbcbfnmbkopoojfekhnkhdbieeh"] {
            assert_eq!(place_in(MOZILLA, uri), None, "{uri}");
        }
    }

    #[test]
    fn only_files_of_the_store_with_a_digest_are_used() {
        let digest = "ab".repeat(32);
        let addon = |kind: &str, url: &str, hash: &str| {
            let version = json!({"version": "1.2", "file": {"url": url, "hash": hash}});
            release(MOZILLA, &json!({"type": kind, "guid": "a@b", "slug": "probe"}), &version)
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
}
