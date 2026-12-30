//! Tests of what pages ask of the user, and of how links are clicked.
//! usage: dot-source env.ps1, then cargo test -- --ignored --nocapture NAME
use crate::browser::Browser;
use crate::page_tests::{ask, ask_page, button, go, html, passed, pause, serve, start, title, until, until_page_says, until_says};
use gtk::glib;
use adw::prelude::*;
use r3dbrowser_widgets::downloads::State;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SetCursorPos, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

const LEFT: usize = 1; // MK_LBUTTON and so on.
const SHIFT: usize = 4;
const CONTROL: usize = 8;
const MIDDLE: usize = 16;

fn window(browser: &Browser) -> HWND {
    browser.current().unwrap().view().unwrap().window()
}

/// Puts the mouse there and clicks, with a button and keys held. In the page's own pixels.
fn click(browser: &Browser, x: i32, y: i32, held: usize) {
    let page = window(browser);
    let mut at = POINT { x, y };
    let (down, up) = if held & MIDDLE != 0 { (WM_MBUTTONDOWN, WM_MBUTTONUP) } else { (WM_LBUTTONDOWN, WM_LBUTTONUP) };
    // SAFETY: a window that is open; the messages carry only numbers.
    unsafe {
        ClientToScreen(page, &mut at);
        SetCursorPos(at.x, at.y);
        let place = (y << 16 | x) as LPARAM;
        let keys = held & (SHIFT | CONTROL);
        PostMessageW(page, WM_MOUSEMOVE, keys, place);
        PostMessageW(page, down, held, place);
        PostMessageW(page, up, keys, place);
    }
}

/// The window of ours that says this.
fn asking(heading: &str) -> Option<adw::Window> {
    fn says(widget: &gtk::Widget, text: &str) -> bool {
        widget.downcast_ref::<gtk::Label>().is_some_and(|label| label.label() == text) || std::iter::successors(widget.first_child(), |child| child.next_sibling()).any(|child| says(&child, text))
    }
    gtk::Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<adw::Window>().ok()).find(|window| window.is_visible() && says(window.upcast_ref(), heading))
}

fn press(window: &adw::Window, label: &str) {
    button(window, label).unwrap_or_else(|| panic!("no button \"{label}\"")).emit_clicked();
}

/// A site that lets nobody in but "wolf" with "howl", whichever page is asked for.
fn locked_site() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let length = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..length]).into_owned();
            let right = request.contains("Authorization: Basic d29sZjpob3ds");
            let (status, body) = if right { ("200 OK", "<title>Inside</title>") } else { ("401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"The den\"", "<title>Outside</title>") };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    site
}

const LINK: &str = "<title>Link</title><style>* { margin: 0 }</style><a href=/other style='display: block; height: 100vh; background: teal'>A link</a>";

