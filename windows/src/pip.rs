//! Picture-in-picture: a video in a small window of its own, which goes on playing while other
//! tabs and other programs are used.
//!
//! As on Linux, the tab's own page is moved into the small window: it goes on playing in its
//! process and nothing is loaded twice. While it is there, `pip.css` shows the video alone, filling
//! the page. The tab shows a note in its place, and gets the page back when the small window closes.
//!
//! The small window stays above all others and out of the task bar, and goes to the corner it was
//! last left in. The mouse does not reach the page there, so the window is dragged by any part of
//! it. Its two buttons are in a window of their own: nothing GTK draws shows above a page.
use crate::browser::Browser;
use crate::tab::Tab;
use crate::webkit::View;
use adw::prelude::*;
use gdk4_win32::Win32Surface;
use gtk::glib::clone;
use gtk::{gdk, glib};
use r3dbrowser_core::pip::{self, Rectangle, TITLE, Video, WIDTHS};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, WS_EX_TOOLWINDOW,
};

/// How often a video in its window is asked whether it still plays, and is still there.
const ASKED_EVERY: Duration = Duration::from_secs(2);
/// How long the buttons stay after the mouse has left, so that it can cross over to them.
const BUTTONS_STAY: Duration = Duration::from_millis(400);
/// The name of the note a tab shows while its page is away.
const NOTE: &str = "pip";

/// What a tab holds while its video is in the small window.
pub struct Pip {
    window: adw::Window,
    /// The window of the two buttons.
    buttons: gtk::Popover,
    asking: Option<glib::SourceId>,
    /// It began because the tab was left, so it ends when the tab is back in front.
    auto: bool,
}

impl Drop for Pip {
    fn drop(&mut self) {
        if let Some(asking) = self.asking.take() {
            asking.remove();
        }
        self.buttons.unparent();
        self.window.destroy();
    }
}

fn handle(window: &impl IsA<gtk::Native>) -> Option<HWND> {
    Some(window.surface()?.downcast::<Win32Surface>().ok()?.handle().0 as HWND)
}

fn rectangle(of: RECT) -> Rectangle {
    (of.left, of.top, of.right - of.left, of.bottom - of.top)
}

/// Where a window is on the screen, in real pixels.
fn frame(window: HWND) -> Option<Rectangle> {
    let mut found = RECT::default();
    // SAFETY: a plain call that fills in the rectangle.
    (unsafe { GetWindowRect(window, &mut found) } != 0).then(|| rectangle(found))
}

/// The part of the screen `window` is on that programs may use: without the task bar.
fn work_area(window: HWND) -> Option<Rectangle> {
    // SAFETY: plain numbers, for which zero is valid, and a call that fills them in.
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        (GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info) != 0).then(|| rectangle(info.rcWork))
    }
}

/// The shadow GTK draws around a window is part of the window. This is the window without it.
fn without_shadow(window: &adw::Window, with: Rectangle) -> Rectangle {
    let scale = window.surface().map_or(1.0, |surface| surface.scale());
    let (left, top) = window.surface_transform();
    let (left, top) = ((left * scale).round() as i32, (top * scale).round() as i32);
    (with.0 + left, with.1 + top, with.2 - 2 * left, with.3 - 2 * top)
}

/// Puts WebKit's window over the empty area of the small window, in real pixels.
fn fit(view: &View, area: &gtk::DrawingArea) {
    let Some(native) = area.native() else { return };
    let (Some(bounds), Some(surface)) = (area.compute_bounds(&native), native.surface()) else { return };
    let (left, top) = native.surface_transform();
    let scale = surface.scale();
    let pixels = |value: f64| (value * scale).round() as i32;
    let (x, y) = (pixels(bounds.x() as f64 + left), pixels(bounds.y() as f64 + top));
    let right = pixels(bounds.x() as f64 + left + bounds.width() as f64);
    let bottom = pixels(bounds.y() as f64 + top + bounds.height() as f64);
    view.set_scale(scale);
    view.place(x, y, right - x, bottom - y);
}

/// Makes the play button say what a press will do.
fn show_state(play: &gtk::Button, state: &str) {
    let paused = state == "paused";
    play.set_icon_name(if paused { "media-playback-start-symbolic" } else { "media-playback-pause-symbolic" });
    play.set_tooltip_text(Some(if paused { "Play" } else { "Pause" }));
}

