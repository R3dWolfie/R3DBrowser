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

/// A number to set, which holds at once.
fn number(browser: &Rc<Browser>, title: &str, subtitle: &str, (least, most, step): (f64, f64, f64), now: f64, set: fn(&Rc<Browser>, f64)) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(least, most, step);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_value(now);
    row.connect_value_notify(clone!(
        #[weak]
        browser,
        move |row| set(&browser, row.value())
    ));
    row
}

/// Adds them to the page of general settings.
pub fn add(browser: &Rc<Browser>, page: &adw::PreferencesPage) {
    let sizes = r3dbrowser_core::reader::SIZES;
    let reader = group(page, "Reader View", "");
    let now = browser.settings.borrow().reader_text_size.clamp(sizes.0, sizes.1);
    reader.add(&number(browser, "Reader view text size", "In percent. The A− and A+ buttons of reader view change it too", (sizes.0.into(), sizes.1.into(), 10.0), now.into(), |browser, size| {
        browser.set_reader_text_size(size as u32)
    }));
    let pip = group(page, "Picture-in-Picture", "");
    pip.add(&switch(
        browser,
        "Pop out playing videos",
        "A video playing with sound goes on in a small window when you switch to another tab, and comes back when you return",
        |s| s.pip_auto,
        |s, on| s.pip_auto = on,
    ));

    let group = group(
        page,
        "Mouse Gestures",
        "Hold the right mouse button over a page and draw a shape. A right click without moving opens the menu as ever.",
    );
    let gestures = adw::ExpanderRow::builder().title("Mouse gestures").show_enable_switch(true).expanded(true).build();
    gestures.set_enable_expansion(browser.settings.borrow().mouse_gestures);
    gestures.connect_enable_expansion_notify(clone!(
        #[weak]
        browser,
        move |row| {
            browser.settings.borrow_mut().mouse_gestures = row.enables_expansion();
            browser.save_settings();
        }
    ));
    for (shape, gesture) in r3dbrowser_core::gestures::GESTURES {
        let row = adw::ActionRow::builder().title(gesture.label()).build();
        if gesture.action().is_none() {
            row.set_subtitle("Start on a link");
        }
        row.add_suffix(&gtk::Label::builder().label(r3dbrowser_core::gestures::arrows(shape)).css_classes(["keycap"]).build());
        gestures.add_row(&row);
    }
    group.add(&gestures);
}
