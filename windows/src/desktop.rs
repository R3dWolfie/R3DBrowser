//! What the browser has outside its own windows: notices of Windows, for tabs that another computer
//! sent, for extensions and for sites; and what plays in a tab, for the media keys and for the panel
//! Windows shows with the volume. On Linux GLib and WebKitGTK do both.
use crate::browser::Browser;
use crate::tab::Tab;
use gtk::glib;
use serde::Deserialize;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::{Rc, Weak};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::{TypedEventHandler, Uri};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::UI::Notifications::{ToastDismissalReason, ToastDismissedEventArgs, ToastNotification, ToastNotificationManager};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::core::{HSTRING, IInspectable};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};

// ---- Notices ----

/// What Windows knows the browser by where it shows notices. The installer removes the key.
const NAME: &str = "R3dWolfie.R3DBrowser";

/// A notice that is out, with what is done when the user clicks on it, or closes it.
struct Out {
    notice: ToastNotification,
    clicked: Rc<dyn Fn()>,
    closed: Rc<dyn Fn()>,
}

thread_local! {
    /// By their key.
    static OUT: RefCell<HashMap<String, Out>> = RefCell::default();
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Tells Windows how to head the notices: with our name and picture, which has to be a file.
fn introduce(data: &Path) {
    let key = wide(&format!("Software\\Classes\\AppUserModelId\\{NAME}"));
    let set = |name: &str, value: &str| {
        let (name, value) = (wide(name), wide(value));
        // SAFETY: texts that end in a zero, and the length in bytes with it.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) };
    };
    set("DisplayName", "R3DBrowser");
    let picture = data.join("logo.png");
    if picture.is_file() || std::fs::write(&picture, include_bytes!("../../data/logo.png")).is_ok() {
        set("IconUri", &picture.to_string_lossy());
    }
}

fn escaped(text: &str) -> String {
    let plain: String = text.chars().filter(|letter| !letter.is_control()).take(400).collect();
    glib::markup_escape_text(&plain).into()
}

/// Shows a notice of Windows. `clicked` runs when the user clicks on it. Another one with the same
/// `key` takes its place. `data` is the profile's folder. Returns whether Windows took it.
pub fn notify(data: &Path, key: &str, title: &str, text: &str, clicked: impl Fn() + 'static) -> bool {
    notify_until(data, key, title, text, clicked, || {})
}

/// The same, and `closed` runs when the user closes it.
pub fn notify_until(data: &Path, key: &str, title: &str, text: &str, clicked: impl Fn() + 'static, closed: impl Fn() + 'static) -> bool {
    let show = || -> windows::core::Result<ToastNotification> {
        thread_local!(static KNOWN: Cell<bool> = const { Cell::new(false) });
        if !KNOWN.replace(true) {
            introduce(data);
        }
        let content = XmlDocument::new()?;
        content.LoadXml(&HSTRING::from(format!(
            "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
            escaped(title),
            escaped(text)
        )))?;
        let notice = ToastNotification::CreateToastNotification(&content)?;
        // On a thread of Windows' own.
        let name = key.to_string();
        notice.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, _| {
            let name = name.clone();
            glib::idle_add_once(move || answered(&name, true));
            Ok(())
        }))?;
        let name = key.to_string();
        notice.Dismissed(&TypedEventHandler::<ToastNotification, ToastDismissedEventArgs>::new(move |_, gone| {
            // Not one that has only moved into Windows' list of notices, nor one that is taken back here.
            if gone.ok()?.Reason()? == ToastDismissalReason::UserCanceled {
                let name = name.clone();
                glib::idle_add_once(move || answered(&name, false));
            }
            Ok(())
        }))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(NAME))?.Show(&notice)?;
        Ok(notice)
    };
    match show() {
        Ok(notice) => {
            withdraw(key);
            OUT.with_borrow_mut(|out| out.insert(key.into(), Out { notice, clicked: Rc::new(clicked), closed: Rc::new(closed) }));
            true
        }
        Err(why) => {
            eprintln!("Windows shows no notice: {why}");
            false
        }
    }
}

/// The user has clicked on a notice, or closed it.
fn answered(key: &str, clicked: bool) {
    if let Some(out) = OUT.with_borrow_mut(|out| out.remove(key)) {
        if clicked { (out.clicked)() } else { (out.closed)() }
    }
}

/// Does what follows when Windows says so.
#[cfg(test)]
pub fn pretend(key: &str, clicked: bool) {
    answered(key, clicked);
}

/// Takes a notice away, if it is still there.
pub fn withdraw(key: &str) {
    let gone = OUT.with_borrow_mut(|out| out.remove(key));
    if let Some(out) = gone {
        let _ = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(NAME)).and_then(|notifier| notifier.Hide(&out.notice));
    }
}

// ---- What plays ----

/// What a page says of what it plays.
#[derive(Clone, Debug, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Media {
    playing: bool,
    film: bool,
    title: String,
    artist: String,
    album: String,
    picture: String,
    /// The buttons that the site has something of its own for.
    actions: Vec<String>,
}

