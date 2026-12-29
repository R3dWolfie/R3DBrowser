//! The settings, in a window of their own. The switches are the browser window's actions, so what
//! is chosen here holds at once and in every window.
use crate::browser::Browser;
use crate::shared::Shared;
use crate::settings::ACCENTS;
use crate::{default_browser, password_window};
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use gtk::gio;
use std::cell::RefCell;
use std::rc::Rc;

/// After how many minutes a background tab sleeps; 0 for never.
const SLEEP: [(&str, u32); 6] = [("After 1 minute", 1), ("After 5 minutes", 5), ("After 15 minutes", 15), ("After 30 minutes", 30), ("After 1 hour", 60), ("Never", 0)];

thread_local! {
    static OPEN: RefCell<glib::WeakRef<adw::Window>> = RefCell::default();
    static PAGES: RefCell<glib::WeakRef<adw::ViewStack>> = RefCell::default();
    static TOASTS: RefCell<glib::WeakRef<adw::ToastOverlay>> = RefCell::default();
}

/// Says something in the settings, if they are open. Returns whether they are.
pub fn toast(text: &str) -> bool {
    let toasts = TOASTS.with_borrow(|toasts| toasts.upgrade()).filter(|toasts| toasts.is_mapped());
    if let Some(toasts) = &toasts {
        toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }
    toasts.is_some()
}

fn group(title: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder().title(title).build()
}

/// A switch for one of the browser window's actions that are on or off.
fn switch(group: &adw::PreferencesGroup, title: &str, subtitle: &str, action: &str) {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
    row.set_action_name(Some(&format!("win.{action}")));
    group.add(&row);
}

/// A list to choose from. `chosen` gets the place of what was picked.
fn choice(group: &adw::PreferencesGroup, title: &str, subtitle: &str, names: &[&str], now: usize, chosen: impl Fn(usize) + 'static) {
    let row = adw::ComboRow::builder().title(title).subtitle(subtitle).use_markup(false).model(&gtk::StringList::new(names)).selected(now as u32).build();
    row.connect_selected_notify(move |row| chosen(row.selected() as usize));
    group.add(&row);
}

