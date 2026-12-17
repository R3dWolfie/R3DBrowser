//! Installed packages are shared. Each activation owns its own script world, bindings and event bus.
mod api;
mod dynamic;
mod events;
mod menus;
mod navigation;
pub(crate) mod package;
mod pages;
mod rules;
mod tabs;
mod toolbar;

use crate::{
    app::App,
    browser::{Browser, Tab},
};
use adw::prelude::*;
use anyhow::{Context, Result, bail, ensure};
use gtk::{gio, glib};
use package::{Package, Staged};
pub use pages::register;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};
pub use toolbar::toolbar;
use webkit6::{
    UserContentFilter, UserContentInjectedFrames as Frames, UserContentManager, UserScript,
    UserScriptInjectionTime as Time, UserStyleLevel, UserStyleSheet, WebView, prelude::*,
};

#[derive(Default)]
pub struct Registry {
    pub installed: RefCell<BTreeMap<String, Rc<Package>>>,
    pub active: RefCell<BTreeMap<String, Rc<Runtime>>>,
    busy: futures_util::lock::Mutex<()>,
}

struct Binding {
    view: glib::WeakRef<WebView>,
    handler: glib::SignalHandlerId,
    signals: Vec<glib::SignalHandlerId>,
    menu: Option<glib::SignalHandlerId>,
    tab: Option<u32>,
}

#[derive(Default, Clone)]
struct Injection {
    scripts: Vec<UserScript>,
    styles: Vec<UserStyleSheet>,
}

impl Injection {
    fn new(rt: &Runtime, scripts: &[package::Scripts]) -> Self {
        let mut out = Self::default();
        let shim = rt.shim(false, false);
        for script in scripts {
            let allow: Vec<_> = script.allow.iter().map(String::as_str).collect();
            if allow.is_empty() {
                continue;
            }
            let deny: Vec<_> = script.deny.iter().map(String::as_str).collect();
            let frames = if script.frames { Frames::AllFrames } else { Frames::TopFrame };
            for css in &script.css {
                out.styles.push(UserStyleSheet::for_world(
                    css,
                    frames,
                    UserStyleLevel::Author,
                    &rt.world,
                    &allow,
                    &deny,
                ));
            }
            if script.js.is_empty() {
                continue;
            }
            let at = if script.at == "document_start" { Time::Start } else { Time::End };
            if let Some((include, exclude)) = &script.globs {
                let body = script.js.join("\n;\n");
                let code =
                    if script.at == "document_idle" { format!("setTimeout(()=>{{\n{body}\n}},0)") } else { body };
                let source = format!(
                    "(()=>{{{}\nif (({include} === null || ({include}).some(matches)) && !({exclude} ?? []).some(matches)) {{\n{shim}\n{code}\n}}}})()",
                    include_str!("extensions/globs.js")
                );
                out.scripts.push(UserScript::for_world(&source, frames, at, &rt.world, &allow, &deny));
                continue;
            }
            out.scripts.push(UserScript::for_world(&shim, frames, at, &rt.world, &allow, &deny));
            if script.at == "document_idle" {
                let source = format!("setTimeout(() => {{\n{}\n}}, 0);", script.js.join("\n;\n"));
                out.scripts.push(UserScript::for_world(&source, frames, at, &rt.world, &allow, &deny));
            } else {
                for js in &script.js {
                    out.scripts.push(UserScript::for_world(js, frames, at, &rt.world, &allow, &deny));
                }
            }
        }
        out
    }

    fn add(&self, manager: &UserContentManager) {
        for script in &self.scripts {
            manager.add_script(script);
        }
        for style in &self.styles {
            manager.add_style_sheet(style);
        }
    }

    fn remove(&self, manager: &UserContentManager) {
        for script in &self.scripts {
            manager.remove_script(script);
        }
        for style in &self.styles {
            manager.remove_style_sheet(style);
        }
    }
}

pub struct Runtime {
    package: Rc<Package>,
    world: String,
    enabled: Cell<bool>,
    packaged: Injection,
    dynamic: dynamic::Dynamic,
    bindings: RefCell<Vec<Binding>>,
    filter: Option<UserContentFilter>,
    page_session: std::cell::OnceCell<webkit6::NetworkSession>,
    background: RefCell<Option<WebView>>,
    idle: Cell<Instant>,
    listeners: RefCell<HashSet<String>>,
    background_loaded: Cell<bool>,
    background_ready: Cell<bool>,
    startup: Cell<bool>,
    bus: events::Bus,
    local: futures_util::lock::Mutex<()>,
    session: RefCell<Value>,
    action: RefCell<Value>,
    tab_actions: RefCell<HashMap<u32, Value>>,
    menus: RefCell<BTreeMap<String, Value>>,
    alarms: RefCell<HashMap<String, api::Alarm>>,
    grant: RefCell<Option<(u32, String)>>,
}

