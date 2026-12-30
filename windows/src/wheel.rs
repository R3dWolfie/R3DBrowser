//! Smooth scrolling for a mouse wheel. WebKit's Windows build is compiled without it, so one notch
//! would jump the page 100 pixels at once. The notch is handed to WebKit in smaller parts instead,
//! as a touchpad would send it.
//!
//! The same hook hands the browser some keys first: Esc from a page that fills the screen, so that
//! no page can hold on to it, and those that move in the list under a login field.
//! WebKit would end full screen on Esc by itself, but looks for a kind of key press that its
//! Windows port never sends. And it notes what else is held with a key, see keys.rs, and tells
//! when the page got the keyboard. The side buttons of a mouse, and the keys for back and forward
//! that some keyboards have, are the browser's as well.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GA_ROOT, GWLP_WNDPROC, GetAncestor, KillTimer, PostMessageW, SetTimer, SetWindowLongPtrW, WHEEL_DELTA, WM_CHAR,
    WM_KEYDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY,
    WM_APPCOMMAND, WM_SETFOCUS, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONDBLCLK, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDPROC,
};

/// Any number WebKit does not use for timers of its own.
const TIMER: usize = 0x5233;
const CONTROL_HELD: usize = 0x8; // MK_CONTROL
const NOTCH: i32 = WHEEL_DELTA as i32;

struct State {
    /// WebKit's own window procedure.
    webkit: WNDPROC,
    key: Rc<dyn Fn(u16) -> bool>,
    /// The browser took the last key: the character that Windows makes of it is not for the page.
    took: bool,
    focused: Rc<dyn Fn()>,
    /// Goes back, or forward if it gets `true`.
    side: Rc<dyn Fn(bool)>,
    /// What is still to be scrolled, in wheel units.
    left: i32,
    /// The keys held and the position of the last notch, passed on with each part.
    keys: usize,
    at: LPARAM,
    /// The mouse is over the page.
    inside: bool,
}

/// Of the common controls, which nothing else is needed from.
const WM_MOUSELEAVE: u32 = 0x02a3;

thread_local! {
    static WINDOWS: RefCell<HashMap<usize, State>> = RefCell::default();
}

/// The part of what is left that is scrolled now: large first, so the page answers at once, then
/// ever smaller, so that it comes to rest softly.
fn part(left: i32) -> i32 {
    left.signum() * (left.abs() / 4).max(8).min(left.abs())
}

