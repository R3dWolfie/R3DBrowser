//! Extensions in real pages, with the sample in `tests/extensions/probe` that the Linux version is
//! tested with too, and a store on this computer. Nothing here is on the internet.
use super::*;
use crate::settings::DarkPages;
use adw::prelude::*;
use gtk::gio;
use r3dbrowser_core::extensions::Host;
use r3dbrowser_core::extensions::package::{Source, Staged};
use r3dbrowser_core::extensions::{enable, install, remove};
use r3dbrowser_core::filters::LISTS;
use std::cell::Cell;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

thread_local! {
    /// Stands in for addons.mozilla.org in tests.
    pub static STORE: RefCell<Option<String>> = const { RefCell::new(None) };
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/extensions");

async fn pause(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await;
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out: {what}");
        pause(50).await;
    }
    println!("ok: {what}"); // The last one printed tells where a crash happened.
}

/// The value of an expression in a page, as text.
async fn js(view: &Rc<View>, code: &str) -> String {
    match Shared::run(view, &format!("String({code})"), None).await.unwrap() {
        Value::String(text) => text,
        other => other.to_string(),
    }
}

/// Waits until an expression in a page has this value.
async fn shows(what: &str, view: &Rc<View>, code: &str, expected: &str) {
    let start = Instant::now();
    loop {
        let now = js(view, code).await;
        if now == expected {
            println!("ok: {what}");
            return;
        }
        if start.elapsed() > Duration::from_secs(20) {
            let state = js(view, "location.href + ' ' + JSON.stringify(document.documentElement.dataset)").await;
            panic!("{what}: {code} is {now} and not {expected}. The page: {state}");
        }
        pause(50).await;
    }
}

/// Runs the body of an async function in a page's own world and gives what it returns, as text.
async fn call(view: &Rc<View>, body: &str) -> String {
    call_in(view, body, None).await
}

async fn call_in(view: &Rc<View>, body: &str, world: Option<&str>) -> String {
    match Shared::call(view, body, world).await {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(why) => format!("error: {why}"),
    }
}

/// What the site answers to a path.
type Answers = Box<dyn Fn(&str) -> (&'static str, Vec<u8>) + Send>;

/// A site on this computer, and the paths it was asked for, each with the header `X-Probe` it came with.
fn serve(answers: Answers) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 8192];
            let length = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..length]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default().to_string();
            let token = request.lines().find_map(|line| Some(line.split_once(": ").filter(|(name, _)| name.eq_ignore_ascii_case("x-probe"))?.1.to_string()));
            let (kind, body) = answers(&path);
            seen.lock().unwrap().push((path, token.unwrap_or_default()));
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(&[head.as_bytes(), &body].concat());
        }
    });
    (site, asked)
}

fn page(path: &str) -> (&'static str, Vec<u8>) {
    let html = match path {
        "/test" => "<!doctype html><title>Test</title><body>Local page<iframe src='/frame'></iframe><img src='/blocked-by-extension'>".to_string(),
        "/frame" => "<!doctype html><body>Frame".into(),
        other => format!("<!doctype html><title>{other}</title><body>Page"),
    };
    ("text/html", html.into_bytes())
}

/// A browser with a throwaway profile, whose first tab is blank.
fn browser(data: &Path) -> (Rc<Browser>, Rc<Shared>) {
    // Ending while WebKit runs hangs, so a failure stops the process where it stands.
    std::panic::set_hook(Box::new(|why| {
        eprintln!("{why}");
        std::process::abort();
    }));
    crate::webkit::load(&crate::webkit_dir()).unwrap();
    adw::init().unwrap();
    let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.register(gio::Cancellable::NONE).unwrap();
    let browser = Browser::new(&app, data);
    // Without filter lists: this stays off the internet. And pages are left as they are.
    browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
    browser.settings.borrow_mut().dark_pages = DarkPages::Off;
    browser.present();
    let shared: Rc<Shared> = Rc::clone(&**browser);
    (browser, shared)
}

/// Loads a page in the tab in front, and waits for it.
async fn go(browser: &Rc<Browser>, uri: &str) -> Rc<View> {
    let tab = browser.current().unwrap();
    if let Some(view) = tab.view() {
        js(&view, "window.before = true").await; // It may be the same address.
    }
    tab.load(uri);
    until(&format!("{uri} is there"), || tab.view().is_some_and(|view| view.shown() == uri && !view.is_loading())).await;
    let view = tab.view().unwrap();
    shows("it is the new page", &view, "typeof window.before + document.readyState", "undefinedcomplete").await;
    view
}

