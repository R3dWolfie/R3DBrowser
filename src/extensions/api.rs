use super::*;
use package::strings;
use std::path::PathBuf;

pub fn storage_path(app: &App, id: &str) -> PathBuf {
    app.data_dir.join("extension-storage").join(format!("{id}.json"))
}

fn change(data: &mut Value, method: &str, arg: &Value) -> Result<(Value, Value)> {
    let mut changes = json!({});
    let map = data.as_object_mut().context("Invalid storage")?;
    let keys: Vec<String> = if let Some(key) = arg.as_str() {
        vec![key.into()]
    } else if let Some(defaults) = arg.as_object() {
        defaults.keys().cloned().collect()
    } else if arg.is_null() || method == "clear" {
        map.keys().cloned().collect()
    } else {
        strings(arg).map(str::to_owned).collect()
    };
    let mut result = json!({});
    match method {
        "getKeys" => result = json!(map.keys().collect::<Vec<_>>()),
        "get" | "getBytesInUse" => {
            let mut size = 0;
            for key in keys {
                if let Some(v) = map.get(&key).or_else(|| arg.get(&key)) {
                    size += key.len() + v.to_string().len();
                    result[&key] = v.clone();
                }
            }
            if method == "getBytesInUse" {
                result = json!(size);
            }
        }
        "set" => {
            for (key, value) in arg.as_object().context("Expected an object")? {
                if map.get(key) == Some(value) {
                    continue;
                }
                changes[key] = json!({"newValue":value});
                if let Some(old) = map.insert(key.clone(), value.clone()) {
                    changes[key]["oldValue"] = old;
                }
            }
            result = Value::Null;
        }
        "clear" | "remove" => {
            ensure!(method == "clear" || arg.is_string() || arg.is_array(), "Missing keys");
            for key in keys {
                if let Some(old) = map.remove(&key) {
                    changes[key] = json!({"oldValue":old});
                }
            }
            result = Value::Null;
        }
        _ => bail!("Unknown storage method"),
    }
    ensure!(data.to_string().len() <= 10 * 1024 * 1024, "Storage quota exceeded");
    Ok((result, changes))
}

pub(super) struct Alarm {
    details: Value,
    timer: glib::JoinHandle<()>,
}
impl Drop for Alarm {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

fn now() -> f64 {
    glib::real_time() as f64 / 1000.0
}

impl Runtime {
    async fn storage(self: &Rc<Self>, app: &Rc<App>, method: &str, arg: &Value) -> Result<Value> {
        ensure!(self.has("storage"), "Missing storage permission");
        let (area, op) = method.split_once('.').context("Invalid storage area")?;
        let _lock = self.local.lock().await;
        ensure!(self.enabled.get(), "Disabled");
        let (result, changes) = match area {
            "managed" => {
                ensure!(matches!(op, "get" | "getBytesInUse" | "getKeys"), "Managed storage is read-only");
                change(&mut json!({}), op, arg)?
            }
            "session" => {
                let mut data = self.session.borrow().clone();
                let result = change(&mut data, op, arg)?;
                self.session.replace(data);
                result
            }
            "local" | "sync" => {
                let path = storage_path(app, &self.id);
                let (arg, op) = (arg.clone(), op.to_owned());
                gio::spawn_blocking(move || -> Result<_> {
                    let mut data = match std::fs::read(&path) {
                        Ok(bytes) => serde_json::from_slice(&bytes)?,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
                        Err(e) => return Err(e.into()),
                    };
                    let (result, changes) = change(&mut data, &op, &arg)?;
                    if changes != json!({}) {
                        let parent = path.parent().unwrap();
                        std::fs::create_dir_all(parent)?;
                        let file = tempfile::NamedTempFile::new_in(parent)?;
                        serde_json::to_writer(&file, &data)?;
                        file.persist(&path)?;
                    }
                    Ok((result, changes))
                })
                .await
                .map_err(|_| anyhow::anyhow!("Storage failed"))??
            }
            _ => bail!("Invalid storage area"),
        };
        if changes != json!({}) {
            self.event(app, "storage.onChanged", json!([changes, area]));
            let event = match area {
                "session" => "storage.session.onChanged",
                "sync" => "storage.sync.onChanged",
                _ => "storage.local.onChanged",
            };
            self.event(app, event, json!([changes]));
        }
        Ok(result)
    }