fn button(group: &adw::PreferencesGroup, title: &str, subtitle: &str, label: &str, act: impl Fn(&adw::ActionRow) + 'static) {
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

/// Opens them at one of their pages: "general", "sync" or "extensions".
pub fn open(browser: &Rc<Browser>, page_name: &str) {
    if let Some(open) = OPEN.with_borrow(|open| open.upgrade()) {
        if let Some(pages) = PAGES.with_borrow(|pages| pages.upgrade()) {
            pages.set_visible_child_name(page_name);
        }
        return open.present();
    }
    let window = adw::Window::builder().transient_for(browser.window()).title("Settings").default_width(640).default_height(720).build();
    window.insert_action_group("win", Some(browser.window()));
    let page = adw::PreferencesPage::new();
    let settings = browser.settings.borrow().clone();
    // One of the window's actions that hold a text.
    let choose = |action: &'static str, values: Vec<String>| {
        let browser = Rc::downgrade(browser);
        move |at: usize| {
            if let (Some(browser), Some(value)) = (browser.upgrade(), values.get(at)) {
                let _ = WidgetExt::activate_action(browser.window(), &format!("win.{action}"), Some(&value.to_variant()));
            }
        }
    };

    let general = group("General");
    if default_browser::can_be() {
        let says = if default_browser::is() { "Links from other programs open here" } else { "Windows asks you to confirm this" };
        button(&general, "Default browser", says, "Choose…", |_| default_browser::choose());
    }
    let engines = settings.engines(); // Those that extensions brought along too.
    let names: Vec<&str> = engines.iter().map(|engine| engine.0.as_str()).collect();
    let now = engines.iter().position(|engine| engine.1 == settings.search).unwrap_or(0);
    choice(&general, "Search engine", "For what you type in the address bar", &names, now, choose("search", engines.iter().map(|engine| engine.1.clone()).collect()));
    let folder = browser.download_dir().display().to_string();
    button(&general, "Downloads", &folder, "Change…", clone!(
        #[weak]
        browser,
        #[weak]
        window,
        move |row| {
            let row = row.clone();
            let dialog = gtk::FileDialog::builder().title("Folder for Downloads").initial_folder(&gio::File::for_path(browser.download_dir())).build();
            dialog.select_folder(Some(&window), gio::Cancellable::NONE, move |chosen| {
                if let Some(folder) = chosen.ok().and_then(|folder| folder.path()) {
                    row.set_subtitle(&folder.display().to_string());
                    browser.settings.borrow_mut().download_dir = folder.to_string_lossy().into();
                    browser.save_settings();
                }
            });
        }
    ));
    switch(&general, "Check spelling", "Of what you type, in the languages Windows is set to", "spell-check");
    crate::archive::setting(browser, &general);
    page.add(&general);

    let looks = group("Appearance");
    let schemes = ["Dark", "Light", "System"];
    let now = schemes.iter().position(|scheme| *scheme == format!("{:?}", settings.scheme)).unwrap_or(0);
    choice(&looks, "Theme", "", &schemes, now, choose("scheme", schemes.map(String::from).to_vec()));
    switch(&looks, "Vertical tabs", "Tabs in a list at the side instead of a strip on top", "vertical-tabs");
    let accents: Vec<&str> = ACCENTS.iter().map(|accent| accent.0).collect();
    let now = ACCENTS.iter().position(|accent| accent.1 == settings.accent_hue).unwrap_or(0);
    choice(&looks, "Accent colour", "", &accents, now, choose("accent", ACCENTS.iter().map(|accent| accent.1.to_string()).collect()));
    let dark = r3dbrowser_core::dark::CHOICES;
    let now = dark.iter().position(|choice| choice.1 == settings.dark_pages).unwrap_or(0);
    let names: Vec<&str> = dark.iter().map(|choice| choice.0).collect();
    choice(&looks, "Dark pages", "Shows light sites dark. The lock in the address bar has a switch for one site", &names, now, choose("dark-pages", dark.iter().map(|choice| format!("{:?}", choice.1)).collect()));
    page.add(&looks);

    let privacy = group("Privacy");
    switch(&privacy, "Block ads and trackers", "The lock in the address bar allows them on one site", "block-ads");
    switch(&privacy, "Reject cookie pop-ups", "Nothing is ever accepted for you", "reject-cookies");
    switch(&privacy, "Fingerprinting protection", "Sites cannot tell this computer from others by how it draws and sounds", "fingerprinting");
    switch(&privacy, "HTTPS only", "Addresses that start with http:// are loaded encrypted", "https-only");
    let rules = [("Allow all", "Allow"), ("Block sound", "BlockAudio"), ("Block all", "BlockAll")];
    let now = rules.iter().position(|rule| rule.1 == format!("{:?}", settings.autoplay)).unwrap_or(1);
    choice(&privacy, "Autoplay", "What a page may start playing before you click", &rules.map(|rule| rule.0), now, choose("autoplay", rules.map(|rule| rule.1.to_string()).to_vec()));
    button(&privacy, "Passwords", "What is saved, and importing from another browser", "Open", clone!(
        #[weak]
        browser,
        move |_| password_window::open(&browser)
    ));
    button(&privacy, "History", "The pages you visited and what you searched for", "Clear…", clone!(
        #[weak]
        browser,
        move |_| r3dbrowser_widgets::history_view::clear(&browser, || {})
    ));
    page.add(&privacy);
    if !browser.private {
        page.add(&crate::containers::settings_group(browser, &window));
        page.add(&crate::apps::settings_group(browser, &window));
    }

    let memory = group("Memory");
    let now = SLEEP.iter().position(|time| time.1 == settings.sleep_minutes).unwrap_or(0);
    choice(&memory, "Background tabs sleep", "They give their memory back, and come back where they were", &SLEEP.map(|time| time.0), now, clone!(
        #[weak]
        browser,
        move |at| {
            browser.settings.borrow_mut().sleep_minutes = SLEEP[at].1;
            browser.save_settings();
        }
    ));
    page.add(&memory);
    crate::page_settings::add(browser, &page);

    let updates = group("Updates and Crashes");
    switch(&updates, "Update automatically", "A new version is installed when you close the browser", "auto-update");
    let reports = adw::SwitchRow::builder().title("Send crash reports").subtitle("Without asking each time. They hold no pages, history or anything typed").active(settings.send_crash_reports).build();
    reports.connect_active_notify(clone!(
        #[weak]
        browser,
        move |row| {
            browser.settings.borrow_mut().send_crash_reports = row.is_active();
            browser.save_settings();
        }
    ));
    updates.add(&reports);
    page.add(&updates);

    let pages = adw::ViewStack::new();
    pages.add_titled_with_icon(&page, Some("general"), "General", "preferences-system-symbolic");
    let sync = r3dbrowser_widgets::sync::page::<Shared>(browser, &window);
    pages.add_titled_with_icon(&sync, Some("sync"), "Sync", "view-refresh-symbolic");
    pages.add_titled_with_icon(&r3dbrowser_widgets::extensions::page::<Shared>(browser), Some("extensions"), "Extensions", "application-x-addon-symbolic");
    pages.set_visible_child_name(page_name);
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&pages));
    let toolbar = adw::ToolbarView::builder().content(&toasts).build();
    let switcher = adw::ViewSwitcher::builder().stack(&pages).policy(adw::ViewSwitcherPolicy::Wide).build();
    toolbar.add_top_bar(&adw::HeaderBar::builder().title_widget(&switcher).build());
    window.set_content(Some(&toolbar));
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(clone!(
        #[weak]
        window,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            // One of sync's dialogs has it to itself: the recovery key is shown in one.
            if key == gtk::gdk::Key::Escape && window.visible_dialog().is_none() {
                window.close();
            }
            glib::Propagation::Proceed
        }
    ));
    window.add_controller(keys);
    OPEN.with_borrow(|open| open.set(Some(&window)));
    PAGES.with_borrow(|open| open.set(Some(&pages)));
    TOASTS.with_borrow(|open| open.set(Some(&toasts)));
    window.present();
}
