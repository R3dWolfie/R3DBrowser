//! Autoplay: whether a page may start video and sound by itself. WebKit enforces it; here it is
//! told what holds for the site a tab is going to. A click on a video always plays it.
use crate::browser::Browser;
use crate::passwords;
use crate::settings::{Autoplay, Settings};
use adw::prelude::*;
use gtk::glib::{self, clone};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{AutoplayPolicy, NavigationPolicyDecision, PolicyDecision, PolicyDecisionType, WebsitePolicies};

/// The name of a site's own answer in `Settings::permissions`.
pub const KIND: &str = "autoplay";

pub const CHOICES: &[(&str, Autoplay)] = &[("Allow all", Autoplay::Allow), ("Block audio", Autoplay::BlockAudio), ("Block all", Autoplay::BlockAll)];

/// What holds for a page at `uri`: the site's own answer, or else the setting. A private window
/// does not use what is remembered for sites.
pub fn policy(settings: &Settings, uri: &str, private: bool) -> Autoplay {
    let origin = passwords::origin(uri).filter(|_| !private);
    let site = origin.and_then(|origin| settings.permissions.get(&origin)?.get(KIND).copied());
    match site {
        Some(true) => Autoplay::Allow,
        // Blocked for this site while the setting allows everything: as the default does.
        Some(false) if settings.autoplay == Autoplay::Allow => Autoplay::BlockAudio,
        _ => settings.autoplay,
    }
}

/// Lets a navigation go on with the autoplay rule of the site it goes to. Returns whether the
/// decision was made here. WebKit blocks audio by itself, so that choice costs nothing.
pub fn decide(browser: &Browser, decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
    if kind != PolicyDecisionType::NavigationAction {
        return false;
    }
    let action = decision.downcast_ref::<NavigationPolicyDecision>().and_then(|d| d.navigation_action());
    let Some(uri) = action.and_then(|a| a.request()).and_then(|r| r.uri()) else { return false };
    let policy = match policy(&browser.app.settings.borrow(), &uri, browser.private) {
        Autoplay::Allow => AutoplayPolicy::Allow,
        Autoplay::BlockAudio => return false,
        Autoplay::BlockAll => AutoplayPolicy::Deny,
    };
    decision.use_with_policies(&WebsitePolicies::builder().autoplay(policy).build());
    true
}

/// Remembers whether the site at `uri` may play by itself. An answer that says what the setting
/// says already is not kept.
pub fn set_site(settings: &mut Settings, uri: &str, allow: bool) {
    let Some(origin) = passwords::origin(uri) else { return };
    if allow == (settings.autoplay == Autoplay::Allow) {
        if let Some(site) = settings.permissions.get_mut(&origin) {
            site.remove(KIND);
            if site.is_empty() {
                settings.permissions.remove(&origin);
            }
        }
    } else {
        settings.permissions.entry(origin).or_default().insert(KIND.into(), allow);
    }
}

