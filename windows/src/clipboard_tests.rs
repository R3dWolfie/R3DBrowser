//! Tests of what goes between pages and other programs: copied, pasted and dropped. Pages run in a
//! sandbox that keeps them away from all of it, so each of these goes through the browser.
//! usage: dot-source env.ps1, then cargo test -- --ignored --nocapture NAME
use crate::browser::Browser;
use crate::page_tests::{ask, go, html, passed, pause, serve, start, until, until_page_says};
use gtk::glib;
use gtk::prelude::*;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::OleGetClipboard;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetKeyboardState, VK_CONTROL};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetPropW, PostMessageW, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};

const TEXT: u32 = 13;
const PICTURE: u32 = 8;
pub const FILES: u32 = 15;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn bytes(text: &str) -> Vec<u8> {
    wide(text).into_iter().flat_map(u16::to_ne_bytes).collect()
}

fn format(name: &str) -> u32 {
    // SAFETY: a zero-terminated name.
    unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) }
}

fn window(browser: &Browser) -> HWND {
    browser.current().unwrap().view().unwrap().window()
}

/// Opens the clipboard, which another program may have in use for a moment.
fn open(window: HWND) {
    for _ in 0..50 {
        // SAFETY: a window of this thread. Everyone who calls this closes the clipboard again.
        if unsafe { OpenClipboard(window) } != 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("another program keeps the clipboard");
}

/// What another program would put there.
pub fn put(window: HWND, items: &[(u32, Vec<u8>)]) {
    open(window);
    // SAFETY: the clipboard is open and takes over the memory, which is as large as what is written to it.
    unsafe {
        EmptyClipboard();
        for (format, bytes) in items {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory).cast(), bytes.len());
            GlobalUnlock(memory);
            assert!(!SetClipboardData(*format, memory).is_null());
        }
        CloseClipboard();
    }
}

/// What another program would find there.
fn take(window: HWND, format: u32) -> Option<Vec<u8>> {
    open(window);
    // SAFETY: the memory belongs to the clipboard, which is open for as long as it is read.
    unsafe {
        let memory = GetClipboardData(format);
        let found = (!memory.is_null()).then(|| {
            let bytes = std::slice::from_raw_parts(GlobalLock(memory).cast::<u8>(), GlobalSize(memory)).to_vec();
            GlobalUnlock(memory);
            bytes
        });
        CloseClipboard();
        found
    }
}

fn text(window: HWND) -> String {
    let units: Vec<u16> = take(window, TEXT).unwrap_or_default().chunks_exact(2).map(|unit| u16::from_ne_bytes([unit[0], unit[1]])).take_while(|unit| *unit != 0).collect();
    String::from_utf16_lossy(&units)
}

/// A picture of two by three pixels, as a picture of the screen comes.
fn picture() -> Vec<u8> {
    let mut dib = Vec::new();
    for number in [40u32, 2, 3] {
        dib.extend(number.to_ne_bytes());
    }
    dib.extend([1, 0, 32, 0]);
    dib.extend([0; 24]);
    dib.extend([0x20, 0x40, 0x80, 0xff].repeat(6));
    dib
}

/// Files as the Explorer copies them.
pub fn files(paths: &[&Path]) -> Vec<u8> {
    let mut drop = Vec::new();
    for number in [20u32, 0, 0, 0, 1] {
        drop.extend(number.to_ne_bytes());
    }
    for path in paths {
        drop.extend(bytes(path.to_str().unwrap()));
    }
    drop.extend([0, 0]);
    drop
}

/// Ctrl and a letter, in the page in front.
async fn control(browser: &Browser, letter: u8) {
    let mut keys = [0u8; 256];
    keys[VK_CONTROL as usize] = 0x80;
    // SAFETY: the state of the keys of this thread alone, 256 bytes. The messages go to a window of it.
    unsafe {
        SetKeyboardState(keys.as_ptr());
        PostMessageW(window(browser), WM_KEYDOWN, letter.into(), 1);
        PostMessageW(window(browser), WM_KEYUP, letter.into(), 0xc000_0001 as LPARAM);
    }
    pause(300).await;
    unsafe { SetKeyboardState([0u8; 256].as_ptr()) };
}

const PASTED: &str = "return window.got && got.done ? JSON.stringify([got.types, got.html, got.text, got.files, got.content]) : 'nothing yet'";

