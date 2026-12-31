//! The settings window: a sidebar of pages, a search field, and the pages that are not big enough
//! for a file of their own. Every control changes the setting at once, through `App::change`.
use crate::app::App;
use crate::browser::Browser;
use crate::settings::Settings;
pub use r3dbrowser_core::address::host_of;
pub use r3dbrowser_widgets::prefs::{Removable, choice, keep, switch};
use r3dbrowser_widgets::prefs::Frame;
use r3dbrowser_widgets::prefs_groups as groups;
use r3dbrowser_widgets::themes;
use crate::{default_browser, password_manager, privacy, shortcuts};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use webkit6::prelude::*;

/// What the pages of the open settings window share.
pub struct Prefs {
    pub app: Rc<App>,
    pub window: adw::Window,
    /// The window itself, its sidebar and its search, which are `widgets/src/prefs.rs`.
    frame: Rc<Frame>,
    toasts: adw::ToastOverlay,
    #[cfg(test)]
    stack: gtk::Stack,
    #[cfg(test)]
    sidebar: gtk::ListBox,
}

/// The pages, in the order of the sidebar: name, title and icon.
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

/// Shows the settings window at a page, by its name in `PAGES`.
pub fn open(browser: &Rc<Browser>, page: &str) -> Rc<Prefs> {
    let open = OPEN.with(|open| open.borrow().clone());
    let prefs = open.unwrap_or_else(|| {
        let prefs = build(&browser.app);
        OPEN.with(|open| open.replace(Some(prefs.clone())));
        prefs
    });
    prefs.show_page(page);
    prefs.window.set_transient_for(Some(&browser.window));
    prefs.window.present();
    prefs
}

#[cfg(test)]
pub fn current() -> Option<Rc<Prefs>> {
    OPEN.with(|open| open.borrow().clone())
}

/// Where messages show in the settings window, while that is the window in use.
pub fn toasts() -> Option<adw::ToastOverlay> {
    OPEN.with(|open| open.borrow().as_ref().filter(|prefs| prefs.window.is_active()).map(|prefs| prefs.toasts.clone()))
}

impl Prefs {
    /// A group on a page. The search field finds groups by their titles and their rows.
    pub fn group(&self, page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
        r3dbrowser_widgets::prefs::group(page, title, description)
    }

    pub fn toast(&self, text: &str) {
        self.frame.toast(text);
    }

    /// A message with a button, as for "Undo".
    pub fn toast_with(&self, text: &str, button: &str, clicked: impl Fn() + 'static) {
        self.frame.toast_with(text, button, clicked);
    }

    /// Searches the settings for these words, as typing them into the search field does.
    pub fn find(&self, text: &str) {
        self.frame.search.set_text(text);
        self.frame.search(text);
    }

    /// The name of the page shown.
    #[cfg(test)]
    pub fn page(&self) -> Option<String> {
        self.stack.visible_child_name().map(Into::into)
    }

    pub fn show_page(&self, name: &str) {
        self.frame.show_page(name);
    }

    #[cfg(test)]
    pub fn search(&self, text: &str) {
        self.frame.search(text);
    }
}

