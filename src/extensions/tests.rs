use super::*;
use r3dbrowser_core::extensions::package::{Source, Staged};
use r3dbrowser_core::extensions::{api, deactivate, enable, events, install, remove, tabs};
use r3dbrowser_widgets::extensions::{dialogs::site_dialog, toolbar::action_menu};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

fn fixture(name: &str) -> Source {
    Source::Path(Path::new("tests/extensions").join(name))
}
async fn js(view: &WebView, code: &str) -> String {
    view.evaluate_javascript_future(code, None, None).await.unwrap().to_str().into()
}

async fn until(view: &WebView, code: &str, expected: &str) {
    let mut got = String::new();
    for _ in 0..150 {
        glib::timeout_future(Duration::from_millis(40)).await;
        got = js(view, code).await;
        if got == expected {
            return;
        }
    }
    panic!(
        "{code} got {got} instead of {expected}. Page state: {}",
        js(view, "JSON.stringify(document.documentElement.dataset)").await
    );
}

async fn run(view: &WebView, body: &str) -> String {
    let script = format!("try{{{body}}}catch(e){{return 'error:'+String(e)}}");
    events::timeout(
        async { Ok(view.call_async_javascript_function_future(&script, None, None, None).await?.to_str().to_string()) },
        10,
    )
    .await
    .unwrap()
}

pub(super) async fn screenshot(name: &str) {
    if let Ok(path) = std::env::var("R3D_EXTENSION_SCREENSHOT") {
        glib::timeout_future(Duration::from_millis(350)).await;
        let path = Path::new(&path).with_file_name(format!("r3d-extension-{name}.png"));
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-y",
                "-f",
                "x11grab",
                "-video_size",
                "1280x900",
                "-i",
                &std::env::var("DISPLAY").unwrap(),
                "-frames:v",
                "1",
                path.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(status.success());
    }
}

pub(super) fn answer(browser: &Rc<Browser>, response: &'static str) {
    let window = browser.window.clone();
    glib::spawn_future_local(async move {
        for _ in 0..80 {
            glib::timeout_future(Duration::from_millis(50)).await;
            if let Some(dialog) = window.visible_dialog().and_downcast::<adw::AlertDialog>()
                && dialog.has_response(response)
            {
                screenshot(response).await;
                dialog.set_close_response(response);
                dialog.close();
                return;
            }
        }
        panic!("Missing dialog for {response}");
    });
}

