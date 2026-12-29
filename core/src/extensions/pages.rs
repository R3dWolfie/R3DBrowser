//! The files of extensions at `r3dext:` addresses, and the extensions' own pages: the background
//! page, popups, options and tabs.
use super::*;

/// The scheme of these addresses.
pub const SCHEME: &str = "r3dext";

const BACKGROUND: &str = "_generated_background_page.html";
// WebKit enforces this on every fetch and redirect. Generate sources from validated
// HTTP(S) schemes and hosts only. A manifest path must never become CSP syntax.
fn network<H: Host>(package: &Runtime<H>) -> Vec<String> {
    let mut origins = vec![];
    for pattern in package.hosts().iter().flat_map(|p| package::patterns(p)) {
        let (scheme, rest) = pattern.split_once("://").unwrap();
        let (domain, _) = rest.split_once('/').unwrap();
        origins.push(format!("{scheme}://{domain}"));
        if let Some(base) = domain.strip_prefix("*.") {
            origins.push(format!("{scheme}://{base}"));
        }
    }
    origins.sort();
    origins.dedup();
    origins
}

fn csp<H: Host>(package: &Runtime<H>, own: bool) -> String {
    let id = &package.id;
    let declared = &package.manifest["content_security_policy"];
    let scripts = declared.as_str().or_else(|| declared["extension_pages"].as_str()).unwrap_or_default();
    let wasm = if own
        && scripts.split(';').any(|d| {
            let mut tokens = d.split_whitespace();
            tokens.next() == Some("script-src") && tokens.any(|t| t == "'wasm-unsafe-eval'")
        }) {
        " 'wasm-unsafe-eval'"
    } else {
        ""
    };
    // A declared public resource can be framed by a website, but never inherits
    // extension authority, origin storage, or an unsandboxed browsing context.
    let ancestors = if own { "frame-ancestors 'none'" } else { "frame-ancestors https: http:; sandbox allow-scripts" };
    let mut policy = format!(
        "default-src r3dext://{id}; script-src r3dext://{id}{wasm}; style-src r3dext://{id} 'unsafe-inline'; img-src r3dext://{id} data: blob:; frame-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; {ancestors}; connect-src r3dext://{id}"
    );
    if own {
        for origin in network(package) {
            policy.push_str(&format!(" {origin}:*"));
        }
    }
    policy
}

/// A page of an extension's own, for `Host::own_page` to make.
pub struct Own {
    pub uri: String,
    /// Runs in the page before anything else, in its own world: the only pages that have it there.
    pub shim: String,
    pub csp: String,
    /// Where it may read from without being asked back, as patterns.
    pub reach: Vec<String>,
}

impl Own {
    /// Whether it may go to this address. Anywhere else is not the extension's own any more.
    pub fn allows(id: &str, uri: &str) -> bool {
        uri.strip_prefix(SCHEME).and_then(|rest| rest.strip_prefix("://")).and_then(|rest| rest.strip_prefix(id)).is_some_and(|rest| rest.starts_with('/'))
    }
}

/// A file of an extension, for a page that may have it.
pub struct Resource {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub headers: Vec<(&'static str, String)>,
}

/// Reads the file at an `r3dext:` address, for `page`. `origin` is who asks in it, if it is not
/// the page itself.
pub async fn resource<H: Host>(app: &Rc<H>, page: &H::Page, uri: &str, origin: Option<&str>) -> Result<Resource> {
    let url = url::Url::parse(uri)?;
    ensure!(url.scheme() == SCHEME, "Not an extension's address");
    let id = url.host_str().context("No extension")?;
    let path =
        glib::Uri::unescape_string(url.path().strip_prefix('/').unwrap_or(""), Some("/\\")).context("Invalid path")?;
    ensure!(package::safe(&path), "Invalid path");
    let rt = app.extensions().active.borrow().get(id).cloned().context("Inactive")?;
    // The URL alone never establishes ownership. A normal tab can navigate to a public resource.
    let own = rt.owns(page);
    if !own {
        let normal = app.windows().iter().any(|w| w.tabs().iter().any(|t| !t.controlled() && t.page().as_ref() == Some(page)));
        ensure!(normal && rt.public(&path, &H::address(page), origin), "Private resource");
    }
    let bytes = if path == BACKGROUND && own {
        rt.background_html()?.into_bytes()
    } else {
        let (dir, file) = (rt.dir.clone(), path.to_string());
        gio::spawn_blocking(move || package::bytes(&dir, &file)).await.map_err(|_| anyhow::anyhow!("Read failed"))??
    };
    ensure!(rt.enabled.get(), "Disabled");
    let mime = match path.rsplit('.').next().unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    };
    let headers = vec![
        ("Content-Security-Policy", csp(&rt, own)),
        ("Content-Type", mime.into()),
        ("Cache-Control", "no-store".into()),
        ("X-Content-Type-Options", "nosniff".into()),
        // Custom schemes may have opaque origins in WebKit. Permission was checked above,
        // including for module imports and fetch() from a dedicated view.
        ("Access-Control-Allow-Origin", "*".into()),
    ];
    Ok(Resource { bytes, mime, headers })
}

