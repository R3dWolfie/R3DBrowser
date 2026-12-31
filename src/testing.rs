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

/// The tabs of a window in the session file, without when each was last used.
pub fn tabs(window: &serde_json::Value) -> serde_json::Value {
    let mut tabs = window["tabs"].clone();
    for tab in tabs.as_array_mut().into_iter().flatten() {
        tab.as_object_mut().map(|tab| tab.remove("used"));
    }
    tabs
}

pub fn page(message: &soup::ServerMessage, html: &str) {
    message.set_response(Some("text/html"), soup::MemoryUse::Copy, html.as_bytes());
}

/// The mouse and keyboard of the virtual display, for what only real clicks can show: which
/// gesture gets one. The window must be at the display's top left corner, where it is without a
/// window manager.
pub struct Input {
    x11: libloading::Library,
    xtst: libloading::Library,
    display: *mut std::ffi::c_void,
}

impl Input {
    pub fn new() -> Self {
        assert_eq!(std::env::var("GDK_BACKEND").as_deref(), Ok("x11"), "only on the display of scripts/headless.sh");
        // SAFETY: both are plain C libraries, and this is how their headers declare the function.
        unsafe {
            let x11 = libloading::Library::new("libX11.so.6").unwrap();
            let xtst = libloading::Library::new("libXtst.so.6").unwrap();
            let open = x11.get::<unsafe extern "C" fn(*const i8) -> *mut std::ffi::c_void>(b"XOpenDisplay").unwrap();
            let display = open(std::ptr::null());
            assert!(!display.is_null(), "no X display");
            Self { x11, xtst, display }
        }
    }

    /// Presses and releases a button of the mouse in the middle of `widget`, with `keys` held.
    pub fn click(&self, widget: &gtk::Widget, button: u32, keys: &[&str]) {
        let root = widget.root().expect("the widget is in a window");
        let middle = gtk::graphene::Point::new(widget.width() as f32 / 2.0, widget.height() as f32 / 2.0);
        let at = widget.compute_point(&root, &middle).unwrap();
        let (dx, dy) = root.native().unwrap().surface_transform();
        self.move_to(at.x() + dx as f32, at.y() + dy as f32);
        keys.iter().for_each(|key| self.send_key(key, true));
        self.send_button(button, true);
        self.send_button(button, false);
        keys.iter().for_each(|key| self.send_key(key, false));
    }

    /// Presses and releases a key, with `keys` held.
    pub fn key(&self, key: &str, keys: &[&str]) {
        keys.iter().for_each(|key| self.send_key(key, true));
        self.send_key(key, true);
        self.send_key(key, false);
        keys.iter().for_each(|key| self.send_key(key, false));
    }

    pub fn move_to(&self, x: f32, y: f32) {
        type Motion = unsafe extern "C" fn(*mut std::ffi::c_void, i32, i32, i32, u64) -> i32;
        // SAFETY: declared as in XTest.h; the display is open for as long as `self` lives.
        unsafe { self.xtst.get::<Motion>(b"XTestFakeMotionEvent").unwrap()(self.display, -1, x as i32, y as i32, 0) };
        self.flush();
    }

    pub fn send_button(&self, button: u32, down: bool) {
        type Press = unsafe extern "C" fn(*mut std::ffi::c_void, u32, i32, u64) -> i32;
        // SAFETY: as above.
        unsafe { self.xtst.get::<Press>(b"XTestFakeButtonEvent").unwrap()(self.display, button, down as i32, 0) };
        self.flush();
    }

    fn send_key(&self, key: &str, down: bool) {
        type Press = unsafe extern "C" fn(*mut std::ffi::c_void, u32, i32, u64) -> i32;
        type Code = unsafe extern "C" fn(*mut std::ffi::c_void, u64) -> u8;
        type Symbol = unsafe extern "C" fn(*const i8) -> u64;
        let name = std::ffi::CString::new(key).unwrap();
        // SAFETY: as above, with Xlib.h for the two that find the key's number.
        unsafe {
            let symbol = self.x11.get::<Symbol>(b"XStringToKeysym").unwrap()(name.as_ptr());
            let code = self.x11.get::<Code>(b"XKeysymToKeycode").unwrap()(self.display, symbol);
            assert_ne!(code, 0, "no key {key}");
            self.xtst.get::<Press>(b"XTestFakeKeyEvent").unwrap()(self.display, code as u32, down as i32, 0);
        }
        self.flush();
    }

    fn flush(&self) {
        type Flush = unsafe extern "C" fn(*mut std::ffi::c_void) -> i32;
        // SAFETY: as above.
        unsafe { self.x11.get::<Flush>(b"XFlush").unwrap()(self.display) };
    }
}

/// The colours at some places of a widget, as the screen has them. A page's own snapshot is painted
/// anew for the picture; this is put together out of the page's layers, with their filters. Nothing
/// before it was first drawn, and between two pictures of a page that moves.
pub fn on_screen(widget: &impl IsA<gtk::Widget>, places: &[(usize, usize)]) -> Option<Vec<[u8; 3]>> {
    let (width, height) = (widget.width() as usize, widget.height() as usize);
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(widget)).snapshot(&snapshot, width as f64, height as f64);
    let area = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let picture = widget.native()?.renderer()?.render_texture(snapshot.to_node()?, Some(&area));
    let mut pixels = vec![0u8; width * height * 4];
    picture.download(&mut pixels, width * 4);
    let at = |(x, y): &(usize, usize)| (y * width + x) * 4;
    pixels.iter().any(|part| *part != 0).then(|| places.iter().map(at).map(|at| [pixels[at + 2], pixels[at + 1], pixels[at]]).collect())
}

/// With SHOTS=directory, saves a picture of the screen there, to look at.
pub async fn shot(name: &str) {
    let Ok(dir) = std::env::var("SHOTS") else { return };
    pause(600).await;
    let size = std::env::var("SCREEN").unwrap_or("1280x900x24".into());
    let size = size.rsplit_once('x').unwrap().0.to_string();
    let display = std::env::var("DISPLAY").unwrap();
    let args = ["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", &size, "-i", &display, "-frames:v", "1"];
    let _ = std::process::Command::new("ffmpeg").args(args).arg(format!("{dir}/{name}.png")).status();
}
