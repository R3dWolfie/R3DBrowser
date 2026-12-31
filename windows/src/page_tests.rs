//! Tests of what one does with a page, each with a browser and a site of its own on this computer.
//! They open a window for some seconds and need our own build of WebKit.
//! usage: dot-source env.ps1, then cargo test -- --ignored --nocapture NAME
use crate::accounts_tests::{click_at, press};
use crate::browser::Browser;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;

/// A browser with an empty profile and without filter lists, so that it stays off the internet.
pub fn start() -> (tempfile::TempDir, adw::Application, Rc<Browser>) {
    // Ending while WebKit runs hangs, so a failure stops the process where it stands.
    std::panic::set_hook(Box::new(|why| {
        eprintln!("{why}");
        std::process::abort();
    }));
    let data = tempfile::tempdir().unwrap();
    crate::find_gstreamer(data.path());
    crate::webkit::load(&crate::webkit_dir()).unwrap();
    adw::init().unwrap();
    let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
    app.register(gio::Cancellable::NONE).unwrap();
    let browser = Browser::new(&app, data.path());
    browser.settings.borrow_mut().disabled_lists = r3dbrowser_core::filters::LISTS.iter().map(|list| list.2.to_string()).collect();
    browser.present();
    (data, app, browser)
}

/// What a site answers to a path: the type and the body, or nothing for a page that is not there.
pub type Answer = Option<(&'static str, Vec<u8>)>;

/// A site on this computer. Returns its address, without a slash at the end.
pub fn serve(answer: impl Fn(&str) -> Answer + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let length = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..length]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default().to_string();
            // "Range: bytes=100-" or "bytes=100-199". A film can only be repeated from a server that knows it.
            let part = request.lines().find_map(|line| line.strip_prefix("Range: bytes=")).and_then(|range| range.trim().split_once('-'));
            let (status, kind, body, more) = match answer(&path) {
                Some((kind, body)) => match part {
                    Some((from, to)) if from.parse::<usize>().is_ok_and(|from| from < body.len()) => {
                        let (all, from) = (body.len(), from.parse::<usize>().unwrap());
                        let to = to.parse::<usize>().unwrap_or(all).min(all - 1);
                        ("206 Partial Content", kind, body[from..=to].to_vec(), format!("Content-Range: bytes {from}-{to}/{all}\r\n"))
                    }
                    _ => ("200 OK", kind, body, "Accept-Ranges: bytes\r\n".into()),
                },
                None => ("404 Not Found", "text/plain", b"not here".to_vec(), String::new()),
            };
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{more}Connection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
        }
    });
    site
}

pub fn html(page: &str) -> Answer {
    Some(("text/html; charset=utf-8", page.as_bytes().to_vec()))
}

pub async fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "timed out: {what}");
        glib::timeout_future(Duration::from_millis(50)).await;
    }
    println!("ok: {what}"); // The last one printed tells where a crash happened.
}

pub async fn pause(milliseconds: u64) {
    glib::timeout_future(Duration::from_millis(milliseconds)).await;
}

pub fn title(browser: &Browser) -> String {
    browser.tabs.selected_page().map(|page| page.title().to_string()).unwrap_or_default()
}

/// Loads an address in the tab in front and waits for the page with this title.
pub async fn go(browser: &Rc<Browser>, uri: &str, titled: &str) {
    browser.current().expect("a tab is in front").load(uri);
    // The page before may have the same title, and goes on for a moment.
    let there = || title(browser) == titled && browser.current().and_then(|tab| tab.view()).is_some_and(|view| !view.is_loading() && view.shown().trim_end_matches('/') == uri.trim_end_matches('/'));
    until(&format!("the page \"{titled}\" has loaded"), there).await;
}

/// What the body of a function returns in the page in front, in the world of our scripts.
pub async fn ask(browser: &Browser, body: &str) -> String {
    ask_view(&browser.current().and_then(|tab| tab.view()).expect("a page is in front"), body).await
}

/// The same in any page.
pub async fn ask_view(view: &crate::webkit::View, body: &str) -> String {
    let said: Rc<RefCell<Option<String>>> = Rc::default();
    let heard = said.clone();
    view.call(body, &[], move |now| drop(heard.replace(Some(now.unwrap_or_else(|| "no answer".into())))));
    until(&format!("the page answers: {}", body.chars().take(60).collect::<String>()), || said.borrow().is_some()).await;
    said.take().unwrap()
}

/// The same in the page's own world, where its own variables are.
pub async fn ask_page(browser: &Browser, body: &str) -> String {
    let view = browser.current().and_then(|tab| tab.view()).expect("a page is in front");
    let said: Rc<RefCell<Option<String>>> = Rc::default();
    let heard = said.clone();
    view.call_in(None, body, &[], move |now| drop(heard.replace(Some(now.unwrap_or_else(|| "no answer".into())))));
    until(&format!("the page itself answers: {}", body.chars().take(60).collect::<String>()), || said.borrow().is_some()).await;
    said.take().unwrap()
}

/// Asks the page in front again and again, until it says this.
pub async fn until_says(browser: &Browser, body: &str, wanted: &str) {
    let start = Instant::now();
    loop {
        let said = ask(browser, body).await;
        if said == wanted {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "timed out: the page said \"{said}\" and not \"{wanted}\"");
        pause(200).await;
    }
}
/// The same with `ask_page`.
pub async fn until_page_says(browser: &Browser, body: &str, wanted: &str) {
    let start = Instant::now();
    loop {
        let said = ask_page(browser, body).await;
        if said == wanted {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "timed out: the page said \"{said}\" and not \"{wanted}\"");
        pause(200).await;
    }
}

