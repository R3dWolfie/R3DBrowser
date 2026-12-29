//! The settings of what one does with a page, with the words of the Linux version.
use crate::browser::Browser;
use crate::settings::Settings;
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use std::rc::Rc;

/// A switch for one setting, which holds at once.
fn switch(browser: &Rc<Browser>, title: &str, subtitle: &str, get: fn(&Settings) -> bool, set: fn(&mut Settings, bool)) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).use_markup(false).active(get(&browser.settings.borrow())).build();
    row.connect_active_notify(clone!(
        #[weak]
        browser,
        move |row| {
            set(&mut browser.settings.borrow_mut(), row.is_active());
            browser.save_settings();
        }
    ));
    row
}

fn group(page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).description(description).build();
    page.add(&group);
    group
}

/// Adds them to the page of general settings.
pub fn add(browser: &Rc<Browser>, page: &adw::PreferencesPage) {
    let pip = group(page, "Picture-in-Picture", "");
    pip.add(&switch(
        browser,
        "Pop out playing videos",
        "A video playing with sound goes on in a small window when you switch to another tab, and comes back when you return",
        |s| s.pip_auto,
        |s, on| s.pip_auto = on,
    ));
}