impl std::ops::Deref for Runtime {
    type Target = Package;
    fn deref(&self) -> &Package {
        &self.package
    }
}

impl Registry {
    fn running(&self) -> Vec<Rc<Runtime>> {
        self.active.borrow().values().cloned().collect()
    }
}

pub async fn load(app: &Rc<App>) {
    let _lock = app.extensions.busy.lock().await;
    let data = app.data_dir.clone();
    let packages = gio::spawn_blocking(move || package::installed(&data)).await.unwrap_or_default();
    for package in packages {
        activate(app, package).await;
    }
    refresh(app);
}

pub async fn install(app: &Rc<App>, staged: Staged) -> Result<()> {
    let _lock = app.extensions.busy.lock().await;
    let id = staged.package.id.clone();
    let previous = app.extensions.installed.borrow().get(&id).cloned();
    // Revoke old resource grants before changing the files they point to.
    let old = app.extensions.active.borrow().get(&id).cloned();
    let _storage_lock = match &old {
        Some(rt) => Some(rt.local.lock().await),
        None => None,
    };
    deactivate(app, &id);
    let result = gio::spawn_blocking(move || staged.install())
        .await
        .map_err(|_| anyhow::anyhow!("Installation failed"))
        .and_then(|p| p);
    let package = match result {
        Ok(p) => p,
        Err(e) => {
            if let Some(old) = &old {
                start(app, old.package.clone()).await;
            }
            refresh(app);
            return Err(e);
        }
    };
    activate(app, package).await;
    refresh(app);
    let runtime = app.extensions.active.borrow().get(&id).cloned();
    if let Some(runtime) = runtime {
        let details = match previous {
            Some(old) => json!({"reason":"update","previousVersion":old.manifest["version"]}),
            None => json!({"reason":"install"}),
        };
        runtime.event(app, "runtime.onInstalled", json!([details]));
    }
    Ok(())
}

pub async fn remove(app: &Rc<App>, id: &str) -> Result<()> {
    let _lock = app.extensions.busy.lock().await;
    let dir = app.extensions.installed.borrow().get(id).context("Unknown extension")?.dir.clone();
    let storage = api::storage_path(app, id);
    let rules =
        app.extensions.installed.borrow().get(id).is_some_and(|p| p.rules.is_some() || p.has("declarativeNetRequest"));
    let runtime = app.extensions.active.borrow().get(id).cloned();
    let _storage_lock = match &runtime {
        Some(rt) => Some(rt.local.lock().await),
        None => None,
    };
    let uninstall = gio::spawn_blocking(move || -> Result<String> {
        let url = std::fs::read(storage.with_extension("uninstall"))
            .ok()
            .and_then(|b| serde_json::from_slice::<String>(&b).ok())
            .unwrap_or_default();
        for path in [
            storage.with_extension("rules"),
            storage.with_extension("scripts"),
            storage.with_extension("uninstall"),
            storage,
        ] {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
        }
        std::fs::remove_dir_all(dir)?;
        Ok(url)
    })
    .await
    .map_err(|_| anyhow::anyhow!("Removal failed"))??;
    deactivate(app, id);
    if package::matches("<all_urls>", &uninstall, false) {
        app.front().open(&uninstall, true)
    }
    if rules {
        let dir = app.data_dir.join("extension-rules");
        let store = webkit6::UserContentFilterStore::new(dir.to_str().unwrap());
        let _ = store.remove_future(id).await;
        let _ = store.remove_future(&format!("{id}-dynamic")).await;
    }
    app.extensions.installed.borrow_mut().remove(id);
    app.change(|s| {
        s.disabled_extensions.remove(id);
    });
    refresh(app);
    Ok(())
}

pub async fn enable(app: &Rc<App>, id: &str, on: bool) {
    let _lock = app.extensions.busy.lock().await;
    let Some(package) = app.extensions.installed.borrow().get(id).cloned() else {
        return;
    };
    app.change(|s| {
        if on {
            s.disabled_extensions.remove(id);
        } else {
            s.disabled_extensions.insert(id.to_owned());
        }
    });
    if on && !app.extensions.active.borrow().contains_key(id) {
        start(app, package).await
    }
    if !on {
        let rt = app.extensions.active.borrow().get(id).cloned();
        if let Some(rt) = rt {
            let _storage_lock = rt.local.lock().await;
            deactivate(app, id)
        }
    }
    refresh(app);
}

async fn activate(app: &Rc<App>, package: Package) {
    let package = Rc::new(package);
    app.extensions.installed.borrow_mut().insert(package.id.clone(), package.clone());
    if !app.settings.borrow().disabled_extensions.contains(&package.id) {
        start(app, package).await
    }
}

