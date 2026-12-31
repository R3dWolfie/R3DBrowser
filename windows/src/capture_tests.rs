//! Tests of cameras, microphones and recording in pages. The devices are WebKit's pretended ones, as the
//! machines these run on have none. usage: dot-source env.ps1, then cargo test -- --ignored --nocapture NAME
use crate::page_tests::{ask_page, go, html, passed, pause, serve, start, title, until, until_page_says};
use gtk::glib;
use gtk::prelude::*;

const PAGE: &str = "<title>Capture</title><video id=film muted autoplay playsinline></video><script>
    var said = '';
    const run = (what) => { said = 'waiting'; what().then((now) => said = String(now), (why) => said = why.name + ': ' + why.message); };
    const devices = async () => (await navigator.mediaDevices.enumerateDevices()).map((device) => device.kind + ':' + (device.label ? 'named' : '')).sort().join(' ');
    const look = async () => {
        window.stream = await navigator.mediaDevices.getUserMedia({ audio: true, video: { width: 640, height: 480 } });
        const playing = new Promise((done) => film.onplaying = done);
        film.srcObject = stream;
        await playing;
        const canvas = Object.assign(document.createElement('canvas'), { width: 64, height: 48 }), pen = canvas.getContext('2d');
        let colours = 0;
        for (let tries = 0; tries < 50 && colours < 2; tries++) {
            await new Promise((done) => setTimeout(done, 100));
            pen.drawImage(film, 0, 0, 64, 48);
            colours = new Set(new Uint32Array(pen.getImageData(0, 0, 64, 48).data.buffer)).size;
        }
        return `${film.videoWidth}x${film.videoHeight} ${colours > 1 ? 'pictures' : 'nothing to see'} ${stream.getTracks().map((track) => track.kind + (track.label ? ' named' : '')).sort().join(', ')}`;
    };
    const record = async (type) => {
        const parts = [], recorder = new MediaRecorder(stream, type ? { mimeType: type } : {});
        recorder.ondataavailable = (event) => parts.push(event.data);
        const stopped = new Promise((done, fail) => { recorder.onstop = done; recorder.onerror = (event) => fail(event.error); });
        recorder.start();
        await new Promise((done) => setTimeout(done, 2000));
        recorder.stop();
        await stopped;
        const film = new Blob(parts, { type: recorder.mimeType }), start = new Uint8Array(await film.slice(0, 4).arrayBuffer());
        // It says how long it is, which was as long as the computer had been running.
        const played = Object.assign(document.createElement('video'), { src: URL.createObjectURL(film) });
        await new Promise((done, fail) => { played.onloadedmetadata = done; played.onerror = () => fail(new Error('it does not play')); });
        // Every WebM file begins with these four bytes.
        return `${recorder.mimeType.split(';')[0]} ${film.size > 5000 ? 'full' : film.size} ${[...start].map((byte) => byte.toString(16)).join('')} ${played.duration < 10 ? 'short' : played.duration}`;
    };
    </script>";

/// Needs an engine with cameras, and does nothing with another.
#[test]
#[ignore]
fn pages_see_hear_and_record() {
    let (_data, app, browser) = start();
    let site = serve(|_| html(PAGE));
    glib::MainContext::default().block_on(async {
        browser.engine().pretend("MediaDevicesEnabled", true);
        browser.engine().pretend("MockCaptureDevicesEnabled", true);
        browser.engine().pretend("GetUserMediaRequiresFocus", false);
        // The question is tested elsewhere.
        browser.engine().pretend("MockCaptureDevicesPromptEnabled", false);
        go(&browser, &site, "Capture").await;
        if ask_page(&browser, "return String('mediaDevices' in navigator && 'MediaRecorder' in window)").await != "true" {
            println!("not tried: this engine has no cameras");
            return app.quit();
        }
        // What the devices are called is nobody's business before one of them was allowed.
        ask_page(&browser, "run(devices); return ''").await;
        until_page_says(&browser, "return said", "audioinput: videoinput:").await;
        ask_page(&browser, "run(look); return ''").await;
        until_page_says(&browser, "return said", "640x480 pictures audio named, video named").await;
        ask_page(&browser, "run(devices); return ''").await;
        until_page_says(&browser, "return String(said.includes('audioinput:named') && said.includes('videoinput:named'))", "true").await;
        for (asked, made) in [("", "video/webm"), ("video/webm;codecs=vp9,opus", "video/webm")] {
            ask_page(&browser, &format!("run(() => record('{asked}')); return ''")).await;
            until_page_says(&browser, "return said", &format!("{made} full 1a45dfa3 short")).await;
        }
        ask_page(&browser, "stream.getTracks().forEach((track) => track.stop()); return ''").await;
        until_page_says(&browser, "return stream.getTracks().map((track) => track.readyState).join()", "ended,ended").await;
        app.quit();
    });
    passed("pages_see_hear_and_record");
}

