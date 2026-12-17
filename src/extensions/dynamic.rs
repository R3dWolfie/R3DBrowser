//! Prepare and validate a whole registration batch before replacing the current one.
//! Persist descriptors only. Files and host grants are checked again on every activation.
use super::*;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Dynamic {
    scripts: RefCell<Vec<Value>>,
    rules: RefCell<Vec<Value>>,
    pub injection: RefCell<Injection>,
    pub filter: RefCell<Option<UserContentFilter>>,
    pub cancel: RefCell<Option<UserContentFilter>>,
    pub headers: RefCell<Vec<rules::Header>>,
}

async fn read(path: PathBuf) -> Result<Value> {
    gio::spawn_blocking(move || Ok(serde_json::from_slice(&std::fs::read(path)?)?))
        .await
        .map_err(|_| anyhow::anyhow!("Cannot read extension state"))?
}

pub(super) async fn save(path: PathBuf, value: Value) -> Result<()> {
    gio::spawn_blocking(move || -> Result<()> {
        let parent = path.parent().unwrap();
        std::fs::create_dir_all(parent)?;
        let file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&file, &value)?;
        file.persist(path)?;
        Ok(())
    })
    .await
    .map_err(|_| anyhow::anyhow!("Cannot save extension state"))?
}

fn patterns(value: &Value) -> Result<Vec<String>> {
    let mut result = vec![];
    for p in value.as_array().context("Expected match patterns")? {
        let patterns = package::patterns(p.as_str().context("Expected match pattern")?);
        ensure!(!patterns.is_empty(), "Invalid match pattern");
        result.extend(patterns);
    }
    Ok(result)
}

fn load_scripts(dir: &Path, specs: Vec<Value>) -> Result<Vec<package::Scripts>> {
    let mut budget = 16 * 1024 * 1024usize;
    let mut scripts = vec![];
    for spec in specs {
        let mut files = |key: &str| -> Result<Vec<String>> {
            let mut out = vec![];
            if let Some(list) = spec.get(key) {
                for path in list.as_array().context("Expected files")? {
                    let source = package::text(dir, path.as_str().context("Expected a packaged file")?)?;
                    let source = if key == "js" && spec["world"] != "MAIN" {
                        super::modules::link(dir, source)?
                    } else {
                        source
                    };
                    budget = budget.checked_sub(source.len() + 512).context("Too many scripts")?;
                    out.push(source);
                }
            }
            Ok(out)
        };
        let js = files("js")?;
        let css = files("css")?;
        ensure!(
            spec.as_object().is_some_and(|obj| obj.keys().all(|k| matches!(
                k.as_str(),
                "id" | "js"
                    | "css"
                    | "allFrames"
                    | "matches"
                    | "excludeMatches"
                    | "persistAcrossSessions"
                    | "world"
                    | "runAt"
                    | "matchOriginAsFallback"
            ))),
            "Unsupported content script property"
        );
        let at = spec["runAt"].as_str().unwrap_or("document_idle");
        ensure!(
            matches!(at, "document_start" | "document_end" | "document_idle") && !(js.is_empty() && css.is_empty()),
            "Invalid script"
        );
        let allow = patterns(&spec["matches"])?;
        let deny = spec.get("excludeMatches").map(patterns).transpose()?.unwrap_or_default();
        ensure!(
            !allow.is_empty()
                && spec["matchOriginAsFallback"] != true
                && spec["world"].as_str().is_none_or(|w| matches!(w, "ISOLATED" | "MAIN")),
            "Only HTTP and HTTPS scripts are supported"
        );
        scripts.push(package::Scripts {
            allow,
            deny,
            globs: None,
            main: spec["world"] == "MAIN",
            frames: spec["allFrames"] == true,
            at: at.to_owned(),
            js,
            css,
        });
    }
    Ok(scripts)
}

/// What the filter has to block, and the headers to set. `everywhere` is whether the extension may
/// block on sites it has no access to: a filter cannot be limited to the others.
fn split(rules: &[Value], everywhere: bool) -> Result<(Option<Vec<u8>>, Vec<rules::Header>)> {
    ensure!(rules.len() <= 5000, "Too many dynamic rules");
    let mut ids = HashSet::new();
    let (mut converted, mut headers) = (vec![], vec![]);
    for rule in rules {
        let id = rule["id"].as_u64().context("Missing rule ID")?;
        ensure!((1..=i32::MAX as u64).contains(&id) && ids.insert(id), "Invalid or duplicate rule ID");
        if let Some(found) = rules::headers(rule) {
            headers.extend(found);
        } else {
            converted.push(rules::convert(rule).filter(|_| everywhere).context("Unsupported dynamic rule")?);
        }
    }
    Ok((if converted.is_empty() { None } else { Some(serde_json::to_vec(&converted)?) }, headers))
}