#[test]
#[ignore]
fn links_open_as_they_are_clicked() {
    let (_data, app, browser) = start();
    let site = serve(|path| match path {
        "/" => html(LINK),
        "/mail" => html("<title>Mail</title><style>* { margin: 0 }</style><a href='mailto:wolf@example.test' style='display: block; height: 100vh'>Write</a>"),
        _ => html("<title>Other</title>Other"),
    });
    glib::MainContext::default().block_on(async {
        go(&browser, &format!("{site}/"), "Link").await;
        let tabs = || (0..browser.tabs.n_pages()).map(|at| browser.tabs.nth_page(at).title().to_string()).collect::<Vec<_>>();
        click(&browser, 200, 100, MIDDLE);
        until("the middle button opens a tab behind, which loads", || tabs() == ["Link", "Other"] && title(&browser) == "Link").await;
        click(&browser, 200, 100, LEFT | CONTROL);
        until("so does Ctrl", || tabs().len() == 3 && title(&browser) == "Link").await;
        click(&browser, 200, 100, LEFT | CONTROL | SHIFT);
        until("with Shift it is in front", || tabs().len() == 4 && title(&browser) == "Other").await;
        let first = browser.tab_of(&browser.tabs.nth_page(0)).unwrap();
        browser.select(&first);
        until("the first is in front again", || title(&browser) == "Link" && !first.view().unwrap().is_loading()).await;
        click(&browser, 200, 100, LEFT | SHIFT);
        until("Shift alone opens a window", || browser.windows.borrow().len() == 2).await;
        let other = browser.windows.borrow().iter().find(|window| !Rc::ptr_eq(window, &browser)).cloned().unwrap();
        until("with the page in it", || title(&other) == "Other").await;
        other.window().close();
        until("which closes", || browser.windows.borrow().len() == 1).await;

        // A tab goes with what is open over it.
        let last = browser.tab_of(&browser.tabs.nth_page(browser.tabs.n_pages() - 1)).unwrap();
        browser.select(&last);
        until("another tab is in front", || last.stack.is_mapped()).await;
        last.show_link(Some("https://wolf.example.test/"));
        browser.popup_blocked(&last, Some("https://wolf.example.test/".into()));
        assert!(last.panel("popup").is_some());
        browser.close_page(last.page());
        drop(last);
        until("it closes with a link's address on it", || tabs().len() == 3).await;
        browser.select(&first);
        until("the first is in front once more", || title(&browser) == "Link").await;

        // Where a link leads, and away from it again.
        browser.present();
        pause(300).await;
        click(&browser, 200, 100, LEFT);
        until("a plain click opens it here", || title(&browser) == "Other").await;
        // SAFETY: as in `click`. The first side button.
        unsafe {
            PostMessageW(window(&browser), WM_XBUTTONDOWN, 1 << 16, 0);
            PostMessageW(window(&browser), WM_XBUTTONUP, 1 << 16, 0);
        }
        until("the side button goes back", || title(&browser) == "Link").await;
        unsafe { PostMessageW(window(&browser), WM_XBUTTONDOWN, 2 << 16, 0) };
        until("and the other one forward", || title(&browser) == "Other").await;
        app.quit();
    });
    passed("links_open_as_they_are_clicked");
}