async fn start(app: &Rc<App>, package: Rc<Package>) {
    let filter = if let Some(bytes) = &package.rules {
        let dir = app.data_dir.join("extension-rules");
        let store = webkit6::UserContentFilterStore::new(dir.to_str().unwrap());
        store.save_future(&package.id, &glib::Bytes::from(bytes.as_slice())).await.ok()
    } else {
        None
    };
    let mut runtime = Runtime {
        package,
        world: format!("ext_{}", glib::uuid_string_random().replace('-', "")),
        enabled: Cell::new(true),
        packaged: Default::default(),
        dynamic: Default::default(),
        bindings: Default::default(),
        filter,
        page_session: Default::default(),
        background: Default::default(),
        idle: Cell::new(Instant::now()),
        listeners: Default::default(),
        background_loaded: Cell::new(false),
        background_ready: Cell::new(false),
        startup: Cell::new(!app.ready.get()),
        bus: Default::default(),
        local: Default::default(),
        session: RefCell::new(json!({})),
        action: RefCell::new(json!({})),
        alarms: Default::default(),
        grant: Default::default(),
        menus: Default::default(),
        tab_actions: Default::default(),
    };
    if runtime.has("webNavigation") {
        let hosts: Vec<_> = runtime
            .hosts
            .iter()
            .flat_map(|p| package::patterns(p))
            .map(|s| {
                let (scheme, path) = s.split_once("://").unwrap();
                format!("{scheme}://{}/*", path.split('/').next().unwrap())
            })
            .collect();
        if !hosts.is_empty() {
            let code = format!(
                r#"webkit.messageHandlers.{}.postMessage('["","domReady",[]]').catch(()=>{{}})"#,
                runtime.world
            );
            runtime.packaged.scripts.push(UserScript::for_world(
                &code,
                Frames::TopFrame,
                Time::End,
                &runtime.world,
                &hosts.iter().map(String::as_str).collect::<Vec<_>>(),
                &[],
            ));
        }
    }
    let packaged = Injection::new(&runtime, &runtime.package.scripts);
    runtime.packaged.scripts.extend(packaged.scripts);
    runtime.packaged.styles = packaged.styles;
    runtime.restore_dynamic(app).await;
    let rt = Rc::new(runtime);
    app.extensions.active.borrow_mut().insert(rt.id.clone(), rt.clone());
    for browser in normal(app) {
        let tabs = browser.tabs.borrow().clone();
        for tab in tabs {
            if tab.controlled() {
                continue;
            }
            let view = tab.view.borrow().clone();
            if let Some(view) = view {
                rt.bind(app, &view, Some(tab.id));
            }
        }
    }
}

fn deactivate(app: &App, id: &str) {
    let rt = app.extensions.active.borrow_mut().remove(id);
    let Some(rt) = rt else { return };
    rt.enabled.set(false);
    rt.alarms.borrow_mut().clear();
    for binding in rt.bindings.take() {
        let Some(view) = binding.view.upgrade() else { continue };
        if let Some(signal) = binding.menu {
            view.disconnect(signal);
        }
        for signal in binding.signals {
            view.disconnect(signal);
        }
        if let Some(manager) = view.user_content_manager() {
            manager.disconnect(binding.handler);
            manager.unregister_script_message_handler(&rt.world, binding.tab.map(|_| rt.world.as_str()));
            rt.packaged.remove(&manager);
            let current = rt.dynamic.injection.borrow().clone();
            current.remove(&manager);
        }
        if binding.tab.is_none() {
            view.stop_loading();
            if let Some(p) = view.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
                p.popdown();
            }
            if let Some(dialog) = view.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
                dialog.close();
            }
        }
    }
    rt.background.take();
    rt.bus.close();
    app.spare_processes.update(|n| n + 1);
}

fn normal(app: &App) -> Vec<Rc<Browser>> {
    app.windows.borrow().iter().filter(|b| !b.private).cloned().collect()
}

fn refresh(app: &Rc<App>) {
    for browser in normal(app) {
        toolbar(&browser);
        browser.reapply_filters();
    }
}

pub fn attach(browser: &Browser, tab: &Tab, view: &WebView) {
    if browser.private || tab.controlled() {
        return;
    }
    for rt in browser.app.extensions.running() {
        rt.bind(&browser.app, view, Some(tab.id));
    }
}

pub fn filters(browser: &Browser, manager: &UserContentManager) {
    if browser.private {
        return;
    }
    for rt in browser.app.extensions.running() {
        let dynamic = rt.dynamic.filter.borrow().clone();
        if let Some(filter) = dynamic {
            manager.add_filter(&filter);
        }
        if let Some(filter) = &rt.filter {
            manager.add_filter(filter);
        }
    }
}