/// The button with this label somewhere inside a widget.
pub fn button(within: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
    let mut next = within.as_ref().first_child();
    while let Some(child) = next {
        if let Some(button) = child.downcast_ref::<gtk::Button>().filter(|button| button.label().as_deref() == Some(label)) {
            return Some(button.clone());
        }
        if let Some(found) = button(&child, label) {
            return Some(found);
        }
        next = child.next_sibling();
    }
    None
}

/// The heading of what a tab shows in place of a page that did not load, if it shows that.
pub fn failure(tab: &crate::tab::Tab) -> Option<String> {
    let page = tab.stack.visible_child().filter(|_| tab.failed())?.downcast::<adw::StatusPage>().ok()?;
    Some(page.title().into())
}

/// The end of a test that passed. WebKit does not let its thread, here the test's own, come to an end.
pub fn passed(name: &str) -> ! {
    println!("{name} passed");
    std::process::exit(0)
}

mod pip {
    use super::*;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetParent, GetWindowLongPtrW, GetWindowRect, IsWindowVisible, WS_EX_TOPMOST};

    const PLAYER: &str = "<!doctype html><title>player</title><body style='margin:40px'><h1>A film</h1>
        <div style='transform:scale(0.9);overflow:hidden;width:320px'><video id=film src=/film.webm muted autoplay loop width=320 height=180></video></div>
        <p>And a page around it.</p>";

    /// The video of a tab goes into a small window that stays on top, plays on there, fills it,
    /// and comes back. One that plays with sound goes by itself when its tab is left.
    #[test]
    #[ignore]
    fn a_film_goes_on_in_a_window_of_its_own() {
        let (_data, app, browser) = start();
        // So that it may go on with sound: nobody has clicked in the page.
        browser.settings.borrow_mut().autoplay = r3dbrowser_core::settings::Autoplay::Allow;
        let site = serve(|path| match path {
            "/film.webm" => Some(("video/webm", include_bytes!("../video-test-vp9-opus.webm").to_vec())),
            "/plain" => html("<!doctype html><title>plain</title><p>No video here."),
            _ => html(PLAYER),
        });
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/plain"), "plain").await;
            browser.toggle_pip();
            pause(500).await;
            let tab = browser.current().unwrap();
            assert!(!tab.in_pip(), "a page without a video has no small window");

            go(&browser, &format!("{site}/"), "player").await;
            until_says(&browser, "return String(film.readyState > 2 && !film.paused && film.currentTime > 0)", "true").await;
            let view = tab.view().unwrap();
            let main = unsafe { GetParent(view.window()) };
            browser.toggle_pip();
            until("the video is in a small window", || tab.in_pip()).await;
            until("the page is in another window, and shown", || unsafe { GetParent(view.window()) != main && IsWindowVisible(view.window()) != 0 }).await;
            let small = unsafe { GetParent(view.window()) };
            pause(500).await;
            assert!(unsafe { GetWindowLongPtrW(small, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST != 0, "the small window stays on top");
            assert_eq!(tab.stack.visible_child_name().as_deref(), Some("pip"), "the tab shows a note where its page was");
            // The video fills the page, which fills the small window.
            let shape = ask(&browser, "const box = film.getBoundingClientRect(); return [box.left, box.top, box.width === innerWidth, box.height === innerHeight, getComputedStyle(document.querySelector('h1')).visibility].join()").await;
            assert_eq!(shape, "0,0,true,true,hidden");
            let (mut page, mut window) = (RECT::default(), RECT::default());
            unsafe { (GetWindowRect(view.window(), &mut page), GetWindowRect(small, &mut window)) };
            println!("the small window is at {},{} to {},{}, its page at {},{} to {},{}", window.left, window.top, window.right, window.bottom, page.left, page.top, page.right, page.bottom);
            assert!(page.right - page.left >= 200 && page.left >= window.left && page.right <= window.right, "the page is inside the small window");
            // A player that starts anew with another film element, as YouTube's may in a small window.
            ask(&browser, "film.replaceWith(film.cloneNode()); return ''").await;
            pause(4500).await;
            assert!(tab.in_pip(), "the small window closed when the page made its film anew");
            until_says(&browser, "const box = film.getBoundingClientRect(); return [box.left, box.top, box.width === innerWidth, box.height === innerHeight].join()", "0,0,true,true").await;
            until_says(&browser, "return String(film.readyState > 2 && !film.paused)", "true").await;
            let before: f64 = ask(&browser, "return String(film.currentTime + film.played.length)").await.parse().unwrap();
            pause(1200).await;
            assert_eq!(ask(&browser, "return String(!film.paused)").await, "true", "it plays on, at {before}");
            assert!(!tab.may_sleep(), "a tab whose video is shown does not sleep");

            browser.toggle_pip();
            until("the page is back in its tab", || !tab.in_pip() && unsafe { GetParent(view.window()) == main && IsWindowVisible(view.window()) != 0 }).await;
            assert_eq!(ask(&browser, "return [getComputedStyle(document.querySelector('h1')).visibility, film.hasAttribute('r3d-pip'), typeof globalThis.r3dPip].join()").await, "visible,false,undefined");
            assert_eq!(tab.stack.visible_child_name().as_deref(), Some("web"));

            // The film is two seconds long: it goes round.
            until_says(&browser, "film.r3dRounds ??= (film.addEventListener('seeked', () => film.r3dRounds++), 0); return String(film.r3dRounds > 1)", "true").await;

            // With sound, it goes by itself when its tab is left, and comes back with it.
            ask(&browser, "film.muted = false; return ''").await;
            until("the tab plays sound", || view.plays_sound()).await;
            browser.open(&format!("{site}/plain"), true);
            until("leaving the tab sends its video to a small window", || tab.in_pip()).await;
            browser.tabs.set_selected_page(tab.page());
            until("coming back ends that", || !tab.in_pip()).await;
            // Not when the setting is off.
            browser.settings.borrow_mut().pip_auto = false;
            browser.tabs.select_next_page();
            pause(1500).await;
            assert!(!tab.in_pip(), "it stays in its tab when asked to");

            // A page that goes elsewhere takes its video along.
            browser.tabs.set_selected_page(tab.page());
            pause(300).await;
            browser.toggle_pip();
            until("in a small window once more", || tab.in_pip()).await;
            tab.load(&format!("{site}/plain"));
            until("the next page is back in the tab", || !tab.in_pip() && title(&browser) == "plain").await;
            app.quit();
        });
        passed("a_film_goes_on_in_a_window_of_its_own");
    }
}