    fn alarm(self: &Rc<Self>, app: &Rc<App>, method: &str, args: &Value) -> Result<Value> {
        ensure!(self.has("alarms"), "Missing alarms permission");
        let name = args[0].as_str().unwrap_or("").to_owned();
        match method {
            "alarms.get" => Ok(self.alarms.borrow().get(&name).map(|v| v.details.clone()).unwrap_or_default()),
            "alarms.getAll" => Ok(Value::Array(self.alarms.borrow().values().map(|v| v.details.clone()).collect())),
            "alarms.clear" => Ok(json!(self.alarms.borrow_mut().remove(&name).is_some())),
            "alarms.clearAll" => Ok(json!(!self.alarms.take().is_empty())),
            "alarms.create" => {
                let spec = if args[0].is_object() { &args[0] } else { &args[1] };
                let period = spec["periodInMinutes"].as_f64();
                let delay = spec["when"]
                    .as_f64()
                    .map(|t| t - now())
                    .or_else(|| spec["delayInMinutes"].as_f64().or(period).map(|m| m * 60000.))
                    .context("Missing alarm time")?
                    .max(1.);
                ensure!(
                    delay < 4e9
                        && period.is_none_or(|p| (0.001..60000.).contains(&p))
                        && self.alarms.borrow().len() < 500,
                    "Invalid alarm"
                );
                let mut details = json!({"name":name,"scheduledTime":now()+delay});
                if let Some(p) = period {
                    details["periodInMinutes"] = json!(p);
                }
                let (weak, owner, key) = (Rc::downgrade(self), Rc::downgrade(app), name.clone());
                let timer = glib::spawn_future_local(async move {
                    let mut wait = delay;
                    loop {
                        glib::timeout_future(Duration::from_millis(wait as u64)).await;
                        let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) else {
                            return;
                        };
                        let details = rt.alarms.borrow().get(&key).map(|a| a.details.clone());
                        let Some(details) = details else { return };
                        rt.event(&app, "alarms.onAlarm", json!([details]));
                        let Some(p) = period else {
                            rt.alarms.borrow_mut().remove(&key);
                            return;
                        };
                        wait = p * 60000.;
                        if let Some(alarm) = rt.alarms.borrow_mut().get_mut(&key) {
                            alarm.details["scheduledTime"] = json!(now() + wait);
                        }
                    }
                });
                self.alarms.borrow_mut().insert(name, Alarm { details, timer });
                Ok(Value::Null)
            }
            _ => bail!("Unknown alarm method"),
        }
    }

    async fn cookies(&self, app: &App, method: &str, details: &Value) -> Result<Value> {
        ensure!(self.has("cookies"), "Missing cookies permission");
        let uri = details["url"].as_str().context("Cookies require a URL")?;
        ensure!(self.allows(uri), "Missing host permission");
        let url = url::Url::parse(uri)?;
        let host = url.host_str().context("Missing host")?;
        let manager = app.session.cookie_manager().context("No cookie manager")?;
        let name = details["name"].as_str();
        ensure!(name.is_some() || method == "cookies.getAll", "Missing name");
        if method == "cookies.set" {
            let name = name.unwrap();
            let value = details["value"].as_str().unwrap_or("");
            let path = details["path"].as_str().unwrap_or("/");
            ensure!(
                details["domain"].is_null()
                    && path.starts_with('/')
                    && !name.is_empty()
                    && !name.contains([';', '='])
                    && !value.contains(';')
                    && !path.contains(';')
                    && ![name, value, path].iter().any(|s| s.chars().any(char::is_control)),
                "Only valid host-only cookies are supported"
            );
            let secure = details["secure"] == true;
            ensure!(!secure || url.scheme() == "https", "Secure cookie requires HTTPS");
            let mut cookie = soup::Cookie::new(name, value, host, path, -1);
            cookie.set_secure(secure);
            cookie.set_http_only(details["httpOnly"] == true);
            if let Some(t) = details["expirationDate"].as_f64() {
                cookie.set_expires(&glib::DateTime::from_unix_utc(t as i64)?);
            }
            manager.add_cookie_future(&cookie).await?;
            return Ok(cookie_json(&mut cookie));
        }
        let mut found = vec![];
        for mut cookie in manager.cookies_future(url.as_str()).await? {
            let details_json = cookie_json(&mut cookie);
            if ["name", "domain", "path", "secure", "session"]
                .iter()
                .any(|k| !details[k].is_null() && details[k] != details_json[k])
            {
                continue;
            }
            if method == "cookies.remove" {
                ensure!(self.enabled.get() && details_json["domain"] == host, "Cannot remove a parent domain cookie");
                manager.delete_cookie_future(&cookie).await?;
                return Ok(json!({"url":uri,"name":name,"storeId":"0"}));
            }
            found.push(details_json);
        }
        match method {
            "cookies.getAll" => Ok(Value::Array(found)),
            "cookies.get" | "cookies.remove" => Ok(found.into_iter().next().unwrap_or_default()),
            _ => bail!("Unknown cookie method"),
        }
    }

