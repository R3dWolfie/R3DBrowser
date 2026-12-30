//! A setting was changed: it is saved, and everything that is open follows at once. Also what the
//! settings mean for a window: its home page, new tabs, and the zoom of a site.
use crate::browser::Browser;
use crate::settings::Settings;
use crate::shared::Shared;
use crate::webkit::View;
use crate::{address, shortcuts, spelling};
use gtk::glib;
use gtk::prelude::*;
use std::path::PathBuf;
use r3dbrowser_widgets::urlbar::Host;
use std::rc::Rc;

impl Shared {
    /// Changes the settings. Nothing happens if `edit` leaves them as they were.
    pub fn change(self: &Rc<Self>, edit: impl FnOnce(&mut Settings)) {
        let before = self.settings.borrow().clone();
        edit(&mut self.settings.borrow_mut());
        let now = self.settings.borrow().clone();
        if now == before {
            return;
        }
        self.save_settings();
        crate::agent::sync(self);
        let windows = self.windows.borrow().clone();
        // The menu's marks for what is also a setting.
        windows.iter().for_each(|window| window.show_settings_in_actions(&now));
        if now.keys != before.keys {
            shortcuts::apply(&now, false);
        }
        if let Some(engine) = self.engine.get() {
            if (now.font_size, now.min_font_size) != (before.font_size, before.min_font_size) {
                engine.set_font_sizes(now.font_size, now.min_font_size);
            }
            if now.block_third_party_cookies != before.block_third_party_cookies {
                engine.refuse_cookies_of_others(now.block_third_party_cookies);
            }
            if now.spell_check != before.spell_check {
                engine.check_spelling(now.spell_check.then(spelling::languages).as_deref());
            }
        }
        if (now.compact, now.home_button) != (before.compact, before.home_button) {
            windows.iter().for_each(|window| window.apply_layout());
        }
        let looks = |s: &Settings| (s.accent_hue, s.scheme, s.dark_pages, s.theme());
        if looks(&now) != looks(&before)
            && let Some(window) = windows.last()
        {
            window.apply_theme(); // The look is one for all windows, and with it goes how pages are shown.
        }
        if (now.vertical_tabs, now.sidebar_collapsed, now.sidebar_width) != (before.vertical_tabs, before.sidebar_collapsed, before.sidebar_width) {
            windows.iter().for_each(|window| window.apply_tab_layout());
        }
        // The articles that are open follow.
        if now.reader_text_size != before.reader_text_size
            && let Some(window) = windows.last()
        {
            window.set_reader_text_size(now.reader_text_size);
        }
        if now.zoom != before.zoom {
            windows.iter().for_each(|window| window.default_zoom_changed(before.zoom, now.zoom));
        }
    }

    /// Where downloads go unless the user is asked.
    pub fn download_dir(&self) -> PathBuf {
        let chosen = self.settings.borrow().download_dir.clone();
        if !chosen.is_empty() {
            return chosen.into();
        }
        glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
    }
}

impl Browser {
    /// Some settings are also actions of the window that hold what is chosen, for a menu or a
    /// switch to show. A setting changed elsewhere is shown by them too.
    pub fn show_settings_in_actions(&self, settings: &Settings) {
        let states = [
            ("scheme", format!("{:?}", settings.scheme).to_variant()),
            ("accent", settings.accent_hue.to_string().to_variant()),
            ("dark-pages", format!("{:?}", settings.dark_pages).to_variant()),
            ("search", settings.search.to_variant()),
            ("spell-check", settings.spell_check.to_variant()),
            ("vertical-tabs", settings.vertical_tabs.to_variant()),
        ];
        for (name, state) in states {
            let action = self.window().lookup_action(name).and_downcast::<gtk::gio::SimpleAction>();
            if let Some(action) = action.filter(|action| action.state().as_ref() != Some(&state)) {
                action.set_state(&state);
            }
        }
    }

    /// What the settings say about a window's toolbar.
    pub fn apply_layout(&self) {
        let settings = self.settings.borrow();
        self.home.set_visible(settings.home_button);
        if settings.compact {
            self.window().add_css_class("compact");
        } else {
            self.window().remove_css_class("compact");
        }
    }