mod reader {
    use super::*;
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindowVisible, PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};

    const ARTICLE: &str = r#"<!doctype html><html lang="en"><head><title>How Ducks Sleep - The Pond</title>
<meta property="og:site_name" content="The Pond"><meta name="author" content="Mallory Drake">
<script>window.alive = 1;</script></head>
<body><nav><a href="/">Home</a> <a href="/about">About</a></nav>
<article><h1>How Ducks Sleep</h1>
<p>Ducks sleep with one eye open, and the half of the brain behind it awake. PARAGRAPH</p>
<p><img src="/duck.png" alt="A duck" onerror="document.documentElement.dataset.ran = 'img'"> PARAGRAPH</p>
<p>Read <a id="next" href="/next">the next part</a>, or <a id="evil" href="javascript:document.documentElement.dataset.ran='link'">this</a>. PARAGRAPH</p>
<p>PARAGRAPH</p><p>PARAGRAPH</p><p>PARAGRAPH</p>
<script>document.documentElement.dataset.ran = 'script'</script>
</article><footer style="height:3000px">Footer</footer></body></html>"#;

    /// An article is found, shown alone in a page that runs nothing, and the page under it stays.
    #[test]
    #[ignore]
    fn reader_view_shows_the_article_and_back_returns_to_the_page() {
        let (_data, app, browser) = start();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let noted = asked.clone();
        let site = serve(move |path| {
            noted.lock().unwrap().push(path.to_string());
            let filler = "The ducks at the end of a row keep the eye that faces away from the others open, and turn round now and then to rest the other half. ".repeat(4);
            match path {
                "/plain" => html("<!doctype html><title>Plain</title><body><input></body>"),
                "/next" => html("<!doctype html><title>Next</title><p>Next."),
                // No such picture: its "onerror" would run, if anything did.
                "/duck.png" => None,
                _ => html(&ARTICLE.replace("PARAGRAPH", &filler)),
            }
        });
        let hits = |path: &str| asked.lock().unwrap().iter().filter(|asked| *asked == path).count();
        glib::MainContext::default().block_on(async {
            // A page that is no article has no button, and the command says why nothing happens.
            go(&browser, &format!("{site}/plain"), "Plain").await;
            let tab = browser.current().unwrap();
            until("the plain page was looked at", || tab.readerable.get() == Some(false)).await;
            browser.toggle_reader();
            pause(500).await;
            assert!(tab.reader().is_none(), "a page without an article has no reader view");

            let uri = format!("{site}/article");
            go(&browser, &uri, "How Ducks Sleep - The Pond").await;
            until("the article is found", || tab.readerable.get() == Some(true)).await;
            let view = tab.view().unwrap();
            gtk::prelude::WidgetExt::activate_action(browser.window(), "win.reader-view", None).unwrap();
            until("reader view opens", || tab.reader().is_some()).await;
            let reader = tab.reader().unwrap();
            until("the article is in it", || !reader.is_loading() && reader.title() == "How Ducks Sleep - The Pond").await;
            until("the article is shown and the page under it is not", || unsafe { IsWindowVisible(reader.window()) != 0 && IsWindowVisible(view.window()) == 0 }).await;
            assert_eq!(ask_view(&reader, "return document.querySelector('h1').textContent").await, "How Ducks Sleep - The Pond");
            assert_eq!(ask_view(&reader, "return document.querySelector('.site').textContent").await, "The Pond");
            assert_eq!(ask_view(&reader, "return document.querySelector('.about').textContent").await, "Mallory Drake · 3 min read");
            let text = ask_view(&reader, "return document.querySelector('article').textContent").await;
            assert!(text.contains("one eye open") && !text.contains("Footer") && !text.contains("About"), "{text}");
            // The tab still names the real page.
            assert_eq!(tab.uri(), uri);

            // Pictures are fetched; nothing in the article runs, and none of our scripts for pages is there.
            until("the article's picture is asked for again", || hits("/duck.png") >= 2).await;
            pause(300).await;
            assert_eq!(ask_view(&reader, "return document.querySelector('img').src").await, format!("{site}/duck.png"));
            assert_eq!(ask_view(&reader, "return String(document.documentElement.dataset.ran)").await, "undefined", "a script ran in reader view");
            // Its looks are the browser's: the style sheet is there, with the text size of the settings.
            let size = "return String(Math.round(parseFloat(getComputedStyle(document.documentElement).fontSize) * 10))";
            assert_eq!(ask_view(&reader, size).await, "180");
            browser.reader_text_size(true);
            pause(500).await;
            assert_eq!(ask_view(&reader, size).await, "198", "the open article follows the text size");
            assert_eq!(browser.settings.borrow().reader_text_size, 110);

            // Back closes reader view, and the page is as it was.
            browser.go_back();
            until("the page is back", || tab.reader().is_none() && unsafe { IsWindowVisible(view.window()) != 0 }).await;
            assert_eq!(title(&browser), "How Ducks Sleep - The Pond");
            assert_eq!(ask(&browser, "return String(document.documentElement.dataset.ran)").await, "img", "the page itself was left alone, whose picture is missing");

            // A link in the article opens in the tab, as a link of the page would.
            browser.toggle_reader();
            until("reader view once more", || tab.reader().is_some_and(|reader| !reader.is_loading() && !reader.title().is_empty())).await;
            let reader = tab.reader().unwrap();
            ask_view(&reader, "document.getElementById('evil').click(); return ''").await;
            // With the mouse: only a click of the user's leads anywhere.
            let place = ask_view(&reader, "const link = document.getElementById('next'); link.scrollIntoView({ block: 'center' }); const box = link.getBoundingClientRect(); return [box.left + box.width / 2, box.top + box.height / 2].map((at) => Math.round(at * devicePixelRatio)).join()").await;
            let (x, y) = place.split_once(',').map(|(x, y)| (x.parse::<isize>().unwrap(), y.parse::<isize>().unwrap())).unwrap();
            pause(300).await;
            for (message, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
                unsafe { PostMessageW(reader.window(), message, buttons, y << 16 | x) };
            }
            until("the link opens in the tab", || title(&browser) == "Next").await;
            until("reader view has closed", || tab.reader().is_none()).await;
            assert_eq!(tab.uri(), format!("{site}/next"));
            app.quit();
        });
        passed("reader_view_shows_the_article_and_back_returns_to_the_page");
    }
}

