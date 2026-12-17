use super::*;
use package::{matches, strings};

pub fn window_id(window: &Browser) -> u32 {
    gtk::prelude::ApplicationWindowExt::id(&window.window)
}

pub(super) fn window_info(window: &Browser) -> Value {
    let w = &window.window;
    let state = if w.is_fullscreen() {
        "fullscreen"
    } else if w.is_maximized() {
        "maximized"
    } else {
        "normal"
    };
    json!({"id":window_id(window),"focused":w.is_active(),"incognito":false,"type":"normal",
           "width":w.width(),"height":w.height(),"state":state})
}

pub fn find(app: &App, id: u32) -> Option<(Rc<Browser>, Rc<Tab>)> {
    for browser in normal(app) {
        let tab = browser.tabs.borrow().iter().find(|tab| tab.id == id && !tab.controlled()).cloned();
        if let Some(tab) = tab {
            return Some((browser, tab));
        }
    }
    None
}

pub fn id(value: &Value) -> Result<u32> {
    Ok(value.as_u64().context("Invalid tab ID")?.try_into()?)
}

impl Runtime {
    fn address(&self, value: &Value) -> Result<String> {
        let raw = value.as_str().context("Invalid URL")?;
        if matches("<all_urls>", raw, false) {
            return Ok(raw.to_owned());
        }
        let prefix = format!("r3dext://{}/", self.id);
        let url = url::Url::parse(&prefix)?.join(raw)?;
        ensure!(
            url.as_str().starts_with(&prefix) && package::safe(url.path().trim_start_matches('/')),
            "Expected HTTP, HTTPS or an own extension page"
        );
        Ok(url.to_string())
    }

    pub(super) fn own_tab(&self, app: &App, view: &WebView) -> Option<Value> {
        for window in normal(app) {
            let tabs = window.tabs.borrow().clone();
            for tab in tabs {
                if !tab.controlled()
                    && tab.extension.borrow().as_ref() == Some(&self.id)
                    && tab.view.borrow().as_ref() == Some(view)
                {
                    return Some(self.tab_info(&window, &tab));
                }
            }
        }
        None
    }

    pub(super) fn access(&self, tab: &Tab) -> bool {
        let uri = tab.uri();
        if tab.controlled() || tab.extension.borrow().is_some() {
            return false;
        }
        self.allows(&uri) || self.grant.borrow().as_ref().is_some_and(|(id, url)| *id == tab.id && url == &uri)
    }

    pub(super) fn tab_info(&self, window: &Browser, tab: &Tab) -> Value {
        let view = tab.view.borrow().clone();
        let mut info = json!({"id":tab.id,"windowId":window_id(window),"index":window.tab_view().page_position(&tab.page),
            "incognito":false,"active":window.current().is_some_and(|t|t.id==tab.id),"pinned":tab.page.is_pinned(),
            "discarded":view.is_none(),"status":if view.is_some_and(|v|v.is_loading()){"loading"}else{"complete"}});
        let uri = tab.uri();
        // onCreated may precede attaching the owned view. Keep packaged URLs
        // (including fragments and query strings) private to the owner.
        let visible = if uri.starts_with("r3dext:") {
            uri.starts_with(&format!("r3dext://{}/", self.id))
        } else {
            self.has("tabs") || self.access(tab)
        };
        if visible {
            info["url"] = json!(uri);
            info["title"] = json!(tab.page.title().as_str());
        }
        info
    }