#[test]
#[ignore]
fn pages_ask_the_user() {
    let (_data, app, browser) = start();
    let locked = locked_site();
    let site = serve(|path| match path {
        "/words" => html("<title>Words</title>duck, Duck and duckling"),
        "/typed" => html("<title>Typed</title><style>* { margin: 0 }</style><textarea style='width: 100%; height: 100vh'></textarea><script>onbeforeunload = event => event.preventDefault()</script>"),
        "/fields" => html(
            "<title>Fields</title><style>* { margin: 0 } input { display: block; width: 300px; height: 60px; font-size: 20px }</style>
             <input id=day type=date value=2026-12-30><input id=colour type=color value='#ff0000'><input id=word list=words>
             <datalist id=words><option value=duck><option value=wolf></datalist>",
        ),
        _ => html("<title>Home</title>"),
    });
    glib::MainContext::default().block_on(async {
        // A name and a password.
        browser.current().unwrap().load(&format!("{locked}/"));
        until("the site asks who it is", || asking("Sign In").is_some()).await;
        let fill = |name: &str, password: &str| {
            let window = asking("Sign In").unwrap();
            fn entries(widget: &gtk::Widget, found: &mut Vec<gtk::Editable>) {
                if let Some(entry) = widget.dynamic_cast_ref::<gtk::Editable>().filter(|_| widget.is::<gtk::Entry>() || widget.is::<gtk::PasswordEntry>()) {
                    return found.push(entry.clone());
                }
                std::iter::successors(widget.first_child(), |child| child.next_sibling()).for_each(|child| entries(&child, found));
            }
            let mut found = vec![];
            entries(window.upcast_ref(), &mut found);
            assert_eq!(found.len(), 2);
            found[0].set_text(name);
            found[1].set_text(password);
            press(&window, "Sign In");
        };
        fill("wolf", "meow");
        pause(500).await;
        until("a wrong password is asked for again", || asking("Sign In").is_some()).await;
        fill("wolf", "howl");
        until("the right one lets in", || title(&browser) == "Inside" && asking("Sign In").is_none()).await;

        // How often the find bar finds something.
        go(&browser, &format!("{site}/words"), "Words").await;
        WidgetExt::activate_action(browser.window(), "win.find", None).unwrap();
        browser.find_entry.set_text("duck");
        until("three ducks", || browser.find_count.text() == "3 matches").await;
        browser.find_entry.set_text("cat");
        until("no cat", || browser.find_count.text() == "No matches" && browser.find_entry.has_css_class("error")).await;
        browser.find_entry.set_text("");

        // Something typed that would be lost.
        go(&browser, &format!("{site}/typed"), "Typed").await;
        click(&browser, 200, 100, LEFT);
        until_says(&browser, "return String(document.activeElement.tagName === 'TEXTAREA' && navigator.userActivation?.hasBeenActive !== false)", "true").await;
        browser.current().unwrap().load(&format!("{site}/home"));
        until("the page asks first", || asking("Leave This Page?").is_some()).await;
        press(&asking("Leave This Page?").unwrap(), "Stay");
        pause(500).await;
        assert_eq!(title(&browser), "Typed", "the user stays");
        assert!(!browser.current().unwrap().view().unwrap().is_loading(), "nothing is on its way any more");
        browser.current().unwrap().load(&format!("{site}/home"));
        until("it asks again", || asking("Leave This Page?").is_some()).await;
        press(&asking("Leave This Page?").unwrap(), "Leave");
        until("the user leaves", || title(&browser) == "Home").await;

        // Fields that are filled in with the mouse.
        go(&browser, &format!("{site}/fields"), "Fields").await;
        assert_eq!(ask(&browser, "return [...document.querySelectorAll('input')].map(field => field.type).join()").await, "date,color,text");
        let tab = browser.current().unwrap();
        ask_page(&browser, "return 'ready'").await;
        click(&browser, 285, 30, LEFT);
        until("the calendar opens", || tab.requests.calendar().is_some()).await;
        assert_eq!(tab.requests.calendar().unwrap().date().day_of_month(), 30);
        tab.requests.calendar().unwrap().select_day(&glib::DateTime::from_local(2027, 1, 2, 12, 0, 0.0).unwrap());
        until_page_says(&browser, "return day.value", "2027-01-02").await;
        assert!(tab.escape_picker());
        click(&browser, 150, 150, LEFT);
        pause(300).await;
        println!("ok: dates are picked; suggestions: {}", tab.requests.suggestions().map_or(0, |list| list.observe_children().n_items()));

        // A page behind asks when it is looked at, and not over the one in front.
        go(&browser, &format!("{site}/words"), "Words").await;
        let behind = browser.current().unwrap();
        browser.open(&format!("{site}/home"), true);
        until("another tab is in front", || title(&browser) == "Home").await;
        behind.view().unwrap().call_in(None, "setTimeout(() => window.said = confirm('Quack?'), 0); return ''", &[], |_| {});
        until("the tab behind wants something", || behind.page().needs_attention()).await;
        let ours = |text: &str| asking(text).is_some();
        assert!(!ours("Quack?"), "it does not ask over another page");
        browser.show_tab(&behind);
        until("it asks once it is in front", || ours("Quack?")).await;
        press(&asking("Quack?").unwrap(), "OK");
        until_page_says(&browser, "return String(window.said)", "true").await;
        app.quit();
    });
    passed("pages_ask_the_user");
}

