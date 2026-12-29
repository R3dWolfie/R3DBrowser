//! Adding extensions from a store's page and keeping them up to date, against a store on this
//! computer, and the headers they set. What is tested is in `core/src/extensions/`.
use super::*;
use crate::testing::{self, js, page, pause, until};
use r3dbrowser_core::extensions::package::{Source, Staged};
use r3dbrowser_core::extensions::store::{Place, WORLD, add, update};
use r3dbrowser_core::extensions::{enable, install};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::Write;

thread_local! {
    /// Stands in for addons.mozilla.org in tests.
    pub(crate) static TEST_STORE: RefCell<Option<String>> = const { RefCell::new(None) };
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
                    "url": format!("{}/firefox/downloads/file/7/page_probe.xpi", App::mozilla())}}})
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
        super::tests::screenshot("offer").await;
        assert!(text.contains("Add Page Probe?") && text.contains("Version 1.0 from addons.mozilla.org"), "{text}");
        assert!(text.contains("Read and change pages on 127.0.0.1") && text.contains("Save data on this device"), "{text}");
        let titles: Vec<_> = rows.iter().map(|r| (r.title().to_string(), r.is_active())).collect();
        assert_eq!(titles, [("Also in private windows".into(), false), ("Search with Probe".into(), true), ("Show it in new tabs".into(), true)]);
        answer(&question, "cancel");
        shows(&view, "Add to R3DBrowser").await;
        assert!(app.extensions().installed.borrow().is_empty() && app.settings.borrow().search == before);
        let staged = || std::fs::read_dir(data.path().join("extensions")).unwrap().count();
        until("the declined package to be deleted", || staged() == 0).await;

        press(&view, "add").await;
        answer(&dialog(&browser).await.0, "install");
        shows(&view, "Added to R3DBrowser,Remove").await;
        let id = app.extensions().installed.borrow().keys().next().unwrap().clone();
        assert_eq!(app.settings.borrow().search, "https://probe.test/?q=%s");
        assert_eq!(app.settings.borrow().new_tab_extension, Some(id.clone()));
        assert!(app.settings.borrow().engines().iter().any(|e| e.0 == "Probe"));
        probed(&plain, "1.0").await;
        probed(&kept, "1.0").await;
        assert_eq!(js(&kept, "document.getElementById('typed').value").await, "mine");

        // A new version comes by itself; one that wants more is put to the user, once.
        let parent = Some(browser.window.clone().upcast::<gtk::Widget>());
        let version = || app.extensions().installed.borrow()[&id].manifest["version"].as_str().unwrap().to_string();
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
        assert!(app.extensions().installed.borrow().is_empty() && app.extensions().origins.borrow().is_empty());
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
        let rt = app.extensions().active.borrow()[&id].clone();
        let rule = json!({"addRules": [{"id": 1, "action": {"type": "modifyHeaders", "requestHeaders": [{"header": "X-Probe", "operation": "set", "value": "secret"}]},
            "condition": {"urlFilter": "||127.0.0.1", "resourceTypes": ["main_frame"]}}], "removeRuleIds": [1]});
        rt.dynamic_call(&*app, "declarativeNetRequest.updateDynamicRules", &rule).await.unwrap();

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
