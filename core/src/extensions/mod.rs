//! Browser extensions, made for Firefox or Chrome. docs/EXTENSIONS.md says what they can do here.
//!
//! Installed packages are shared. Each activation owns its own script world, bindings and event bus.
//!
//! What is here is the same in every version of the browser. What a version does its own way (its
//! windows and tabs, and what it asks of its web engine) it says as `Host`.
pub mod access;
mod action;
pub mod api;
pub mod dynamic;
pub mod events;
pub mod headers;
mod host;
pub mod menus;
mod modules;
pub mod navigation;
pub mod package;
pub mod pages;
pub mod permissions;
pub mod rules;
pub mod search;
pub mod store;
pub mod tabs;

pub use action::{color, icon_path, shortcut};
use anyhow::{Context, Result, bail, ensure};
use gio::glib;
pub use host::{Cookie, Host, Kind, Reply, SameSite, Script, System, Tab, Window};
use package::{Package, Staged};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

/// What runs in a page of the extension or beside a script of it, and gives it `browser` and `chrome`.
pub const SHIM: &str = include_str!("shim.js");

pub struct Registry<H: Host> {
    pub installed: RefCell<BTreeMap<String, Rc<Package>>>,
    pub active: RefCell<BTreeMap<String, Rc<Runtime<H>>>>,
    busy: futures_util::lock::Mutex<()>,
    /// The store each extension came from, by its ID here.
    pub origins: RefCell<BTreeMap<String, store::Origin>>,
    /// A store page or a package link has an installation going.
    asking: Cell<bool>,
    cookies: api::CookieWatch,
}

impl<H: Host> Default for Registry<H> {
    fn default() -> Self {
        Self {
            installed: RefCell::default(),
            active: RefCell::default(),
            busy: Default::default(),
            origins: RefCell::default(),
            asking: Cell::default(),
            cookies: Default::default(),
        }
    }
}

pub struct Runtime<H: Host> {
    pub package: Rc<Package>,
    pub world: String,
    pub enabled: Cell<bool>,
    host_scripts: RefCell<Vec<H::Piece>>,
    packaged: Vec<H::Piece>,
    pub dynamic: dynamic::Dynamic<H>,
    pub links: H::Links,
    filter: Option<H::Filter>,
    /// The extension's own pages that are open.
    own: RefCell<Vec<H::WeakPage>>,
    pub background: RefCell<Option<H::Page>>,
    idle: Cell<Instant>,
    listeners: RefCell<HashSet<String>>,
    background_loaded: Cell<bool>,
    background_ready: Cell<bool>,
    startup: Cell<bool>,
    bus: events::Bus<H>,
    local: futures_util::lock::Mutex<()>,
    session: RefCell<Value>,
    /// Whether content scripts may use `storage.session`, which the extension decides.
    session_open: Cell<bool>,
    pub action: RefCell<Value>,
    tab_actions: RefCell<HashMap<u32, Value>>,
    pub menus: RefCell<Vec<Value>>,
    pub notifications: RefCell<HashMap<String, String>>,
    alarms: RefCell<HashMap<String, api::Alarm>>,
    optional: RefCell<std::collections::BTreeSet<String>>,
    prompt: futures_util::lock::Mutex<()>,
    grant: RefCell<Option<(u32, String)>>,
}

impl<H: Host> std::ops::Deref for Runtime<H> {
    type Target = Package;
    fn deref(&self) -> &Package {
        &self.package
    }
}

impl<H: Host> Registry<H> {
    pub fn running(&self) -> Vec<Rc<Runtime<H>>> {
        self.active.borrow().values().cloned().collect()
    }

    /// The rules of the extensions for what ordinary tabs may load.
    pub fn filters(&self) -> Vec<H::Filter> {
        let all = self.running().into_iter().flat_map(|rt| {
            let (cancel, dynamic) = (rt.dynamic.cancel.borrow().clone(), rt.dynamic.filter.borrow().clone());
            [cancel, dynamic, rt.filter.clone()]
        });
        all.flatten().collect()
    }
}

pub async fn load<H: Host>(app: &Rc<H>) {
    let _lock = app.extensions().busy.lock().await;
    let data = app.data_dir().to_path_buf();
    let packages = gio::spawn_blocking(move || package::installed(&data)).await.unwrap_or_default();
    for package in packages {
        activate(app, package).await;
    }
    store::load_origins(&**app).await;
    if app.updates() {
        store::keep_current(app);
    }
    refresh(app);
}

