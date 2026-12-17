//! Optional grants are per installation and rechecked against every new manifest.
use super::*;
use package::{patterns, strings};
use std::collections::BTreeSet;

type Grants = BTreeSet<String>;
fn data(m: &Value) -> &Value {
    &m["browser_specific_settings"]["gecko"]["data_collection_permissions"]
}

fn optional(p: &Package, key: &str) -> bool {
    if let Some(category) = key.strip_prefix("data:") {
        return strings(&data(&p.manifest)["optional"]).any(|s| s == category && s != "none");
    }
    let list = strings(&p.manifest["optional_permissions"]);
    if !patterns(key).is_empty() {
        let hosts =
            list.chain(strings(&p.manifest["optional_host_permissions"])).map(str::to_string).collect::<Vec<_>>();
        return Package::covers(&hosts, key);
    }
    matches!(key, "tabs" | "activeTab" | "cookies" | "notifications" | "scripting")
        && list.into_iter().any(|s| s == key)
}

pub(super) fn granted(app: &App, p: &Package) -> Grants {
    app.settings
        .borrow()
        .extension_grants
        .get(&p.id)
        .into_iter()
        .flatten()
        .filter(|s| optional(p, s))
        .cloned()
        .collect()
}

fn describe(keys: &Grants) -> Value {
    let mut result = json!({"permissions":[],"origins":[],"data_collection":[]});
    for key in keys {
        let (kind, name) = if let Some(s) = key.strip_prefix("data:") {
            ("data_collection", s)
        } else if !patterns(key).is_empty() {
            ("origins", key.as_str())
        } else {
            ("permissions", key.as_str())
        };
        result[kind].as_array_mut().unwrap().push(json!(name));
    }
    result
}

pub(crate) fn category_name(category: &str) -> String {
    category
        .chars()
        .flat_map(|c| if c.is_uppercase() { vec![' ', c.to_ascii_lowercase()] } else { vec![c] })
        .collect::<String>()
}

impl Runtime {
    pub(crate) async fn reset_access(self: &Rc<Self>, app: &Rc<App>) {
        let _lock = app.extensions.busy.lock().await;
        let _storage = self.local.lock().await;
        if self.enabled.get() {
            app.change(|s| {
                s.extension_grants.remove(&self.id);
            });
            deactivate(app, &self.id);
            start(app, self.package.clone()).await;
            refresh(app);
        }
    }

    pub(super) fn hosts(&self) -> Vec<String> {
        let mut hosts = self.package.hosts.clone();
        hosts.extend(self.optional.borrow().iter().filter(|k| !patterns(k).is_empty()).cloned());
        hosts
    }
    pub(super) fn allows(&self, uri: &str) -> bool {
        self.package.allows(uri) || self.optional.borrow().iter().any(|p| package::matches(p, uri, false))
    }
    pub(super) fn covers(&self, pattern: &str) -> bool {
        Package::covers(&self.hosts(), pattern)
    }
    pub(super) fn has(&self, key: &str) -> bool {
        self.package.has(key) || self.optional.borrow().contains(key)
    }

    pub(super) async fn permissions(self: &Rc<Self>, app: &Rc<App>, method: &str, arg: &Value) -> Result<Value> {
        self.permission_change(app, method, arg, None).await
    }

    pub(crate) async fn grant_site(
        self: &Rc<Self>,
        app: &Rc<App>,
        parent: &impl IsA<gtk::Widget>,
        site: &str,
    ) -> Result<bool> {
        let url = url::Url::parse(site)?;
        ensure!(
            matches!(url.scheme(), "https" | "http")
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none(),
            "Use a site address without a port"
        );
        let pattern = format!("{}/*", url.origin().ascii_serialization());
        ensure!(optional(self, &pattern), "This extension did not request access to that site");
        let answer = self
            .permission_change(app, "permissions.request", &json!({"origins":[pattern]}), Some(parent.as_ref()))
            .await?;
        if answer == true && self.background.borrow().is_some() {
            self.stop_background();
            self.wake(app).await?;
        }
        Ok(answer == true)
    }