#[test]
#[ignore]
fn pages_copy_and_paste() {
    let (data, app, browser) = start();
    let site = serve(|_| {
        html(
            r#"<!doctype html><title>Clip</title><button style="position:absolute;left:0;top:0;width:300px;height:100px">Copy</button>
<div style="margin-top:120px"><p id=from>One <b>bold</b> word</p><textarea id=to></textarea><div id=rich contenteditable>-</div></div>
<script>
document.querySelector('button').onclick = () => navigator.clipboard.writeText('by a script').then(() => document.title = 'Written', why => document.title = String(why));
addEventListener('paste', async event => {
    const data = event.clipboardData, files = [...data.files];
    const found = { types: [...data.types], html: data.getData('text/html'), text: data.getData('text/plain'), files: files.map(file => [file.name, file.type]) };
    if (files.length) found.content = files[0].type == 'image/png' ? await createImageBitmap(files[0]).then(it => it.width + 'x' + it.height) : await files[0].text();
    window.got = { ...found, done: true };
});
</script>"#,
        )
    });
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Clip").await;
        let page = window(&browser);

        // Out of the page, for another program and with how it looks.
        put(page, &[(TEXT, bytes("old"))]);
        ask(&browser, "getSelection().selectAllChildren(document.getElementById('from')); return ''").await;
        control(&browser, b'C').await;
        until("Ctrl+C puts the text of the page on the clipboard", || text(page) == "One bold word").await;
        let markup = String::from_utf8(take(page, format("HTML Format")).expect("the clipboard has it formatted too")).unwrap();
        assert!(markup.contains("<b") && markup.contains("StartFragment"), "{markup}");
        assert!(!markup.contains("127.0.0.1"), "where it was copied is nobody's business: {markup}");

        // Back in, with its looks.
        ask(&browser, "document.getElementById('rich').focus(); getSelection().selectAllChildren(document.getElementById('rich')); return ''").await;
        control(&browser, b'V').await;
        until_page_says(&browser, "return document.getElementById('rich').querySelector('b, span[style*=bold]')?.textContent ?? ''", "bold").await;
        println!("ok: formatted text is pasted with its looks");

        // Another program's text, into a plain field.
        put(page, &[(TEXT, bytes("From Windows, with \u{fc} and \u{1f986}"))]);
        ask(&browser, "document.getElementById('to').focus(); return ''").await;
        control(&browser, b'V').await;
        until_page_says(&browser, "return document.getElementById('to').value", "From Windows, with \u{fc} and \u{1f986}").await;
        until_page_says(&browser, PASTED, r#"[["text/plain"],"","From Windows, with ü and 🦆",[],null]"#).await;
        println!("ok: text of another program is pasted");

        // A picture of the screen is a file to the page.
        ask_clear(&browser).await;
        put(page, &[(PICTURE, picture())]);
        control(&browser, b'V').await;
        until_page_says(&browser, PASTED, r#"[["Files"],"","",[["image.png","image/png"]],"2x3"]"#).await;
        println!("ok: a picture is pasted");

        // And so are copied files.
        ask_clear(&browser).await;
        let file = data.path().join("duck's notes.txt");
        std::fs::write(&file, "Quack.").unwrap();
        put(page, &[(FILES, files(&[&file]))]);
        control(&browser, b'V').await;
        until_page_says(&browser, PASTED, r#"[["Files"],"","",[["duck's notes.txt","text/plain"]],"Quack."]"#).await;
        println!("ok: a file is pasted");

        // A script writes too, when the user clicks on something.
        for (message, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
            unsafe { PostMessageW(page, message, buttons, 50 << 16 | 100) };
        }
        until("a script's text is on the clipboard", || text(page) == "by a script").await;
        app.quit();
    });
    passed("pages_copy_and_paste");
}

async fn ask_clear(browser: &Browser) {
    until_page_says(browser, "window.got = null; return 'cleared'", "cleared").await;
}

/// The interface through which Windows tells a window what is held over it, in the order of its functions.
#[repr(C)]
struct DropTarget {
    base: [*const c_void; 3],
    enter: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, POINT, *mut u32) -> i32,
    over: unsafe extern "system" fn(*mut c_void, u32, POINT, *mut u32) -> i32,
    leave: unsafe extern "system" fn(*mut c_void) -> i32,
    drop: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, POINT, *mut u32) -> i32,
}

const LEFT_BUTTON: u32 = 1;
const COPY_MOVE_LINK: u32 = 7;

/// Holds what is on the clipboard over a place of the page until the page has answered, and lets it go there.
/// Returns what Windows was told would become of it: 1 for a copy.
pub async fn drop_at(browser: &Browser, x: i32, y: i32) -> u32 {
    drop_on(window(browser), x, y).await
}

/// Does something from GLib's loop and not from within the test. GTK's answer to a drop runs that loop
/// until the drop is done, and glib does not let a future be polled from within another one.
async fn outside<T: 'static>(act: impl FnOnce() -> T + 'static) -> T {
    let (said, heard) = futures_channel::oneshot::channel();
    glib::idle_add_local_once(move || drop(said.send(act())));
    heard.await.unwrap()
}