fn build(app: &Rc<App>) -> Rc<Prefs> {
    let frame = Frame::new();
    let prefs = Rc::new(Prefs {
        app: app.clone(),
        window: frame.window.clone(),
        toasts: frame.toasts.clone(),
        #[cfg(test)]
        stack: frame.stack.clone(),
        #[cfg(test)]
        sidebar: frame.sidebar.clone(),
        frame,
    });
    let pages = [
        general(&prefs),
        appearance(&prefs),
        shortcuts::page(&prefs),
        privacy::page(&prefs),
        password_manager::page(&prefs),
        r3dbrowser_widgets::sync::page(&prefs.app, &prefs.window),
        r3dbrowser_widgets::extensions::page(&prefs.app),
        crate::apps_page::page(&prefs),
        agents(&prefs),
        about(&prefs),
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

// ---- Rows ----

impl r3dbrowser_widgets::prefs::Host for App {
    fn settings(&self) -> std::cell::Ref<'_, Settings> {
        self.settings.borrow()
    }

    fn change(self: &Rc<Self>, edit: &dyn Fn(&mut Settings)) {
        App::change(self, |settings| edit(settings));
    }

    fn current_address(self: &Rc<Self>) -> Option<String> {
        Some(self.front().current_view()?.uri()?.to_string()).filter(|uri| uri.starts_with("http"))
    }

    fn download_folder(&self) -> PathBuf {
        download_folder(&self.settings.borrow())
    }

    fn theme_pictures(&self) -> PathBuf {
        self.data_dir.join("themes")
    }

    fn default_zoom_changed(&self, old: f64, new: f64) {
        for window in self.windows.borrow().iter() {
            window.default_zoom_changed(old, new);
        }
    }
}

// ---- General ----

fn general(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let (app, frame) = (&prefs.app, &prefs.frame);
    let page = adw::PreferencesPage::new();
    let settings = app.settings.borrow().clone();

    let group = prefs.group(&page, "Default Browser", "");
    group.add(&default_browser_row(prefs));
    groups::startup(app, &page);
    groups::homepage(app, frame, &page);
    groups::search(app, frame, &page);
    groups::downloads(app, frame, &page);
    crate::browser::translation_settings(prefs, &page);
    groups::zoom(app, &page);

    let group = groups::sleeping_tabs(app, &page);
    let mut days = crate::tidy::ARCHIVE_DAYS.to_vec();
    if !days.contains(&settings.archive_days) {
        days.push(settings.archive_days);
        days.sort();
    }
    let labels: Vec<String> = days
        .iter()
        .map(|d| match *d {
            0 => "Never".into(),
            1 => "1 day".into(),
            d => format!("{d} days"),
        })
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let at = days.iter().position(|d| *d == settings.archive_days).unwrap_or(0);
    let about = "They are closed and listed under Archived Tabs. Pinned tabs, tabs playing sound and sites that never sleep stay";
    group.add(&choice("Archive tabs not used for", about, &labels, at, {
        let app = app.clone();
        move |at| app.change(|s| s.archive_days = days[at])
    }));


    groups::never_sleep(app, frame, &page);
    groups::picture_in_picture(app, &page);
    let gestures = groups::mouse_gestures(app, &page);
    for (shape, gesture) in crate::gestures::GESTURES {
        let row = adw::ActionRow::builder().title(gesture.label()).build();
        if gesture.action().is_none() {
            row.set_subtitle("Start on a link");
        }
        row.add_suffix(&gtk::Label::builder().label(crate::gestures::arrows(shape)).css_classes(["keycap"]).build());
        gestures.add_row(&row);
    }
    page
}

fn default_browser_row(prefs: &Rc<Prefs>) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title("Checking…").build();
    let button = gtk::Button::builder().label("Make Default").valign(gtk::Align::Center).css_classes(["suggested-action"]).visible(false).build();
    let done = gtk::Image::builder().icon_name("object-select-symbolic").css_classes(["accent"]).visible(false).build();
    row.add_suffix(&done);
    row.add_suffix(&button);
    let show = clone!(
        #[weak]
        row,
        #[weak]
        button,
        #[weak]
        done,
        move |is_default: bool| {
            row.set_title(if is_default { "R3DBrowser is your default browser" } else { "R3DBrowser is not your default browser" });
            row.set_subtitle(if is_default { "Links in other programs open here" } else { "Links in other programs open somewhere else" });
            button.set_visible(!is_default);
            button.set_sensitive(true);
            done.set_visible(is_default);
        }
    );
    glib::spawn_future_local({
        let show = show.clone();
        async move { show(gio::spawn_blocking(default_browser::is_default).await.unwrap_or(false)) }
    });
    button.connect_clicked(clone!(
        #[weak]
        prefs,
        move |button| {
            button.set_sensitive(false);
            let show = show.clone();
            glib::spawn_future_local(async move {
                let (data, system) = (glib::user_data_dir(), glib::system_data_dirs());
                let made = gio::spawn_blocking(move || default_browser::make_default(&data, &system, include_bytes!("../data/logo.png")));
                match made.await.unwrap_or_else(|_| Err("it stopped unexpectedly".into())) {
                    Ok(()) => {
                        show(true);
                        prefs.toast("R3DBrowser is now your default browser");
                    }
                    Err(why) => {
                        show(false);
                        prefs.toast(&format!("Could not make R3DBrowser the default browser: {why}"));
                    }
                }
            });
        }
    ));
    row
}

/// Where downloads go unless the user is asked.
pub fn download_folder(settings: &Settings) -> PathBuf {
    if settings.download_dir.is_empty() {
        glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(glib::home_dir)
    } else {
        PathBuf::from(&settings.download_dir)
    }
}

/// Gives a download its place: in the downloads folder, or wherever the user says when asked.
pub fn decide_destination(browser: &Rc<Browser>, download: &webkit6::Download, suggested: &str) {
    let settings = browser.app.settings.borrow();
    let folder = download_folder(&settings);
    if !settings.ask_where_to_save {
        let _ = std::fs::create_dir_all(&folder);
        download.set_destination(&crate::browser::free_path(&folder, suggested).to_string_lossy());
        return;
    }
    let name = crate::browser::safe_name(suggested);
    let dialog = gtk::FileDialog::builder().title("Save File").initial_folder(&gio::File::for_path(folder)).initial_name(name).build();
    let (download, window) = (download.clone(), browser.window.clone());
    glib::spawn_future_local(async move {
        match dialog.save_future(Some(&window)).await.ok().and_then(|file| file.path()) {
            Some(path) => {
                download.set_allow_overwrite(true); // The dialog has asked already.
                download.set_destination(&path.to_string_lossy());
            }
            None => download.cancel(),
        }
    });
}

