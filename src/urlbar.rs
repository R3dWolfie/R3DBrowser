//! The address bar of this version: what `r3dbrowser_widgets::urlbar` asks of a window, answered
//! by `Browser`, and the test that drives the bar in a real window.
use crate::browser::{self, Browser};
use crate::history::{self, Places};
use crate::settings::Settings;
use crate::store::Store;
use gtk::glib;
use gtk::glib::clone;
use gtk::prelude::*;
use r3dbrowser_core::permissions::InUse;
use r3dbrowser_widgets::urlbar::Host;
pub use r3dbrowser_widgets::urlbar::{Security, engine};
use std::cell::Ref;
use std::rc::Rc;

pub type UrlBar = r3dbrowser_widgets::urlbar::UrlBar<Browser>;

impl r3dbrowser_widgets::history_view::Window for Browser {
    fn below(&self) -> Option<gtk::Widget> {
        Some(self.window.clone().upcast())
    }

    fn open_behind(self: &Rc<Self>, url: &str) {
        self.open(url, false);
    }

    fn say(self: &Rc<Self>, text: &str) {
        self.toast(text);
    }
}

impl Host for Browser {
    fn store(&self) -> &Store {
        &self.app.store
    }

    fn places(&self) -> &Rc<Places> {
        &self.app.places
    }

