use super::*;
use gtk::{gdk, glib::clone};
const ICON: &str = "application-x-addon-symbolic";

pub(super) fn shortcut(command: &Value) -> &str {
    let keys = &command["suggested_key"];
    keys["linux"].as_str().or(keys["default"].as_str()).unwrap_or("")
}

fn trigger(keys: &str) -> Option<gtk::ShortcutTrigger> {
    let (modifiers, key) = keys.rsplit_once('+')?;
    let mut accelerator = String::new();
    for modifier in modifiers.split('+') {
        accelerator.push_str(match modifier {
            "Ctrl" => "<Control>",
            "Alt" => "<Alt>",
            "Shift" => "<Shift>",
            _ => return None,
        });
    }
    if accelerator == "<Shift>" || key.len() != 1 || !key.as_bytes()[0].is_ascii_alphanumeric() {
        return None;
    }
    accelerator.push_str(&key.to_ascii_lowercase());
    gtk::ShortcutTrigger::parse_string(&accelerator)
}

fn icon_path(icon: &Value) -> Option<&str> {
    icon.as_str().or_else(|| {
        icon.as_object()?
            .iter()
            .filter_map(|(size, path)| Some((size.parse::<u32>().ok()?, path.as_str()?)))
            .min_by_key(|(size, _)| size.abs_diff(32))
            .map(|(_, path)| path)
    })
}

fn color(value: &Value) -> Result<[u8; 4]> {
    if let Some(css) = value.as_str() {
        ensure!(!css.contains('\0'), "Invalid badge color");
        let c = gdk::RGBA::parse(css)?;
        return Ok([c.red(), c.green(), c.blue(), c.alpha()].map(|v| (v * 255.).round() as u8));
    }
    Ok(serde_json::from_value(value.clone())?)
}

pub fn toolbar(browser: &Rc<Browser>) {
    if browser.private {
        return;
    }
    let bar = &browser.extension_bar;
    while let Some(child) = bar.first_child() {
        if child.is::<gtk::Button>()
            && let Some(p) = child.last_child().and_downcast::<gtk::Popover>()
        {
            p.popdown();
            p.unparent();
        }
        bar.remove(&child);
    }
    let overflow = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let menu = gtk::MenuButton::builder().icon_name(ICON).tooltip_text("Extensions").build();
    let popover = gtk::Popover::builder().child(&overflow).build();
    menu.set_popover(Some(&popover));
    let controller = gtk::ShortcutController::new();
    controller.set_scope(gtk::ShortcutScope::Global);
    let mut visible = 0;
    for rt in browser.app.extensions.running() {
        if let Some(commands) = rt.manifest["commands"].as_object() {
            for (name, cmd) in commands {
                let Some(trigger) = trigger(shortcut(cmd)) else {
                    continue;
                };
                let name = name.clone();
                let action = gtk::CallbackAction::new(clone!(
                    #[weak]
                    rt,
                    #[weak]
                    browser,
                    #[upgrade_or]
                    glib::Propagation::Proceed,
                    move |_, _| {
                        if matches!(name.as_str(), "_execute_action" | "_execute_browser_action") {
                            rt.click(&browser);
                        } else {
                            rt.event(&browser.app, "commands.onCommand", json!([name]));
                        }
                        glib::Propagation::Stop
                    }
                ));
                controller.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
            }
        }
        if !rt.package.action().is_object() {
            continue;
        }
        let props = rt.properties(browser.current().map(|tab| tab.id));
        let title = props["title"].as_str().unwrap_or(&rt.name);
        let button = gtk::Button::builder()
            .tooltip_text(title)
            .css_classes(["flat"])
            .sensitive(props["disabled"] != true)
            .build();
        button.set_widget_name(&rt.id);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        let image = gtk::Image::from_icon_name(ICON);
        row.append(&image);
        if let Some(name) = icon_path(&props["icon"]) {
            let name = name.trim_start_matches('/').to_owned();
            let dir = rt.dir.clone();
            let weak = image.downgrade();
            glib::spawn_future_local(async move {
                let texture = gio::spawn_blocking(move || {
                    let bytes = package::bytes(&dir, &name).ok()?;
                    if bytes.len() > 2_000_000 {
                        return None;
                    }
                    gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
                })
                .await;
                if let (Ok(Some(texture)), Some(image)) = (texture, weak.upgrade()) {
                    image.set_paintable(Some(&texture));
                }
            });
        }
        if visible >= 3 {
            row.append(&gtk::Label::new(Some(title)));
        }
        if let Some(text) = props["text"].as_str().filter(|t| !t.is_empty()) {
            let badge = gtk::Label::builder()
                .label(text.chars().take(5).collect::<String>())
                .css_classes(["caption", "accent"])
                .build();
            let attrs = gtk::pango::AttrList::new();
            if let Ok([r, g, b, a]) = color(&props["background"]) {
                attrs.insert(gtk::pango::AttrColor::new_background(r as u16 * 257, g as u16 * 257, b as u16 * 257));
                attrs.insert(gtk::pango::AttrInt::new_background_alpha(a as u16 * 257));
            }
            if let Ok([r, g, b, a]) = color(&props["foreground"]) {
                attrs.insert(gtk::pango::AttrColor::new_foreground(r as u16 * 257, g as u16 * 257, b as u16 * 257));
                attrs.insert(gtk::pango::AttrInt::new_foreground_alpha(a as u16 * 257));
            }
            badge.set_attributes(Some(&attrs));
            row.append(&badge);
        }
        button.set_child(Some(&row));
        if rt.has("contextMenus") || rt.has("menus") {
            let right = gtk::GestureClick::builder().button(3).build();
            right.connect_pressed(clone!(
                #[weak]
                rt,
                #[weak]
                browser,
                #[weak]
                button,
                move |_, _, _, _| rt.action_menu(&browser, &button)
            ));
            button.add_controller(right);
        }
        button.connect_clicked(clone!(
            #[weak]
            rt,
            #[weak]
            browser,
            move |_| rt.click(&browser)
        ));
        if visible < 3 {
            bar.append(&button);
        } else {
            overflow.append(&button);
        }
        visible += 1;
    }
    menu.add_controller(controller);
    if let Some(action) = crate::actions::ACTIONS.iter().find(|a| a.name == "extensions") {
        let manage =
            gtk::Button::builder().label(action.label).action_name("win.extensions").css_classes(["flat"]).build();
        manage.connect_clicked(clone!(
            #[weak]
            popover,
            move |_| popover.popdown()
        ));
        overflow.append(&manage);
    }
    bar.append(&menu);
}

