//! Dark pages: light sites shown dark. WebKit already tells pages that the browser is dark, and
//! those with a dark look of their own use it; this is for the rest. `dark.js` looks at a page
//! once its own styles are in, and only a light one gets darkened.
use crate::browser::{Browser, Tab};
use crate::passwords;
use crate::settings::{DarkPages, Settings};
use adw::prelude::*;
use gtk::gio;
use gtk::glib::{self, clone};
use std::cell::OnceCell;
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{UserContentInjectedFrames, UserScript, UserScriptInjectionTime, UserStyleLevel, UserStyleSheet};

/// The name of a site's own answer in `Settings::permissions`.
pub const KIND: &str = "dark";
/// Isolated script world, so pages cannot reach the code that darkens them.
const WORLD: &str = "r3dbrowser-dark";
pub const CHOICES: &[(&str, DarkPages)] = &[("Off", DarkPages::Off), ("With a dark theme", DarkPages::WithDarkTheme), ("Always", DarkPages::Always)];

thread_local!(static INJECTED: OnceCell<(UserScript, UserStyleSheet)> = const { OnceCell::new() });

/// What the setting says for every site: dark pages or not.
fn everywhere(settings: &Settings, dark_theme: bool) -> bool {
    match settings.dark_pages {
        DarkPages::Off => false,
        DarkPages::WithDarkTheme => dark_theme,
        DarkPages::Always => true,
    }
}

/// Whether a light page at `uri` is to be darkened: the site's own answer, or else the setting.
/// Only pages of the web and files; a private window does not use what is remembered for sites.
pub fn wanted(settings: &Settings, uri: &str, dark_theme: bool, private: bool) -> bool {
    if !["http://", "https://", "file://"].iter().any(|scheme| uri.starts_with(scheme)) {
        return false;
    }
    let origin = passwords::origin(uri).filter(|_| !private);
    let site = origin.and_then(|origin| settings.permissions.get(&origin)?.get(KIND).copied());
    site.unwrap_or_else(|| everywhere(settings, dark_theme))
}

/// Remembers whether the site at `uri` gets dark pages. An answer that says what the setting says
/// already is not kept.
pub fn set_site(settings: &mut Settings, uri: &str, on: bool, dark_theme: bool) {
    let Some(origin) = passwords::origin(uri) else { return };
    if on == everywhere(settings, dark_theme) {
        if let Some(site) = settings.permissions.get_mut(&origin) {
            site.remove(KIND);
            if site.is_empty() {
                settings.permissions.remove(&origin);
            }
        }
    } else {
        settings.permissions.entry(origin).or_default().insert(KIND.into(), on);
    }
}

/// `dark.js`, in a block of its own so that it can be run again in a page that has it.
fn source() -> String {
    format!("{{ {} }}", include_str!("dark.js"))
}

/// Puts the look at pages into the view of `tab`, or takes it out, as the settings and the site
/// it shows ask. `live` also acts on the page that is there now, for when a setting has changed;
/// without it the next page is the first to notice. A script from here reaches the page and not
/// its frames: those of a page that was loaded without the look follow when they are next loaded.
pub fn apply(browser: &Browser, tab: &Tab, live: bool) {
    let Some(view) = tab.view() else { return };
    let uri = view.uri().unwrap_or_default();
    let on = tab.extension.borrow().is_none()
        && !tab.controlled()
        && wanted(&browser.app.settings.borrow(), &uri, adw::StyleManager::default().is_dark(), browser.private);
    if tab.dark.replace(on) == on {
        return;
    }
    let Some(content) = view.user_content_manager() else { return };
    INJECTED.with(|injected| {
        if on {
            let (script, sheet) = injected.get_or_init(|| {
                // Every frame, and before the page's first script: it is looked at before it is drawn.
                let (frames, time) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
                let pages = ["http://*/*", "https://*/*", "file:///*"];
                let script = UserScript::for_world(&source(), frames, time, WORLD, &pages, &[]);
                (script, UserStyleSheet::new(include_str!("dark.css"), frames, UserStyleLevel::User, &pages, &[]))
            });
            content.add_script(script);
            content.add_style_sheet(sheet);
        } else if let Some((script, sheet)) = injected.get() {
            content.remove_script(script);
            content.remove_style_sheet(sheet);
        }
    });
    if live {
        let script = if on { format!("{}\nr3dDark.start()", source()) } else { "globalThis.r3dDark?.stop()".into() };
        view.evaluate_javascript(&script, Some(WORLD), None, gio::Cancellable::NONE, |_| {});
    }
}