#[test]
#[ignore]
fn downloads_are_kept_and_tried_again() {
    let (data, app, browser) = start();
    let site = serve(|path| match path {
        "/report.bin" => Some(("application/octet-stream", vec![7; 5000])),
        _ => html("<title>Home</title>"),
    });
    browser.settings.borrow_mut().download_dir = data.path().join("got").to_string_lossy().into();
    glib::MainContext::default().block_on(async {
        go(&browser, &format!("{site}/"), "Home").await;
        let items = || browser.downloads.items(&browser);
        // One that nobody answers for says so.
        r3dbrowser_widgets::downloads::Host::fetch(&browser, "http://127.0.0.1:9/gone.bin");
        until("it fails, and is listed", || matches!(&items()[..], [item] if matches!(&*item.state.borrow(), State::Failed(_)))).await;
        r3dbrowser_widgets::downloads::Host::fetch(&browser, &format!("{site}/report.bin"));
        until("a file is fetched by its address", || items().len() == 2 && *items()[0].state.borrow() == State::Done).await;
        assert_eq!(items()[0].status(), "5.0 kB — 127.0.0.1");
        assert_eq!(browser.downloads_said()[0], "5.0 kB — 127.0.0.1", "the list says so too, though it was never opened");
        assert_eq!(std::fs::read(data.path().join("got/report.bin")).unwrap(), [7; 5000]);
        assert_eq!(title(&browser), "Home", "no page has to go for it");
        until("they are written down", || std::fs::read_to_string(data.path().join("downloads.json")).is_ok_and(|kept| kept.contains("report.bin") && kept.contains("gone.bin"))).await;
        browser.downloads.clear_finished(&browser);
        assert!(items().is_empty() && data.path().join("got/report.bin").exists(), "off the list, and still there");

        // The list opens also with nothing in it, under a button that is only there for that long.
        browser.show_downloads();
        browser.downloads.clear_finished(&browser); // News of the list on the way must not hide the button again.
        until("the list is open", || browser.downloads_open()).await;
        assert_eq!(browser.downloads_said(), ["No downloads"]);
        browser.close_downloads();
        until("the list is closed", || !browser.downloads_open()).await;
        // From the menu too, and it has the keyboard, or Escape would not close it.
        browser.menu.popup();
        until("the menu is open", || browser.menu.popover().is_some_and(|menu| menu.is_visible())).await;
        r3dbrowser_widgets::menu::choose(&browser.menu, "Downloads");
        until("the list is open again", || browser.downloads_open()).await;
        pause(500).await;
        // SAFETY: a plain call.
        assert!(browser.downloads_open() && unsafe { GetFocus() } == browser.hwnd(), "it stays, and hears the keyboard");
        browser.close_downloads();
        // What asks is a window of its own. The page would cover what is drawn in the browser window.
        let shown = || gtk::Window::list_toplevels().into_iter().filter(|window| window.is_visible()).count();
        let before = shown();
        browser.import();
        until("the dialog has a window", || shown() > before).await;
        assert!(browser.window().visible_dialog().is_none());
        app.quit();
    });
    passed("downloads_are_kept_and_tried_again");
}

/// Tabs that are left and shown again while the computer is busy: their pages still move, and hear
/// the mouse. A page that takes every second update of the screen could be left without any (patch 0056).
#[test]
#[ignore]
fn pages_go_on_when_the_computer_is_busy() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (_data, app, browser) = start();
    let site = serve(|path| match path {
        "/one" => html("<title>One</title><p style='height: 100vh'>One<script>const next = () => requestAnimationFrame(next); next()</script>"),
        _ => html("<title>Two</title><p style='height: 100vh'>Two<script>const next = () => requestAnimationFrame(next); next()</script>"),
    });
    let busy = std::sync::Arc::new(AtomicBool::new(true));
    glib::MainContext::default().block_on(async {
        go(&browser, &format!("{site}/one"), "One").await;
        let one = browser.current().unwrap();
        browser.open(&format!("{site}/two"), true);
        until("the second page is there", || title(&browser) == "Two" && browser.current().and_then(|tab| tab.view()).is_some_and(|view| !view.is_loading())).await;
        let two = browser.current().unwrap();
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            let busy = busy.clone();
            std::thread::spawn(move || while busy.load(Ordering::Relaxed) {});
        }
        for round in 0..40 {
            browser.select(if round % 2 == 0 { &one } else { &two });
            pause(60).await;
            click(&browser, 200, 100 + round, LEFT);
            pause(300).await;
        }
        busy.store(false, Ordering::Relaxed);
        for tab in [&one, &two] {
            browser.select(tab);
            pause(500).await;
            let moves = "let frames = 0; const next = () => { frames++; requestAnimationFrame(next) }; next();
                await new Promise(done => setTimeout(done, 1000)); return String(frames > 9)";
            assert_eq!(ask_page(&browser, moves).await, "true", "{} is drawn again and again", title(&browser));
            ask_page(&browser, "globalThis.clicks = 0; addEventListener('click', () => clicks++); return ''").await;
            click(&browser, 200, 100, LEFT);
            until_page_says(&browser, "return String(clicks)", "1").await;
        }
        app.quit();
    });
    passed("pages_go_on_when_the_computer_is_busy");
}