    pub(super) async fn tabs(&self, app: &Rc<App>, method: &str, args: &Value) -> Result<Value> {
        let first = &args[0];
        let front = app.front();
        let resolve = |value: &Value| -> Result<(Rc<Browser>, Rc<Tab>)> {
            if value.is_null() {
                return Ok((front.clone(), front.current().filter(|t| !t.controlled()).context("No active tab")?));
            }
            find(app, id(value)?).context("Unknown tab")
        };
        match method {
            // There are no small windows for one page: what would be in one opens in tabs.
            "windows.create" => {
                ensure!(first["incognito"] != true, "Private windows cannot be opened");
                let urls: Vec<_> = first["url"].as_str().into_iter().chain(strings(&first["url"])).collect();
                ensure!(!urls.is_empty() && urls.len() <= 10, "Windows need one to ten addresses");
                let mut tabs = vec![];
                for url in urls {
                    let props = json!([{"url": url, "active": first["focused"] != false}]);
                    tabs.push(Box::pin(self.tabs(app, "tabs.create", &props)).await?);
                }
                let mut window = window_info(&front);
                window["tabs"] = json!(tabs);
                Ok(window)
            }
            "windows.update" | "windows.get" | "windows.getCurrent" | "windows.getLastFocused" | "windows.getAll" => {
                let all = method == "windows.getAll";
                let explicit = matches!(method, "windows.get" | "windows.update");
                let opts = if explicit { &args[1] } else { first };
                let target = if explicit && first != -2 { id(first)? } else { window_id(&front) };
                let mut windows = vec![];
                for w in normal(app) {
                    if (!all && window_id(&w) != target)
                        || (opts["windowTypes"].is_array() && !strings(&opts["windowTypes"]).any(|s| s == "normal"))
                    {
                        continue;
                    }
                    if method == "windows.update" {
                        ensure!(
                            opts.as_object()
                                .is_some_and(|m| m.keys().all(|k| matches!(k.as_str(), "state" | "focused")))
                                && opts["focused"] != false,
                            "Unsupported window change"
                        );
                        match opts["state"].as_str() {
                            Some("minimized") => w.window.minimize(),
                            Some("maximized") => w.window.maximize(),
                            Some("normal") => {
                                w.window.unfullscreen();
                                w.window.unmaximize();
                                w.window.unminimize();
                            }
                            Some("fullscreen") => w.window.fullscreen(),
                            Some(_) => bail!("Unsupported window state"),
                            None => (),
                        }
                        if opts["focused"] == true {
                            w.window.present()
                        }
                    }
                    let mut value = window_info(&w);
                    if opts["populate"] == true {
                        let tabs = w.tabs.borrow().clone();
                        let mut info: Vec<_> =
                            tabs.iter().filter(|t| !t.controlled()).map(|t| self.tab_info(&w, t)).collect();
                        info.sort_by_key(|t| t["index"].as_i64());
                        value["tabs"] = json!(info);
                    }
                    windows.push(value);
                }
                if all { Ok(Value::Array(windows)) } else { windows.pop().context("Unknown window") }
            }
            "webNavigation.getFrame" | "webNavigation.getAllFrames" => {
                ensure!(self.has("webNavigation"), "Missing webNavigation permission");
                let (_, tab) = resolve(&first["tabId"])?;
                let url = tab.uri();
                ensure!(self.allows(&url), "Missing host permission");
                let frame = json!({"frameId":0,"parentFrameId":-1,"url":url,"errorOccurred":false});
                let mut frames = vec![frame];
                let view = tab.view.borrow().clone();
                if let Some(view) = view {
                    frames.extend(self.bus.frames(tab.id, &view).into_iter().map(|(_, info)| info));
                }
                Ok(if method.ends_with("AllFrames") {
                    Value::Array(frames)
                } else {
                    frames.into_iter().find(|f| f["frameId"] == first["frameId"]).unwrap_or_default()
                })
            }
            "tabs.captureVisibleTab" => {
                let window = if first.is_object() || first.is_null() || first == -2 {
                    front.clone()
                } else {
                    let target = id(first)?;
                    normal(app).into_iter().find(|w| window_id(w) == target).context("Unknown window")?
                };
                let options = if first.is_object() { first } else { &args[1] };
                ensure!(options["format"].as_str().is_none_or(|f| f == "png"), "Only PNG is supported");
                let tab = window.current().context("No active tab")?;
                let view = tab.view.borrow().clone().context("No page")?;
                let uri = tab.uri();
                let allowed = || {
                    self.enabled.get()
                        && !tab.controlled()
                        && !view.is_loading()
                        && tab.uri() == uri
                        && matches("<all_urls>", &uri, false)
                        && window.current_view().as_ref() == Some(&view)
                        && (self.hosts().iter().any(|s| s == "<all_urls>")
                            || self.grant.borrow().as_ref().is_some_and(|(t, u)| *t == tab.id && *u == uri))
                };
                ensure!(allowed(), "Capture requires all sites or activeTab");
                let image =
                    view.snapshot_future(webkit6::SnapshotRegion::Visible, webkit6::SnapshotOptions::empty()).await?;
                ensure!(allowed(), "Document changed");
                gio::spawn_blocking(move || -> Result<Value> {
                    let bytes = image.save_to_png_bytes();
                    ensure!(bytes.len() <= 8 * 1024 * 1024, "Snapshot too large");
                    Ok(json!(format!("data:image/png;base64,{}", glib::base64_encode(&bytes))))
                })
                .await
                .map_err(|_| anyhow::anyhow!("Snapshot failed"))?
            }
            "tabs.query" => {
                let mut found = vec![];
                for window in normal(app) {
                    if (first["currentWindow"] == true || first["lastFocusedWindow"] == true || first["windowId"] == -2)
                        && !Rc::ptr_eq(&front, &window)
                    {
                        continue;
                    }
                    if first["windowId"].as_u64().is_some_and(|i| i != window_id(&window) as u64) {
                        continue;
                    }
                    let pages = window.tab_view();
                    let tabs = window.tabs.borrow().clone();
                    for i in 0..pages.n_pages() {
                        let page = pages.nth_page(i);
                        let Some(tab) = tabs.iter().find(|t| t.page == page && !t.controlled()) else {
                            continue;
                        };
                        let info = self.tab_info(&window, tab);
                        if ["active", "index", "pinned", "status", "discarded"]
                            .iter()
                            .any(|k| !first[k].is_null() && first[k] != info[k])
                        {
                            continue;
                        }
                        if !first["url"].is_null()
                            && !first["url"]
                                .as_str()
                                .into_iter()
                                .chain(strings(&first["url"]))
                                .any(|pattern| matches(pattern, info["url"].as_str().unwrap_or(""), true))
                        {
                            continue;
                        }
                        found.push(info);
                    }
                }
                Ok(Value::Array(found))
            }
            "tabs.get" => {
                let (window, tab) = resolve(first)?;
                Ok(self.tab_info(&window, &tab))
            }
            "tabs.create" | "tabs.update" => {
                let create = method == "tabs.create";
                let props = if first.is_object() { first } else { &args[1] };
                let address = props.get("url").map(|v| self.address(v)).transpose()?;
                let uri = address.as_deref();
                let own = uri.is_some_and(|u| u.starts_with("r3dext://"));
                let (window, tab) = if create {
                    let window = if let Some(w) = props.get("windowId") {
                        normal(app).into_iter().find(|b| *w == window_id(b)).context("Unknown window")?
                    } else {
                        front.clone()
                    };
                    let tab = window.add_tab(uri.unwrap_or(""), uri.unwrap_or(""), None);
                    (window, tab)
                } else {
                    resolve(if first.is_object() { &Value::Null } else { first })?
                };
                let previous = tab.extension.borrow().clone();
                if let Some(uri) = uri {
                    ensure!(previous.as_ref().is_none_or(|id| id == &self.id), "Another extension owns this tab");
                    if own || previous.is_some() {
                        window.replace_tab(&tab, uri, own.then(|| self.id.clone()));
                    } else if !create {
                        let view = tab.view.borrow().clone();
                        if let Some(view) = view {
                            view.load_uri(uri);
                        } else {
                            window.replace_tab(&tab, uri, None);
                        }
                    }
                }
                if props["active"].as_bool().unwrap_or(create) {
                    window.tab_view().set_selected_page(&tab.page);
                }
                if let Some(pin) = props["pinned"].as_bool() {
                    window.tab_view().set_page_pinned(&tab.page, pin);
                }
                Ok(self.tab_info(&window, &tab))
            }
            "tabs.remove" => {
                for item in first.as_array().map(|v| v.as_slice()).unwrap_or(std::slice::from_ref(first)) {
                    let (window, tab) = find(app, id(item)?).context("Unknown tab")?;
                    window.tab_view().close_page(&tab.page);
                }
                Ok(Value::Null)
            }
            "tabs.executeScript" | "tabs.insertCSS" | "scripting.executeScript" | "scripting.insertCSS" => {
                let modern = method.starts_with("scripting");
                ensure!(!modern || self.has("scripting"), "Missing scripting permission");
                let details = if first.is_object() { first } else { &args[1] };
                let target = if modern {
                    &details["target"]["tabId"]
                } else if first.is_object() {
                    &Value::Null
                } else {
                    first
                };
                ensure!(!modern || target.is_number(), "Missing target");
                let (_, tab) = resolve(target)?;
                self.inject(&tab, details, modern, method.ends_with("CSS")).await
            }
            _ => bail!("Unknown tabs method"),
        }
    }

