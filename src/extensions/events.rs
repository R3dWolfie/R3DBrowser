//! WebKit can evaluate code in the top frame only. A pending reply per listening context
//! lets us reach subframes too, without DOM events, polling timers or page-visible channels.
use super::*;
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use std::collections::VecDeque;
use webkit6::{ScriptMessageReply, javascriptcore as jsc};

fn frame(key: &str) -> u32 {
    key.split_once(':').and_then(|(frame, _)| frame.parse().ok()).unwrap_or(0)
}

struct Reply(ScriptMessageReply, jsc::Context);
impl Reply {
    fn finish(self, result: Result<Value>) {
        match result {
            Ok(value) => self.0.return_value(&jsc::Value::from_json(&self.1, &value.to_string())),
            Err(e) => self.0.return_error_message(&e.to_string().replace('\0', "")),
        }
    }
}

struct Listener {
    view: glib::WeakRef<WebView>,
    tab: Option<u32>,
    events: HashSet<String>,
    info: Option<Value>,
    waiting: Option<Reply>,
    queue: VecDeque<Value>,
}

#[derive(Default)]
pub(super) struct Bus {
    contexts: RefCell<HashMap<String, Listener>>,
    responses: RefCell<HashMap<String, oneshot::Sender<Result<Value>>>>,
    ports: RefCell<HashMap<String, (String, String)>>,
}

impl Bus {
    pub fn close(&self) {
        let contexts = self.contexts.take();
        self.responses.take();
        self.ports.take();
        for c in contexts.into_values() {
            if let Some(reply) = c.waiting {
                reply.finish(Ok(Value::Null));
            }
        }
    }