pub fn window_event(browser: &Browser, name: &'static str) {
    if browser.private {
        return;
    }
    for rt in browser.app.extensions.running() {
        if rt.background_loaded.get() && rt.interested(name) {
            let value =
                if name == "windows.onCreated" { tabs::window_info(browser) } else { json!(tabs::window_id(browser)) };
            rt.event(&browser.app, name, json!([value]));
        }
    }
}

pub fn created(browser: &Browser, tab: &Tab) {
    if browser.private || browser.app.extensions.active.borrow().is_empty() || tab.uri().is_empty() {
        return;
    }
    for rt in browser.app.extensions.running() {
        if rt.interested("tabs.onCreated") {
            rt.event(&browser.app, "tabs.onCreated", json!([rt.tab_info(browser, tab)]));
        }
    }
}

pub fn closed(browser: &Browser, tab: &Tab) {
    if browser.private || tab.controlled() {
        return;
    }
    for rt in browser.app.extensions.running() {
        rt.tab_actions.borrow_mut().remove(&tab.id);
        if rt.background_loaded.get() && rt.interested("tabs.onRemoved") {
            rt.event(
                &browser.app,
                "tabs.onRemoved",
                json!([tab.id,{"windowId":tabs::window_id(browser),"isWindowClosing":browser.tab_view().n_pages()==1}]),
            );
        }
        let view = tab.view.borrow().clone();
        if let Some(view) = view {
            rt.bus.prune(&view);
        }
    }
}

pub fn activated(browser: &Rc<Browser>, tab: &Tab) {
    if browser.private || tab.controlled() {
        return;
    }
    let running = browser.app.extensions.running();
    if running.iter().any(|rt| !rt.tab_actions.borrow().is_empty()) {
        toolbar(browser);
    }
    for rt in running {
        if tab.uri().is_empty() && !rt.background_loaded.get() {
            continue;
        }
        rt.tab_event(&browser.app, "tabs.onActivated", json!([{"tabId":tab.id,"windowId":tabs::window_id(browser)}]));
    }
}

impl Runtime {
    pub fn filter_failed(&self) -> bool {
        self.rules.is_some() && self.filter.is_none()
    }

    fn shim(&self, page: bool, background: bool) -> String {
        let platform = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            "x86" => "x86-32",
            arch => arch,
        };
        let language = glib::language_names()
            .first()
            .map(|s| s.as_str())
            .unwrap_or("en")
            .split(['.', '@'])
            .next()
            .unwrap()
            .replace('_', "-");
        let language = if language == "C" || language == "POSIX" { "en" } else { &language };
        let config = json!({"id":self.id, "handler":self.world,"manifest":self.manifest,"messages":self.messages,
            "page":page,"background":background,"version":env!("CARGO_PKG_VERSION"),"platform":platform,"language":language});
        let source = include_str!("extensions/shim.js");
        #[cfg(test)]
        if std::env::var_os("R3D_CASE").is_some() {
            return compat::instrument(source, config);
        }
        format!("({source})({config});")
    }

    fn bind(self: &Rc<Self>, app: &Rc<App>, view: &WebView, tab: Option<u32>) {
        let manager = view.user_content_manager().unwrap();
        if tab.is_some() {
            self.packaged.add(&manager);
            let current = self.dynamic.injection.borrow().clone();
            current.add(&manager);
        }
        let world = tab.map(|_| self.world.as_str());
        if !manager.register_script_message_handler_with_reply(&self.world, world) {
            return;
        }
        let handler = self.handle(app, view, tab, &manager);
        let weak = Rc::downgrade(self);
        let owner = Rc::downgrade(app);
        let mut signals = vec![];
        if let Some(id) = tab {
            signals = self.observe(app, view, id);
            signals.push(view.connect_load_changed(move |view, event| {
                let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) else {
                    return;
                };
                rt.navigation_load(&app, view, id, event);
                if event == webkit6::LoadEvent::Committed {
                    rt.bus.prune(view);
                    if rt.grant.borrow().as_ref().is_some_and(|(t, _)| *t == id) {
                        rt.grant.take();
                    }
                }
                if !matches!(event, webkit6::LoadEvent::Started | webkit6::LoadEvent::Finished)
                    || !rt.interested("tabs.onUpdated")
                {
                    return;
                }
                if let Some((browser, tab)) = tabs::find(&app, id) {
                    let info = rt.tab_info(&browser, &tab);
                    let mut change = json!({"status":info["status"]});
                    if let Some(url) = info.get("url") {
                        change["url"] = url.clone();
                    }
                    rt.tab_event(&app, "tabs.onUpdated", json!([id, change, info]));
                }
            }));
        }
        self.bindings.borrow_mut().retain(|b| b.view.upgrade().is_some());
        let menu = tab.and_then(|id| self.attach_menu(app, view, id));
        self.bindings.borrow_mut().push(Binding { view: view.downgrade(), handler, signals, menu, tab });
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod compat;