    async fn inject(&self, tab: &Tab, details: &Value, modern: bool, css: bool) -> Result<Value> {
        let uri = tab.uri();
        ensure!(self.access(tab) && matches("<all_urls>", &uri, false), "Missing host permission");
        let view = tab.view.borrow().clone().context("Tab is asleep")?;
        let main = details["world"] == "MAIN";
        ensure!(details["world"].is_null() || details["world"] == "ISOLATED" || main, "Unsupported script world");
        let target = if modern { &details["target"] } else { details };
        let all =
            target.get("allFrames").map(|v| v.as_bool().context("Invalid allFrames")).transpose()?.unwrap_or(false);
        ensure!(target["documentIds"].is_null(), "Document IDs unavailable");
        let ids = if let Some(list) = target.get("frameIds") {
            ensure!(target.get("frameId").is_none(), "Conflicting targets");
            list.as_array()
                .filter(|ids| !ids.is_empty())
                .context("Expected frame IDs")?
                .iter()
                .map(id)
                .collect::<Result<Vec<_>>>()?
        } else if let Some(frame) = target.get("frameId") {
            vec![id(frame)?]
        } else {
            vec![]
        };
        ensure!(!all || ids.is_empty(), "Conflicting targets");
        let top = ids.is_empty() || ids.contains(&0);
        ensure!(!main || (!all && ids.iter().all(|i| *i == 0)), "MAIN injection needs the top frame");
        let mut sources = vec![];
        if !main && !css {
            sources.push(self.shim(false, false));
        }
        let initial = sources.len();
        for file in strings(&details["files"]).chain(details["file"].as_str()) {
            let (dir, name) = (self.dir.clone(), package::relative(file).to_owned());
            sources.push(
                gio::spawn_blocking(move || {
                    let source = package::text(&dir, &name)?;
                    if main || css { Ok(source) } else { super::modules::link(&dir, source) }
                })
                .await
                .map_err(|_| anyhow::anyhow!("Read failed"))??,
            );
        }
        if let Some(code) = details[if css && modern { "css" } else { "code" }].as_str() {
            sources.push(code.to_owned());
        }
        if css {
            for source in &mut sources {
                *source = format!(
                    "(()=>{{const s=document.createElement('style');s.textContent={};document.documentElement.append(s)}})()",
                    json!(source)
                );
            }
        }
        let func = details["func"].as_str();
        if let Some(func) = func {
            let args = details["args"].as_array().cloned().unwrap_or_default();
            sources.push(format!("({func})(...{})", json!(args)));
        }
        ensure!(sources.len() > initial && sources.iter().all(|s| !s.contains('\0')), "No valid script or CSS");
        let valid =
            || self.enabled.get() && self.access(tab) && tab.uri() == uri && tab.view.borrow().as_ref() == Some(&view);
        ensure!(valid(), "Access revoked");
        let frames = if all || ids.iter().any(|i| *i != 0) { self.bus.frames(tab.id, &view) } else { vec![] };
        ensure!(ids.iter().all(|i| *i == 0 || frames.iter().any(|(_, f)| f["frameId"] == *i)), "Unknown frame");
        let mut results = vec![];
        let item = |id: Value, value: Value| if modern { json!({"frameId":id,"result":value}) } else { value };
        if top {
            let world = (!main).then_some(self.world.as_str());
            let guard = format!("if(location.href!=={}) throw Error('Document changed');\n", json!(uri));
            let mut value = Value::Null;
            for (i, source) in sources.iter().enumerate() {
                ensure!(valid(), "Access revoked");
                let result = if func.is_some() && i + 1 == sources.len() {
                    view.call_async_javascript_function_future(
                        &format!("{guard}return await {source}"),
                        None,
                        world,
                        None,
                    )
                    .await
                } else {
                    view.evaluate_javascript_future(&format!("{guard}{source}"), world, None).await
                };
                value = match result {
                    Ok(v) => v.to_json(0).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
                    Err(e) if e.matches(webkit6::JavascriptError::InvalidResult) => Value::Null,
                    Err(e) => return Err(e.into()),
                };
            }
            results.push(item(json!(0), value));
        }
        for (key, frame) in frames {
            if all || ids.iter().any(|i| frame["frameId"] == *i) {
                ensure!(valid(), "Access revoked");
                let value = self.bus.inject(&key, &sources).await?;
                results.push(item(frame["frameId"].clone(), value));
            }
        }
        Ok(if css { Value::Null } else { Value::Array(results) })
    }
}
