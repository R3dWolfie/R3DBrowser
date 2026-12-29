//! One page in a plain Win32 window, to try WebKit without the rest of the browser.
//! usage: cargo run --example page -- WEBKIT_FOLDER ADDRESS
#[path = "../src/webkit.rs"]
#[allow(dead_code)]
mod webkit;

use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use webkit::{Answer, Cancel, Engine, Events, Progress, Question, Ref, View};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

struct Log;

impl Events for Log {
    fn changed(&self) {}
    fn started(&self) {
        println!("started");
    }
    fn arrived(&self) {}
    fn failed(&self, uri: &str, code: i32, why: &str) {
        println!("failed {code}: {why} ({uri})");
    }
    fn crashed(&self) {
        println!("the page process crashed");
    }
    fn new_page(&self, _: Ref, _: &webkit::Opening) -> Option<Rc<View>> {
        None
    }
    fn close(&self) {}
    fn key(&self, _: &MSG) {}
    fn ask(&self, _: &str, _: Question, answer: Answer) {
        answer(None)
    }
    fn enter_full_screen(&self, ready: Box<dyn FnOnce()>) {
        println!("the page wants to fill the screen");
        ready()
    }
    fn left_full_screen(&self) {}
    fn download(&self, _: &str, _: &str, _: i64, _: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)> {
        None
    }
}

extern "system" fn window(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_DESTROY {
        // SAFETY: plain Win32 calls on the window being handled, here and below.
        unsafe { PostQuitMessage(0) };
    }
    unsafe { DefWindowProcW(hwnd, message, w, l) }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = PathBuf::from(args.next().expect("the folder with WebKit2.dll"));
    let address = args.next().unwrap_or("https://example.com/".into());
    webkit::load(&folder).unwrap();
    let data = std::env::temp_dir().join("r3dbrowser-example");
    let engine = Engine::new(&data);
    let name: Vec<u16> = "r3dbrowser-example\0".encode_utf16().collect();
    // SAFETY: a class and a window with valid, zero-terminated names.
    let hwnd = unsafe {
        let class = WNDCLASSW { lpfnWndProc: Some(window), lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&class);
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN;
        CreateWindowExW(0, name.as_ptr(), name.as_ptr(), style, 80, 80, 1100, 800, null_mut(), null_mut(), null_mut(), null())
    };
    let view = View::new(&engine, false, hwnd, Rc::new(Log));
    view.place(0, 0, 1084, 761);
    view.set_visible(true);
    view.load(&address);
    let mut last = String::new();
    // SAFETY: the usual message loop.
    unsafe {
        SetTimer(hwnd, 1, 500, None);
        let mut message = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
            if message.message == WM_TIMER {
                let now = format!("{:.0}% {:?} {}", view.progress() * 100.0, view.title(), view.uri());
                if now != last {
                    println!("{now}");
                    last = now;
                }
            }
        }
    }
}