fn staged(data: &Path, name: &str) -> Staged {
    Staged::prepare(data, Source::Path(Path::new(FIXTURES).join(name))).unwrap()
}

/// Opens windows for some seconds. usage: cargo test -- --ignored extensions_run
#[test]
#[ignore]
fn extensions_run() {
    let data = tempfile::tempdir().unwrap();
    let (window, app) = browser(data.path());
    let (site, asked) = serve(Box::new(page));
    let count = |path: &str| asked.lock().unwrap().iter().filter(|(asked, _)| asked == path).count();
    glib::MainContext::default().block_on(async {
        // Without one there is nothing of extensions, nor is WebKit started for them.
        pause(300).await;
        assert!(app.engine.get().is_none() && !window.extension_bar.is_visible());
        let test = format!("{site}/test");
        let view = go(&window, &test).await;
        assert_eq!(js(&view, "document.documentElement.dataset.first").await, "undefined");
        assert_eq!(count("/blocked-by-extension"), 1);

        let package = staged(data.path(), "probe");
        let id = package.package.id.clone();
        install(&app, package).await.unwrap();
        let rt = app.extensions.registry.active.borrow()[&id].clone();
        assert!(!rt.filter_failed(), "its rules could not be compiled");
        assert!(window.extension_bar.is_visible(), "its button is there");
        until("the background page runs", || rt.background.borrow().is_some()).await;
        let background = rt.background.borrow().clone().unwrap();
        shows("it hears that it was installed", &background, "globalThis.installed", "install").await;

        // Its scripts, style sheet and rules in a page, and storage and messages both ways.
        let view = go(&window, &test).await;
        let tab = window.current().unwrap().id;
        shows("a content script asks the background page", &view, "document.documentElement.dataset.result", &format!("ping42:{tab}")).await;
        shows("a port works", &view, "document.documentElement.dataset.port", "echotest").await;
        shows("storage is shared", &view, "document.documentElement.dataset.callback", "42").await;
        shows("a change is heard", &view, "document.documentElement.dataset.changed", "local42").await;
        assert_eq!(js(&view, "document.documentElement.dataset.first").await, "loading", "the script ran after the page's first one");
        assert_eq!(js(&view, "document.documentElement.dataset.hello").await, "Hi World");
        assert_eq!(js(&view, "frames[0].document.documentElement.dataset.hello").await, "Hi World", "and in a frame");
        assert_eq!(js(&view, "getComputedStyle(document.body).color").await, "rgb(17, 34, 51)", "the style sheet");
        assert_eq!(count("/blocked-by-extension"), 1, "the rule that blocks an image");
        assert_eq!(call(&background, &format!("return await browser.tabs.sendMessage({tab}, 'hi')")).await, "hi received");
        assert_eq!(call(&background, "return (await browser.runtime.getPlatformInfo()).os").await, "win");
        println!("ok: scripts, styles, storage and messages");

        // What the page itself can reach: nothing of the bridge, and only files that are public.
        assert_eq!(js(&view, &format!("typeof window.webkit?.messageHandlers?.{}", rt.world)).await, "undefined");
        assert_eq!(js(&view, "typeof window.browser + typeof window.chrome?.runtime").await, "undefinedundefined");
        for (file, expected) in [("secret.txt", "denied"), ("manifest.json", "denied"), ("PUBLIC.TXT", "denied"), ("public.txt", "public")] {
            let fetch = format!("try {{ return (await (await fetch('r3dext://{id}/{file}')).text()).trim() }} catch {{ return 'denied' }}");
            assert_eq!(call(&view, &fetch).await, expected, "{file}");
        }
        let forged = format!("try {{ return JSON.parse(await webkit.messageHandlers.{}.postMessage(JSON.stringify(['foreign', 'tabs.query', [{{}}]]))).error }} catch (e) {{ return String(e) }}", rt.world);
        assert!(call_in(&view, &forged, Some(&rt.world)).await.contains("Not available to content scripts"));
        // A page of the extension that a tab goes to by its address is no page of the extension's.
        window.open(&format!("r3dext://{id}/popup.html"), true);
        pause(1500).await;
        let typed = window.current().unwrap();
        assert!(typed.extension().is_none());
        if let Some(view) = typed.view() {
            let there = js(&view, "typeof browser + document.title").await;
            assert!(!there.contains("object") && !there.contains("Answer"), "{there}");
        }
        window.close_page(typed.page());
        until("back to the page", || window.current().is_some_and(|front| front.id == tab)).await;
        println!("ok: a page reaches nothing of it");

        // Tabs, scripts at a moment's notice, cookies, and what is heard of a page.
        shows("a page that loads", &background, "globalThis.updated", "complete").await;
        for field in ["committed", "domReady", "observed"] {
            shows(field, &background, &format!("globalThis.{field}"), &test).await;
        }
        shows("a request that was answered", &background, "globalThis.completed", "200").await;
        call(&view, "history.pushState({}, '', '/history'); return 1").await;
        shows("an address that changed without loading", &background, "globalThis.pushed", &format!("{site}/history")).await;
        assert_eq!(call(&background, "return (await browser.tabs.query({active: true, currentWindow: true}))[0].id").await, tab.to_string());
        let inject = format!("return (await browser.scripting.executeScript({{target: {{tabId: {tab}}}, func: x => x + 1, args: [2]}}))[0].result");
        assert_eq!(call(&background, &inject).await, "3");
        let everywhere = format!("return (await browser.scripting.executeScript({{target: {{tabId: {tab}, allFrames: true}}, func: async () => location.pathname}})).map(f => f.result).join()");
        assert_eq!(call(&background, &everywhere).await, "/history,/frame");
        let main = format!("return (await browser.scripting.executeScript({{world: 'MAIN', target: {{tabId: {tab}}}, func: () => typeof chrome}}))[0].result");
        assert_eq!(call(&background, &main).await, "undefined");
        let set = format!("await browser.cookies.set({{name: 'probe', value: 'ok', url: '{site}/'}}); return (await browser.cookies.get({{name: 'probe', url: '{site}/'}})).value");
        assert_eq!(call(&background, &set).await, "ok");
        assert_eq!(js(&view, "document.cookie").await, "probe=ok");
        let listen = "globalThis.changes = []; browser.cookies.onChanged.addListener(c => changes.push((c.removed ? '-' : '+') + c.cookie.name + '=' + c.cookie.value)); return 1";
        call(&background, listen).await;
        pause(1000).await; // It has to know how they were.
        js(&view, "document.cookie = 'probe=new'").await;
        shows("a cookie that changed", &background, "changes.join()", "-probe=ok,+probe=new").await;
        let gone = format!("await browser.cookies.remove({{name: 'probe', url: '{site}/'}}); return String(await browser.cookies.get({{name: 'probe', url: '{site}/'}}))");
        assert_eq!(call(&background, &gone).await, "null");
        assert!(call(&background, &format!("return (await browser.cookies.getAll({{url: '{}/'}})).length", site.replace("127.0.0.1", "localhost"))).await.contains("Missing host permission"));
        assert_eq!(call(&background, &format!("return (await fetch('{site}/frame')).status")).await, "200");
        assert!(call(&background, &format!("return (await fetch('{}/frame')).status", site.replace("127.0.0.1", "localhost"))).await.starts_with("error:"));
        assert!(call(&background, "return eval('1')").await.starts_with("error:"));
        // What one script declares the next one has, in its world and in no other. One that fails says why.
        for world in [Some(rt.world.as_str()), None] {
            let run = async |source: &str| Shared::run(&view, source, world).await.map_err(|why| why.to_string());
            assert_eq!(run("const kept = 20; kept").await, Ok(json!(20)));
            assert_eq!(run("kept + 22").await, Ok(json!(42)));
            assert_eq!(run("undefined").await, Ok(Value::Null));
            assert!(run("nowhere()").await.unwrap_err().contains("nowhere"));
            assert_eq!(js(&view, "typeof kept").await, if world.is_some() { "undefined" } else { "number" });
        }
        let picture = Shared::picture(&view).await.unwrap();
        let picture = gtk::gdk::Texture::from_bytes(&glib::Bytes::from_owned(picture)).unwrap();
        println!("a picture of {} x {}", picture.width(), picture.height());
        assert!(picture.width() > 200 && picture.height() > 200);
        println!("ok: tabs, scripting, cookies and permissions");

        // Rules and scripts that it adds as it goes.
        let block = "await browser.declarativeNetRequest.updateDynamicRules({addRules: [{id: 2, action: {type: 'block'}, condition: {urlFilter: 'dynamic-probe', resourceTypes: ['xmlhttprequest']}}]}); return true";
        assert_eq!(call(&background, block).await, "true");
        assert!(call(&view, "return (await fetch('/dynamic-probe')).status").await.starts_with("error:"));
        let register = "await browser.scripting.registerContentScripts([{id: 'ok', matches: ['http://127.0.0.1/*'], js: ['./dynamic.js']}]); return true";
        assert_eq!(call(&background, register).await, "true");
        let view = go(&window, &test).await;
        shows("a script it registered", &view, "document.documentElement.dataset.registered", "1.0").await;

        // Its menu in the page's.
        call(&background, "await browser.contextMenus.create({id: 'one', title: 'Probe & more', contexts: ['link']}); browser.contextMenus.onClicked.addListener(info => globalThis.choice = info.menuItemId + info.linkUrl); return 1").await;
        until("the menu has its line", || rt.menus.borrow().len() == 1).await;
        let front = window.current().unwrap();
        let hit = Hit { link: Some("https://a.test/".into()), ..Hit::default() };
        assert!(menu(&window, &front, &Hit::default()).is_empty());
        assert!(matches!(menu(&window, &front, &hit).as_slice(), [Line::Item { title, number: 0, .. }] if title.ends_with("Probe & more")));
        menu_chosen(&window, &front, 0);
        shows("the line was chosen", &background, "globalThis.choice", "onehttps://a.test/").await;

        // The popup under the button, sized by its page, and closed by the user's next step.
        rt.click(&app, &window).unwrap();
        let popup = app.extensions.popup.borrow().clone().expect("the popup opens");
        let shown = popup.view().unwrap();
        shows("the popup", &shown, "document.title", "Answer 42").await;
        assert_eq!(js(&shown, "typeof globalThis.unsafe").await, "undefined", "a script that is not from a file");
        assert_eq!(call(&shown, "return (await (await fetch(browser.runtime.getURL('secret.txt'))).text()).trim()").await, "private");
        assert_eq!(call(&shown, "location.href = 'https://example.org/'; await new Promise(r => setTimeout(r, 500)); return location.protocol").await, "r3dext:");
        until("it is as large as its page", || popup.size() != (320, 240) && popup.size().0 > 0).await;
        drop(shown);
        app.extensions.close_popup();
        assert!(app.extensions.popup.borrow().is_none());
        drop(popup);

        // Its options, in a tab that is its own and that no start brings back.
        app.show_options(&rt, None).unwrap();
        let options = window.current().unwrap();
        assert_eq!(options.extension().as_ref(), Some(&id));
        until("the options are there", || options.view().is_some_and(|view| !view.is_loading() && view.title() == "Answer 42")).await;
        assert_eq!(call(&options.view().unwrap(), "return (await browser.tabs.getCurrent()).id").await, options.id.to_string());
        assert!(window.to_keep().tabs.iter().all(|tab| !tab.uri.starts_with("r3dext:")));
        options.load(&format!("{site}/frame"));
        until("it is an ordinary tab again", || options.view().is_some_and(|view| view.shown().ends_with("/frame"))).await;
        assert_eq!(js(&options.view().unwrap(), "typeof browser").await, "undefined");
        window.close_page(options.page());
        until("one tab is left", || window.tabs.n_pages() == 1).await;

        // Private windows know nothing of it.
        let private = window.open_window(true);
        assert!(!private.extension_bar.is_visible());
        let hidden = go(&private, &test).await;
        pause(500).await;
        assert_eq!(js(&hidden, "JSON.stringify(document.documentElement.dataset)").await, "{}");
        assert_eq!(js(&hidden, "getComputedStyle(document.body).color === 'rgb(17, 34, 51)'").await, "false");
        assert!(count("/blocked-by-extension") >= 2, "nor do its rules hold there");
        let fetch = format!("try {{ return (await fetch('r3dext://{id}/public.txt')).status }} catch {{ return 'denied' }}");
        assert_eq!(call(&hidden, &fetch).await, "denied");
        assert_eq!(call(&background, "return (await browser.tabs.query({})).length").await, "1");
        drop(hidden);
        private.window().close();
        println!("ok: private windows have no extensions");

        // It sleeps, and wakes with the next message.
        let asleep = Rc::downgrade(&background);
        drop(background);
        rt.stop_background();
        assert!(asleep.upgrade().is_none(), "the background page is still there");
        let view = go(&window, &test).await;
        shows("the background page is back", &view, "document.documentElement.dataset.result", &format!("ping42:{tab}")).await;

        // Off, on again, and gone.
        enable(&app, &id, false).await;
        assert!(!window.extension_bar.is_visible());
        let view = go(&window, &test).await;
        pause(300).await;
        assert_eq!(js(&view, "JSON.stringify(document.documentElement.dataset)").await, "{}");
        enable(&app, &id, true).await;
        let view = go(&window, &test).await;
        shows("on again", &view, "document.documentElement.dataset.first", "loading").await;
        remove(&app, &id).await.unwrap();
        let view = go(&window, &test).await;
        pause(300).await;
        assert_eq!(js(&view, "JSON.stringify(document.documentElement.dataset)").await, "{}");
        assert!(!rt.dir.exists() && !data.path().join("extension-storage").join(format!("{id}.json")).exists());
        assert!(!window.extension_bar.is_visible());
        println!("ok: removed");
        app.quit();
    });
    std::process::exit(0); // As the program ends: WebKit's own threads are still there.
}