impl Runtime {
    pub(super) async fn restore_dynamic(&self, app: &App) {
        let file = api::storage_path(app, &self.id);
        if self.has("scripting")
            && let Ok(Value::Array(specs)) = read(file.with_extension("scripts")).await
        {
            let _ = self.replace_scripts(app, specs, false).await;
        }
        if self.sets_rules()
            && let Ok(Value::Array(rules)) = read(file.with_extension("rules")).await
        {
            let _ = self.replace_rules(app, rules, false).await;
        }
    }

    async fn replace_rules(&self, app: &App, rules: Vec<Value>, persist: bool) -> Result<()> {
        let (blocked, headers) = gio::spawn_blocking({
            let (rules, everywhere) = (rules.clone(), self.has("declarativeNetRequest"));
            move || split(&rules, everywhere)
        })
        .await
        .map_err(|_| anyhow::anyhow!("Cannot convert rules"))??;
        let filter = if let Some(bytes) = blocked {
            let dir = app.data_dir.join("extension-rules");
            let store = webkit6::UserContentFilterStore::new(dir.to_str().unwrap());
            Some(store.save_future(&format!("{}-dynamic", self.id), &glib::Bytes::from_owned(bytes)).await?)
        } else {
            None
        };
        if persist {
            save(api::storage_path(app, &self.id).with_extension("rules"), json!(rules)).await?;
        }
        self.dynamic.rules.replace(rules);
        self.dynamic.filter.replace(filter);
        self.dynamic.headers.replace(headers);
        if persist {
            for window in normal(app) {
                window.reapply_filters();
            }
        }
        Ok(())
    }

    async fn replace_scripts(&self, app: &App, specs: Vec<Value>, persist: bool) -> Result<()> {
        ensure!(
            specs.len() <= 64
                && specs.len() * (self.messages.to_string().len() + self.manifest.to_string().len() + 24000)
                    <= 32 * 1024 * 1024,
            "Too many registered scripts"
        );
        let dir = self.dir.clone();
        let copy = specs.clone();
        let scripts = gio::spawn_blocking(move || load_scripts(&dir, copy))
            .await
            .map_err(|_| anyhow::anyhow!("Cannot read scripts"))??;
        for script in &scripts {
            ensure!(script.allow.iter().all(|p| self.covers(p)), "Missing host permission");
        }
        let next = Injection::new(self, &scripts);
        if persist {
            let saved = specs.iter().filter(|s| s["persistAcrossSessions"] != false).cloned().collect();
            save(api::storage_path(app, &self.id).with_extension("scripts"), Value::Array(saved)).await?;
        }
        let old = self.dynamic.injection.replace(next.clone());
        self.dynamic.scripts.replace(specs);
        let views: Vec<_> =
            self.bindings.borrow().iter().filter(|b| b.tab.is_some()).filter_map(|b| b.view.upgrade()).collect();
        for view in views {
            if let Some(manager) = view.user_content_manager() {
                old.remove(&manager);
                next.add(&manager);
            }
        }
        Ok(())
    }

