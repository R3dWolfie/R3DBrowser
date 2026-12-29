//! The Apps page of the settings: the sites installed as apps, with Open and Uninstall. The list
//! is shared with the Windows version (widgets/src/apps.rs).
use crate::apps::{self, Installed};
use crate::preferences::Prefs;
use adw::prelude::*;
use r3dbrowser_widgets::apps::Host;
use std::rc::Rc;

impl Host for Prefs {
    const LAUNCHER: &'static str = "your app launcher";

    fn installed(&self) -> impl FnOnce() -> Vec<Installed> + Send + 'static {
        let home = self.app.launcher_home();
        move || apps::list(&home)
    }

    fn open_app(&self, id: &str) -> bool {
        self.app.open_app(id).is_some()
    }

    fn confirm_uninstall(&self, app: &Installed, done: impl Fn() + 'static) {
        crate::browser::confirm_uninstall(&self.app, &self.window, app, done);
    }

    fn toast(&self, text: &str) {
        Prefs::toast(self, text);
    }
}

pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    page.add(&r3dbrowser_widgets::apps::group(prefs));
    page
}
