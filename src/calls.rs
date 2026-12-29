//! Calls in web pages. A tab has WebRTC switched off in WebKit itself until a site that may make
//! calls opens in it. The switch comes too late for a page that is on its way already, so that one
//! is loaded again. Behind it, the script of `core/src/calls.rs` holds where the switch cannot
//! follow: a page that was sent a form, or in a window that another page opened.
use crate::browser::{Browser, Tab};
use crate::{extensions, passwords};
use crate::settings::Calls;
use gtk::glib::{self, clone};
use gtk::prelude::*;
pub use r3dbrowser_core::calls::{CHOICES, KIND, allowed, set_site};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{ResponsePolicyDecision, UserContentInjectedFrames, UserScript, UserScriptInjectionTime, WebView};

/// What a tab's view was given.
pub struct Installed {
    source: String,
    script: UserScript,
}

/// The settings of WebKit for pages at `uri`.
fn wanted<'a>(browser: &'a Browser, uri: &str) -> &'a webkit6::Settings {
    let app = &browser.app;
    if allowed(&app.settings.borrow(), uri, browser.private) { &app.call_settings } else { &app.web_settings }
}

/// For the first page of a view, whose address is known before anything is there.
pub fn prepare(browser: &Browser, view: &WebView, uri: &str) {
    if view.uri().is_none() {
        view.set_settings(wanted(browser, uri));
    }
}

/// A page is shown that may have come whole from the tab's history, without an answer to wait for.
pub fn settle(browser: &Browser, tab: &Tab, uri: &str) {
    tab.shown.replace(uri.into());
    let Some(view) = tab.view().filter(|_| tab.extension.borrow().is_none()) else { return };
    let wanted = wanted(browser, uri);
    if WebViewExt::settings(&view).as_ref() != Some(wanted) && !(tab.from_page.get() && *wanted == browser.app.call_settings) {
        view.set_settings(wanted);
    }
}

/// The answer for the page at `uri` is there, and nothing of it is shown yet. Returns whether it is
/// loaded again, as this site needs the other settings.
pub fn cross(browser: &Browser, tab: &Tab, uri: &str, response: &ResponsePolicyDecision) -> bool {
    let Some(view) = tab.view().filter(|_| tab.extension.borrow().is_none()) else { return false };
    let wanted = wanted(browser, uri);
    let from_page = tab.from_page.get();
    // Loaded anew, a window would no longer know the page that opened it, which waits for its answer.
    if WebViewExt::settings(&view).as_ref() == Some(wanted) || (from_page && *wanted == browser.app.call_settings) {
        return false;
    }
    view.set_settings(wanted);
    let sent = response.request().and_then(|request| request.http_method()).is_some_and(|method| method != "GET");
    if from_page || sent {
        return false;
    }
    response.ignore();
    // An answer does not say which part of the page was asked for.
    let bare = |uri: &str| uri.split('#').next().unwrap_or_default().to_string();
    let whole = view.uri().map(String::from).filter(|shown| bare(shown) == bare(uri)).unwrap_or(uri.into());
    // Back and Forward have moved to the page in the tab's history already. Loaded as a new one it
    // would cut off what is behind it there.
    let current = view.back_forward_list().and_then(|list| list.current_item()).filter(|item| item.uri().is_some_and(|there| bare(&there) == bare(uri)));
    match current {
        Some(_) if bare(&tab.shown.borrow()) == bare(uri) => view.reload(),
        Some(item) => view.go_to_back_forward_list_item(&item),
        None => extensions::headers::load(browser, &view, &whole),
    }
    true
}

/// For the documents `tab` makes from now on. Called when `fingerprint::update` is: as the view is
/// made, and before a page arrives. Costs little while no answer changes.
pub fn update(browser: &Browser, tab: &Tab) {
    let Some(content) = tab.view().filter(|_| tab.extension.borrow().is_none()).and_then(|view| view.user_content_manager()) else { return };
    let wanted = r3dbrowser_core::calls::script(&browser.app.settings.borrow(), browser.private);
    if tab.calls.borrow().as_ref().map(|had| &had.source) == wanted.as_ref() {
        return;
    }
    if let Some(old) = tab.calls.take() {
        content.remove_script(&old.script);
    }
    if let Some(source) = wanted {
        let script = UserScript::new(&source, UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start, &[], &[]);
        content.add_script(&script);
        tab.calls.replace(Some(Installed { source, script }));
    }
}

