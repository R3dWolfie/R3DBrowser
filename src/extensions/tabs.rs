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

fn address(value: &Value) -> Result<&str> {
    let uri = value.as_str().context("Invalid URL")?;
    ensure!(matches("<all_urls>", uri, false), "Expected an HTTP or HTTPS address");
    Ok(uri)
}

impl Runtime {
    pub(super) fn access(&self, tab: &Tab) -> bool {
        let uri = tab.uri();
        if tab.controlled() {
            return false;
        }
        self.allows(&uri) || self.grant.borrow().as_ref().is_some_and(|(id, url)| *id == tab.id && url == &uri)
    }

    pub(super) fn tab_info(&self, window: &Browser, tab: &Tab) -> Value {
        let view = tab.view.borrow().clone();
        let mut info = json!({"id":tab.id,"windowId":window_id(window),"index":window.tab_view().page_position(&tab.page),
            "incognito":false,"active":window.current().is_some_and(|t|t.id==tab.id),"pinned":tab.page.is_pinned(),
            "discarded":view.is_none(),"status":if view.is_some_and(|v|v.is_loading()){"loading"}else{"complete"}});
        if self.has("tabs") || self.access(tab) {
            info["url"] = json!(tab.uri());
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
                Ok(if method.ends_with("AllFrames") {
                    json!([frame])
                } else if first["frameId"] == 0 {
                    frame
                } else {
                    Value::Null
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
                        && (self.hosts.iter().any(|s| s == "<all_urls>")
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
                let uri = props.get("url").map(address).transpose()?;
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
                if props["active"].as_bool().unwrap_or(create) {
                    window.tab_view().set_selected_page(&tab.page);
                }
                if !create && let Some(uri) = uri {
                    let view = tab.view.borrow().clone();
                    if let Some(view) = view {
                        view.load_uri(uri);
                    } else {
                        ensure!(window.current().is_some_and(|t| t.id == tab.id), "Tab is asleep");
                        window.navigate(uri);
                    }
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
                ensure!(
                    details["world"].as_str().is_none_or(|w| w == "ISOLATED")
                        && details["allFrames"] != true
                        && details["target"]["allFrames"] != true
                        && details["target"]["frameIds"].is_null()
                        && details["target"]["documentIds"].is_null()
                        && details["frameId"].as_u64().unwrap_or(0) == 0,
                    "Only the top frame in the isolated world is supported"
                );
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
        let mut sources = vec![];
        for file in strings(&details["files"]).chain(details["file"].as_str()) {
            let (dir, name) = (self.dir.clone(), package::relative(file).to_owned());
            let bytes = gio::spawn_blocking(move || package::bytes(&dir, &name))
                .await
                .map_err(|_| anyhow::anyhow!("Read failed"))??;
            sources.push(String::from_utf8(bytes)?);
        }
        if let Some(code) = details[if css && modern { "css" } else { "code" }].as_str() {
            sources.push(code.into());
        }
        let func = details["func"].as_str();
        ensure!(func.is_some() || !sources.is_empty(), "No script or CSS");
        // WebKit may commit a different document between the native check and evaluation.
        let guard = format!("if(location.href!=={}) throw Error('Document changed');\n", json!(uri));
        let run = async |script: String, asynchronous: bool| -> Result<Value> {
            ensure!(
                self.enabled.get() && self.access(tab) && tab.uri() == uri && !script.contains('\0'),
                "Access revoked"
            );
            let code = format!("{guard}{script}");
            let result = if asynchronous {
                view.call_async_javascript_function_future(&code, None, Some(&self.world), None).await?
            } else {
                view.evaluate_javascript_future(&code, Some(&self.world), None).await?
            };
            Ok(result.to_json(0).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
        };
        if !css {
            run(self.shim(false, false), false).await?;
        }
        let mut result = Value::Null;
        for source in sources {
            if css {
                run(format!("(()=>{{const s=document.createElement('style');s.textContent={};document.documentElement.append(s)}})()",json!(source)),false).await?;
            } else {
                result = run(source, false).await?;
            }
        }
        if let Some(func) = func {
            let args = details["args"].as_array().cloned().unwrap_or_default();
            result = run(format!("return await ({func})(...{});", json!(args)), true).await?;
        }
        Ok(if css {
            Value::Null
        } else if modern {
            json!([{"frameId":0,"result":result}])
        } else {
            json!([result])
        })
    }
}