    pub fn prune(&self, view: &WebView) {
        let keys: Vec<_> = self
            .contexts
            .borrow()
            .iter()
            .filter(|(_, c)| c.view.upgrade().as_ref().is_none_or(|v| v == view))
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            self.leave(&key);
        }
    }

    fn leave(&self, key: &str) {
        let old = self.contexts.borrow_mut().remove(key);
        if let Some(reply) = old.and_then(|c| c.waiting) {
            reply.finish(Ok(Value::Null));
        }
        let ids: Vec<_> =
            self.ports.borrow().iter().filter(|(_, (a, b))| a == key || b == key).map(|(k, _)| k.clone()).collect();
        for id in ids {
            let _ = self.port(key, &id, true, &Value::Null);
        }
    }

    fn send(&self, key: &str, packet: Value) -> Result<()> {
        let reply = {
            let mut contexts = self.contexts.borrow_mut();
            let c = contexts.get_mut(key).context("No receiving end")?;
            ensure!(c.view.upgrade().is_some(), "Context closed");
            if let Some(reply) = c.waiting.take() {
                reply
            } else {
                ensure!(c.queue.len() < 64, "Receiver busy");
                c.queue.push_back(packet);
                return Ok(());
            }
        };
        reply.finish(Ok(packet));
        Ok(())
    }

    fn targets(&self, name: &str, tab: Option<u32>, except: &str) -> Vec<String> {
        self.contexts
            .borrow()
            .iter()
            .filter(|(k, c)| {
                k.as_str() != except && c.tab == tab && c.events.contains(name) && c.view.upgrade().is_some()
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn port(&self, key: &str, id: &str, close: bool, message: &Value) -> Result<Value> {
        let (a, b) = self.ports.borrow().get(id).cloned().context("Port closed")?;
        ensure!(key == a || key == b, "Invalid port");
        if close {
            self.ports.borrow_mut().remove(id);
        }
        self.send(if key == a { &b } else { &a }, json!({"port":id,"close":close,"message":message}))?;
        Ok(Value::Null)
    }

    fn subscribe(&self, key: &str, view: &WebView, tab: Option<u32>, names: &Value) -> Result<()> {
        let mut contexts = self.contexts.borrow_mut();
        contexts.retain(|_, c| c.view.upgrade().is_some());
        ensure!(contexts.len() < 4096 || contexts.contains_key(key), "Too many frames");
        let c = contexts.entry(key.to_string()).or_insert_with(|| Listener {
            view: view.downgrade(),
            tab,
            events: Default::default(),
            info: None,
            waiting: None,
            queue: Default::default(),
        });
        ensure!(c.view.upgrade().as_ref() == Some(view), "Invalid context");
        c.events = package::strings(names).map(str::to_owned).collect();
        Ok(())
    }

    pub(super) fn frames(&self, tab: u32, view: &WebView) -> Vec<(String, Value)> {
        self.contexts
            .borrow()
            .iter()
            .filter(|(_, c)| c.tab == Some(tab) && c.view.upgrade().as_ref() == Some(view))
            .filter_map(|(k, c)| Some((k.clone(), c.info.clone()?)))
            .collect()
    }

    pub(super) async fn inject(&self, key: &str, sources: &[String]) -> Result<Value> {
        let id = glib::uuid_string_random().to_string();
        let (tx, rx) = oneshot::channel();
        self.responses.borrow_mut().insert(id.clone(), tx);
        let result = timeout(
            async {
                self.send(key, json!({"response":id,"sources":sources}))?;
                rx.await.context("Frame closed")?
            },
            5,
        )
        .await;
        self.responses.borrow_mut().remove(&id);
        result
    }

    fn wait(&self, key: &str, view: &WebView, reply: Reply) {
        let queued = {
            let mut contexts = self.contexts.borrow_mut();
            if let Some(c) =
                contexts.get_mut(key).filter(|c| c.view.upgrade().as_ref() == Some(view) && c.waiting.is_none())
            {
                if let Some(value) = c.queue.pop_front() {
                    value
                } else {
                    c.waiting = Some(reply);
                    return;
                }
            } else {
                Value::Null
            }
        };
        reply.finish(Ok(queued));
    }
}

pub(super) async fn timeout<T>(future: impl Future<Output = Result<T>>, seconds: u64) -> Result<T> {
    match select(Box::pin(future), glib::timeout_future(Duration::from_secs(seconds))).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => bail!("Extension timed out"),
    }
}

impl Runtime {
    pub(super) fn handle(
        self: &Rc<Self>,
        app: &Rc<App>,
        view: &WebView,
        tab: Option<u32>,
        manager: &UserContentManager,
    ) -> glib::SignalHandlerId {
        let (weak, owner, source) = (Rc::downgrade(self), Rc::downgrade(app), view.downgrade());
        manager.connect_script_message_with_reply_received(Some(&self.world), move |_, value, reply| {
            let (Some(rt), Some(app), Some(view), Some(ctx)) =
                (weak.upgrade(), owner.upgrade(), source.upgrade(), value.context())
            else {
                reply.return_error_message("Context closed");
                return true;
            };
            let reply = Reply(reply.clone(), ctx);
            let raw = value.to_str();
            let result = (|| -> Result<(String, String, Value)> {
                ensure!(rt.enabled.get() && raw.len() <= 8 * 1024 * 1024, "Invalid request");
                let uri = view.uri().unwrap_or_default();
                if let Some(id) = tab {
                    ensure!(
                        tabs::find(&app, id).is_some_and(|(_, tab)| tab.view.borrow().as_ref() == Some(&view))
                            && package::matches("<all_urls>", &uri, false),
                        "Inactive tab"
                    );
                } else {
                    ensure!(uri.starts_with(&format!("r3dext://{}/", rt.id)), "Invalid extension page");
                }
                let (key, method, args): (String, String, Value) = serde_json::from_str(&raw)?;
                ensure!(key.len() <= 80 && args.is_array() && !raw.contains("\\u0000"), "Invalid arguments");
                Ok((key, method, args))
            })();
            let (key, method, args) = match result {
                Ok(call) => call,
                Err(e) => {
                    reply.finish(Err(e));
                    return true;
                }
            };
            match method.as_str() {
                #[cfg(test)]
                "diagnostic" if std::env::var_os("R3D_CASE").is_some() => {
                    compat::record(&view, &args[0]);
                    reply.finish(Ok(Value::Null));
                }
                "ready" if tab.is_none() && rt.background.borrow().as_ref() == Some(&view) => {
                    rt.background_ready.set(true);
                    reply.finish(Ok(Value::Null));
                }
                "domReady" if tab.is_some() && rt.has("webNavigation") => {
                    rt.navigation(
                        &app,
                        tab.unwrap(),
                        "webNavigation.onDOMContentLoaded",
                        &view.uri().unwrap_or_default(),
                    );
                    reply.finish(Ok(Value::Null));
                }
                "frame" if tab.is_some() && frame(&key) != 0 && rt.allows(args[0].as_str().unwrap_or("")) => {
                    // The URL is metadata only. Eligibility comes from WebKit's
                    // allow list and the live view, never from the reported URL.
                    let result = rt.bus.subscribe(&key, &view, tab, &Value::Null).map(|_| {
                        if let Some(c) = rt.bus.contexts.borrow_mut().get_mut(&key) {
                            c.info = Some(json!({
                                "frameId": frame(&key), "url": args[0],
                                "parentFrameId": if args[1] == true { 0 } else { -1 },
                                "errorOccurred": false
                            }));
                        }
                        Value::Null
                    });
                    reply.finish(result);
                }
                "listen" => {
                    if rt.background.borrow().as_ref() == Some(&view) {
                        rt.listeners.replace(package::strings(&args).map(str::to_owned).collect());
                    }
                    if tab.is_none() && rt.has("cookies") && package::strings(&args).any(|name| name == "cookies.onChanged") {
                        api::watch_cookies(&app);
                    }
                    reply.finish(rt.bus.subscribe(&key, &view, tab, &args).map(|_| Value::Null));
                }
                "wait" => rt.bus.wait(&key, &view, reply),
                "leave" => {
                    rt.bus.leave(&key);
                    reply.finish(Ok(Value::Null));
                }
                "respond" => {
                    let tx = rt.bus.responses.borrow_mut().remove(args[0].as_str().unwrap_or(""));
                    if let Some(tx) = tx {
                        let _ = tx.send(if let Some(e) = args[2].as_str() {
                            Err(anyhow::anyhow!("{e}"))
                        } else {
                            Ok(args[1].clone())
                        });
                    }
                    reply.finish(Ok(Value::Null));
                }
                _ => {
                    rt.idle.set(Instant::now());
                    glib::spawn_future_local(async move {
                        let operation = async {
                            ensure!(rt.enabled.get(), "Extension disabled");
                            if tab.is_some() {
                                ensure!(
                                    method.starts_with("storage.")
                                        || matches!(
                                            method.as_str(),
                                            "runtime.sendMessage"
                                                | "runtime.connect"
                                                | "port"
                                                | "disconnect"
                                                | "publicScript"
                                        ),
                                    "Not available to content scripts"
                                );
                                ensure!(
                                    !method.starts_with("storage.session.")
                                        || (rt.session_open.get() && method != "storage.session.setAccessLevel"),
                                    "Session storage is closed to content scripts"
                                );
                            }
                            match method.as_str() {
                                "runtime.sendMessage" | "tabs.sendMessage" | "runtime.connect" | "tabs.connect" => {
                                    rt.message(&app, &view, tab, &key, &method, &args).await
                                }
                                "publicScript" if frame(&key) == 0 && tab.is_some() => {
                                    rt.public_script(&app, &view, tab.unwrap(), &args).await
                                }
                                "webRequest.cancelRules" if rt.background.borrow().as_ref() == Some(&view) => {
                                    rt.cancel_rules(&app, &args[0]).await
                                }
                                "tabs.getCurrent" => Ok(rt.own_tab(&app, &view).unwrap_or_default()),
                                "port" | "disconnect" => rt.bus.port(
                                    &key,
                                    args[0].as_str().context("Missing port")?,
                                    method == "disconnect",
                                    &args[1],
                                ),
                                _ => rt.call(&app, &method, &args).await,
                            }
                        };
                        // The user may need time to review the native prompt.
                        let result = if method == "permissions.request" {
                            operation.await
                        } else {
                            timeout(operation, 25).await
                        };
                        reply.finish(result);
                    });
                }
            }
            true
        })
    }

    pub(super) fn listens_for_requests(&self) -> bool {
        !self.background_loaded.get()
            || self.listeners.borrow().iter().any(|n| n.starts_with("webRequest."))
            || self
                .bus
                .contexts
                .borrow()
                .values()
                .any(|c| c.tab.is_none() && c.events.iter().any(|n| n.starts_with("webRequest.")))
    }

    pub(super) fn interested(&self, name: &str) -> bool {
        // On a cold start we learn subscriptions on the first real tab event.
        (!self.background_loaded.get() && self.background_path().is_some())
            || self.listeners.borrow().contains(name)
            || !self.bus.targets(name, None, "").is_empty()
    }

    /// Whether one of the extension's own pages that is open now listens for this event.
    pub(super) fn hears(&self, name: &str) -> bool {
        !self.bus.targets(name, None, "").is_empty()
    }

    /// Sends an event to the extension's pages that are open now, and starts none for it.
    pub(super) fn tell(&self, name: &str, args: Value) {
        for key in self.bus.targets(name, None, "") {
            let _ = self.bus.send(&key, json!({"name":name,"args":args}));
        }
    }

    pub(super) fn tab_event(self: &Rc<Self>, app: &Rc<App>, name: &'static str, args: Value) {
        if self.interested(name) {
            self.event(app, name, args)
        }
    }

    pub(super) fn event(self: &Rc<Self>, app: &Rc<App>, name: &'static str, args: Value) {
        let (rt, app) = (self.clone(), app.clone());
        glib::spawn_future_local(async move {
            if !rt.enabled.get() {
                return;
            }
            if !name.starts_with("storage.") || !rt.background_loaded.get() || rt.listeners.borrow().contains(name) {
                let _ = rt.wake(&app).await;
            }
            let keys: Vec<_> = rt
                .bus
                .contexts
                .borrow()
                .iter()
                .filter(|(_, c)| c.events.contains(name) && (c.tab.is_none() || name.starts_with("storage.")))
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                let _ = rt.bus.send(&key, json!({"name":name,"args":args}));
            }
        });
    }

    async fn message(
        self: &Rc<Self>,
        app: &Rc<App>,
        view: &WebView,
        source: Option<u32>,
        key: &str,
        method: &str,
        args: &Value,
    ) -> Result<Value> {
        let target = if method.starts_with("tabs.") { Some(tabs::id(&args[0])?) } else { None };
        if let Some(id) = target {
            ensure!(tabs::find(app, id).is_some(), "Unknown tab");
        }
        let index = usize::from(target.is_some());
        let mut sender = json!({"id":self.id});
        if let Some(id) = source {
            let (window, tab) = tabs::find(app, id).context("Closed tab")?;
            sender["tab"] = self.tab_info(&window, &tab);
            // Frame numbers are only routing hints inside this world, never authority.
            sender["frameId"] = json!(frame(key));
            // A script may be in a cross-origin frame. Do not leak the top URL merely
            // because some frame was eligible for injection.
            if frame(key) == 0
                && let Some(url) = sender["tab"].get("url").cloned()
            {
                sender["url"] = url;
            }
        } else {
            if let Some(info) = self.own_tab(app, view) {
                sender["tab"] = info;
                sender["frameId"] = json!(0);
            }
            sender["url"] = json!(view.uri().as_deref());
            sender["origin"] = json!(format!("r3dext://{}", self.id));
        }
        if target.is_none() {
            self.wake(app).await?;
        }
        let connect = method.ends_with("connect");
        let name = if connect { "runtime.onConnect" } else { "runtime.onMessage" };
        let mut targets = self.bus.targets(name, target, key);
        if target.is_some()
            && let Some(id) = args[1 + usize::from(!connect)]["frameId"].as_u64()
        {
            targets.retain(|k| frame(k) as u64 == id);
        }
        ensure!(!targets.is_empty(), "Could not establish connection. Receiving end does not exist.");
        if connect {
            let id = args[index]["id"].as_str().context("Missing port")?;
            self.bus.ports.borrow_mut().insert(id.into(), (key.into(), targets[0].clone()));
            self.bus.send(&targets[0], json!({"name":name,"args":[args[index],sender]}))?;
            return Ok(Value::Null);
        }
        let id = glib::uuid_string_random().to_string();
        let (tx, rx) = oneshot::channel();
        self.bus.responses.borrow_mut().insert(id.clone(), tx);
        for to in targets {
            let _ = self.bus.send(&to, json!({"name":name,"args":[args[index],sender],"response":id}));
        }
        let result = timeout(async { rx.await.context("Context closed")? }, 12).await;
        self.bus.responses.borrow_mut().remove(&id);
        result
    }
}
