//! Fingerprinting protection: a site should not recognise this computer by how it draws, sounds
//! and is set up. WebKit already names the same graphics card and at most eight processors to
//! everyone. `src/fingerprint.js` does the rest in the page: a little noise in what is read back
//! from a canvas, from WebGL and from audio, and a common screen size.
//!
//! The noise comes from a seed that belongs to one site for one run of the browser. It is made
//! here from the site's name and a key that exists only in memory, and a tab's pages get the
//! script with the seed of the site the tab shows. So a site sees the same answers all session,
//! another site sees others, and no page ever holds anything that would name the user elsewhere.
//! Each private window and each container has seeds of its own, or the noise itself would tell
//! a site that its visitor there is the one it knows from a normal tab.
use crate::browser::{Browser, Tab};
use crate::passwords;
use crate::settings::{Fingerprinting, Settings};
use adw::prelude::*;
use gtk::glib::{self, clone};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::rc::Rc;
use std::sync::OnceLock;
use webkit6::prelude::*;
use webkit6::{UserContentInjectedFrames, UserScript, UserScriptInjectionTime};

/// The name of a site's own answer in `Settings::permissions`: `true` where it is switched off.
pub const KIND: &str = "fingerprinting";

pub const CHOICES: &[(&str, Fingerprinting)] = &[("Standard", Fingerprinting::Standard), ("Off", Fingerprinting::Off)];

/// What every seed of this run is made from. New each start and never written anywhere, so
/// nothing links one session's answers to the next.
fn session_key() -> &'static [u8; 32] {
    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    KEY.get_or_init(|| {
        let mut key = [0; 32];
        getrandom::fill(&mut key).expect("the system has no random numbers");
        key
    })
}

/// The site a page at `uri` belongs to: the part of its host that someone registered, so that
/// `www.example.com` and `login.example.com` are one site and `a.github.io` and `b.github.io`
/// are two. An address in numbers is its own site. Empty for what is not on the web.
pub fn site(uri: &str) -> String {
    let Ok(url) = url::Url::parse(uri) else { return String::new() };
    match url.host() {
        Some(_) if !matches!(url.scheme(), "http" | "https") => String::new(),
        Some(url::Host::Domain(name)) => psl::domain_str(name).unwrap_or(name).to_string(),
        // Written as a page sees its own host, an IPv6 address in brackets.
        Some(address) => address.to_string(),
        None => String::new(),
    }
}

/// Where a tab's cookies live: its private window, its container, or with everyone else's. No
/// two private windows of a run share a number.
fn scope(browser: &Browser, tab: &Tab) -> String {
    match tab.container.get() {
        _ if browser.private => format!("private {}", browser.window.id()),
        Some(container) => format!("container {container}"),
        None => String::new(),
    }
}

/// The seed of `site` in `scope` under `key`. Never zero, which the script takes for "none".
fn seed(key: &[u8], scope: &str, site: &str) -> u32 {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any length is a key");
    // A line break is in no scope and no host, so no two pairs make the same text.
    mac.update(format!("{scope}\n{site}").as_bytes());
    let bytes = mac.finalize().into_bytes();
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) | 1
}

/// Whether pages of the site at `uri` are protected. A private window always is: it neither
/// follows the setting when that is off nor uses what is remembered for sites.
pub fn protects(settings: &Settings, uri: &str, private: bool) -> bool {
    let off_here = || passwords::origin(uri).and_then(|origin| settings.permissions.get(&origin)?.get(KIND).copied()) == Some(true);
    private || (settings.fingerprinting != Fingerprinting::Off && !off_here())
}

/// Remembers whether the site at `uri` goes without protection.
pub fn set_site(settings: &mut Settings, uri: &str, off: bool) {
    let Some(origin) = passwords::origin(uri) else { return };
    if off {
        settings.permissions.entry(origin).or_default().insert(KIND.into(), true);
    } else if let Some(site) = settings.permissions.get_mut(&origin) {
        site.remove(KIND);
        if site.is_empty() {
            settings.permissions.remove(&origin);
        }
    }
}

/// What a tab's view was given.
pub struct Installed {
    site: String,
    seed: u32,
    script: UserScript,
}