mod errors {
    use super::*;

    /// A dead port and a site that only speaks plain HTTP: each error says what happened and offers what helps.
    #[test]
    #[ignore]
    fn failed_loads_say_why() {
        let (_data, app, browser) = start();
        let site = serve(|_| html("<!doctype html><title>Plain</title>plain"));
        // A port that was free a moment ago: nothing listens there.
        let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let dead = |path: &str| format!("http://127.0.0.1:{dead}/{path}");
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/"), "Plain").await;
            let tab = browser.current().unwrap();

            // Nothing listens here. The error names the address; the page before it is still there.
            tab.load(&dead(""));
            until("the connection error", || tab.failed()).await;
            assert_eq!(failure(&tab).as_deref(), Some("Connection Refused"));
            assert_eq!(tab.uri(), dead(""));
            assert!(button(&tab.stack, "Try Without Encryption").is_none());
            button(&tab.stack, "Go Back").expect("the page before can be gone back to").emit_clicked();
            assert!(!tab.failed());
            assert_eq!(tab.uri(), format!("{site}/"));
            assert_eq!(tab.stack.visible_child_name().as_deref(), Some("web"));

            // Try Again loads the address that failed, not the page before it.
            tab.load(&dead("again"));
            until("the next error", || tab.failed()).await;
            button(&tab.stack, "Try Again").unwrap().emit_clicked();
            pause(300).await;
            until("the retry fails too", || tab.failed() && tab.view().is_some_and(|view| !view.is_loading())).await;
            assert_eq!(tab.uri(), dead("again"));

            // A typed address that was tried with https first offers plain http. The site answers
            // the start of an encrypted connection in plain HTTP, as real servers do.
            let guess = site.replace("http://", "https://") + "/";
            tab.load(&guess);
            tab.guessed.replace(guess.clone());
            until("the handshake error", || tab.failed() && tab.uri().starts_with("https://")).await;
            assert_eq!(failure(&tab).as_deref(), Some("No Secure Connection"));
            button(&tab.stack, "Try Without Encryption").expect("plain HTTP is offered").emit_clicked();
            until("the plain page", || title(&browser) == "Plain" && !tab.failed()).await;
            assert!(tab.uri().starts_with("http://"));
            app.quit();
        });
        passed("failed_loads_say_why");
    }
}

mod saving {
    use super::*;

    /// Three bands, each 900 high, under a bar that stays at the top of the window.
    const TALL: &str = "<!doctype html><title>Tall: a/page?</title><body style='margin:0'>
        <div style='position:fixed;top:0;left:0;right:0;height:40px;background:rgb(255,255,0)'></div>
        <div style='height:900px;background:rgb(200,0,0)'></div><div style='height:900px;background:rgb(0,160,0)'></div><div style='height:900px;background:rgb(0,0,220)'></div>";