impl Runtime {
    pub(super) fn properties(&self, tab: Option<u32>) -> Value {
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

    fn click(self: &Rc<Self>, browser: &Rc<Browser>) {
        if browser.private || !self.enabled.get() || browser.current().is_some_and(|t| t.controlled()) {
            return;
        }
        if self.has("activeTab")
            && let Some(tab) = browser.current()
        {
            self.grant.replace(Some((tab.id, tab.uri())));
        }
        let props = self.properties(browser.current().map(|tab| tab.id));
        if let Some(path) = props["popup"].as_str().filter(|p| !p.is_empty()) {
            match self.popup(browser, path) {
                Ok(()) => {}
                Err(e) => browser.toast(&e.to_string()),
            }
        } else if let Some(tab) = browser.current() {
            self.event(&browser.app, "action.onClicked", json!([self.tab_info(browser, &tab)]));
        }
    }

    fn popup(self: &Rc<Self>, browser: &Rc<Browser>, path: &str) -> Result<()> {
        let view = self.page_view(&browser.app, path)?;
        view.set_size_request(400, 640);
        // Popups say how wide they are only by not fitting.
        view.connect_load_changed(|view, event| {
            if event == webkit6::LoadEvent::Finished {
                let view = view.clone();
                glib::spawn_future_local(async move {
                    let width = view.evaluate_javascript_future("document.documentElement.scrollWidth", None, None).await;
                    if let Ok(width) = width.map(|w| w.to_int32())
                        && width > 400
                    {
                        view.set_size_request(width.min(800), 640);
                    }
                });
            }
        });
        let popover = gtk::Popover::builder().child(&view).build();
        let mut button = browser.extension_bar.first_child();
        while let Some(widget) = button.clone() {
            if widget.widget_name() == self.id || widget.is::<gtk::MenuButton>() {
                break;
            }
            button = widget.next_sibling();
        }
        popover.set_parent(&button.context("No toolbar")?);
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || {
                if p.parent().is_some() {
                    p.unparent()
                }
            });
        });
        popover.popup();
        Ok(())
    }

    pub(super) fn action_call(self: &Rc<Self>, app: &Rc<App>, op: &str, arg: &Value) -> Result<Value> {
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
                let browser = app.front();
                let props = self.properties(browser.current().map(|tab| tab.id));
                self.popup(&browser, props["popup"].as_str().filter(|p| !p.is_empty()).context("No popup")?)?;
                return Ok(Value::Null);
            }
            _ => bail!("Unsupported action method"),
        };
        let tab_id = arg.get("tabId").or_else(|| arg.is_number().then_some(arg)).map(tabs::id).transpose()?;
        if let Some(id) = tab_id {
            ensure!(tabs::find(app, id).is_some(), "Unknown tab");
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
            "background" | "foreground" => json!(color(&arg["color"])?),
            _ => json!(arg[key].as_str().context("Missing value")?),
        };
        let changed = self.properties(tab_id)[key] != value;
        if let Some(id) = tab_id {
            self.tab_actions.borrow_mut().entry(id).or_insert_with(|| json!({}))[key] = value;
        } else {
            self.action.borrow_mut()[key] = value;
        }
        if changed {
            for window in normal(app) {
                if tab_id.is_none() || window.current().map(|tab| tab.id) == tab_id {
                    toolbar(&window);
                }
            }
        }
        Ok(Value::Null)
    }
}
