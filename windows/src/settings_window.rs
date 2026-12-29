//! The settings, in a window of their own: the sidebar, search and rows of the Linux version
//! (`widgets/src/prefs.rs`), with this version's pages in `settings_pages.rs`. What is chosen
//! holds at once and in every window: through `Shared::change`, or through one of the browser
//! window's actions where a setting's effect lives in one.
use crate::browser::Browser;
use crate::settings_pages;
use crate::shared::Shared;
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_widgets::prefs::Frame;
use std::cell::RefCell;
use std::rc::Rc;

/// What the pages of the open settings window share.
pub struct Prefs {
    pub shared: Rc<Shared>,
    pub window: adw::Window,
    pub frame: Rc<Frame>,
}

/// The pages, in the order of the sidebar: name, title and icon. As on Linux.
pub const PAGES: &[(&str, &str, &str)] = &[
    ("general", "General", "preferences-system-symbolic"),
    ("appearance", "Appearance", "applications-graphics-symbolic"),
    ("shortcuts", "Shortcuts", "input-keyboard-symbolic"),
    ("privacy", "Privacy & Ads", "security-high-symbolic"),
    ("passwords", "Passwords & Autofill", "dialog-password-symbolic"),
    ("sync", "Sync", "emblem-synchronizing-symbolic"),
    ("extensions", "Extensions", "application-x-addon-symbolic"),
    ("apps", "Apps", "view-grid-symbolic"),
    ("agents", "AI Agents", "system-run-symbolic"),
    ("about", "About & Updates", "help-about-symbolic"),
];

thread_local! {
    /// The one settings window, while it is open.
    static OPEN: RefCell<Option<Rc<Prefs>>> = RefCell::default();
}

/// Says something in the settings, if they are open. Returns whether they are.
pub fn toast(text: &str) -> bool {
    let open = OPEN.with_borrow(|open| open.clone()).filter(|prefs| prefs.window.is_mapped());
    if let Some(prefs) = &open {
        prefs.frame.toast(text);
    }
    open.is_some()
}

#[cfg(test)]
pub fn current() -> Option<Rc<Prefs>> {
    OPEN.with_borrow(|open| open.clone())
}

impl Prefs {
    /// A window of the browser: the one used last that is not private, or else any.
    pub fn browser(&self) -> Option<Rc<Browser>> {
        self.shared.front().or_else(|| self.shared.windows.borrow().last().cloned())
    }
}

/// A switch for one of the browser window's actions that are on or off.
pub fn switch(group: &adw::PreferencesGroup, title: &str, subtitle: &str, action: &str) {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
    row.set_action_name(Some(&format!("win.{action}")));
    group.add(&row);
}

/// A list to choose from. `chosen` gets the place of what was picked.
pub fn choice(group: &adw::PreferencesGroup, title: &str, subtitle: &str, names: &[&str], now: usize, chosen: impl Fn(usize) + 'static) {
    group.add(&r3dbrowser_widgets::prefs::choice(title, subtitle, names, now, chosen));
}

pub fn button(group: &adw::PreferencesGroup, title: &str, subtitle: &str, label: &str, act: impl Fn(&adw::ActionRow) + 'static) {
    let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
    let button = gtk::Button::builder().label(label).valign(gtk::Align::Center).build();
    button.connect_clicked(clone!(
        #[weak]
        row,
        move |_| act(&row)
    ));
    row.add_suffix(&button);
    group.add(&row);
}

fn build(browser: &Rc<Browser>) -> Rc<Prefs> {
    let frame = Frame::new();
    let shared: &Rc<Shared> = browser;
    let prefs = Rc::new(Prefs { shared: shared.clone(), window: frame.window.clone(), frame });
    // The switches that are actions of a browser window find them here.
    prefs.window.insert_action_group("win", Some(browser.window()));
    let pages = [
        settings_pages::general(&prefs),
        settings_pages::appearance(&prefs),
        r3dbrowser_widgets::shortcuts::page(&prefs.shared, &prefs.window),
        settings_pages::privacy(&prefs),
        settings_pages::passwords(&prefs),
        r3dbrowser_widgets::sync::page::<Shared>(&prefs.shared, &prefs.window),
        r3dbrowser_widgets::extensions::page::<Shared>(&prefs.shared),
        settings_pages::apps(&prefs),
        settings_pages::agents(&prefs),
        settings_pages::about(&prefs),
    ];
    for ((name, title, icon), page) in PAGES.iter().zip(&pages) {
        prefs.frame.add(name, title, icon, page);
    }
    prefs.window.connect_close_request(|_| {
        OPEN.with(|open| open.take());
        glib::Propagation::Proceed
    });
    prefs
}

/// Opens them at one of their pages, by its name in `PAGES`.
pub fn open(browser: &Rc<Browser>, page_name: &str) {
    let open = OPEN.with_borrow(|open| open.clone());
    let prefs = open.unwrap_or_else(|| {
        let prefs = build(browser);
        OPEN.with(|open| open.replace(Some(prefs.clone())));
        prefs
    });
    // The window they were opened from before may have closed since.
    prefs.window.insert_action_group("win", Some(browser.window()));
    prefs.window.set_transient_for(Some(browser.window()));
    prefs.frame.show_page(page_name);
    prefs.window.present();
}

/// Opens them and searches them for what was typed elsewhere, as in the command palette.
pub fn find(browser: &Rc<Browser>, text: &str) {
    open(browser, "general");
    if let Some(prefs) = OPEN.with_borrow(|open| open.clone()) {
        prefs.frame.search(text);
    }
}