    /// The whole page is in the picture, each part once, and what stays in place only at the top.
    #[test]
    #[ignore]
    fn the_whole_page_is_in_the_picture_and_the_page_is_saved() {
        let (data, app, browser) = start();
        let site = serve(|_| html(TALL));
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/"), "Tall: a/page?").await;
            let tab = browser.current().unwrap();
            ask(&browser, "scrollTo(0, 700); return ''").await;
            let folder = data.path().join("shots");
            let shot = browser.take_screenshot(&tab, &folder).await.expect("a picture is taken");
            println!("the picture is {}", shot.path.display());
            assert!(!shot.cut && shot.path.starts_with(&folder));
            let name = shot.path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(name.starts_with("Tall a page_ ") && name.ends_with(".png"), "{name}");
            let picture = gtk::gdk::Texture::from_filename(&shot.path).expect("it is a picture");
            let (wide, tall) = (picture.width() as usize, picture.height() as usize);
            let scale = tall as f64 / 2700.0;
            println!("{wide} by {tall}, {scale} pixels for one of the page's");
            assert!((1.0..=3.0).contains(&scale) && (scale.fract() == 0.0), "the picture is as tall as the page: {tall}");
            let mut pixels = vec![0u8; wide * tall * 4];
            picture.download(&mut pixels, wide * 4);
            // Blue, green, red of the pixel in the middle of a row of the page.
            let at = |row: f64| {
                let start = ((row * scale) as usize * wide + wide / 2) * 4;
                (pixels[start + 2], pixels[start + 1], pixels[start])
            };
            assert_eq!(at(20.0), (255, 255, 0), "the bar is at the top");
            for (row, colour) in [(60.0, (200, 0, 0)), (890.0, (200, 0, 0)), (910.0, (0, 160, 0)), (1350.0, (0, 160, 0)), (1790.0, (0, 160, 0)), (1810.0, (0, 0, 220)), (2690.0, (0, 0, 220))] {
                assert_eq!(at(row), colour, "row {row} of the page");
            }
            // The page is where it was, and has its bar again.
            assert_eq!(ask(&browser, "return [scrollY, getComputedStyle(document.querySelector('div')).visibility, typeof globalThis.r3dShot].join()").await, "700,visible,undefined");

            // Saved as a file, it names where its pictures are.
            let file = data.path().join("saved.html");
            browser.write_page(&tab.view().unwrap(), &file).await.expect("the page is written");
            // Whole, in one file, where this build of WebKit packs pages; it says which it is.
            match crate::saving::archive(&tab.view().unwrap()).await {
                Some(whole) => {
                    let text = String::from_utf8_lossy(&whole).into_owned();
                    println!("WebKit packs pages: {} bytes", whole.len());
                    assert!(text.contains("multipart/related") && text.contains("Tall: a/page?"), "{}", &text[..text.len().min(600)]);
                }
                None => println!("WebKit does not pack pages: Save Page As writes the markup alone"),
            }
            let saved = std::fs::read_to_string(&file).unwrap();
            assert!(saved.starts_with("\u{feff}<!DOCTYPE html>") && saved.contains(&format!("<base href=\"{site}/\">")) && saved.contains("<title>Tall: a/page?</title>"), "{saved}");
            app.quit();
        });
        passed("the_whole_page_is_in_the_picture_and_the_page_is_saved");
    }
}

mod gestures {
    use super::*;
    use crate::gestures::following;
    use r3dbrowser_core::gestures::Direction;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EndMenu, KillTimer, PostMessageW, SetCursorPos, SetTimer, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP};

    const RIGHT_HELD: usize = 2; // MK_RBUTTON

    fn at(x: i32, y: i32) -> LPARAM {
        (y << 16 | x) as LPARAM
    }

    /// The pointer itself goes there, as Windows says now and then where it is.
    fn point(window: HWND, x: i32, y: i32) {
        let mut place = POINT { x, y };
        // SAFETY: plain calls.
        unsafe {
            ClientToScreen(window, &mut place);
            SetCursorPos(place.x, place.y);
        }
    }

    /// The right button goes down at 600, 300 and the pointer goes this far, in steps.
    async fn draw(window: HWND, legs: &[(i32, i32)]) {
        point(window, 600, 300);
        pause(100).await;
        unsafe { PostMessageW(window, WM_RBUTTONDOWN, RIGHT_HELD, at(600, 300)) };
        // Only once the page has left the click to the browser is what follows a gesture.
        until("the page leaves the right click to the browser", || following().is_some()).await;
        let (mut x, mut y) = (600, 300);
        for (dx, dy) in legs {
            for _ in 0..10 {
                (x, y) = (x + dx / 10, y + dy / 10);
                point(window, x, y);
                unsafe { PostMessageW(window, WM_MOUSEMOVE, RIGHT_HELD, at(x, y)) };
                pause(10).await;
            }
        }
    }

    /// Ends a menu that is open, as a click beside it would: the test could not go on under one.
    unsafe extern "system" fn end_menu(_: HWND, _: u32, _: usize, _: u32) {
        unsafe { EndMenu() };
    }

    /// A shape drawn with the right button runs its command, a click still opens the menu, and a
    /// page that keeps the right button to itself keeps it.
    #[test]
    #[ignore]
    fn shapes_drawn_with_the_right_button_run_commands() {
        let (_data, app, browser) = start();
        let site = serve(|path| {
            let game = if path == "/game" { "addEventListener('contextmenu', (e) => e.preventDefault());" } else { "" };
            html(&format!("<!doctype html><title>{path}</title><body style='margin:0;height:100vh'>
                <script>downs = []; menus = 0; addEventListener('mousedown', (e) => downs.push(e.button)); addEventListener('contextmenu', () => menus++); {game}</script>"))
        });
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/first"), "/first").await;
            go(&browser, &format!("{site}/second"), "/second").await;
            let tab = browser.current().unwrap();
            let window = tab.view().unwrap().window();
            assert!(browser.settings.borrow().mouse_gestures, "gestures are on unless switched off");

            // To the left: back.
            draw(window, &[(-200, 0)]).await;
            until("the trail knows the stroke", || following() == Some(vec![Direction::Left])).await;
            unsafe { PostMessageW(window, WM_RBUTTONUP, 0, at(400, 300)) };
            until("a stroke to the left goes back", || title(&browser) == "/first").await;
            pause(300).await;
            assert_eq!(ask_page(&browser, "return String(menus)").await, "0", "the page before is as it was");

            // Up, then down: reload. The page is new, and counts from nothing again.
            ask_page(&browser, "downs.push(7); return ''").await;
            draw(window, &[(0, -150), (0, 150)]).await;
            unsafe { PostMessageW(window, WM_RBUTTONUP, 0, at(600, 300)) };
            until_page_says(&browser, "return downs.join()", "").await;

            // A click that does not move is handed to the page once more, and its menu opens.
            let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, 400, Some(end_menu)) };
            draw(window, &[]).await;
            unsafe { PostMessageW(window, WM_RBUTTONUP, 0, at(600, 300)) };
            until_page_says(&browser, "return downs.join() + ' ' + menus", "2,2 2").await;
            assert_eq!(title(&browser), "/first");

            // A page that keeps the right button never asks for a menu, so nothing is a gesture there.
            go(&browser, &format!("{site}/game"), "/game").await;
            let window = tab.view().unwrap().window();
            unsafe { PostMessageW(window, WM_RBUTTONDOWN, RIGHT_HELD, at(600, 300)) };
            for x in (400..600).rev().step_by(20) {
                unsafe { PostMessageW(window, WM_MOUSEMOVE, RIGHT_HELD, at(x, 300)) };
                pause(10).await;
            }
            unsafe { PostMessageW(window, WM_RBUTTONUP, 0, at(400, 300)) };
            until_page_says(&browser, "return downs.join() + ' ' + menus", "2 1").await;
            pause(500).await;
            assert_eq!((title(&browser), following()), ("/game".into(), None), "the game kept its button");
            unsafe { KillTimer(std::ptr::null_mut(), timer) };
            app.quit();
        });
        passed("shapes_drawn_with_the_right_button_run_commands");
    }
}