fn archive(version: &str) -> Vec<u8> {
    let manifest = json!({
        "manifest_version": 2, "name": "Page Probe", "version": version,
        "applications": {"gecko": {"id": "probe@example.org"}},
        "permissions": ["storage", "declarativeNetRequest", "http://127.0.0.1/*"],
        "content_scripts": [{"matches": ["http://127.0.0.1/covered*"], "js": ["mark.js"]}],
    });
    let mark = "document.documentElement.dataset.probe = browser.runtime.getManifest().version";
    let mut zip = Vec::new();
    let mut directory = Vec::new();
    // As little of the format as there has to be: two files that are stored as they are.
    for (name, body) in [("manifest.json", manifest.to_string()), ("mark.js", mark.to_string())] {
        let (offset, size) = (zip.len() as u32, body.len() as u32);
        let common = [&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], &checksum(body.as_bytes()).to_le_bytes(), &size.to_le_bytes(), &size.to_le_bytes(), &(name.len() as u16).to_le_bytes(), &[0, 0]].concat();
        zip.extend([&b"PK\x03\x04"[..], &common, name.as_bytes(), body.as_bytes()].concat());
        directory.extend([&b"PK\x01\x02"[..], &[20, 0], &common, &[0; 10], &offset.to_le_bytes(), name.as_bytes()].concat());
    }
    let (offset, size) = (zip.len() as u32, directory.len() as u32);
    zip.extend(directory);
    zip.extend([&b"PK\x05\x06"[..], &[0, 0, 0, 0, 2, 0, 2, 0], &size.to_le_bytes(), &offset.to_le_bytes(), &[0, 0]].concat());
    zip
}

