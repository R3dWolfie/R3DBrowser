//! Tests of what sites have to ask the user for: where this computer is, notices, and the camera and
//! the microphone.
//! usage: dot-source env.ps1, then cargo test -- --ignored --nocapture NAME
use crate::browser::Browser;
use crate::notices;
use crate::page_tests::{ask_page, button, go, html, passed, pause, serve, start, title, until, until_page_says};
use crate::webkit::asks::{self, Position};
use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

const HEADING: &str = "Permission Request";

/// Every widget in a window.
fn inside(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let children = std::iter::successors(widget.first_child(), |child| child.next_sibling());
    std::iter::once(widget.clone()).chain(children.flat_map(|child| inside(&child))).collect()
}

/// The question that is open: its window, and what it says under its heading.
fn question() -> Option<(adw::Window, String)> {
    gtk::Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<adw::Window>().ok()).filter(|window| window.is_visible()).find_map(|window| {
        let mut texts = inside(window.upcast_ref()).into_iter().filter_map(|widget| widget.downcast::<gtk::Label>().ok()).map(|label| label.label().to_string());
        texts.find(|text| text == HEADING)?;
        let text = texts.next()?;
        Some((window, text))
    })
}

/// Whether it offers to remember the answer, and proposes it.
fn remembers(window: &adw::Window) -> Option<gtk::CheckButton> {
    inside(window.upcast_ref()).into_iter().find_map(|widget| widget.downcast::<gtk::CheckButton>().ok())
}

/// Has the page start something that ends in a text, as if the user had clicked for it.
fn begin(browser: &Browser, ask: &str) {
    let view = browser.current().and_then(|tab| tab.view()).expect("a page is in front");
    view.run_as_clicked(&format!("window.heard = 'nothing yet'; ({ask}).then(said => window.heard = String(said), why => window.heard = why.name); return ''"));
}

/// Waits for the question a page has, and answers it.
async fn answer(browser: &Browser, ask: &str, wants: &str, label: &str, remember: bool) {
    begin(browser, ask);
    until(&format!("the user is asked: {wants}"), || question().is_some_and(|(_, text)| text.ends_with(&format!(" wants to {wants}.")))).await;
    let (window, _) = question().unwrap();
    if let Some(check) = remembers(&window) {
        check.set_active(remember);
    }
    button(&window, label).expect("the button is there").emit_clicked();
    until("the question has gone", || question().is_none()).await;
}

const PLACE: &str = "new Promise((yes, no) => navigator.geolocation.getCurrentPosition(at => yes([at.coords.latitude, at.coords.longitude, at.coords.accuracy, at.coords.altitude].join()), why => no({ name: 'error ' + why.code })))";
const HEARD: &str = "return String(window.heard)";

