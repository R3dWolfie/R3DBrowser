//! Opt-in AMO smoke test. Run via scripts/extension-compat.sh only.
use super::*;
use anyhow::ensure;
use r3dbrowser_core::extensions::package::{Source, Staged, strings};
use r3dbrowser_core::extensions::{SHIM, deactivate, events, install};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

// Capture diagnostics as they happen, including subframes and pages that later hang.
// No API arguments, storage, field contents, or response bodies are collected.
thread_local! {
    static LOG: RefCell<HashMap<u64, Vec<String>>> = RefCell::default();
}
pub(super) fn record(view: &WebView, item: &Value) {
    let Some(item) = item.as_str() else { return };
    let id = view.page_id();
    LOG.with_borrow_mut(|log| {
        let entries = log.entry(id).or_default();
        if item.len() <= 1024 && entries.len() < 200 && !entries.iter().any(|s| s == item) {
            entries.push(item.to_owned());
        }
    });
}

pub(super) fn instrument(source: &str, config: Value) -> String {
    let source = source.replace("globalThis.chrome = globalThis.browser = ext;",include_str!("compat.js"))
        .replace("bridge.postMessage(JSON.stringify([key, method, args]))",
          "bridge.postMessage(JSON.stringify([key, method, args])).catch(e=>{record('rejected',method+' '+e); throw e})")
        .replace("catch (e) { reply(null, String(e)); }","catch (e) { record('listener',e); reply(null, String(e)); }");
    format!("({source})({config});")
}

#[test]
fn diagnostics_cover_the_live_shim() {
    let source = SHIM;
    assert!(!source.contains("diagnostic"));
    let test = instrument(source, json!({}));
    for hook in ["record('rejected'", "record('listener'", "record(\"missing\"", "trace(ext)"] {
        assert!(test.contains(hook), "Missing diagnostics hook {hook}");
    }
}

async fn pause(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await
}

async fn eval(view: &WebView, world: Option<&str>, code: &str) -> Value {
    events::timeout(
        async {
            let val = view.call_async_javascript_function_future(code, None, world, None).await?;
            Ok(serde_json::from_str(&val.to_json(0).context("No value")?)?)
        },
        5,
    )
    .await
    .unwrap_or_else(|e| json!({"error":e.to_string()}))
}

async fn wait_loaded(view: &WebView) {
    for _ in 0..100 {
        pause(100).await;
        if !view.is_loading() {
            break;
        }
    }
}

async fn inspect(view: &WebView, world: Option<&str>) -> Value {
    let code = "return {origin:location.origin,state:document.readyState,
        visibleText:document.body?.innerText.length,controls:document.querySelectorAll('button,input,select').length}";
    let mut result = eval(view, world, code).await;
    let id = view.page_id();
    result["events"] = LOG.with_borrow(|log| json!(log.get(&id).cloned().unwrap_or_default()));
    result
}

const FRENCH: &str = "<!doctype html><html lang=fr><meta charset=utf-8><title>Une page en fran\u{e7}ais</title>
<h1>Le renard et le corbeau</h1><p>Ma\u{ee}tre Corbeau, sur un arbre perch\u{e9}, tenait en son bec un fromage.
Ma\u{ee}tre Renard, par l'odeur all\u{e9}ch\u{e9}, lui tint \u{e0} peu pr\u{e8}s ce langage.</p>
<p>Apprenez que tout flatteur vit aux d\u{e9}pens de celui qui l'\u{e9}coute.</p>";

#[gtk::test]
#[ignore]
fn amo() {
    let Ok(slug) = std::env::var("R3D_CASE") else { return };
    adw::init().unwrap();
    let gtk = adw::Application::builder()
        .application_id("com.r3dwolfie.R3DBrowser.Compat")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    gtk.register(gio::Cancellable::NONE).unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::create_dir(data.path().join("filters")).unwrap();
    std::fs::write(data.path().join("filters/updated"), "").unwrap();
    let mut report =
        json!({"slug":slug,"effect":null,"date":glib::DateTime::now_utc().unwrap().format("%F").unwrap().as_str()});
    if let Err(e) = glib::MainContext::default().block_on(exercise(&gtk, data.path(), &slug, &mut report)) {
        report["error"] = json!(format!("{e:#}"));
    }
    println!("COMPAT {report}");
}

fn open_popup(browser: &Rc<Browser>, rt: &Runtime) -> Result<Option<WebView>> {
    let props = rt.properties(browser.current().map(|t| t.id));
    if props["popup"] == "" {
        return Ok(None);
    }
    let button = browser
        .extension_bar
        .observe_children()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|o| o.downcast::<gtk::Button>().ok())
        .find(|b| b.widget_name() == rt.id)
        .context("Missing toolbar button")?;
    ensure!(button.is_sensitive(), "Action disabled");
    button.emit_clicked();
    let popover = button.last_child().and_downcast::<gtk::Popover>().context("Popup did not open")?;
    Ok(Some(popover.child().and_downcast::<WebView>().context("No popup view")?))
}

