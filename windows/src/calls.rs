//! Calls in web pages. A view has WebRTC switched off in WebKit itself until a site that may make calls opens in it:
//! WebKit hears of the switch before it goes on with the page, so nothing is loaded twice for it, as it is on Linux.
//! Behind it, the script of `core/src/calls.rs` holds where the switch cannot follow: in a window that a page took
//! over from the one that opened it.
use crate::browser::Browser;
use crate::settings::{Calls, Settings};
use crate::tab::Tab;
pub use r3dbrowser_core::calls::{CHOICES, allowed, set_site};
use std::rc::Rc;

/// What takes WebRTC away, for ordinary pages and for private ones.
pub fn scripts(settings: &Settings) -> (Option<String>, Option<String>) {
    let script = |private| r3dbrowser_core::calls::script(settings, private);
    (script(false), script(true))
}

/// For the documents that are made from now on. Called before each page arrives, as many things change what a site
/// may do. Costs little while no answer does.
pub fn update(browser: &Browser) {
    let now = scripts(&browser.settings.borrow());
    if let Some(engine) = browser.engine.get()
        && *browser.calls.borrow() != now
    {
        engine.set_scripts(browser.scripts());
        browser.calls.replace(now);
    }
}

/// The page at `uri` is about to be shown in the tab, or was just taken whole from its history.
pub fn settle(browser: &Browser, tab: &Tab, uri: &str) {
    if let (Some(view), Some(engine), None) = (tab.view(), browser.engine.get(), tab.extension()) {
        engine.allow_calls(&view, allowed(&browser.settings.borrow(), uri, browser.private));
    }
}