/// CRC-32, as ZIP files have it.
fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |sum, byte| (0..8).fold(sum ^ u32::from(*byte), |sum, _| if sum & 1 == 1 { sum >> 1 ^ 0xedb8_8320 } else { sum >> 1 }))
}

#[test]
fn the_package_of_the_store_test_can_be_read() {
    let data = tempfile::tempdir().unwrap();
    let staged = Staged::prepare(data.path(), Source::Download(archive("1.0"))).unwrap();
    assert_eq!((staged.package.name.as_str(), staged.package.scripts.len()), ("Page Probe", 1));
}

/// The question that is open, which has a window of its own here.
async fn answer(response: &'static str) {
    fn find(widget: &gtk::Widget) -> Option<adw::AlertDialog> {
        let itself = widget.downcast_ref::<adw::AlertDialog>().filter(|dialog| dialog.is_mapped()).cloned();
        itself.or_else(|| std::iter::successors(widget.first_child(), |child| child.next_sibling()).find_map(|child| find(&child)))
    }
    let found = Cell::new(None);
    until("a question", || {
        let dialog = gtk::Window::list_toplevels().iter().find_map(find);
        let there = dialog.is_some();
        found.set(dialog);
        there
    })
    .await;
    let dialog = found.take().unwrap();
    let over = dialog.root().and_downcast::<gtk::Window>().unwrap().transient_for();
    assert!(over.is_some_and(|window| window.is::<adw::ApplicationWindow>()), "it can get lost behind the browser");
    assert!(dialog.has_response(response));
    pause(300).await;
    dialog.set_close_response(response);
    dialog.close();
}

