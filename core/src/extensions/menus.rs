//! What extensions add to the menu of a page and to that of their button.
//!
//! The tab and page URL come from the view that opened the menu.
use super::*;
use package::{matches, strings};

/// What a page has under the mouse where its menu was opened.
#[derive(Default)]
pub struct Hit {
    pub link: Option<String>,
    /// The text of the link, or what it says of itself.
    pub label: Option<String>,
    pub image: Option<String>,
    pub media: Option<String>,
    pub editable: bool,
    /// Text is selected there.
    pub selection: bool,
}

/// A line of a menu.
pub enum Entry {
    Separator,
    Submenu(String, Vec<Entry>),
    Item {
        title: String,
        enabled: bool,
        /// Whether it is switched on, for one that can be.
        checked: Option<bool>,
        /// For `Runtime::click_menu`.
        info: Value,
    },
}

fn applicable(item: &Value, uri: &str, hit: Option<&Hit>) -> bool {
    if item["visible"] == false
        || (!item["documentUrlPatterns"].is_null()
            && !strings(&item["documentUrlPatterns"]).any(|p| matches(p, uri, true)))
    {
        return false;
    }
    let Some(hit) = hit else { return strings(&item["contexts"]).any(|c| matches!(c, "action" | "browser_action")) };
    if !item["targetUrlPatterns"].is_null()
        && !strings(&item["targetUrlPatterns"])
            .any(|p| [&hit.link, &hit.image, &hit.media].into_iter().flatten().any(|url| matches(p, url, true)))
    {
        return false;
    }
    let accepts = |c: &str| match c {
        "all" => true,
        "page" => hit.link.is_none() && !hit.editable && hit.image.is_none(),
        "link" => hit.link.is_some(),
        "image" => hit.image.is_some(),
        "editable" => hit.editable,
        "selection" => hit.selection,
        "audio" | "video" => hit.media.is_some(),
        _ => false,
    };
    if item["contexts"].is_null() { accepts("page") } else { strings(&item["contexts"]).any(accepts) }
}

fn checked(item: &Value) -> bool {
    item["checked"] == true
}

impl<H: Host> Runtime<H> {
    pub fn menu_call(&self, method: &str, args: &Value) -> Result<Value> {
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

    /// The user chose an item in the menu that was opened in this tab.
    pub fn click_menu(self: &Rc<Self>, app: &Rc<H>, tab_id: u32, mut info: Value) {
        let Some((window, tab)) = tabs::find(&**app, tab_id) else { return };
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

    /// Whether it may have items in the menu of the page this tab shows.
    pub fn has_menu(&self, tab: &H::Tab) -> bool {
        self.enabled.get() && (self.has("contextMenus") || self.has("menus")) && self.allows(&tab.uri())
    }

    /// Its items for a page, where `hit` was under the mouse, or for its button.
    pub fn menu(&self, tab: &H::Tab, hit: Option<&Hit>) -> Vec<Entry> {
        self.menu_under(&Value::Null, &self.menus.borrow(), &tab.uri(), hit)
    }

    // An item can only be put under one that is there, and never under itself, so this ends.
    fn menu_under(&self, parent: &Value, items: &[Value], uri: &str, hit: Option<&Hit>) -> Vec<Entry> {
        let mut menu = vec![];
        for item in items.iter().filter(|v| v["parentId"] == *parent && applicable(v, uri, hit)) {
            if item["type"] == "separator" {
                menu.push(Entry::Separator);
                continue;
            }
            let label = item["title"].as_str().unwrap_or("");
            let title =
                if parent.is_null() && hit.is_some() { format!("{} · {label}", self.name) } else { label.to_owned() };
            if items.iter().any(|c| c["parentId"] == item["id"]) {
                menu.push(Entry::Submenu(title, self.menu_under(&item["id"], items, uri, hit)));
                continue;
            }
            let info = json!({"menuItemId":item["id"],"parentMenuItemId":parent,"pageUrl":uri,
                "linkUrl":hit.and_then(|h|h.link.as_deref()),"linkText":hit.and_then(|h|h.label.as_deref()),"srcUrl":hit.and_then(|h|h.image.as_deref().or(h.media.as_deref())),
                "editable":hit.is_some_and(|h|h.editable)});
            menu.push(Entry::Item {
                title,
                enabled: item["enabled"] != false,
                checked: matches!(item["type"].as_str(), Some("checkbox" | "radio")).then(|| checked(item)),
                info,
            });
        }
        menu
    }
}