/// The line in the panel under the address bar's lock that allows calls on the site shown.
pub fn site_row(browser: &Rc<Browser>, uri: &str, content: &gtk::Box, popover: &gtk::Popover) -> Option<gtk::Switch> {
    r3dbrowser_core::logins::origin(uri).filter(|_| !browser.private && browser.settings.borrow().calls == Calls::CallSites)?;
    let on = allowed(&browser.settings.borrow(), uri, false);
    let uri = uri.to_string();
    Some(browser.site_switch(content, popover, "Calls on this site (WebRTC)", on, move |browser, on| {
        browser.change(|s| set_site(s, &uri, on));
        // A page keeps what it was given when it loaded.
        browser.with_view(|view| view.reload(false));
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_tests::{ask_page, go, html, passed, serve, start, until, until_page_says};
    use gtk::glib;
    use gtk::prelude::*;
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};

    /// Two ends of a call in one page, which have to find each other and talk. Says what there is
    /// of WebRTC, in the page and in frames it makes on the spot, and then what was heard.
    const CALL: &str = include_str!("../../src/calls-test.html");
    const NONE: &str = "none /";
    const ON: &str = "heard hello";

    /// A picture and a tone go through a call to a player, which then loses both. The far end's sound is
    /// compared with a pure tone: numbers of packets would be right for noise as well.
    const MEDIA: &str = "<title>Media</title><canvas id=from width=320 height=240></canvas><video id=film playsinline></video><script>
        const wait = (ms) => new Promise((done) => setTimeout(done, ms)), pen = from.getContext('2d');
        setInterval(() => { pen.fillStyle = '#20c040'; pen.fillRect(0, 0, 320, 240); }, 40);
        const sends = () => [...new Set(RTCRtpSender.getCapabilities('video').codecs.map((codec) => codec.mimeType.slice(6)))].sort().filter((name) => /^(VP|H26)/.test(name)).join();
        const tone = (ear) => {
            const heard = new Float32Array(ear.fftSize);
            ear.getFloatTimeDomainData(heard);
            let waves = 0, way = 0, peak = 0;
            for (let i = 1; i < heard.length; i++) {
                waves += heard[i - 1] < 0 && heard[i] >= 0;
                way += Math.abs(heard[i] - heard[i - 1]);
                peak = Math.max(peak, Math.abs(heard[i]));
            }
            return [Math.round(waves / heard.length * ear.context.sampleRate), way / (4 * peak * waves)];
        };
        const call = async (codec) => {
            const sound = new AudioContext(), voice = sound.createOscillator(), out = sound.createMediaStreamDestination(), ear = sound.createAnalyser();
            voice.frequency.value = 440;
            ear.fftSize = 16384;
            voice.connect(out);
            voice.start();
            const [a, b] = [new RTCPeerConnection(), new RTCPeerConnection()], far = new MediaStream();
            a.onicecandidate = (e) => e.candidate && b.addIceCandidate(e.candidate);
            b.onicecandidate = (e) => e.candidate && a.addIceCandidate(e.candidate);
            b.ontrack = (e) => {
                far.addTrack(e.track);
                film.srcObject = far;
                if (e.track.kind === 'audio') sound.createMediaStreamSource(new MediaStream([e.track])).connect(ear);
            };
            const picture = a.addTransceiver(from.captureStream(25).getVideoTracks()[0], { direction: 'sendonly' });
            picture.setCodecPreferences(RTCRtpSender.getCapabilities('video').codecs.filter((one) => one.mimeType === 'video/' + codec));
            a.addTrack(out.stream.getAudioTracks()[0], out.stream);
            await a.setLocalDescription(await a.createOffer());
            await b.setRemoteDescription(a.localDescription);
            await b.setLocalDescription(await b.createAnswer());
            await a.setRemoteDescription(b.localDescription);
            film.play();
            const small = Object.assign(document.createElement('canvas'), { width: 4, height: 4 }).getContext('2d');
            let green = false, pure = false, last = '';
            for (let tries = 0; tries < 60 && !(green && pure); tries++) {
                await wait(200);
                small.drawImage(film, 0, 0, 4, 4);
                const [r, g, b] = small.getImageData(2, 2, 1, 1).data, [pitch, rough] = tone(ear);
                green = g > 150 && r < 80 && b < 110;
                pure = Math.abs(pitch - 440) < 5 && rough < 1.2;
                last = `${film.videoWidth}x${film.videoHeight} ${[r, g, b]}, ${sound.state} ${pitch} Hz ${rough}`;
            }
            // A second later it has gone on, and the page was told of each new picture, or of most.
            const played = film.currentTime;
            let told = 0;
            const count = () => { told++; film.requestVideoFrameCallback(count); };
            film.requestVideoFrameCallback(count);
            await wait(1000);
            const goes = film.currentTime > played && told > 5;
            // The player is told to let go of both while they still come in.
            a.close();
            b.close();
            sound.close();
            await wait(200);
            return green && pure && goes ? codec + ' is seen and heard' : `${codec}: ${last} ${goes ? '' : 'stands still, told of ' + told}`;
        };
        // As rooms ask for it. With VP8 it is a stream for each size, the small one with fewer pictures a second, and the far end
        // is only told that it wants them. With VP9 all sizes are in one stream.
        const sizes = async (codec) => {
            const large = Object.assign(document.createElement('canvas'), { width: 1280, height: 720 }), pen = large.getContext('2d');
            let turn = 0;
            const paint = setInterval(() => { pen.fillStyle = `hsl(${turn++} 80% 50%)`; pen.fillRect(0, 0, 1280, 720); }, 40);
            const [a, b] = [new RTCPeerConnection(), new RTCPeerConnection()];
            a.onicecandidate = (e) => e.candidate && b.addIceCandidate(e.candidate);
            b.onicecandidate = (e) => e.candidate && a.addIceCandidate(e.candidate);
            const each = codec === 'VP8', sendEncodings = each
                ? [{ rid: 'q', scaleResolutionDownBy: 4, maxBitrate: 160000, maxFramerate: 15 }, { rid: 'h', scaleResolutionDownBy: 2, maxBitrate: 450000 }, { rid: 'f', maxBitrate: 1200000 }]
                : [{ scalabilityMode: 'L3T3_KEY' }];
            const sent = a.addTransceiver(large.captureStream(25).getVideoTracks()[0], { direction: 'sendonly', sendEncodings });
            const all = RTCRtpSender.getCapabilities('video').codecs, first = (one) => one.mimeType === 'video/' + codec;
            sent.setCodecPreferences([...all.filter(first), ...all.filter((one) => !first(one))]);
            await a.setLocalDescription(await a.createOffer());
            await b.setRemoteDescription(a.localDescription);
            await b.setLocalDescription(await b.createAnswer());
            const wants = ['q', 'h', 'f'].map((rid) => `a=rid:${rid} recv\\r\\n`).join('') + 'a=simulcast:recv q;h;f\\r\\n';
            await a.setRemoteDescription({ type: 'answer', sdp: b.localDescription.sdp + (each ? wants : '') });
            let made = '';
            for (let tries = 0; tries < 100 && !(made.endsWith(' 1280') && (!each || made.split(' ').length === 4)); tries++) {
                await wait(200);
                const stats = [...(await a.getStats()).values()], out = stats.filter((one) => one.type === 'outbound-rtp' && one.framesEncoded > 2);
                made = [...new Set(out.map((one) => stats.find((other) => other.id === one.codecId)?.mimeType.slice(6))), ...out.map((one) => one.frameWidth).sort((x, y) => x - y)].join(' ');
                if (!each) made = made.replace(' ', ` ${out[0]?.scalabilityMode} `);
            }
            clearInterval(paint);
            a.close();
            b.close();
            return made;
        };
        </script>";

    /// The same as on Linux, where it is `src/calls.rs`.
    #[test]
    #[ignore]
    fn calls_are_found_where_they_are_allowed() {
        let (_data, app, browser) = start();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        let base = serve(move |path| {
            heard.lock().unwrap().push(path.to_string());
            html(CALL)
        });
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let visits = Cell::new(0);
            let title = |browser: &Browser| browser.current().and_then(|tab| tab.view()).map(|view| view.title()).unwrap_or_default();
            let ends = async |browser: &Rc<Browser>, site: &str| {
                visits.set(visits.get() + 1);
                let end = format!("/{}", visits.get());
                browser.current().unwrap().load(&format!("{site}{end}"));
                until(&format!("an end of {site}{end}"), || title(browser).starts_with(&format!("{end}: "))).await;
                println!("{site}{}", title(browser));
                title(browser).split_once(": ").unwrap().1.to_string()
            };
            assert_eq!(ends(&browser, &base).await, NONE, "an ordinary site finds nothing");
            browser.change(|s| s.calls = Calls::Off);
            assert_eq!(ends(&browser, &base).await, NONE, "calls are off");
            browser.change(|s| s.calls = Calls::CallSites);
            // The switch under the lock, for this site alone.
            let (content, popover) = (gtk::Box::default(), gtk::Popover::new());
            let switch = |site: &str| site_row(&browser, &format!("{site}/"), &content, &popover).unwrap();
            assert!(!switch(&base).is_active());
            switch(&base).set_active(true);
            assert_eq!(ends(&browser, &base).await, ON);
            assert_eq!(ends(&browser, &other).await, NONE, "in the same tab");
            assert_eq!(ends(&browser, &base).await, ON);
            // Nothing is loaded twice, whatever the page before was.
            assert_eq!(asked.lock().unwrap().iter().filter(|path| ["/3", "/5"].contains(&path.as_str())).count(), 2);
            // Back and forward through all of them, and each is what it was.
            let there = async |go: fn(&crate::webkit::View), end: &str, wanted: &str| {
                browser.with_view(|view| go(view));
                until(&format!("{end} is {wanted}"), || title(&browser) == format!("{end}: {wanted}")).await;
            };
            there(|view| view.back(), "/4", NONE).await;
            there(|view| view.back(), "/3", ON).await;
            there(|view| view.forward(), "/4", NONE).await;
            there(|view| view.forward(), "/5", ON).await;
            // The switch loads the page again, which stays one step of the history.
            there(|view| view.back(), "/4", NONE).await;
            switch(&other).set_active(true);
            until("the page with calls", || title(&browser) == format!("/4: {ON}")).await;
            assert!(browser.current().unwrap().view().is_some_and(|view| view.can_go_back() && view.can_go_forward()));
            browser.change(|s| set_site(s, &other, false));
            let private = browser.open_window(true);
            private.open("", true);
            assert_eq!(ends(&private, &base).await, NONE, "a private window uses nothing remembered");
            private.window().close();
            // Off completely, and everywhere.
            browser.change(|s| s.calls = Calls::Off);
            assert!(site_row(&browser, &base, &content, &popover).is_none());
            assert_eq!(ends(&browser, &base).await, NONE);
            browser.change(|s| s.calls = Calls::Everywhere);
            assert_eq!(ends(&browser, &other).await, ON);
            browser.change(|s| s.calls = Calls::CallSites);
            assert_eq!(ends(&browser, &other).await, NONE);
            app.quit();
        });
        passed("calls_are_found_where_they_are_allowed");
    }

    #[test]
    #[ignore]
    fn a_call_carries_picture_and_sound() {
        let (_data, app, browser) = start();
        let site = serve(|_| html(MEDIA));
        glib::MainContext::default().block_on(async {
            browser.change(|s| {
                s.calls = Calls::Everywhere;
                s.autoplay = r3dbrowser_core::settings::Autoplay::Allow; // Nobody clicks on this page.
                s.fingerprinting = r3dbrowser_core::settings::Fingerprinting::Off; // Or sounds are read with noise in them.
            });
            go(&browser, &site, "Media").await;
            assert_eq!(ask_page(&browser, "return sends()").await, "VP8,VP9", "no more than what can be made here");
            for codec in ["VP8", "VP9"] {
                ask_page(&browser, &format!("window.said = ''; call('{codec}').then((now) => said = now, (why) => said = String(why)); return ''")).await;
                until_page_says(&browser, "return String(said !== '')", "true").await;
                assert_eq!(ask_page(&browser, "return said").await, format!("{codec} is seen and heard"));
            }
            for (codec, made) in [("VP8", "VP8 320 640 1280"), ("VP9", "VP9 L3T3_KEY 1280")] {
                ask_page(&browser, &format!("said = ''; sizes('{codec}').then((now) => said = now, (why) => said = String(why)); return ''")).await;
                until_page_says(&browser, "return String(said !== '')", "true").await;
                assert_eq!(ask_page(&browser, "return said").await, made);
            }
            app.quit();
        });
        passed("a_call_carries_picture_and_sound");
    }
}
