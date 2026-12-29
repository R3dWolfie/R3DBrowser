use super::*;
use package::{matches, strings};

pub(super) fn window_info<H: Host>(window: &impl Window<H>) -> Value {
    let (focused, width, height, state) = window.shape();
    json!({"id":window.id(),"focused":focused,"incognito":false,"type":"normal",
           "width":width,"height":height,"state":state})
}

/// A tab and the window it is in.
type Found<H> = (Rc<<H as Host>::Window>, Rc<<H as Host>::Tab>);

pub fn find<H: Host>(app: &H, id: u32) -> Option<Found<H>> {
    for window in app.windows() {
        if let Some(tab) = window.tabs().into_iter().find(|tab| tab.id() == id && !tab.controlled()) {
            return Some((window, tab));
        }
    }
    None
}

pub fn id(value: &Value) -> Result<u32> {
    Ok(value.as_u64().context("Invalid tab ID")?.try_into()?)
}

impl<H: Host> Runtime<H> {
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

    pub(super) fn own_tab(&self, app: &H, page: &H::Page) -> Option<Value> {
        for window in app.windows() {
            for tab in window.tabs() {
                if !tab.controlled() && tab.extension().as_ref() == Some(&self.id) && tab.page().as_ref() == Some(page) {
                    return Some(self.tab_info(&window, &tab));
                }
            }
        }
        None
    }

    pub(super) fn access(&self, tab: &H::Tab) -> bool {
        let uri = tab.uri();
        if tab.controlled() || tab.extension().is_some() {
            return false;
        }
        self.allows(&uri) || self.grant.borrow().as_ref().is_some_and(|(id, url)| *id == tab.id() && url == &uri)
    }

