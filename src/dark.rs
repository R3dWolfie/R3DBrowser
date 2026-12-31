//! Dark pages: light sites shown dark, in the tabs of this version. What decides, and what runs in
//! the pages, is in `core/src/dark.rs`.
use crate::browser::{Browser, Tab};
use crate::passwords;
use adw::prelude::*;
use gtk::gio;
use gtk::glib::{self, clone};
#[cfg(test)]
pub use r3dbrowser_core::dark::KIND;
pub use r3dbrowser_core::dark::{set_site, wanted};
use r3dbrowser_core::dark::{STYLE, source};
use std::cell::OnceCell;
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{UserContentInjectedFrames, UserScript, UserScriptInjectionTime, UserStyleLevel, UserStyleSheet};

/// Isolated script world, so pages cannot reach the code that darkens them.
const WORLD: &str = "r3dbrowser-dark";

/// The look of the pages that `dark.js` has marked: with what WebKitGTK needs to have the colours
/// right, and another way to turn pictures back where a graphics card draws.
fn style(card: bool) -> &'static str {
    const PROCESSOR: &str = concat!(include_str!("dark.css"), include_str!("dark-layers.css"));
    const CARD: &str = concat!(include_str!("dark.css"), include_str!("dark-layers.css"), include_str!("dark-card.css"));
    debug_assert!(PROCESSOR.starts_with(STYLE));
    if card { CARD } else { PROCESSOR }
}

/// Whether a driver is of a graphics card, and not of a screen that a virtual machine makes up.
fn draws(driver: &str) -> bool {
    !["vmwgfx", "vboxvideo", "qxl", "virtio", "hyperv", "bochs", "cirrus", "vgem", "vkms", "simple"].iter().any(|made_up| driver.contains(made_up))
}

/// Whether a graphics card draws the pages: one that programs may draw on, with a driver that can.
fn card() -> bool {
    #[cfg(test)]
    if tests::CARD.get() {
        return true;
    }
    let software = std::env::var("LIBGL_ALWAYS_SOFTWARE").is_ok_and(|on| !["", "0", "false"].contains(&on.as_str()));
    let driver = |node: std::fs::DirEntry| {
        let link = std::path::Path::new("/sys/class/drm").join(node.file_name()).join("device/driver");
        let driver = std::fs::read_link(link).ok()?;
        node.file_name().to_string_lossy().starts_with("renderD").then(|| driver.file_name().map(|name| name.to_string_lossy().into_owned()))?
    };
    !software && std::fs::read_dir("/dev/dri").into_iter().flatten().flatten().filter_map(driver).any(|driver| draws(&driver))
}

