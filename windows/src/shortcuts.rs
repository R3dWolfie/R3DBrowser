//! Keyboard shortcuts here: which commands this version has, the keys each one has now, and
//! putting them to work. What a shortcut is and whose, is in `core/src/shortcuts.rs`; the settings
//! page is `widgets/src/shortcuts.rs`.
use crate::shared::Shared;
use crate::settings::Settings;
use adw::prelude::*;
use gtk::{gdk, gio};
use r3dbrowser_core::commands::{self, COMMANDS, Command};
use r3dbrowser_core::shortcuts::Accel;
use std::rc::Rc;

/// The commands of this version that every version knows, in the order the settings list them.
pub fn table() -> Vec<&'static Command> {
    let ours: Vec<&str> = crate::browser::actions().map(|action| action.0).collect();
    COMMANDS.iter().filter(|command| ours.contains(&command.name)).collect()
}

/// The keys of a command: the user's own, or the defaults. `own` are those of a command that only
/// this version has.
pub fn keys(settings: &Settings, name: &str, own: &[&str]) -> Vec<String> {
    match commands::find(name) {
        Some(_) => r3dbrowser_core::shortcuts::keys(settings, name),
        None => own.iter().map(|key| key.to_string()).collect(),
    }
}

/// The command a key press runs, if any. `key` is the one without Shift, such as "t" or "1".
pub fn pressed(settings: &Settings, key: gdk::Key, held: gdk::ModifierType) -> Option<&'static str> {
    let Some(key) = key.to_lower().name() else { return None };
    let has = |modifier| held.contains(modifier);
    let (ctrl, shift, alt, sup) = (has(gdk::ModifierType::CONTROL_MASK), has(gdk::ModifierType::SHIFT_MASK), has(gdk::ModifierType::ALT_MASK), has(gdk::ModifierType::SUPER_MASK));
    let is = |keys: &String| Accel::parse(keys).is_some_and(|accel| accel.is(&key, ctrl, shift, alt, sup));
    crate::browser::actions().find(|(name, own)| keys(settings, name, own).iter().any(is)).map(|action| action.0)
}

/// Gives GTK the keys as they are now, or none at all while a shortcut is recorded.
pub fn apply(settings: &Settings, held: bool) {
    let Some(app) = gio::Application::default().and_downcast::<gtk::Application>() else { return };
    for (name, own) in crate::browser::actions() {
        let keys = if held { Vec::new() } else { keys(settings, name, own) };
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        app.set_accels_for_action(&format!("win.{name}"), &keys);
    }
}

impl r3dbrowser_widgets::shortcuts::Host for Shared {
    fn commands(&self) -> Vec<&'static Command> {
        table()
    }

    fn hold_keys(self: &Rc<Self>, held: bool) {
        apply(&self.settings.borrow(), held);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Linux and Windows have the same features: a command of the one is a command of the other.
    #[test]
    fn every_command_is_there() {
        let missing: Vec<&str> = COMMANDS.iter().map(|command| command.name).filter(|name| !crate::browser::actions().any(|action| action.0 == *name)).collect();
        assert!(missing.is_empty(), "Linux has these and Windows does not: {missing:?}");
    }

    #[test]
    fn commands_have_the_keys_of_every_version() {
        for (name, own) in crate::browser::actions() {
            if let Some(command) = commands::find(name) {
                assert_eq!(own, command.keys, "{name} has other default shortcuts here than in core/src/commands.rs");
            }
        }
        let mut settings = Settings::default();
        assert_eq!(pressed(&settings, gdk::Key::t, gdk::ModifierType::CONTROL_MASK), Some("new-tab"));
        settings.keys.insert("new-tab".into(), vec!["<Ctrl><Alt>n".into()]);
        assert_eq!(pressed(&settings, gdk::Key::t, gdk::ModifierType::CONTROL_MASK), None);
        assert_eq!(pressed(&settings, gdk::Key::n, gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK), Some("new-tab"));
        assert!(table().iter().any(|command| command.name == "settings"));
    }
}