    pub(super) fn tab_info(&self, window: &H::Window, tab: &H::Tab) -> Value {
        let page = tab.page();
        let mut info = json!({"id":tab.id(),"windowId":window.id(),"index":window.position(tab),
            "incognito":false,"active":window.current().is_some_and(|t|t.id()==tab.id()),"pinned":tab.pinned(),
            "discarded":page.is_none(),"status":if page.is_some_and(|p|H::is_loading(&p)){"loading"}else{"complete"}});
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
            info["title"] = json!(tab.title());
        }
        info
    }

    pub(super) async fn tabs(&self, app: &Rc<H>, method: &str, args: &Value) -> Result<Value> {
        let first = &args[0];
        let front = app.front().context("No window")?;
        let resolve = |value: &Value| -> Result<Found<H>> {
            if value.is_null() {
                return Ok((front.clone(), front.current().filter(|t| !t.controlled()).context("No active tab")?));
            }
            find(&**app, id(value)?).context("Unknown tab")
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
                let mut window = window_info(&*front);
                window["tabs"] = json!(tabs);
                Ok(window)
            }
            "windows.update" | "windows.get" | "windows.getCurrent" | "windows.getLastFocused" | "windows.getAll" => {
                let all = method == "windows.getAll";
                let explicit = matches!(method, "windows.get" | "windows.update");
                let opts = if explicit { &args[1] } else { first };
                let target = if explicit && first != -2 { id(first)? } else { front.id() };
                let mut windows = vec![];
                for w in app.windows() {
                    if (!all && w.id() != target)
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
                            Some(state @ ("minimized" | "maximized" | "normal" | "fullscreen")) => w.set_state(state),
                            Some(_) => bail!("Unsupported window state"),
                            None => (),
                        }
                        if opts["focused"] == true {
                            w.present()
                        }
                    }
                    let mut value = window_info(&*w);
                    if opts["populate"] == true {
                        let mut info: Vec<_> =
                            w.tabs().iter().filter(|t| !t.controlled()).map(|t| self.tab_info(&w, t)).collect();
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
                if let Some(page) = tab.page() {
                    frames.extend(self.bus.frames(tab.id(), &page).into_iter().map(|(_, info)| info));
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
                    app.windows().into_iter().find(|w| w.id() == target).context("Unknown window")?
                };
                let options = if first.is_object() { first } else { &args[1] };
                ensure!(options["format"].as_str().is_none_or(|f| f == "png"), "Only PNG is supported");
                let tab = window.current().context("No active tab")?;
                let page = tab.page().context("No page")?;
                let uri = tab.uri();
                let allowed = || {
                    self.enabled.get()
                        && !tab.controlled()
                        && !H::is_loading(&page)
                        && tab.uri() == uri
                        && matches("<all_urls>", &uri, false)
                        && window.current().and_then(|tab| tab.page()).as_ref() == Some(&page)
                        && (self.hosts().iter().any(|s| s == "<all_urls>")
                            || self.grant.borrow().as_ref().is_some_and(|(t, u)| *t == tab.id() && *u == uri))
                };
                ensure!(allowed(), "Capture requires all sites or activeTab");
                let picture = H::picture(&page).await?;
                ensure!(allowed(), "Document changed");
                ensure!(picture.len() <= 8 * 1024 * 1024, "Snapshot too large");
                Ok(json!(format!("data:image/png;base64,{}", glib::base64_encode(&picture))))
            }
            "tabs.query" => {
                let mut found = vec![];
                for window in app.windows() {
                    if (first["currentWindow"] == true || first["lastFocusedWindow"] == true || first["windowId"] == -2)
                        && !Rc::ptr_eq(&front, &window)
                    {
                        continue;
                    }
                    if first["windowId"].as_u64().is_some_and(|i| i != window.id() as u64) {
                        continue;
                    }
                    for tab in window.listed().iter().filter(|t| !t.controlled()) {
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
                        app.windows().into_iter().find(|b| *w == b.id()).context("Unknown window")?
                    } else {
                        front.clone()
                    };
                    let tab = window.add_tab(uri.unwrap_or(""), uri.unwrap_or(""));
                    (window, tab)
                } else {
                    resolve(if first.is_object() { &Value::Null } else { first })?
                };
                let previous = tab.extension();
                if let Some(uri) = uri {
                    ensure!(previous.as_ref().is_none_or(|id| id == &self.id), "Another extension owns this tab");
                    if own || previous.is_some() {
                        window.replace_tab(&tab, uri, own.then(|| self.id.clone()));
                    } else if !create {
                        match tab.page() {
                            Some(page) => H::load(&page, uri),
                            None => window.replace_tab(&tab, uri, None),
                        }
                    }
                }
                if props["active"].as_bool().unwrap_or(create) {
                    window.show_tab(&tab);
                }
                if let Some(pin) = props["pinned"].as_bool() {
                    window.pin_tab(&tab, pin);
                }
                Ok(self.tab_info(&window, &tab))
            }
            "tabs.remove" => {
                for item in first.as_array().map(|v| v.as_slice()).unwrap_or(std::slice::from_ref(first)) {
                    let (window, tab) = find(&**app, id(item)?).context("Unknown tab")?;
                    window.close_tab(&tab);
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

    async fn inject(&self, tab: &H::Tab, details: &Value, modern: bool, css: bool) -> Result<Value> {
        let uri = tab.uri();
        ensure!(self.access(tab) && matches("<all_urls>", &uri, false), "Missing host permission");
        let page = tab.page().context("Tab is asleep")?;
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
            || self.enabled.get() && self.access(tab) && tab.uri() == uri && tab.page().as_ref() == Some(&page);
        ensure!(valid(), "Access revoked");
        let frames = if all || ids.iter().any(|i| *i != 0) { self.bus.frames(tab.id(), &page) } else { vec![] };
        ensure!(ids.iter().all(|i| *i == 0 || frames.iter().any(|(_, f)| f["frameId"] == *i)), "Unknown frame");
        let mut results = vec![];
        let item = |id: Value, value: Value| if modern { json!({"frameId":id,"result":value}) } else { value };
        if top {
            let world = (!main).then_some(self.world.as_str());
            let guard = format!("if(location.href!=={}) throw Error('Document changed');\n", json!(uri));
            let mut value = Value::Null;
            for (i, source) in sources.iter().enumerate() {
                ensure!(valid(), "Access revoked");
                value = if func.is_some() && i + 1 == sources.len() {
                    H::call(&page, &format!("{guard}return await {source}"), world).await?
                } else {
                    H::run(&page, &format!("{guard}{source}"), world).await?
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