impl<H: Host> Runtime<H> {
    pub fn background_path(&self) -> Option<&str> {
        let bg = &self.manifest["background"];
        bg["page"]
            .as_str()
            .or_else(|| (bg["scripts"].is_array() || bg["service_worker"].is_string()).then_some(BACKGROUND))
    }

    fn background_html(&self) -> Result<String> {
        let bg = &self.manifest["background"];
        let mut html = String::from("<!doctype html><meta charset=utf-8>");
        let kind = if bg["type"] == "module" { " type=module" } else { "" };
        // A dual-target manifest may list the same entry point for Firefox and Chrome.
        let worker = bg["service_worker"].as_str().filter(|_| !bg["scripts"].is_array());
        for path in package::strings(&bg["scripts"]).chain(worker) {
            let path = package::relative(path);
            ensure!(package::safe(path), "Invalid background script");
            html.push_str(&format!("<script{kind} src=\"/{}\"></script>", glib::markup_escape_text(path)));
        }
        Ok(html)
    }

    /// Opens one of the extension's own pages. Only these have the bridge in their own world: no
    /// frames, remote scripts, other addresses or cookies shared with the browser.
    pub fn page_view(self: &Rc<Self>, app: &Rc<H>, path: &str, room: H::Room) -> Result<H::Page> {
        let path = package::relative(path);
        ensure!(self.enabled.get() && package::safe(path.split(['?', '#']).next().unwrap()), "Invalid extension page");
        let own = Own {
            uri: format!("{SCHEME}://{}/{path}", self.id),
            shim: self.shim(true, self.background_path().map(package::relative) == Some(path)),
            csp: csp(self, true),
            reach: network(self).into_iter().map(|o| format!("{o}/*")).collect(),
        };
        let page = app.own_page(self, own, room)?;
        let mut open = self.own.borrow_mut();
        open.retain(|page| H::page(page).is_some());
        open.push(H::weak(&page));
        Ok(page)
    }

    pub async fn wake(self: &Rc<Self>, app: &Rc<H>) -> Result<()> {
        let Some(path) = self.background_path() else {
            return Ok(());
        };
        ensure!(self.enabled.get(), "Disabled");
        self.idle.set(Instant::now());
        if self.background.borrow().is_none() {
            let view = self.page_view(app, path, H::Room::default())?;
            let started = H::weak(&view);
            self.background.replace(Some(view));
            let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
            glib::timeout_add_seconds_local(10, move || {
                if let Some(rt) = weak.upgrade()
                    && rt.enabled.get()
                    && H::page(&started).is_some_and(|v| rt.background.borrow().as_ref() == Some(&v))
                {
                    if rt.idle.get().elapsed() < Duration::from_secs(30) || rt.prompt.try_lock().is_none() {
                        return glib::ControlFlow::Continue;
                    }
                    rt.stop_background();
                    if let Some(app) = owner.upgrade() {
                        app.spared();
                    }
                }
                glib::ControlFlow::Break
            });
        }
        let view = self.background.borrow().clone().context("No background page")?;
        events::timeout(
            async {
                // Load completion can beat the last module's listener messages across IPC.
                // The shim acknowledges load on the same channel as its subscriptions.
                while !self.background_ready.get() {
                    ensure!(
                        self.enabled.get() && self.background.borrow().as_ref() == Some(&view),
                        "Background stopped"
                    );
                    glib::timeout_future(Duration::from_millis(15)).await;
                }
                ensure!(self.enabled.get(), "Disabled");
                self.background_loaded.set(true);
                if self.startup.replace(false) && self.listeners.borrow().contains("runtime.onStartup") {
                    self.event(app, "runtime.onStartup", json!([]));
                }
                Ok(())
            },
            8,
        )
        .await
    }

