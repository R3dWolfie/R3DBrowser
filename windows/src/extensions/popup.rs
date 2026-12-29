//! The popup under an extension's button: a small window of its own with WebKit's in it, as large
//! as its page wants to be. It goes when the user turns to something else, or presses Esc.
use super::{Room, Runtime};
use crate::backdrop;
use crate::browser::Browser;
use crate::shared::Shared;
use crate::webkit::View;
use anyhow::{Context, Result};
use adw::prelude::*;
use gdk4_win32::Win32Surface;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_widgets::extensions::toolbar::button_of;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongPtrW, GetWindowRect, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_CLIPCHILDREN,
};

/// Its size until the page has said how large it is, and the most it gets, as in other browsers.
const FIRST: (i32, i32) = (320, 240);
const LEAST: (i32, i32) = (120, 60);
const MOST: (i32, i32) = (800, 600);
/// How often it is looked at: whether the page has grown, and whether the user is still at it.
const LOOK: Duration = Duration::from_millis(150);

/// How large the page would like to be, if that may have changed since the last time: as wide as
/// its content without a line broken, and as high as it then is. A size the page itself gives its
/// root stays, and what lies outside of everything counts too.
const MEASURE: &str = "
    const root = document.documentElement, body = document.body;
    if (!body) return '';
    const now = [root.scrollWidth, root.scrollHeight, body.scrollWidth, body.scrollHeight, body.childElementCount].join();
    if (now === globalThis.r3dMeasured) return '';
    globalThis.r3dMeasured = now;
    const outside = [root.scrollWidth > innerWidth ? root.scrollWidth : 0, root.scrollHeight > innerHeight ? root.scrollHeight : 0];
    const given = name => String(root.computedStyleMap().get(name)).endsWith('px');
    const before = [root.style.width, root.style.height];
    if (!given('height')) root.style.height = 'max-content';
    if (!given('width')) root.style.width = 'max-content';
    const width = Math.min(Math.max(root.offsetWidth, body.offsetWidth, outside[0]), 800);
    if (!given('width')) root.style.width = width + 'px';
    const height = Math.max(root.offsetHeight, body.offsetHeight, outside[1]);
    [root.style.width, root.style.height] = before;
    return [width, height].join();";

pub struct Popup {
    window: gtk::Window,
    /// Empty: marks how large WebKit's window is to be.
    area: gtk::DrawingArea,
    view: RefCell<Option<Rc<View>>>,
    browser: Weak<Browser>,
    extension: String,
    /// The user has been in it.
    used: Cell<bool>,
    closed: Cell<bool>,
}

thread_local! {
    /// The popup that closed last because the user clicked elsewhere, and when: that may have been
    /// a click on its own button, which is not to open it again.
    static LAST: RefCell<Option<(String, Instant)>> = RefCell::default();
}

/// The size a page asked for, within what is allowed.
fn fitting(measured: &str) -> Option<(i32, i32)> {
    let (width, height) = measured.split_once(',')?;
    let (width, height) = (width.trim().parse::<f64>().ok()?.ceil() as i32, height.trim().parse::<f64>().ok()?.ceil() as i32);
    Some((width.clamp(LEAST.0, MOST.0), height.clamp(LEAST.1, MOST.1)))
}

