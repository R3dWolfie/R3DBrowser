//! Keyboard shortcuts: reading a key press, and which command a shortcut belongs to. The settings
//! page for them is `widgets/src/shortcuts.rs`.
use crate::commands::{self, Command};
use crate::settings::Settings;

/// The commands a version of the browser has. A shortcut is only ever taken from one of these: a
/// command that is not there holds none.
pub type Table<'a> = &'a [&'static Command];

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

    /// Whether these keys, held together, are this shortcut. `key` is GDK's name for the one that
    /// is no modifier, as it is without Shift.
    pub fn is(&self, key: &str, ctrl: bool, shift: bool, alt: bool, sup: bool) -> bool {
        let same = if key.chars().count() == 1 { self.key == key.to_lowercase() } else { self.key == key };
        same && (self.ctrl, self.shift, self.alt, self.sup) == (ctrl, shift, alt, sup)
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
    commands::find(action).into_iter().flat_map(|a| a.keys).map(|k| k.to_string()).collect()
}

/// The action a shortcut belongs to now, among those of `table`.
pub fn owner(settings: &Settings, table: Table, accel: &Accel) -> Option<&'static Command> {
    table.iter().copied().find(|a| keys(settings, a.name).iter().any(|k| Accel::parse(k).as_ref() == Some(accel)))
}

fn store(settings: &mut Settings, action: &str, keys: Vec<String>) {
    if keys == defaults(action) {
        settings.keys.remove(action);
    } else {
        settings.keys.insert(action.into(), keys);
    }
}

fn take_from_others(settings: &mut Settings, table: Table, action: &str, accel: &Accel) {
    for other in table.iter().filter(|a| a.name != action) {
        let mut theirs = keys(settings, other.name);
        let before = theirs.len();
        theirs.retain(|k| Accel::parse(k).as_ref() != Some(accel));
        if theirs.len() != before {
            store(settings, other.name, theirs);
        }
    }
}

/// Gives `new` to the action, in place of `old` or as one more. Any other action loses it.
pub fn assign(settings: &mut Settings, table: Table, action: &str, old: Option<&str>, new: &Accel) {
    take_from_others(settings, table, action, new);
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
pub fn reset(settings: &mut Settings, table: Table, action: &str) {
    settings.keys.remove(action);
    for accel in defaults(action).iter().filter_map(|k| Accel::parse(k)) {
        take_from_others(settings, table, action, &accel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::COMMANDS;

    fn all() -> Vec<&'static Command> {
        COMMANDS.iter().collect()
    }

    fn accel(text: &str) -> Accel {
        Accel::parse(text).unwrap()
    }

    #[test]
    fn every_default_shortcut_parses_and_round_trips() {
        for key in COMMANDS.iter().flat_map(|a| a.keys) {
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
        assert!(accel("<Ctrl><Shift>t").is("T", true, true, false, false) && !accel("<Ctrl><Shift>t").is("t", true, false, false, false));
        assert!(accel("<Ctrl>Page_Down").is("Page_Down", true, false, false, false) && !accel("F5").is("F6", false, false, false, false));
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
        let (mut settings, all) = (Settings::default(), all());
        assert_eq!(owner(&settings, &all, &accel("<Control>T")).map(|a| a.name), Some("new-tab"));
        assert_eq!(owner(&settings, &all, &accel("<Ctrl><Alt>t")).map(|a| a.name), None);

        // Moving Ctrl+T to "Pin Tab" takes it from "New Tab", which then has none.
        assign(&mut settings, &all, "pin-tab", None, &accel("<Ctrl>t"));
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl>t"]);
        assert_eq!(keys(&settings, "new-tab"), [] as [&str; 0]);
        assert_eq!(owner(&settings, &all, &accel("<Ctrl>t")).map(|a| a.name), Some("pin-tab"));

        // Several per action; replacing one keeps its place; the same one twice is still one.
        assign(&mut settings, &all, "pin-tab", None, &accel("<Alt>p"));
        assign(&mut settings, &all, "pin-tab", Some("<Ctrl>t"), &accel("<Ctrl><Alt>y"));
        assign(&mut settings, &all, "pin-tab", None, &accel("<Alt>p"));
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl><Alt>y", "<Alt>p"]);
        remove(&mut settings, "pin-tab", "<Alt>p");
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl><Alt>y"]);

        // One of several defaults can be moved away, and resetting brings it back from its new owner.
        assign(&mut settings, &all, "pin-tab", None, &accel("F5"));
        assert_eq!(keys(&settings, "reload"), ["<Ctrl>r"]);
        reset(&mut settings, &all, "reload");
        assert_eq!(keys(&settings, "reload"), ["<Ctrl>r", "F5"]);
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl><Alt>y"]);

        // Settings that match the defaults again are not kept.
        assign(&mut settings, &all, "new-tab", None, &accel("<Ctrl>t"));
        remove(&mut settings, "pin-tab", "<Ctrl><Alt>y");
        assert!(settings.keys.is_empty(), "{:?}", settings.keys);
    }

    #[test]
    fn no_shortcut_is_ever_shared() {
        let (mut settings, all) = (Settings::default(), all());
        let wanted = ["<Ctrl>t", "<Ctrl>w", "F5", "<Ctrl>r", "<Alt>Left"];
        for (i, action) in COMMANDS.iter().enumerate().take(12) {
            assign(&mut settings, &all, action.name, None, &accel(wanted[i % wanted.len()]));
            reset(&mut settings, &all, COMMANDS[(i * 7) % COMMANDS.len()].name);
            let mut seen = std::collections::HashSet::new();
            for key in COMMANDS.iter().flat_map(|a| keys(&settings, a.name)) {
                assert!(seen.insert(accel(&key).name()), "{key} is used twice");
            }
        }
    }

    #[test]
    fn a_command_this_version_lacks_holds_no_shortcut() {
        let mut settings = Settings::default();
        let few: Vec<&'static Command> = COMMANDS.iter().filter(|command| command.name != "command-palette").collect();
        assert_eq!(owner(&settings, &few, &accel("<Ctrl>k")).map(|a| a.name), None);
        assign(&mut settings, &few, "pin-tab", None, &accel("<Ctrl>k"));
        assert_eq!(keys(&settings, "pin-tab"), ["<Ctrl>k"]);
        assert!(!settings.keys.contains_key("command-palette"), "it keeps its default for the version that has it");
    }
}