/// The line in the panel under the address bar's lock that turns dark pages on or off for the
/// site shown.
pub fn site_row(browser: &Rc<Browser>, uri: &str, popover: &gtk::Popover) -> Option<gtk::Box> {
    passwords::origin(uri).filter(|_| !browser.private)?;
    let dark_theme = adw::StyleManager::default().is_dark();
    let on = wanted(&browser.app.settings.borrow(), uri, dark_theme, false);
    let switch = gtk::Switch::builder().active(on).valign(gtk::Align::Center).build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&gtk::Label::builder().label("Dark pages on this site").xalign(0.0).hexpand(true).build());
    line.append(&switch);
    let uri = uri.to_string();
    switch.connect_active_notify(clone!(
        #[weak]
        browser,
        #[weak]
        popover,
        move |switch| {
            browser.app.change(|s| set_site(s, &uri, switch.is_active(), dark_theme));
            popover.popdown();
        }
    ));
    Some(line)
}

impl Browser {
    /// Dark pages on or off for the site of the tab in front, from now on.
    pub fn toggle_dark_site(&self) {
        let Some(tab) = self.current() else { return };
        let uri = tab.uri();
        if self.private || passwords::origin(&uri).is_none() {
            return self.toast(if self.private { "Private windows follow the setting for dark pages" } else { "No site to remember this for" });
        }
        let dark_theme = adw::StyleManager::default().is_dark();
        let on = !wanted(&self.app.settings.borrow(), &uri, dark_theme, false);
        self.app.change(|s| set_site(s, &uri, on, dark_theme));
        self.toast(if on { "Dark pages on for this site" } else { "Dark pages off for this site" });
    }