/// The same with any window, such as the browser's own.
async fn drop_on(window: HWND, x: i32, y: i32) -> u32 {
    let mut at = POINT { x, y };
    // SAFETY: the pointer Windows keeps for the window's drop target, and the clipboard as something dragged. Both
    // are COM objects of this thread, called the way Windows calls them.
    unsafe {
        ClientToScreen(window, &mut at);
        let target = GetPropW(window, wide("OleDropTargetInterface").as_ptr());
        assert!(!target.is_null(), "nothing can be dropped on the page");
        let does: &'static DropTarget = &**target.cast::<*const DropTarget>();
        let mut held = null_mut();
        assert_eq!(OleGetClipboard(&mut held), 0);
        outside(move || (does.enter)(target, held, LEFT_BUTTON, at, &mut COPY_MOVE_LINK.clone())).await;
        for _ in 0..20 {
            pause(50).await;
            outside(move || (does.over)(target, LEFT_BUTTON, at, &mut COPY_MOVE_LINK.clone())).await;
        }
        outside(move || {
            let mut effect = COPY_MOVE_LINK;
            (does.drop)(target, held, 0, at, &mut effect);
            effect
        })
        .await
    }
}

#[test]
#[ignore]
fn things_are_dropped_on_pages() {
    let (data, app, browser) = start();
    let site = serve(|_| {
        html(
            r#"<!doctype html><title>Drop</title><style>* { position: absolute; left: 0; width: 300px; height: 100px }</style>
<div id=zone></div><textarea id=field style="top: 150px"></textarea><input id=file type=file style="top: 300px">
<script>
window.got = { over: '', content: '' };
zone.ondragenter = zone.ondragover = event => {
    event.preventDefault();
    got.over = JSON.stringify([[...event.dataTransfer.types], event.dataTransfer.files.length]);
};
zone.ondrop = async event => {
    event.preventDefault();
    const file = event.dataTransfer.files[0];
    got.content = file ? file.name + ': ' + await file.text() : event.dataTransfer.getData('text/plain');
};
file.onchange = async () => got.content = 'field: ' + await file.files[0].text();
</script>"#,
        )
    });
    glib::MainContext::default().block_on(async {
        go(&browser, &site, "Drop").await;
        let page = window(&browser);
        let file = data.path().join("notes.txt");
        std::fs::write(&file, "Quack.").unwrap();

        put(page, &[(FILES, files(&[&file]))]);
        assert_eq!(drop_at(&browser, 50, 50).await, 1, "a file is copied, whatever else its program allows");
        until_page_says(&browser, "return got.content", "notes.txt: Quack.").await;
        until_page_says(&browser, "return got.over", r#"[["Files"],0]"#).await;
        println!("ok: a file is dropped on a page");

        assert_eq!(drop_at(&browser, 50, 350).await, 1);
        until_page_says(&browser, "return got.content", "field: Quack.").await;
        println!("ok: a file is dropped on a file field");

        put(page, &[(TEXT, bytes("a word"))]);
        assert_eq!(drop_at(&browser, 50, 50).await, 1);
        until_page_says(&browser, "return got.content", "a word").await;
        assert_eq!(drop_at(&browser, 50, 200).await, 1);
        until_page_says(&browser, "return field.value", "a word").await;
        println!("ok: text is dropped");
        assert_eq!(drop_at(&browser, 600, 420).await, 0, "text that nothing takes is not accepted");

        // A link on the tabs opens in a tab of its own.
        let tabs = browser.tabs.n_pages();
        put(page, &[(TEXT, bytes(&format!("{site}/")))]);
        let bar = browser.tab_bar().compute_bounds(browser.window()).unwrap();
        let (left, top) = browser.window().surface_transform();
        let scale = browser.window().surface().unwrap().scale();
        let at = |value: f32, shadow: f64| ((f64::from(value) + shadow) * scale) as i32;
        assert_eq!(drop_on(browser.hwnd(), at(bar.x() + bar.width() / 2.0, left), at(bar.y() + bar.height() / 2.0, top)).await, 1);
        until("the link is opened", || browser.tabs.n_pages() == tabs + 1).await;
        go(&browser, &site, "Drop").await;

        // Beside everything that takes files, one is opened.
        put(page, &[(FILES, files(&[&file]))]);
        assert_eq!(drop_at(&browser, 600, 420).await, 1);
        until("the file is opened", || browser.current().unwrap().uri().ends_with("/notes.txt")).await;
        app.quit();
    });
    passed("things_are_dropped_on_pages");
}
