//! Which screen or window a page gets to see that asks to record one. The user chooses it here among small
//! pictures of them, each time anew, and WebKit's graphics process opens that one and no other (our patch
//! `0073`). On Linux the desktop has such a window.
use crate::browser::Browser;
use crate::dialogs;
use crate::tab::Tab;
use crate::webkit::asks::{Asked, Display};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use r3dbrowser_core::permissions::{self, Outcome};
use std::cell::RefCell;
use std::rc::Rc;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, HALFTONE, HDC,
    HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, IsHungAppWindow, IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY, WS_EX_TOOLWINDOW,
};

/// The pictures are no larger than this.
const WIDTH: i32 = 208;
const HEIGHT: i32 = 130;

/// Something to choose.
#[derive(Clone, PartialEq, Debug)]
pub struct Place {
    pub display: Display,
    pub name: String,
}

/// Whether a single window can be captured, for which Windows 10 has a way since May 2019. A screen always can.
fn windows_can_be_captured() -> bool {
    crate::crash::windows_build() >= 18362
}

/// The screens, the main one first, and then the windows, the one in front first.
pub fn places() -> Vec<Place> {
    unsafe extern "system" fn screen(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> i32 {
        // SAFETY: `found` is the list below, and Windows calls this only while it is asked.
        let found = unsafe { &mut *(found as *mut Vec<(bool, u64)>) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: a monitor that Windows has just named, and a structure that says its size.
        if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
            found.push((info.dwFlags & MONITORINFOF_PRIMARY != 0, monitor as u64));
        }
        1
    }
    unsafe extern "system" fn window(window: HWND, found: LPARAM) -> i32 {
        // SAFETY: as above. The other calls only ask about a window, which may be gone by now.
        unsafe {
            let found = &mut *(found as *mut Vec<Place>);
            let mut hidden = 0u32;
            DwmGetWindowAttribute(window, DWMWA_CLOAKED as u32, (&raw mut hidden).cast(), size_of::<u32>() as u32);
            let mut name = [0u16; 256];
            let length = GetWindowTextW(window, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
            let tool = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
            // What Windows itself has over the whole desktop is called "Program Manager".
            let name = String::from_utf16_lossy(&name[..length]);
            if IsWindowVisible(window) != 0 && IsIconic(window) == 0 && hidden == 0 && !tool && GetWindow(window, GW_OWNER).is_null() && !name.is_empty() && name != "Program Manager" {
                found.push(Place { display: Display { number: window as u64, window: true }, name });
            }
        }
        1
    }
    let (mut screens, mut windows): (Vec<(bool, u64)>, Vec<Place>) = Default::default();
    // SAFETY: both only call the function given, with the list given, before they return.
    unsafe {
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(screen), (&raw mut screens) as LPARAM);
        if windows_can_be_captured() {
            EnumWindows(Some(window), (&raw mut windows) as LPARAM);
        }
    }
    screens.sort_by_key(|(main, _)| !main);
    let alone = screens.len() == 1;
    let named = |(at, (_, number)): (usize, &(bool, u64))| Place { display: Display { number: *number, window: false }, name: if alone { "Whole screen".into() } else { format!("Screen {}", at + 1) } };
    screens.iter().enumerate().map(named).chain(windows).collect()
}

/// How it looks just now, small: width, height, and four bytes for each point. Takes a moment.
fn picture(display: Display) -> Option<(i32, i32, Vec<u8>)> {
    // SAFETY: plain drawing. What is made here is given back here, and each call may fail without harm: the window
    // can go at any time.
    unsafe {
        let mut area = RECT::default();
        if display.window {
            if IsHungAppWindow(display.number as HWND) != 0 || GetWindowRect(display.number as HWND, &mut area) == 0 {
                return None;
            }
        } else {
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(display.number as HMONITOR, &mut info) == 0 {
                return None;
            }
            area = info.rcMonitor;
        }
        let (wide, high) = (area.right - area.left, area.bottom - area.top);
        if wide <= 0 || high <= 0 {
            return None;
        }
        let by = (f64::from(WIDTH) / f64::from(wide)).min(f64::from(HEIGHT) / f64::from(high)).min(1.0);
        let (width, height) = (((f64::from(wide) * by) as i32).max(1), ((f64::from(high) * by) as i32).max(1));

        let screen = GetDC(std::ptr::null_mut());
        let (small, small_points) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, width, height));
        let small_before = SelectObject(small, small_points);
        SetStretchBltMode(small, HALFTONE);
        let drawn = if display.window {
            const WITH_CONTENT_FROM_THE_GRAPHICS_CARD: u32 = 2;
            let (large, points) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, wide, high));
            let before = SelectObject(large, points);
            let drawn = PrintWindow(display.number as HWND, large, WITH_CONTENT_FROM_THE_GRAPHICS_CARD) != 0 && StretchBlt(small, 0, 0, width, height, large, 0, 0, wide, high, SRCCOPY) != 0;
            SelectObject(large, before);
            DeleteObject(points);
            DeleteDC(large);
            drawn
        } else {
            StretchBlt(small, 0, 0, width, height, screen, area.left, area.top, wide, high, SRCCOPY) != 0
        };
        SelectObject(small, small_before);
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let head = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..Default::default() };
        let mut info = BITMAPINFO { bmiHeader: head, ..Default::default() };
        let read = GetDIBits(small, small_points, 0, height as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        DeleteObject(small_points);
        DeleteDC(small);
        ReleaseDC(std::ptr::null_mut(), screen);
        (drawn && read == height).then_some((width, height, pixels))
    }
}

