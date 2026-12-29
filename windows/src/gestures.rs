//! Mouse gestures over a page: following the right button, the trail, and the right-click menu,
//! which waits for the button to come up.
//!
//! As on Linux, the page gets every message as it always did, so a game or a map that uses the
//! right button keeps it. A page that leaves the right click to the browser makes WebKit ask for
//! the menu while the button is still down; only then is a gesture possible. That menu is ended as
//! it begins, and when the button comes up without a gesture the click is handed to the page once
//! more, which opens the menu.
//!
//! The mouse is over WebKit's own window, so it is followed in that window's messages. Nothing GTK
//! draws shows above a page: the trail is a window of its own that lets the mouse through.
use crate::browser::Browser;
use crate::tab::Tab;
use crate::webkit::View;
use crate::webkit::extension::menu_turned_down;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::gestures::{self, Direction, Gesture};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CreatePen, CreateSolidBrush, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, FillRect, GetDC, HDC,
    NONANTIALIASED_QUALITY, PS_SOLID, Polyline, ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, EndMenu, GWLP_WNDPROC, GetClientRect, GetWindowRect, LWA_COLORKEY, PostMessageW,
    RegisterClassW, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow, WM_ENTERMENULOOP, WM_EXITMENULOOP, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW, WNDPROC, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

/// A page that is busy answers late. Its request for the menu belongs to the click before it
/// for this long; after that it is a request of its own, as from the Menu key.
const LATE: Duration = Duration::from_secs(2);
/// The trail shows once the pointer has left the place of the click by this much.
const TRAIL_FROM: f64 = 8.0;
/// The pointer is noted each time it has gone this far, and no more often than a shape needs.
const STEP: f64 = 3.0;
/// More points than any gesture has. A button held for minutes, as in a game, stops being noted.
const MOST_POINTS: usize = 2000;
/// A colour that nothing of the trail has: where its window has it, the page shows through.
const CLEAR: COLORREF = 0x00fe01fe;

/// A window of a page whose mouse is followed.
struct Watched {
    /// The window procedure there was before.
    inner: WNDPROC,
    tab: Weak<Tab>,
}

/// The press of the right button being followed.
struct Press {
    window: HWND,
    tab: Weak<Tab>,
    /// The message of the press, to hand it to the page once more.
    down: (WPARAM, LPARAM),
    /// Where the pointer went in the page's window, in the pixels GTK counts in.
    points: Vec<(f64, f64)>,
    /// A pixel of GTK's in real ones.
    scale: f64,
    /// Set once the page has left the click to the browser: the link under it, if any.
    menu: Option<Option<String>>,
    /// The release, if the button came up before the page answered.
    released: Option<Instant>,
}

/// The window the trail and the name of the gesture are drawn in.
struct Trail(HWND);

impl Drop for Trail {
    fn drop(&mut self) {
        // SAFETY: made by `Trail::over`, and not used after this.
        unsafe { DestroyWindow(self.0) };
    }
}

thread_local! {
    static WATCHED: RefCell<HashMap<usize, Watched>> = RefCell::default();
    static PRESS: RefCell<Option<Press>> = RefCell::default();
    /// How many messages of the click handed to the page again are still to come.
    static REPLAYED: Cell<u8> = const { Cell::new(0) };
    /// When that click was handed back, until the menu it leads to has been let through.
    static MENU_DUE: Cell<Option<Instant>> = const { Cell::new(None) };
    static TRAIL: RefCell<Option<Trail>> = RefCell::default();
    /// The menu that began was ended here: the mouse is taken back when it has gone.
    static ENDED_MENU: Cell<bool> = const { Cell::new(false) };
}

/// Where a mouse message happened, in the window's real pixels.
fn place(lparam: LPARAM) -> (f64, f64) {
    (f64::from(lparam as u16 as i16), f64::from((lparam >> 16) as u16 as i16))
}