/// Takes the marks off the video, so that `pip.css` no longer finds it.
fn unmark(view: &View) {
    view.call("globalThis.r3dPip?.end(); return ''", &[], |_| {});
}

impl Tab {
    /// Whether the tab's video is in a small window of its own.
    pub fn in_pip(&self) -> bool {
        self.pip.borrow().is_some()
    }

    /// Puts the video back into its page and the page back into the tab. Returns whether it was in
    /// a small window.
    pub fn end_pip(&self) -> bool {
        let Some(pip) = self.pip.take() else { return false };
        let browser = self.browser();
        if let Some(browser) = &browser {
            browser.remember_pip(&pip.window);
        }
        // Not there if the tab is about to sleep or to get another page.
        if let Some(view) = self.view() {
            view.set_visible(false);
            unmark(&view);
            if let Some(browser) = &browser {
                view.move_to(browser.hwnd());
            }
            view.set_reachable(true);
        }
        drop(pip); // Its window goes only now: the page would go with it.
        if self.stack.visible_child_name().as_deref() == Some(NOTE) {
            // The page shows again where it was, once the area for it is on screen.
            self.stack.set_visible_child_name("web");
        }
        if let Some(browser) = browser.filter(|browser| browser.current().is_some_and(|front| std::ptr::eq(&*front, self))) {
            browser.focus_page();
        }
        true
    }

    /// The note where the page was, made when it is first needed.
    fn show_pip_note(self: &Rc<Self>) {
        if self.stack.child_by_name(NOTE).is_none() {
            let back = gtk::Button::builder().label("Back to Tab").halign(gtk::Align::Center).css_classes(["pill"]).build();
            back.connect_clicked(clone!(
                #[weak(rename_to = tab)]
                self,
                move |_| {
                    tab.end_pip();
                }
            ));
            let note = adw::StatusPage::builder().title("Playing in picture-in-picture").child(&back).build();
            self.stack.add_named(&note, Some(NOTE));
        }
        self.stack.set_visible_child_name(NOTE);
    }
}

impl Browser {
    /// Shows the video of the tab in front in a small window, or puts it back.
    pub fn toggle_pip(self: &Rc<Self>) {
        if let Some(tab) = self.current()
            && !tab.end_pip()
        {
            self.pip_of(&tab, None, false);
        }
    }

    /// The tab in front is now `tab`, and was `left`. A video that plays with sound in the tab
    /// that was left goes on in the small window; one that went there so comes back to its tab.
    pub fn tab_left(self: &Rc<Self>, left: Option<Rc<Tab>>, tab: &Rc<Tab>) {
        if tab.pip.borrow().as_ref().is_some_and(|pip| pip.auto) {
            tab.end_pip();
        }
        let Some(left) = left.filter(|left| !Rc::ptr_eq(left, tab)) else { return };
        let playing = left.view().is_some_and(|view| view.plays_sound());
        let here = left.browser().is_some_and(|browser| Rc::ptr_eq(&browser, self));
        if playing && here && !left.in_pip() && self.settings.borrow().pip_auto {
            self.pip_of(&left, None, true);
        }
    }

    /// Finds the video of `tab` and shows it in the small window. `auto` when the tab was left
    /// while it played: then only a video that plays goes, and nothing is said if there is none.
    fn pip_of(self: &Rc<Self>, tab: &Rc<Tab>, media: Option<String>, auto: bool) {
        let none = move |this: &Rc<Self>| {
            if !auto {
                this.notify("No video on this page", None);
            }
        };
        let Some(view) = tab.view().filter(|_| !tab.failed() && tab.extension().is_none()) else { return none(self) };
        let (this, tab, asked) = (self.clone(), tab.clone(), view.clone());
        let script = format!("return {}(wanted)", include_str!("../../src/pip.js"));
        view.call(&script, &[("wanted", media.as_deref().unwrap_or_default())], move |found| {
            let Some(video) = found.and_then(|found| serde_json::from_str::<Video>(&found).ok()) else { return none(&this) };
            // Later: this is called from inside WebKit, and a window is about to be made.
            glib::idle_add_local_once(move || {
                // The page may have gone while it was asked, or the command may have been given
                // twice; a tab that was left may be back in front.
                let here = tab.browser().is_some_and(|browser| Rc::ptr_eq(&browser, &this));
                let gone = tab.view().as_ref() != Some(&asked) || tab.in_pip() || !here;
                let front = this.current().is_some_and(|front| Rc::ptr_eq(&front, &tab));
                if gone || (auto && (video.state != "playing" || front)) {
                    return unmark(&asked);
                }
                this.start_pip(&tab, &asked, &video, auto);
            });
        });
    }