fn open_options(browser: &Rc<Browser>, rt: &Rc<Runtime>) -> Result<Option<WebView>> {
    if rt.options().is_none() {
        return Ok(None);
    }
    browser.app.show_options(rt, None)?;
    let dialog = browser.window.visible_dialog().context("Options did not open")?;
    let bar = dialog.child().and_downcast::<adw::ToolbarView>().context("Missing options toolbar")?;
    Ok(Some(bar.content().and_downcast::<WebView>().context("No options view")?))
}

async fn exercise(gtk: &adw::Application, data: &Path, slug: &str, out: &mut Value) -> Result<()> {
    let app = App::new(gtk, data);
    app.change(|s| {
        s.block_ads = false;
        s.scheme = crate::settings::Scheme::Light
    });
    let browser = app.front();
    browser.window.present();
    while !app.ready.get() {
        pause(20).await
    }
    const TRACKER: &str = "try { await fetch('https://www.google-analytics.com/analytics.js',{mode:'no-cors',credentials:'omit',referrerPolicy:'no-referrer',cache:'no-store'}); return true; } catch {return false}";
    let blocking = matches!(slug, "privacy-badger17" | "ublock-origin");
    if blocking || slug == "darkreader" {
        browser.navigate("https://example.com/");
        let control = browser.current_view().context("No control tab")?;
        wait_loaded(&control).await;
        out["baseline"] = eval(
            &control,
            None,
            if blocking { TRACKER } else { "return getComputedStyle(document.documentElement).backgroundColor" },
        )
        .await;
    }
    let dir = data.to_owned();
    let path = std::env::var("R3D_XPI")?;
    let staged = gio::spawn_blocking(move || Staged::prepare(&dir, Source::Path(path.into())))
        .await
        .map_err(|_| anyhow::anyhow!("Package worker failed"))?
        .context("install")?;
    let id = staged.package.id.clone();
    out["version"] = staged.package.manifest["version"].clone();
    install(&app, staged).await.context("install")?;
    let rt = app.extensions.active.borrow()[&id].clone();
    out["installed"] = json!(true);
    out["warnings"] = json!(rt.warnings);
    pause(1400).await;
    if matches!(slug, "refined-github-" | "return-youtube-dislikes") {
        super::tests::answer(&browser, "allow");
        out["consent"] = if slug == "refined-github-" {
            json!(rt.grant_site(&app, &Some(browser.window.clone().upcast()), "https://refined-github.github.io").await?)
        } else {
            rt.permissions(&app, "permissions.request", &json!({"data_collection":["browsingActivity"]})).await?
        };
    }
    let bg = rt.background.borrow().clone();
    if bg.is_some() {
        let seed = match slug {
            "styl-us" => {
                r#"return await browser.runtime.sendMessage({TDM:1,data:{method:'invokeAPI',path:'styles.install',args:[{name:'Probe',enabled:true,sections:[{domains:['example.com'],code:'body { border-top: 17px solid rgb(4, 5, 6) !important; }'}]}]}}).then(x=>x?.error?.message || !!x)"#
            }
            "violentmonkey" => {
                r#"const install=(name,world,grant,script)=>browser.runtime.sendMessage({cmd:'ParseScript',data:{code:`// ==UserScript==\n// @name R3D ${name}\n// @match https://example.com/*\n${grant}\n// @inject-into ${world}\n// ==/UserScript==\n${script}`}});
                const content=await install('Probe','content','// @grant none','document.documentElement.dataset.vmProbe="yes"');
                const page=await install('Page','page','// @grant none','window.vmProbe="yes"');
                const storage=await install('Storage','content','// @grant GM_setValue\n// @grant GM_getValue\n// @grant GM_registerMenuCommand','const n=GM_getValue("opens",0)+1;GM_setValue("opens",n);document.documentElement.dataset.vmStorage=n;GM_registerMenuCommand("Probe menu",()=>{document.documentElement.dataset.vmCommand="clicked"})');
                return !!(page&&content&&storage)"#
            }
            _ => "",
        };
        if !seed.is_empty() {
            let sender = rt.page_view(&app, rt.options().context("Probe needs an options page")?, None)?;
            pause(1500).await;
            out["seed"] = eval(&sender, None, seed).await;
        }
    }
    let server = soup::Server::builder().build();
    let login;
    let url = match slug {
        "bitwarden-password-manager" => {
            server.add_handler(None, |_, msg, _, _| {
                msg.set_status(200, None);
                msg.set_response(Some("text/html"), soup::MemoryUse::Copy,
                    b"<title>Local login</title><form onsubmit='return false'><label>User <input autocomplete=username></label><label>Password <input type=password autocomplete=current-password></label></form>");
            });
            server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY)?;
            login = format!("http://127.0.0.1:{}/", server.uris()[0].port());
            &login
        }
        "kagi-translate" => {
            server.add_handler(None, |_, msg, _, _| {
                msg.set_status(200, None);
                msg.set_response(Some("text/html; charset=utf-8"), soup::MemoryUse::Copy, FRENCH.as_bytes());
            });
            server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY)?;
            login = format!("http://127.0.0.1:{}/", server.uris()[0].port());
            &login
        }
        "sponsorblock" => "https://www.youtube.com/watch?v=b-MVZQAdhwE",
        "return-youtube-dislikes" | "enhancer-for-youtube" => "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        "refined-github-" => "https://github.com/refined-github/refined-github",
        "clearurls" => "https://example.com/?utm_source=r3d",
        _ => "https://example.com/",
    };
    browser.open(url, true);
    let view = browser.current_view().context("No tab")?;
    wait_loaded(&view).await;
    if slug == "bitwarden-password-manager" {
        eval(&view, None, "document.querySelector('input[type=password]').focus();return true").await;
        pause(1000).await;
        out["autofill"]=eval(&view,Some(&rt.world),"return {form:document.title==='Local login',injected:!!window.bitwardenAutofillInit,monitoring:!!window.bitwardenAutofillInit?.isMonitoring,offer:!!document.querySelector('iframe')}").await;
    }
    if slug == "violentmonkey" {
        pause(1200).await;
        out["firstOpen"] = eval(&view, None, "return document.documentElement.dataset.vmStorage||null").await;
        view.reload();
        wait_loaded(&view).await;
    }
    if slug == "languagetool" {
        eval(&view,None,"const t=document.createElement('textarea');t.rows=6;t.cols=60;document.body.prepend(t);t.focus();document.execCommand('insertText',false,'This are a simple test sentence.');return true").await;
    }
    pause(if url.contains("youtube") { 5500 } else { 1600 }).await;
    if slug == "kagi-translate" {
        // What its own shortcut does. Signed out, the extension answers with its sign-in notice.
        rt.event(&app, "commands.onCommand", json!(["translate_page"]));
        pause(4000).await;
        super::tests::screenshot("kagi-translate").await;
    }
    if slug == "enhancer-for-youtube" {
        out["main"]=eval(&view,None,"return [!!window.efyt,!!window.efyt_loaded,!!window.efyt_prefs,document.querySelectorAll('script[src^=r3dext],.efyt-control-bar').length]").await;
    }
    out["page"]=eval(&view,None,"return {host:location.hostname,example:document.title==='Example Domain',video:!!document.querySelector('video'),repo:!!document.querySelector('meta[name=octolytics-dimension-repository_id]')}").await;
    let check = match slug {
        "darkreader" => {
            "return !!document.querySelector('style.darkreader') && getComputedStyle(document.documentElement).backgroundColor.match(/\\d+/g).slice(0,3).every(n=>Number(n)<100)"
        }
        "kagi-translate" => "return !!document.querySelector('#kagi-translate-toast')",
        "styl-us" => "return getComputedStyle(document.body).borderTop==='17px solid rgb(4, 5, 6)'",
        "violentmonkey" => "return window.vmProbe==='yes' && document.documentElement.dataset.vmProbe==='yes'",
        "clearurls" => "return !location.search.includes('utm_source')",
        "languagetool" => "return !!document.querySelector('lt-toolbar,lt-highlighter,lt-mirror')",
        "refined-github-" => "return !!document.querySelector('[class*=rgh-], [id^=rgh-]')",
        "enhancer-for-youtube" => "return !!document.querySelector('.efyt-control-bar,#efyt-control-bar,[id^=efyt-]')",
        "return-youtube-dislikes" => "return !!document.querySelector('#ryd-wrapper,#ryd-bar-container')",
        _ => "return null",
    };
    out["effect"] = eval(&view, None, check).await;
    if slug == "violentmonkey" {
        out["secondOpen"] = eval(&view, None, "return document.documentElement.dataset.vmStorage||null").await;
        out["menuCount"] = json!(rt.menus.borrow().len());
    }
    if slug == "refined-github-" {
        out["initialized"] = eval(&view, None, "return document.documentElement.hasAttribute('refined-github')").await;
    }
    if slug == "darkreader" {
        out["backgroundColor"] =
            eval(&view, None, "return getComputedStyle(document.documentElement).backgroundColor").await;
    }
    if blocking {
        let loaded = eval(&view, None, TRACKER).await;
        out["effect"] =
            if out["baseline"] == true && loaded.is_boolean() { json!(loaded == false) } else { Value::Null };
        out["trackerLoaded"] = loaded;
    }
    if slug == "new-tab-override" {
        app.change(|s| s.new_tab_extension = Some(id.clone()));
        browser.open("", true);
        pause(3000).await;
        if let Some(v) = browser.current_view() {
            out["newtab"] = inspect(&v, None).await;
            super::tests::screenshot("newtab").await;
        }
        pause(1000).await;
        out["effect"] = json!(
            browser.current_view().and_then(|v| v.uri()).is_some_and(|u| u.starts_with(&format!("r3dext://{id}/")))
        );
    }
    if slug == "new-tab-override" && out["effect"] == true {
        let settings = browser.current_view().context("Missing new tab")?;
        eval(&settings,None,"await browser.storage.local.set({type:'custom_url',url:'https://example.com/',focus_website:false});return true").await;
        browser.new_tab();
        for _ in 0..80 {
            pause(100).await;
            if browser.current_view().and_then(|v| v.uri()).as_deref() == Some("https://example.com/") {
                break;
            }
        }
        let target = browser.current_view().context("Missing custom site")?;
        wait_loaded(&target).await;
        out["custom"] = eval(
            &target,
            None,
            "return location.host==='example.com' && document.title==='Example Domain' && typeof browser==='undefined'",
        )
        .await;
    }
    out["content"] = inspect(&view, Some(&rt.world)).await;
    for kind in ["popup", "options"] {
        let page = if kind == "popup" { open_popup(&browser, &rt) } else { open_options(&browser, &rt) };
        let page = match page {
            Ok(Some(v)) => v,
            Ok(None) => {
                out[kind] = json!("not declared");
                continue;
            }
            Err(e) => {
                out[kind] = json!({"error":e.to_string()});
                continue;
            }
        };
        wait_loaded(&page).await;
        pause(if slug == "bitwarden-password-manager" { 10000 } else { 1700 }).await;
        if slug == "bitwarden-password-manager" && kind == "popup" {
            eval(
                &page,
                None,
                "document.querySelector('#default-password-manager-prompt_button_skip-for-now')?.click();return true",
            )
            .await;
            pause(1500).await;
            out["welcome"] = eval(
                &page,
                None,
                "const b=document.querySelector('#welcome-page_button_log-in');b?.click();return !!b",
            )
            .await;
            pause(2000).await;
        }
        if std::env::var_os("R3D_EXTENSION_SCREENSHOT").is_some() {
            super::tests::screenshot(&format!("{slug}-{kind}")).await;
        }
        out[kind] = inspect(&page, None).await;
        if slug == "violentmonkey" && kind == "popup" {
            eval(&page,None,"const n=[...document.querySelectorAll('*')].find(x=>x.cmd && x.textContent.includes('Probe menu')); if(n) for (const type of ['mousedown','mouseup','click']) n.dispatchEvent(new MouseEvent(type,{bubbles:true}));return !!n").await;
            pause(500).await;
            out["command"] = eval(&view, None, "return document.documentElement.dataset.vmCommand==='clicked'").await;
        }
        if kind == "popup" {
            let probe = match slug {
                "bitwarden-password-manager" => {
                    "return /email/i.test(document.body.innerText) && !!document.querySelector('input')"
                }
                "tab-manager-plus-for-firefox" => {
                    "return /Example Domain|example.com/i.test(document.body.innerText + [...document.querySelectorAll('[title]')].map(n=>n.title).join())"
                }
                _ => "",
            };
            if !probe.is_empty() {
                out["effect"] = eval(&page, None, probe).await
            }
        }
        if let Some(pop) = page.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
            pop.popdown();
        }
        if let Some(dialog) = page.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
            dialog.close();
        }
    }
    out["background"] = match bg {
        Some(bg) => inspect(&bg, None).await,
        None if rt.background_path().is_some() => json!({"error":"Background did not start"}),
        None => json!("not declared"),
    };
    if slug == "sponsorblock" {
        let received = json!(strings(&out["background"]["events"]).any(|s| s == "received segments"));
        out["effect"] = received;
    }
    // A consent screen or network error is not evidence that a content script failed.
    let control = match slug {
        "refined-github-" => "repo",
        "sponsorblock" | "return-youtube-dislikes" | "enhancer-for-youtube" => "video",
        "new-tab-override" | "bitwarden-password-manager" | "kagi-translate" => "",
        _ => "example",
    };
    if !control.is_empty() && out["page"][control] != true && !(slug == "sponsorblock" && out["effect"] == true) {
        out["effect"] = Value::Null;
        out["error"] = json!("Target page did not load as expected");
    }
    if out["effect"].is_object() {
        out["error"] = out["effect"]["error"].clone();
        out["effect"] = Value::Null;
    }
    deactivate(&app, &id);
    browser.window.close();
    Ok(())
}