    fn notification(self: &Rc<Self>, app: &Rc<App>, id: &str, info: &Value) -> Result<gio::Notification> {
        ensure!(
            id.len() <= 512
                && (self.notifications.borrow().len() < 128 || self.notifications.borrow().contains_key(id)),
            "Too many notifications"
        );
        let title = info["title"].as_str().context("Missing notification title")?;
        let notification = gio::Notification::new(&format!("{} — {title}", self.name));
        notification.set_body(info["message"].as_str());
        if app.gtk.lookup_action("extension-notification").is_none() {
            let action = gio::SimpleAction::new("extension-notification", Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(app);
            action.connect_activate(move |_, arg| {
                let (Some(app), Some(token)) = (weak.upgrade(), arg.and_then(|s| s.str())) else { return };
                for rt in app.extensions.running() {
                    let id =
                        rt.notifications.borrow().iter().find(|(_, value)| *value == token).map(|(id, _)| id.clone());
                    if let Some(id) = id {
                        rt.notifications.borrow_mut().remove(&id);
                        if rt.has("notifications") {
                            rt.event(&app, "notifications.onClicked", json!([id]));
                        }
                        break;
                    }
                }
            });
            app.gtk.add_action(&action);
        }
        let token = glib::uuid_string_random().to_string();
        notification.set_default_action_and_target_value("app.extension-notification", Some(&token.to_variant()));
        self.notifications.borrow_mut().insert(id.to_owned(), token);
        Ok(notification)
    }

    pub(super) async fn call(self: &Rc<Self>, app: &Rc<App>, method: &str, args: &Value) -> Result<Value> {
        let first = &args[0];
        if let Some(op) = method.strip_prefix("storage.") {
            return self.storage(app, op, first).await;
        }
        if method.starts_with("declarativeNetRequest.") || method.ends_with("ContentScripts") {
            return self.dynamic_call(app, method, first).await;
        }
        if method.starts_with("windows.")
            || method.starts_with("webNavigation.")
            || method.starts_with("tabs.")
            || method.starts_with("scripting.")
        {
            return self.tabs(app, method, args).await;
        }
        if method.starts_with("cookies.") {
            return self.cookies(app, method, first).await;
        }
        if method.starts_with("contextMenus.") {
            return self.menu_call(method, args);
        }
        if method.starts_with("alarms.") {
            return self.alarm(app, method, args);
        }
        if let Some(op) = method.strip_prefix("action.") {
            return self.action_call(app, op, first);
        }
        match method {
            "extension.isAllowedIncognitoAccess" => Ok(json!(app.settings.borrow().private_extensions.contains(&self.id))),
            "browserSettings.homepage" => {
                ensure!(self.has("browserSettings"), "Missing browserSettings permission");
                Ok(json!({"value":app.settings.borrow().homepage,"levelOfControl":"not_controllable"}))
            }
            "runtime.setUninstallURL" => {
                let raw = first.as_str().context("Expected URL")?;
                ensure!(
                    raw.is_empty() || (raw.len() <= 1023 && package::matches("<all_urls>", raw, false)),
                    "Invalid uninstall URL"
                );
                let _lock = self.local.lock().await;
                ensure!(self.enabled.get(), "Disabled");
                dynamic::save(storage_path(app, &self.id).with_extension("uninstall"), json!(raw)).await?;
                Ok(Value::Null)
            }
            "runtime.openOptionsPage" => {
                self.options_page(app, &app.front().window)?;
                Ok(Value::Null)
            }
            "permissions.getAll" | "permissions.request" | "permissions.contains" | "permissions.remove" => {
                self.permissions(app, method, first).await
            }
            "commands.getAll" => {
                let commands=self.manifest["commands"].as_object().into_iter().flatten().map(|(name,cmd)|
                    json!({"name":name,"description":cmd["description"],"shortcut":toolbar::shortcut(cmd)}));
                Ok(Value::Array(commands.collect()))
            }
            "notifications.create" | "notifications.clear" => {
                ensure!(self.has("notifications") && app.gtk.application_id().is_some(), "Notifications unavailable");
                let id = first
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| glib::uuid_string_random().into());
                let key = format!("{}-{id}", self.id);
                if method == "notifications.clear" {
                    if self.notifications.borrow_mut().remove(&id).is_none() {
                        return Ok(json!(false));
                    }
                    app.gtk.withdraw_notification(&key);
                    return Ok(json!(true));
                }
                let info = if first.is_object() { first } else { &args[1] };
                let notification = self.notification(app, &id, info)?;
                app.gtk.send_notification(Some(&key), &notification);
                Ok(json!(id))
            }
            _ => bail!("Unsupported extension API"),
        }
    }
}

fn cookie_json(c: &mut soup::Cookie) -> Value {
    let expires = c.expires().map(|t| t.to_unix());
    let domain = c.domain().unwrap_or_default();
    json!({"name":c.name().as_deref(),"value":c.value().as_deref(),"domain":domain.as_str(),"path":c.path().as_deref(),
        "secure":c.is_secure(),"httpOnly":c.is_http_only(),"expirationDate":expires,"session":expires.is_none(),
        "storeId":"0","hostOnly":!domain.starts_with('.')})
}

#[test]
fn storage_defaults_deltas_and_removal() {
    let mut data = json!({"zero":0});
    let (value, _) = change(&mut data, "get", &json!({"zero":1,"missing":2})).unwrap();
    assert_eq!(value, json!({"zero":0,"missing":2}));
    let (_, delta) = change(&mut data, "set", &json!({"zero":0,"other":[null]})).unwrap();
    assert_eq!(delta, json!({"other":{"newValue":[null]}}));
    assert!(change(&mut data, "remove", &Value::Null).is_err());
    let (_, delta) = change(&mut data, "remove", &json!(["other"])).unwrap();
    assert_eq!(delta, json!({"other":{"oldValue":[null]}}));
    change(&mut data, "clear", &Value::Null).unwrap();
    assert_eq!(data, json!({}));
}
