//! Keyboard shortcuts: reading a key press, finding conflicts, and the settings page for them.
use crate::actions::{ACTIONS, Action};
use crate::preferences::Prefs;
use crate::settings::Settings;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::Rc;

/// One shortcut. Written as GTK does: `<Ctrl><Shift>t`.
#[derive(PartialEq, Eq, Clone, Debug)]
pub struct Accel {
    ctrl: bool,
    shift: bool,
    alt: bool,
    sup: bool,
    key: String,
}

/// What a key press means to the recorder.
#[derive(PartialEq, Debug)]
pub enum Press {
    /// Only modifiers are down so far.
    Wait,
    Refused(&'static str),
    Accel(Accel),
}

impl Accel {
    pub fn parse(text: &str) -> Option<Self> {
        let mut accel = Self { ctrl: false, shift: false, alt: false, sup: false, key: String::new() };
        let mut rest = text;
        while let Some((modifier, after)) = rest.strip_prefix('<').and_then(|r| r.split_once('>')) {
            match modifier.to_lowercase().as_str() {
                "ctrl" | "control" | "primary" => accel.ctrl = true,
                "shift" => accel.shift = true,
                "alt" | "mod1" => accel.alt = true,
                "super" | "meta" => accel.sup = true,
                _ => return None,
            }
            rest = after;
        }
        accel.key = if rest.chars().count() == 1 { rest.to_lowercase() } else { rest.to_string() };
        (!rest.is_empty()).then_some(accel)
    }

    pub fn name(&self) -> String {
        let modifiers = [(self.ctrl, "<Ctrl>"), (self.shift, "<Shift>"), (self.alt, "<Alt>"), (self.sup, "<Super>")];
        modifiers.iter().filter(|m| m.0).map(|m| m.1).collect::<String>() + &self.key
    }

    /// For people: `Ctrl+Shift+T`.
    pub fn label(&self) -> String {
        let key = match self.key.as_str() {
            "comma" => ",".into(),
            "period" => ".".into(),
            "plus" | "KP_Add" => "+".into(),
            "minus" | "KP_Subtract" => "−".into(),
            "equal" => "=".into(),
            "slash" => "/".into(),
            "backslash" => "\\".into(),
            "semicolon" => ";".into(),
            "apostrophe" => "'".into(),
            "grave" => "`".into(),
            "bracketleft" => "[".into(),
            "bracketright" => "]".into(),
            "Left" => "←".into(),
            "Right" => "→".into(),
            "Up" => "↑".into(),
            "Down" => "↓".into(),
            "Return" => "Enter".into(),
            "space" => "Space".into(),
            "Escape" => "Esc".into(),
            "BackSpace" => "Backspace".into(),
            key if key.chars().count() == 1 => key.to_uppercase(),
            key => key.replace('_', " "),
        };
        let modifiers = [(self.ctrl, "Ctrl"), (self.shift, "Shift"), (self.alt, "Alt"), (self.sup, "Super")];
        modifiers.iter().filter(|m| m.0).map(|m| m.1).chain([key.as_str()]).collect::<Vec<_>>().join("+")
    }
}

/// Turns a key press into a shortcut. `key` is GDK's name for the key; `shift_made_key` says that
/// Shift was needed to type it (as for `+` on most keyboards), so Shift is not part of the shortcut.
pub fn pressed(key: &str, ctrl: bool, shift: bool, alt: bool, sup: bool, shift_made_key: bool) -> Press {
    const MODIFIERS: &[&str] = &[
        "Shift_", "Control_", "Alt_", "Meta_", "Super_", "Hyper_", "ISO_Level", "ISO_Next_Group", "ISO_Prev_Group",
        "Caps_Lock", "Num_Lock", "Scroll_Lock", "Multi_key", "Mode_switch", "VoidSymbol",
    ];
    if key.is_empty() || MODIFIERS.iter().any(|m| key.starts_with(m)) {
        return Press::Wait;
    }
    // Shift+Tab arrives as a key of its own.
    let (key, shift) = if key == "ISO_Left_Tab" { ("Tab", true) } else { (key, shift && !shift_made_key) };
    let function_key = key.strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok());
    if !(ctrl || alt || sup || function_key) {
        // A bare letter would make typing impossible; Tab, Enter and the arrows move around.
        return Press::Refused("Hold Ctrl, Alt or Super as well, or use a function key");
    }
    let key = if key.chars().count() == 1 { key.to_lowercase() } else { key.to_string() };
    Press::Accel(Accel { ctrl, shift, alt, sup, key })
}

