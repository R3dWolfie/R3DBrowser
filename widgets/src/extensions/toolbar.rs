//! The buttons of extensions in a window's bar, their menus and their keyboard shortcuts.
use super::Host;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::extensions::menus::Entry;
use r3dbrowser_core::extensions::{Runtime, Tab as _, Window as _, color, icon_path, package, shortcut};
use std::rc::Rc;

const ICON: &str = "application-x-addon-symbolic";
/// As many buttons are in the bar itself. The others are in a menu.
const SHOWN: usize = 3;

/// The keys of a manifest as GTK writes them, for those that are left to extensions.
fn accelerator(keys: &str) -> Option<String> {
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
    Some(accelerator)
}

/// The name and the keys of each command of an extension that has some.
fn commands<H: Host>(rt: &Runtime<H>) -> Vec<(String, String)> {
    let commands = rt.manifest["commands"].as_object().into_iter().flatten();
    commands.filter_map(|(name, command)| Some((name.clone(), accelerator(shortcut::<H>(command))?))).collect()
}

fn run<H: Host>(app: &Rc<H>, window: &Rc<H::Window>, rt: &Rc<Runtime<H>>, command: &str) {
    if matches!(command, "_execute_action" | "_execute_browser_action") {
        click(app, window, rt);
    } else {
        rt.command(app, command);
    }
}

fn click<H: Host>(app: &Rc<H>, window: &Rc<H::Window>, rt: &Rc<Runtime<H>>) {
    if let Err(e) = rt.click(app, window) {
        app.toast(&e.to_string());
    }
}

/// Runs the command of an extension that has these keys, for keys that GTK does not get to see.
/// `key` is the one without Shift. Returns whether there is one.
pub fn press<H: Host>(app: &Rc<H>, window: &Rc<H::Window>, key: gdk::Key, held: gdk::ModifierType) -> bool {
    for rt in app.extensions().running() {
        let found = commands(&rt).into_iter().find(|(_, keys)| gtk::accelerator_parse(keys).is_some_and(|(k, m)| k == key.to_lower() && m == held));
        if let Some((name, _)) = found {
            run(app, window, &rt, &name);
            return true;
        }
    }
    false
}

/// The button of an extension, or the one that opens the menu it is in.
pub fn button_of<H: Host>(window: &H::Window, id: &str) -> Option<gtk::Widget> {
    let mut button = H::bar(window).first_child();
    while let Some(widget) = button {
        if widget.widget_name() == id || widget.is::<gtk::MenuButton>() {
            return Some(widget);
        }
        button = widget.next_sibling();
    }
    None
}

/// Takes a popover off its button once it has closed. Not at once: this is inside its own signal.
pub fn unparent_when_closed(popover: &gtk::Popover) {
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || {
            if popover.parent().is_some() {
                popover.unparent()
            }
        });
    });
}

/// Builds the buttons again.
pub fn toolbar<H: Host>(app: &Rc<H>, window: &Rc<H::Window>) {
    let bar = H::bar(window);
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
    tell_of_menu::<H>(window, &popover);
    let controller = gtk::ShortcutController::new();
    controller.set_scope(gtk::ShortcutScope::Global);
    let mut visible = 0;
    for rt in app.extensions().running() {
        for (name, keys) in commands(&rt) {
            let action = gtk::CallbackAction::new(clone!(
                #[weak]
                app,
                #[weak]
                rt,
                #[weak]
                window,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    run(&app, &window, &rt, &name);
                    glib::Propagation::Stop
                }
            ));
            controller.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(&keys), Some(action)));
        }
        if !rt.package.action().is_object() {
            continue;
        }
        let props = rt.properties(window.current().map(|tab| tab.id()));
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
        if visible >= SHOWN {
            row.append(&gtk::Label::new(Some(title)));
        }
        if let Some(text) = props["text"].as_str().filter(|t| !t.is_empty()) {
            let badge = gtk::Label::builder()
                .label(text.chars().take(5).collect::<String>())
                .css_classes(["caption", "accent"])
                .build();
            let attrs = gtk::pango::AttrList::new();
            if let Ok([r, g, b, a]) = color::<H>(&props["background"]) {
                attrs.insert(gtk::pango::AttrColor::new_background(r as u16 * 257, g as u16 * 257, b as u16 * 257));
                attrs.insert(gtk::pango::AttrInt::new_background_alpha(a as u16 * 257));
            }
            if let Ok([r, g, b, a]) = color::<H>(&props["foreground"]) {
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
                app,
                #[weak]
                rt,
                #[weak]
                window,
                #[weak]
                button,
                move |_, _, _, _| action_menu(&app, &window, &rt, &button)
            ));
            button.add_controller(right);
        }
        button.connect_clicked(clone!(
            #[weak]
            app,
            #[weak]
            rt,
            #[weak]
            window,
            move |_| click(&app, &window, &rt)
        ));
        if visible < SHOWN {
            bar.append(&button);
        } else {
            overflow.append(&button);
        }
        visible += 1;
    }
    menu.add_controller(controller);
    let (label, action) = H::MANAGE;
    let manage = gtk::Button::builder().label(label).action_name(action).css_classes(["flat"]).build();
    manage.connect_clicked(clone!(
        #[weak]
        popover,
        move |_| popover.popdown()
    ));
    overflow.append(&manage);
    bar.append(&menu);
}

/// Shows what the extension adds to the menu of its button.
pub fn action_menu<H: Host>(app: &Rc<H>, window: &Rc<H::Window>, rt: &Rc<Runtime<H>>, button: &gtk::Button) {
    let Some(tab) = window.current().filter(|t| !t.controlled()) else { return };
    let tab_id = tab.id();
    let menu = rt.menu(&tab, None);
    if menu.is_empty() {
        return;
    }
    let pop = gtk::Popover::new();
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let choose: Rc<dyn Fn(serde_json::Value)> = Rc::new(clone!(
        #[weak]
        app,
        #[weak]
        rt,
        move |info| rt.click_menu(&app, tab_id, info)
    ));
    fn append(menu: Vec<Entry>, depth: i32, pop: &gtk::Popover, list: &gtk::Box, choose: &Rc<dyn Fn(serde_json::Value)>) {
        for entry in menu {
            match entry {
                Entry::Separator => list.append(&gtk::Separator::new(gtk::Orientation::Horizontal)),
                Entry::Submenu(title, entries) => {
                    list.append(&gtk::Label::new(Some(&title)));
                    append(entries, depth + 1, pop, list, choose);
                }
                Entry::Item { title, enabled, checked, info } => {
                    let mark = if checked == Some(true) { "✓ " } else { "" };
                    let row = gtk::Button::builder()
                        .label(format!("{mark}{title}"))
                        .sensitive(enabled)
                        .margin_start(depth * 10)
                        .css_classes(["flat"])
                        .build();
                    row.connect_clicked(clone!(
                        #[weak]
                        pop,
                        #[strong]
                        choose,
                        move |_| {
                            pop.popdown();
                            choose(info.clone());
                        }
                    ));
                    list.append(&row);
                }
            }
        }
    }
    append(menu, 0, &pop, &list, &choose);
    pop.set_child(Some(&list));
    pop.set_parent(button);
    unparent_when_closed(&pop);
    tell_of_menu::<H>(window, &pop);
    pop.popup();
}

fn tell_of_menu<H: Host>(window: &Rc<H::Window>, popover: &gtk::Popover) {
    popover.connect_visible_notify(clone!(
        #[weak]
        window,
        move |_| H::menu_changed(&window)
    ));
}