thread_local!(static INJECTED: OnceCell<(UserScript, UserStyleSheet)> = const { OnceCell::new() });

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
                (script, UserStyleSheet::new(style(card()), frames, UserStyleLevel::User, &pages, &[]))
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
    use crate::settings::{DarkPages, Scheme};
    use crate::testing::{self, js, page, pause, serve, until};

    const LIGHT: &str = "<!doctype html><title>light</title><body style='margin:0;background:#fff;color:#111'><p>Text</p>
        <img id=picture src=/picture.png width=40 height=40><iframe id=inner src=/frame></iframe>
        <div id=behind style='width:20px;height:20px;background:url(/picture.png)'><img id=within src=/picture.png width=9 height=9></div>
        <input type=color value='#bc4945' style='position:fixed;right:0;bottom:0;width:200px;height:200px'>";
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

    /// Red, green and blue as drawn so far from the lower right corner of the page.
    async fn colour(view: &webkit6::WebView, from: usize) -> [u8; 3] {
        let picture = view.snapshot_future(webkit6::SnapshotRegion::Visible, webkit6::SnapshotOptions::NONE).await.unwrap();
        let (width, height) = (picture.width() as usize, picture.height() as usize);
        let mut pixels = vec![0u8; width * height * 4];
        picture.download(&mut pixels, width * 4);
        let at = ((height - from) * width - from) * 4;
        [pixels[at + 2], pixels[at + 1], pixels[at]]
    }

    /// How light the top left of the page is drawn, from 0 to 1.
    async fn drawn(view: &webkit6::WebView) -> f64 {
        let picture = view.snapshot_future(webkit6::SnapshotRegion::Visible, webkit6::SnapshotOptions::NONE).await.unwrap();
        let mut pixels = vec![0u8; (picture.width() * picture.height() * 4) as usize];
        picture.download(&mut pixels, picture.width() as usize * 4);
        let at = (picture.width() as usize * 2 + 2) * 4;
        pixels[at..at + 3].iter().map(|c| *c as f64).sum::<f64>() / 765.0
    }

    thread_local!(pub static CARD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

    /// What WebKit puts together by itself keeps its colours on the screen: 3D, frames that are
    /// dark already and, with a graphics card, pictures. WebKit used the filter of such a thing in
    /// place of the page's, which no snapshot of the page showed.
    async fn colours_on_screen(card: bool) {
        const PARTS: &str = "<!doctype html><title>parts</title><style>* { margin: 0 } body { background: #fff } body > * { position: absolute; top: 0; width: 100px; height: 100px; border: 0 }</style>
            <div style='left:0;background:#fd0'></div><canvas id=deep width=100 height=100 style='left:120px'></canvas>
            <iframe src=/dark-yellow style='left:240px'></iframe><canvas id=flat width=100 height=100 style='left:360px'></canvas>
            <iframe src=/light-yellow style='left:480px'></iframe><img src=/yellow.svg style='left:600px'>
            <script>
            const gl = deep.getContext('webgl'), flatly = flat.getContext('2d');
            (function draw() { gl.clearColor(1, .866, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); requestAnimationFrame(draw); })();
            flatly.fillStyle = '#fd0'; flatly.fillRect(0, 0, 100, 100);
            </script>";
        CARD.set(card);
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| match path {
            "/dark-yellow" => page(message, "<!doctype html><body style='margin:0;background:#101010'><div style='width:50px;height:100px;background:#fd0'>"),
            "/light-yellow" => page(message, "<!doctype html><body style='margin:0;background:#fff'><div style='width:50px;height:100px;background:#fd0'>"),
            "/yellow.svg" => message.set_response(
                Some("image/svg+xml"),
                soup::MemoryUse::Copy,
                b"<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'><rect width='100' height='100' fill='#fd0'/></svg>",
            ),
            _ => page(message, PARTS),
        });
        let app = testing::app(data.path()).await;
        let browser = app.front();
        browser.navigate(&base);
        let view = browser.current_view().unwrap();
        until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "parts")).await;
        // Turned with the page, a yellow is brown; turned back, it is yellow again, if a pale one.
        let (brown, yellow) = (|c: [u8; 3]| c[0] < 140 && c[1] < 100 && c[2] < 60, |c: [u8; 3]| c[0] > 190 && c[1] > 150);
        let (dark, places) = (|c: [u8; 3]| c.iter().all(|part| *part < 50), [(50, 50), (170, 50), (265, 50), (315, 50), (410, 50), (505, 50), (555, 50), (650, 50), (900, 300)]);
        let mut seen = vec![];
        for _ in 0..60 {
            pause(150).await;
            seen = match testing::on_screen(&view, &places) {
                Some(colours) => colours,
                None => continue,
            };
            let right = brown(seen[0]) && yellow(seen[1]) && yellow(seen[2]) && dark(seen[3]) && yellow(seen[4]) && brown(seen[5]) && dark(seen[6]) && yellow(seen[7]) && dark(seen[8]);
            if right {
                return;
            }
        }
        panic!("a box, 3D, a dark frame's yellow and its black, a canvas, a light frame's yellow and its white, a picture, the page: {seen:?}");
    }

    #[test]
    fn a_made_up_card_does_not_draw() {
        assert!(["amdgpu", "nvidia", "i915", "xe", "nouveau", "msm"].iter().all(|driver| draws(driver)));
        assert!(!["virtio-pci", "virtio_gpu", "qxl", "vmwgfx", "simple-framebuffer"].iter().any(|driver| draws(driver)));
    }

    #[gtk::test]
    #[ignore]
    fn what_is_drawn_apart_keeps_its_colours() {
        glib::MainContext::default().block_on(colours_on_screen(false));
    }

    #[gtk::test]
    #[ignore]
    fn what_is_drawn_apart_keeps_its_colours_with_a_card() {
        glib::MainContext::default().block_on(colours_on_screen(true));
    }

    /// A site's name in dark letters on nothing would be dark on dark, were it turned back like a photograph.
    #[gtk::test]
    #[ignore]
    fn dark_ink_stays_readable() {
        let data = tempfile::tempdir().unwrap();
        let drawing = |inside: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' width='120' height='40'>{inside}</svg>");
        let (_server, base, _) = serve(move |path, message| {
            let picture = match path {
                "/name.svg" => drawing("<text x='4' y='28' font-size='26' fill='#111'>Name</text>"),
                "/blue.svg" => drawing("<text x='4' y='28' font-size='26' fill='#024'>Na<tspan fill='#05a'>me</tspan></text>"),
                "/light.svg" => drawing("<text x='4' y='28' font-size='26' fill='#fc3'>Name</text>"),
                "/night.svg" => drawing("<rect width='120' height='40' fill='#123'/>"),
                "/shades.svg" => drawing("<linearGradient id='g'><stop stop-color='#000'/><stop offset='1' stop-color='#666'/></linearGradient><ellipse cx='60' cy='20' rx='40' ry='14' fill='url(#g)'/>"),
                _ => {
                    let other = "http://localhost:".to_string() + message.uri().unwrap().port().to_string().as_str();
                    let images = ["/name.svg", "/blue.svg", "/light.svg", "/night.svg", "/shades.svg"].map(|image| format!("<img src='{image}'>")).concat();
                    return page(message, &format!("<!doctype html><title>ink</title><body style='background:#fff'>{images}<img src='{other}/name.svg'>"));
                }
            };
            message.set_response(Some("image/svg+xml"), soup::MemoryUse::Copy, picture.as_bytes());
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&base);
            let view = browser.current_view().unwrap();
            until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "ink")).await;
            let ink = "[...document.images].map(image => image.hasAttribute('r3d-ink') && getComputedStyle(image).filter === 'none' ? 'ink' : '-').join(' ')";
            assert_eq!(js(&view, ink).await, "ink ink - - - -");
            // One that takes the place of another, and one that comes later.
            js(&view, "document.images[2].src = '/name.svg'; document.images[0].src = '/light.svg'; const more = new Image(); more.src = '/blue.svg'; document.body.append(more)").await;
            for _ in 0..40 {
                if js(&view, ink).await == "- ink ink - - - ink" {
                    break;
                }
                pause(50).await;
            }
            assert_eq!(js(&view, ink).await, "- ink ink - - - ink");
            testing::shot("dark-ink").await;
        });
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
            assert!(js(&view, "getComputedStyle(behind).filter").await.contains("invert"), "one behind an element too");
            assert_eq!(js(&view, "getComputedStyle(within).filter").await, "none", "once is enough");
            // One that a script adds, soon after: a click, or a scroll, is a hint that something came.
            js(&view, "const more = behind.cloneNode(); more.id = 'more'; more.removeAttribute('r3d-picture'); document.body.append(more); document.body.click()").await;
            for _ in 0..40 {
                if js(&view, "getComputedStyle(more).filter").await.contains("invert") {
                    break;
                }
                pause(100).await;
            }
            assert!(js(&view, "getComputedStyle(more).filter").await.contains("invert"), "one that came later");
            js(&view, "more.style.background = ''; document.body.click()").await;
            pause(1300).await;
            assert_eq!(js(&view, "getComputedStyle(more).filter").await, "none", "one that is gone");
            // The page is turned while the picture is put together, not while it is painted, which took
            // far more memory and time. Its frame is turned with it, and not back and around again.
            let composed = "[document, frames[0].document].map(d => getComputedStyle(d.documentElement).willChange) + ',' + getComputedStyle(inner).willChange";
            assert_eq!(js(&view, composed).await, "filter,auto,auto");
            pause(500).await;
            assert!(drawn(&view).await < 0.2, "the page is still drawn light");
            testing::shot("dark-pages-page").await;
            let drawn_as = colour(&view, 100).await;
            assert!(drawn_as.iter().zip([0xbc, 0x49, 0x45]).all(|(is, wanted)| is.abs_diff(wanted) < 12), "the colour that was picked is drawn as {drawn_as:?}");

            // A frame that is dark by itself is turned back, and a light one after it is not.
            let frame = "getComputedStyle(inner).filter + ' ' + getComputedStyle(inner).willChange";
            js(&view, "inner.src = '/dark'").await;
            is(&view, "true,false").await;
            assert_eq!(js(&view, frame).await, "invert(1) hue-rotate(180deg) filter");
            js(&view, "inner.src = '/frame'").await;
            is(&view, "true,true").await;
            assert_eq!(js(&view, frame).await, "none auto");
            // The page turns dark by itself: its light frame is on its own then, and turns itself.
            js(&view, "document.body.style.background = '#111'").await;
            is(&view, "false,true").await;
            assert_eq!(js(&view, composed).await, "auto,filter,auto");
            js(&view, "document.body.style.background = '#fff'").await;
            is(&view, "true,true").await;
            assert_eq!(js(&view, composed).await, "filter,auto,auto");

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