/// The shortcuts of an action: the user's own, or the defaults.
pub fn keys(settings: &Settings, action: &str) -> Vec<String> {
    match settings.keys.get(action) {
        Some(keys) => keys.clone(),
        None => defaults(action),
    }
}

fn defaults(action: &str) -> Vec<String> {
    ACTIONS.iter().find(|a| a.name == action).into_iter().flat_map(|a| a.keys).map(|k| k.to_string()).collect()
}

/// The action a shortcut belongs to now.
pub fn owner(settings: &Settings, accel: &Accel) -> Option<&'static Action> {
    ACTIONS.iter().find(|a| keys(settings, a.name).iter().any(|k| Accel::parse(k).as_ref() == Some(accel)))
}

fn store(settings: &mut Settings, action: &str, keys: Vec<String>) {
    if keys == defaults(action) {
        settings.keys.remove(action);
    } else {
        settings.keys.insert(action.into(), keys);
    }
}

fn take_from_others(settings: &mut Settings, action: &str, accel: &Accel) {
    for other in ACTIONS.iter().filter(|a| a.name != action) {
        let mut theirs = keys(settings, other.name);
        let before = theirs.len();
        theirs.retain(|k| Accel::parse(k).as_ref() != Some(accel));
        if theirs.len() != before {
            store(settings, other.name, theirs);
        }
    }
}

/// Gives `new` to the action, in place of `old` or as one more. Any other action loses it.
pub fn assign(settings: &mut Settings, action: &str, old: Option<&str>, new: &Accel) {
    take_from_others(settings, action, new);
    let mut mine = keys(settings, action);
    mine.retain(|k| Accel::parse(k).as_ref() != Some(new));
    match old.and_then(|old| mine.iter().position(|k| k == old)) {
        Some(at) => mine[at] = new.name(),
        None => mine.push(new.name()),
    }
    store(settings, action, mine);
}

pub fn remove(settings: &mut Settings, action: &str, accel: &str) {
    let mut mine = keys(settings, action);
    mine.retain(|k| k != accel);
    store(settings, action, mine);
}

/// Back to the defaults for one action. Actions that had taken one of them lose it again.
pub fn reset(settings: &mut Settings, action: &str) {
    settings.keys.remove(action);
    for accel in defaults(action).iter().filter_map(|k| Accel::parse(k)) {
        take_from_others(settings, action, &accel);
    }
}

// ---- The page ----

struct Row {
    action: &'static Action,
    row: adw::ActionRow,
    keys: gtk::Box,
    reset: gtk::Button,
}

pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let search = gtk::SearchEntry::builder().placeholder_text("Search shortcuts").hexpand(true).build();
    let reset_all = gtk::Button::builder().label("Reset All").tooltip_text("Put every shortcut back to its default").build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    top.append(&search);
    top.append(&reset_all);
    let tools = prefs.group(&page, "", "");
    tools.add(&top);
    let group = prefs.group(&page, "", "Click a shortcut to change it. An action can have several.");

    let rows: Rc<Vec<Row>> = Rc::new(
        ACTIONS
            .iter()
            .map(|action| {
                let keys = gtk::Box::builder().spacing(6).valign(gtk::Align::Center).build();
                let reset = gtk::Button::builder()
                    .icon_name("edit-undo-symbolic")
                    .tooltip_text("Reset to default")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let row = adw::ActionRow::builder().title(action.label).activatable(true).build();
                row.add_suffix(&keys);
                row.add_suffix(&reset);
                group.add(&row);
                Row { action, row, keys, reset }
            })
            .collect(),
    );

    // Filled in below; the rows need it to redraw themselves after a change.
    let refresh: Rc<RefCell<Option<Box<dyn Fn()>>>> = Rc::default();
    crate::preferences::keep(&page, (refresh.clone(), rows.clone()));
    let redraw = {
        let refresh = Rc::downgrade(&refresh);
        move || {
            if let Some(refresh) = refresh.upgrade()
                && let Some(refresh) = &*refresh.borrow()
            {
                refresh()
            }
        }
    };
    let record = {
        let (prefs, redraw) = (Rc::downgrade(prefs), redraw.clone());
        move |action: &'static Action, old: Option<String>| {
            if let Some(prefs) = prefs.upgrade() {
                record(&prefs, action, old, redraw.clone());
            }
        }
    };
    refresh.replace(Some(Box::new(clone!(
        #[weak]
        prefs,
        #[weak]
        rows,
        #[strong]
        record,
        move || {
            let settings = prefs.app.settings.borrow().clone();
            for Row { action, keys, reset, .. } in rows.iter() {
                let action: &'static Action = action;
                while let Some(child) = keys.first_child() {
                    keys.remove(&child);
                }
                let mine = self::keys(&settings, action.name);
                for accel in &mine {
                    let label = Accel::parse(accel).map_or(accel.clone(), |a| a.label());
                    let chip = gtk::Button::builder().label(&label).tooltip_text("Change or remove").css_classes(["shortcut"]).build();
                    let (record, accel) = (record.clone(), accel.clone());
                    chip.connect_clicked(move |_| record(action, Some(accel.clone())));
                    keys.append(&chip);
                }
                if mine.is_empty() {
                    keys.append(&gtk::Label::builder().label("Not set").css_classes(["dim-label"]).build());
                }
                let add = gtk::Button::builder()
                    .icon_name("list-add-symbolic")
                    .tooltip_text("Add a shortcut")
                    .css_classes(["flat", "circular"])
                    .build();
                let record = record.clone();
                add.connect_clicked(move |_| record(action, None));
                keys.append(&add);
                reset.set_visible(settings.keys.contains_key(action.name));
            }
        }
    ))));
    redraw();

    for Row { action, row, reset, .. } in rows.iter() {
        let action: &'static Action = action;
        let record = record.clone();
        row.connect_activated(clone!(
            #[weak]
            prefs,
            move |_| {
                // Clicking the row changes its only shortcut, or adds one.
                let mut mine = keys(&prefs.app.settings.borrow(), action.name);
                record(action, if mine.len() == 1 { mine.pop() } else { None });
            }
        ));
        let redraw = redraw.clone();
        reset.connect_clicked(clone!(
            #[weak]
            prefs,
            move |_| {
                prefs.app.change(|s| self::reset(s, action.name));
                redraw();
            }
        ));
    }
    let redraw_all = redraw.clone();
    reset_all.connect_clicked(clone!(
        #[weak]
        prefs,
        move |_| {
            let dialog = adw::AlertDialog::new(Some("Reset All Shortcuts?"), Some("Every shortcut goes back to its default."));
            dialog.add_responses(&[("cancel", "Cancel"), ("reset", "Reset All")]);
            dialog.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
            let redraw = redraw_all.clone();
            dialog.connect_response(
                Some("reset"),
                clone!(
                    #[weak]
                    prefs,
                    move |_, _| {
                        prefs.app.change(|s| s.keys.clear());
                        redraw();
                    }
                ),
            );
            dialog.present(Some(&prefs.window));
        }
    ));
    let rows = Rc::downgrade(&rows);
    search.connect_search_changed(move |search| {
        let Some(rows) = rows.upgrade() else { return };
        let text = search.text().to_lowercase();
        for Row { action, row, keys, .. } in rows.iter() {
            let mut shown = action.label.to_lowercase().contains(&text);
            let mut chip = keys.first_child();
            while let Some(widget) = chip {
                let label = widget.downcast_ref::<gtk::Button>().and_then(|b| b.label());
                shown |= label.is_some_and(|l| l.to_lowercase().contains(&text));
                chip = widget.next_sibling();
            }
            row.set_visible(shown);
        }
    });
    page
}