mod palette {
    use super::*;
    use r3dbrowser_widgets::palette::current;

    /// The palette opens in a window of its own, finds commands and tabs, and runs what is chosen.
    #[test]
    #[ignore]
    fn the_palette_runs_commands_and_finds_tabs() {
        let (_data, app, browser) = start();
        let site = serve(|path| html(&format!("<!doctype html><title>Page {}</title>", &path[1..])));
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/apple"), "Page apple").await;
            let apple = browser.current().unwrap();
            browser.open(&format!("{site}/pear"), true);
            until("a second tab", || title(&browser) == "Page pear").await;
            let ask_for = async |text: &str| {
                gtk::prelude::WidgetExt::activate_action(browser.window(), "win.command-palette", None).unwrap();
                let palette = current().expect("Command Palette opens it");
                until("the palette is on screen", || palette.popover.is_mapped()).await;
                palette.entry.set_text(text);
                palette
            };
            // Nothing typed: every command that has words, none of them the palette itself.
            let open = ask_for("").await;
            assert!(open.items.iter().any(|item| item.title == "Reader View") && !open.items.iter().any(|item| item.title == "Command Palette"));
            assert!(open.items.iter().any(|item| item.title == "New Tab" && item.hint == "Ctrl+T"), "commands show their keys");
            // The command closes it again.
            gtk::prelude::WidgetExt::activate_action(browser.window(), "win.command-palette", None).unwrap();
            until("the palette closes", || current().is_none()).await;

            let open = ask_for("apple").await;
            assert_eq!((open.titles(), open.hints()), (vec!["Page apple".to_string()], vec!["Tab".to_string()]));
            open.run();
            until("the tab that was found is in front", || browser.current().is_some_and(|front| Rc::ptr_eq(&front, &apple))).await;
            until("the palette has gone", || current().is_none()).await;

            let before = browser.tabs.n_pages();
            let open = ask_for("new tab").await;
            assert_eq!(open.titles()[0], "New Tab");
            open.run();
            until("the command ran", || browser.tabs.n_pages() == before + 1).await;
            app.quit();
        });
        passed("the_palette_runs_commands_and_finds_tabs");
    }
}

mod kagi {
    use super::*;

    const FRENCH: &str = "<!doctype html><title>Fable</title><h1>Le corbeau et le renard</h1><p>Maître Corbeau, sur un arbre perché, tenait en son bec un fromage. \
        Maître Renard, par l'odeur alléché, lui tint à peu près ce langage : Et bonjour, Monsieur du Corbeau.</p>\
        <p>Que vous êtes joli ! Que vous me semblez beau ! Sans mentir, si votre ramage se rapporte à votre plumage, \
        vous êtes le phénix des hôtes de ces bois.</p>";
    const ENGLISH: &str = "<!doctype html><title>Fox</title><h1>The fox and the crow</h1><p>A crow was sitting on a branch of a tree with a piece of cheese in her \
        beak when a fox observed her and set his wits to work to discover some way of getting the cheese.</p>";