    async fn permission_change(
        self: &Rc<Self>,
        app: &Rc<App>,
        method: &str,
        arg: &Value,
        parent: Option<&gtk::Widget>,
    ) -> Result<Value> {
        let mut current = self.optional.borrow().clone();
        current.extend(strings(&self.manifest["permissions"]).map(str::to_owned));
        current.extend(self.package.hosts.iter().cloned());
        current
            .extend(strings(&data(&self.manifest)["required"]).filter(|k| *k != "none").map(|k| format!("data:{k}")));
        if method == "permissions.getAll" {
            return Ok(describe(&current));
        }
        let mut keys = Grants::new();
        for (kind, values) in arg.as_object().context("Expected permissions")? {
            for v in values.as_array().context("Expected permission list")? {
                let key = v.as_str().context("Invalid permission")?;
                ensure!(
                    !key.is_empty() && key.len() <= 512 && !key.chars().any(char::is_control),
                    "Invalid permission"
                );
                keys.insert(match kind.as_str() {
                    "data_collection" if key.chars().all(|c| c.is_ascii_alphanumeric()) => format!("data:{key}"),
                    "origins" if key == "<all_urls>" => key.to_owned(),
                    "origins" if !patterns(key).is_empty() => {
                        // Host access always includes every path on the site.
                        let (scheme, rest) = key.split_once("://").unwrap();
                        format!("{scheme}://{}/*", rest.split('/').next().unwrap())
                    }
                    "permissions" if !key.contains(':') && key != "<all_urls>" => key.to_owned(),
                    _ => return Ok(json!(false)),
                });
            }
        }
        let remove = method == "permissions.remove";
        if remove {
            if keys.is_empty() || !keys.is_subset(&self.optional.borrow()) {
                return Ok(json!(false));
            }
        } else {
            keys.retain(|p| !current.contains(p) && !self.covers(p));
            if keys.is_empty() {
                return Ok(json!(true));
            }
            if method != "permissions.request" || keys.len() > 32 || !keys.iter().all(|k| optional(self, k)) {
                return Ok(json!(false));
            }
            let _lock = self.prompt.try_lock().context("Permission request already open")?;
            let lines = keys
                .iter()
                .map(|k| {
                    if let Some(category) = k.strip_prefix("data:") {
                        let words = category_name(category);
                        format!("Collect and send {words}")
                    } else if !patterns(k).is_empty() {
                        format!("Read and change pages on {k}")
                    } else {
                        match k.as_str() {
                            "tabs" => "See tab addresses and titles",
                            "activeTab" => "Use the current tab when clicked",
                            "notifications" => "Show notifications",
                            "cookies" => "Read and change cookies on allowed sites",
                            _ => "Run scripts on allowed sites",
                        }
                        .into()
                    }
                })
                .collect::<Vec<_>>();
            let dialog = adw::AlertDialog::builder()
                .heading("Allow More Access?")
                .body(format!("{} wants to do the following.\n\n{}", self.name, lines.join("\n")))
                .close_response("deny")
                .build();
            dialog.add_response("deny", "Deny");
            dialog.add_response("allow", "Allow");
            let parent = parent.cloned().unwrap_or_else(|| app.front().window.clone().upcast());
            if dialog.choose_future(Some(&parent)).await != "allow" {
                return Ok(json!(false));
            }
        }
        ensure!(self.enabled.get(), "Extension disabled");
        let mut granted = self.optional.borrow().clone();
        if remove {
            if keys.contains("activeTab") {
                self.grant.take();
            }
            granted.retain(|k| !keys.contains(k));
        } else {
            granted.extend(keys.clone());
        }
        app.change(|s| {
            s.extension_grants.insert(self.id.clone(), granted.clone());
        });
        self.optional.replace(granted);
        if !remove && keys.iter().any(|k| !patterns(k).is_empty()) {
            self.update_hosts();
        }
        self.event(app, if remove { "permissions.onRemoved" } else { "permissions.onAdded" }, json!([describe(&keys)]));
        // Existing documents have immutable network CSP. Revoke by retiring the
        // activation, including its registrations and all owned page views.
        if remove && (keys.contains("scripting") || keys.iter().any(|k| !patterns(k).is_empty())) {
            let (app, rt) = (app.clone(), self.clone());
            glib::idle_add_local_once(move || {
                glib::spawn_future_local(async move {
                    let _lock = app.extensions.busy.lock().await;
                    let _storage_lock = rt.local.lock().await;
                    if rt.enabled.get() {
                        deactivate(&app, &rt.id);
                        start(&app, rt.package.clone()).await;
                        refresh(&app);
                    }
                });
            });
        }
        Ok(json!(true))
    }
}
