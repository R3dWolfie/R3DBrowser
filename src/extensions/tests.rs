use super::*;
use package::{Source, Staged};
use std::path::Path;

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
    assert!(run(&bg, "await browser.storage.managed.set({enabled:true})").await.contains("read-only"));
    assert_eq!(run(&bg, "return (await browser.storage.local.getKeys()).includes('answer')").await, "true");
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
    assert_eq!(run(&bg,"return await new Promise(r=>chrome.contextMenus.create({id:'one',title:'Probe'},()=>r(!chrome.runtime.lastError)))").await,"true");
    assert_eq!(rt.menus.borrow().len(), 1);
    assert_eq!(run(&bg, "await browser.contextMenus.removeAll();return true").await, "true");
    assert_eq!(
        run(&bg, "return typeof browser.notifications.create + ':' + typeof browser.webRequest").await,
        "function:object"
    );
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
    until(&bg, "globalThis.opened", &tabs::window_id(&extra).to_string()).await;
    extra.window.close();
    until(&bg, "globalThis.closedId===opened", "true").await;
    let private = app.open_window(true);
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
    crate::preferences::open(&browser, "extensions");
    glib::timeout_future(Duration::from_millis(800)).await;
    screenshot("manager").await;
    view.load_uri(&format!("{base}/excluded"));
    until(&view, "location.pathname+':'+document.readyState", "/excluded:complete").await;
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
    let weak = bg.downgrade();
    drop(bg);
    rt.stop_background();
    assert!(rt.background.borrow().is_none());
    glib::timeout_future(Duration::from_millis(150)).await;
    assert!(weak.upgrade().is_none(), "background view survived shutdown");
    view.load_uri(&format!("{base}/test"));
    until(&view, "document.documentElement.dataset.result", &format!("ping42:{tab}")).await;
    until(&view, "document.documentElement.dataset.registered", "1.0").await;
    enable(&app, &id, false).await;
    assert!(app.settings.borrow().disabled_extensions.contains(&id));
    view.reload();
    until(&view, "document.readyState", "complete").await;
    assert_eq!(js(&view, "typeof document.documentElement.dataset.result").await, "undefined");
    let controlled = browser.add_tab(&format!("{base}/test"), "Controlled", None);
    controlled.mark_controlled();
    browser.tab_view().set_selected_page(&controlled.page);
    let controlled_view = browser.current_view().unwrap();
    until(&controlled_view, "document.readyState", "complete").await;
    enable(&app, &id, true).await;
    let restarted = app.extensions.active.borrow()[&id].clone();
    assert!(restarted.background.borrow().is_none());
    let options = restarted.page_view(&app, "popup.html").unwrap();
    until(&options, "document.title", "Answer 42").await;
    assert_eq!(run(&options, "return Object.keys(await browser.storage.session.get()).length").await, "0");
    assert!(tabs::find(&app, controlled.id).is_none());
    assert_eq!(run(&options, "return (await browser.tabs.query({})).length").await, "1");
    assert_eq!(run(&options, "return (await browser.windows.getCurrent({populate:true})).tabs.length").await, "1");
    assert!(run(&options, "return await browser.tabs.executeScript({code:'true'})").await.starts_with("error:"));
    controlled_view.reload();
    until(&controlled_view, "document.readyState", "complete").await;
    assert_eq!(js(&controlled_view, "JSON.stringify(document.documentElement.dataset)").await, "{}");
    assert!(!restarted.bindings.borrow().iter().any(|b| b.tab == Some(controlled.id)));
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
    remove(&app, &id).await.unwrap();
    assert!(!rt.dir.exists());
    assert!(!api::storage_path(&app, &id).exists());
    for active in app.extensions.running() {
        deactivate(&app, &active.id);
    }
    private.window.close();
    browser.window.close();
    glib::timeout_future(Duration::from_millis(150)).await;
}