    /// A setting or the theme has changed: every page that is open follows.
    pub fn apply_dark_pages(&self) {
        let tabs = self.tabs.borrow().clone();
        for tab in tabs {
            apply(self, &tab, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Scheme;
    use crate::testing::{self, js, page, pause, serve, until};

    #[test]
    fn the_setting_the_theme_and_the_site_decide() {
        let mut settings = Settings::default();
        let (site, other) = ("https://news.test/today", "https://other.test/");
        assert!(wanted(&settings, site, true, false), "with a dark theme is the default");
        assert!(!wanted(&settings, site, false, false));
        // Only pages of the web and files: nothing of the browser's own.
        for own in ["", "about:blank", "webkit-extension://id/page.html", "data:text/html,x", "view-source:https://news.test/"] {
            assert!(!wanted(&settings, own, true, false), "{own}");
        }
        assert!(wanted(&settings, "file:///home/me/notes.html", true, false));

        // Off for one site, which leaves nothing behind when it is switched on again.
        set_site(&mut settings, site, false, true);
        assert!(!settings.permissions["https://news.test"][KIND]);
        assert!(!wanted(&settings, site, true, false) && wanted(&settings, other, true, false));
        assert!(wanted(&settings, site, true, true), "a private window uses nothing remembered");
        settings.permissions.get_mut("https://news.test").unwrap().insert("camera".into(), true);
        set_site(&mut settings, site, true, true);
        assert_eq!(settings.permissions["https://news.test"].keys().collect::<Vec<_>>(), ["camera"]);
        settings.permissions.clear();
        set_site(&mut settings, site, true, true);
        assert!(settings.permissions.is_empty());

        // On for one site while the browser is light, or the setting is off.
        set_site(&mut settings, site, true, false);
        assert!(wanted(&settings, site, false, false) && !wanted(&settings, other, false, false));
        settings.dark_pages = DarkPages::Off;
        assert!(wanted(&settings, site, true, false) && !wanted(&settings, other, true, false));
        settings.dark_pages = DarkPages::Always;
        assert!(wanted(&settings, other, false, false));
        set_site(&mut settings, site, true, false);
        assert!(settings.permissions.is_empty(), "what the setting says already is not kept");
        set_site(&mut settings, "about:blank", false, false);
        assert!(settings.permissions.is_empty());
    }

    const LIGHT: &str = "<!doctype html><title>light</title><body style='margin:0;background:#fff;color:#111'><p>Text</p>
        <img id=picture src=/picture.png width=40 height=40><iframe id=inner src=/frame></iframe>";
    const FRAME: &str = "<!doctype html><title>frame</title><body style='background:#fafafa'>In a frame";
    const DARK: &str = "<!doctype html><title>dark</title><style>body { background: #151515; color: #eee }</style>Dark by itself";
    /// Dark by what it declares: WebKit draws it dark for a dark browser.
    const SCHEME: &str = "<!doctype html><meta name=color-scheme content='light dark'><title>scheme</title>Either";
    /// Light until its own script chooses otherwise, as with a dark switch.
    const LATE: &str = "<!doctype html><title>late</title><style>body.night { background: #101010; color: #eee }</style><body>Late
        <script>addEventListener('load', () => setTimeout(() => document.body.className = 'night', 400))</script>";

    /// Whether the page in the view is marked dark, and its frame if it has one.
    async fn darkened(view: &webkit6::WebView) -> String {
        js(view, "[document.documentElement, window.inner?.contentDocument.documentElement].filter(Boolean).map((e) => e.hasAttribute('r3d-dark')).join()").await
    }

    /// How light the top left of the page is drawn, from 0 to 1.
    async fn drawn(view: &webkit6::WebView) -> f64 {
        let picture = view.snapshot_future(webkit6::SnapshotRegion::Visible, webkit6::SnapshotOptions::NONE).await.unwrap();
        let mut pixels = vec![0u8; (picture.width() * picture.height() * 4) as usize];
        picture.download(&mut pixels, picture.width() as usize * 4);
        let at = (picture.width() as usize * 2 + 2) * 4;
        pixels[at..at + 3].iter().map(|c| *c as f64).sum::<f64>() / 765.0
    }

    #[gtk::test]
    #[ignore]
    fn light_pages_are_darkened_and_dark_ones_left_alone() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| match path {
            "/picture.png" => message.set_response(Some("image/png"), soup::MemoryUse::Copy, include_bytes!("../data/logo.png")),
            "/frame" => page(message, FRAME),
            "/dark" => page(message, DARK),
            "/scheme" => page(message, SCHEME),
            "/late" => page(message, LATE),
            "/bare" => page(message, "<!doctype html><title>bare</title>No colours named"),
            _ => page(message, LIGHT),
        });
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let load = async |browser: &Rc<Browser>, uri: String, title: &str| {
                browser.navigate(&uri);
                let view = browser.current_view().unwrap();
                until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == title)).await;
                view
            };
            let is = async |view: &webkit6::WebView, state: &str| {
                for _ in 0..100 {
                    if darkened(view).await == state {
                        return;
                    }
                    pause(50).await;
                }
                panic!("the page is not {state} but {}", darkened(view).await);
            };

            // The browser is dark, which pages are told; a light one is turned dark, frame and all.
            let view = load(&browser, format!("{base}/light"), "light").await;
            assert_eq!(js(&view, "matchMedia('(prefers-color-scheme: dark)').matches").await, "true");
            is(&view, "true,true").await;
            assert!(js(&view, "getComputedStyle(document.documentElement).filter").await.contains("invert"));
            assert!(js(&view, "getComputedStyle(picture).filter").await.contains("invert"), "pictures are turned back");
            // Page and frame are turned while the picture is put together, not while it is painted,
            // which took a page with frames far more memory and time.
            let composed = "[document, frames[0].document].map(d => getComputedStyle(d.documentElement).willChange) + ',' + getComputedStyle(document.querySelector('iframe')).willChange";
            assert_eq!(js(&view, composed).await, "filter,filter,filter");
            pause(500).await;
            assert!(drawn(&view).await < 0.2, "the page is still drawn light");
            testing::shot("dark-pages-page").await;

            // So is one that names no colour at all: white was behind it.
            load(&browser, format!("{base}/bare"), "bare").await;
            is(&view, "true").await;
            pause(500).await;
            assert!(drawn(&view).await < 0.2, "a page without colours is still drawn light");