    fn settings(&self) -> Ref<'_, Settings> {
        self.app.settings.borrow()
    }

    fn private(&self) -> bool {
        self.private
    }

    /// The tabs of every window of this kind.
    fn open_pages(&self) -> Vec<(String, String)> {
        let windows = self.app.windows.borrow().clone();
        windows.iter().filter(|w| w.private == self.private).flat_map(|w| Browser::open_pages(w)).collect()
    }

    fn icon(&self, url: &str, size: i32) -> gtk::Widget {
        self.app.icons.widget(url, size)
    }

    fn navigate(self: &Rc<Self>, url: &str) {
        Browser::navigate(self, url);
    }

    fn open_tab(self: &Rc<Self>, url: &str) {
        self.open(url, true);
    }

    /// Goes to the tab that already shows the page, in whichever window of this kind it is.
    fn switch_to(self: &Rc<Self>, url: &str) -> bool {
        let windows = self.app.windows.borrow().clone();
        let wanted = history::key(url);
        for window in windows.iter().filter(|w| w.private == self.private) {
            let found = Browser::open_pages(window).into_iter().find(|(uri, _)| !uri.is_empty() && history::key(uri) == wanted);
            if let Some((uri, _)) = found {
                self.urlbar().reset();
                // The blank tab the user typed in has served its purpose.
                let blank = self.blank_tab();
                if Browser::switch_to(window, &uri) {
                    if let Some(blank) = blank {
                        self.close_page(&blank);
                    }
                    return true;
                }
            }
        }
        false
    }

    fn focus_page(&self) {
        self.with_view(|v| {
            v.grab_focus();
        });
    }

    fn toggle_bookmark(self: &Rc<Self>) {
        Browser::toggle_bookmark(self);
    }

    fn in_use(self: &Rc<Self>) -> (InUse, Option<Box<dyn Fn()>>) {
        let Some(view) = self.current_view() else { return Default::default() };
        let in_use = crate::privacy::in_use(&view);
        (in_use, Some(Box::new(move || crate::privacy::stop_capture(&view))))
    }

    /// Ad blocking and the other things that can be set for one site.
    fn identity_rows(self: &Rc<Self>, uri: &str, security: Security, content: &gtk::Box, popover: &gtk::Popover) {
        let host = browser::host(uri);
        if !host.is_empty() {
            let everywhere = self.app.settings.borrow().block_ads;
            let blocking = gtk::Switch::builder()
                .active(everywhere && !self.ads_allowed(&host))
                .sensitive(everywhere)
                .valign(gtk::Align::Center)
                .build();
            let text = if everywhere { "Block ads on this site" } else { "Ad blocking is off in settings" };
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            line.append(&gtk::Label::builder().label(text).xalign(0.0).hexpand(true).build());
            line.append(&blocking);
            content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            content.append(&line);
            blocking.connect_active_notify(clone!(
                #[weak(rename_to = browser)]
                self,
                #[weak]
                popover,
                move |_| {
                    browser.toggle_blocking();
                    popover.popdown();
                }
            ));
        }
        if let Some(line) = crate::autoplay::site_row(self, uri, popover) {
            content.append(&line);
        }
        if let Some(line) = crate::fingerprint::site_row(self, uri, popover) {
            content.append(&line);
        }
        if let Some(line) = crate::calls::site_row(self, uri, popover) {
            content.append(&line);
        }
        if let Some(line) = crate::dark::site_row(self, uri, popover) {
            content.append(&line);
        }
        if security == Security::Untrusted && !self.private {
            let forget = gtk::Button::builder().label("Stop Trusting This Certificate").build();
            forget.connect_clicked(clone!(
                #[weak(rename_to = browser)]
                self,
                #[weak]
                popover,
                move |_| {
                    // WebKit keeps what it was told until it ends, so this holds from the next start.
                    match browser.app.store.set_certificate(&host, None) {
                        Ok(()) => browser.toast("The certificate will be questioned again after a restart"),
                        Err(e) => browser.toast(&format!("Could not forget the certificate: {e:#}")),
                    }
                    popover.popdown();
                }
            ));
            content.append(&forget);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use r3dbrowser_widgets::history_view;
    use crate::settings::Scheme;
    use crate::store::{Bookmark, Store, Visit};
    use adw::prelude::*;
    use gtk::{gdk, gio};
    use r3dbrowser_widgets::urlbar::Item;
    use std::time::Duration;
    use webkit6::prelude::*;

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    async fn settle() {
        glib::timeout_future(Duration::from_millis(250)).await;
    }

    /// With SHOTS=directory, saves a picture of the screen there, to look at.
    async fn shot(name: &str) {
        let Ok(dir) = std::env::var("SHOTS") else { return };
        glib::timeout_future(Duration::from_millis(600)).await;
        let size = std::env::var("SCREEN").unwrap_or("1280x900x24".into());
        let size = size.rsplit_once('x').unwrap().0.to_string();
        let display = std::env::var("DISPLAY").unwrap();
        let args = ["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", &size, "-i", &display, "-frames:v", "1"];
        let _ = std::process::Command::new("ffmpeg").args(args).arg(format!("{dir}/{name}.png")).status();
    }

    fn type_text(bar: &UrlBar, text: &str) {
        bar.entry.set_text(text);
        bar.entry.set_position(-1);
    }

    fn widgets(root: &gtk::Widget, class: &str, found: &mut Vec<gtk::Widget>) {
        if root.has_css_class(class) {
            found.push(root.clone());
        }
        let mut child = root.first_child();
        while let Some(widget) = child {
            widgets(&widget, class, found);
            child = widget.next_sibling();
        }
    }

    fn count(browser: &Browser, class: &str) -> usize {
        let mut found = vec![];
        widgets(browser.window.upcast_ref(), class, &mut found);
        found.iter().filter(|w| w.is_mapped()).count()
    }

    fn pages(bar: &UrlBar) -> Vec<String> {
        let pages = bar.items().into_iter().filter_map(|i| match i {
            Item::Page(page) => Some(format!("{}{}", history::tidy(&page.url), if page.open { " (open)" } else { "" })),
            _ => None,
        });
        pages.collect()
    }

    const NONE: gdk::ModifierType = gdk::ModifierType::empty();

    /// Needs a display, so it only runs on request: see README.md.
    #[gtk::test]
    #[ignore]
    fn address_bar_and_new_tab_page() {
        let data = tempfile::tempdir().unwrap();
        adw::init().unwrap();
        // Its own name: the other test's application may still be registered in this process.
        let flags = gio::ApplicationFlags::NON_UNIQUE;
        let gtk_app = adw::Application::builder().application_id("com.r3dwolfie.r3dbrowser.test.urlbar").flags(flags).build();
        gtk_app.register(gio::Cancellable::NONE).unwrap();

        let server = soup::Server::builder().build();
        server.add_handler(None, |_, message, path, _| {
            message.set_status(200, None);
            if path == "/favicon.ico" {
                message.set_response(Some("image/png"), soup::MemoryUse::Static, include_bytes!("../data/logo.png"));
            } else {
                let page = format!("<!doctype html><title>Page {path}</title><h1>{path}</h1>");
                message.set_response(Some("text/html"), soup::MemoryUse::Copy, page.as_bytes());
            }
        });
        server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
        let base = format!("http://127.0.0.1:{}", server.uris()[0].port());

        // A used profile: imported history has no icons, as after moving from another browser.
        let now = history::now();
        let visit = |url: &str, title: &str, visits, days: i64| Visit { url: url.into(), title: title.into(), visits, last: now - days * 86400 - 3600 };
        let mark = |url: &str, title: &str| Bookmark { url: url.into(), title: title.into() };
        let mut store = Store::open(&data.path().join("browser.db")).unwrap();
        store
            .import_history(&[
                visit("https://www.youtube.com/", "YouTube", 90, 0),
                visit("https://www.youtube.com/watch?v=dQw4w9WgXcQ", "Rick Astley - Never Gonna Give You Up - YouTube", 4, 2),
                visit("https://github.com/", "GitHub", 60, 0),
                visit("https://github.com/rust-lang/rust", "rust-lang/rust: Empowering everyone to build reliable and efficient software.", 12, 1),
                visit("https://github.com/gtk-rs/gtk4-rs", "gtk-rs/gtk4-rs: Rust bindings of GTK 4", 7, 3),
                visit("https://en.wikipedia.org/wiki/Main_Page", "Wikipedia, the free encyclopedia", 30, 1),
                visit("https://en.wikipedia.org/wiki/Rust_(programming_language)", "Rust (programming language) - Wikipedia", 3, 9),
                visit("https://www.reddit.com/", "Reddit - The heart of the internet", 25, 0),
                visit("https://news.ycombinator.com/", "Hacker News", 22, 0),
                visit("https://doc.rust-lang.org/book/", "The Rust Programming Language", 18, 2),
                visit("https://www.rust-lang.org/", "Rust Programming Language", 9, 5),
                visit("https://mail.proton.me/u/0/inbox", "Inbox | Proton Mail", 40, 0),
                visit("https://docs.gtk.org/gtk4/", "Gtk – 4.0", 14, 4),
                visit("https://archlinux.org/", "Arch Linux", 11, 6),
                visit("https://wiki.archlinux.org/title/Xorg", "Xorg - ArchWiki", 5, 20),
                visit("https://stackoverflow.com/questions/tagged/rust", "Newest 'rust' Questions - Stack Overflow", 8, 12),
                visit("https://crates.io/", "crates.io: Rust Package Registry", 16, 3),
                visit("https://www.openstreetmap.org/", "OpenStreetMap", 6, 30),
                visit("https://yonder.example/once", "Visited once", 1, 0),
            ])
            .unwrap();
        store.import_bookmarks(&[mark("https://doc.rust-lang.org/book/", "The Rust Programming Language"), mark("https://archlinux.org/", "Arch Linux")]).unwrap();
        for query in ["webkitgtk favicon database", "rust borrow checker", "weather tomorrow"] {
            store.add_search(query).unwrap();
        }
        drop(store);

        glib::MainContext::default().block_on(async {
            let dir = data.path().to_path_buf();
            let app = App::new(&gtk_app, &dir);
            app.change(|s| s.search = format!("{base}/search?q=%s"));
            let browser = app.front();
            let (width, height) = (std::env::var("WIDTH").map_or(1280, |w| w.parse().unwrap()), 900);
            browser.window.set_default_size(width, height);
            browser.window.present();
            let bar = browser.urlbar().clone();
            until("the first tab", || !browser.open_pages().is_empty()).await;
            until("the most used sites", || !app.places.tiles(&app.store, 1).is_empty()).await;
            settle().await;

            // The new tab page: no web process, the most used sites, a place to add one, bookmarks.
            assert!(browser.current_view().is_none(), "a blank tab must not start a web process");
            assert_eq!(count(&browser, "tile"), 16);
            assert_eq!(count(&browser, "chip"), 2);
            let top: Vec<_> = app.places.tiles(&app.store, 3).into_iter().map(|t| t.url).collect();
            assert_eq!(top, ["https://www.youtube.com/", "https://github.com/", "https://mail.proton.me/u/0/inbox"]);
            shot("1-new-tab").await;
            app.store.pin(None, "https://example.org/", "My Own").unwrap();
            app.store.hide_tile("https://github.com/").unwrap();
            let tiles: Vec<_> = app.places.tiles(&app.store, 3).into_iter().map(|t| t.title).collect();
            assert_eq!(tiles, ["My Own", "YouTube", "Inbox | Proton Mail"]);

            // Ctrl+L opens the list before anything is typed: shortcuts, then past searches.
            browser.focus_address();
            settle().await;
            assert!(bar.is_open());
            let items = bar.items();
            assert_eq!(pages(&bar).len(), 8);
            assert_eq!(pages(&bar)[..2], ["example.org", "youtube.com"]);
            assert_eq!(items[8], Item::Heading("Recent Searches"));
            assert_eq!(items[9], Item::Search { query: "weather tomorrow".into(), past: true });
            shot("2-focused").await;

            // Typing completes the site, with the added part selected so that typing on replaces it.
            type_text(&bar, "you");
            until("completion", || bar.entry.text() == "youtube.com/").await;
            assert_eq!(bar.entry.selection_bounds(), Some((3, 12)));
            assert_eq!(bar.items()[0], Item::Visit { url: "https://www.youtube.com/".into(), title: "YouTube".into() });
            // Typed to its end, slash and all, the completed part is the user's own: the next
            // letter comes after it and does not replace it.
            let keys = crate::testing::Input::new();
            let typed = async |text: &str| {
                for letter in text.chars() {
                    let name = letter.to_string();
                    keys.key(match letter { '.' => "period", '/' => "slash", _ => &name }, &[]);
                    crate::testing::pause(60).await;
                }
            };
            typed("tube.com/watch").await;
            assert_eq!(bar.entry.text(), "youtube.com/watch");
            bar.entry.set_text("");
            settle().await;
            type_text(&bar, "you");
            until("completion again", || bar.entry.text() == "youtube.com/").await;
            until("history", || pages(&bar) == ["youtube.com/watch?v=dQw4w9WgXcQ"]).await;
            shot("3-completion").await;
            // Backspace takes the completion away and it does not come straight back.
            bar.entry.delete_text(3, -1);
            settle().await;
            assert_eq!(bar.entry.text(), "you");
            assert_eq!(bar.items()[0], Item::Search { query: "you".into(), past: false });
            type_text(&bar, "yon");
            settle().await;
            assert_eq!(bar.entry.text(), "yon", "a site visited once is not completed");

            type_text(&bar, "rust");
            until("history", || pages(&bar).len() == 6).await;
            let items = bar.items();
            assert!(matches!(&items[0], Item::Visit { url, .. } if url == "https://www.rust-lang.org/"), "the site typed comes first");
            assert_eq!(items[1], Item::Search { query: "rust".into(), past: false });
            assert_eq!(pages(&bar)[0], "doc.rust-lang.org/book", "then the most used, bookmarks ahead");
            assert_eq!(items[8], Item::Search { query: "rust borrow checker".into(), past: true });
            shot("4-typing").await;

            // Down puts the row's address in the bar; Escape closes the list and gives the text back.
            bar.press(gdk::Key::Down, NONE);
            assert_eq!(bar.entry.text(), "rust");
            bar.press(gdk::Key::Down, NONE);
            assert_eq!(bar.entry.text(), "https://doc.rust-lang.org/book/");
            bar.press(gdk::Key::Escape, NONE);
            assert!(!bar.is_open());
            assert_eq!(bar.entry.text(), "rust");

            // A page that is open is switched to, and the blank tab is not left behind.
            type_text(&bar, &format!("{base}/one"));
            settle().await;
            bar.press(gdk::Key::Return, NONE);
            let view = browser.current_view().expect("Enter loads the address");
            until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "Page /one")).await;
            let titles = || history::list(&app.store.db, "/one", 0, 9).unwrap().into_iter().map(|v| v.title).collect::<Vec<_>>();
            until("history to have the page's title", || titles() == ["Page /one"]).await;
            assert_eq!(bar.entry.icon_name(gtk::EntryIconPosition::Primary).unwrap(), "channel-insecure-symbolic");
            assert_eq!(bar.entry.icon_name(gtk::EntryIconPosition::Secondary).unwrap(), "non-starred-symbolic");
            browser.toggle_bookmark();
            assert_eq!(bar.entry.icon_name(gtk::EntryIconPosition::Secondary).unwrap(), "starred-symbolic");
            browser.new_tab();
            settle().await;
            assert_eq!(browser.open_pages().len(), 2);
            type_text(&bar, "page one");
            let address = history::tidy(&format!("{base}/one"));
            until("the open tab", || pages(&bar) == [format!("{address} (open)")]).await;
            shot("5-switch-to-tab").await;
            bar.press(gdk::Key::Down, NONE);
            bar.press(gdk::Key::Return, NONE);
            settle().await;
            assert_eq!(browser.open_pages(), [(format!("{base}/one"), "Page /one".to_string())]);
            assert_eq!(browser.current_view(), Some(view.clone()), "the page was not loaded again");

            // Idle, the bar shows the address without its scheme; with the focus, all of it.
            view.grab_focus();
            settle().await;
            assert_eq!(bar.entry.text(), address);
            shot("6-idle").await;
            browser.focus_address();
            assert_eq!(bar.entry.text(), format!("{base}/one"));
            assert_eq!(bar.entry.selection_bounds(), Some((0, base.len() as i32 + 4)));

            // Words are searched for and remembered; Alt+Enter uses a new tab.
            type_text(&bar, "gtk list box");
            settle().await;
            assert_eq!(bar.items()[0], Item::Search { query: "gtk list box".into(), past: false });
            bar.press(gdk::Key::Return, gdk::ModifierType::ALT_MASK);
            until("the search in a new tab", || browser.open_pages().len() == 2).await;
            let results = browser.current_view().unwrap();
            until("the results", || !results.is_loading() && results.uri().is_some()).await;
            assert_eq!(results.uri().unwrap(), format!("{base}/search?q=gtk%20list%20box"));
            assert_eq!(app.store.searches("", 1).unwrap(), ["gtk list box"]);

            // Delete forgets the chosen row.
            let shown = |text: &str| history::list(&app.store.db, text, 0, 9).unwrap().len();
            until("history to be written", || shown("search?q") == 1).await;
            browser.focus_address();
            type_text(&bar, "wiki xorg");
            until("history", || pages(&bar) == ["wiki.archlinux.org/title/Xorg"]).await;
            bar.press(gdk::Key::Down, NONE);
            bar.press(gdk::Key::Delete, NONE);
            assert_eq!(shown("Xorg"), 0);
            assert!(pages(&bar).is_empty());
            assert_eq!(bar.entry.text(), "wiki xorg");
            bar.press(gdk::Key::Escape, NONE);
            bar.press(gdk::Key::Escape, NONE);

            // The site typed is switched to as well, when its front page is what a tab shows.
            type_text(&bar, &format!("{base}/"));
            bar.press(gdk::Key::Return, NONE);
            let front = browser.current_view().unwrap();
            until("the front page", || !front.is_loading() && front.title().is_some_and(|t| t == "Page /")).await;
            browser.new_tab();
            settle().await;
            type_text(&bar, "127");
            until("completion", || bar.entry.text().starts_with("127.0.0.1")).await;
            assert!(matches!(&bar.items()[0], Item::Page(page) if page.open && page.url == format!("{base}/")), "{:?}", bar.items()[0]);
            bar.press(gdk::Key::Return, NONE);
            settle().await;
            assert_eq!(browser.open_pages().len(), 2);
            assert_eq!(browser.current_view(), Some(front));

            // A private window is offered history but adds nothing to it, and has its own tabs.
            let private = app.open_window(true);
            private.open("", true);
            private.window.present();
            settle().await;
            assert_eq!(count(&private, "tile"), 0);
            shot("7-private").await;
            let private_bar = private.urlbar().clone();
            type_text(&private_bar, "page one");
            until("history", || pages(&private_bar) == [address.clone()]).await;
            type_text(&private_bar, "secret words");
            settle().await;
            private_bar.press(gdk::Key::Return, NONE);
            let secret = private.current_view().unwrap();
            until("the private search", || !secret.is_loading() && secret.title().is_some()).await;
            settle().await;
            assert_eq!(app.store.searches("secret", 1).unwrap().len() + shown("secret"), 0);
            private.window.close();
            settle().await;

            // The history window, and the light theme.
            history_view::show(&browser);
            shot("8-history").await;
            app.change(|s| s.scheme = Scheme::Light);
            shot("9-history-light").await;
            let dialog = browser.window.visible_dialog().expect("the history window");
            dialog.force_close();
            browser.new_tab();
            settle().await;
            shot("10-new-tab-light").await;
            browser.focus_address();
            type_text(&bar, "git");
            until("history", || pages(&bar).len() == 2).await;
            shot("11-typing-light").await;
        });
    }
}
