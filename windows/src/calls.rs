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
    use crate::page_tests::{html, passed, serve, start, until};
    use gtk::glib;
    use gtk::prelude::*;
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};

    /// Two ends of a call in one page, which have to find each other and talk. Says what there is
    /// of WebRTC, in the page and in frames it makes on the spot, and then what was heard.
    const CALL: &str = include_str!("../../src/calls-test.html");
    const NONE: &str = "none /";
    const ON: &str = "heard hello";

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
            assert_eq!(ends(&browser, &base).await, NONE, "calls are off");
            browser.change(|s| s.calls = Calls::CallSites);
            assert_eq!(ends(&browser, &base).await, NONE, "an ordinary site finds nothing");
            // The switch under the lock, for this site alone.
            let (content, popover) = (gtk::Box::default(), gtk::Popover::new());
            let switch = |site: &str| site_row(&browser, &format!("{site}/"), &content, &popover).unwrap();
            assert!(!switch(&base).is_active());
            switch(&base).set_active(true);
            assert_eq!(ends(&browser, &base).await, ON);
            assert_eq!(ends(&browser, &other).await, NONE, "in the same tab");
            assert_eq!(ends(&browser, &base).await, ON);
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
            // Nothing is loaded twice, whatever the page before was.
            assert_eq!(asked.lock().unwrap().iter().filter(|path| ["/3", "/5"].contains(&path.as_str())).count(), 2);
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
}