/// Follows the mouse over the window of a tab's page, and has its menu asked about.
pub fn watch(tab: &Rc<Tab>, view: &View) {
    view.extend_menu();
    let window = view.window();
    // SAFETY: the window was just made, on this thread.
    let old = unsafe { SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as *const () as isize) };
    // SAFETY: what Windows gave as the window procedure is one.
    let inner = unsafe { std::mem::transmute::<isize, WNDPROC>(old) };
    WATCHED.with_borrow_mut(|all| all.insert(window.addr(), Watched { inner, tab: Rc::downgrade(tab) }));
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Never held while WebKit runs.
    let Some((inner, tab)) = WATCHED.with_borrow(|all| all.get(&window.addr()).map(|watched| (watched.inner, watched.tab.clone()))) else {
        // SAFETY: passed through as received.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    let pass = || {
        // SAFETY: `inner` is this window's own procedure.
        unsafe { CallWindowProcW(inner, window, message, wparam, lparam) }
    };
    let on = || tab.upgrade().and_then(|tab| tab.browser()).is_some_and(|browser| browser.settings.borrow().mouse_gestures);
    match message {
        WM_RBUTTONDOWN => {
            if replayed() {
                return pass();
            }
            MENU_DUE.take();
            if on() {
                end_trail();
                let scale = tab.upgrade().and_then(|tab| tab.browser()).and_then(|browser| browser.window().surface()).map_or(1.0, |surface| surface.scale());
                let (x, y) = place(lparam);
                PRESS.replace(Some(Press { window, tab, down: (wparam, lparam), points: vec![(x / scale, y / scale)], scale, menu: None, released: None }));
            }
            pass()
        }
        WM_MOUSEMOVE => {
            moved(window, lparam);
            pass()
        }
        WM_RBUTTONUP => {
            if replayed() {
                return pass();
            }
            let asked = PRESS.with_borrow(|press| press.as_ref().is_some_and(|press| press.window == window && press.menu.is_some()));
            if !asked {
                PRESS.with_borrow_mut(|press| press.iter_mut().for_each(|press| press.released = Some(Instant::now())));
                return pass();
            }
            let press = PRESS.take();
            end_trail();
            // SAFETY: a plain call. The mouse was only kept to see this message.
            unsafe { ReleaseCapture() };
            let result = pass();
            if let Some(press) = press {
                let strokes = gestures::strokes(&press.points);
                if strokes.is_empty() {
                    // Hands the click to the page once more. Its first time ended with the menu turned down.
                    REPLAYED.set(2);
                    MENU_DUE.set(Some(Instant::now()));
                    // SAFETY: plain calls, with the messages as they came.
                    unsafe {
                        PostMessageW(window, WM_RBUTTONDOWN, press.down.0, press.down.1);
                        PostMessageW(window, WM_RBUTTONUP, wparam, lparam);
                    }
                } else if let Some(tab) = press.tab.upgrade() {
                    // Later: WebKit is in the middle of a message.
                    glib::idle_add_local_once(move || run(&tab, &strokes, press.menu.flatten().as_deref()));
                }
            }
            result
        }
        WM_ENTERMENULOOP => {
            if menu_turned_down() {
                ENDED_MENU.set(true);
                // SAFETY: a plain call. The menu that is about to show is this thread's.
                unsafe { EndMenu() };
            }
            pass()
        }
        WM_EXITMENULOOP => {
            let result = pass();
            // The menu took the mouse and gave it to nobody. Without it, a button that comes up
            // outside the page would never be heard of.
            if ENDED_MENU.take() && PRESS.with_borrow(|press| press.as_ref().is_some_and(|press| press.window == window)) {
                // SAFETY: a plain call on this thread's window.
                unsafe { SetCapture(window) };
            }
            result
        }
        WM_NCDESTROY => {
            WATCHED.with_borrow_mut(|all| all.remove(&window.addr()));
            if PRESS.with_borrow(|press| press.as_ref().is_some_and(|press| press.window == window)) {
                PRESS.take();
                end_trail();
            }
            pass()
        }
        _ => pass(),
    }
}

/// Whether this message of the right button is one that was handed to the page again. Counts it.
fn replayed() -> bool {
    let left = REPLAYED.get();
    REPLAYED.set(left.saturating_sub(1));
    left > 0
}

fn moved(window: HWND, lparam: LPARAM) {
    // What to draw, once the page has left the click to the browser.
    let trail = PRESS.with_borrow_mut(|press| {
        let press = press.as_mut().filter(|press| press.window == window && press.released.is_none())?;
        let (x, y) = place(lparam);
        let (at, last) = ((x / press.scale, y / press.scale), press.points[press.points.len() - 1]);
        if (at.0 - last.0).hypot(at.1 - last.1) < STEP || press.points.len() >= MOST_POINTS {
            return None;
        }
        press.points.push(at);
        let link = press.menu.as_ref()?;
        Some((press.points.clone(), press.scale, link.is_some(), press.tab.clone()))
    });
    if let Some((points, scale, on_link, tab)) = trail
        && let Some(browser) = tab.upgrade().and_then(|tab| tab.browser())
    {
        show_trail(&browser, window, &points, scale, on_link);
    }
}