/// Asks for a key press and gives it to the action, in place of `old` or as one more.
fn record(prefs: &Rc<Prefs>, action: &'static Action, old: Option<String>, done: impl Fn() + Clone + 'static) {
    let old_label = old.as_deref().and_then(Accel::parse).map(|a| a.label());
    let hint = match &old_label {
        Some(old) => format!("Press the new keys together.\nBackspace removes {old}. Escape cancels."),
        None => "Press the keys together. Escape cancels.".into(),
    };
    let icon = gtk::Image::builder().icon_name("input-keyboard-symbolic").pixel_size(48).css_classes(["accent"]).build();
    let title = gtk::Label::builder().label(action.label).css_classes(["title-2"]).build();
    let hint = gtk::Label::builder().label(hint).justify(gtk::Justification::Center).css_classes(["dim-label"]).build();
    let message = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).visible(false).build();
    let cancel = gtk::Button::builder().label("Cancel").build();
    let take = gtk::Button::builder().label("Move It Here").css_classes(["suggested-action"]).visible(false).build();
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).margin_top(8).build();
    buttons.append(&cancel);
    buttons.append(&take);
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    [icon.upcast_ref::<gtk::Widget>(), title.upcast_ref(), hint.upcast_ref(), message.upcast_ref(), buttons.upcast_ref()]
        .iter()
        .for_each(|w| content.append(*w));
    content.set_margin_top(28);
    content.set_margin_bottom(24);
    content.set_margin_start(24);
    content.set_margin_end(24);
    let dialog = adw::Dialog::builder().title("Set Shortcut").content_width(400).child(&content).build();

    // While recording, the keys must reach this dialog and nothing else.
    let app = prefs.app.clone();
    for action in ACTIONS {
        app.gtk.set_accels_for_action(&format!("win.{}", action.name), &[]);
    }
    dialog.connect_closed(clone!(
        #[strong]
        app,
        move |_| app.apply_keys()
    ));

    // The shortcut waiting for "Move It Here".
    let wanted: Rc<RefCell<Option<Accel>>> = Rc::default();
    let finish = Rc::new(clone!(
        #[weak]
        dialog,
        #[strong]
        app,
        #[strong]
        old,
        move |edit: &dyn Fn(&mut Settings, Option<&str>)| {
            dialog.close(); // First: closing puts the shortcuts back, the change then replaces them.
            app.change(|s| edit(s, old.as_deref()));
            done();
        }
    ));
    cancel.connect_clicked(clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    take.connect_clicked(clone!(
        #[strong]
        wanted,
        #[strong]
        finish,
        move |_| {
            if let Some(accel) = wanted.take() {
                finish(&|s, old| assign(s, action.name, old, &accel));
            }
        }
    ));

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(clone!(
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, keycode, state| {
            let has = |m: gdk::ModifierType| state.contains(m);
            let (ctrl, shift) = (has(gdk::ModifierType::CONTROL_MASK), has(gdk::ModifierType::SHIFT_MASK));
            let (alt, sup) = (has(gdk::ModifierType::ALT_MASK), has(gdk::ModifierType::SUPER_MASK));
            let bare = !(ctrl || shift || alt || sup);
            if bare && key == gdk::Key::Escape {
                dialog.close();
                return glib::Propagation::Stop;
            }
            if bare && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && wanted.borrow().is_some() {
                take.emit_clicked();
                return glib::Propagation::Stop;
            }
            if bare && matches!(key, gdk::Key::BackSpace | gdk::Key::Delete) && old.is_some() {
                finish(&|s, old| remove(s, action.name, old.unwrap_or_default()));
                return glib::Propagation::Stop;
            }
            // The key this one is without Shift, to tell Shift+T from the Shift that types "+".
            let plain = dialog.display().map_keycode(keycode).and_then(|keys| keys.into_iter().find(|k| k.0.level() == 0)).map(|k| k.1);
            let shift_made_key = plain.is_some_and(|plain| plain.to_lower() != key.to_lower());
            let name = if key == gdk::Key::ISO_Left_Tab { key.name() } else { key.to_lower().name() };
            wanted.replace(None);
            take.set_visible(false);
            message.set_visible(true);
            message.set_css_classes(&["error"]);
            match pressed(&name.unwrap_or_default(), ctrl, shift, alt, sup, shift_made_key) {
                Press::Wait => message.set_visible(false),
                Press::Refused(why) => message.set_label(why),
                Press::Accel(accel) => {
                    let taken = owner(&app.settings.borrow(), &accel).filter(|other| other.name != action.name);
                    match taken {
                        Some(other) => {
                            message.set_label(&format!("{} is the shortcut for “{}”.", accel.label(), other.label));
                            message.set_css_classes(&["warning"]);
                            take.set_visible(true);
                            wanted.replace(Some(accel));
                        }
                        None => finish(&|s, old| assign(s, action.name, old, &accel)),
                    }
                }
            }
            glib::Propagation::Stop
        }
    ));
    dialog.add_controller(keys);
    dialog.present(Some(&prefs.window));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accel(text: &str) -> Accel {
        Accel::parse(text).unwrap()
    }

    #[test]
    fn every_default_shortcut_parses_and_round_trips() {
        for key in ACTIONS.iter().flat_map(|a| a.keys) {
            assert_eq!(accel(key).name(), *key, "defaults are written the way the recorder writes them");
        }
        assert_eq!(accel("<Control><shift>T"), accel("<Ctrl><Shift>t"));
        assert_eq!(accel("<Primary>F5").name(), "<Ctrl>F5");
        assert_eq!(Accel::parse("<Ctrl>"), None);
        assert_eq!(Accel::parse("<Hyper>x"), None);
        assert_eq!(accel("<Ctrl><Shift>t").label(), "Ctrl+Shift+T");
        assert_eq!(accel("<Alt>Left").label(), "Alt+←");
        assert_eq!(accel("<Ctrl>comma").label(), "Ctrl+,");
        assert_eq!(accel("<Ctrl>Page_Down").label(), "Ctrl+Page Down");
    }

    #[test]
    fn key_presses() {
        let ok = |text: &str| Press::Accel(accel(text));
        assert_eq!(pressed("Control_L", true, false, false, false, false), Press::Wait);
        assert_eq!(pressed("Shift_R", false, true, false, false, false), Press::Wait);
        assert_eq!(pressed("t", true, false, false, false, false), ok("<Ctrl>t"));
        assert_eq!(pressed("t", true, true, false, false, false), ok("<Ctrl><Shift>t"));
        assert_eq!(pressed("plus", true, true, false, false, true), ok("<Ctrl>plus"), "Shift only typed the plus");
        assert_eq!(pressed("ISO_Left_Tab", true, true, false, false, true), ok("<Ctrl><Shift>Tab"));
        assert_eq!(pressed("Tab", true, false, false, false, false), ok("<Ctrl>Tab"));
        assert_eq!(pressed("F7", false, false, false, false, false), ok("F7"));
        assert_eq!(pressed("F7", false, true, false, false, false), ok("<Shift>F7"));
        assert_eq!(pressed("Left", false, false, true, false, false), ok("<Alt>Left"));
        for (key, shift) in [("t", false), ("t", true), ("Tab", false), ("ISO_Left_Tab", true), ("Return", false), ("space", false), ("5", false), ("F", true)] {
            assert!(matches!(pressed(key, false, shift, false, false, false), Press::Refused(_)), "{key} alone must be refused");
        }
    }

    #[test]
    fn conflicts_move_and_resets_give_back() {
        let mut settings = Settings::default();
        assert_eq!(owner(&settings, &accel("<Control>T")).map(|a| a.name), Some("new-tab"));
        assert_eq!(owner(&settings, &accel("<Ctrl><Alt>t")).map(|a| a.name), None);

        // Moving Ctrl+T to "Pin Tab" takes it from "New Tab", which then has none.
        assign(&mut settings, "pin-tab", None, &accel("<Ctrl>t"));
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl>t"]);
        assert_eq!(keys(&settings, "new-tab"), [] as [&str; 0]);
        assert_eq!(owner(&settings, &accel("<Ctrl>t")).map(|a| a.name), Some("pin-tab"));

        // Several per action; replacing one keeps its place; the same one twice is still one.
        assign(&mut settings, "pin-tab", None, &accel("<Alt>p"));
        assign(&mut settings, "pin-tab", Some("<Ctrl>t"), &accel("<Ctrl><Shift>y"));
        assign(&mut settings, "pin-tab", None, &accel("<Alt>p"));
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl><Shift>y", "<Alt>p"]);
        remove(&mut settings, "pin-tab", "<Alt>p");
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl><Shift>y"]);

        // One of several defaults can be moved away, and resetting brings it back from its new owner.
        assign(&mut settings, "pin-tab", None, &accel("F5"));
        assert_eq!(keys(&settings, "reload"), ["<Ctrl>r"]);
        reset(&mut settings, "reload");
        assert_eq!(keys(&settings, "reload"), ["<Ctrl>r", "F5"]);
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl><Shift>y"]);

        // Settings that match the defaults again are not kept.
        assign(&mut settings, "new-tab", None, &accel("<Ctrl>t"));
        remove(&mut settings, "pin-tab", "<Ctrl><Shift>y");
        assert!(settings.keys.is_empty(), "{:?}", settings.keys);
    }

    #[test]
    fn no_shortcut_is_ever_shared() {
        let mut settings = Settings::default();
        let wanted = ["<Ctrl>t", "<Ctrl>w", "F5", "<Ctrl>r", "<Alt>Left"];
        for (i, action) in ACTIONS.iter().enumerate().take(12) {
            assign(&mut settings, action.name, None, &accel(wanted[i % wanted.len()]));
            reset(&mut settings, ACTIONS[(i * 7) % ACTIONS.len()].name);
            let mut seen = std::collections::HashSet::new();
            for key in ACTIONS.iter().flat_map(|a| keys(&settings, a.name)) {
                assert!(seen.insert(accel(&key).name()), "{key} is used twice");
            }
        }
    }
}
