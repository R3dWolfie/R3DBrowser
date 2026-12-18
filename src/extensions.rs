//! Installed packages are shared. Each activation owns its own script world, bindings and event bus.
mod api;
mod dynamic;
mod events;
pub(crate) mod headers;
mod menus;
mod modules;
mod navigation;
pub(crate) mod package;
mod pages;
mod permissions;
mod rules;
pub(crate) mod search;
pub(crate) mod store;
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
pub(crate) use pages::{open_new_tab, tab_page};
pub(crate) use permissions::category_name as category;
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
    /// The store each extension came from, by its ID here.
    pub origins: RefCell<BTreeMap<String, store::Origin>>,
    /// A store page or a package link has an installation going.
    asking: Cell<bool>,
    /// Pages being opened without the headers an extension wants there, by tab: the address
    /// asked for, and the one a redirect led to.
    opening: RefCell<HashMap<u32, (String, String)>>,
    cookies: api::CookieWatch,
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
            let add = |source: &str| {
                if script.main {
                    UserScript::new(source, frames, at, &allow, &deny)
                } else {
                    UserScript::for_world(source, frames, at, &rt.world, &allow, &deny)
                }
            };
            // Never embed configuration or a handler name in MAIN.
            let shim = if script.main { "" } else { shim.as_str() };
            if !script.main && script.js.iter().any(|s| s.contains("cloneInto") && s.contains("wrappedJSObject")) {
                let channel = glib::uuid_string_random();
                let receiver = format!("({})('{channel}')", include_str!("extensions/copy.js"));
                let sender = format!("({})('{channel}')", include_str!("extensions/clone.js"));
                out.scripts.push(UserScript::new(&receiver, frames, Time::Start, &allow, &deny));
                out.scripts.push(add(&sender));
            }
            if let Some((include, exclude)) = &script.globs {
                let body = script.js.join("\n;\n");
                let code =
                    if script.at == "document_idle" { format!("setTimeout(()=>{{\n{body}\n}},0)") } else { body };
                let source = format!(
                    "(()=>{{{}\nif (({include} === null || ({include}).some(matches)) && !({exclude} ?? []).some(matches)) {{\n{shim}\n{code}\n}}}})()",
                    include_str!("extensions/globs.js")
                );
                out.scripts.push(add(&source));
                continue;
            }
            if !script.main {
                out.scripts.push(add(shim));
            }
            if script.at == "document_idle" {
                let source = format!("setTimeout(() => {{\n{}\n}}, 0);", script.js.join("\n;\n"));
                out.scripts.push(add(&source));
            } else {
                for js in &script.js {
                    out.scripts.push(add(js));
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
    host_scripts: RefCell<Injection>,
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
    /// Whether content scripts may use `storage.session`, which the extension decides.
    session_open: Cell<bool>,
    action: RefCell<Value>,
    tab_actions: RefCell<HashMap<u32, Value>>,
    menus: RefCell<Vec<Value>>,
    notifications: RefCell<HashMap<String, String>>,
    alarms: RefCell<HashMap<String, api::Alarm>>,
    optional: RefCell<std::collections::BTreeSet<String>>,
    prompt: futures_util::lock::Mutex<()>,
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
    store::load_origins(app).await;
    if !crate::browser::agent::headless() {
        store::keep_current(app);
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
    // An update must not leave a dormant override or grants that could
    // silently return if a later version asks for them again.
    let grants = permissions::granted(app, &package);
    app.change(|s| {
        if package.new_tab().is_none() && s.new_tab_extension.as_ref() == Some(&id) {
            s.new_tab_extension = None;
        }
        if let Some(saved) = s.extension_grants.get_mut(&id) {
            *saved = grants;
        }
        if let Some(old) = s.extension_search.get(&id).cloned() {
            match search::provider(&package) {
                Some(new) => {
                    if s.search == old.1 {
                        s.search = new.1.clone();
                    }
                    s.extension_search.insert(id.clone(), new);
                }
                None => search::remove(s, &id),
            }
        }
    });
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
    let rules = app
        .extensions
        .installed
        .borrow()
        .get(id)
        .is_some_and(|p| p.rules.is_some() || p.sets_rules() || p.has("webRequestBlocking"));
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
            storage.with_extension("store"),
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
        let _ = store.remove_future(&format!("{id}-cancel")).await;
    }
    app.extensions.installed.borrow_mut().remove(id);
    app.extensions.origins.borrow_mut().remove(id);
    app.change(|s| {
        search::remove(s, id);
        s.private_extensions.remove(id);
        s.disabled_extensions.remove(id);
        s.extension_grants.remove(id);
        if s.new_tab_extension.as_deref() == Some(id) {
            s.new_tab_extension = None;
        }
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
            if let Some(engine) = search::provider(&package) {
                search::add(s, id, engine, false);
            }
        } else {
            s.disabled_extensions.insert(id.to_owned());
            search::remove(s, id);
            if s.new_tab_extension.as_deref() == Some(id) {
                s.new_tab_extension = None;
            }
        }
    });
    if on && !app.extensions.active.borrow().contains_key(id) {
        start(app, package).await;
        // It sets itself up when it starts: its menus, for one.
        let rt = app.extensions.active.borrow().get(id).cloned();
        if let Some(rt) = rt {
            let app = app.clone();
            glib::spawn_future_local(async move { rt.wake(&app).await });
        }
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
        optional: RefCell::new(permissions::granted(app, &package)),
        prompt: Default::default(),
        package,
        world: format!("ext_{}", glib::uuid_string_random().replace('-', "")),
        enabled: Cell::new(true),
        host_scripts: Default::default(),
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
        session_open: Cell::new(true),
        action: RefCell::new(json!({})),
        notifications: Default::default(),
        alarms: Default::default(),
        grant: Default::default(),
        menus: Default::default(),
        tab_actions: Default::default(),
    };
    runtime.update_hosts();
    runtime.packaged = Injection::new(&runtime, &runtime.package.scripts);
    runtime.restore_dynamic(app).await;
    let rt = Rc::new(runtime);
    app.extensions.active.borrow_mut().insert(rt.id.clone(), rt.clone());
    for browser in normal(app) {
        let tabs = browser.tabs.borrow().clone();
        for tab in tabs {
            if tab.controlled() || tab.extension.borrow().is_some() {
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
    for window in normal(app) {
        let tabs = window.tabs.borrow().clone();
        for tab in tabs {
            if tab.extension.borrow().as_deref() == Some(id) {
                window.replace_tab(&tab, "", None);
            }
        }
    }
    for key in rt.notifications.take().into_keys() {
        app.gtk.withdraw_notification(&format!("{}-{key}", rt.id));
    }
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
            let host_scripts = rt.host_scripts.borrow().clone();
            host_scripts.remove(&manager);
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
    app.spared(crate::app::SPARE_TAB);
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
    if tab.controlled() {
        return;
    }
    store::attach(browser, tab, view);
    if browser.private {
        return;
    }
    for rt in browser.app.extensions.running() {
        rt.bind(&browser.app, view, Some(tab.id));
    }
}

/// Called before anything opens in a tab. Returns whether it is dealt with here.
pub fn decide(
    browser: &Rc<Browser>,
    tab: &Tab,
    decision: &webkit6::PolicyDecision,
    kind: webkit6::PolicyDecisionType,
) -> bool {
    let action = decision.downcast_ref::<webkit6::NavigationPolicyDecision>().and_then(|d| d.navigation_action());
    if kind == webkit6::PolicyDecisionType::NavigationAction
        && let Some(action) = action
        && action.is_user_gesture()
        && action.request().and_then(|r| r.uri()).is_some_and(|uri| store::clicked(browser, tab, &uri))
    {
        decision.ignore();
        return true;
    }
    headers::decide(browser, tab, decision, kind)
}

pub fn filters(browser: &Browser, manager: &UserContentManager) {
    if browser.private {
        return;
    }
    for rt in browser.app.extensions.running() {
        let cancel = rt.dynamic.cancel.borrow().clone();
        if let Some(filter) = cancel {
            manager.add_filter(&filter);
        }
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

    // User script allow lists are immutable. Replace them when host grants
    // change, keeping the frame receiver ahead of document-start scripts.
    fn update_hosts(&self) {
        let mut next = Injection::default();
        let hosts: Vec<_> = self
            .hosts()
            .iter()
            .flat_map(|p| package::patterns(p))
            .map(|s| {
                let (scheme, path) = s.split_once("://").unwrap();
                format!("{scheme}://{}/*", path.split('/').next().unwrap())
            })
            .collect();
        if !hosts.is_empty() {
            let frame = format!("({})({})", include_str!("extensions/frame.js"), json!(self.world));
            next.scripts.push(UserScript::for_world(
                &frame,
                Frames::AllFrames,
                Time::Start,
                &self.world,
                &hosts.iter().map(String::as_str).collect::<Vec<_>>(),
                &[],
            ));
        }
        if !hosts.is_empty() && self.has("webNavigation") {
            let code =
                format!(r#"webkit.messageHandlers.{}.postMessage('["","domReady",[]]').catch(()=>{{}})"#, self.world);
            next.scripts.push(UserScript::for_world(
                &code,
                Frames::TopFrame,
                Time::End,
                &self.world,
                &hosts.iter().map(String::as_str).collect::<Vec<_>>(),
                &[],
            ));
        }
        let old = self.host_scripts.replace(next.clone());
        let dynamic = self.dynamic.injection.borrow().clone();
        let views: Vec<_> =
            self.bindings.borrow().iter().filter(|b| b.tab.is_some()).filter_map(|b| b.view.upgrade()).collect();
        for view in views {
            if let Some(manager) = view.user_content_manager() {
                old.remove(&manager);
                self.packaged.remove(&manager);
                dynamic.remove(&manager);
                next.add(&manager);
                self.packaged.add(&manager);
                dynamic.add(&manager);
            }
        }
    }

    fn bind(self: &Rc<Self>, app: &Rc<App>, view: &WebView, tab: Option<u32>) {
        let manager = view.user_content_manager().unwrap();
        if tab.is_some() {
            let host_scripts = self.host_scripts.borrow().clone();
            host_scripts.add(&manager);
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

// ---- What the browser itself asks of an extension ----

/// An extension the browser knows by the ID Mozilla's store has for it.
pub(crate) enum Known {
    Missing,
    /// Installed and switched off.
    Off,
    Running(Rc<Runtime>),
}

pub(crate) fn known(app: &App, guid: &str) -> Known {
    let is = |p: &&Rc<Package>| ["browser_specific_settings", "applications"].iter().any(|key| p.manifest[key]["gecko"]["id"] == guid);
    let Some(id) = app.extensions.installed.borrow().values().find(is).map(|p| p.id.clone()) else { return Known::Missing };
    app.extensions.active.borrow().get(&id).cloned().map_or(Known::Off, Known::Running)
}

impl Runtime {
    /// Runs one of the extension's commands, as its keyboard shortcut would. False if it has
    /// no such command.
    pub(crate) fn command(self: &Rc<Self>, app: &Rc<App>, name: &str) -> bool {
        let known = self.manifest["commands"].get(name).is_some();
        if known {
            self.event(app, "commands.onCommand", json!([name]));
        }
        known
    }

    /// Changes values among the extension's own settings, as its options page would.
    pub(crate) async fn set_local(self: &Rc<Self>, app: &Rc<App>, values: Value) -> Result<()> {
        self.call(app, "storage.local.set", &json!([values])).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod compat;
