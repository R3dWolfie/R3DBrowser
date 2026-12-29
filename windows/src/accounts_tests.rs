//! Tests with real pages for what is kept for the user and what sites get: cards and addresses,
//! containers, sites as apps, passkeys and control by an agent. Each opens a window and drives pages
//! from a server of its own, and says where it is, as the last line tells where a run stopped.
//! usage: cargo test -- --ignored --nocapture NAME
use crate::browser::Browser;
use adw::prelude::*;
use gtk::{gio, glib};
use r3dbrowser_core::filters::LISTS;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::LPARAM;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};

/// A browser with a profile of its own, in a window. The folder goes when the test ends.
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
    browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
    browser.present();
    (data, app, browser)
}

/// A site on this computer. `page` gets the path with its query and the whole request, and gives
/// the headers to add (each ending in `\r\n`) and the page.
pub fn serve(page: impl Fn(&str, &str) -> (String, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 8192];
            let length = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..length]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default().to_string();
            let (extra, body) = page(&path, &request);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all((head + &body).as_bytes());
        }
    });
    site
}

pub async fn pause(ms: u64) {
    glib::timeout_future(Duration::from_millis(ms)).await;
}

pub async fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "timed out: {what}");
        pause(50).await;
    }
    println!("ok: {what}"); // The last one printed tells where a crash happened.
}

pub fn title(browser: &Browser) -> String {
    browser.tabs.selected_page().map(|page| page.title().to_string()).unwrap_or_default()
}

/// Loads an address in the tab in front and waits for a title that says so: the pages here end
/// theirs with the query they were asked with.
pub async fn go(browser: &Rc<Browser>, address: &str) {
    let view = browser.current().unwrap().view().unwrap();
    view.load(address);
    let query = address.split_once('?').map_or("", |(_, query)| query).to_string();
    until(&format!("{address} loads"), || title(browser).ends_with(&format!(" ?{query}"))).await;
}

fn page(browser: &Browser) -> windows_sys::Win32::Foundation::HWND {
    browser.current().unwrap().view().unwrap().window()
}

/// A click on the page in front, 100 pixels from its left edge.
pub async fn click_at(browser: &Browser, top: i32) {
    for (message, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
        unsafe { PostMessageW(page(browser), message, buttons, (top << 16 | 100) as LPARAM) };
    }
    pause(300).await;
}

pub async fn type_in(browser: &Browser, text: &str) {
    for letter in text.encode_utf16() {
        unsafe { PostMessageW(page(browser), WM_CHAR, letter.into(), 1) };
    }
    pause(300).await;
}

pub async fn press(browser: &Browser, key: u16) {
    // Without the two highest bits Windows takes letting go for pressing it once more.
    const LET_GO: LPARAM = 0xc000_0001;
    unsafe { PostMessageW(page(browser), WM_KEYDOWN, key.into(), 1) };
    unsafe { PostMessageW(page(browser), WM_KEYUP, key.into(), LET_GO) };
    pause(200).await;
}

/// A field 500 pixels wide and 100 high, `top` pixels down the page: a click at `top + 50` hits it.
pub fn field(id: &str, top: u32, more: &str) -> String {
    format!("<input id={id} name={id} {more} style='position:absolute;left:0;top:{top}px;width:500px;height:100px'>")
}

/// Ends the test. WebKit does not let its thread, here the test's own, come to an end.
pub fn passed(name: &str) -> ! {
    println!("{name} passed");
    std::process::exit(0)
}
