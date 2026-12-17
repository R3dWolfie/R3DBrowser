//! The tab and page URL come from the view that opened the menu.
use super::*;
use package::{matches, strings};

fn applicable(item: &Value, uri: &str, hit: Option<&webkit6::HitTestResult>) -> bool {
    if item["visible"] == false
        || (!item["documentUrlPatterns"].is_null()
            && !strings(&item["documentUrlPatterns"]).any(|p| matches(p, uri, true)))
    {
        return false;
    }
    let Some(hit) = hit else { return strings(&item["contexts"]).any(|c| matches!(c, "action" | "browser_action")) };
    if !item["targetUrlPatterns"].is_null()
        && !strings(&item["targetUrlPatterns"]).any(|p| {
            [hit.link_uri(), hit.image_uri(), hit.media_uri()].into_iter().flatten().any(|url| matches(p, &url, true))
        })
    {
        return false;
    }
    let accepts = |c: &str| match c {
        "all" => true,
        "page" => !hit.context_is_link() && !hit.context_is_editable() && !hit.context_is_image(),
        "link" => hit.context_is_link(),
        "image" => hit.context_is_image(),
        "editable" => hit.context_is_editable(),
        "selection" => hit.context_is_selection(),
        "audio" | "video" => hit.context_is_media(),
        _ => false,
    };
    if item["contexts"].is_null() { accepts("page") } else { strings(&item["contexts"]).any(accepts) }
}

fn checked(item: &Value) -> bool {
    item["checked"] == true
}

impl Runtime {
    pub(super) fn menu_call(&self, method: &str, args: &Value) -> Result<Value> {
        ensure!(self.has("contextMenus") || self.has("menus"), "Missing menu permission");
        let mut items = self.menus.borrow_mut();
        if method == "contextMenus.removeAll" {
            items.clear();
            return Ok(Value::Null);
        }
        let create = method == "contextMenus.create";
        let id = if create { &args[0]["id"] } else { &args[0] };
        ensure!(id.is_string() || id.is_number(), "Missing menu item ID");
        let index = items.iter().position(|v| v["id"] == *id);
        let mut item = if create {
            ensure!(index.is_none() && items.len() < 256, "Cannot create item with duplicate id or full menu");
            args[0].clone()
        } else {
            let i = index.context("Unknown menu item")?;
            if method == "contextMenus.remove" {
                items.remove(i);
                loop {
                    let Some(i) = items
                        .iter()
                        .position(|v| !v["parentId"].is_null() && !items.iter().any(|p| p["id"] == v["parentId"]))
                    else {
                        break;
                    };
                    items.remove(i);
                }
                return Ok(Value::Null);
            }
            ensure!(method == "contextMenus.update", "Unsupported menu method");
            let mut value = items[i].clone();
            value.as_object_mut().unwrap().extend(args[1].as_object().context("Invalid update")?.clone());
            value
        };
        item["id"] = id.clone();
        ensure!(
            item["type"] == "separator"
                || (item["title"].is_string()
                    && matches!(item["type"].as_str(), None | Some("normal" | "radio" | "checkbox"))),
            "Invalid menu item"
        );
        let mut parent = &item["parentId"];
        while !parent.is_null() {
            ensure!(parent != id, "Menu cycle");
            parent = &items.iter().find(|v| v["id"] == *parent).context("Missing menu parent")?["parentId"];
        }
        if let Some(i) = index {
            items[i] = item;
        } else {
            items.push(item);
        }
        Ok(id.clone())
    }

    fn click_menu(self: &Rc<Self>, app: &Rc<App>, tab_id: u32, mut info: Value) {
        let Some((window, tab)) = tabs::find(app, tab_id) else { return };
        if !self.enabled.get() || tab.uri() != info["pageUrl"] {
            return;
        }
        {
            let mut items = self.menus.borrow_mut();
            let Some(i) = items.iter().position(|v| v["id"] == info["menuItemId"]) else { return };
            if items[i]["enabled"] == false {
                return;
            }
            let radio = items[i]["type"] == "radio";
            if radio || items[i]["type"] == "checkbox" {
                let previous = checked(&items[i]);
                if radio {
                    let parent = items[i]["parentId"].clone();
                    for v in items.iter_mut().filter(|v| v["type"] == "radio" && v["parentId"] == parent) {
                        v["checked"] = json!(false);
                    }
                }
                items[i]["checked"] = json!(radio || !previous);
                info["wasChecked"] = json!(previous);
                info["checked"] = items[i]["checked"].clone();
            }
        }
        if !self.access(&tab) && !self.has("tabs") {
            info.as_object_mut().unwrap().remove("pageUrl");
        }
        self.event(app, "contextMenus.onClicked", json!([info, self.tab_info(&window, &tab)]));
    }