/// WebKit is about to show the right-click menu of this tab. Returns whether it must not.
pub fn menu(browser: &Rc<Browser>, tab: &Rc<Tab>, link: Option<String>) -> bool {
    if !browser.settings.borrow().mouse_gestures {
        return false;
    }
    // The click handed back: this is its menu.
    if MENU_DUE.take().is_some_and(|at| at.elapsed() < LATE) {
        return false;
    }
    let ours = |press: &Press| std::ptr::eq(press.tab.as_ptr(), Rc::as_ptr(tab));
    let released = PRESS.with_borrow_mut(|press| match press.as_mut().filter(|press| ours(press)) {
        None => Err(false), // From the keyboard, or of another tab.
        Some(press) => match press.released {
            None => {
                // The button is still down: what is drawn from here on may be a gesture.
                press.menu = Some(link.clone());
                Err(true)
            }
            Some(at) => Ok(at),
        },
    });
    let released = match released {
        Ok(at) => at,
        Err(turned_down) => return turned_down,
    };
    // The button is up already. A gesture drawn that fast still counts; a click gets its menu now.
    let Some(press) = PRESS.take() else { return false };
    let strokes = gestures::strokes(&press.points);
    if strokes.is_empty() || released.elapsed() >= LATE {
        return false;
    }
    let tab = tab.clone();
    glib::idle_add_local_once(move || run(&tab, &strokes, link.as_deref()));
    true
}

/// What a shape would do here: nothing for a shape that means nothing, for opening a link where
/// there is none, or for a command this window does not have.
fn gesture_here(browser: &Browser, strokes: &[Direction], on_link: bool) -> Option<Gesture> {
    let gesture = gestures::gesture(strokes)?;
    match gesture.action() {
        Some(action) => browser.window().lookup_action(action).map(|_| gesture),
        None => on_link.then_some(gesture),
    }
}

fn run(tab: &Rc<Tab>, strokes: &[Direction], link: Option<&str>) {
    let Some(browser) = tab.browser() else { return };
    let Some(gesture) = gesture_here(&browser, strokes, link.is_some()) else { return };
    match (gesture.action(), link) {
        (Some(action), _) => {
            // Commands act on the tab in front, which the click was in.
            browser.tabs.set_selected_page(tab.page());
            gio::prelude::ActionGroupExt::activate_action(browser.window(), action, None);
        }
        // Behind the tab in front, and loaded there.
        (None, Some(link)) => browser.add_tab(link, Some(tab.page())).wake(),
        (None, None) => {}
    }
}

// ---- The trail ----

fn colour(of: gdk::RGBA) -> COLORREF {
    let part = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    let colour = part(of.blue()) << 16 | part(of.green()) << 8 | part(of.red());
    // Never the one that is seen through.
    if colour == CLEAR { colour ^ 1 } else { colour }
}