#[test]
#[ignore]
fn sites_ask_where_this_computer_is() {
    let (_data, app, browser) = start();
    let site = serve(|_| html("<title>Site</title>"));
    glib::MainContext::default().block_on(async {
        go(&browser, &format!("{site}/one"), "Site").await;
        // In place of Windows, which knows no place in a test.
        let watched: Rc<RefCell<Vec<Option<bool>>>> = Rc::default();
        let log = watched.clone();
        asks::on_watched(move |now| {
            log.borrow_mut().push(now);
            if now.is_some() {
                glib::idle_add_local_once(|| asks::located(Some(Position { at: 1.8e9, latitude: 48.25, longitude: 16.5, accuracy: 30.0, ..Default::default() })));
            }
        });
        let kept = |kind: &str| browser.settings.borrow().permissions.get(&site).and_then(|answers| answers.get(kind).copied());

        assert_eq!(ask_page(&browser, "return (await navigator.permissions.query({ name: 'geolocation' })).state").await, "prompt");
        answer(&browser, PLACE, "know your location", "Block", false).await;
        until_page_says(&browser, HEARD, "error 1").await;
        assert_eq!((kept("location"), watched.borrow().len()), (None, 0), "nobody looks for the place, and nothing is kept");
        // WebKit takes a no for an answer for as long as the page is there.
        go(&browser, &format!("{site}/again"), "Site").await;
        until_page_says(&browser, "return location.pathname", "/again").await;
        answer(&browser, PLACE, "know your location", "Allow", true).await;
        until_page_says(&browser, HEARD, "48.25,16.5,30,").await;
        assert_eq!(kept("location"), Some(true));
        until("the place is looked for only as long as the page wants it", || *watched.borrow() == [Some(false), None]).await;
        begin(&browser, &PLACE.replace(")))", "), { enableHighAccuracy: true }))"));
        until_page_says(&browser, HEARD, "48.25,16.5,30,").await;
        assert!(question().is_none(), "the answer is remembered");
        until("this time as exactly as possible", || watched.borrow().contains(&Some(true)) && watched.borrow().last() == Some(&None)).await;

        // Nobody can say where it is.
        asks::on_watched(|now| {
            if now.is_some() {
                glib::idle_add_local_once(|| asks::located(None));
            }
        });
        begin(&browser, PLACE);
        until_page_says(&browser, HEARD, "error 2").await;

        // A site that is blocked does not ask.
        browser.change(|s| r3dbrowser_core::permissions::remember(s, &site, r3dbrowser_core::permissions::Wish::Location, false));
        go(&browser, &format!("{site}/two"), "Site").await;
        begin(&browser, PLACE);
        until_page_says(&browser, HEARD, "error 1").await;
        assert!(question().is_none());

        // A page that goes takes its question along, and that is no answer.
        begin(&browser, "Notification.requestPermission()");
        until("the page asks for something else", || question().is_some()).await;
        assert!(remembers(&question().unwrap().0).is_some_and(|check| check.is_active()), "for notices it is proposed to remember the answer");
        go(&browser, &format!("{site}/three"), "Site").await;
        until("its question goes with it", || question().is_none()).await;
        assert_eq!(kept("notifications"), None);

        // A private window knows nothing of what is remembered.
        let private = browser.open_window(true);
        private.open("", true);
        private.present();
        go(&private, &format!("{site}/four"), "Site").await;
        begin(&private, PLACE);
        until("it asks there", || question().is_some()).await;
        let (window, text) = question().unwrap();
        assert_eq!(text, format!("{site} wants to know your location."));
        assert!(remembers(&window).is_none());
        window.close();
        until_page_says(&private, HEARD, "error 1").await;
        assert_eq!(kept("location"), Some(false));
        private.window().close();
        until("the private window closes", || browser.windows.borrow().len() == 1).await;
        app.quit();
    });
    passed("sites_ask_where_this_computer_is");
}