    /// The text of every label inside a widget.
    fn words(within: &impl IsA<gtk::Widget>) -> String {
        let mut all = String::new();
        let mut next = within.as_ref().first_child();
        while let Some(child) = next {
            if let Some(label) = child.downcast_ref::<gtk::Label>() {
                all += &format!("{}\n", label.text());
            }
            all += &words(&child);
            next = child.next_sibling();
        }
        all
    }

    /// A page in another language gets an offer in its corner, which can be declined for its site.
    /// A summary opens in the next tab. Nothing here reaches kagi.com: the extension is not added.
    #[test]
    #[ignore]
    fn a_page_in_another_language_is_offered_and_a_summary_opens_in_the_next_tab() {
        let (_data, app, browser) = start();
        let site = serve(|path| match path {
            "/fr" => html(FRENCH),
            path if path.starts_with("/summarizer/") => html("<!doctype html><title>Stand-in</title>A stand-in for kagi.com, for this test."),
            _ => html(ENGLISH),
        });
        // SAFETY: nothing else in this test reads or writes the environment at this point.
        unsafe { std::env::set_var("R3DBROWSER_SUMMARIZER", format!("{site}/summarizer/")) };
        browser.settings.borrow_mut().translate_into = "en".into();
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/en"), "Fox").await;
            let tab = browser.current().unwrap();
            pause(700).await;
            assert!(tab.panel(crate::translate::PANEL).is_none(), "a page in the reader's language gets no offer");

            go(&browser, &format!("{site}/fr"), "Fable").await;
            until("the offer", || tab.panel(crate::translate::PANEL).is_some()).await;
            let panel = tab.panel(crate::translate::PANEL).unwrap();
            let said = words(&panel);
            assert!(said.contains("Translate This Page?") && said.contains("This page is in French. Kagi Translate can put it into English."), "{said}");
            assert!(button(&panel, "Translate").is_some() && button(&panel, "Always Translate French").is_some());
            button(&panel, "Never for This Site").unwrap().emit_clicked();
            assert!(tab.panel(crate::translate::PANEL).is_none());
            assert!(browser.settings.borrow().never_translate.contains("127.0.0.1"));
            // And so it is: the page loaded once more gets none.
            tab.load(&format!("{site}/en"));
            until("another page", || title(&browser) == "Fox").await;
            go(&browser, &format!("{site}/fr"), "Fable").await;
            pause(700).await;
            assert!(tab.panel(crate::translate::PANEL).is_none(), "the site was to be left alone");

            // A page on this computer is not Kagi's to fetch.
            assert!(!browser.can_summarize());
            let before = browser.tabs.n_pages();
            browser.summarize_page();
            pause(300).await;
            assert_eq!(browser.tabs.n_pages(), before, "a summary of a local page was asked for");
            browser.summarize(&tab, "https://example.org/wolves?in=winter");
            // Beside the page where the window is wide enough for both, or else in the next tab.
            let summary = browser.all.borrow().last().unwrap().clone();
            let beside = browser.split_partner(&tab).is_some_and(|partner| Rc::ptr_eq(&partner, &summary));
            println!("the summary is {}", if beside { "beside the page" } else { "in the next tab" });
            assert!(!Rc::ptr_eq(&summary, &tab) && (beside || browser.tabs.page_position(summary.page()) == browser.tabs.page_position(tab.page()) + 1));
            assert_eq!(summary.uri(), format!("{site}/summarizer/?url=https%3A%2F%2Fexample.org%2Fwolves%3Fin%3Dwinter&summary=summary"));
            until("the summary loads", || summary.page().title() == "Stand-in").await;
            app.quit();
        });
        passed("a_page_in_another_language_is_offered_and_a_summary_opens_in_the_next_tab");
    }
}

mod popups {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};

    /// A window a page opens by itself is held back and offered; one the user clicked for opens.
    /// If the last part fails, WebKit does not take a click that runs `window.open` for the user's
    /// asking (`WKNavigationActionHasUnconsumedUserGesture` in `create_new_page` of webkit.rs).
    #[test]
    #[ignore]
    fn windows_nobody_asked_for_are_held_back_and_offered() {
        let (_data, app, browser) = start();
        let site = serve(|path| match path {
            "/opens" => html("<!doctype html><title>Opens</title><script>open('/wanted')</script>"),
            "/wanted" => html("<!doctype html><title>Wanted</title>"),
            _ => html("<!doctype html><title>Button</title><button style='position:fixed;inset:0;width:100%;height:100%' onclick=\"if (!this.name) { this.name = 1; window.open('/wanted') }\">open</button>"),
        });
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/opens"), "Opens").await;
            let tab = browser.current().unwrap();
            until("the page is told off aloud", || tab.panel("popup").is_some()).await;
            assert_eq!(browser.tabs.n_pages(), 1, "a page opens no windows by itself");
            let panel = tab.panel("popup").unwrap();
            assert!(button(&panel, "Always Allow Here").is_some());
            button(&panel, "Open It").expect("the window is offered").emit_clicked();
            until("the user opens it after all", || browser.tabs.n_pages() == 2 && title(&browser) == "Wanted").await;
            browser.close_page(browser.current().unwrap().page());
            until("back at the page", || browser.tabs.n_pages() == 1).await;

            // The offer goes with the page it is about.
            tab.load(&format!("{site}/opens"));
            until("the page is told off again", || tab.panel("popup").is_some()).await;
            go(&browser, &format!("{site}/wanted"), "Wanted").await;
            assert!(tab.panel("popup").is_none(), "what a page wanted is offered on the next one");

            // Allowed for the site, its windows open as they are asked for.
            let origin = site.clone();
            browser.settings.borrow_mut().permissions.entry(origin).or_default().insert("popups".into(), true);
            assert!(browser.allows_popups(&tab));
            tab.load(&format!("{site}/opens"));
            until("an allowed site opens its window", || browser.tabs.n_pages() == 2).await;
            browser.close_page(browser.current().unwrap().page());
            until("back at the page once more", || browser.tabs.n_pages() == 1).await;
            browser.settings.borrow_mut().permissions.clear();

            // A click of the user's that leads to a window is the user asking for it.
            go(&browser, &format!("{site}/button"), "Button").await;
            let window = tab.view().unwrap().window();
            let at = (200 << 16 | 200) as windows_sys::Win32::Foundation::LPARAM;
            let start = Instant::now();
            while browser.tabs.n_pages() == 1 && tab.panel("popup").is_none() {
                assert!(start.elapsed() < Duration::from_secs(20), "timed out: the click opens a window or is held back");
                for (message, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
                    unsafe { PostMessageW(window, message, buttons, at) };
                }
                pause(300).await;
            }
            assert!(tab.panel("popup").is_none() && browser.tabs.n_pages() == 2, "a window the user clicked for was held back");
            app.quit();
        });
        passed("windows_nobody_asked_for_are_held_back_and_offered");
    }
}