// ---- Appearance ----

fn appearance(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();
    groups::theme(app, &page);
    themes::groups(app, &prefs.frame, &page);
    groups::dark_pages(app, &page);

    let group = prefs.group(&page, "Layout", "");
    group.add(&switch(app, "Vertical tabs", "Tabs in a list at the side instead of a strip on top", |s| s.vertical_tabs, |s, on| s.vertical_tabs = on));
    group.add(&switch(app, "Compact toolbar", "Smaller buttons and less space around them", |s| s.compact, |s, on| s.compact = on));
    groups::text_on_pages(app, &page, Some(crate::browser::READER_SIZES));
    page
}

// ---- Agents and About ----

fn agents(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let program = std::env::current_exe().unwrap_or_default();
    // The page is the same in the Windows version.
    groups::agents(&prefs.app, &prefs.frame, &page, &gtk::glib::shell_quote(&program).to_string_lossy());
    page
}

fn about(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();
    let group = prefs.group(&page, "", "");
    let top = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(12).margin_bottom(6).build();
    top.append(&gtk::Image::builder().paintable(&app.logo).pixel_size(112).build());
    top.append(&gtk::Label::builder().label("R3DBrowser").css_classes(["title-1"]).margin_top(8).build());
    let version = gtk::Label::builder().label(concat!("Version ", env!("CARGO_PKG_VERSION"))).selectable(true).css_classes(["dim-label"]).build();
    top.append(&version);
    top.append(&gtk::Label::builder().label("A fast, light web browser. WebKit inside, never Chromium.").wrap(true).ellipsize(pango::EllipsizeMode::None).build());
    group.add(&top);

    // A copy from a package has nothing to switch: it never checks by itself.
    let packaged = crate::update::packaged();
    let group = prefs.group(&page, "Updates", if packaged { "Your package manager updates this copy of R3DBrowser" } else { "" });
    if !packaged {
        group.add(&switch(app, "Update automatically", "New versions are fetched in the background and used at the next start", |s| s.auto_update, |s, on| s.auto_update = on));
    }
    let check = adw::ActionRow::builder().title("Check for updates now").activatable(true).build();
    check.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    check.connect_activated(clone!(
        #[weak]
        app,
        move |_| {
            let _ = WidgetExt::activate_action(&app.front().window, "win.check-for-updates", None);
        }
    ));
    group.add(&check);
    groups::crash_reports(app, &page);
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Scheme;
    use r3dbrowser_widgets::prefs::walk;
    use std::time::Duration;

    const PAGE: &str = r#"<!doctype html><title>Shop</title><div id="sponsor">ad</div><p>Text</p>"#;

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..300 {
            if done() {
                return;
            }
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    /// The row with this title on a page of the settings window.
    fn row<T: IsA<gtk::Widget>>(prefs: &Prefs, page: &str, title: &str) -> T {
        let mut found = None;
        walk(&prefs.stack.child_by_name(page).unwrap(), &mut |widget| {
            if widget.downcast_ref::<adw::PreferencesRow>().is_some_and(|row| row.title() == title) {
                found = widget.clone().downcast::<T>().ok();
            }
            true
        });
        found.unwrap_or_else(|| panic!("no row called {title} on the {page} page"))
    }

    fn shown_pages(prefs: &Prefs) -> Vec<String> {
        let mut names = Vec::new();
        let mut row = prefs.sidebar.first_child();
        while let Some(entry) = row {
            if entry.is_visible() {
                names.push(entry.widget_name().to_string());
            }
            row = entry.next_sibling();
        }
        names
    }

    /// Drives the real window: `scripts/headless.sh 180 cargo test settings_take -- --ignored`.
    #[gtk::test]
    #[ignore]
    fn settings_take_effect_and_passwords_round_trip() {
        use crate::blocker::{Blocker, LISTS};
        use crate::passwords::{self, Entry};
        use crate::shortcuts::{self, Accel};
        let env = |name: &str| std::env::var(name).unwrap_or_default();
        assert_eq!(env("SECRET_BACKEND"), "file", "refusing to touch a real keyring");
        assert!(env("XDG_CONFIG_HOME").contains("r3dbrowser-test"), "refusing to touch the real desktop settings");
        let data = tempfile::tempdir().unwrap();
        // Programs started from here, such as xdg-settings, must not find the real home either.
        unsafe { std::env::set_var("HOME", data.path().join("home")) };
        adw::init().unwrap();
        // Its own name: the other window test registers a nameless application in this process.
        let gtk_app = adw::Application::builder().application_id("com.r3dwolfie.r3dbrowser.SettingsTest").flags(gio::ApplicationFlags::NON_UNIQUE).build();
        gtk_app.register(gio::Cancellable::NONE).unwrap();

        let server = soup::Server::builder().build();
        server.add_handler(None, |_, message, path, _| {
            let (kind, body) = match path {
                "/file" => {
                    message.response_headers().unwrap().append("Content-Disposition", "attachment; filename=\"report.txt\"");
                    ("text/plain", "the report")
                }
                "/list.txt" => ("text/plain", "###sponsor\n"),
                "/bad.txt" => return message.set_status(404, None),
                _ => ("text/html", PAGE),
            };
            message.set_status(200, None);
            message.set_response(Some(kind), soup::MemoryUse::Copy, body.as_bytes());
        });
        server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
        let base = format!("http://127.0.0.1:{}", server.uris()[0].port());

        glib::MainContext::default().block_on(async {
            let dir = data.path().to_path_buf();
            // No built-in lists, so that nothing is fetched from the internet.
            let off: Vec<&str> = LISTS.iter().map(|l| l.2).collect();
            std::fs::write(dir.join("settings.json"), serde_json::json!({ "disabled_lists": off }).to_string()).unwrap();
            Blocker::new(dir.join("filters")).install(vec!["/no-such-ad/*$image\n".into()]).await.unwrap();
            let app = App::new(&gtk_app, &dir);
            let browser = app.front();
            browser.window.present();
            until("the browser to be ready", || app.ready.get()).await;
            let on_disk = || Settings::load(&dir.join("settings.json"));
            let js = async |script: &str| {
                let view = app.front().current_view().unwrap();
                view.evaluate_javascript_future(script, None, None).await.unwrap().to_str().to_string()
            };

            // The window, its pages and its search.
            app.store.set_unblocked("ads.test", true).unwrap();
            let prefs = open(&browser, "passwords");
            assert_eq!(prefs.stack.visible_child_name().as_deref(), Some("passwords"));
            assert!(Rc::ptr_eq(&open(&browser, "general"), &prefs), "a second settings window opened");
            let all = ["general", "appearance", "shortcuts", "privacy", "passwords", "sync", "extensions", "apps", "agents", "about"];

            // Turning agents off also takes back their access to history.
            app.change(|s| s.agent_search = true);
            let allow = row::<adw::SwitchRow>(&prefs, "agents", "Allow agents");
            allow.set_active(true);
            assert!(app.settings.borrow().agent_control);
            allow.set_active(false);
            assert!(!app.settings.borrow().agent_control && !app.settings.borrow().agent_search);
            assert_eq!(shown_pages(&prefs), all);
            for page in all {
                prefs.show_page(page);
                assert_eq!(prefs.stack.visible_child_name().as_deref(), Some(page));
            }
            prefs.search("cookies follow");
            assert_eq!(shown_pages(&prefs), ["privacy"]);
            assert_eq!(prefs.stack.visible_child_name().as_deref(), Some("privacy"));
            assert!(!row::<adw::SwitchRow>(&prefs, "privacy", "Block ads and trackers").is_mapped());
            assert!(row::<adw::SwitchRow>(&prefs, "privacy", "Block cookies that follow you").is_mapped());
            prefs.search("reject cookie");
            assert_eq!(shown_pages(&prefs), ["privacy"]);
            assert!(row::<adw::SwitchRow>(&prefs, "privacy", "Reject cookie pop-ups").is_mapped());
            assert!(!row::<adw::SwitchRow>(&prefs, "privacy", "Block ads and trackers").is_mapped());
            prefs.search("zoom");
            assert_eq!(shown_pages(&prefs), ["general", "shortcuts"]);
            prefs.search("no such setting");
            assert_eq!(prefs.stack.visible_child_name().as_deref(), Some("nothing"));
            prefs.search("");
            assert_eq!(shown_pages(&prefs), all);

            // Switches and numbers act at once, in every window, and are saved.
            let second = app.open_window(false);
            let compact = row::<adw::SwitchRow>(&prefs, "appearance", "Compact toolbar");
            compact.set_active(true);
            assert!(browser.window.has_css_class("compact") && second.window.has_css_class("compact"));
            assert!(on_disk().compact);
            assert!(app.open_window(true).window.has_css_class("compact"), "a new window ignores the settings");
            compact.set_active(false);
            assert!(!second.window.has_css_class("compact") && !on_disk().compact);
            second.window.close();

            row::<adw::SpinRow>(&prefs, "appearance", "Font size").set_value(21.0);
            row::<adw::SpinRow>(&prefs, "appearance", "Smallest font size").set_value(12.0);
            assert_eq!((app.web_settings.default_font_size(), app.web_settings.minimum_font_size()), (21, 12));
            app.change(|s| s.scheme = Scheme::Light);
            assert!(!adw::StyleManager::default().is_dark());
            app.change(|s| s.scheme = Scheme::Dark);
            assert!(adw::StyleManager::default().is_dark());

            let cookies = browser.session.cookie_manager().unwrap();
            assert_eq!(cookies.accept_policy_future().await.unwrap(), webkit6::CookieAcceptPolicy::NoThirdParty);
            row::<adw::SwitchRow>(&prefs, "privacy", "Block cookies that follow you").set_active(false);
            assert_eq!(cookies.accept_policy_future().await.unwrap(), webkit6::CookieAcceptPolicy::Always);

            // Shortcuts reach GTK, and a moved one leaves its old action.
            app.change(|s| shortcuts::assign(s, "pin-tab", None, &Accel::parse("<Ctrl>t").unwrap()));
            assert_eq!(gtk_app.accels_for_action("win.pin-tab"), ["<Control>t"]);
            assert!(gtk_app.accels_for_action("win.new-tab").is_empty());
            assert_eq!(gtk_app.accels_for_action("win.settings"), ["<Control>comma"]);
            app.change(|s| s.keys.clear());
            assert_eq!(gtk_app.accels_for_action("win.new-tab"), ["<Control>t"]);

            // The homepage, typed without "https://", and new tabs that open it.
            let home = row::<adw::EntryRow>(&prefs, "general", "Homepage address");
            home.set_text("two words");
            home.emit_by_name::<()>("apply", &[]);
            assert_eq!(app.settings.borrow().homepage, "");
            home.set_text(&format!("{base}/home"));
            home.emit_by_name::<()>("apply", &[]);
            assert_eq!(on_disk().homepage, format!("{base}/home"));
            row::<adw::SwitchRow>(&prefs, "general", "Open the homepage in new tabs").set_active(true);
            browser.new_tab();
            until("the homepage in the new tab", || browser.current_view().is_some_and(|v| !v.is_loading() && v.uri().is_some_and(|u| u.ends_with("/home")))).await;

            // The default zoom reaches open pages.
            row::<adw::ComboRow>(&prefs, "general", "Default zoom").set_selected(8); // 150%
            assert_eq!(app.settings.borrow().zoom, 1.5);
            assert_eq!(browser.current_view().unwrap().zoom_level(), 1.5);

            // A site on the list stays awake when everything else would sleep.
            let never = row::<adw::EntryRow>(&prefs, "general", "Add a site, such as mail.example.com");
            never.set_text(&format!("{base}/inbox"));
            never.emit_by_name::<()>("apply", &[]);
            assert!(app.settings.borrow().never_sleep.contains("127.0.0.1"));
            // Lists can be emptied again with the button on each row.
            let remove = |page: &str, title: &str| {
                let mut button = None;
                walk(row::<adw::ActionRow>(&prefs, page, title).upcast_ref(), &mut |widget| {
                    button = button.take().or(widget.clone().downcast::<gtk::Button>().ok());
                    true
                });
                button.expect("a row without a remove button").emit_clicked();
            };
            remove("general", "127.0.0.1");
            assert!(app.settings.borrow().never_sleep.is_empty());
            row::<adw::ActionRow>(&prefs, "general", "No sites yet");
            remove("privacy", "ads.test");
            assert!(!app.store.is_unblocked("ads.test"));
            never.set_text("127.0.0.1");
            never.emit_by_name::<()>("apply", &[]);
            row::<adw::SwitchRow>(&prefs, "general", "Open the homepage in new tabs").set_active(false);
            browser.new_tab();
            let loaded = browser.loaded_tabs();
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert_eq!(browser.loaded_tabs(), loaded, "a tab of a site that never sleeps was unloaded");
            app.change(|s| s.never_sleep.clear());
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert_eq!(browser.loaded_tabs(), loaded - 1);

            // Downloads go to the chosen folder.
            let downloads = dir.join("my downloads");
            app.change(|s| s.download_dir = downloads.to_str().unwrap().into());
            browser.navigate(&format!("{base}/file"));
            until("the download", || std::fs::read(downloads.join("report.txt")).is_ok_and(|f| f == b"the report")).await;

            // A list added by address is used; one that cannot be fetched is named, and harms nothing.
            browser.navigate(&format!("{base}/shop"));
            until("the shop", || browser.current_view().is_some_and(|v| !v.is_loading() && v.uri().is_some_and(|u| u.ends_with("/shop")))).await;
            assert_eq!(js("getComputedStyle(sponsor).display").await, "block");
            let add = row::<adw::EntryRow>(&prefs, "privacy", "Add a list by its address");
            add.set_text("not an address");
            add.emit_by_name::<()>("apply", &[]);
            assert!(app.settings.borrow().custom_lists.is_empty());
            for list in ["list.txt", "bad.txt"] {
                add.set_text(&format!("{base}/{list}"));
                add.emit_by_name::<()>("apply", &[]);
            }
            assert_eq!(on_disk().custom_lists, [format!("{base}/list.txt"), format!("{base}/bad.txt")]);
            let bad = format!("{base}/bad.txt");
            until("the lists to be fetched", || app.blocker.failed.borrow().iter().any(|f| f.0 == bad)).await;
            until("the page to lose its ad", || browser.current_view().is_some_and(|v| !v.is_loading())).await;
            browser.current_view().unwrap().reload();
            glib::timeout_future(Duration::from_millis(300)).await;
            until("the reload", || browser.current_view().is_some_and(|v| !v.is_loading())).await;
            assert_eq!(js("getComputedStyle(sponsor).display").await, "none");
            until("the failed list to be marked", || row::<adw::ActionRow>(&prefs, "privacy", &bad).subtitle().is_some_and(|s| s.starts_with("Not in use"))).await;
            assert_eq!(row::<adw::ActionRow>(&prefs, "privacy", &format!("{base}/list.txt")).subtitle().as_deref(), Some("Your own list"));
            // Switching the blocker off shows the ad again without a restart.
            row::<adw::SwitchRow>(&prefs, "privacy", "Block ads and trackers").set_active(false);
            browser.current_view().unwrap().reload();
            glib::timeout_future(Duration::from_millis(300)).await;
            until("the reload", || browser.current_view().is_some_and(|v| !v.is_loading())).await;
            assert_eq!(js("getComputedStyle(sponsor).display").await, "block");

            // Clearing: history from the last hour and cookies go, bookmarks stay.
            assert!(app.store.recent(9).unwrap().iter().any(|p| p.url.contains("/shop")));
            let cookie = soup::Cookie::new("id", "1", "127.0.0.1", "/", 3600);
            cookies.add_cookie_future(&cookie).await.unwrap();
            let other = soup::Cookie::new("id", "2", "unvisited.test", "/", 3600);
            cookies.add_cookie_future(&other).await.unwrap();
            privacy::clear(&app, privacy::Clear { history: true, cookies: true, cache: true, seconds: Some(3600) }).await.unwrap();
            assert!(app.store.recent(9).unwrap().is_empty());
            let mut left = 1;
            for _ in 0..100 {
                left = cookies.cookies_future(&base).await.unwrap().len();
                if left == 0 {
                    break;
                }
                glib::timeout_future(Duration::from_millis(50)).await;
            }
            assert_eq!(left, 0, "the cookie is still there");
            assert_eq!(cookies.all_cookies_future().await.unwrap().len(), 1, "a site not visited in that hour keeps its cookie");
            privacy::clear(&app, privacy::Clear { history: false, cookies: true, cache: false, seconds: None }).await.unwrap();
            for _ in 0..100 {
                left = cookies.all_cookies_future().await.unwrap().len();
                if left == 0 {
                    break;
                }
                glib::timeout_future(Duration::from_millis(50)).await;
            }
            assert_eq!(left, 0, "clearing everything left a cookie");

            // Passwords, through the same code as the buttons, against libsecret's file backend.
            for left_over in passwords::list().await.unwrap() {
                passwords::delete(&left_over).await.unwrap();
            }
            let (_page, logins) = password_manager::manager(&prefs);
            // The file backend locks up when something is stored while something else is read.
            until("the cards and addresses to be read", || logins.wallet().loaded()).await;
            logins.reload().await;
            assert_eq!(logins.shown(), 0);
            let first = logins.store(None, "Shop.test/login", "me@shop.test", "kV7#mQ2$xL9@").await.unwrap();
            assert_eq!(first, Entry { origin: "https://shop.test".into(), username: "me@shop.test".into() });
            assert_eq!(logins.shown(), 1);
            let found = passwords::find("https://shop.test").await.unwrap();
            assert_eq!((found.len(), found[0].password.as_str()), (1, "kV7#mQ2$xL9@"));
            assert!(logins.store(None, "shop.test", "me@shop.test", "another").await.is_err(), "a second login for the same name");
            assert!(logins.store(None, "not a site", "me", "pw").await.is_err());
            assert!(logins.store(None, "shop.test", "other", "").await.is_err());
            assert_eq!(logins.shown(), 1);

            // Editing replaces: a new name does not leave the old login behind.
            let edited = logins.store(Some(&first), "shop.test", "me", "kV7#mQ2$xL9@").await.unwrap();
            assert_eq!(passwords::list().await.unwrap(), [edited.clone()]);
            logins.store(Some(&edited), "shop.test", "me", "123456").await.unwrap();
            assert_eq!(passwords::secret(&edited).await.unwrap().as_deref(), Some("123456"));
            logins.store(None, "http://other.test:8080", "me", "123456").await.unwrap();
            logins.store(None, "fine.test", "me", "correct horse battery staple").await.unwrap();
            assert_eq!(logins.shown(), 3);
            logins.check().await;
            let problems = logins.problems_for_test();
            assert_eq!(problems.len(), 2);
            assert!(problems[&edited].contains("most common") && problems[&edited].contains("Also the password for other.test:8080"));

            logins.search_for_test("OTHER");
            assert_eq!(logins.shown(), 1);
            logins.search_for_test("");

            // Export, delete everything, import: the same logins are back.
            let csv = logins.export_csv().await.unwrap();
            assert!(csv.contains("\"https://fine.test\",\"me\",\"correct horse battery staple\""));
            for entry in passwords::list().await.unwrap() {
                logins.delete(&entry).await;
            }
            assert_eq!(logins.shown(), 0);
            assert!(passwords::find("https://shop.test").await.unwrap().is_empty());
            assert_eq!(logins.import_csv(&csv).await.unwrap(), (3, 0));
            assert_eq!(logins.shown(), 3);
            assert_eq!(passwords::secret(&edited).await.unwrap().as_deref(), Some("123456"));
            for entry in passwords::list().await.unwrap() {
                passwords::delete(&entry).await.unwrap();
            }

            // A copied password says it is one, so clipboard managers leave it out of their history.
            let clipboard = browser.window.clipboard();
            password_manager::copy_secret(&clipboard, "s3cret");
            assert!(clipboard.formats().contain_mime_type("x-kde-passwordManagerHint"));
            assert_eq!(clipboard.read_text_future().await.unwrap().as_deref(), Some("s3cret"));

            // Becoming the default browser, in the throwaway profile only.
            let (data_home, logo) = (glib::user_data_dir(), include_bytes!("../data/logo.png"));
            assert!(data_home.starts_with(env("XDG_DATA_HOME")) && !env("XDG_DATA_HOME").is_empty());
            assert!(!gio::spawn_blocking(default_browser::is_default).await.unwrap());
            let home = data_home.clone();
            gio::spawn_blocking(move || default_browser::make_default(&home, &[], logo)).await.unwrap().unwrap();
            assert!(gio::spawn_blocking(default_browser::is_default).await.unwrap());
            let entry = std::fs::read_to_string(data_home.join("applications").join(default_browser::DESKTOP_FILE)).unwrap();
            assert!(entry.contains("x-scheme-handler/https;") && entry.contains("\nExec="));
            assert!(data_home.join("icons/hicolor/256x256/apps/com.r3dwolfie.r3dbrowser.png").exists());
            let mime = std::fs::read_to_string(std::path::Path::new(&env("XDG_CONFIG_HOME")).join("mimeapps.list")).unwrap();
            assert!(mime.contains("x-scheme-handler/https=com.r3dwolfie.r3dbrowser.desktop"));

            prefs.window.close();
            assert!(OPEN.with(|open| open.borrow().is_none()));
        });
    }

    /// Every widget of a kind in a window, in the order they are there.
    fn all<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
        let mut found = Vec::new();
        walk(root.upcast_ref(), &mut |widget| {
            found.extend(widget.clone().downcast::<T>().ok());
            true
        });
        found
    }

    fn button(root: &impl IsA<gtk::Widget>, label: &str) -> gtk::Button {
        all::<gtk::Button>(root).into_iter().find(|b| b.label().is_some_and(|l| l == label)).unwrap_or_else(|| panic!("no button {label}"))
    }

    /// `scripts/headless.sh 180 cargo test themes_are -- --ignored`, with SHOTS=directory for pictures.
    #[gtk::test]
    #[ignore]
    fn themes_are_chosen_made_and_undone() {
        use crate::testing::{app, pause, shot, until};
        use r3dbrowser_core::theme::{Colour, READY, Theme};
        glib::MainContext::default().block_on(async {
            let data = tempfile::tempdir().unwrap();
            let app = app(data.path()).await;
            let browser = app.front();
            // What the text of the browser's window is drawn in: the colour has reached the widgets.
            let text = || {
                let c = browser.window.color();
                Colour([c.red(), c.green(), c.blue()].map(|part| (part * 255.0).round() as u8))
            };
            let prefs = open(&browser, "appearance");
            let page = prefs.stack.child_by_name("appearance").unwrap();
            let tile = |name: &str| all::<gtk::ToggleButton>(&page).into_iter().find(|b| b.tooltip_text().is_some_and(|t| t == name)).unwrap_or_else(|| panic!("no theme {name}"));
            for (name, dark, _) in READY.into_iter().skip(1) {
                tile(name).set_active(true);
                assert_eq!(app.settings.borrow().theme, name);
                until("the colours of a theme", || Some(text()) == dark.text).await;
                shot(&format!("theme-{}", name.replace(' ', "-").to_lowercase())).await;
            }
            assert!(!all::<gtk::Scale>(&page).iter().any(|scale| scale.has_css_class("hue") && scale.is_mapped()), "a theme with an accent hides the slider for it");

            // A file someone gave away, with a picture for the new tab page.
            let given = Theme { name: "Gift".into(), ..r3dbrowser_core::theme::ready("Gruvbox").unwrap() }.export(Some(include_bytes!("../docs/screenshot.png"))).unwrap();
            let (mut theme, picture) = Theme::import(&given).unwrap();
            theme.picture = r3dbrowser_core::theme::keep_picture(&data.path().join("themes"), &picture.unwrap()).unwrap();
            app.change(|s| {
                s.themes.push(theme.clone());
                s.theme = "Gift".into();
            });
            prefs.window.set_visible(false);
            shot("theme-picture").await;
            prefs.window.present();
            app.change(|s| (s.theme, s.themes) = (String::new(), Vec::new()));

            // One of the ready ones is copied before it is changed.
            tile("Nord").set_active(true);
            button(&page, "Customise…").emit_clicked();
            assert_eq!(app.settings.borrow().theme, "My Nord");
            let editor = gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok()).find(|w| w.title().is_some_and(|t| t == "Edit Theme")).expect("the editor");
            let theme = || app.settings.borrow().theme();
            let colours = all::<gtk::ColorDialogButton>(&editor);
            assert_eq!(colours.len(), 7);
            let rgba = |hex: &str| gtk::gdk::RGBA::parse(hex).unwrap();
            assert_eq!(colours[2].rgba(), rgba("#eceff4"), "the editor shows the theme's text");
            colours[2].set_rgba(&rgba("#ffcc88"));
            until("the text in its new colour", || text() == Colour([0xff, 0xcc, 0x88])).await;
            assert_eq!(theme().dark.text, Colour::parse("#ffcc88"));
            assert_eq!(theme().light, r3dbrowser_core::theme::ready("Nord").unwrap().light, "the other set stays");
            let warnings = || all::<gtk::Label>(&editor).into_iter().filter(|l| l.has_css_class("warning") && l.is_visible()).map(|l| l.label().to_string()).collect::<Vec<_>>();
            assert_eq!(warnings(), Vec::<String>::new());
            shot("theme-editor").await;
            colours[2].set_rgba(&rgba("#303540"));
            assert_eq!(warnings(), ["The text is hard to read on the background"]);
            colours[2].set_rgba(&rgba("#ffcc88"));

            // The font by its name; one that is not on this computer is shown as what stands in for it.
            let font = all::<gtk::FontDialogButton>(&editor).remove(0);
            let family = || font.font_desc().and_then(|desc| desc.family()).unwrap_or_default().to_string();
            let named = |name: &str| {
                let mut desc = pango::FontDescription::new();
                desc.set_family(name);
                desc
            };
            // Any font that is there under its own name, and is not the one in use.
            let context = font.pango_context();
            let there = context.list_families().iter().map(|f| f.name().to_string()).find(|name| {
                *name != family() && context.load_font(&named(name)).is_some_and(|f| f.describe().family().is_some_and(|f| f == name.as_str()))
            });
            let there = there.expect("a second font");
            font.set_font_desc(&named(&there));
            assert_eq!((theme().font.as_str(), family().as_str()), (there.as_str(), there.as_str()));
            font.set_font_desc(&named("No Such Font At All"));
            assert_eq!(theme().font, "No Such Font At All");
            assert!(!["", "No Such Font At All"].contains(&family().as_str()), "{}", family());
            font.set_font_desc(&named("Sans"));

            // Corners, and rules of the user's own: one that is wrong is told, and not used.
            let scales = all::<gtk::Scale>(&editor);
            scales[1].set_value(0.0);
            until("square corners", || theme().corners == 0).await;
            let rules = all::<gtk::TextView>(&editor).remove(0).buffer();
            rules.set_text("window { opacity: 1; }\nwindow { colour: red; }");
            until("a mistake to be told", || warnings().iter().any(|w| w.starts_with("Line 2:"))).await;
            rules.set_text("window { background: url('https://example.com/'); }");
            until("a rule that loads something to be refused", || warnings().iter().any(|w| w.contains("cannot load"))).await;
            assert_eq!(theme().css, "");
            rules.set_text("window { color: #00ff00; }");
            until("the rule to be used", || text() == Colour([0, 255, 0])).await;
            shot("theme-own-rules").await;

            // While light: the browser shows it, and goes back to dark when the editor closes.
            let light = all::<gtk::ToggleButton>(&editor).into_iter().find(|b| b.label().is_some_and(|l| l == "While light")).unwrap();
            light.set_active(true);
            until("the editor to show the light colours", || !adw::StyleManager::default().is_dark() && colours[1].rgba() == rgba("#eceff4")).await;
            rules.set_text("");
            pause(700).await;
            shot("theme-light").await;

            // Back to how it was when the editor opened, then away with it.
            button(&editor, "Undo All").emit_clicked();
            pause(800).await;
            assert_eq!(theme(), Theme { name: "My Nord".into(), ..r3dbrowser_core::theme::ready("Nord").unwrap() });
            editor.close();
            pause(200).await;
            let saved = Settings::load(&data.path().join("settings.json"));
            assert_eq!((saved.theme.as_str(), saved.themes.len(), saved.scheme), ("My Nord", 1, Scheme::Dark));
            tile("My Nord");
            button(&page, "Delete").emit_clicked();
            assert_eq!((app.settings.borrow().theme.clone(), app.settings.borrow().themes.len()), (String::new(), 0));
            until("the browser as it was", || text() == Theme::default().shown(true, 22)[2]).await;
            shot("theme-none").await;
            prefs.window.close();
        });
    }
}