    fn menu(self: &Rc<Self>, app: &Rc<App>, tab: &Tab, hit: Option<&webkit6::HitTestResult>) -> webkit6::ContextMenu {
        let root = webkit6::ContextMenu::new();
        let uri = tab.uri();
        let id = tab.id;
        let items = self.menus.borrow().clone();
        let mut parents = vec![(Value::Null, root.clone())];
        while let Some((parent, menu)) = parents.pop() {
            for item in items.iter().filter(|v| v["parentId"] == parent && applicable(v, &uri, hit)) {
                if item["type"] == "separator" {
                    menu.append(&webkit6::ContextMenuItem::new_separator());
                    continue;
                }
                let label = item["title"].as_str().unwrap_or("");
                let title = if parent.is_null() && hit.is_some() {
                    format!("{} · {label}", self.name)
                } else {
                    label.to_owned()
                };
                if items.iter().any(|c| c["parentId"] == item["id"]) {
                    let sub = webkit6::ContextMenu::new();
                    menu.append(&webkit6::ContextMenuItem::with_submenu(&title, &sub));
                    parents.push((item["id"].clone(), sub));
                    continue;
                }
                let name = format!("item-{}", glib::uuid_string_random());
                let action = if matches!(item["type"].as_str(), Some("checkbox" | "radio")) {
                    gio::SimpleAction::new_stateful(&name, None, &checked(item).to_variant())
                } else {
                    gio::SimpleAction::new(&name, None)
                };
                action.set_enabled(item["enabled"] != false);
                let info = json!({"menuItemId":item["id"],"parentMenuItemId":parent,"pageUrl":uri,
                    "linkUrl":hit.and_then(|h|h.link_uri()).as_deref(),"srcUrl":hit.and_then(|h|h.image_uri().or_else(||h.media_uri())).as_deref(),
                    "editable":hit.is_some_and(|h|h.context_is_editable())});
                let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
                action.connect_activate(move |_, _| {
                    if let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) {
                        rt.click_menu(&app, id, info.clone());
                    }
                });
                menu.append(&webkit6::ContextMenuItem::from_gaction(&action, &title, None));
            }
        }
        root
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
            let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) else { return false };
            let Some((_, tab)) = tabs::find(&app, id) else { return false };
            if rt.enabled.get() && rt.allows(&tab.uri()) && tab.view.borrow().as_ref() == Some(view) {
                let extra = rt.menu(&app, &tab, Some(hit));
                for item in extra.items() {
                    extra.remove(&item);
                    menu.append(&item);
                }
            }
            false
        }))
    }

    pub(super) fn action_menu(self: &Rc<Self>, browser: &Rc<Browser>, button: &gtk::Button) {
        let Some(tab) = browser.current().filter(|t| !t.controlled()) else { return };
        let menu = self.menu(&browser.app, &tab, None);
        if menu.n_items() == 0 {
            return;
        }
        let pop = gtk::Popover::new();
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        fn append_actions(menu: &webkit6::ContextMenu, depth: i32, pop: &gtk::Popover, list: &gtk::Box) {
            for item in menu.items() {
                if item.is_separator() {
                    list.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
                    continue;
                }
                let title = item.title().unwrap_or_default();
                if let Some(sub) = item.submenu() {
                    list.append(&gtk::Label::new(Some(&title)));
                    append_actions(&sub, depth + 1, pop, list);
                } else if let Some(action) = item.gaction() {
                    let mark = if action.state().and_then(|s| s.get::<bool>()) == Some(true) { "✓ " } else { "" };
                    let row = gtk::Button::builder()
                        .label(format!("{mark}{title}"))
                        .sensitive(action.is_enabled())
                        .margin_start(depth * 10)
                        .css_classes(["flat"])
                        .build();
                    row.connect_clicked(glib::clone!(
                        #[weak]
                        pop,
                        move |_| {
                            pop.popdown();
                            action.activate(None);
                        }
                    ));
                    list.append(&row);
                }
            }
        }
        append_actions(&menu, 0, &pop, &list);
        pop.set_child(Some(&list));
        pop.set_parent(button);
        pop.connect_closed(|p| {
            let pop = p.clone();
            glib::idle_add_local_once(move || {
                if pop.parent().is_some() {
                    pop.unparent()
                }
            });
        });
        pop.popup();
    }
}