fn script(site: &str, seed: u32) -> UserScript {
    let source = format!("({})({}, {seed})", include_str!("fingerprint.js"), serde_json::json!(site));
    UserScript::new(&source, UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start, &[], &[])
}

/// Gives the documents `tab` makes from now on the script of the site at `uri`, or none where
/// protection is off. Called as the tab's view is made and when the answer of a new page
/// arrives: before the page itself, and when the address it really has is known. Costs nothing
/// while the tab stays on one site.
pub fn update(browser: &Browser, tab: &Tab, uri: &str) {
    if tab.extension.borrow().is_some() {
        return;
    }
    let Some(content) = tab.view().and_then(|view| view.user_content_manager()) else { return };
    let wanted = protects(&browser.app.settings.borrow(), uri, browser.private).then(|| {
        let site = site(uri);
        (seed(session_key(), &scope(browser, tab), &site), site)
    });
    if tab.fingerprint.borrow().as_ref().map(|had| (had.seed, &had.site)) == wanted.as_ref().map(|(seed, site)| (*seed, site)) {
        return;
    }
    if let Some(old) = tab.fingerprint.take() {
        content.remove_script(&old.script);
    }
    if let Some((seed, site)) = wanted {
        let script = script(&site, seed);
        content.add_script(&script);
        tab.fingerprint.replace(Some(Installed { site, seed, script }));
    }
}