    /// A new tab: blank, or with the home page if the settings say so. An extension that has new
    /// tabs comes first, but not in a private window, where there are none.
    pub fn new_tab(self: &Rc<Self>) {
        let settings = self.settings.borrow();
        let home = settings.new_tab_is_homepage && (self.private || settings.new_tab_extension.is_none());
        let uri = if home { settings.homepage.clone() } else { String::new() };
        drop(settings);
        self.open(&uri, true);
    }

    pub fn go_home(self: &Rc<Self>) {
        let homepage = self.settings.borrow().homepage.clone();
        if homepage.is_empty() { self.open("", true) } else { Host::navigate(self, &homepage) }
    }

    /// What a window shows that starts with no tabs to bring back.
    pub fn start_with(self: &Rc<Self>, homepage: bool) {
        let homepage = if homepage { self.settings.borrow().homepage.clone() } else { String::new() };
        self.open(&homepage, true);
    }

    /// Makes the page in front larger or smaller by `factor`, or as large as pages are without a
    /// choice. A site keeps what was chosen for it, but for what a private window chose.
    pub fn zoom(&self, factor: Option<f64>) {
        let default = self.settings.borrow().zoom;
        let Some(tab) = self.current() else { return };
        let Some(view) = tab.view() else { return };
        let level = factor.map_or(default, |by| (view.zoom() * by).clamp(0.25, 5.0));
        view.set_zoom(level);
        let host = address::host(&tab.uri());
        if !self.private && !host.is_empty() {
            let _ = self.store.set_zoom(&host, ((level - default).abs() > 0.001).then_some(level));
        }
    }

    /// A page has arrived in `view`, which showed `before`: zoom belongs to the site. A private
    /// window neither reads nor writes it, and keeps its own for as long as it stays on a site.
    pub fn zoom_for(&self, view: &View, before: &str) {
        let (host, old) = (address::host(&view.shown()), address::host(before));
        if self.private && host == old {
            return;
        }
        let chosen = if self.private { None } else { self.store.zoom(&host) };
        let level = chosen.unwrap_or(self.settings.borrow().zoom);
        if (view.zoom() - level).abs() > 0.001 {
            view.set_zoom(level);
        }
    }