    fn start_pip(self: &Rc<Self>, tab: &Rc<Tab>, view: &Rc<View>, video: &Video, auto: bool) {
        let area = gtk::DrawingArea::builder().hexpand(true).vexpand(true).build();
        let (width, height) = pip::size(self.settings.borrow().pip_width, video.width, video.height);
        let window = adw::Window::builder().title(TITLE).default_width(width).default_height(height).content(&area).css_classes(["pip"]).build();
        if let Some(app) = self.window().application() {
            window.set_application(Some(&app)); // Or it would not close with the browser.
        }
        WidgetExt::realize(&window);
        let Some(small) = handle(&window) else { return unmark(view) };

        let player = video.state == "frame";
        let play = gtk::Button::builder().css_classes(["osd", "circular"]).visible(!player).build();
        show_state(&play, &video.state);
        let restore = gtk::Button::builder().icon_name("view-restore-symbolic").tooltip_text("Back to tab").css_classes(["osd", "circular"]).build();
        let controls = gtk::Box::builder().spacing(12).css_classes(["pip-controls"]).build();
        controls.append(&play);
        controls.append(&restore);
        // A window of its own, over the middle of the video.
        let buttons = gtk::Popover::builder().child(&controls).has_arrow(false).autohide(false).can_focus(false).position(gtk::PositionType::Bottom).css_classes(["pip-buttons"]).build();
        buttons.set_parent(&area);

        let end = clone!(
            #[weak]
            tab,
            move || {
                tab.end_pip();
            }
        );
        restore.connect_clicked({
            let end = end.clone();
            move |_| end()
        });
        window.connect_close_request({
            let end = end.clone();
            move |_| {
                end();
                glib::Propagation::Stop
            }
        });
        // The command's own keys work in the small window too.
        let keys = gtk::ShortcutController::new();
        for key in crate::browser::keys_of("picture-in-picture") {
            let end = end.clone();
            let action = gtk::CallbackAction::new(move |_, _| {
                end();
                glib::Propagation::Stop
            });
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(action)));
        }
        window.add_controller(keys);

        play.connect_clicked(clone!(
            #[weak]
            view,
            move |play| {
                let play = play.downgrade();
                view.call("r3dPip.toggle(); return r3dPip.state()", &[], move |state| {
                    if let (Some(state), Some(play)) = (state, play.upgrade()) {
                        show_state(&play, &state);
                    }
                });
            }
        ));
        // The buttons show while the mouse is over the window, or over them.
        let over: Rc<Cell<u32>> = Rc::default();
        let entered = clone!(
            #[weak]
            buttons,
            #[weak]
            area,
            #[strong]
            over,
            move || {
                over.set(over.get() + 1);
                let middle = gdk::Rectangle::new(area.width() / 2, area.height() / 2 - 26, 1, 1);
                buttons.set_pointing_to(Some(&middle));
                buttons.popup();
            }
        );
        let left = clone!(
            #[weak]
            buttons,
            #[strong]
            over,
            move || {
                let then = over.get();
                glib::timeout_add_local_once(BUTTONS_STAY, clone!(
                    #[strong]
                    over,
                    move || {
                        if over.get() == then {
                            buttons.popdown();
                        }
                    }
                ));
            }
        );
        for widget in [area.upcast_ref::<gtk::Widget>(), controls.upcast_ref()] {
            let hover = gtk::EventControllerMotion::new();
            let (entered, left) = (entered.clone(), left.clone());
            hover.connect_enter(move |_, _, _| entered());
            hover.connect_leave(move |_| left());
            widget.add_controller(hover);
        }
        // Dragged from anywhere.
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_update(clone!(
            #[weak]
            window,
            move |drag, x, y| {
                let (Some((from_x, from_y)), Some(device)) = (drag.start_point(), drag.device()) else { return };
                let surface = window.surface().and_downcast::<gdk::Toplevel>();
                if let Some(surface) = surface.filter(|_| x.abs() > 4.0 || y.abs() > 4.0) {
                    drag.set_state(gtk::EventSequenceState::Claimed);
                    surface.begin_move(&device, drag.current_button() as i32, from_x + x, from_y + y, drag.current_event_time());
                    drag.reset();
                }
            }
        ));
        area.add_controller(drag);

        // The note where the page was. Showing it hides the page, which then changes its window.
        tab.show_pip_note();
        view.move_to(small);
        // Clicks are for the window: it is dragged by any part of it.
        view.set_reachable(false);
        area.connect_resize(clone!(
            #[weak]
            view,
            move |area, _, _| {
                let area = area.clone();
                // The place in the window is only known once the layout is done.
                glib::idle_add_local_once(move || fit(&view, &area));
            }
        ));
        area.connect_map(clone!(
            #[weak]
            view,
            move |area| {
                fit(&view, area);
                view.set_visible(true);
            }
        ));

        // A page that takes the video out of itself gets its tab back. The button follows the video,
        // which the page can stop too. One that goes elsewhere is seen by `Tab` itself.
        let asking = glib::timeout_add_local(ASKED_EVERY, clone!(
            #[weak]
            view,
            #[weak]
            play,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                let (end, play) = (end.clone(), play.downgrade());
                view.set_reachable(false); // A tab that was dragged gave all pages the mouse again.
                view.call("return globalThis.r3dPip ? r3dPip.state() : 'gone'", &[], move |state| match state.as_deref() {
                    Some("gone") => {
                        glib::idle_add_local_once(end);
                    }
                    Some(state) => play.upgrade().iter().for_each(|play| show_state(play, state)),
                    None => {}
                });
                glib::ControlFlow::Continue
            }
        ));

        // Out of the task bar. Before it is shown, or Windows does not take it out.
        // SAFETY: plain calls on a window that exists.
        unsafe {
            let style = GetWindowLongPtrW(small, GWL_EXSTYLE);
            SetWindowLongPtrW(small, GWL_EXSTYLE, style | WS_EX_TOOLWINDOW as isize);
        }
        let corner = self.settings.borrow().pip_corner;
        tab.pip.replace(Some(Pip { window: window.clone(), buttons, asking: Some(asking), auto }));
        window.present();
        let main = self.hwnd();
        // Once it has its size: above all other windows, and in its corner of the screen the browser is on.
        glib::idle_add_local_once(clone!(
            #[weak]
            window,
            #[weak(rename_to = this)]
            self,
            move || {
                // SAFETY: plain calls on windows that exist.
                unsafe {
                    SetWindowPos(small, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    if let (Some(area), Some(whole)) = (work_area(main), frame(small)) {
                        let seen = without_shadow(&window, whole);
                        let (x, y) = pip::place(corner, area, (seen.2, seen.3));
                        SetWindowPos(small, HWND_TOPMOST, x - (seen.0 - whole.0), y - (seen.1 - whole.1), 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                    if auto {
                        // Leaving a tab is no reason to leave the browser: the keys stay with it.
                        SetForegroundWindow(main);
                        this.settle_keyboard();
                    }
                }
            }
        ));
    }

    /// Notes how wide the small window was and which corner it was nearest to, for the next one.
    fn remember_pip(&self, window: &adw::Window) {
        let wide = window.width();
        let corner = handle(window).and_then(|small| Some(pip::nearest(work_area(small)?, without_shadow(window, frame(small)?))));
        let mut settings = self.settings.borrow_mut();
        if wide > 0 && !self.private {
            settings.pip_width = wide.clamp(WIDTHS.0, WIDTHS.1);
        }
        if let Some(corner) = corner {
            settings.pip_corner = corner;
        }
        drop(settings);
        self.save_settings();
    }

    /// The window is closing: its videos come back first.
    pub fn end_all_pip(&self) {
        let tabs = self.all.borrow().clone();
        for tab in tabs {
            tab.end_pip();
        }
    }
}
