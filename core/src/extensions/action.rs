//! What the button of an extension shows and does.
use super::*;

/// The keys a manifest suggests for a command, such as `Ctrl+Shift+Y`.
pub fn shortcut<H: Host>(command: &Value) -> &str {
    let keys = &command["suggested_key"];
    keys[H::SYSTEM.keys].as_str().or(keys["default"].as_str()).unwrap_or("")
}

/// The file nearest to the size of a button.
pub fn icon_path(icon: &Value) -> Option<&str> {
    icon.as_str().or_else(|| {
        icon.as_object()?
            .iter()
            .filter_map(|(size, path)| Some((size.parse::<u32>().ok()?, path.as_str()?)))
            .min_by_key(|(size, _)| size.abs_diff(32))
            .map(|(_, path)| path)
    })
}

/// A colour as extensions give it: in words or as four numbers.
pub fn color<H: Host>(value: &Value) -> Result<[u8; 4]> {
    if let Some(css) = value.as_str() {
        ensure!(!css.contains('\0'), "Invalid badge color");
        return H::color(css).context("Invalid badge color");
    }
    Ok(serde_json::from_value(value.clone())?)
}

impl<H: Host> Runtime<H> {
    pub fn properties(&self, tab: Option<u32>) -> Value {
        let action = self.package.action();
        let mut props = json!({"title":action["default_title"],"popup":action["default_popup"],
            "icon":action.get("default_icon").unwrap_or(&self.manifest["icons"]),"text":""});
        if let Some(custom) = self.action.borrow().as_object() {
            props.as_object_mut().unwrap().extend(custom.clone());
        }
        if let Some(id) = tab
            && let Some(custom) = self.tab_actions.borrow().get(&id).and_then(Value::as_object)
        {
            props.as_object_mut().unwrap().extend(custom.clone());
        }
        if !props["title"].is_string() {
            props["title"] = json!(self.name);
        }
        if !props["popup"].is_string() {
            props["popup"] = json!("");
        }
        props
    }

    /// The user clicked the extension's button. Fails if its popup cannot be shown.
    pub fn click(self: &Rc<Self>, app: &Rc<H>, window: &Rc<H::Window>) -> Result<()> {
        let tab = window.current();
        if !self.enabled.get() || tab.as_ref().is_some_and(|t| t.controlled()) {
            return Ok(());
        }
        if self.has("activeTab")
            && let Some(tab) = &tab
        {
            self.grant.replace(Some((tab.id(), tab.uri())));
        }
        let props = self.properties(tab.as_ref().map(|tab| tab.id()));
        if let Some(path) = props["popup"].as_str().filter(|p| !p.is_empty()) {
            app.popup(window, self, path)?;
        } else if let Some(tab) = tab {
            self.event(app, "action.onClicked", json!([self.tab_info(window, &tab)]));
        }
        Ok(())
    }

    pub(super) fn action_call(self: &Rc<Self>, app: &Rc<H>, op: &str, arg: &Value) -> Result<Value> {
        ensure!(self.package.action().is_object(), "No action");
        let key = match op {
            "setTitle" | "getTitle" => "title",
            "setPopup" | "getPopup" => "popup",
            "setBadgeText" | "getBadgeText" => "text",
            "setBadgeBackgroundColor" | "getBadgeBackgroundColor" => "background",
            "setBadgeTextColor" | "getBadgeTextColor" => "foreground",
            "setIcon" => "icon",
            "enable" | "disable" => "disabled",
            "openPopup" => {
                let window = app.front().context("No window")?;
                let props = self.properties(window.current().map(|tab| tab.id()));
                app.popup(&window, self, props["popup"].as_str().filter(|p| !p.is_empty()).context("No popup")?)?;
                return Ok(Value::Null);
            }
            _ => bail!("Unsupported action method"),
        };
        let tab_id = arg.get("tabId").or_else(|| arg.is_number().then_some(arg)).map(tabs::id).transpose()?;
        if let Some(id) = tab_id {
            ensure!(tabs::find(&**app, id).is_some(), "Unknown tab");
        }
        if op.starts_with("get") {
            return Ok(self.properties(tab_id)[key].clone());
        }
        let value = match key {
            "icon" => {
                ensure!(icon_path(&arg["path"]).is_some(), "Expected an icon path");
                arg["path"].clone()
            }
            "disabled" => json!(op == "disable"),
            "background" | "foreground" => json!(color::<H>(&arg["color"])?),
            _ => json!(arg[key].as_str().context("Missing value")?),
        };
        let changed = self.properties(tab_id)[key] != value;
        if let Some(id) = tab_id {
            self.tab_actions.borrow_mut().entry(id).or_insert_with(|| json!({}))[key] = value;
        } else {
            self.action.borrow_mut()[key] = value;
        }
        if changed {
            for window in app.windows() {
                if tab_id.is_none() || window.current().map(|tab| tab.id()) == tab_id {
                    H::toolbar(&window);
                }
            }
        }
        Ok(Value::Null)
    }
}
