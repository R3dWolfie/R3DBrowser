//! What a page's window shows before there is a picture of the page. WebKit then paints pixels that
//! are not black but transparent, and the desktop would be seen through the browser. The window is
//! painted in the browser's own colour instead.
use gtk::gdk;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::rc::Rc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint,
    GdiFlush, GetDC, HDC, ReleaseDC, PAINTSTRUCT, SRCCOPY, SelectObject, StretchDIBits,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, GetClientRect, IsWindowVisible, KillTimer, SetTimer, SetWindowLongPtrW, WM_NCDESTROY, WM_NCPAINT, WM_PAINT,
    WM_PRINTCLIENT, WM_SHOWWINDOW, WM_SIZE, WM_TIMER, WNDPROC,
};

const OPAQUE: u32 = 0xff << 24;

#[derive(Clone)]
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
    /// the graphics card draws: that one is only on the screen, and gone once the window was hidden
    /// or minimized.
    pictured: bool,
    /// Windows wants all of the window again, not only what WebKit has changed.
    lost: bool,
    /// Has the page drawn again.
    redraw: Rc<dyn Fn()>,
    /// Width and height.
    size: (i32, i32),
}

/// Any number WebKit and wheel.rs do not use for timers of theirs, and how long a size has to last.
const SETTLED: usize = 0x5234;
const SETTLES_IN: u32 = 400;

thread_local! {
    static WINDOWS: RefCell<HashMap<usize, State>> = RefCell::default();
}

/// Puts a colour, which `tint` gives, behind the page in a window. With `empty` it also hides what
/// WebKit paints until a page has `arrived`. `redraw` has the page drawn again, for when Windows has
/// lost what the graphics card drew: WebKit does not do so when it is asked to paint.
pub fn lay(window: HWND, empty: bool, redraw: impl Fn() + 'static) {
    // SAFETY: the window was just made, on this thread.
    let old = unsafe { SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as *const () as isize) };
    // SAFETY: what Windows gave as the window procedure is one.
    let inner = unsafe { std::mem::transmute::<isize, WNDPROC>(old) };
    let state = State { inner, color: OPAQUE, empty, arrived: false, pictured: false, lost: false, redraw: Rc::new(redraw), size: (0, 0) };
    WINDOWS.with_borrow_mut(|all| all.insert(window.addr(), state));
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

/// Describes a picture of one pixel.
fn one_pixel() -> BITMAPINFO {
    let size = size_of::<BITMAPINFOHEADER>() as u32;
    // SAFETY: plain numbers, for which zero is valid.
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader =
        BITMAPINFOHEADER { biSize: size, biWidth: 1, biHeight: 1, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..info.bmiHeader };
    info
}

/// The pixel in the corner of what `paint` paints: alpha, red, green, blue.
pub fn corner(paint: impl FnOnce(HDC) -> LRESULT) -> u32 {
    // SAFETY: a picture of one pixel, read while it exists and after GDI has finished with it.
    unsafe {
        let picture = CreateCompatibleDC(null_mut());
        let mut pixel = null_mut();
        let pixels = CreateDIBSection(picture, &one_pixel(), DIB_RGB_COLORS, &mut pixel, null_mut(), 0);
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

/// Fills a part of the window by stretching one pixel over it. Its alpha is copied with it, where
/// GDI's brushes leave what they paint transparent.
fn fill(to: HDC, area: RECT, color: u32) {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    // SAFETY: the bitmap is the one pixel it says it is.
    unsafe {
        StretchDIBits(to, area.left, area.top, width, height, 0, 0, 1, 1, (&raw const color).cast(), &one_pixel(), DIB_RGB_COLORS, SRCCOPY)
    };
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // A copy, as nothing may be borrowed while WebKit runs.
    let Some(state) = WINDOWS.with_borrow(|all| all.get(&window.addr()).cloned()) else {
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
                change(window, |state| (state.empty, state.pictured, state.lost) = (false, true, false));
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
            if state.lost && !empty && message == WM_PAINT {
                change(window, |state| state.lost = false);
                (state.redraw)();
            }
            0
        }
        WM_SIZE => {
            let (width, height) = ((lparam & 0xffff) as i32, (lparam >> 16 & 0xffff) as i32);
            change(window, |state| (state.pictured, state.size) = (false, (width, height)));
            let done = pass(message, wparam, lparam);
            // One sees through what is new of the window until WebKit has painted there.
            // SAFETY: the window exists, and gets back what it lent.
            unsafe {
                let to = GetDC(window);
                let (right, bottom) = (state.size.0.min(width), state.size.1.min(height));
                for area in [RECT { left: right, top: 0, right: width, bottom: height }, RECT { left: 0, top: bottom, right, bottom: height }] {
                    if area.right > area.left && area.bottom > area.top {
                        fill(to, area, state.color);
                    }
                }
                ReleaseDC(window, to);
                // Of two sizes shortly after each other WebKit may draw only the first.
                SetTimer(window, SETTLED, SETTLES_IN, None);
            }
            done
        }
        WM_TIMER if wparam == SETTLED => {
            // SAFETY: as above.
            let shown = unsafe {
                KillTimer(window, SETTLED);
                IsWindowVisible(window) != 0
            };
            if shown {
                (state.redraw)();
            }
            0
        }
        WM_SHOWWINDOW => {
            change(window, |state| state.pictured = false);
            pass(message, wparam, lparam)
        }
        // Before Windows asks for a window it shows again, but not before WebKit's own changes. The
        // graphics card may have taken the page over since WebKit last had a picture.
        WM_NCPAINT => {
            change(window, |state| (state.pictured, state.lost) = (false, true));
            pass(message, wparam, lparam)
        }
        WM_NCDESTROY => {
            WINDOWS.with_borrow_mut(|all| all.remove(&window.addr()));
            pass(message, wparam, lparam)
        }
        _ => pass(message, wparam, lparam),
    }
}