/// The line in the panel under the address bar's lock that allows autoplay on the site shown.
pub fn site_row(browser: &Rc<Browser>, uri: &str, popover: &gtk::Popover) -> Option<gtk::Box> {
    passwords::origin(uri).filter(|_| !browser.private)?;
    let allowed = policy(&browser.app.settings.borrow(), uri, false) == Autoplay::Allow;
    let switch = gtk::Switch::builder().active(allowed).valign(gtk::Align::Center).build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&gtk::Label::builder().label("Autoplay on this site").xalign(0.0).hexpand(true).build());
    line.append(&switch);
    let uri = uri.to_string();
    switch.connect_active_notify(clone!(
        #[weak]
        browser,
        #[weak]
        popover,
        move |switch| {
            browser.app.change(|s| set_site(s, &uri, switch.is_active()));
            // The rule is the page's from when it loaded.
            browser.with_view(|view| view.reload());
            popover.popdown();
        }
    ));
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, Input, page, pause, serve, until};

    #[test]
    fn a_site_can_differ_from_the_setting() {
        let mut settings = Settings::default();
        let (site, other) = ("https://video.test/watch?v=1", "https://other.test/");
        assert_eq!(policy(&settings, site, false), Autoplay::BlockAudio, "the default");
        set_site(&mut settings, site, true);
        assert_eq!(settings.permissions["https://video.test"][KIND], true);
        assert_eq!(policy(&settings, site, false), Autoplay::Allow);
        assert_eq!(policy(&settings, other, false), Autoplay::BlockAudio);
        assert_eq!(policy(&settings, "http://video.test/", false), Autoplay::BlockAudio, "another origin");
        assert_eq!(policy(&settings, site, true), Autoplay::BlockAudio, "a private window uses nothing remembered");
        // Switching it off again leaves nothing behind, nor takes the site's other answers along.
        settings.permissions.get_mut("https://video.test").unwrap().insert("camera".into(), true);
        set_site(&mut settings, site, false);
        assert_eq!(settings.permissions["https://video.test"].keys().collect::<Vec<_>>(), ["camera"]);
        settings.permissions.clear();
        set_site(&mut settings, site, false);
        assert!(settings.permissions.is_empty());

        settings.autoplay = Autoplay::Allow;
        set_site(&mut settings, site, false);
        assert_eq!(policy(&settings, site, false), Autoplay::BlockAudio);
        assert_eq!(policy(&settings, other, false), Autoplay::Allow);
        settings.autoplay = Autoplay::BlockAll;
        assert_eq!(policy(&settings, site, false), Autoplay::BlockAll);
        set_site(&mut settings, site, true);
        assert_eq!(policy(&settings, site, false), Autoplay::Allow);
        assert_eq!(policy(&settings, "about:blank", false), Autoplay::BlockAll);
    }

    /// Half a minute of silence, as a sound file: to WebKit it is media with sound.
    fn silence() -> Vec<u8> {
        let (rate, seconds) = (8000u32, 30);
        let size = rate * seconds;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + size).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        // 16 bytes of format: plain samples, one channel, eight bits each.
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(8u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(size.to_le_bytes());
        wav.resize(wav.len() + size as usize, 0x80);
        wav
    }

    /// Three players: one with sound and one muted that start by themselves, and one that a
    /// click starts. The title says which are playing; asking the page with a script would count
    /// as the user touching it.
    const PLAYERS: &str = "<!doctype html><title>loading</title><body style='margin:0'>
        <video id=loud autoplay loop src=/silence.wav></video>
        <video id=muted autoplay loop muted src=/silence.wav></video>
        <video id=clicked loop src=/silence.wav></video>
        <button style='position:fixed;inset:0;width:100%;height:100%' onclick='clicked.play()'>Play</button>
        <script>setInterval(() => document.title = [loud, muted, clicked].map((v) => v.currentTime > 0 && !v.paused ? 'plays' : 'waits').join(), 100)</script>";

    fn players() -> (soup::Server, String) {
        let (server, base, _) = serve(|path, message| {
            if path == "/silence.wav" {
                message.set_response(Some("audio/wav"), soup::MemoryUse::Copy, &silence());
            } else {
                page(message, PLAYERS);
            }
        });
        (server, base)
    }

    /// Loads the players in the tab in front and says which play after a while.
    async fn playing(browser: &Rc<Browser>, uri: &str) -> String {
        browser.navigate(uri);
        let view = browser.current_view().unwrap();
        until("the players", || !view.is_loading() && view.title().is_some_and(|t| t.contains(','))).await;
        pause(2500).await;
        view.title().unwrap().into()
    }

    #[gtk::test]
    #[ignore]
    fn sound_waits_for_a_click_and_silence_plays() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base) = players();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            assert_eq!(playing(&browser, &base).await, "waits,plays,waits");
            let view = browser.current_view().unwrap();
            Input::new().click(view.upcast_ref(), 1, &[]);
            until("the clicked one to play", || view.title().is_some_and(|t| t == "waits,plays,plays")).await;
        });
    }

    #[gtk::test]
    #[ignore]
    fn autoplay_follows_the_setting_and_the_site() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base) = players();
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.change(|s| s.autoplay = Autoplay::BlockAll);
            assert_eq!(playing(&browser, &base).await, "waits,waits,waits");
            // A click still plays.
            let view = browser.current_view().unwrap();
            Input::new().click(view.upcast_ref(), 1, &[]);
            until("the clicked one to play", || view.title().is_some_and(|t| t == "waits,waits,plays")).await;

            // The switch under the lock allows one site, and loads its page again.
            let popover = gtk::Popover::new();
            let row = site_row(&browser, &base, &popover).unwrap();
            let switch = row.last_child().and_downcast::<gtk::Switch>().unwrap();
            assert!(!switch.is_active());
            switch.set_active(true);
            until("the page to load again", || view.title().is_some_and(|t| t == "plays,plays,waits")).await;
            assert_eq!(playing(&browser, &other).await, "waits,waits,waits", "another site");
            assert!(site_row(&browser, &base, &popover).unwrap().last_child().and_downcast::<gtk::Switch>().unwrap().is_active());

            app.change(|s| s.autoplay = Autoplay::Allow);
            assert_eq!(playing(&browser, &other).await, "plays,plays,waits");
            app.change(|s| set_site(s, &other, false));
            assert_eq!(playing(&browser, &other).await, "waits,plays,waits");
            // A private window goes by the setting alone, and offers no switch.
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            assert_eq!(playing(&private, &other).await, "plays,plays,waits");
            assert!(site_row(&private, &other, &popover).is_none());
            private.window.close();

            // The setting is found by the search of the settings, and the site under the lock.
            let prefs = crate::preferences::open(&browser, "general");
            prefs.find("autoplay");
            assert_eq!(prefs.page().as_deref(), Some("privacy"));
            for (scheme, name) in [(crate::settings::Scheme::Dark, "dark"), (crate::settings::Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                testing::shot(&format!("autoplay-settings-{name}")).await;
            }
            prefs.window.close();
            pause(300).await;
            browser.urlbar().entry.emit_by_name::<()>("icon-press", &[&gtk::EntryIconPosition::Primary]);
            for (scheme, name) in [(crate::settings::Scheme::Light, "light"), (crate::settings::Scheme::Dark, "dark")] {
                app.change(|s| s.scheme = scheme);
                testing::shot(&format!("autoplay-site-{name}")).await;
            }
        });
    }

    /// A tab on a real page that tells what its videos are doing and where the first thing matching
    /// `selector` is. The page says so itself every 200 ms: asking it with a script would count as
    /// the user touching it, after which WebKit lets more play. Muted as a tab, which the page
    /// cannot see, so that tests make no noise.
    fn watched(browser: &Rc<Browser>, uri: &str, selector: &str) -> (webkit6::WebView, Rc<std::cell::RefCell<serde_json::Value>>) {
        const PROBE: &str = "if (top === self) setInterval(() => {
            const r = document.querySelector('SELECTOR')?.getBoundingClientRect();
            const videos = [...document.querySelectorAll('video')].filter((v) => v.src);
            webkit.messageHandlers.probe.postMessage(JSON.stringify({
                at: location.href, x: r ? r.x + r.width / 2 : -1, y: r ? r.y + r.height / 2 : -1,
                loaded: videos.length > 0, plays: videos.some((v) => !v.paused && !v.muted && v.currentTime > 0.3),
            }));
        }, 200)";
        browser.open("", true);
        browser.navigate("about:blank");
        let view = browser.current_view().unwrap();
        view.set_is_muted(true);
        let content = view.user_content_manager().unwrap();
        content.register_script_message_handler("probe", None);
        let (frames, time) = (webkit6::UserContentInjectedFrames::TopFrame, webkit6::UserScriptInjectionTime::End);
        content.add_script(&webkit6::UserScript::new(&PROBE.replace("SELECTOR", selector), frames, time, &[], &[]));
        let seen: Rc<std::cell::RefCell<serde_json::Value>> = Rc::default();
        content.connect_script_message_received(Some("probe"), {
            let seen = seen.clone();
            move |_, value| drop(seen.replace(serde_json::from_str(&value.to_str()).unwrap_or_default()))
        });
        view.load_uri(uri);
        (view, seen)
    }

    /// YouTube's videos never start on GitHub's machines, so these tests only mean something elsewhere.
    fn on_ci() -> bool {
        let yes = std::env::var_os("CI").is_some();
        if yes {
            eprintln!("skipped on CI: YouTube plays no video there");
        }
        yes
    }

    /// Real sites take their time.
    async fn slowly(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..600 {
            if done() {
                return;
            }
            pause(100).await;
        }
        panic!("timed out waiting for: {what}");
    }

    /// Moves the mouse to where the page says the thing it was asked about is.
    fn point(mouse: &Input, browser: &Browser, view: &webkit6::WebView, seen: &serde_json::Value) {
        let place = gtk::graphene::Point::new(seen["x"].as_f64().unwrap() as f32, seen["y"].as_f64().unwrap() as f32);
        let (at, (dx, dy)) = (view.compute_point(&browser.window, &place).unwrap(), browser.window.surface_transform());
        mouse.move_to(at.x() + dx as f32, at.y() + dy as f32);
    }

    fn click(mouse: &Input, button: u32) {
        mouse.send_button(button, true);
        mouse.send_button(button, false);
    }

    /// YouTube Shorts with everything blocked: a click plays, and from then on scrolling to the
    /// next video starts it. Allowed for the site, they play unasked.
    #[gtk::test]
    #[ignore]
    fn shorts_play_after_a_click_and_then_as_they_are_scrolled_to() {
        if on_ci() {
            return;
        }
        const SHORTS: &str = "https://www.youtube.com/shorts/";
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.change(|s| s.autoplay = Autoplay::BlockAll);
            let (view, seen) = watched(&browser, SHORTS, "#shorts-player");
            slowly("a short", || seen.borrow()["loaded"] == true && seen.borrow()["at"].as_str().is_some_and(|at| at.len() > SHORTS.len())).await;
            pause(6000).await;
            assert_eq!(seen.borrow()["plays"], false, "it started by itself");
            let mouse = Input::new();
            point(&mouse, &browser, &view, &seen.borrow());
            pause(500).await;
            click(&mouse, 1);
            slowly("the clicked short to play", || seen.borrow()["plays"] == true).await;
            for _ in 0..2 {
                let before = seen.borrow()["at"].clone();
                click(&mouse, 5); // One notch of the wheel.
                slowly("the next short to play", || seen.borrow()["at"] != before && seen.borrow()["plays"] == true).await;
            }

            app.change(|s| set_site(s, SHORTS, true));
            let (_view, seen) = watched(&browser, SHORTS, "#shorts-player");
            slowly("a short to play by itself", || seen.borrow()["plays"] == true).await;
        });
    }

    /// A video chosen with a click plays, though its page is opened by YouTube's scripts some time
    /// after the click.
    #[gtk::test]
    #[ignore]
    fn a_video_clicked_on_youtube_plays() {
        if on_ci() {
            return;
        }
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let (view, seen) = watched(&browser, "https://www.youtube.com/results?search_query=big+buck+bunny", "ytd-video-renderer a#thumbnail");
            slowly("the videos found", || seen.borrow()["x"].as_f64().is_some_and(|x| x > 0.0)).await;
            pause(3000).await;
            assert_eq!(seen.borrow()["plays"], false);
            let mouse = Input::new();
            point(&mouse, &browser, &view, &seen.borrow());
            pause(500).await;
            click(&mouse, 1);
            slowly("the video to play", || seen.borrow()["at"].as_str().is_some_and(|at| at.contains("/watch")) && seen.borrow()["plays"] == true).await;
        });
    }
}