    /// Pages that were as large as pages are without a choice stay so.
    fn default_zoom_changed(&self, old: f64, new: f64) {
        for view in self.all.borrow().iter().filter_map(|tab| tab.view()) {
            if (view.zoom() - old).abs() < 0.001 {
                view.set_zoom(new);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::browser::Browser;
    use crate::privacy::{self, Clear};
    use crate::{settings_window, shortcuts};
    use adw::prelude::*;
    use gtk::{gdk, gio, glib};
    use r3dbrowser_core::filters::LISTS;
    use r3dbrowser_core::shortcuts::Accel;
    use serde_json::json;
    use std::cell::RefCell;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    /// A site on this machine, and the same one under another name: `localhost`, which is another
    /// site to a page that came from `127.0.0.1`.
    fn serve() -> (String, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (site, other) = (format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"));
        let embedded = format!("{other}/pixel");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default().to_string();
                let sent = request.lines().find_map(|line| line.strip_prefix("Cookie: ")).unwrap_or("none");
                let (kind, extra, body) = match path.as_str() {
                    "/home" => ("text/html", "", b"<!doctype html><title>Home</title>home".to_vec()),
                    "/pixel" => ("image/png", "Set-Cookie: follows=1; Max-Age=9999\r\n", include_bytes!("../../data/logo.png").to_vec()),
                    "/embeds" => ("text/html", "", format!("<!doctype html><title>Loading</title><img src='{embedded}' onload='document.title = \"Embedded\"' onerror='document.title = \"No picture\"'>").into_bytes()),
                    "/cookies" => ("text/html", "", format!("<!doctype html><title>Cookies {sent}</title>").into_bytes()),
                    _ => ("text/html", "", b"<!doctype html><title>Page</title><body>text".to_vec()),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
            }
        });
        (site, other)
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out: {what}");
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        println!("ok: {what}"); // The last one printed tells where a crash happened.
    }

    fn title(browser: &Browser) -> String {
        browser.current().and_then(|tab| tab.view()).filter(|view| !view.is_loading()).map(|view| view.title()).unwrap_or_default()
    }

    async fn load(browser: &Rc<Browser>, uri: &str, wanted: &str) {
        browser.current().unwrap().load(uri);
        let start = Instant::now();
        while !title(browser).starts_with(wanted) {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out: {uri} was to show {wanted}, and shows {:?}", title(browser));
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        println!("ok: {uri} shows {}", title(browser));
    }

    /// The button with this tooltip, somewhere inside `root`.
    fn button(root: &gtk::Widget, tip: &str) -> Option<gtk::Button> {
        let own = root.downcast_ref::<gtk::Button>().filter(|button| button.tooltip_text().is_some_and(|text| text == tip)).cloned();
        own.or_else(|| std::iter::successors(root.first_child(), |child| child.next_sibling()).find_map(|child| button(&child, tip)))
    }

    /// What a script says in the page in front.
    async fn ask(browser: &Rc<Browser>, script: &str) -> String {
        let said = Rc::new(RefCell::new(None));
        let heard = said.clone();
        browser.current().unwrap().view().unwrap().call(script, &[], move |answer| *heard.borrow_mut() = Some(answer.unwrap_or_default()));
        until("the page to answer", || said.borrow().is_some()).await;
        said.take().unwrap()
    }

    /// What the settings say reaches pages that are open, the windows and the keys; a start opens
    /// what it is set to; a blank tab has shortcuts to sites; cookies of other sites are refused, and
    /// clearing forgets. Needs our own
    /// build of WebKit; opens windows for some seconds.
    /// usage: cargo test -- --ignored settings_take_effect
    #[test]
    #[ignore]
    fn settings_take_effect() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let data = tempfile::tempdir().unwrap();
        crate::find_gstreamer(data.path());
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let (site, other) = serve();
        // No lists, so that nothing is fetched from the internet. A start opens the home page here,
        // and not the tab of last time.
        let off: Vec<&str> = LISTS.iter().map(|list| list.2).collect();
        std::fs::write(data.path().join("settings.json"), json!({"disabled_lists": off, "startup": "Homepage", "homepage": format!("{site}/home")}).to_string()).unwrap();
        std::fs::write(data.path().join("tabs.json"), json!({"windows": [[[[format!("{site}/last"), "Last", false]], 0]]}).to_string()).unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.present();
        glib::MainContext::default().block_on(async {
            until("the home page at the start", || title(&browser) == "Home").await;
            assert_eq!(browser.tabs.n_pages(), 1, "the tab of last time came back too");

            // Text sizes reach a page that is open.
            assert_eq!(ask(&browser, "return getComputedStyle(document.body).fontSize").await, "16px");
            browser.change(|s| s.font_size = 21);
            let start = Instant::now();
            while ask(&browser, "return getComputedStyle(document.body).fontSize").await != "21px" {
                assert!(start.elapsed() < Duration::from_secs(10), "the page kept its font size");
                glib::timeout_future(Duration::from_millis(100)).await;
            }
            println!("ok: the font size reached the page");

            // The default zoom reaches open pages; a site keeps its own, and loses it when reset.
            let zoom = || browser.current().and_then(|tab| tab.view()).map_or(0.0, |view| view.zoom());
            browser.change(|s| s.zoom = 1.5);
            assert!((zoom() - 1.5).abs() < 0.001, "the page is at {}", zoom());
            browser.zoom(Some(1.1));
            assert!((browser.store.zoom("127.0.0.1").unwrap() - 1.65).abs() < 0.001);
            load(&browser, &format!("{site}/other"), "Page").await;
            assert!((zoom() - 1.65).abs() < 0.001, "the site lost its zoom: {}", zoom());
            browser.zoom(None);
            assert!(browser.store.zoom("127.0.0.1").is_none() && (zoom() - 1.5).abs() < 0.001);
            browser.change(|s| s.zoom = 1.0);
            println!("ok: zoom");

            // The toolbar follows, in every window.
            let second = browser.open_window(false);
            until("a second window", || second.tabs.n_pages() == 1).await;
            assert!(browser.home.is_visible() && !second.window().has_css_class("compact"));
            browser.change(|s| (s.home_button, s.compact) = (false, true));
            assert!(!browser.home.is_visible() && !second.home.is_visible());
            assert!(browser.window().has_css_class("compact") && second.window().has_css_class("compact"));
            browser.change(|s| (s.home_button, s.compact) = (true, false));
            second.window().close();
            println!("ok: the toolbar");

            // Shortcuts reach GTK and the keys that pages hand back, and a moved one leaves its old command.
            let table = shortcuts::table();
            browser.change(|s| r3dbrowser_core::shortcuts::assign(s, &table, "pin-tab", None, &Accel::parse("<Ctrl>t").unwrap()));
            assert_eq!(app.accels_for_action("win.pin-tab"), ["<Control>t"]);
            assert!(app.accels_for_action("win.new-tab").is_empty());
            assert_eq!(shortcuts::pressed(&browser.settings.borrow(), gdk::Key::t, gdk::ModifierType::CONTROL_MASK), Some("pin-tab"));
            browser.change(|s| s.keys.clear());
            assert_eq!(app.accels_for_action("win.new-tab"), ["<Control>t"]);
            println!("ok: shortcuts");

            // A blank tab shows shortcuts to sites, which open them and can be removed.
            let home = format!("{site}/home");
            browser.store.pin(None, &home, "Start").unwrap();
            browser.open("", true);
            let page = || browser.tabs.selected_page().map(|page| page.child()).unwrap();
            let tile = || button(&page(), &format!("Start\n{home}"));
            until("the shortcut on the new tab page", || browser.tabs.n_pages() == 2 && tile().is_some()).await;
            tile().unwrap().emit_clicked();
            until("the shortcut's page", || title(&browser) == "Home").await;
            browser.open("", true);
            until("the shortcut in the next blank tab", || tile().is_some()).await;
            tile().unwrap().activate_action("tile.remove", None).unwrap();
            until("the shortcut to go once it is removed", || tile().is_none()).await;
            let blank = browser.current().unwrap();
            browser.close_page(blank.page());
            until("the blank tab to close", || browser.tabs.n_pages() == 2).await;
            let shortcut = browser.current().unwrap();
            browser.close_page(shortcut.page());
            until("one tab again", || browser.tabs.n_pages() == 1).await;

            // New tabs open the home page if that is wanted, and the home command goes there.
            browser.change(|s| s.new_tab_is_homepage = true);
            browser.new_tab();
            until("the home page in a new tab", || browser.tabs.n_pages() == 2 && title(&browser) == "Home").await;
            load(&browser, &format!("{site}/other"), "Page").await;
            browser.go_home();
            until("the home page again", || title(&browser) == "Home").await;

            // The settings window, its pages and its search.
            settings_window::open(&browser, "shortcuts");
            let prefs = settings_window::current().expect("the settings are open");
            assert_eq!(prefs.frame.stack.visible_child_name().as_deref(), Some("shortcuts"));
            prefs.frame.search("cookies follow");
            assert_eq!(prefs.frame.stack.visible_child_name().as_deref(), Some("privacy"));
            prefs.frame.search("no such setting");
            assert_eq!(prefs.frame.stack.visible_child_name().as_deref(), Some("nothing"));
            prefs.frame.search("");
            settings_window::open(&browser, "about");
            assert_eq!(prefs.frame.stack.visible_child_name().as_deref(), Some("about"));
            prefs.window.close();
            assert!(settings_window::current().is_none());
            println!("ok: the settings window");

            // A picture from another site leaves no cookie behind, until that is allowed.
            load(&browser, &format!("{site}/embeds"), "Embedded").await;
            load(&browser, &format!("{other}/cookies"), "Cookies").await;
            assert_eq!(title(&browser), "Cookies none", "a cookie of another site was kept");
            browser.change(|s| s.block_third_party_cookies = false);
            glib::timeout_future(Duration::from_millis(500)).await;
            load(&browser, &format!("{site}/embeds"), "Embedded").await;
            load(&browser, &format!("{other}/cookies"), "Cookies").await;
            assert_eq!(title(&browser), "Cookies follows=1", "a cookie of another site was refused though they are allowed");

            // Clearing forgets the history and the cookie.
            assert!(!browser.store.recent(9).unwrap().is_empty());
            privacy::clear(&browser, Clear { history: true, cookies: true, cache: true, seconds: None }).unwrap();
            assert!(browser.store.recent(9).unwrap().is_empty(), "the history is still there");
            let start = Instant::now();
            loop {
                load(&browser, &format!("{other}/cookies"), "Cookies").await;
                if title(&browser) == "Cookies none" {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(10), "the cookie is still there");
                glib::timeout_future(Duration::from_millis(200)).await;
            }
            println!("ok: clearing");
            app.quit();
        });
        println!("settings_take_effect passed");
        std::process::exit(0); // As the program ends: WebKit's own threads are still there.
    }
}