/// The line in the panel under the address bar's lock that switches protection off for the site
/// shown, for a site that breaks. Not in a private window, which is always protected.
pub fn site_row(browser: &Rc<Browser>, uri: &str, popover: &gtk::Popover) -> Option<gtk::Box> {
    passwords::origin(uri).filter(|_| !browser.private && browser.app.settings.borrow().fingerprinting != Fingerprinting::Off)?;
    let on = protects(&browser.app.settings.borrow(), uri, false);
    let switch = gtk::Switch::builder().active(on).valign(gtk::Align::Center).build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&gtk::Label::builder().label("Fingerprinting protection on this site").xalign(0.0).hexpand(true).build());
    line.append(&switch);
    let uri = uri.to_string();
    switch.connect_active_notify(clone!(
        #[weak]
        browser,
        #[weak]
        popover,
        move |switch| {
            browser.app.change(|s| set_site(s, &uri, !switch.is_active()));
            // A page keeps what it was given when it loaded.
            browser.with_view(|view| view.reload());
            popover.popdown();
        }
    ));
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, js, page, pause, serve, until};
    use serde_json::Value;

    #[test]
    fn a_site_is_the_part_of_a_host_that_someone_registered() {
        assert_eq!(site("https://www.example.com/a?b"), "example.com");
        assert_eq!(site("https://login.example.co.uk:8443/"), "example.co.uk");
        assert_eq!(site("https://example.com"), "example.com");
        assert_eq!(site("https://alice.github.io/"), "alice.github.io", "everyone's pages on one host are not one site");
        assert_eq!(site("https://deep.alice.github.io/"), "alice.github.io");
        assert_eq!(site("http://localhost:8080/"), "localhost");
        assert_eq!(site("http://127.0.0.1:8080/"), "127.0.0.1");
        assert_eq!(site("http://[::1]:8080/"), "[::1]", "as a page reads its own host");
        assert_eq!(site("https://WWW.Example.COM/"), "example.com");
        for other in ["", "about:blank", "file:///home/someone/page.html", "data:text/html,hi", "r3d-extension://abc/page.html", "not an address"] {
            assert_eq!(site(other), "", "{other}");
        }
    }

    #[test]
    fn a_seed_belongs_to_one_site_and_one_session() {
        let (key, next) = ([7; 32], [8; 32]);
        assert_eq!(seed(&key, "", "example.com"), seed(&key, "", "example.com"), "the same all session");
        assert_ne!(seed(&key, "", "example.com"), seed(&key, "", "example.org"), "another site");
        assert_ne!(seed(&key, "", "example.com"), seed(&next, "", "example.com"), "another session");
        assert_ne!(seed(&key, "", "example.com"), seed(&key, "container 1", "example.com"), "a container");
        assert_ne!(seed(&key, "private 2", "example.com"), seed(&key, "private 3", "example.com"), "two private windows");
        // Fixed, so that a change to how seeds are made is noticed.
        assert_eq!(seed(&key, "", "example.com"), 0xcc59_7a7d);
        let seeds: std::collections::HashSet<u32> = (0..1000).map(|n| seed(&key, "", &format!("site{n}.test"))).collect();
        assert!(seeds.len() > 990, "seeds of different sites collide");
        assert!(seeds.iter().all(|seed| seed % 2 == 1), "never zero");
        assert_eq!(session_key(), session_key());
        assert_ne!(session_key(), &[0; 32]);
    }

    #[test]
    fn a_site_can_go_without_and_a_private_window_never_does() {
        let mut settings = Settings::default();
        let (site, other) = ("https://maps.test/place?q=1", "https://other.test/");
        assert!(protects(&settings, site, false), "on unless switched off");
        assert!(protects(&settings, "about:blank", false));
        set_site(&mut settings, site, true);
        assert!(settings.permissions["https://maps.test"][KIND]);
        assert!(!protects(&settings, site, false));
        assert!(protects(&settings, other, false));
        assert!(protects(&settings, "http://maps.test/", false), "another origin");
        assert!(protects(&settings, site, true), "a private window uses nothing remembered");
        // Switching it on again leaves nothing behind, nor takes the site's other answers along.
        settings.permissions.get_mut("https://maps.test").unwrap().insert("camera".into(), true);
        set_site(&mut settings, site, false);
        assert_eq!(settings.permissions["https://maps.test"].keys().collect::<Vec<_>>(), ["camera"]);
        settings.permissions.clear();
        set_site(&mut settings, site, true);
        set_site(&mut settings, site, false);
        assert!(settings.permissions.is_empty());

        settings.fingerprinting = Fingerprinting::Off;
        assert!(!protects(&settings, site, false));
        assert!(protects(&settings, site, true), "a private window is protected whatever the setting");
        // An older settings file has no word about it.
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.fingerprinting, Fingerprinting::Standard);
    }

    /// What tells computers apart, as a page reads it. `draw` and `hash` are also there for
    /// reading a canvas in other ways.
    const PROBE: &str = r##"
        const hash = (text) => { let x = 2166136261; for (let i = 0; i < text.length; i++) x = Math.imul(x ^ text.charCodeAt(i), 16777619); return (x >>> 0).toString(16); };
        const draw = () => {
            const canvas = document.createElement("canvas");
            canvas.width = 240; canvas.height = 60;
            const g = canvas.getContext("2d");
            g.font = "16px Arial"; g.fillStyle = "#f60"; g.fillRect(100, 1, 62, 20);
            g.fillStyle = "#069"; g.fillText("Cwm fjordbank glyphs vext quiz", 2, 15);
            const shade = g.createLinearGradient(0, 0, 240, 60); shade.addColorStop(0, "red"); shade.addColorStop(1, "blue");
            g.fillStyle = shade; g.arc(60, 40, 18, 0, 7); g.fill();
            return canvas;
        };
        const read = async () => {
            const canvas = draw(), out = { canvas: hash(canvas.toDataURL()) };
            out.pixels = hash(canvas.getContext("2d").getImageData(0, 0, 240, 60).data.join());
            out.blob = await new Promise((done) => canvas.toBlob(async (blob) => done(hash(new Uint8Array(await blob.arrayBuffer()).join()))));
            // A few pixels and flat colour are the same everywhere, and stay exact.
            const g = canvas.getContext("2d");
            g.fillStyle = "#123456"; g.fillRect(0, 0, 240, 60);
            out.small = canvas.getContext("2d").getImageData(0, 0, 8, 8).data.join() === Array(64).fill("18,52,86,255").join();
            out.flat = g.getImageData(0, 0, 240, 60).data.join() === Array(240 * 60).fill("18,52,86,255").join();
            const three = document.createElement("canvas");
            three.width = three.height = 64;
            const gl = three.getContext("webgl"), info = gl.getExtension("WEBGL_debug_renderer_info");
            out.card = [gl.getParameter(info.UNMASKED_VENDOR_WEBGL), gl.getParameter(info.UNMASKED_RENDERER_WEBGL)].join();
            const shader = (kind, source) => { const s = gl.createShader(kind); gl.shaderSource(s, source); gl.compileShader(s); return s; };
            const program = gl.createProgram();
            gl.attachShader(program, shader(gl.VERTEX_SHADER, "attribute vec2 p; varying vec2 v; void main() { v = p; gl_Position = vec4(p, 0, 1); }"));
            gl.attachShader(program, shader(gl.FRAGMENT_SHADER, "precision mediump float; varying vec2 v; void main() { gl_FragColor = vec4(sin(v.x * 9.0) * 0.5 + 0.5, cos(v.y * 7.0) * 0.5 + 0.5, v.x * v.y + 0.5, 1); }"));
            gl.linkProgram(program); gl.useProgram(program);
            gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
            gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, 0, 1]), gl.STATIC_DRAW);
            gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0); gl.drawArrays(gl.TRIANGLES, 0, 3);
            const pixels = new Uint8Array(64 * 64 * 4);
            gl.readPixels(0, 0, 64, 64, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
            out.webgl = hash(pixels.join());
            const audio = new OfflineAudioContext(1, 5000, 44100), tone = audio.createOscillator(), squeeze = audio.createDynamicsCompressor();
            tone.type = "triangle"; tone.frequency.value = 10000;
            tone.connect(squeeze); squeeze.connect(audio.destination); tone.start(0);
            const sound = await audio.startRendering(), copy = new Float32Array(5000);
            sound.copyFromChannel(copy, 0);
            out.audio = sound.getChannelData(0).reduce((sum, v) => sum + Math.abs(v), 0);
            out.copied = copy.reduce((sum, v) => sum + Math.abs(v), 0);
            out.cores = navigator.hardwareConcurrency;
            out.screen = [screen.width, screen.height, screen.availWidth, screen.availHeight, screenX, screenY].join();
            out.window = [outerWidth, outerHeight].join();
            out.ratio = devicePixelRatio;
            // The functions look like the engine's own.
            const shape = (object, name) => { const p = Object.getOwnPropertyDescriptor(object, name), f = p.value ?? p.get; return [f.name, f.length, "prototype" in f, String(f).replace(/\s+/g, " "), Object.keys(p)].join(); };
            out.shapes = [shape(HTMLCanvasElement.prototype, "toDataURL"), shape(CanvasRenderingContext2D.prototype, "getImageData"), shape(WebGLRenderingContext.prototype, "readPixels"),
                shape(AudioBuffer.prototype, "getChannelData"), shape(Screen.prototype, "width"), shape(Navigator.prototype, "hardwareConcurrency"), shape(Function.prototype, "toString")].join(" ");
            // A frame made on the spot has the same functions, not the engine's bare ones.
            const frame = document.createElement("iframe");
            document.body.append(frame);
            out.frame = hash(frame.contentWindow.HTMLCanvasElement.prototype.toDataURL.call(draw()));
            frame.remove();
            return out;
        };
        if (top !== self) read().then((out) => top.postMessage(out.canvas, "*"));
        else addEventListener("message", (e) => (window.framed = e.data));
    "##;

    async fn read(view: &webkit6::WebView) -> Value {
        let answer = view.call_async_javascript_function_future("return JSON.stringify(await read())", None, None, None).await;
        serde_json::from_str(&answer.expect("the page reads itself").to_str()).unwrap()
    }

    /// Two sites: one address in numbers and one by name. Each shows a frame of the other.
    fn two_sites() -> (soup::Server, String, String) {
        let (server, base, _) = serve(|path, message| match path {
            "/probe.js" => message.set_response(Some("text/javascript"), soup::MemoryUse::Copy, PROBE.as_bytes()),
            "/inner" => page(message, "<!doctype html><title>inner</title><body><script src=/probe.js></script>"),
            _ => {
                let host = message.uri().and_then(|uri| uri.host()).unwrap_or_default();
                let other = if host == "localhost" { "127.0.0.1" } else { "localhost" };
                let port = message.uri().map(|uri| uri.port()).unwrap_or_default();
                page(message, &format!("<!doctype html><title>site</title><body><script src=/probe.js></script><iframe src=http://{other}:{port}/inner></iframe>"));
            }
        });
        let other = base.replace("127.0.0.1", "localhost");
        (server, base, other)
    }

    async fn load(browser: &Rc<Browser>, uri: &str) -> webkit6::WebView {
        browser.navigate(&format!("{uri}/?{}", glib::monotonic_time()));
        let view = browser.current_view().unwrap();
        until("the page", || !view.is_loading() && view.uri().is_some_and(|at| at.starts_with(uri))).await;
        framed(&view).await;
        view
    }

    /// What the frame of the other site read from its canvas, once it has.
    async fn framed(view: &webkit6::WebView) -> String {
        for _ in 0..200 {
            let read = js(view, "window.framed || ''").await;
            if !read.is_empty() {
                return read;
            }
            pause(50).await;
        }
        panic!("the frame never answered");
    }

    #[gtk::test]
    #[ignore]
    fn sites_cannot_recognise_the_computer() {
        let data = tempfile::tempdir().unwrap();
        let (_server, first, second) = two_sites();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.open("", true);

            // Without protection, every site reads the same: that is the fingerprint.
            app.change(|s| s.fingerprinting = Fingerprinting::Off);
            let real = read(&load(&browser, &first).await).await;
            let real_elsewhere = read(&load(&browser, &second).await).await;
            for what in ["canvas", "pixels", "blob", "webgl", "audio", "copied"] {
                assert_eq!(real[what], real_elsewhere[what], "{what} without protection");
            }
            assert_eq!(real["frame"], real["canvas"]);
            let view = browser.current_view().unwrap();
            assert_eq!(js(&view, "window.framed").await, real["canvas"].as_str().unwrap());
            // The monitor as GTK tells WebKit of it, which stands for the real one. Not the size
            // scripts/headless.sh asks of Xvfb: in CI, with Xvfb 26, a page read 1280x1024 for a
            // display of 1280x900, of which 1280x900 to use.
            let surface = browser.window.surface().unwrap();
            let monitor = surface.display().monitor_at_surface(&surface).unwrap().geometry();
            let screen: Vec<i32> = real["screen"].as_str().unwrap().split(',').map(|n| n.parse().unwrap()).collect();
            assert_eq!(screen[..2], [monitor.width(), monitor.height()], "{}", real["screen"]);
            assert!((1..=screen[0]).contains(&screen[2]) && (1..=screen[1]).contains(&screen[3]), "{}", real["screen"]);
            assert_eq!(screen[4..], [0, 0]);

            // With it, a site reads the same thing every time and another site something else.
            app.change(|s| s.fingerprinting = Fingerprinting::Standard);
            let one = read(&load(&browser, &first).await).await;
            let view = browser.current_view().unwrap();
            let framed_in_one = js(&view, "window.framed").await;
            let two = read(&load(&browser, &second).await).await;
            let view = browser.current_view().unwrap();
            let framed_in_two = js(&view, "window.framed").await;
            let again = read(&load(&browser, &first).await).await;
            eprintln!("without: {real}\nsite one: {one}\nsite two: {two}");
            for what in ["canvas", "pixels", "blob", "webgl", "audio", "copied"] {
                assert_eq!(one[what], again[what], "{what} on one site, read twice");
                assert_ne!(one[what], two[what], "{what} on two sites");
                assert_ne!(one[what], real[what], "{what} with and without protection");
                assert_ne!(two[what], real[what], "{what} with and without protection");
            }
            assert_eq!(one["audio"], one["copied"], "the same sound read in two ways");
            assert!((one["audio"].as_f64().unwrap() - real["audio"].as_f64().unwrap()).abs() < 0.001, "the noise cannot be heard");
            for seen in [&one, &two] {
                assert_eq!(seen["small"], true);
                assert_eq!(seen["flat"], true);
                assert_eq!(seen["card"], "Apple Inc.,Apple GPU");
                assert_eq!(seen["cores"], 8);
                assert_eq!(seen["ratio"], real["ratio"]);
                assert_eq!(seen["shapes"], real["shapes"], "the functions look like the engine's");
                assert_eq!(seen["frame"], seen["canvas"], "a frame made on the spot");
                // The smallest common screen the window fits on, whatever the monitor is.
                let (width, height) = seen["window"].as_str().unwrap().split_once(',').unwrap();
                let fits = |size: &&(u32, u32)| size.0 >= width.parse().unwrap() && size.1 >= height.parse().unwrap();
                let size = [(1366, 768), (1536, 864), (1920, 1080), (2560, 1440), (3840, 2160)].iter().find(fits).unwrap();
                assert_eq!(seen["screen"], format!("{0},{1},{0},{1},0,0", size.0, size.1));
            }
            // A frame of another site reads what the site around it reads: one seed for a tab's site.
            assert_eq!(framed_in_one, one["canvas"].as_str().unwrap());
            assert_eq!(framed_in_two, two["canvas"].as_str().unwrap());
            // Another tab on the same site is the same site.
            browser.open("", true);
            assert_eq!(read(&load(&browser, &first).await).await["canvas"], one["canvas"]);
            // A container is somebody else as far as a site can tell, and stays so.
            browser.open_in(Some(1), "about:blank", true);
            let contained = read(&load(&browser, &first).await).await;
            assert_ne!(contained["canvas"], one["canvas"]);
            assert_ne!(contained["canvas"], real["canvas"]);
            // A tab that an agent drives is protected like any other.
            browser.open("", true);
            browser.current().unwrap().mark_controlled();
            assert_eq!(read(&load(&browser, &second).await).await["canvas"], two["canvas"]);

            // The switch under the lock takes protection off one site, and loads its page again.
            let view = load(&browser, &first).await;
            let popover = gtk::Popover::new();
            let row = site_row(&browser, &first, &popover).unwrap();
            let switch = row.last_child().and_downcast::<gtk::Switch>().unwrap();
            assert!(switch.is_active());
            js(&view, "window.old = true").await;
            switch.set_active(false);
            until("the page to load again", || !view.is_loading()).await;
            assert_eq!(framed(&view).await, real["canvas"].as_str().unwrap(), "switched off for what the site frames");
            assert_eq!(js(&view, "typeof window.old").await, "undefined");
            assert_eq!(read(&view).await["canvas"], real["canvas"], "switched off for this site");
            assert!(!site_row(&browser, &first, &popover).unwrap().last_child().and_downcast::<gtk::Switch>().unwrap().is_active());
            assert_eq!(read(&load(&browser, &second).await).await["canvas"], two["canvas"], "another site keeps it");

            // A private window is protected whatever the setting says, and offers no switch.
            app.change(|s| s.fingerprinting = Fingerprinting::Off);
            assert_eq!(read(&load(&browser, &second).await).await["canvas"], real["canvas"], "off in the settings");
            assert!(site_row(&browser, &second, &popover).is_none());
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            let hidden = read(&load(&private, &first).await).await;
            assert_ne!(hidden["canvas"], real["canvas"], "also on a site where it was switched off");
            assert_ne!(hidden["canvas"], one["canvas"], "and not as in a normal window, or the noise would give the visitor away");
            assert!(site_row(&private, &first, &popover).is_none());
            let another = app.open_window(true);
            another.window.present();
            another.open("", true);
            assert_ne!(read(&load(&another, &first).await).await["canvas"], hidden["canvas"], "two private windows");
            another.window.close();
            private.window.close();

            // The setting is found by the search of the settings, and the site under the lock.
            app.change(|s| s.fingerprinting = Fingerprinting::Standard);
            load(&browser, &second).await;
            let prefs = crate::preferences::open(&browser, "general");
            prefs.find("fingerprinting");
            assert_eq!(prefs.page().as_deref(), Some("privacy"));
            for (scheme, name) in [(crate::settings::Scheme::Dark, "dark"), (crate::settings::Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                testing::shot(&format!("fingerprint-settings-{name}")).await;
            }
            prefs.window.close();
            pause(300).await;
            browser.urlbar().entry.emit_by_name::<()>("icon-press", &[&gtk::EntryIconPosition::Primary]);
            for (scheme, name) in [(crate::settings::Scheme::Light, "light"), (crate::settings::Scheme::Dark, "dark")] {
                app.change(|s| s.scheme = scheme);
                testing::shot(&format!("fingerprint-site-{name}")).await;
            }
        });
    }

    /// Real sites take their time.
    async fn settled(view: &webkit6::WebView, seconds: u64) {
        for _ in 0..seconds * 10 {
            pause(100).await;
            if !view.is_loading() {
                break;
            }
        }
        pause(3000).await;
    }

    /// What browserleaks.com says about the canvas, with and without protection. It reads the
    /// canvas as a picture and names it by a hash.
    #[gtk::test]
    #[ignore]
    fn a_fingerprinting_site_reads_another_canvas() {
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.open("", true);
            let mut seen = Vec::new();
            for mode in [Fingerprinting::Off, Fingerprinting::Standard, Fingerprinting::Standard] {
                app.change(|s| s.fingerprinting = mode);
                browser.navigate("https://browserleaks.com/canvas");
                let view = browser.current_view().unwrap();
                settled(&view, 30).await;
                let text = js(&view, "document.body.innerText").await;
                let line = |name: &str| text.lines().skip_while(|l| !l.starts_with(name)).take(2).collect::<Vec<_>>().join(" ").replace('\t', " ");
                eprintln!("{mode:?}: {} | {} | {}", line("Signature"), line("Uniqueness"), line("Canvas (basic support)"));
                seen.push(line("Signature"));
            }
            assert!(seen[0].len() > "Signature".len(), "the page shows no signature: {seen:?}");
            assert_ne!(seen[0], seen[1], "the same canvas with protection as without");
            assert_eq!(seen[1], seen[2], "the canvas changed on the same site");
        });
    }

    /// Notes what goes wrong in a page's scripts, for `mistakes`.
    const WATCH: &str = "window.r3dMistakes = [];
        addEventListener('error', (e) => r3dMistakes.push(`${e.message} at ${e.filename}:${e.lineno} ${String(e.error?.stack).slice(0, 200)}`), true);
        addEventListener('unhandledrejection', (e) => r3dMistakes.push(`rejected: ${String(e.reason?.stack ?? e.reason).slice(0, 300)}`));";

    /// A tab on a real page, once it has settled, with the mouse over its middle.
    async fn visit(browser: &Rc<Browser>, uri: &str) -> webkit6::WebView {
        browser.open("", true);
        browser.navigate("about:blank");
        let view = browser.current_view().unwrap();
        view.set_is_muted(true);
        let (frames, time) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
        view.user_content_manager().unwrap().add_script(&UserScript::new(WATCH, frames, time, &[], &[]));
        view.load_uri(uri);
        settled(&view, 40).await;
        view
    }

    /// Presses the mouse at a place in the page, moves it to another and lets go.
    async fn drag(browser: &Browser, view: &webkit6::WebView, from: (f32, f32), to: (f32, f32)) {
        let mouse = testing::Input::new();
        let (dx, dy) = browser.window.surface_transform();
        let at = |(x, y): (f32, f32)| {
            let place = view.compute_point(&browser.window, &gtk::graphene::Point::new(x, y)).unwrap();
            (place.x() + dx as f32, place.y() + dy as f32)
        };
        let (start, end) = (at(from), at(to));
        mouse.move_to(start.0, start.1);
        pause(300).await;
        mouse.send_button(1, true);
        for step in 1..=5 {
            let part = step as f32 / 5.0;
            mouse.move_to(start.0 + (end.0 - start.0) * part, start.1 + (end.1 - start.1) * part);
            pause(60).await;
        }
        mouse.send_button(1, false);
        pause(1500).await;
    }

    /// Sites that draw, play, sign in and tell people from robots, with protection and without.
    /// Each is asked something that only holds if it works. What fails without protection too
    /// (a site that is down, or that does not like a browser without a graphics card) is not
    /// this feature's doing and is only reported.
    #[gtk::test]
    #[ignore]
    fn real_sites_work_with_protection() {
        let data = tempfile::tempdir().unwrap();
        // A site, what to do there, and what is then true of it.
        const SITES: &[(&str, &str, &str)] = &[
            // An account that does not exist: Google says so only to a browser it takes for one.
            ("https://accounts.google.com/", "sign in", "/Couldn.t find/.test(document.body.innerText)"),
            ("https://www.youtube.com/watch?v=aqz-KE-bpKQ", "", "document.querySelector('video')?.readyState >= 2 || document.querySelector('video')?.currentTime > 0"),
            ("https://excalidraw.com/", "draw", "JSON.parse(localStorage.getItem('excalidraw') || '[]').some((e) => e.type === 'rectangle' && !e.isDeleted)"),
            // The map is drawn and follows the drag: the address says where its middle is now.
            ("https://maps.apple.com/?ll=32.08,34.78&z=14", "drag", "!!document.querySelector('canvas') && Number(new URL(location.href).searchParams.get('center')?.split(',')[1]) > 34.785"),
            // A click on "I am human" brings the pictures to pick from, or a tick at once.
            ("https://accounts.hcaptcha.com/demo", "captcha", "[...document.querySelectorAll('iframe')].some((f) => /challenge/i.test(f.title) && f.getBoundingClientRect().top >= 0 && f.getBoundingClientRect().height > 200) || document.querySelector('[name=h-captcha-response]')?.value.length > 0"),
            ("https://discord.com/login", "", "!!document.querySelector('input[name=email]')"),
        ];
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.change(|s| s.autoplay = crate::settings::Autoplay::Allow);
            let mut broken = Vec::new();
            for (uri, action, check) in SITES {
                let mut works = Vec::new();
                for mode in [Fingerprinting::Off, Fingerprinting::Standard] {
                    app.change(|s| s.fingerprinting = mode);
                    let view = visit(&browser, uri).await;
                    let before = js(&view, "document.querySelector('canvas')?.toDataURL().length ?? 0").await;
                    match *action {
                        "draw" => {
                            // Excalidraw: "r" is the rectangle tool.
                            testing::Input::new().click(view.upcast_ref(), 1, &[]);
                            testing::Input::new().key("Escape", &[]);
                            testing::Input::new().key("r", &[]);
                            drag(&browser, &view, (500.0, 300.0), (700.0, 450.0)).await;
                        }
                        "drag" => drag(&browser, &view, (700.0, 400.0), (500.0, 300.0)).await,
                        "sign in" => {
                            let keys = testing::Input::new();
                            js(&view, "document.querySelector('#identifierId').focus()").await;
                            for letter in "nobodyr3dx93871qz".chars() {
                                keys.key(&letter.to_string(), &[]);
                                pause(40).await;
                            }
                            keys.key("Return", &[]);
                            pause(6000).await;
                        }
                        "captcha" => {
                            let at = js(&view, "(() => { const r = document.querySelector('iframe[src*=hcaptcha]').getBoundingClientRect(); return `${r.x + 30},${r.y + r.height / 2}`; })()").await;
                            let (x, y) = at.split_once(',').unwrap();
                            let place = (x.parse().unwrap(), y.parse().unwrap());
                            drag(&browser, &view, place, place).await;
                            pause(5000).await;
                        }
                        _ => {}
                    }
                    let ok = js(&view, check).await == "true";
                    let mistakes = js(&view, "JSON.stringify(window.r3dMistakes ?? null)").await;
                    eprintln!("{mode:?} {uri}: works {ok}, title {:?}, at {:?}, canvas {before}, mistakes {mistakes}", view.title().unwrap_or_default(), view.uri().unwrap_or_default());
                    testing::shot(&format!("site-{}-{mode:?}", crate::address::host(uri))).await;
                    works.push(ok);
                    // Kept past its tab, a page that adds to its history, as Google Maps (once on this list) does, crashes
                    // WebKitGTK 2.54: it takes a picture for the swipe back in a window that is gone.
                    drop(view);
                    browser.close_page(browser.current().unwrap().page());
                    pause(500).await;
                }
                if works == [true, false] {
                    broken.push(*uri);
                }
            }
            assert!(broken.is_empty(), "broken by fingerprinting protection: {broken:?}");
        });
    }
}