struct Shown {
    controls: SystemMediaTransportControls,
    tab: Weak<Tab>,
    window: usize,
    /// What Windows was told last.
    told: Option<(Media, String)>,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

fn controls_of(window: usize) -> windows::core::Result<SystemMediaTransportControls> {
    let factory = windows::core::factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
    // SAFETY: a window of this program that is open.
    let controls: SystemMediaTransportControls = unsafe { factory.GetForWindow(HWND(std::ptr::without_provenance_mut(window)))? };
    controls.SetIsPlayEnabled(true)?;
    controls.SetIsPauseEnabled(true)?;
    // On a thread of Windows' own.
    controls.ButtonPressed(&TypedEventHandler::<SystemMediaTransportControls, SystemMediaTransportControlsButtonPressedEventArgs>::new(|_, pressed| {
        let button = pressed.ok()?.Button()?;
        glib::idle_add_once(move || press(button));
        Ok(())
    }))?;
    Ok(controls)
}

fn press(button: Button) {
    let action = match button {
        Button::Play => "play",
        Button::Pause => "pause",
        Button::Stop => "stop",
        Button::Next => "nexttrack",
        Button::Previous => "previoustrack",
        _ => return,
    };
    let tab = SHOWN.with_borrow(|shown| shown.as_ref().and_then(|shown| shown.tab.upgrade()));
    if let Some(view) = tab.and_then(|tab| tab.view()) {
        view.call("globalThis.r3dMedia?.(action); return ''", &[("action", action)], |_| {});
    }
}

/// Something about what a tab plays has changed: it began or ended, or its page said what it is.
pub fn plays(browser: &Browser, tab: &Rc<Tab>) {
    let sounds = tab.view().is_some_and(|view| view.plays_sound()) && !tab.is_muted();
    let front = SHOWN.with_borrow(|shown| shown.as_ref().is_some_and(|shown| shown.tab.ptr_eq(&Rc::downgrade(tab))));
    if !sounds && !front {
        return;
    }
    let window = browser.hwnd().addr();
    let mut media = tab.media.borrow().clone();
    media.playing |= sounds;
    // What a private window plays is nobody else's business.
    let title = if browser.private { "Private window".to_string() } else if media.title.is_empty() { tab.page().title().to_string() } else { media.title.clone() };
    let result = SHOWN.with_borrow_mut(|shown| -> windows::core::Result<()> {
        if shown.as_ref().is_none_or(|shown| shown.window != window) {
            if let Some(old) = shown.take() {
                let _ = old.controls.SetIsEnabled(false);
            }
            *shown = Some(Shown { controls: controls_of(window)?, tab: Weak::new(), window, told: None });
        }
        let Some(shown) = shown else { return Ok(()) };
        shown.tab = Rc::downgrade(tab);
        if shown.told.as_ref() == Some(&(media.clone(), title.clone())) {
            return Ok(());
        }
        let has = |action: &str| media.actions.iter().any(|one| one == action);
        shown.controls.SetIsEnabled(true)?;
        shown.controls.SetIsNextEnabled(has("nexttrack"))?;
        shown.controls.SetIsPreviousEnabled(has("previoustrack"))?;
        shown.controls.SetPlaybackStatus(if media.playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused })?;
        let display = shown.controls.DisplayUpdater()?;
        display.ClearAll()?;
        display.SetType(MediaPlaybackType::Music)?;
        let music = display.MusicProperties()?;
        music.SetTitle(&HSTRING::from(&title))?;
        if !browser.private {
            let artist = if media.artist.is_empty() { r3dbrowser_core::address::host(&tab.uri()) } else { media.artist.clone() };
            music.SetArtist(&HSTRING::from(artist))?;
            music.SetAlbumTitle(&HSTRING::from(&media.album))?;
            if media.picture.starts_with("https://") {
                let picture = Uri::CreateUri(&HSTRING::from(&media.picture)).and_then(|uri| RandomAccessStreamReference::CreateFromUri(&uri));
                if let Ok(picture) = picture {
                    display.SetThumbnail(&picture)?;
                }
            }
        }
        display.Update()?;
        shown.told = Some((media.clone(), title));
        Ok(())
    });
    if let Err(why) = result {
        eprintln!("Windows is not told what plays: {why}");
    }
}

/// The page of a tab has gone, and what it played with it.
pub fn plays_no_more(tab: &Tab) {
    tab.media.take();
    SHOWN.with_borrow_mut(|shown| {
        if let Some(shown) = shown.as_mut().filter(|shown| std::ptr::eq(shown.tab.as_ptr(), tab)) {
            let _ = shown.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
            let _ = shown.controls.SetIsEnabled(false);
            shown.tab = Weak::new();
            shown.told = None;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_page_says_is_read() {
        let media: Media = serde_json::from_str(r#"{"type":"media","playing":true,"film":false,"title":"Howl","artist":"The Pack","album":"Night","picture":"https://a.test/i.png","actions":["nexttrack"]}"#).unwrap();
        assert!(media.playing && media.title == "Howl" && media.actions == ["nexttrack"]);
        assert_eq!(serde_json::from_str::<Media>(r#"{"type":"media","playing":false}"#).unwrap(), Media::default());
    }

    #[test]
    fn notices_hold_no_markup() {
        assert_eq!(escaped("<b>Q&A</b>\n"), "&lt;b&gt;Q&amp;A&lt;/b&gt;");
    }
}