impl Popup {
    pub fn open(app: &Rc<Shared>, browser: &Rc<Browser>, rt: &Rc<Runtime>, path: &str) -> Result<()> {
        // A second click on its button closes it, whether or not it has noticed that already.
        let same = app.extensions.popup.borrow().as_ref().is_some_and(|popup| popup.extension == rt.id);
        app.extensions.close_popup();
        let just = LAST.with_borrow_mut(Option::take).is_some_and(|(id, at)| id == rt.id && at.elapsed() < Duration::from_millis(400));
        if same || just {
            return Ok(());
        }
        button_of::<Shared>(browser, &rt.id).context("No toolbar")?;
        let area = gtk::DrawingArea::builder().content_width(FIRST.0).content_height(FIRST.1).css_classes(["page-area"]).build();
        let window = gtk::Window::builder().transient_for(browser.window()).decorated(false).resizable(false).title(&rt.name).child(&area).build();
        // WebKit's window is a child of this one, which must not paint over it.
        WidgetExt::realize(&window);
        let popup = Rc::new(Self {
            window,
            area,
            view: RefCell::default(),
            browser: Rc::downgrade(browser),
            extension: rt.id.clone(),
            used: Cell::default(),
            closed: Cell::default(),
        });
        // SAFETY: the window exists for as long as the popup does.
        unsafe {
            let style = GetWindowLongPtrW(popup.hwnd(), GWL_STYLE);
            SetWindowLongPtrW(popup.hwnd(), GWL_STYLE, style | WS_CLIPCHILDREN as isize);
        }
        let view = rt.page_view(app, path, Room::Popup(popup.clone())).inspect_err(|_| popup.window.destroy())?;
        view.set_dark(adw::StyleManager::default().is_dark());
        let page = Rc::downgrade(&view);
        backdrop::lay(view.window(), true, move || {
            if let Some(page) = page.upgrade() {
                page.redraw();
            }
        });
        let weak = Rc::downgrade(&popup);
        crate::wheel::hook(
            view.window(),
            Rc::new(move |key| {
                let Some(popup) = weak.upgrade().filter(|_| key == VK_ESCAPE) else { return false };
                // Later: the key is still on its way through WebKit's window.
                glib::idle_add_local_once(move || popup.close());
                true
            }),
            Rc::new(|| {}),
            Rc::new(|_| {}),
        );
        popup.view.replace(Some(view));
        popup.area.connect_resize(clone!(
            #[weak]
            popup,
            move |_, _, _| {
                // Where it is in the window is only known once the layout is done.
                glib::idle_add_local_once(move || popup.place());
            }
        ));
        popup.window.connect_close_request(clone!(
            #[weak]
            popup,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                popup.close();
                glib::Propagation::Proceed
            }
        ));
        app.extensions.popup.replace(Some(popup.clone()));
        popup.window.present();
        popup.place();
        popup.focus();
        let weak = Rc::downgrade(&popup);
        glib::timeout_add_local(LOOK, move || match weak.upgrade().filter(|popup| !popup.closed.get()) {
            Some(popup) => popup.look(),
            None => glib::ControlFlow::Break,
        });
        Ok(())
    }

    /// The Windows handle of its window.
    pub fn hwnd(&self) -> HWND {
        let surface = self.window.surface().and_downcast::<Win32Surface>().expect("the window is realized first");
        surface.handle().0 as HWND
    }

    pub fn extension(&self) -> &str {
        &self.extension
    }

    #[cfg(test)]
    pub fn view(&self) -> Option<Rc<View>> {
        self.view.borrow().clone()
    }

    #[cfg(test)]
    pub fn size(&self) -> (i32, i32) {
        (self.area.width(), self.area.height())
    }

    fn focus(&self) {
        let view = self.view.borrow().clone(); // Ends the borrow: this tells other windows at once.
        if let Some(view) = view {
            // SAFETY: the window lives as long as the view.
            unsafe { SetFocus(view.window()) };
        }
    }

    pub fn page_arrives(&self) {
        let view = self.view.borrow().clone();
        if let Some(view) = view {
            backdrop::arrived(view.window());
        }
    }

    pub fn page_is_there(self: &Rc<Self>) {
        self.measure();
        if !self.closed.get() {
            self.focus();
        }
    }

    fn look(self: &Rc<Self>) -> glib::ControlFlow {
        // SAFETY: a plain call.
        let active = unsafe { GetActiveWindow() } == self.hwnd();
        if active {
            self.used.set(true);
            self.measure();
        } else if self.used.get() {
            LAST.set(Some((self.extension.clone(), Instant::now())));
            self.close();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    }

    fn measure(self: &Rc<Self>) {
        let Some(view) = self.view.borrow().clone() else { return };
        let popup = Rc::downgrade(self);
        view.call(MEASURE, &[], move |size| {
            if let (Some(popup), Some((width, height))) = (popup.upgrade(), size.as_deref().and_then(fitting)) {
                let (wider, higher) = (width - popup.area.width(), height - popup.area.height());
                popup.area.set_content_width(width);
                popup.area.set_content_height(height);
                if wider < 0 || higher < 0 {
                    popup.shrink(wider, higher);
                }
            }
        });
    }

    /// On its own GTK for Windows makes a window larger only. It would also undo a smaller size
    /// that is asked for in the usual way, but takes one that is there.
    fn shrink(&self, wider: i32, higher: i32) {
        let Some(surface) = self.window.surface() else { return };
        let pixels = |value: i32| (f64::from(value) * surface.scale()).round() as i32;
        // SAFETY: plain calls on a window that exists.
        unsafe {
            let mut now: RECT = std::mem::zeroed();
            if GetWindowRect(self.hwnd(), &mut now) != 0 {
                let (width, height) = (now.right - now.left + pixels(wider), now.bottom - now.top + pixels(higher));
                SetWindowPos(self.hwnd(), std::ptr::null_mut(), 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING);
            }
        }
    }

    /// Puts WebKit's window over the area, and the popup under its button, inside the screen.
    fn place(&self) {
        let (Some(browser), Some(view), Some(surface)) = (self.browser.upgrade(), self.view.borrow().clone(), self.window.surface()) else { return };
        if self.closed.get() {
            return;
        }
        let scale = surface.scale();
        let pixels = |value: f64| (value * scale).round() as i32;
        let (left, top) = self.window.surface_transform();
        let (width, height) = (pixels(f64::from(self.area.width())), pixels(f64::from(self.area.height())));
        backdrop::tint(view.window(), self.area.color());
        view.set_scale(scale);
        view.place(pixels(left), pixels(top), width, height);
        view.set_visible(true);

        let button = button_of::<Shared>(&browser, &self.extension).and_then(|button| button.compute_bounds(browser.window()));
        let Some(button) = button else { return };
        let (left, top) = browser.window().surface_transform();
        let scale = browser.window().surface().map_or(1.0, |surface| surface.scale());
        let pixels = |value: f64| (value * scale).round() as i32;
        let mut corner = POINT { x: pixels(f64::from(button.x() + button.width()) + left), y: pixels(f64::from(button.y() + button.height()) + top) };
        // SAFETY: plain calls on windows that exist, with structures as large as Windows is told.
        unsafe {
            ClientToScreen(browser.hwnd(), &mut corner);
            let mut screen: MONITORINFO = std::mem::zeroed();
            screen.cbSize = size_of::<MONITORINFO>() as u32;
            let (mut x, mut y) = (corner.x - width, corner.y);
            if GetMonitorInfoW(MonitorFromPoint(corner, MONITOR_DEFAULTTONEAREST), &mut screen) != 0 {
                x = x.min(screen.rcWork.right - width).max(screen.rcWork.left);
                y = y.min(screen.rcWork.bottom - height).max(screen.rcWork.top);
            }
            SetWindowPos(self.hwnd(), std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    pub fn close(self: &Rc<Self>) {
        if self.closed.replace(true) {
            return;
        }
        // The page first: its window is in the other one.
        let view = self.view.take();
        drop(view);
        self.window.destroy();
        if let Some(browser) = self.browser.upgrade() {
            let ours = browser.extensions.popup.borrow().as_ref().is_some_and(|popup| Rc::ptr_eq(popup, self));
            if ours {
                drop(browser.extensions.popup.take());
            }
            browser.settle_keyboard();
        }
    }
}

#[test]
fn a_popup_is_as_large_as_its_page_within_limits() {
    assert_eq!(fitting("300.2,451"), Some((301, 451)));
    assert_eq!(fitting("12,5000"), Some((LEAST.0, MOST.1)));
    for nothing in ["", "300", "a,b"] {
        assert_eq!(fitting(nothing), None, "{nothing}");
    }
}