mod overview {
    use super::*;

    /// A tab that is left keeps a small picture of its page, which its card in the overview shows.
    /// If the second part fails, WebKit draws no picture of a page whose window is hidden: then the
    /// picture has to be taken before the tab is left.
    #[test]
    #[ignore]
    fn a_tab_that_is_left_keeps_a_picture_of_its_page() {
        let (_data, app, browser) = start();
        let site = serve(|path| html(&format!("<!doctype html><title>{path}</title><body style='margin:0;background:rgb(0,160,0)'>")));
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/green"), "/green").await;
            let tab = browser.current().unwrap();
            tab.picture.take();
            // Asked for while the page is in front.
            let done = Rc::new(std::cell::Cell::new(false));
            let said = done.clone();
            tab.take_picture(move || said.set(true));
            until("WebKit draws the page small", || done.get()).await;
            let picture = tab.picture.take().expect("there is a picture of the page in front");
            println!("the picture is {} by {}", picture.width(), picture.height());
            assert!(picture.width() <= 480 && picture.width() >= 200 && picture.height() > 50);
            let mut pixels = vec![0u8; (picture.width() * picture.height() * 4) as usize];
            picture.download(&mut pixels, picture.width() as usize * 4);
            let middle = ((picture.height() / 2 * picture.width() + picture.width() / 2) * 4) as usize;
            assert_eq!(&pixels[middle..middle + 3], &[0, 160, 0], "blue, green, red of a green page");

            // And by itself, when another tab comes to the front.
            browser.open(&format!("{site}/other"), true);
            until("the tab that was left has its picture", || tab.picture.borrow().is_some()).await;
            app.quit();
        });
        passed("a_tab_that_is_left_keeps_a_picture_of_its_page");
    }
}

/// The same cases as on Linux, where it is in `src/links.rs`.
#[test]
#[ignore]
fn links_lose_what_follows_a_visitor() {
    let cases: Vec<(String, String)> = serde_json::from_str(include_str!("../../src/links-test.json")).unwrap();
    let (_data, app, browser) = start();
    let site = serve(|path| {
        html(if path.starts_with("/next") {
            "<title>next</title>"
        } else {
            "<title>links</title><a href='/next?utm_source=here&id=1' style='position: fixed; inset: 0'>next</a><script>
            const tried = (address, type, more) => { const a = Object.assign(document.createElement('a'), { href: address, textContent: 'x' }); document.body.append(a);
                a.addEventListener('click', (event) => event.preventDefault()); a.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, composed: true, ...more })); return a.href; };
            </script>"
        })
    });
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "links").await;
        assert_eq!(ask_page(&browser, "return tried('https://news.test/a?gclid=1', 'click')").await, "https://news.test/a?gclid=1", "nobody has pressed anything");
        press(&browser, VK_RETURN).await;
        for (address, wanted) in &cases {
            assert_eq!(&ask_page(&browser, &format!("return tried({}, 'click')", serde_json::to_string(address).unwrap())).await, wanted);
        }
        for how in ["'auxclick', {button: 1}", "'contextmenu', {button: 2}"] {
            assert_eq!(ask_page(&browser, &format!("return tried('https://news.test/a?gclid=1', {how})")).await, "https://news.test/a", "{how}");
        }
        click_at(&browser, 100).await;
        let shown = || browser.current().and_then(|tab| tab.view()).map(|view| view.shown()).unwrap_or_default();
        until("the next page", || title(&browser) == "next").await;
        assert_eq!(shown(), format!("{site}/next?id=1"));
        // An address that is typed or pasted.
        browser.navigate(&format!("{site}/next?fbclid=1&id=3"));
        until("the address without it", || shown() == format!("{site}/next?id=3")).await;
        browser.change(|s| s.clean_links = false);
        browser.renew_scripts();
        go(&browser, &site, "links").await;
        press(&browser, VK_RETURN).await;
        assert_eq!(ask_page(&browser, "return tried('https://news.test/a?gclid=1', 'click')").await, "https://news.test/a?gclid=1");
        app.quit();
    });
    passed("links_lose_what_follows_a_visitor");
}