#[test]
#[ignore]
fn sites_show_notices() {
    let (_data, app, browser) = start();
    let site = serve(|path| match path {
        "/worker.js" => Some(("text/javascript", b"onnotificationclick = event => event.waitUntil(clients.matchAll({ includeUncontrolled: true }).then(all => all.forEach(one => one.postMessage('clicked ' + event.notification.title))))".to_vec())),
        _ => html("<title>Site</title><script>
            window.log = [];
            const notice = (title, tag) => { const one = new Notification(title, { body: 'At the moon', tag }); for (const what of ['show', 'click', 'close', 'error']) one.addEventListener(what, () => log.push(what + ' ' + title)); return one }
        </script>"),
    });
    const LOG: &str = "return log.join()";
    glib::MainContext::default().block_on(async {
        go(&browser, &format!("{site}/one"), "Site").await;
        assert_eq!(ask_page(&browser, "return Notification.permission").await, "default");
        answer(&browser, "Notification.requestPermission()", "show notifications", "Allow", true).await;
        until_page_says(&browser, HEARD, "granted").await;
        assert!(browser.settings.borrow().permissions[&site]["notifications"]);

        ask_page(&browser, "notice('Howl', ''); return ''").await;
        until("Windows shows it", || notices::out() == ["Howl"]).await;
        until_page_says(&browser, LOG, "show Howl").await;
        let first = browser.current().unwrap();
        browser.open(&format!("{site}/two"), true);
        until("another tab is in front", || !Rc::ptr_eq(&browser.current().unwrap(), &first) && title(&browser) == "Site").await;
        notices::pretend("Howl", true);
        until("a click on it leads to its tab", || Rc::ptr_eq(&browser.current().unwrap(), &first)).await;
        until_page_says(&browser, LOG, "show Howl,click Howl").await;
        assert!(notices::out().is_empty());

        // One takes the place of another with the same tag, the user closes one, and the page one.
        ask_page(&browser, "log.length = 0; notice('One', 'same'); return ''").await;
        until("one is out", || notices::out() == ["One"]).await;
        ask_page(&browser, "notice('Two', 'same'); return ''").await;
        until("another in its place", || notices::out() == ["Two"]).await;
        until_page_says(&browser, "return String(log.includes('close One') && log.includes('show Two'))", "true").await;
        notices::pretend("Two", false);
        until_page_says(&browser, "return String(log.includes('close Two'))", "true").await;
        ask_page(&browser, "window.third = notice('Three', ''); return ''").await;
        until("a third is out", || notices::out() == ["Three"]).await;
        ask_page(&browser, "third.close(); return ''").await;
        until("the page takes it back", || notices::out().is_empty()).await;

        // From a worker, which has no page. It takes our patch 0061.
        if ask_page(&browser, "return typeof ServiceWorkerRegistration.prototype.showNotification").await == "function" {
            ask_page(&browser, "navigator.serviceWorker.onmessage = event => log.push(event.data); await navigator.serviceWorker.register('/worker.js'); const worker = await navigator.serviceWorker.ready; await worker.showNotification('From a worker'); return ''").await;
            until("the worker's is out", || notices::out() == ["From a worker"]).await;
            notices::pretend("From a worker", true);
            until_page_says(&browser, "return String(log.includes('clicked From a worker'))", "true").await;
        } else {
            println!("SKIPPED: this WebKit lets no worker show notices (patch 0061)");
        }

        ask_page(&browser, "notice('Last', ''); return ''").await;
        until("one more is out", || notices::out() == ["Last"]).await;
        let page = first.page().clone();
        drop(first); // Its page is there as long as somebody holds on to it.
        browser.close_page(&page);
        until("it goes with its page", || notices::out().is_empty()).await;
        pause(300).await;
        app.quit();
    });
    passed("sites_show_notices");
}

/// With devices that WebKit makes up. Skipped with a WebKit that was built without any.
#[test]
#[ignore]
fn sites_ask_for_the_camera() {
    const NAME: &str = "sites_ask_for_the_camera";
    const CAMERA: &str = "navigator.mediaDevices.getUserMedia({ audio: true, video: true }).then(stream => { window.ended = 0; window.stream = stream; stream.getTracks().forEach(track => track.onended = () => ended++); return 'got ' + stream.getTracks().length })";
    let (_data, app, browser) = start();
    let site = serve(|_| html("<title>Site</title>"));
    glib::MainContext::default().block_on(async {
        browser.engine().pretend_devices();
        go(&browser, &format!("{site}/one"), "Site").await;
        if ask_page(&browser, "return typeof navigator.mediaDevices").await != "object" {
            println!("SKIPPED: this WebKit was built without cameras and microphones");
            app.quit();
            passed(NAME);
        }
        assert_eq!(ask_page(&browser, "return typeof navigator.mediaDevices.getDisplayMedia").await, "undefined", "the screen cannot be captured here, so no page is told that it can");
        let tab = browser.current().unwrap();
        let icon = || tab.page().indicator_icon().and_then(|icon| IconExt::to_string(&icon)).map(String::from).unwrap_or_default();
        answer(&browser, CAMERA, "use your camera and microphone", "Block", false).await;
        until_page_says(&browser, HEARD, "NotAllowedError").await;
        assert_eq!(icon(), "");
        answer(&browser, CAMERA, "use your camera and microphone", "Allow", true).await;
        until_page_says(&browser, HEARD, "got 2").await;
        let kept = browser.settings.borrow().permissions[&site].clone();
        assert!(kept["camera"] && kept["microphone"]);
        until("the tab shows the camera", || icon() == "camera-web-symbolic").await;
        assert_eq!(tab.page().indicator_tooltip(), "Uses your camera and microphone");
        assert!(!tab.may_sleep(), "a tab that is used for a call stays awake");
        assert_eq!(ask_page(&browser, "return String((await navigator.mediaDevices.enumerateDevices()).some(device => device.label !== ''))").await, "true", "the page may choose among the devices by their names");
        match tab.view().unwrap().stops_capture() {
            Some(stop) => {
                stop();
                until_page_says(&browser, "return ended + stream.getTracks().map(track => track.readyState).join()", "2ended,ended").await;
                until("the icon goes", || icon().is_empty()).await;
                assert_eq!(browser.settings.borrow().permissions[&site], kept, "the answer stays");
            }
            None => println!("SKIPPED: this WebKit cannot end it (patch 0060)"),
        }
        begin(&browser, "navigator.mediaDevices.getUserMedia({ audio: true }).then(stream => (window.stream = stream, 'got ' + stream.getTracks().length))");
        until_page_says(&browser, HEARD, "got 1").await;
        assert!(question().is_none(), "the answer is remembered");
        ask_page(&browser, "stream.getTracks().forEach(track => track.stop()); return ''").await;
        until("nothing is in use any more", || icon().is_empty()).await;
        app.quit();
    });
    passed(NAME);
}
