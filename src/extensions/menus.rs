//! Plain menu items only. The tab and page URL come from the view that opened the menu.
use super::*;
use package::{matches, strings};

impl Runtime {
    pub(super) fn menu_call(&self, method: &str, args: &Value) -> Result<Value> {
        ensure!(self.has("contextMenus") || self.has("menus"), "Missing menu permission");
        let mut items = self.menus.borrow_mut();
        if method == "contextMenus.removeAll" {
            items.clear();
            return Ok(Value::Null);
        }
        let id = if method == "contextMenus.create" { &args[0]["id"] } else { &args[0] };
        ensure!(id.is_string() || id.is_number(), "Missing menu item ID");
        let key = id.to_string();
        let item = match method {
            "contextMenus.create" => {
                ensure!(items.len() < 64 && !items.contains_key(&key), "Invalid or duplicate menu item");
                args[0].clone()
            }
            "contextMenus.update" => {
                let mut item = items.get(&key).context("Unknown menu item")?.clone();
                item.as_object_mut()
                    .context("Invalid menu item")?
                    .extend(args[1].as_object().context("Invalid update")?.clone());
                item
            }
            "contextMenus.remove" => {
                ensure!(items.remove(&key).is_some(), "Unknown menu item");
                return Ok(Value::Null);
            }
            _ => bail!("Unknown menu method"),
        };
        ensure!(
            item["title"].is_string()
                && item["parentId"].is_null()
                && item["targetUrlPatterns"].is_null()
                && (item["type"].is_null() || item["type"] == "normal"),
            "Only plain menu items are supported"
        );
        items.insert(key, item);
        Ok(id.clone())
    }

    pub(super) fn attach_menu(
        self: &Rc<Self>,
        app: &Rc<App>,
        view: &WebView,
        id: u32,
    ) -> Option<glib::SignalHandlerId> {
        if !self.has("contextMenus") && !self.has("menus") {
            return None;
        }
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
        Some(view.connect_context_menu(move |view, menu, hit| {
            let Some(rt) = weak.upgrade() else { return false };
            let uri = view.uri().unwrap_or_default().to_string();
            if !rt.enabled.get() || !rt.allows(&uri) {
                return false;
            }
            let items = rt.menus.borrow().clone();
            for item in items.values() {
                if item["visible"] == false
                    || (!item["documentUrlPatterns"].is_null()
                        && !strings(&item["documentUrlPatterns"]).any(|p| matches(p, &uri, true)))
                {
                    continue;
                }
                let applicable = |kind: &str| match kind {
                    "all" => true,
                    "page" => !hit.context_is_link() && !hit.context_is_editable() && !hit.context_is_image(),
                    "link" => hit.context_is_link(),
                    "image" => hit.context_is_image(),
                    "editable" => hit.context_is_editable(),
                    "selection" => hit.context_is_selection(),
                    _ => false,
                };
                if item["contexts"].is_null() {
                    if !applicable("page") {
                        continue;
                    }
                } else if !strings(&item["contexts"]).any(applicable) {
                    continue;
                }
                let action = gio::SimpleAction::new(&format!("item-{}", glib::uuid_string_random()), None);
                action.set_enabled(item["enabled"] != false);
                let info = json!({"menuItemId":item["id"],"pageUrl":uri,"linkUrl":hit.link_uri().as_deref(),
                    "srcUrl":hit.image_uri().as_deref(),"editable":hit.context_is_editable()});
                let (weak, owner) = (weak.clone(), owner.clone());
                action.connect_activate(move |_, _| {
                    let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) else { return };
                    let Some((window, tab)) = tabs::find(&app, id) else { return };
                    if rt.enabled.get() && tab.uri() == info["pageUrl"] && rt.access(&tab) {
                        rt.event(&app, "contextMenus.onClicked", json!([info, rt.tab_info(&window, &tab)]));
                    }
                });
                let title = format!("{} · {}", rt.name, item["title"].as_str().unwrap_or(""));
                menu.append(&webkit6::ContextMenuItem::from_gaction(&action, &title, None));
            }
            false
        }))
    }
}