impl Trail {
    /// A window over the window of a page that shows only what is drawn into it and lets the mouse through.
    fn over(page: HWND, owner: HWND) -> Option<Self> {
        const CLASS: [u16; 13] = [b'R' as u16, b'3' as u16, b'D' as u16, b'G' as u16, b'e' as u16, b's' as u16, b't' as u16, b'u' as u16, b'r' as u16, b'e' as u16, b's' as u16, 0, 0];
        thread_local!(static REGISTERED: Cell<bool> = const { Cell::new(false) });
        let mut at = RECT::default();
        // SAFETY: plain calls. The class is made once and lasts as long as the program.
        unsafe {
            let program = GetModuleHandleW(std::ptr::null());
            if !REGISTERED.replace(true) {
                let class = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: program, lpszClassName: CLASS.as_ptr(), hbrBackground: CreateSolidBrush(CLEAR), ..std::mem::zeroed() };
                RegisterClassW(&class);
            }
            if GetWindowRect(page, &mut at) == 0 {
                return None;
            }
            let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let window = CreateWindowExW(style, CLASS.as_ptr(), CLASS.as_ptr(), WS_POPUP, at.left, at.top, at.right - at.left, at.bottom - at.top, owner, null_mut(), program, std::ptr::null());
            if window.is_null() {
                return None;
            }
            SetLayeredWindowAttributes(window, CLEAR, 0, LWA_COLORKEY);
            ShowWindow(window, SW_SHOWNOACTIVATE);
            Some(Self(window))
        }
    }

    /// Draws the path of the pointer, and under it what the shape so far will do.
    fn draw(&self, points: &[POINT], name: &str, scale: f64, (line, paper, ink): (COLORREF, COLORREF, COLORREF)) {
        let pixels = |size: f64| (size * scale).round() as i32;
        let mut all = RECT::default();
        // SAFETY: plain drawing calls on a window and objects that exist, all given back below.
        unsafe {
            GetClientRect(self.0, &mut all);
            let context: HDC = GetDC(self.0);
            let clear = CreateSolidBrush(CLEAR);
            FillRect(context, &all, clear);
            let pen = CreatePen(PS_SOLID, pixels(5.0), line);
            let before = SelectObject(context, pen);
            Polyline(context, points.as_ptr(), points.len() as i32);
            if !name.is_empty() {
                let text: Vec<u16> = name.encode_utf16().collect();
                let face: Vec<u16> = "Segoe UI".encode_utf16().chain([0]).collect();
                let font = CreateFontW(-pixels(15.0), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, NONANTIALIASED_QUALITY as u32, 0, face.as_ptr());
                let (wide, high) = (pixels(11.0) * text.len() as i32 + pixels(36.0), pixels(38.0));
                let left = (all.right - wide) / 2;
                let mut pill = RECT { left, top: all.bottom - pixels(48.0) - high, right: left + wide, bottom: all.bottom - pixels(48.0) };
                let thin = CreatePen(PS_SOLID, 1, line);
                let fill = CreateSolidBrush(paper);
                SelectObject(context, thin);
                let brush = SelectObject(context, fill);
                RoundRect(context, pill.left, pill.top, pill.right, pill.bottom, high, high);
                let letters = SelectObject(context, font);
                SetBkMode(context, TRANSPARENT as i32);
                SetTextColor(context, ink);
                DrawTextW(context, text.as_ptr(), text.len() as i32, &mut pill, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                SelectObject(context, letters);
                SelectObject(context, brush);
                for object in [font, thin, fill] {
                    DeleteObject(object);
                }
            }
            SelectObject(context, before);
            DeleteObject(pen);
            DeleteObject(clear);
            ReleaseDC(self.0, context);
        }
    }
}

fn show_trail(browser: &Rc<Browser>, page: HWND, points: &[(f64, f64)], scale: f64, on_link: bool) {
    let (first, last) = (points[0], points[points.len() - 1]);
    let far = (last.0 - first.0).hypot(last.1 - first.1) >= TRAIL_FROM;
    if TRAIL.with_borrow(|trail| trail.is_none()) {
        if !far {
            return;
        }
        TRAIL.replace(Trail::over(page, browser.hwnd()));
    }
    let strokes = gestures::strokes(points);
    let name = match gesture_here(browser, &strokes, on_link) {
        Some(gesture) => format!("{}  {}", gestures::arrows(&strokes), gesture.label()),
        None => gestures::arrows(&strokes),
    };
    let real: Vec<POINT> = points.iter().map(|(x, y)| POINT { x: (x * scale).round() as i32, y: (y * scale).round() as i32 }).collect();
    let colours = browser.tools.gesture_colours();
    TRAIL.with_borrow(|trail| trail.iter().for_each(|trail| trail.draw(&real, &name, scale, (colour(colours.0), colour(colours.1), colour(colours.2)))));
}

fn end_trail() {
    TRAIL.take();
}

/// What the trail says the shape drawn so far will do, while one is drawn.
#[cfg(test)]
pub fn following() -> Option<Vec<Direction>> {
    PRESS.with_borrow(|press| press.as_ref().filter(|press| press.menu.is_some()).map(|press| gestures::strokes(&press.points)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gesture_runs_a_command_that_exists() {
        for (_, gesture) in gestures::GESTURES {
            if let Some(name) = gesture.action() {
                assert!(crate::browser::commands().any(|command| command == name), "{name}");
            }
        }
        assert_eq!(place((300 << 16 | 0xfff6) as LPARAM), (-10.0, 300.0), "left of the window");
    }
}