    pub fn stop_background(&self) {
        self.background_ready.set(false);
        if let Some(view) = self.background.take() {
            self.bus.prune(&view);
            H::stop(&view);
        }
    }
}

impl<H: Host> Runtime<H> {
    // Only native actions can mint an owned tab. Typed, linked and restored URLs
    // cannot opt into the page bridge, even when they point to the very same file.
    pub fn open_tab(self: &Rc<Self>, window: &Rc<H::Window>, path: &str, select: bool) -> Rc<H::Tab> {
        let uri = format!("{SCHEME}://{}/{}", self.id, package::relative(path));
        let tab = window.add_tab(&uri, &self.name);
        window.replace_tab(&tab, &uri, Some(self.id.clone()));
        if select {
            window.show_tab(&tab);
        }
        tab
    }
}

/// Opens a new tab, if an extension the user chose for that has a page for it.
pub fn open_new_tab<H: Host>(app: &Rc<H>, window: &Rc<H::Window>, select: bool) -> bool {
    let Some(id) = app.settings().new_tab_extension.clone() else { return false };
    let rt = app.extensions().active.borrow().get(&id).cloned();
    let Some(rt) = rt else { return false };
    let Some(path) = rt.new_tab() else { return false };
    rt.open_tab(window, path, select);
    true
}

/// The page of a tab that belongs to an extension. None if it can have none any more.
pub fn tab_page<H: Host>(app: &Rc<H>, tab: &Rc<H::Tab>, uri: &str) -> Option<H::Page> {
    let id = tab.extension().filter(|_| !tab.controlled())?;
    let rt = app.extensions().active.borrow().get(&id).cloned()?;
    let path = uri.strip_prefix(&format!("{SCHEME}://{id}/"))?;
    rt.page_view(app, path, H::in_tab(tab)).ok()
}

impl<H: Host> Runtime<H> {
    // A site's script-src can reject custom-scheme script tags. Treat an isolated
    // script's explicit insertion of its own public JS like a MAIN injection.
    pub(super) async fn public_script(&self, app: &H, page: &H::Page, tab: u32, args: &Value) -> Result<Value> {
        let uri = H::address(page);
        let url = args[0].as_str().context("Missing URL")?;
        let path = url.strip_prefix(&format!("r3dext://{}/", self.id)).context("Foreign script")?;
        let origin = url::Url::parse(&uri)?.origin().ascii_serialization();
        let (_, target) = tabs::find(app, tab).context("Tab closed")?;
        ensure!(
            self.access(&target) && path.ends_with(".js") && self.public(path, &uri, Some(&origin)),
            "Private script"
        );
        let (dir, path) = (self.dir.clone(), path.to_owned());
        let source = gio::spawn_blocking(move || package::text(&dir, &path))
            .await
            .map_err(|_| anyhow::anyhow!("Read failed"))??;
        ensure!(
            self.enabled.get()
                && !target.controlled()
                && target.page().as_ref() == Some(page)
                && H::address(page) == uri,
            "Document changed"
        );
        let script = format!(
            r#"(()=>{{
            if(location.href!=={}) return;
            const node=[...document.scripts].find(n=>n.src==={} && n.type==='application/x-extension');
            if(!node) return;
            const previous=Object.getOwnPropertyDescriptor(document,'currentScript');
            Object.defineProperty(document,'currentScript',{{configurable:true,value:node}});
            try{{ (function(){{
{source}
            }}).call(window); }} finally {{
                if(previous) Object.defineProperty(document,'currentScript',previous);
                else delete document.currentScript;
            }}
        }})()"#,
            json!(uri),
            json!(url)
        );
        H::run(page, &script, None).await?;
        Ok(Value::Null)
    }
}

#[test]
fn an_own_page_goes_nowhere_else() {
    assert!(Own::allows("abc", "r3dext://abc/popup.html#x"));
    for uri in ["r3dext://abcd/popup.html", "r3dext://abc", "r3dext://abc.evil.test/", "https://abc/", "r3dextra://abc/", "about:blank", ""] {
        assert!(!Own::allows("abc", uri), "{uri}");
    }
}