    pub(super) async fn dynamic_call(&self, app: &App, method: &str, arg: &Value) -> Result<Value> {
        let _lock = self.local.lock().await;
        ensure!(self.enabled.get(), "Extension disabled");
        if method.starts_with("declarativeNetRequest.") {
            ensure!(self.sets_rules(), "Missing declarativeNetRequest permission");
            let mut rules = self.dynamic.rules.borrow().clone();
            match method {
                "declarativeNetRequest.getDynamicRules" => {
                    if let Some(ids) = arg["ruleIds"].as_array() {
                        rules.retain(|r| ids.contains(&r["id"]));
                    }
                    return Ok(Value::Array(rules));
                }
                "declarativeNetRequest.updateDynamicRules" => {
                    ensure!(arg.is_object(), "Expected rule changes");
                    if let Some(ids) = arg.get("removeRuleIds") {
                        let ids = ids.as_array().context("Expected rule IDs")?;
                        rules.retain(|r| !ids.contains(&r["id"]));
                    }
                    if let Some(add) = arg.get("addRules") {
                        rules.extend(add.as_array().context("Expected rules")?.iter().cloned());
                    }
                    self.replace_rules(app, rules, true).await?;
                }
                _ => bail!("Unknown rules method"),
            }
        } else {
            ensure!(self.has("scripting"), "Missing scripting permission");
            let mut scripts = self.dynamic.scripts.borrow().clone();
            let ids = arg.get("ids").map(|v| v.as_array().context("Expected script IDs")).transpose()?;
            let selected = |s: &Value| ids.is_none_or(|list| list.contains(&s["id"]));
            match method {
                "scripting.getRegisteredContentScripts" => {
                    scripts.retain(selected);
                    return Ok(Value::Array(scripts));
                }
                "scripting.unregisterContentScripts" => {
                    ensure!(arg.is_null() || arg.is_object(), "Expected a filter");
                    scripts.retain(|s| !selected(s));
                }
                "scripting.registerContentScripts" | "scripting.updateContentScripts" => {
                    let mut seen = HashSet::new();
                    for spec in arg.as_array().context("Expected registered scripts")? {
                        let id = spec["id"].as_str().context("Missing script ID")?;
                        ensure!(
                            !id.is_empty() && !id.starts_with('_') && seen.insert(id),
                            "Invalid or duplicate script ID"
                        );
                        let existing = scripts.iter_mut().find(|s| s["id"] == id);
                        if method == "scripting.updateContentScripts" {
                            existing
                                .context("Unknown script")?
                                .as_object_mut()
                                .unwrap()
                                .extend(spec.as_object().unwrap().clone());
                        } else {
                            ensure!(existing.is_none(), "Duplicate script ID");
                            scripts.push(spec.clone());
                        }
                    }
                }
                _ => bail!("Unknown scripting method"),
            }
            self.replace_scripts(app, scripts, true).await?;
        }
        Ok(Value::Null)
    }
}

#[test]
fn reject_whole_invalid_batch() {
    let rule = json!({"id":1,"action":{"type":"block"},"condition":{"urlFilter":"tracker"}});
    assert!(split(std::slice::from_ref(&rule), true).unwrap().0.is_some());
    assert!(split(std::slice::from_ref(&rule), false).is_err(), "would block on sites it has no access to");
    assert!(split(&[rule.clone(), rule.clone()], true).is_err());
    assert!(split(&[rule, json!({"id":2,"action":{"type":"redirect"}})], true).is_err());
    let dir = Path::new("tests/extensions/probe");
    let spec = json!({"matches":["https://example.org/*"],"js":["./first.js"],"excludeMatches":["invalid"]});
    assert!(load_scripts(dir, vec![spec]).is_err());
}

impl Runtime {
    pub(super) async fn cancel_rules(&self, app: &App, filters: &Value) -> Result<Value> {
        ensure!(self.has("webRequest") && self.has("webRequestBlocking"), "Missing blocking permission");
        let _lock = self.local.lock().await;
        let hosts = self.hosts();
        let filters = filters.as_array().context("Invalid filters")?;
        ensure!(
            filters.len() <= 128 && json!(filters).to_string().len() <= 65536 && hosts.len() <= 256,
            "Too many filters"
        );
        let filters = filters.clone();
        let bytes = gio::spawn_blocking(move || -> Result<_> {
            let mut rules = vec![];
            for filter in filters {
                if let Some(batch) = rules::cancel(&filter, &hosts) {
                    rules.extend(batch);
                    ensure!(rules.len() <= 512, "Too many blocking rules");
                }
            }
            Ok(if rules.is_empty() { None } else { Some(serde_json::to_vec(&rules)?) })
        })
        .await
        .map_err(|_| anyhow::anyhow!("Cannot convert filters"))??;
        let next = if let Some(bytes) = bytes {
            let dir = app.data_dir.join("extension-rules");
            let store = webkit6::UserContentFilterStore::new(dir.to_str().unwrap());
            Some(store.save_future(&format!("{}-cancel", self.id), &glib::Bytes::from_owned(bytes)).await?)
        } else {
            None
        };
        ensure!(self.enabled.get(), "Extension disabled");
        self.dynamic.cancel.replace(next);
        for w in normal(app) {
            w.reapply_filters();
        }
        Ok(Value::Null)
    }
}