            // Pages that are dark by themselves get nothing, even after the last look.
            for (path, title) in [("/dark", "dark"), ("/scheme", "scheme")] {
                load(&browser, format!("{base}{path}"), title).await;
                pause(2200).await;
                assert_eq!(darkened(&view).await, "false", "{path}");
            }
            assert!(drawn(&view).await < 0.3, "a page with a dark scheme is drawn dark by WebKit");
            // One that turns dark later is let go of.
            load(&browser, format!("{base}/late"), "late").await;
            is(&view, "false").await;
            assert_eq!(js(&view, "document.body.className").await, "night");

            // The site's switch acts at once, without loading the page again, and is remembered.
            load(&browser, format!("{base}/light"), "light").await;
            is(&view, "true,true").await;
            js(&view, "window.kept = 1").await;
            browser.toggle_dark_site();
            is(&view, "false,false").await;
            assert_eq!(js(&view, "window.kept").await, "1", "the page was loaded again");
            assert!(!app.settings.borrow().permissions[&base][KIND]);
            assert!(drawn(&view).await > 0.8);
            load(&browser, format!("{base}/frame"), "frame").await;
            pause(300).await;
            assert_eq!(darkened(&view).await, "false", "the next page of the site");
            load(&browser, format!("{other}/light"), "light").await;
            is(&view, "true,true").await;
            // And back on, with the switch under the lock.
            load(&browser, format!("{base}/light"), "light").await;
            let popover = gtk::Popover::new();
            let switch = site_row(&browser, &format!("{base}/light"), &popover).unwrap().last_child().and_downcast::<gtk::Switch>().unwrap();
            assert!(!switch.is_active());
            switch.set_active(true);
            // Its frame was loaded without the look, and follows when it is next loaded.
            is(&view, "true,false").await;
            assert!(app.settings.borrow().permissions.is_empty());
            load(&browser, format!("{base}/frame"), "frame").await;
            load(&browser, format!("{base}/light"), "light").await;
            is(&view, "true,true").await;

            // The setting: with a dark theme, always, or never.
            app.change(|s| s.scheme = Scheme::Light);
            is(&view, "false,false").await;
            app.change(|s| s.dark_pages = DarkPages::Always);
            is(&view, "true,true").await;
            app.change(|s| s.dark_pages = DarkPages::Off);
            is(&view, "false,false").await;
            load(&browser, format!("{base}/frame"), "frame").await;
            assert_eq!(js(&view, "typeof r3dDark").await, "undefined", "pages cannot reach the code");
            let world = view.evaluate_javascript_future("typeof r3dDark", Some(WORLD), None).await.unwrap().to_str();
            assert_eq!(world, "undefined", "nothing runs while the setting is off");

            // A picture opened alone stays as it is; a private window follows the setting alone.
            app.change(|s| s.dark_pages = DarkPages::Always);
            browser.navigate(&format!("{base}/picture.png"));
            until("the picture", || !view.is_loading() && view.uri().is_some_and(|u| u.ends_with(".png"))).await;
            pause(500).await;
            assert_eq!(darkened(&view).await, "false");
            app.change(|s| set_site(s, &base, false, false));
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            let hidden = load(&private, format!("{base}/light"), "light").await;
            is(&hidden, "true,true").await;
            assert!(site_row(&private, &base, &popover).is_none());
            private.window.close();
            app.change(|s| set_site(s, &base, true, false));

            // The setting is found by the search of the settings, and the site under the lock.
            app.change(|s| s.dark_pages = DarkPages::WithDarkTheme);
            let prefs = crate::preferences::open(&browser, "general");
            prefs.find("dark pages");
            assert_eq!(prefs.page().as_deref(), Some("appearance"));
            for (scheme, name) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                testing::shot(&format!("dark-pages-settings-{name}")).await;
            }
            prefs.window.close();
            pause(300).await;
            load(&browser, format!("{base}/light"), "light").await;
            browser.urlbar().entry.emit_by_name::<()>("icon-press", &[&gtk::EntryIconPosition::Primary]);
            for (scheme, name) in [(Scheme::Light, "light"), (Scheme::Dark, "dark")] {
                app.change(|s| s.scheme = scheme);
                testing::shot(&format!("dark-pages-site-{name}")).await;
            }
        });
    }
}
