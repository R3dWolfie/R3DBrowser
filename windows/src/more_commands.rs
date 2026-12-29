//! Commands the Linux version has in its palette and for shortcuts, which this one only had as
//! buttons in its settings or under the lock in the address bar.
use crate::browser::Browser;
use crate::shared::Shared;
use adw::prelude::*;
use gtk::glib;
use r3dbrowser_core::filters::Lists;
use std::rc::Rc;

impl Browser {
    /// Darkens the site in front, or leaves it as it is: the other of what holds now.
    pub fn toggle_dark_site(self: &Rc<Self>) {
        if self.private {
            return self.notify("Private windows follow the setting for dark pages", None);
        }
        let Some(uri) = self.current().map(|tab| tab.uri()).filter(|uri| uri.starts_with("http")) else { return self.notify("No site to remember this for", None) };
        let dark_theme = adw::StyleManager::default().is_dark();
        let now = r3dbrowser_core::dark::wanted(&self.settings.borrow(), &uri, dark_theme, false);
        r3dbrowser_core::dark::set_site(&mut self.settings.borrow_mut(), &uri, !now, dark_theme);
        self.save_settings();
        self.apply_dark_pages();
        self.notify(if now { "Dark pages off for this site" } else { "Dark pages on for this site" }, None);
    }

    pub fn sync_now(self: &Rc<Self>) {
        let (this, shared): (Rc<Self>, Rc<Shared>) = (self.clone(), Rc::clone(self));
        glib::spawn_future_local(async move {
            match r3dbrowser_core::sync::run(&shared).await {
                Ok(()) => this.notify("Synced", None),
                Err(problem) => this.notify(&problem, None),
            }
        });
    }

    /// Fetches the filter lists anew and puts them to work.
    pub fn update_filters(self: &Rc<Self>) {
        self.engine(); // The lists are WebKit's to compile.
        let Some(blocker) = self.blocker.get().cloned() else { return self.notify("This build of WebKit cannot block ads", None) };
        let lists = Lists::of(&self.settings.borrow());
        let this = Rc::downgrade(self);
        blocker.renew(lists, move |went| {
            let Some(this) = this.upgrade() else { return };
            match went {
                Ok(()) => this.notify("Ad blocker is ready", None),
                Err(why) => this.notify(&format!("Could not update the ad blocker: {why}"), None),
            }
        });
    }

    /// Opens the window with the passwords at its offer to import from another browser.
    pub fn import(self: &Rc<Self>) {
        crate::importing::import_over(self, self.window().upcast_ref());
    }
}
