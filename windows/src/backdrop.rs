//! What a page's window shows before there is a picture of the page. WebKit then paints pixels that
//! are not black but transparent, and the desktop would be seen through the browser. The window is
//! painted in the browser's own colour instead.
use gtk::gdk;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint,
    GdiFlush, HDC, PAINTSTRUCT, SelectObject, SetDIBitsToDevice,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, GetClientRect, SetWindowLongPtrW, WM_NCDESTROY, WM_PAINT, WM_PRINTCLIENT, WM_SHOWWINDOW,
    WM_SIZE, WNDPROC,
};

const OPAQUE: u32 = 0xff << 24;

#[derive(Clone, Copy)]
struct State {
    /// The window procedure there was before.
    inner: WNDPROC,
    /// Alpha, red, green, blue.
    color: u32,
    /// Nothing but the empty page every view starts with, which is white whatever the theme.
    empty: bool,
    /// The first page has arrived: the next time WebKit asks to paint, it has something of it.
    arrived: bool,
    /// WebKit has a picture of the page. It drops it when the size changes, and has none of a page
    /// the graphics card draws: that one is only on the screen, and gone once the window was hidden.
    pictured: bool,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<usize, State>> = RefCell::default();
}

/// Puts a colour, which `tint` gives, behind the page in a window. With `empty` it also hides what
/// WebKit paints until a page has `arrived`.
pub fn lay(window: HWND, empty: bool) {
    // SAFETY: the window was just made, on this thread.
    let old = unsafe { SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as *const () as isize) };
    // SAFETY: what Windows gave as the window procedure is one.
    let inner = unsafe { std::mem::transmute::<isize, WNDPROC>(old) };
    WINDOWS.with_borrow_mut(|all| all.insert(window.addr(), State { inner, color: OPAQUE, empty, arrived: false, pictured: false }));
}

pub fn tint(window: HWND, color: gdk::RGBA) {
    let part = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    let color = OPAQUE | part(color.red()) << 16 | part(color.green()) << 8 | part(color.blue());
    change(window, |state| state.color = color);
}

/// A page has taken the place of the empty one. WebKit paints again once it has something of it.
pub fn arrived(window: HWND) {
    change(window, |state| state.arrived = true);
}

fn change(window: HWND, act: impl FnOnce(&mut State)) {
    WINDOWS.with_borrow_mut(|all| all.get_mut(&window.addr()).map(act));
}

fn bitmap(width: i32, height: i32) -> BITMAPINFO {
    let size = size_of::<BITMAPINFOHEADER>() as u32;
    // SAFETY: plain numbers, for which zero is valid.
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader =
        BITMAPINFOHEADER { biSize: size, biWidth: width, biHeight: height, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..info.bmiHeader };
    info
}

/// The pixel in the corner of what `paint` paints: alpha, red, green, blue.
pub fn corner(paint: impl FnOnce(HDC) -> LRESULT) -> u32 {
    // SAFETY: a picture of one pixel, read while it exists and after GDI has finished with it.
    unsafe {
        let picture = CreateCompatibleDC(null_mut());
        let mut pixel = null_mut();
        let pixels = CreateDIBSection(picture, &bitmap(1, 1), DIB_RGB_COLORS, &mut pixel, null_mut(), 0);
        let before = SelectObject(picture, pixels);
        paint(picture);
        GdiFlush();
        let color = if pixel.is_null() { 0 } else { *pixel.cast::<u32>() };
        SelectObject(picture, before);
        DeleteObject(pixels);
        DeleteDC(picture);
        color
    }
}

/// Fills a part of the window, the way WebKit paints: GDI's brushes leave pixels transparent.
fn fill(to: HDC, area: RECT, color: u32) {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width > 0 && height > 0 {
        let pixels = vec![color; width as usize * height as usize];
        // SAFETY: there are as many pixels as the bitmap says.
        unsafe {
            SetDIBitsToDevice(
                to, area.left, area.top, width as u32, height as u32, 0, 0, 0, height as u32, pixels.as_ptr().cast(), &bitmap(width, height),
                DIB_RGB_COLORS,
            )
        };
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // A copy, as nothing may be borrowed while WebKit runs.
    let Some(state) = WINDOWS.with_borrow(|all| all.get(&window.addr()).copied()) else {
        // SAFETY: passed through as received.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    let pass = |message, wparam, lparam| {
        // SAFETY: `inner` is this window's own procedure.
        unsafe { CallWindowProcW(state.inner, window, message, wparam, lparam) }
    };
    match message {
        WM_PAINT | WM_PRINTCLIENT if !state.pictured => {
            let empty = state.empty && !(state.arrived && message == WM_PAINT);
            let nothing = empty || corner(|picture| pass(WM_PRINTCLIENT, picture.addr(), 0)) >> 24 == 0;
            if !nothing {
                change(window, |state| (state.empty, state.pictured) = (false, true));
                return pass(message, wparam, lparam);
            }
            // SAFETY: the window exists, and whoever sends WM_PRINTCLIENT gives what to paint on.
            unsafe {
                if message == WM_PAINT {
                    let mut paint: PAINTSTRUCT = std::mem::zeroed();
                    fill(BeginPaint(window, &mut paint), paint.rcPaint, state.color);
                    EndPaint(window, &paint);
                } else {
                    let mut area = RECT::default();
                    GetClientRect(window, &mut area);
                    fill(std::ptr::with_exposed_provenance_mut(wparam), area, state.color);
                }
            }
            0
        }
        WM_SIZE | WM_SHOWWINDOW => {
            change(window, |state| state.pictured = false);
            pass(message, wparam, lparam)
        }
        WM_NCDESTROY => {
            WINDOWS.with_borrow_mut(|all| all.remove(&window.addr()));
            pass(message, wparam, lparam)
        }
        _ => pass(message, wparam, lparam),
    }
}