/// Feeds such as YouTube Shorts: one notch of the wheel is one video, however fast they come.
#[test]
#[ignore]
fn a_notch_of_the_wheel_is_one_video() {
    const FEED: &str = "<title>Feed</title><style>body { margin: 0 }
        #feed { height: 100vh; overflow-y: scroll; scroll-snap-type: y mandatory }
        section { height: 100%; scroll-snap-align: start; scroll-snap-stop: always }</style>
        <div id=feed></div><script>feed.innerHTML = '<section>video</section>'.repeat(30)</script>";
    let (_data, app, browser) = start();
    let site = serve(|_| html(FEED));
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Feed").await;
        let page = window(&browser);
        let mut at = POINT { x: 200, y: 150 };
        // SAFETY: a window that is open; the message carries only numbers.
        unsafe {
            PostMessageW(page, WM_MOUSEMOVE, 0, (at.y << 16 | at.x) as LPARAM);
            ClientToScreen(page, &mut at);
            SetCursorPos(at.x, at.y);
        }
        pause(500).await;
        for (notch, count, apart, rests_at) in [(-120i16, 1, 0, "1"), (-120, 4, 120, "5"), (-120, 6, 30, "11"), (120, 3, 60, "8"), (120, 9, 40, "0")] {
            for _ in 0..count {
                // SAFETY: as above.
                unsafe { PostMessageW(page, WM_MOUSEWHEEL, usize::from(notch as u16) << 16, (at.y as LPARAM) << 16 | (at.x as LPARAM & 0xffff)) };
                pause(apart).await;
            }
            pause(1500).await;
            assert_eq!(ask_page(&browser, "return String(feed.scrollTop / feed.clientHeight)").await, rests_at, "after {count} notches {apart} ms apart");
        }
        app.quit();
    });
    passed("a_notch_of_the_wheel_is_one_video");
}

#[test]
#[ignore]
fn private_windows_know_nothing_of_each_other() {
    let (_data, app, browser) = start();
    let site = serve(|_| html("<title>Site</title>"));
    glib::MainContext::default().block_on(async {
        let (one, two) = (browser.open_window(true), browser.open_window(true));
        for window in [&one, &two] {
            window.open("", true);
            window.present();
        }
        go(&one, &site, "Site").await;
        ask_page(&one, "document.cookie = 'who=wolf'; return ''").await;
        go(&one, &format!("{site}/again"), "Site").await;
        until_page_says(&one, "return document.cookie", "who=wolf").await;
        go(&two, &site, "Site").await;
        assert_eq!(ask_page(&two, "return document.cookie").await, "", "another private window is somebody else");
        one.window().close();
        until("the first closes", || browser.windows.borrow().len() == 2).await;
        go(&two, &format!("{site}/more"), "Site").await;
        println!("ok: the other goes on");
        app.quit();
    });
    passed("private_windows_know_nothing_of_each_other");
}