/// Opens windows for some seconds. usage: cargo test -- --ignored a_store_page_adds_an_extension
#[test]
#[ignore]
fn a_store_page_adds_an_extension() {
    let data = tempfile::tempdir().unwrap();
    let (window, app) = browser(data.path());
    let base = Arc::new(Mutex::new(String::new()));
    let (site, asked) = serve(Box::new({
        let base = base.clone();
        move |path| {
            let package = archive("1.0");
            let sum = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &package).unwrap();
            let addon = json!({"type": "extension", "guid": "probe@example.org", "slug": "page-probe", "current_version": {"version": "1.0",
                "file": {"id": 7, "hash": format!("sha256:{sum}"), "url": format!("{}/firefox/downloads/file/7/page_probe.xpi", base.lock().unwrap())}}});
            match path {
                "/api/v5/addons/addon/page-probe/" => ("application/json", addon.to_string().into_bytes()),
                "/firefox/downloads/file/7/page_probe.xpi" => ("application/x-xpinstall", package),
                "/en-US/firefox/addon/page-probe/" => ("text/html", r#"<!doctype html><title>Page Probe</title>
                    <div class="Addon Addon-extension"><div class="Addon-install"><div class="InstallButtonWrapper"><a class="Button" href="/other">Download Firefox</a></div></div></div>
                    <script>setInterval(() => document.querySelectorAll('.Addon-install button').forEach(b => b.click()), 100)</script>"#.into()),
                other => page(other),
            }
        }
    }));
    *base.lock().unwrap() = site.clone();
    STORE.set(Some(site.clone()));
    glib::MainContext::default().block_on(async {
        const BUTTONS: &str = "[...document.querySelectorAll('.Addon-install button')].map(b => b.textContent).join()";
        let store_page = format!("{site}/en-US/firefox/addon/page-probe/");
        let view = go(&window, &store_page).await;
        shows("the store's page has the button", &view, BUTTONS, "Add to R3DBrowser").await;
        pause(500).await;
        assert!(asked.lock().unwrap().iter().all(|(path, _)| !path.ends_with(".xpi")), "the page clicked its own button");
        // What the script does when the user clicks.
        let press = "webkit.messageHandlers.r3dstore.postMessage('add').then(() => dispatchEvent(new Event('focus'))); return 1";
        call_in(&view, press, Some(store::WORLD)).await;
        answer("install").await;
        shows("it was added", &view, BUTTONS, "Added to R3DBrowser,Remove").await;
        let id = app.extensions.registry.installed.borrow().keys().next().unwrap().clone();
        let covered = go(&window, &format!("{site}/covered")).await;
        shows("it runs", &covered, "document.documentElement.dataset.probe", "1.0").await;

        // A header it sets goes to the site it is for, and to no other.
        let rt = app.extensions.registry.active.borrow()[&id].clone();
        let rule = json!({"addRules": [{"id": 1, "action": {"type": "modifyHeaders", "requestHeaders": [{"header": "X-Probe", "operation": "set", "value": "secret"}]},
            "condition": {"urlFilter": "||127.0.0.1", "resourceTypes": ["main_frame"]}}]});
        rt.dynamic_call(&*app, "declarativeNetRequest.updateDynamicRules", &rule).await.unwrap();
        let sent = |path: &str| asked.lock().unwrap().iter().filter(|(asked, _)| asked == path).map(|(_, token)| token.clone()).collect::<Vec<_>>();
        let view = go(&window, &format!("{site}/page")).await;
        assert_eq!(sent("/page"), ["secret"]);
        call(&view, "const a = document.createElement('a'); a.href = '/next'; document.body.append(a); a.click(); return 1").await;
        until("a link is followed with it", || sent("/next") == ["secret"]).await;
        go(&window, &format!("{}/elsewhere", site.replace("127.0.0.1", "localhost"))).await;
        assert_eq!(sent("/elsewhere"), [""]);

        let view = go(&window, &store_page).await;
        shows("the store's page knows", &view, BUTTONS, "Added to R3DBrowser,Remove").await;
        call_in(&view, &press.replace("'add'", "'remove'"), Some(store::WORLD)).await;
        answer("remove").await;
        shows("it was removed", &view, BUTTONS, "Add to R3DBrowser").await;
        assert!(app.extensions.registry.installed.borrow().is_empty());
        println!("ok: added from a store and removed");
        app.quit();
    });
    std::process::exit(0);
}
