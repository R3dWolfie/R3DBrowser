use super::*;
use webkit6::{NavigationPolicyDecision, PolicyDecisionType, URISchemeRequest, URISchemeResponse};

const BACKGROUND: &str = "_generated_background_page.html";
// WebKit enforces this on every fetch and redirect. Generate sources from validated
// HTTP(S) schemes and hosts only. A manifest path must never become CSP syntax.
fn network(package: &Runtime) -> Vec<String> {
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

fn csp(package: &Runtime, own: bool) -> String {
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

pub fn register(app: &Rc<App>) {
    if let Some(security) = app.context.security_manager() {
        security.register_uri_scheme_as_secure("r3dext");
        security.register_uri_scheme_as_cors_enabled("r3dext");
    }
    let weak = Rc::downgrade(app);
    app.context.register_uri_scheme("r3dext", move |request| {
        let request = request.clone();
        let app = weak.upgrade();
        glib::spawn_future_local(async move {
            if let Some(app) = app
                && serve(&app, &request).await.is_ok()
            {
                return;
            }
            request.finish_error(&mut glib::Error::new(gio::IOErrorEnum::PermissionDenied, "Resource unavailable"));
        });
    });
}

async fn serve(app: &App, request: &URISchemeRequest) -> Result<()> {
    let uri = request.uri().context("Missing URI")?;
    let url = url::Url::parse(&uri)?;
    let id = url.host_str().context("No extension")?;
    let path =
        glib::Uri::unescape_string(url.path().strip_prefix('/').unwrap_or(""), Some("/\\")).context("Invalid path")?;
    ensure!(package::safe(&path), "Invalid path");
    let rt = app.extensions.active.borrow().get(id).cloned().context("Inactive")?;
    let view = request.web_view().context("No view")?;
    // The URL alone never establishes ownership. A normal tab can navigate to a public resource.
    let own = rt.bindings.borrow().iter().any(|b| b.tab.is_none() && b.view.upgrade().as_ref() == Some(&view));
    let origin = request.http_headers().and_then(|headers| headers.one("Origin"));
    if !own {
        ensure!(
            normal(app).iter().any(|w| w
                .tabs
                .borrow()
                .iter()
                .any(|t| !t.controlled() && t.view.borrow().as_ref() == Some(&view)))
                && rt.public(&path, &view.uri().unwrap_or_default(), origin.as_deref()),
            "Private resource"
        );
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
    let len = bytes.len() as i64;
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
    let response = URISchemeResponse::new(&stream, len);
    response.set_status(200, None);
    response.set_content_type(mime);
    let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    headers.append("Content-Security-Policy", &csp(&rt, own));
    headers.append("Content-Type", mime);
    headers.append("Cache-Control", "no-store");
    headers.append("X-Content-Type-Options", "nosniff");
    // Custom schemes may have opaque origins in WebKit. Permission was checked above,
    // including for module imports and fetch() from a dedicated view.
    headers.append("Access-Control-Allow-Origin", "*");
    response.set_http_headers(headers);
    request.finish_with_response(&response);
    Ok(())
}

impl Runtime {
    pub(super) fn background_path(&self) -> Option<&str> {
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

    pub(super) fn page_view(self: &Rc<Self>, app: &Rc<App>, path: &str) -> Result<WebView> {
        let path = package::relative(path);
        ensure!(self.enabled.get() && package::safe(path.split(['?', '#']).next().unwrap()), "Invalid extension page");
        let uri = format!("r3dext://{}/{path}", self.id);
        let manager = UserContentManager::new();
        // Only dedicated views load packaged scripts into their default world. No frames,
        // remote scripts, user navigation or network session shared with the browser.
        manager.add_script(&UserScript::new(
            &self.shim(true, self.background_path().map(package::relative) == Some(path)),
            Frames::TopFrame,
            Time::Start,
            &[],
            &[],
        ));
        let view = WebView::builder()
            .web_context(&app.context)
            .network_session(self.page_session.get_or_init(webkit6::NetworkSession::new_ephemeral))
            .default_content_security_policy(csp(self, true))
            .user_content_manager(&manager)
            .build();
        let allow: Vec<_> = network(self).into_iter().map(|o| format!("{o}/*")).collect();
        if !allow.is_empty() {
            view.set_cors_allowlist(&allow.iter().map(String::as_str).collect::<Vec<_>>());
        }
        let prefix = format!("r3dext://{}/", self.id);
        view.connect_decide_policy(move |_, decision, kind| {
            if kind == PolicyDecisionType::Response {
                return false;
            }
            let allowed = kind == PolicyDecisionType::NavigationAction
                && decision
                    .downcast_ref::<NavigationPolicyDecision>()
                    .and_then(|d| d.navigation_action())
                    .and_then(|a| a.request())
                    .and_then(|r| r.uri())
                    .is_some_and(|u| u.starts_with(&prefix));
            if !allowed {
                decision.ignore();
            }
            !allowed
        });
        view.connect_permission_request(|_, request| {
            request.deny();
            true
        });
        self.bind(app, &view, None);
        view.load_uri(&uri);
        Ok(view)
    }

    /// Shows the extension's options in the window that `parent` is in.
    pub fn options_page(self: &Rc<Self>, app: &Rc<App>, parent: &impl IsA<gtk::Widget>) -> Result<()> {
        let view = self.page_view(app, self.options().context("No options page")?)?;
        let bar = adw::ToolbarView::builder().content(&view).build();
        bar.add_top_bar(&adw::HeaderBar::new());
        let dialog =
            adw::Dialog::builder().title(&self.name).content_width(760).content_height(600).child(&bar).build();
        dialog.present(Some(parent));
        Ok(())
    }

    pub(super) async fn wake(self: &Rc<Self>, app: &Rc<App>) -> Result<()> {
        let Some(path) = self.background_path() else {
            return Ok(());
        };
        ensure!(self.enabled.get(), "Disabled");
        self.idle.set(Instant::now());
        if self.background.borrow().is_none() {
            let view = self.page_view(app, path)?;
            let started = view.downgrade();
            self.background.replace(Some(view));
            let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
            glib::timeout_add_seconds_local(10, move || {
                if let Some(rt) = weak.upgrade()
                    && rt.enabled.get()
                    && started.upgrade().is_some_and(|v| rt.background.borrow().as_ref() == Some(&v))
                {
                    if rt.idle.get().elapsed() < Duration::from_secs(30) || rt.prompt.try_lock().is_none() {
                        return glib::ControlFlow::Continue;
                    }
                    rt.stop_background();
                    if let Some(app) = owner.upgrade() {
                        app.spare_processes.update(|n| n + 1);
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

    pub(super) fn stop_background(&self) {
        self.background_ready.set(false);
        if let Some(view) = self.background.take() {
            self.bus.prune(&view);
            view.stop_loading();
        }
    }
}

// Only native actions can mint an owned tab. Typed, linked and restored URLs
// cannot opt into the page bridge, even when they point to the very same file.
pub(crate) fn open_new_tab(browser: &Rc<Browser>, select: bool) -> bool {
    if browser.private {
        return false;
    }
    let Some(id) = browser.app.settings.borrow().new_tab_extension.clone() else { return false };
    let rt = browser.app.extensions.active.borrow().get(&id).cloned();
    let Some(rt) = rt else { return false };
    let Some(path) = rt.new_tab() else { return false };
    let uri = format!("r3dext://{id}/{path}");
    let tab = browser.add_tab(&uri, &rt.name, None);
    browser.replace_tab(&tab, &uri, Some(id));
    if select {
        browser.tab_view().set_selected_page(&tab.page);
    }
    true
}

pub(crate) fn tab_page(browser: &Rc<Browser>, tab: &Tab, uri: &str) -> Option<WebView> {
    if browser.private || tab.controlled() {
        return None;
    }
    let id = tab.extension.borrow().clone()?;
    let rt = browser.app.extensions.active.borrow().get(&id).cloned()?;
    let path = uri.strip_prefix(&format!("r3dext://{id}/"))?;
    rt.page_view(&browser.app, path).ok()
}

impl Runtime {
    // A site's script-src can reject custom-scheme script tags. Treat an isolated
    // script's explicit insertion of its own public JS like a MAIN injection.
    pub(super) async fn public_script(&self, app: &App, view: &WebView, tab: u32, args: &Value) -> Result<Value> {
        let uri = view.uri().context("No document")?;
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
                && target.view.borrow().as_ref() == Some(view)
                && view.uri().as_ref() == Some(&uri),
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
            json!(uri.as_str()),
            json!(url)
        );
        view.evaluate_javascript_future(&script, None, None).await?;
        Ok(Value::Null)
    }
}