/// The line in the panel under the address bar's lock that allows calls on the site shown.
pub fn site_row(browser: &Rc<Browser>, uri: &str, popover: &gtk::Popover) -> Option<gtk::Box> {
    passwords::origin(uri).filter(|_| !browser.private && browser.app.settings.borrow().calls == Calls::CallSites)?;
    let switch = gtk::Switch::builder().active(allowed(&browser.app.settings.borrow(), uri, false)).valign(gtk::Align::Center).build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&gtk::Label::builder().label("Calls on this site (WebRTC)").xalign(0.0).hexpand(true).build());
    line.append(&switch);
    let uri = uri.to_string();
    switch.connect_active_notify(clone!(
        #[weak]
        browser,
        #[weak]
        popover,
        move |switch| {
            browser.app.change(|s| set_site(s, &uri, switch.is_active()));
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
    use crate::testing::{self, page, serve, until};

    /// Two ends of a call in one page, which have to find each other and talk. Says what there is
    /// of WebRTC, in the page and in frames and a window it makes on the spot, and then what was heard.
    const CALL: &str = "<title>waiting</title><body><script>const say = (what) => document.title = location.pathname + ': ' + what; (async () => {
        const add = (to, more) => to.body.appendChild(Object.assign(document.createElement('iframe'), more)).contentWindow;
        const frame = add(document, {}), inner = add(frame.document, {}), written = add(document, { srcdoc: '<p>x' }), data = add(document, { sandbox: 'allow-scripts allow-same-origin' });
        const others = [frame, inner, written, data];
        const names = (w) => Object.getOwnPropertyNames(w).filter((name) => /^(webkit)?RTC/.test(name));
        if (!('RTCPeerConnection' in window)) return say(`none ${names(window)} / ${others.flatMap(names)}`);
        const [a, b] = [new RTCPeerConnection(), new RTCPeerConnection()];
        a.onicecandidate = (e) => e.candidate && b.addIceCandidate(e.candidate);
        b.onicecandidate = (e) => e.candidate && a.addIceCandidate(e.candidate);
        b.ondatachannel = (e) => e.channel.onmessage = (m) => say('heard ' + m.data);
        const channel = a.createDataChannel('words');
        channel.onopen = () => channel.send('hello');
        await a.setLocalDescription(await a.createOffer());
        await b.setRemoteDescription(a.localDescription);
        await b.setLocalDescription(await b.createAnswer());
        await a.setRemoteDescription(b.localDescription);
    })().catch((why) => say('failed ' + why))</script>";
    const NONE: &str = "none /";

    /// Where the installed WebKit has no WebRTC, only that nothing is there. Arch's has it since 14
    /// December 2026. The two ends hear each other only with GStreamer's webrtcbin (gst-plugins-bad).
    #[test]
    #[ignore = "opens windows: scripts/headless.sh 60 cargo test calls_are_found -- --ignored --nocapture"]
    fn calls_are_found_where_they_are_allowed() {
        let dir = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(dir.path()).await;
            let on = if app.call_settings == app.web_settings { NONE } else { "heard hello" };
            app.change(|s| s.calls = Calls::CallSites);
            let (_server, base, asked) = serve(|_, message| page(message, CALL));
            let other = base.replace("127.0.0.1", "localhost");
            let visits = std::cell::Cell::new(0);
            let title = |browser: &Browser| browser.current().and_then(|tab| tab.view()).and_then(|v| v.title()).unwrap_or_default().to_string();
            let ends = async |browser: &Rc<Browser>, site: &str| {
                visits.set(visits.get() + 1);
                let end = format!("/{}", visits.get());
                browser.navigate(&format!("{site}{end}"));
                until("the page", || browser.current().is_some_and(|tab| tab.uri().ends_with(&end) && tab.view().is_some_and(|v| !v.is_loading()))).await;
                until("an end", || title(browser).starts_with(&format!("{end}: "))).await;
                println!("{site}{}", title(browser));
                title(browser).split_once(": ").unwrap().1.to_string()
            };
            let browser = app.front();
            assert_eq!(ends(&browser, &base).await, NONE, "an ordinary site finds nothing");
            // The switch under the lock, for this site alone.
            let popover = gtk::Popover::new();
            let switch = || site_row(&browser, &format!("{base}/"), &popover).unwrap().last_child().and_downcast::<gtk::Switch>().unwrap();
            assert!(!switch().is_active());
            switch().set_active(true);
            assert_eq!(ends(&browser, &base).await, on);
            assert_eq!(ends(&browser, &other).await, NONE, "in the same tab");
            assert_eq!(ends(&browser, &base).await, on);
            // Back and forward through all of them, and each is what it was.
            let there = async |go: fn(&webkit6::WebView), end: &str, wanted: &str| {
                go(&browser.current_view().unwrap());
                until(end, || title(&browser) == format!("{end}: {wanted}")).await;
            };
            there(|view| view.go_back(), "/3", NONE).await;
            there(|view| view.go_back(), "/2", on).await;
            there(|view| view.go_forward(), "/3", NONE).await;
            there(|view| view.go_forward(), "/4", on).await;
            assert!(!browser.current_view().unwrap().can_go_forward());
            // The switch loads the page again, which stays one step of the history.
            browser.current_view().unwrap().go_back();
            until("/3", || title(&browser) == format!("/3: {NONE}")).await;
            let steps = || browser.current_view().and_then(|view| view.back_forward_list()).map(|list| (list.back_list().len(), list.forward_list().len()));
            let before = steps();
            site_row(&browser, &format!("{other}/"), &popover).unwrap().last_child().and_downcast::<gtk::Switch>().unwrap().set_active(true);
            until("the page with calls", || title(&browser) == format!("/3: {on}")).await;
            assert_eq!(steps(), before);
            app.change(|s| set_site(s, &other, false));
            // Loaded twice only where the page before was of the other kind.
            assert_eq!(asked.borrow().iter().filter(|path| *path == "/1").count(), 1);
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            assert_eq!(ends(&private, &base).await, NONE, "a private window uses nothing remembered");
            private.window.close();
            // Off completely, and everywhere.
            app.change(|s| s.calls = Calls::Off);
            assert!(site_row(&browser, &base, &popover).is_none());
            assert_eq!(ends(&browser, &base).await, NONE);
            app.change(|s| s.calls = Calls::Everywhere);
            assert_eq!(ends(&browser, &other).await, on);
            app.change(|s| s.calls = Calls::CallSites);
            assert_eq!(ends(&browser, &other).await, NONE);
            // Switched off before the browser starts, and before anything of it was ever on.
            let settings = crate::settings::Settings { calls: Calls::Off, ..Default::default() };
            let dir = tempfile::tempdir().unwrap();
            settings.save(&dir.path().join("settings.json")).unwrap();
            let off = testing::app(dir.path()).await;
            assert_eq!(ends(&off.front(), &base).await, NONE);
        });
    }
}