/// Makes the wheel glide over the window of a page. Asks `key` first when Esc, Enter, Up or Down is
/// pressed there alone: if it says yes, the page does not hear of it. Calls `focused` when the page
/// gets the keyboard, and `side` for the side buttons of a mouse: `true` is for forward.
pub fn hook(window: HWND, key: Rc<dyn Fn(u16) -> bool>, focused: Rc<dyn Fn()>, side: Rc<dyn Fn(bool)>) {
    // SAFETY: the window was just made, on this thread.
    let old = unsafe { SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as *const () as isize) };
    // SAFETY: what Windows gave as the window procedure is one.
    let webkit = unsafe { std::mem::transmute::<isize, WNDPROC>(old) };
    WINDOWS.with_borrow_mut(|all| all.insert(window.addr(), State { webkit, key, took: false, focused, side, left: 0, keys: 0, at: 0, inside: false }));
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Never held while WebKit runs.
    let Some(webkit) = WINDOWS.with_borrow(|all| all.get(&window.addr()).map(|state| state.webkit)) else {
        // SAFETY: passed through as received.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    let pass = |message, wparam, lparam| {
        // SAFETY: `webkit` is this window's own procedure.
        unsafe { CallWindowProcW(webkit, window, message, wparam, lparam) }
    };
    match message {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let noted = crate::keys::note(lparam);
            let key = [VK_ESCAPE, VK_RETURN, VK_UP, VK_DOWN].into_iter().find(|key| wparam == usize::from(*key));
            let key = key.filter(|key| message == WM_KEYDOWN && (*key == VK_ESCAPE || crate::keys::held(noted).is_empty()));
            let ask = WINDOWS.with_borrow(|all| all.get(&window.addr()).map(|state| state.key.clone()));
            let ours = key.zip(ask).is_some_and(|(key, ask)| ask(key));
            WINDOWS.with_borrow_mut(|all| {
                if let Some(state) = all.get_mut(&window.addr()) {
                    state.took = ours;
                }
            });
            if ours { 0 } else { pass(message, wparam, noted) }
        }
        WM_CHAR if WINDOWS.with_borrow_mut(|all| all.get_mut(&window.addr()).is_some_and(|state| std::mem::take(&mut state.took))) => 0,
        WM_SETFOCUS => {
            if let Some(focused) = WINDOWS.with_borrow(|all| all.get(&window.addr()).map(|state| state.focused.clone())) {
                focused();
            }
            pass(message, wparam, lparam)
        }
        // From a button of ours straight onto the page: GTK does not always notice, and the button
        // stays lit and its tooltip open. If it did notice, this tells it nothing new.
        WM_MOUSEMOVE => {
            let came = WINDOWS.with_borrow_mut(|all| all.get_mut(&window.addr()).is_some_and(|state| !std::mem::replace(&mut state.inside, true)));
            if came {
                // SAFETY: the window exists; the message carries nothing.
                unsafe { PostMessageW(GetAncestor(window, GA_ROOT), WM_MOUSELEAVE, 0, 0) };
            }
            pass(message, wparam, lparam)
        }
        WM_MOUSELEAVE => {
            WINDOWS.with_borrow_mut(|all| all.get_mut(&window.addr()).map(|state| state.inside = false));
            pass(message, wparam, lparam)
        }
        // The first side button is back, the second forward. As before the page sees them on Linux.
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK => {
            if let Some(side) = WINDOWS.with_borrow(|all| all.get(&window.addr()).map(|state| state.side.clone())) {
                side((wparam >> 16) & 0xffff == 2);
            }
            1
        }
        WM_XBUTTONUP => 1,
        WM_APPCOMMAND if [1, 2].contains(&((lparam >> 16) & 0xfff)) => {
            // APPCOMMAND_BROWSER_BACKWARD and -FORWARD, from a key.
            if let Some(side) = WINDOWS.with_borrow(|all| all.get(&window.addr()).map(|state| state.side.clone())) {
                side((lparam >> 16) & 0xfff == 2);
            }
            1
        }
        WM_MOUSEWHEEL => {
            let delta = i32::from((wparam >> 16) as i16);
            let keys = wparam & 0xffff;
            // A touchpad sends small parts already, and Ctrl zooms in steps.
            let notches = delta != 0 && delta % NOTCH == 0 && keys & CONTROL_HELD == 0;
            let animate = gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations());
            WINDOWS.with_borrow_mut(|all| {
                if let Some(state) = all.get_mut(&window.addr()) {
                    // Turning the other way stops what was still coming.
                    if !(notches && animate) || state.left.signum() != delta.signum() {
                        state.left = 0;
                    }
                    if notches && animate {
                        (state.left, state.keys, state.at) = (state.left + delta, keys, lparam);
                    }
                }
            });
            if !(notches && animate) {
                return pass(message, wparam, lparam);
            }
            // SAFETY: the window exists. About one part for every frame.
            unsafe { SetTimer(window, TIMER, 10, None) };
            0
        }
        WM_TIMER if wparam == TIMER => {
            let next = WINDOWS.with_borrow_mut(|all| {
                let state = all.get_mut(&window.addr())?;
                let now = part(state.left);
                state.left -= now;
                Some((now, state.left, state.keys, state.at))
            });
            if let Some((now, left, keys, at)) = next {
                if left == 0 {
                    // SAFETY: as above.
                    unsafe { KillTimer(window, TIMER) };
                }
                if now != 0 {
                    pass(WM_MOUSEWHEEL, (usize::from(now as i16 as u16) << 16) | keys, at);
                }
            }
            0
        }
        WM_NCDESTROY => {
            WINDOWS.with_borrow_mut(|all| all.remove(&window.addr()));
            pass(message, wparam, lparam)
        }
        _ => pass(message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notch_is_scrolled_whole_in_ever_smaller_parts() {
        for notches in [1, -1, 5] {
            let mut left = notches * NOTCH;
            let mut parts = Vec::new();
            while left != 0 {
                parts.push(part(left));
                left -= parts.last().unwrap();
                assert!(parts.len() < 40, "it comes to an end");
            }
            assert_eq!(parts.iter().sum::<i32>(), notches * NOTCH);
            assert!(parts.len() >= 6);
            assert!(parts.windows(2).all(|two| two[1].abs() <= two[0].abs()));
        }
    }
}