/// With the devices the computer really has, which may be none: the way there and back, through the graphics process.
#[test]
#[ignore]
fn real_devices_are_not_named() {
    let (_data, app, browser) = start();
    let site = serve(|_| html(PAGE));
    glib::MainContext::default().block_on(async {
        browser.engine().pretend("MediaDevicesEnabled", true);
        go(&browser, &site, "Capture").await;
        if ask_page(&browser, "return String('mediaDevices' in navigator)").await != "true" {
            println!("not tried: this engine has no cameras");
            return app.quit();
        }
        ask_page(&browser, "run(async () => 'found ' + await devices()); return ''").await;
        until_page_says(&browser, "return String(said.startsWith('found'))", "true").await;
        let found = ask_page(&browser, "return said").await;
        println!("this computer: {found}");
        assert!(!found.contains("named"), "names of devices without permission: {found}");
        app.quit();
    });
    passed("real_devices_are_not_named");
}

/// Ten pictures as in a call, given to their videos before the page is laid out.
const STREAMS: &str = "<title>Streams</title><body><canvas id=picture></canvas><script>
    var said = '';
    const pen = picture.getContext('2d');
    let drawn = 0;
    setInterval(() => { pen.fillStyle = drawn++ % 2 ? 'teal' : 'green'; pen.fillRect(0, 0, 300, 150); }, 33);
    const films = Array.from({ length: 10 }, () => {
        const film = Object.assign(document.createElement('video'), { muted: true, autoplay: true, playsInline: true, told: 0 });
        const next = () => { film.told++; film.requestVideoFrameCallback(next); };
        film.requestVideoFrameCallback(next);
        film.srcObject = picture.captureStream(30);
        document.body.append(film);
        return film;
    });
    const count = async () => {
        said = 'waiting';
        let going = 0;
        for (let tries = 0; tries < 10 && going < films.length; tries++) {
            const before = films.map((film) => film.told);
            await new Promise((done) => setTimeout(done, 1000));
            going = films.filter((film, index) => !film.paused && film.told > before[index]).length;
        }
        said = going + ' go on';
    };
    </script>";

/// Videos without sound rest while their tab is hidden. Some of them stood still for good.
#[test]
#[ignore]
fn streams_go_on_in_a_tab_that_is_seen_again() {
    let (_data, app, browser) = start();
    let site = serve(|path| html(if path == "/other" { "<title>Other</title>" } else { STREAMS }));
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Streams").await;
        if ask_page(&browser, "return String('captureStream' in picture)").await != "true" {
            println!("not tried: this engine has no streams");
            return app.quit();
        }
        let tab = browser.current().unwrap();
        for _ in 0..2 {
            ask_page(&browser, "count(); return ''").await;
            until_page_says(&browser, "return said", "10 go on").await;
            browser.open(&format!("{site}/other"), true);
            until("the other tab is there", || title(&browser) == "Other").await;
            pause(1500).await;
            browser.tabs.set_selected_page(tab.page());
        }
        ask_page(&browser, "count(); return ''").await;
        until_page_says(&browser, "return said", "10 go on").await;
        app.quit();
    });
    passed("streams_go_on_in_a_tab_that_is_seen_again");
}
