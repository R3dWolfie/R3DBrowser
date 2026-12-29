//! Keyboard shortcuts as this version has them: its commands, for what `core/src/shortcuts.rs`
//! knows about key presses and conflicts, and for the settings page in `widgets/src/shortcuts.rs`.
use crate::actions::ACTIONS;
use crate::app::App;
use crate::preferences::Prefs;
#[cfg(test)]
use crate::settings::Settings;
use r3dbrowser_core::commands::Command;
use adw::prelude::*;
#[cfg(test)]
pub use r3dbrowser_core::shortcuts::Accel;
use std::rc::Rc;

/// Every command is one of this version's.
fn table() -> Vec<&'static Command> {
    r3dbrowser_core::commands::COMMANDS.iter().collect()
}

/// Gives `new` to the action, in place of `old` or as one more. Any other action loses it.
#[cfg(test)]
pub fn assign(settings: &mut Settings, action: &str, old: Option<&str>, new: &Accel) {
    r3dbrowser_core::shortcuts::assign(settings, &table(), action, old, new);
}

impl r3dbrowser_widgets::shortcuts::Host for App {
    fn commands(&self) -> Vec<&'static Command> {
        table()
    }

    fn hold_keys(self: &Rc<Self>, held: bool) {
        if !held {
            return self.apply_keys();
        }
        for action in ACTIONS {
            self.gtk.set_accels_for_action(&format!("win.{}", action.name), &[]);
        }
    }
}

pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    r3dbrowser_widgets::shortcuts::page(&prefs.app, &prefs.window)
}