#[gtk::test]
#[ignore]
fn real_extensions() {
    // real_pages counts every descendant WebKit process. Even after dropping all views,
    // WebKit may cache spare processes for the next test. Keep the same headless display
    // and GTK test serialization, but give this fixture its own WebKit process pool.
    const CHILD: &str = "R3D_EXTENSION_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "extensions::tests::real_extensions", "--nocapture"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    adw::init().unwrap();
    let gtk_app = adw::Application::builder()
        .application_id("com.r3dwolfie.R3DBrowser.ExtensionTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    gtk_app.register(gio::Cancellable::NONE).unwrap();
    let data = tempfile::tempdir().unwrap();
    let server = soup::Server::builder().build();
    let hits = Rc::new(Cell::new(0));
    let count = hits.clone();
    server.add_handler(None, move |_, message, path, _| {
        if path == "/blocked-by-extension" {
            count.set(count.get() + 1)
        }
        let html = if path == "/test" {
            "<title>Test</title><body>Local page<iframe src='/frame'></iframe><img src='/blocked-by-extension'>"
        } else {
            "<body>Frame"
        };
        message.set_status(200, None);
        message.set_response(Some("text/html"), soup::MemoryUse::Copy, html.as_bytes());
    });
    server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
    let base = format!("http://127.0.0.1:{}", server.uris()[0].port());
    std::fs::create_dir(data.path().join("filters")).unwrap();
    std::fs::write(data.path().join("filters/updated"), "").unwrap();
    glib::MainContext::default().block_on(exercise(&gtk_app, data.path(), base, hits));
}

async fn exercise(gtk_app: &adw::Application, data: &Path, base: String, hits: Rc<Cell<i32>>) {
    let app = App::new(gtk_app, data);
    let browser = app.front();
    browser.window.present();
    while !app.ready.get() {
        glib::timeout_future(Duration::from_millis(10)).await;
    }
    let staged = Staged::prepare(data, fixture("probe")).unwrap();
    let id = staged.package.id.clone();
    install(&app, staged).await.unwrap();
    let rt = app.extensions.active.borrow()[&id].clone();
    assert!(!rt.filter_failed());
    glib::timeout_future(Duration::from_millis(200)).await;
    let bg = rt.background.borrow().clone().unwrap();
    until(&bg, "globalThis.installed", "install").await;
    install(&app, Staged::prepare(data, fixture("legacy")).unwrap()).await.unwrap();
    let worlds = Staged::prepare(data, fixture("worlds")).unwrap();
    let worlds_id = worlds.package.id.clone();
    install(&app, worlds).await.unwrap();
    browser.navigate(&format!("{base}/test"));
    let view = browser.current_view().unwrap();
    let tab = browser.current().unwrap().id;
    until(&view, "document.documentElement.dataset.result", &format!("ping42:{tab}")).await;
    until(&view, "document.documentElement.dataset.port", "echotest").await;
    until(&view, "document.documentElement.dataset.callback", "42").await;
    until(&view, "document.documentElement.dataset.changed", "local42").await;
    until(&view, "document.documentElement.dataset.legacy", "0").await;
    assert_eq!(js(&view, "document.documentElement.dataset.hello").await, "Hi World");
    assert_eq!(js(&view, "document.documentElement.dataset.first").await, "loading");
    assert_eq!(js(&view, "document.documentElement.dataset.invalid").await, "false");
    assert_eq!(js(&view, "frames[0].document.documentElement.dataset.hello").await, "Hi World");
    assert_eq!(js(&view, "getComputedStyle(document.body).color").await, "rgb(17, 34, 51)");
    assert_eq!(hits.get(), 0);
    until(&view, "document.documentElement.dataset.glob", "yes").await;
    assert_eq!(js(&view, "frames[0].document.documentElement.dataset.glob").await, "undefined");
    assert_eq!(js(&view, &format!("typeof window.webkit?.messageHandlers?.{}", rt.world)).await, "undefined");
    assert_eq!(js(&view, "typeof window.browser").await, "undefined");
    let forged = format!(
        "try{{await webkit.messageHandlers.{}.postMessage(JSON.stringify(['foreign','tabs.query',[{{}}]]));return false}}catch{{return true}}",
        rt.world
    );
    assert!(
        view.call_async_javascript_function_future(&forged, None, Some(&rt.world), None).await.unwrap().to_boolean()
    );
    until(&bg, "globalThis.updated", "complete").await;
    for field in ["committed", "domReady", "observed"] {
        until(&bg, &format!("globalThis.{field}"), &format!("{base}/test")).await;
    }
    until(&bg, "globalThis.completed", "200").await;
    assert_eq!(run(&view, "history.pushState({},'', '/history');return true").await, "true");
    until(&bg, "globalThis.pushed", &format!("{base}/history")).await;
    assert_eq!(
        run(&bg, "return (await browser.windows.getCurrent({populate:true})).tabs[0].id").await,
        tab.to_string()
    );
    assert_eq!(run(&bg,"return (await browser.webNavigation.getAllFrames({tabId:(await browser.tabs.query({active:true}))[0].id}))[0].url").await,format!("{base}/history"));
    assert_eq!(run(&bg, "return (await browser.storage.managed.get({enabled:true})).enabled").await, "true");
    let opened = "const w = await browser.windows.create({url:'popup.html',type:'popup',focused:false}); \
        await browser.tabs.remove(w.tabs[0].id); return w.id === (await browser.windows.getCurrent()).id && w.tabs[0].url";
    assert_eq!(run(&bg, opened).await, format!("r3dext://{id}/popup.html"), "a window's page opens in a tab");
    assert!(run(&bg, "await browser.storage.managed.set({enabled:true})").await.contains("read-only"));
    assert_eq!(run(&bg, "return (await browser.storage.local.getKeys()).includes('answer')").await, "true");
    assert_eq!(
        run(&bg, "const a = await browser.storage.local.get({answer:undefined,none:undefined,other:3});return [a.answer,a.none,a.other].join()").await,
        "42,,3"
    );
    assert_eq!(run(&bg, "return (await browser.runtime.getPlatformInfo()).os").await, "linux");
    assert_eq!(run(&bg, "return browser.runtime.getURL('./popup.html')").await, format!("r3dext://{id}/popup.html"));
    assert_eq!(run(&bg, "return await chrome.extension.isAllowedFileSchemeAccess()").await, "false");
    assert_eq!(run(&bg, "return await chrome.permissions.contains({origins:['http://127.0.0.1/foo*']})").await, "true");
    assert_eq!(run(&bg, "return await chrome.permissions.contains({origins:['*://127.0.0.1/*']})").await, "false");
    assert_eq!(
        run(&bg, "return (await browser.tabs.query({active:true,currentWindow:true}))[0].id").await,
        tab.to_string()
    );
    assert_eq!(run(&bg, &format!("return await browser.tabs.sendMessage({tab},'hi')")).await, "hi received");
    assert_eq!(run(&bg,&format!("return (await browser.scripting.executeScript({{target:{{tabId:{tab}}},func:(x)=>x+1,args:[2]}}))[0].result")).await,"3");
    assert_eq!(
        run(&bg, &format!("await browser.tabs.insertCSS({tab},{{code:'body {{background-color: red}}'}});return true"))
            .await,
        "true"
    );
    assert_eq!(js(&view, "getComputedStyle(document.body).backgroundColor").await, "rgb(255, 0, 0)");
    assert_eq!(run(&bg, &format!("return (await fetch('{base}/frame')).status")).await, "200");
    assert!(
        run(&bg, &format!("return (await fetch('{}/frame')).status", base.replace("127.0.0.1", "localhost")))
            .await
            .starts_with("error:")
    );
    assert_eq!(run(&bg, "return (await browser.commands.getAll())[0].name").await, "probe");
    assert_eq!(run(&bg, "return await browser.permissions.contains({permissions:['storage']})").await, "true");
    assert_eq!(
        run(&bg, "await browser.action.setBadgeText({text:'42'});return await browser.action.getBadgeText({})").await,
        "42"
    );
    assert_eq!(run(&bg,&format!("await browser.action.setTitle({{tabId:{tab},title:'This tab'}});return await browser.action.getTitle({{tabId:{tab}}})")).await,"This tab");
    assert_eq!(run(&bg, "return await browser.action.getTitle({})").await, "Page probe");
    assert_eq!(run(&bg, "await browser.action.setIcon({path:{32:'../icon.png'}});return true").await, "true");
    assert_eq!(rt.action.borrow()["icon"], json!({"32":"icon.png"}), "relative to the page that names it");
    assert_eq!(run(&bg,"await browser.action.setBadgeBackgroundColor({color:'#102030'});return (await browser.action.getBadgeBackgroundColor({})).join(',')").await,"16,32,48,255");
    assert!(run(&bg, "return await browser.tabs.captureVisibleTab({format:'png'})").await.contains("activeTab"));
    assert_eq!(run(&bg, "await browser.alarms.create('clock',{delayInMinutes:0.002});return true").await, "true");
    until(&bg, "globalThis.alarmName", "clock").await;
    assert_eq!(run(&bg,&format!("await browser.cookies.set({{name:'probe',value:'ok',url:'{base}/'}});return (await browser.cookies.get({{name:'probe',url:'{base}/'}})).value")).await,"ok");
    assert_eq!(run(&bg,"return await new Promise(r=>chrome.cookies.get({name:'test',url:'https://example.org/'},()=>r(!!chrome.runtime.lastError)))").await,"true");
    assert_eq!(
        run(
            &bg,
            "await browser.storage.session.set({only:17});return (await browser.storage.session.get('only')).only"
        )
        .await,
        "17"
    );
    // Content scripts read session storage unless the extension closes it to them.
    let content = async |code: &str| view.call_async_javascript_function_future(code, None, Some(&rt.world), None).await.unwrap().to_str().to_string();
    let read = "try { return String((await browser.storage.session.get('only')).only) } catch (e) { return 'closed' }";
    assert_eq!(content(read).await, "17");
    assert_eq!(content("return typeof browser.storage.session.setAccessLevel").await, "undefined");
    assert_eq!(run(&bg, "await browser.storage.session.setAccessLevel({accessLevel:'TRUSTED_CONTEXTS'});return true").await, "true");
    assert_eq!(content(read).await, "closed");
    assert_eq!(run(&bg, read).await, "17");
    assert!(run(&bg, "await browser.storage.session.setAccessLevel({accessLevel:'EVERYONE'})").await.starts_with("error:"));
    assert_eq!(run(&bg, "await chrome.storage.session.setAccessLevel({accessLevel:'TRUSTED_AND_UNTRUSTED_CONTEXTS'});return true").await, "true");
    assert_eq!(content(read).await, "17");
    // Changes to cookies are reported, on the sites the extension has access to.
    let listen = "globalThis.cookieChanges = []; browser.cookies.onChanged.addListener(c => \
        cookieChanges.push((c.removed ? '-' : '+') + c.cookie.name + '=' + c.cookie.value + ' ' + c.cause)); return true";
    assert_eq!(run(&bg, listen).await, "true");
    glib::timeout_future(Duration::from_millis(500)).await;
    let jar = app.session.cookie_manager().unwrap();
    jar.add_cookie_future(&soup::Cookie::new("elsewhere", "hidden", "localhost", "/", -1)).await.unwrap();
    assert_eq!(run(&bg, &format!("await browser.cookies.set({{name:'probe',value:'new',url:'{base}/'}});return true")).await, "true");
    until(&bg, "cookieChanges.join()", "-probe=ok overwrite,+probe=new explicit").await;
    assert_eq!(run(&bg, &format!("await browser.cookies.remove({{name:'probe',url:'{base}/'}});return true")).await, "true");
    until(&bg, "cookieChanges.join()", "-probe=ok overwrite,+probe=new explicit,-probe=new explicit").await;
    assert_eq!(run(&bg,"return await new Promise(r=>chrome.contextMenus.create({id:'one',title:'Probe'},()=>r(!chrome.runtime.lastError)))").await,"true");
    assert_eq!(rt.menus.borrow().len(), 1);
    assert_eq!(run(&bg, "await browser.contextMenus.removeAll();return true").await, "true");
    assert_eq!(
        run(&bg, "return typeof browser.notifications.create + ':' + typeof browser.webRequest").await,
        "function:object"
    );
    until(&view, "document.documentElement.dataset.publicScript", "undefined:ok").await;
    let worlds = app.extensions.active.borrow()[&worlds_id].clone();
    let page = worlds.page_view(&app, "options.html", None).unwrap();
    until(&page, "document.title", "Optional access").await;
    let clear = "return await browser.notifications.clear('absent')";
    assert!(run(&page, clear).await.starts_with("error:"));
    answer(&browser, "allow");
    assert_eq!(run(&page, "return await browser.permissions.request({permissions:['notifications']})").await, "true");
    assert_eq!(run(&page, clear).await, "false");
    assert_eq!(run(&page, "return await browser.permissions.remove({permissions:['notifications']})").await, "true");
    assert!(run(&page, clear).await.starts_with("error:"));
    drop(page);
    remove(&app, &worlds_id).await.unwrap();
    assert_eq!(js(&view, "window.pageProbe + ':' + window.copyProbe.enabled").await, "undefined:true");
    until(&view, "document.documentElement.dataset.module", "1.0:true").await;
    assert_eq!(js(&bg, "browser.runtime.getManifest().name").await, "Page Probe");
    assert_eq!(
        js(&bg, "navigator.userAgent.includes('Firefox/') && !navigator.userAgent.includes(' Safari/')").await,
        "true"
    );
    assert_eq!(run(&bg,&format!("return (await browser.scripting.executeScript({{target:{{tabId:{tab},allFrames:true}},func:async()=>location.pathname}})).map(f=>f.result).join(',')")).await,"/history,/frame");
    assert_eq!(run(&bg,&format!("const frames=await browser.webNavigation.getAllFrames({{tabId:{tab}}});const frameIds=[frames[1].frameId];return (await browser.scripting.executeScript({{target:{{tabId:{tab},frameIds}},func:()=>document.body.dataset.probe='child'}}))[0].frameId===frameIds[0]")).await,"true");
    assert_eq!(
        js(&view, "frames[0].document.body.dataset.probe+':'+document.body.dataset.probe").await,
        "child:undefined"
    );
    assert_eq!(run(&bg,&format!("return (await browser.scripting.executeScript({{world:'MAIN',target:{{tabId:{tab}}},func:()=>typeof chrome+':'+window.copyProbe.enabled}}))[0].result")).await,"undefined:true");
    assert_eq!(
        run(&bg, "return await browser.permissions.request({origins:['https://unrelated.test/*']})").await,
        "false"
    );
    assert!(
        run(
            &bg,
            &format!(
                "return await browser.scripting.executeScript({{target:{{tabId:{tab},frameIds:[]}},func:()=>true}})"
            )
        )
        .await
        .starts_with("error:")
    );
    assert_eq!(js(&bg, "browser.scripting.ExecutionWorld.MAIN").await, "MAIN");
    let css = format!(
        "await browser.scripting.insertCSS({{target:{{tabId:{tab},allFrames:true}},css:'body{{--probe:both}}'}});return true"
    );
    assert_eq!(run(&bg, &css).await, "true");
    assert_eq!(
        js(
            &view,
            "[window,frames[0]].map(w=>w.getComputedStyle(w.document.body).getPropertyValue('--probe')).join(',')"
        )
        .await,
        "both,both"
    );
    let grant = "return await browser.permissions.request({origins:['https://sub.example.org/only/this'],data_collection:['browsingActivity']})";
    answer(&browser, "deny");
    assert_eq!(run(&bg, grant).await, "false");
    answer(&browser, "allow");
    assert_eq!(run(&bg, grant).await, "true");
    assert_eq!(
        run(&bg, "return (await browser.permissions.getAll()).origins.includes('https://sub.example.org/*')").await,
        "true"
    );
    assert_eq!(
        run(&bg, "return (await browser.permissions.getAll()).data_collection.includes('browsingActivity')").await,
        "true"
    );
    assert_eq!(
        run(&bg, "return await browser.permissions.remove({data_collection:['browsingActivity']})").await,
        "true"
    );
    assert_eq!(
        run(&bg, "return await browser.permissions.contains({data_collection:['browsingActivity']})").await,
        "false"
    );
    assert!(
        run(&bg, "return await browser.tabs.create({url:'r3dext://other/secret.html'})").await.starts_with("error:")
    );
    let own_id =
        run(&bg, "return (await browser.tabs.create({url:browser.runtime.getURL('popup.html#test'),active:false})).id")
            .await
            .parse::<u32>()
            .unwrap();
    let owned = tabs::find(&*app, own_id).unwrap().1;
    assert!(owned.view.borrow().is_none());
    browser.select(&owned);
    let page = browser.current_view().unwrap();
    until(&page, "document.title", "Answer 42").await;
    assert_eq!(run(&page, "return (await browser.tabs.getCurrent()).id").await, own_id.to_string());
    assert_eq!(js(&page, "browser.runtime.id").await, id);
    assert_eq!(
        run(&page, &format!("return (await browser.tabs.update({own_id},{{url:'popup.html#other'}})).id")).await,
        own_id.to_string()
    );
    until(&browser.current_view().unwrap(), "location.hash", "#other").await;
    assert!(
        app.extensions.running().iter().filter(|r| r.id != id).all(|r| !r.links.bindings.borrow().iter().any(|b| b
            .view
            .upgrade()
            .as_ref()
            == Some(&page)))
    );
    assert!(!browser.session_json().to_string().contains("r3dext:"));
    browser.navigate(&format!("{base}/frame"));
    let plain = browser.current_view().unwrap();
    assert_ne!(page, plain);
    until(&plain, "document.readyState", "complete").await;
    assert_eq!(js(&plain, "typeof browser").await, "undefined");
    browser.tab_view().close_page(&owned.page);
    browser.new_tab();
    assert!(browser.current_view().is_none());
    browser.close_tab();
    app.change(|s| s.new_tab_extension = Some(id.clone()));
    browser.new_tab();
    until(&browser.current_view().unwrap(), "document.title", "Answer 42").await;
    browser.close_tab();
    browser.tab_view().set_selected_page(&tabs::find(&*app, tab).unwrap().1.page);
    let button = browser
        .extension_bar
        .observe_children()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|o| o.downcast::<gtk::Widget>().ok())
        .find(|w| w.widget_name() == id)
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(run(&bg,"browser.notifications.onClicked.addListener(id=>globalThis.openedNotice=id);return await browser.notifications.create('probe',{title:'Probe',message:'Test'})").await,"probe");
    let target = rt.notifications.borrow()["probe"].to_variant();
    app.gtk.activate_action("extension-notification", Some(&target));
    until(&bg, "globalThis.openedNotice", "probe").await;
    assert!(rt.notifications.borrow().is_empty());
    for props in [
        json!({"id":"group","contexts":["action"],"title":"Preferences"}),
        json!({"id":"option","parentId":"group","contexts":["action"],"type":"radio","title":"Show labels"}),
        json!({"id":"separator","contexts":["action"],"type":"separator"}),
        json!({"id":"toggle","contexts":["browser_action"],"type":"checkbox","title":"Enable for this site"}),
    ] {
        rt.menu_call("contextMenus.create", &json!([props])).unwrap();
    }
    assert!(rt.menu_call("contextMenus.update", &json!(["group",{"parentId":"option"}])).is_err());
    assert_eq!(run(&bg,"browser.contextMenus.onClicked.addListener(info=>globalThis.choice=info.menuItemId+':'+info.checked);return true").await,"true");
    action_menu(&app, &browser, &rt, &button);
    let menu = button.last_child().and_downcast::<gtk::Popover>().unwrap();
    screenshot("action-menu").await;
    let rows = menu.child().unwrap();
    let item = rows
        .observe_children()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|c| c.downcast::<gtk::Button>().ok())
        .find(|b| b.label().as_deref() == Some("Enable for this site"))
        .unwrap();
    item.emit_clicked();
    until(&bg, "globalThis.choice", "toggle:true").await;
    rt.menu_call("contextMenus.remove", &json!(["group"])).unwrap();
    assert_eq!(rt.menus.borrow().len(), 2);
    rt.menu_call("contextMenus.removeAll", &json!([])).unwrap();
    button.emit_clicked();
    let popover = button.last_child().unwrap().downcast::<gtk::Popover>().unwrap();
    let popup = popover.child().unwrap().downcast::<WebView>().unwrap();
    until(&popup, "document.title", "Answer 42").await;
    assert_eq!(
        run(
            &popup,
            "return (await browser.tabs.captureVisibleTab({format:'png'})).startsWith('data:image/png;base64,iVBOR')"
        )
        .await,
        "true"
    );
    assert_eq!(js(&popup, "typeof globalThis.unsafe").await, "undefined");
    assert_eq!(
        run(&popup, "return (await (await fetch(browser.runtime.getURL('secret.txt'))).text()).trim()").await,
        "private"
    );
    assert_eq!(run(&popup, "return browser.runtime.getManifest().version").await, "1.0");
    screenshot("popup").await;
    popover.popdown();
    drop(popup);
    drop(popover);
    for (file, want) in [("secret.txt", "denied"), ("public.txt", "public")] {
        assert_eq!(
            run(
                &view,
                &format!(
                    "try{{return (await (await fetch('r3dext://{id}/{file}')).text()).trim()}}catch{{return 'denied'}}"
                )
            )
            .await,
            want
        );
    }
    let frame = format!(
        r#"const f=document.createElement('iframe');
        f.src='r3dext://{id}/public.html';
        const result=new Promise(resolve=>{{
            window.addEventListener('message',e=>{{if(e.source===f.contentWindow)resolve(e.data)}});
            setTimeout(()=>resolve('timeout'),3000);
        }});
        document.body.append(f);
        return result;"#
    );
    assert_eq!(run(&view, &frame).await, "frame:undefined:undefined");
    assert_eq!(run(&bg, "return !!(await WebAssembly.compile(new Uint8Array([0,97,115,109,1,0,0,0])))").await, "true");
    assert!(run(&bg, "return eval('1')").await.starts_with("error:"));
    assert_eq!(run(&bg,"browser.windows.onCreated.addListener(w=>globalThis.opened=w.id); browser.windows.onRemoved.addListener(id=>globalThis.closedId=id);return true").await,"true");
    let extra = app.open_window(false);
    extra.window.present();
    until(&bg, "globalThis.opened", &shared::Window::id(&*extra).to_string()).await;
    extra.window.close();
    until(&bg, "globalThis.closedId===opened", "true").await;
    let private = app.open_window(true);
    private.new_tab();
    assert!(private.current_view().is_none());
    private.open(&format!("{base}/private"), true);
    let private_view = private.current_view().unwrap();
    until(&private_view, "document.body?.innerText", "Frame").await;
    assert_eq!(js(&private_view, "JSON.stringify(document.documentElement.dataset)").await, "{}");
    assert_eq!(run(&bg, "return (await browser.tabs.query({})).length").await, "1");
    assert_eq!(run(&bg,"const t=await browser.tabs.create({active:false,url:'https://example.org'});await browser.tabs.update(t.id,{pinned:true});const r=await browser.tabs.get(t.id);await browser.tabs.remove(t.id);return r.pinned").await,"true");
    until(&bg, "!!globalThis.createdTab && createdTab===removedTab", "true").await;
    assert_eq!(run(&bg, "await browser.action.setPopup({popup:''});return true").await, "true");
    let button = browser
        .extension_bar
        .observe_children()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|o| o.downcast::<gtk::Widget>().ok())
        .find(|w| w.widget_name() == id)
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    button.emit_clicked();
    until(&bg, "globalThis.clicked", &tab.to_string()).await;
    assert_eq!(run(&bg, "await browser.runtime.openOptionsPage();return true").await, "true");
    let options_view = browser
        .window
        .visible_dialog()
        .unwrap()
        .child()
        .unwrap()
        .downcast::<adw::ToolbarView>()
        .unwrap()
        .content()
        .unwrap()
        .downcast::<WebView>()
        .unwrap();
    until(&options_view, "document.title", "Answer 42").await;
    screenshot("options").await;
    drop(options_view);
    browser.window.visible_dialog().unwrap().close();
    glib::timeout_future(Duration::from_millis(400)).await;
    let (site, _) = site_dialog(&rt.name);
    answer(&browser, "cancel");
    assert_eq!(site.choose_future(Some(&browser.window)).await, "cancel");
    crate::preferences::open(&browser, "extensions");
    glib::timeout_future(Duration::from_millis(800)).await;
    screenshot("manager").await;
    assert_eq!(run(&bg,"globalThis.rejectProbe=()=>({cancel:true});browser.webRequest.onBeforeRequest.addListener(rejectProbe,{urls:['http://127.0.0.1/cancel-me*'],types:['xmlhttprequest']},['blocking']);return true").await,"true");
    for _ in 0..100 {
        if rt.dynamic.cancel.borrow().is_some() {
            break;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    assert!(rt.dynamic.cancel.borrow().is_some());
    view.load_uri(&format!("{base}/excluded"));
    until(&view, "location.pathname+':'+document.readyState", "/excluded:complete").await;
    assert!(run(&view, "return (await fetch('/cancel-me')).status").await.starts_with("error:"));
    assert_eq!(run(&bg, "browser.webRequest.onBeforeRequest.removeListener(rejectProbe);return true").await, "true");
    for _ in 0..100 {
        if rt.dynamic.cancel.borrow().is_none() {
            break;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    assert_eq!(run(&view, "return (await fetch('/cancel-me')).status").await, "200");
    assert_eq!(js(&view, "typeof document.documentElement.dataset.first").await, "undefined");
    assert_eq!(js(&view, "document.documentElement.dataset.glob").await, "undefined");
    view.load_uri(&format!("{}/forbidden", base.replace("127.0.0.1", "localhost")));
    until(&view, "location.pathname+':'+document.readyState", "/forbidden:complete").await;
    assert!(
        run(&bg, &format!("return await browser.tabs.executeScript({tab},{{code:'document.title=1'}})"))
            .await
            .contains("host permission")
    );
    assert_eq!(run(&bg, "return await browser.storage.local.get('missing').then(r=>Object.keys(r).length)").await, "0");
    let register = "await browser.scripting.registerContentScripts([{id:'ok',matches:['http://127.0.0.1/*'],js:['./dynamic.js']}]);return true";
    assert!(run(&bg, &register.replace("127.0.0.1", "localhost")).await.contains("host permission"));
    assert_eq!(run(&bg, register).await, "true");
    assert!(run(&bg, register).await.contains("Duplicate"));
    assert_eq!(run(&bg,"await browser.scripting.updateContentScripts([{id:'ok',runAt:'document_end'}]);return (await browser.scripting.getRegisteredContentScripts())[0].runAt").await,"document_end");
    let block = "await browser.declarativeNetRequest.updateDynamicRules({addRules:[{id:2,action:{type:'block'},condition:{urlFilter:'dynamic-probe',resourceTypes:['xmlhttprequest']}}]});return true";
    assert_eq!(run(&bg, block).await, "true");
    assert!(run(&bg, &block.replace("id:2", "id:3").replace("block", "redirect")).await.starts_with("error:"));
    assert_eq!(run(&bg, "return (await browser.declarativeNetRequest.getDynamicRules()).length").await, "1");
    let request = "return (await fetch('/dynamic-probe')).status";
    assert!(run(&view, request).await.starts_with("error:"));
    assert_eq!(run(&bg, "await browser.scripting.registerContentScripts([{id:'main',matches:['http://127.0.0.1/*'],js:['main.js'],world:'MAIN',allFrames:true,persistAcrossSessions:false}]);return true").await,"true");
    let weak = bg.downgrade();
    drop(bg);
    rt.stop_background();
    assert!(rt.background.borrow().is_none());
    glib::timeout_future(Duration::from_millis(150)).await;
    assert!(weak.upgrade().is_none(), "background view survived shutdown");
    view.load_uri(&format!("{base}/test"));
    until(&view, "document.documentElement.dataset.result", &format!("ping42:{tab}")).await;
    until(&view, "document.documentElement.dataset.registered", "1.0").await;
    until(&view, "window.mainProbe+':'+frames[0].mainProbe", "undefined:undefined").await;
    assert_eq!(js(&view, "[window,frames[0]].every(w=>Object.hasOwn(w,'mainProbe'))").await, "true");
    enable(&app, &id, false).await;
    assert!(app.settings.borrow().disabled_extensions.contains(&id));
    assert!(app.settings.borrow().new_tab_extension.is_none());
    // The old page answers until the reload replaces it, so it is marked first.
    js(&view, "window.old = 'old'").await;
    view.reload();
    until(&view, "window.old || document.readyState", "complete").await;
    assert_eq!(js(&view, "typeof document.documentElement.dataset.result").await, "undefined");
    let controlled = browser.add_tab(&format!("{base}/test"), "Controlled", None);
    controlled.mark_controlled();
    browser.select(&controlled);
    let controlled_view = browser.current_view().unwrap();
    until(&controlled_view, "document.readyState", "complete").await;
    enable(&app, &id, true).await;
    let restarted = app.extensions.active.borrow()[&id].clone();
    assert!(restarted.background.borrow().is_none());
    let options = restarted.page_view(&app, "popup.html", None).unwrap();
    until(&options, "document.title", "Answer 42").await;
    assert_eq!(run(&options, "return Object.keys(await browser.storage.session.get()).length").await, "0");
    assert!(tabs::find(&*app, controlled.id).is_none());
    assert_eq!(run(&options, "return (await browser.tabs.query({})).length").await, "1");
    assert_eq!(run(&options, "return (await browser.windows.getCurrent({populate:true})).tabs.length").await, "1");
    assert!(run(&options, "return await browser.tabs.executeScript({code:'true'})").await.starts_with("error:"));
    controlled_view.reload();
    until(&controlled_view, "document.readyState", "complete").await;
    assert_eq!(js(&controlled_view, "JSON.stringify(document.documentElement.dataset)").await, "{}");
    assert!(restarted.allows("https://sub.example.org/"));
    assert!(!restarted.allows("https://another.example.org/"));
    assert!(!restarted.links.bindings.borrow().iter().any(|b| b.tab == Some(controlled.id)));
    browser.tab_view().close_page(&controlled.page);
    assert_eq!(run(&options, "return (await browser.scripting.getRegisteredContentScripts())[0].id").await, "ok");
    assert_eq!(run(&options, "return (await browser.declarativeNetRequest.getDynamicRules())[0].id").await, "2");
    assert_eq!(run(&options,"await browser.declarativeNetRequest.updateDynamicRules({removeRuleIds:[2]});await browser.scripting.unregisterContentScripts({ids:['ok']});return true").await,"true");
    assert_eq!(run(&view, request).await, "200");
    install(&app, Staged::prepare(data, fixture("probe")).unwrap()).await.unwrap();
    let updated = app.extensions.active.borrow()[&id].clone();
    updated.wake(&app).await.unwrap();
    let updated_bg = updated.background.borrow().clone().unwrap();
    until(&updated_bg, "globalThis.installed", "update").await;
    answer(&browser, "allow");
    assert!(updated.grant_site(&app, &Some(browser.window.clone().upcast()), "http://localhost").await.unwrap());
    let granted_bg = updated.background.borrow().clone().unwrap();
    view.load_uri(&format!("{}/test", base.replace("127.0.0.1", "localhost")));
    until(&view, "location.hostname+':'+document.readyState", "localhost:complete").await;
    let frames = format!("return (await browser.webNavigation.getAllFrames({{tabId:{tab}}})).length");
    assert_eq!(run(&granted_bg, &frames).await, "2");
    updated.reset_access(&app).await;
    assert!(!updated.enabled.get());
    assert!(!app.extensions.active.borrow()[&id].allows("https://sub.example.org/"));
    remove(&app, &id).await.unwrap();
    assert!(!app.settings.borrow().extension_grants.contains_key(&id));
    assert!(!rt.dir.exists());
    assert!(!api::storage_path(&*app, &id).exists());
    for active in app.extensions.running() {
        deactivate(&app, &active.id);
    }
    private.window.close();
    browser.window.close();
    glib::timeout_future(Duration::from_millis(150)).await;
}