impl Browser {
    /// Asks which screen or window the page of a tab may record, if any.
    pub fn choose_screen(self: &Rc<Self>, tab: &Rc<Tab>, asked: Asked) {
        let uri = tab.view().map(|view| view.shown()).unwrap_or_default();
        let Outcome::Ask { question, .. } = permissions::consider(&self.settings.borrow(), &uri, self.private, asked.wish) else { return };
        let (more, share, window) = dialogs::plain(self.window(), permissions::HEADING, &format!("{question} Choose what it sees. It sees nothing else."), "Share", "Don't Share");
        share.set_sensitive(false);
        window.set_default_size(720, -1);
        let tiles = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(true).min_children_per_line(3).max_children_per_line(3).column_spacing(6).row_spacing(6).build();
        let chosen: Rc<RefCell<Option<Display>>> = Rc::default();
        let mut first: Option<gtk::ToggleButton> = None;
        let mut empty = Vec::new();
        for place in places() {
            let image = gtk::Picture::builder().width_request(WIDTH).height_request(HEIGHT).content_fit(gtk::ContentFit::ScaleDown).can_shrink(true).build();
            let name = gtk::Label::builder().label(&place.name).ellipsize(pango::EllipsizeMode::End).max_width_chars(20).build();
            let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
            column.append(&image);
            column.append(&name);
            let tile = gtk::ToggleButton::builder().child(&column).tooltip_text(&place.name).css_classes(["flat"]).build();
            tile.set_group(first.as_ref());
            first.get_or_insert_with(|| tile.clone());
            let display = place.display;
            tile.connect_toggled(clone!(
                #[strong]
                chosen,
                #[weak]
                share,
                move |tile| {
                    if tile.is_active() {
                        chosen.replace(Some(display));
                        share.set_sensitive(true);
                    }
                }
            ));
            tiles.insert(&tile, -1);
            empty.push((display, image));
        }
        more.append(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(420).child(&tiles).build());

        let asked = Rc::new(RefCell::new(Some(asked)));
        share.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            asked,
            move |_| {
                if let (Some(asked), Some(display)) = (asked.take(), chosen.take()) {
                    asked.share(display);
                }
                window.close();
            }
        ));
        // Closed without a choice, or because the page went: dropped, it is refused.
        window.connect_close_request(move |_| {
            drop(asked.take());
            glib::Propagation::Proceed
        });
        tab.show_request(self, window);
        glib::spawn_future_local(async move {
            for (display, image) in empty {
                if image.root().is_none() {
                    return; // The window has been closed.
                }
                if let Ok(Some((width, height, pixels))) = gio::spawn_blocking(move || picture(display)).await {
                    image.set_paintable(Some(&gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::B8g8r8x8, &glib::Bytes::from_owned(pixels), width as usize * 4)));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_tests::{ask_page, button, go, html, passed, pause, serve, start, until, until_page_says};

    const GREEN: &str = "window { background: #20c040; }";

    /// The whole way with this computer's own screen, and with a window that lies under the browser's: the question, the
    /// choice, and in the page what was chosen and nothing else. Where Windows has nothing to give, as on some of GitHub's
    /// machines, only up to there.
    #[test]
    #[ignore]
    fn a_page_records_what_was_chosen() {
        const PAGE: &str = "<!doctype html><title>Screen</title><video id=film muted autoplay></video><script>
            var said = '';
            const look = () => navigator.mediaDevices.getDisplayMedia({ video: true }).then(async (stream) => {
                window.stream = stream;
                const track = stream.getVideoTracks()[0];
                track.onended = () => said = 'ended';
                said = 'shared ' + track.label + ' ' + stream.getTracks().length;
                film.srcObject = stream;
                await new Promise((done) => film.onplaying = done);
                said = 'playing ' + (film.videoWidth > 100 && film.videoHeight > 50);
            }, (why) => said = why.name);
            // How much of it is the green of the window below, in percent, and what kind of thing the page is told it is.
            const seen = () => {
                const small = Object.assign(document.createElement('canvas'), { width: 40, height: 40 }).getContext('2d');
                small.drawImage(film, 0, 0, 40, 40);
                const points = small.getImageData(0, 0, 40, 40).data;
                let green = 0;
                for (let i = 0; i < points.length; i += 4) green += Math.abs(points[i] - 32) < 25 && Math.abs(points[i + 1] - 192) < 25 && Math.abs(points[i + 2] - 64) < 25;
                return Math.round(green / 16) + ' ' + stream.getVideoTracks()[0].getSettings().displaySurface;
            };
            </script>";
        let (_data, app, browser) = start();
        let site = serve(|_| html(PAGE));
        glib::MainContext::default().block_on(async {
            go(&browser, &site, "Screen").await;
            let only = gtk::Window::builder().title("Only this window").default_width(500).default_height(400).child(&gtk::Label::new(None)).build();
            let look = gtk::CssProvider::new();
            look.load_from_string(GREEN);
            #[allow(deprecated)] // For this one window.
            only.style_context().add_provider(&look, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
            only.present();
            pause(500).await;
            browser.window().present();
            assert_eq!(ask_page(&browser, "return typeof navigator.mediaDevices.getDisplayMedia").await, "function");
            let open = || gtk::Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<adw::Window>().ok()).find(|window| window.is_visible() && button(window, "Share").is_some());
            let ask = async || {
                browser.current().unwrap().view().unwrap().run_as_clicked("look()");
                until("the question which screen", || open().is_some()).await;
                open().unwrap()
            };
            let window = ask().await;
            assert!(!button(&window, "Share").unwrap().is_sensitive(), "nothing is chosen for the user");
            button(&window, "Don't Share").unwrap().emit_clicked();
            until_page_says(&browser, "return said", "NotAllowedError").await;

            let all = places();
            println!("to choose from: {:?}", all.iter().map(|place| &place.name).collect::<Vec<_>>());
            assert!(!all[0].display.window, "a screen first");
            assert_eq!(all.iter().any(|place| place.name == "Only this window"), windows_can_be_captured());
            for name in ["Whole screen", "Only this window"] {
                ask_page(&browser, "said = 'asking'; return ''").await;
                let window = ask().await;
                let mut tiles = Vec::new();
                r3dbrowser_widgets::prefs::walk(window.upcast_ref(), &mut |widget| {
                    tiles.extend(widget.downcast_ref::<gtk::ToggleButton>().cloned());
                    true
                });
                let Some(tile) = tiles.iter().find(|tile| tile.tooltip_text().is_some_and(|text| text == name)) else {
                    println!("SKIPPED: this Windows cannot give {name}");
                    window.close();
                    continue;
                };
                tile.set_active(true);
                pause(1500).await; // Long enough for the pictures.
                button(&window, "Share").unwrap().emit_clicked();
                for _ in 0..100 {
                    if ask_page(&browser, "return said").await != "asking" {
                        break;
                    }
                    pause(100).await;
                }
                pause(4000).await;
                let said = ask_page(&browser, "return said").await;
                println!("{name}, the page says: {said}");
                if said != "playing true" {
                    assert!(said.starts_with("shared ") || said == "ended", "{said}");
                    println!("SKIPPED: Windows gives no pictures of {name} here");
                    continue;
                }
                let seen = ask_page(&browser, "return seen()").await;
                println!("green in percent, and what it is: {seen}");
                let (green, kind) = seen.split_once(' ').unwrap();
                let green: u32 = green.parse().unwrap();
                if name == "Whole screen" {
                    assert!(green < 60 && kind == "monitor", "{seen}");
                } else {
                    assert!(green > 60 && kind == "window", "the page sees something that was not chosen: {seen}");
                }
                ask_page(&browser, "stream.getTracks().forEach((track) => track.stop()); return ''").await;
            }
            app.quit();
        });
        passed("a_page_records_what_was_chosen");
    }
}
