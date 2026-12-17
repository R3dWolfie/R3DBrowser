//! Shared by the tests that drive real windows and pages. They need a display, so they are
//! `#[ignore]`d and run through scripts/test.sh.
use crate::app::App;
use crate::blocker::Blocker;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;
use webkit6::WebView;
use webkit6::prelude::*;

pub async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        glib::timeout_future(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for: {what}");
}

pub async fn pause(milliseconds: u64) {
    glib::timeout_future(Duration::from_millis(milliseconds)).await;
}

pub async fn js(view: &WebView, script: &str) -> String {
    view.evaluate_javascript_future(script, None, None).await.unwrap().to_str().into()
}

/// A browser with its data in `dir` and one window, ready to load pages. Filters are installed
/// first so that it fetches none.
pub async fn app(dir: &Path) -> Rc<App> {
    adw::init().unwrap();
    // Each test's application needs a name of its own: two cannot share a place on the bus.
    thread_local!(static COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
    let id = format!("com.r3dwolfie.r3dbrowser.test{}", COUNT.replace(COUNT.get() + 1));
    let gtk_app = adw::Application::builder().application_id(id).flags(gio::ApplicationFlags::NON_UNIQUE).build();
    gtk_app.register(gio::Cancellable::NONE).unwrap();
    if !dir.join("filters").exists() {
        Blocker::new(dir.join("filters")).install(vec!["###sponsor\n".into()]).await.unwrap();
    }
    let app = App::new(&gtk_app, dir);
    app.front().window.present();
    until("the browser to be ready", || app.ready.get() && !app.front().pages().is_empty()).await;
    app
}

/// A local web server. `respond` gets the path and fills in the answer; every path asked for is
/// noted in the list returned.
pub fn serve(respond: impl Fn(&str, &soup::ServerMessage) + 'static) -> (soup::Server, String, Rc<RefCell<Vec<String>>>) {
    let requests: Rc<RefCell<Vec<String>>> = Rc::default();
    let server = soup::Server::builder().build();
    server.add_handler(None, {
        let requests = requests.clone();
        move |_, message, path, _| {
            requests.borrow_mut().push(path.into());
            message.set_status(200, None);
            respond(path, message);
        }
    });
    server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
    let base = format!("http://127.0.0.1:{}", server.uris()[0].port());
    (server, base, requests)
}

/// The button with this label, or else this tooltip, somewhere inside `root`.
pub fn button(root: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
    let mut stack = vec![root.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = stack.pop() {
        match widget.downcast::<gtk::Button>() {
            Ok(button) if button.label().or(button.tooltip_text()).is_some_and(|l| l == label) => return Some(button),
            Ok(button) => stack.extend(button.first_child()),
            Err(widget) => stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling())),
        }
    }
    None
}

pub fn page(message: &soup::ServerMessage, html: &str) {
    message.set_response(Some("text/html"), soup::MemoryUse::Copy, html.as_bytes());
}

/// Presses and releases a button of the real (virtual) mouse at a place on the X display, so that
/// the event takes the same way through GTK and WebKit as a user's.
pub fn click(button: u32, x: i32, y: i32) {
    use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
    type Display = *mut c_void;
    // SAFETY: the functions of Xlib and XTest with their documented types, on a connection of our own.
    unsafe {
        let x11 = libloading::Library::new("libX11.so.6").unwrap();
        let xtst = libloading::Library::new("libXtst.so.6").unwrap();
        let open: libloading::Symbol<unsafe extern "C" fn(*const c_char) -> Display> = x11.get(b"XOpenDisplay").unwrap();
        let close: libloading::Symbol<unsafe extern "C" fn(Display) -> c_int> = x11.get(b"XCloseDisplay").unwrap();
        let motion: libloading::Symbol<unsafe extern "C" fn(Display, c_int, c_int, c_int, c_ulong) -> c_int> =
            xtst.get(b"XTestFakeMotionEvent").unwrap();
        let press: libloading::Symbol<unsafe extern "C" fn(Display, c_uint, c_int, c_ulong) -> c_int> =
            xtst.get(b"XTestFakeButtonEvent").unwrap();
        let display = open(std::ptr::null());
        assert!(!display.is_null(), "this needs an X display: use scripts/headless.sh");
        motion(display, -1, x, y, 0);
        press(display, button, 1, 50);
        press(display, button, 0, 50);
        close(display);
    }
}