pub async fn install<H: Host>(app: &Rc<H>, staged: Staged) -> Result<()> {
    let _lock = app.extensions().busy.lock().await;
    let id = staged.package.id.clone();
    let previous = app.extensions().installed.borrow().get(&id).cloned();
    // Revoke old resource grants before changing the files they point to.
    let old = app.extensions().active.borrow().get(&id).cloned();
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
    let grants = permissions::granted(&**app, &package);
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
    let runtime = app.extensions().active.borrow().get(&id).cloned();
    if let Some(runtime) = runtime {
        let details = match previous {
            Some(old) => json!({"reason":"update","previousVersion":old.manifest["version"]}),
            None => json!({"reason":"install"}),
        };
        runtime.event(app, "runtime.onInstalled", json!([details]));
    }
    Ok(())
}

pub async fn remove<H: Host>(app: &Rc<H>, id: &str) -> Result<()> {
    let _lock = app.extensions().busy.lock().await;
    let dir = app.extensions().installed.borrow().get(id).context("Unknown extension")?.dir.clone();
    let storage = api::storage_path(&**app, id);
    let rules = app
        .extensions()
        .installed
        .borrow()
        .get(id)
        .is_some_and(|p| p.rules.is_some() || p.sets_rules() || p.has("webRequestBlocking"));
    let runtime = app.extensions().active.borrow().get(id).cloned();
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
    if package::matches("<all_urls>", &uninstall, false)
        && let Some(front) = app.front()
    {
        front.open(&uninstall)
    }
    if rules {
        app.forget_rules(id).await;
    }
    app.extensions().installed.borrow_mut().remove(id);
    app.extensions().origins.borrow_mut().remove(id);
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

pub async fn enable<H: Host>(app: &Rc<H>, id: &str, on: bool) {
    let _lock = app.extensions().busy.lock().await;
    let Some(package) = app.extensions().installed.borrow().get(id).cloned() else {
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
    if on && !app.extensions().active.borrow().contains_key(id) {
        start(app, package).await;
        // It sets itself up when it starts: its menus, for one.
        let rt = app.extensions().active.borrow().get(id).cloned();
        if let Some(rt) = rt {
            let app = app.clone();
            glib::spawn_future_local(async move { rt.wake(&app).await });
        }
    }
    if !on {
        let rt = app.extensions().active.borrow().get(id).cloned();
        if let Some(rt) = rt {
            let _storage_lock = rt.local.lock().await;
            deactivate(app, id)
        }
    }
    refresh(app);
}

async fn activate<H: Host>(app: &Rc<H>, package: Package) {
    let package = Rc::new(package);
    app.extensions().installed.borrow_mut().insert(package.id.clone(), package.clone());
    let on = !app.settings().disabled_extensions.contains(&package.id);
    if on {
        start(app, package).await
    }
}

async fn start<H: Host>(app: &Rc<H>, package: Rc<Package>) {
    let filter = match &package.rules {
        Some(bytes) => app.compile(&package.id, bytes.clone()).await.ok(),
        None => None,
    };
    let mut runtime = Runtime {
        optional: RefCell::new(permissions::granted(&**app, &package)),
        prompt: Default::default(),
        package,
        world: format!("ext_{}", glib::uuid_string_random().replace('-', "")),
        enabled: Cell::new(true),
        host_scripts: Default::default(),
        packaged: Default::default(),
        dynamic: Default::default(),
        links: Default::default(),
        filter,
        own: Default::default(),
        background: Default::default(),
        idle: Cell::new(Instant::now()),
        listeners: Default::default(),
        background_loaded: Cell::new(false),
        background_ready: Cell::new(false),
        startup: Cell::new(app.starting()),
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
    runtime.host_scripts = RefCell::new(runtime.host_pieces());
    runtime.packaged = runtime.pieces_of(&runtime.package.scripts);
    runtime.restore_dynamic(&**app).await;
    let rt = Rc::new(runtime);
    app.extensions().active.borrow_mut().insert(rt.id.clone(), rt.clone());
    app.connect(&rt);
}

pub fn deactivate<H: Host>(app: &Rc<H>, id: &str) {
    let rt = app.extensions().active.borrow_mut().remove(id);
    let Some(rt) = rt else { return };
    rt.enabled.set(false);
    for window in app.windows() {
        for tab in window.tabs() {
            if tab.extension().as_deref() == Some(id) {
                window.replace_tab(&tab, "", None);
            }
        }
    }
    for key in rt.notifications.take().into_keys() {
        app.withdraw(&format!("{}-{key}", rt.id));
    }
    rt.alarms.borrow_mut().clear();
    app.disconnect(&rt);
    rt.background.take();
    rt.bus.close();
    app.spared();
}

fn refresh<H: Host>(app: &Rc<H>) {
    app.windows().iter().for_each(H::toolbar);
    app.apply_filters();
}

// ---- What happens in the browser's ordinary windows ----

pub fn window_event<H: Host>(app: &Rc<H>, window: &H::Window, name: &'static str) {
    for rt in app.extensions().running() {
        if rt.background_loaded.get() && rt.interested(name) {
            let value = if name == "windows.onCreated" { tabs::window_info(window) } else { json!(window.id()) };
            rt.event(app, name, json!([value]));
        }
    }
}

pub fn created<H: Host>(app: &Rc<H>, window: &H::Window, tab: &H::Tab) {
    if app.extensions().active.borrow().is_empty() || tab.uri().is_empty() {
        return;
    }
    for rt in app.extensions().running() {
        if rt.interested("tabs.onCreated") {
            rt.event(app, "tabs.onCreated", json!([rt.tab_info(window, tab)]));
        }
    }
}

pub fn closed<H: Host>(app: &Rc<H>, window: &H::Window, tab: &H::Tab) {
    if tab.controlled() {
        return;
    }
    for rt in app.extensions().running() {
        rt.tab_actions.borrow_mut().remove(&tab.id());
        if rt.background_loaded.get() && rt.interested("tabs.onRemoved") {
            let last = window.tabs().len() == 1;
            rt.event(app, "tabs.onRemoved", json!([tab.id(),{"windowId":window.id(),"isWindowClosing":last}]));
        }
        if let Some(page) = tab.page() {
            rt.bus.prune(&page);
        }
    }
}

pub fn activated<H: Host>(app: &Rc<H>, window: &Rc<H::Window>, tab: &H::Tab) {
    if tab.controlled() {
        return;
    }
    let running = app.extensions().running();
    if running.iter().any(|rt| !rt.tab_actions.borrow().is_empty()) {
        H::toolbar(window);
    }
    for rt in running {
        if tab.uri().is_empty() && !rt.background_loaded.get() {
            continue;
        }
        rt.tab_event(app, "tabs.onActivated", json!([{"tabId":tab.id(),"windowId":window.id()}]));
    }
}

impl<H: Host> Runtime<H> {
    pub fn filter_failed(&self) -> bool {
        self.rules.is_some() && self.filter.is_none()
    }

    pub fn shim(&self, page: bool, background: bool) -> String {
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
        let System { os, version, answers_in_text, .. } = H::SYSTEM;
        let config = json!({"id":self.id, "handler":self.world,"manifest":self.manifest,"messages":self.messages,
            "page":page,"background":background,"version":version,"platform":platform,"language":language,
            "os":os,"texts":answers_in_text});
        H::watched(SHIM, &config).unwrap_or_else(|| format!("({SHIM})({config});"))
    }

    /// The scripts and style sheets of these declarations, for WebKit.
    fn pieces_of(&self, scripts: &[package::Scripts]) -> Vec<H::Piece> {
        let mut out = vec![];
        let shim = self.shim(false, false);
        for script in scripts {
            if script.allow.is_empty() {
                continue;
            }
            let (frames, allow, deny) = (script.frames, &*script.allow, &*script.deny);
            for css in &script.css {
                let world = Some(self.world.as_str());
                out.push(H::piece(&Script { source: css, kind: Kind::Style, frames, world, allow, deny }));
            }
            if script.js.is_empty() {
                continue;
            }
            let kind = if script.at == "document_start" { Kind::Early } else { Kind::Late };
            let world = (!script.main).then_some(self.world.as_str());
            let add = |source: &str| H::piece(&Script { source, kind, frames, world, allow, deny });
            // Never embed configuration or a handler name in MAIN.
            let shim = if script.main { "" } else { shim.as_str() };
            if !script.main && script.js.iter().any(|s| s.contains("cloneInto") && s.contains("wrappedJSObject")) {
                let channel = glib::uuid_string_random();
                let receiver = format!("({})('{channel}')", include_str!("copy.js"));
                let sender = format!("({})('{channel}')", include_str!("clone.js"));
                out.push(H::piece(&Script { source: &receiver, kind: Kind::Early, frames, world: None, allow, deny }));
                out.push(add(&sender));
            }
            if let Some((include, exclude)) = &script.globs {
                let body = script.js.join("\n;\n");
                let code =
                    if script.at == "document_idle" { format!("setTimeout(()=>{{\n{body}\n}},0)") } else { body };
                let source = format!(
                    "(()=>{{{}\nif (({include} === null || ({include}).some(matches)) && !({exclude} ?? []).some(matches)) {{\n{shim}\n{code}\n}}}})()",
                    include_str!("globs.js")
                );
                out.push(add(&source));
                continue;
            }
            if !script.main {
                out.push(add(shim));
            }
            if script.at == "document_idle" {
                out.push(add(&format!("setTimeout(() => {{\n{}\n}}, 0);", script.js.join("\n;\n"))));
            } else {
                out.extend(script.js.iter().map(|js| add(js)));
            }
        }
        out
    }

    /// What the extension has in ordinary tabs whatever its manifest says of scripts, on the sites
    /// it has access to: the receiver in their frames, and what tells that a page is there.
    fn host_pieces(&self) -> Vec<H::Piece> {
        let mut next = vec![];
        let hosts: Vec<_> = self
            .hosts()
            .iter()
            .flat_map(|p| package::patterns(p))
            .map(|s| {
                let (scheme, path) = s.split_once("://").unwrap();
                format!("{scheme}://{}/*", path.split('/').next().unwrap())
            })
            .collect();
        if hosts.is_empty() {
            return next;
        }
        let world = Some(self.world.as_str());
        let frame = format!("({})({}, {})", include_str!("frame.js"), json!(self.world), H::SYSTEM.answers_in_text);
        next.push(H::piece(&Script { source: &frame, kind: Kind::Early, frames: true, world, allow: &hosts, deny: &[] }));
        if self.has("webNavigation") {
            let code =
                format!(r#"webkit.messageHandlers.{}.postMessage('["","domReady",[]]').catch(()=>{{}})"#, self.world);
            next.push(H::piece(&Script { source: &code, kind: Kind::Late, frames: false, world, allow: &hosts, deny: &[] }));
        }
        next
    }

    /// All that the extension has in ordinary tabs now. The receiver of the frames is ahead of
    /// document-start scripts.
    pub fn pieces(&self) -> Vec<H::Piece> {
        let mut all = self.host_scripts.borrow().clone();
        all.extend_from_slice(&self.packaged);
        all.extend_from_slice(&self.dynamic.injection.borrow());
        all
    }

    // The patterns of a user script are immutable. Replace them when host grants change.
    fn update_hosts(&self, app: &H) {
        let before = self.pieces();
        self.host_scripts.replace(self.host_pieces());
        app.remove(self, &before);
        app.add(self, &self.pieces());
    }

    /// Whether `page` is one of the extension's own, which its address alone never says.
    pub fn owns(&self, page: &H::Page) -> bool {
        self.own.borrow().iter().any(|own| H::page(own).as_ref() == Some(page))
    }
}

// ---- What the browser itself asks of an extension ----

/// An extension the browser knows by the ID Mozilla's store has for it.
pub enum Known<H: Host> {
    Missing,
    /// Installed and switched off.
    Off,
    Running(Rc<Runtime<H>>),
}

pub fn known<H: Host>(app: &H, guid: &str) -> Known<H> {
    let is = |p: &&Rc<Package>| ["browser_specific_settings", "applications"].iter().any(|key| p.manifest[key]["gecko"]["id"] == guid);
    let Some(id) = app.extensions().installed.borrow().values().find(is).map(|p| p.id.clone()) else { return Known::Missing };
    app.extensions().active.borrow().get(&id).cloned().map_or(Known::Off, Known::Running)
}

impl<H: Host> Runtime<H> {
    /// Runs one of the extension's commands, as its keyboard shortcut would. False if it has
    /// no such command.
    pub fn command(self: &Rc<Self>, app: &Rc<H>, name: &str) -> bool {
        let known = self.manifest["commands"].get(name).is_some();
        if known {
            self.event(app, "commands.onCommand", json!([name]));
        }
        known
    }

    /// Changes values among the extension's own settings, as its options page would.
    pub async fn set_local(self: &Rc<Self>, app: &Rc<H>, values: Value) -> Result<()> {
        self.call(app, "storage.local.set", &json!([values])).await.map(|_| ())
    }
}
