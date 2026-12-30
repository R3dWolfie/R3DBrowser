//! Sites installed as apps. An app is a shortcut in the Start menu, with an icon and a name of its
//! own to the taskbar, and a few lines about it in `apps` of the profile; an app whose shortcut is
//! gone is not installed. It runs in a browser window with one tab and next to no toolbar, so it
//! has the browser's cookies, logins, ad blocker, extensions and zoom.
use crate::browser::Browser;
use crate::shared::Shared;
use crate::tab::Tab;
use crate::webkit::Going;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use r3dbrowser_core::apps::{self, Installed, Picture};
use r3dbrowser_widgets::apps::{launcher_icon, pixels};
use serde_json::{Value, json};
use std::cell::Cell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows_sys::Win32::UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTSIZE, LR_LOADFROMFILE, LoadImageW, SendMessageW, WM_SETICON};
use windows_sys::core::GUID;

/// How an app to open is passed on among the addresses: by `--app <id>` on the command line.
pub const SCHEME: &str = "r3dbrowser-app:";
/// The commands an app's window has. It has no tabs, address bar or bookmarks to act on.
const ACTIONS: &[&str] = &[
    "back", "forward", "reload", "reload-all", "reload-or-stop", "find", "print", "save-pdf", "save-page", "screenshot", "zoom-in", "zoom-out", "zoom-reset", "fullscreen", "inspect",
    "close-tab", "close-window",
];
/// A manifest is a few lines of text; an icon is a picture of at most 1024 pixels a side.
const MAX_MANIFEST: usize = 1 << 20;
const MAX_ICON: usize = 8 << 20;
/// How many icons are tried before the page's own small one has to do.
const ICONS_TRIED: usize = 4;
/// The pictures of an icon file besides the large one.
const SMALL_SIZES: [u32; 3] = [48, 32, 16];

thread_local! {
    /// The browser was started for an app: its own windows are there, and not shown yet.
    static UNSHOWN: Cell<bool> = const { Cell::new(false) };
}

// ---- What an app consists of ----

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Where the Start menu of this user has its shortcuts.
pub fn start_menu() -> Option<PathBuf> {
    let roaming = std::env::var_os("APPDATA").map(PathBuf::from)?;
    Some(roaming.join("Microsoft").join("Windows").join("Start Menu").join("Programs"))
}

fn about(data: &Path, id: &str) -> PathBuf {
    data.join("apps").join(format!("{id}.json"))
}

fn icon_file(data: &Path, id: &str) -> PathBuf {
    data.join("apps").join(format!("{id}.ico"))
}

/// A name as a file can have it.
fn file_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c)).take(60).collect();
    let kept = kept.trim_matches([' ', '.']).to_string();
    if kept.is_empty() { "App".into() } else { kept }
}

fn read(file: &Path) -> Option<(Installed, PathBuf)> {
    let id = file.file_name()?.to_str()?.strip_suffix(".json").filter(|id| apps::valid_id(id))?.to_string();
    let kept: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let text = |key: &str| kept[key].as_str().filter(|text| !text.is_empty()).map(String::from);
    let url = text("url").filter(|url| apps::site(url).is_some())?;
    let shortcut = PathBuf::from(text("shortcut")?);
    let icon = Some(file.with_extension("ico")).filter(|icon| icon.exists());
    Some((Installed { id, name: text("name")?, url, icon }, shortcut))
}

/// The app with this id, if its shortcut is still there.
pub fn find(data: &Path, id: &str) -> Option<Installed> {
    let (app, shortcut) = read(&about(data, id)).filter(|_| apps::valid_id(id))?;
    shortcut.exists().then_some(app)
}

/// Every installed app, by name. A shortcut deleted by hand is an app uninstalled: what the
/// profile still had of it goes then.
pub fn list(data: &Path) -> Vec<Installed> {
    let files = std::fs::read_dir(data.join("apps")).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut found = Vec::new();
    for (app, shortcut) in files.filter_map(|file| read(&file)) {
        if shortcut.exists() {
            found.push(app);
        } else {
            let _ = uninstall(data, &app.id);
        }
    }
    found.sort_by_key(|app| (app.name.to_lowercase(), app.id.clone()));
    found
}

/// An app's icon as a file of Windows, from a square picture of 256 pixels.
fn icon_of(png: &[u8]) -> Option<Vec<u8>> {
    let texture = gdk::Texture::from_bytes(&glib::Bytes::from(png)).ok()?;
    let small: Vec<(u32, Vec<u8>)> = SMALL_SIZES.iter().filter_map(|side| Some((*side, pixels(&texture, *side)?))).collect();
    let small: Vec<Picture> = small.iter().map(|(side, pixels)| Picture { side: *side, pixels }).collect();
    apps::ico(png, &small)
}

/// Writes what the profile keeps of an app, and its shortcut into `menu`. `png` is a square
/// picture of 256 pixels. Installing the same page again replaces it.
pub fn install(data: &Path, menu: &Path, exe: &Path, name: &str, url: &str, png: Option<&[u8]>) -> Result<Installed, String> {
    let name = apps::tidy_name(name).ok_or("the app needs a name")?;
    let url = url::Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https")).ok_or("only web pages can be installed")?.to_string();
    let id = apps::id_of(&url);
    let _ = uninstall(data, &id);
    std::fs::create_dir_all(data.join("apps")).and_then(|()| std::fs::create_dir_all(menu)).map_err(|why| format!("could not make its folder: {why}"))?;
    let mut app = Installed { id, name, url, icon: None };
    if let Some(icon) = png.and_then(icon_of) {
        let file = icon_file(data, &app.id);
        std::fs::write(&file, icon).map_err(|why| format!("could not write the icon: {why}"))?;
        app.icon = Some(file);
    }
    // Two apps may have one name; their shortcuts cannot.
    let plain = menu.join(format!("{}.lnk", file_name(&app.name)));
    let shortcut = if plain.exists() { menu.join(format!("{} {}.lnk", file_name(&app.name), &app.id[app.id.len() - 4..])) } else { plain };
    write_shortcut(&shortcut, exe, &format!("--app {}", app.id), app.icon.as_deref().unwrap_or(exe), &app.id, &app.name)?;
    let kept = json!({ "name": app.name, "url": app.url, "shortcut": shortcut.to_string_lossy() });
    std::fs::write(about(data, &app.id), kept.to_string()).map_err(|why| format!("could not write the app: {why}"))?;
    Ok(app)
}

/// Takes an app's shortcut and icon away again.
pub fn uninstall(data: &Path, id: &str) -> Result<(), String> {
    if !apps::valid_id(id) {
        return Err("that is not an app".into());
    }
    let gone = |file: &Path| match std::fs::remove_file(file) {
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => Err(format!("could not remove {}: {why}", file.display())),
        _ => Ok(()),
    };
    if let Some((_, shortcut)) = read(&about(data, id)) {
        gone(&shortcut)?;
    }
    gone(&icon_file(data, id))?;
    gone(&about(data, id))
}

// ---- Windows' own interfaces, which have no names in the crate this program calls Windows with ----

/// An object of Windows: a pointer to the table of its functions. The first three are the same
/// for all of them, and the third gives it back.
type Object = *mut *const *const c_void;

const SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
const I_SHELL_LINK: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
const I_PERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);
const I_PROPERTY_STORE: GUID = GUID::from_u128(0x886d8eeb_8cf2_4446_8d02_cdba1dbdcf99);
/// The properties that say which app a shortcut or a window belongs to, and how the taskbar
/// starts and shows it: one group, told apart by a number.
const APP_USER_MODEL: GUID = GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3);
const RELAUNCH_COMMAND: u32 = 2;
const RELAUNCH_ICON: u32 = 3;
const RELAUNCH_NAME: u32 = 4;
const ID: u32 = 5;

#[repr(C)]
struct PropertyKey {
    group: GUID,
    number: u32,
}

/// A value of a property that is a text: `VT_LPWSTR`, as `PROPVARIANT` lays it out.
#[repr(C)]
struct TextValue {
    kind: u16,
    reserved: [u16; 3],
    text: *const u16,
    unused: usize,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetPropertyStoreForWindow(window: HWND, interface: *const GUID, store: *mut Object) -> i32;
}

/// The function at `place` in the table of `object`.
///
/// SAFETY: for the caller, who knows the interface: `F` is the type that function has there.
unsafe fn function<F: Copy>(object: Object, place: usize) -> F {
    unsafe { std::mem::transmute_copy(&*(*object).add(place)) }
}

/// One of Windows' objects, given back when it is dropped.
struct Held(Object);

impl Held {
    /// The same object, asked for another of its interfaces.
    fn as_other(&self, interface: &GUID) -> Result<Held, String> {
        let mut other: Object = null_mut();
        // SAFETY: the first function of every such object has this type.
        let done = unsafe { function::<unsafe extern "system" fn(Object, *const GUID, *mut Object) -> i32>(self.0, 0)(self.0, interface, &mut other) };
        if done < 0 || other.is_null() { Err(format!("Windows refused (0x{done:08x})")) } else { Ok(Held(other)) }
    }

    /// Calls a function that takes one text.
    fn set_text(&self, place: usize, text: &str) -> Result<(), String> {
        let text = wide(text);
        // SAFETY: the caller names a function of this type; the text ends in a zero and outlives the call.
        let done = unsafe { function::<unsafe extern "system" fn(Object, *const u16) -> i32>(self.0, place)(self.0, text.as_ptr()) };
        if done < 0 { Err(format!("Windows refused (0x{done:08x})")) } else { Ok(()) }
    }

    /// Sets a text property of a property store.
    fn set_property(&self, number: u32, text: &str) -> Result<(), String> {
        const SET_VALUE: usize = 6;
        const VT_LPWSTR: u16 = 31;
        let (key, text) = (PropertyKey { group: APP_USER_MODEL, number }, wide(text));
        let value = TextValue { kind: VT_LPWSTR, reserved: [0; 3], text: text.as_ptr(), unused: 0 };
        // SAFETY: `IPropertyStore::SetValue`, which copies what it is given.
        let done = unsafe { function::<unsafe extern "system" fn(Object, *const PropertyKey, *const TextValue) -> i32>(self.0, SET_VALUE)(self.0, &key, &value) };
        if done < 0 { Err(format!("Windows refused (0x{done:08x})")) } else { Ok(()) }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: `Release`, the third function of every such object.
        unsafe { function::<unsafe extern "system" fn(Object) -> u32>(self.0, 2)(self.0) };
    }
}

/// Writes a shortcut that starts `exe` with `arguments`, and belongs to the app `id`: Windows
/// puts the app's window on the taskbar under it. On the main thread, as GTK has set it up.
fn write_shortcut(file: &Path, exe: &Path, arguments: &str, icon: &Path, id: &str, name: &str) -> Result<(), String> {
    // The places of `IShellLinkW`'s and `IPersistFile`'s functions, as Windows' headers list them.
    const SET_DESCRIPTION: usize = 7;
    const SET_ARGUMENTS: usize = 11;
    const SET_ICON_LOCATION: usize = 17;
    const SET_PATH: usize = 20;
    const COMMIT: usize = 7;
    const SAVE: usize = 6;
    let mut link: Object = null_mut();
    // SAFETY: plain calls; a thread that has these set up already says so, which is no failure.
    let made = unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        CoCreateInstance(&SHELL_LINK, null_mut(), CLSCTX_INPROC_SERVER, &I_SHELL_LINK, (&raw mut link).cast())
    };
    if made < 0 || link.is_null() {
        return Err(format!("Windows makes no shortcuts (0x{made:08x})"));
    }
    let link = Held(link);
    link.set_text(SET_PATH, &exe.to_string_lossy())?;
    link.set_text(SET_ARGUMENTS, arguments)?;
    link.set_text(SET_DESCRIPTION, name)?;
    let icon = wide(&icon.to_string_lossy());
    // SAFETY: `IShellLinkW::SetIconLocation`, with the first icon of the file.
    let done = unsafe { function::<unsafe extern "system" fn(Object, *const u16, i32) -> i32>(link.0, SET_ICON_LOCATION)(link.0, icon.as_ptr(), 0) };
    if done < 0 {
        return Err(format!("Windows refused the icon (0x{done:08x})"));
    }
    let store = link.as_other(&I_PROPERTY_STORE)?;
    store.set_property(ID, id)?;
    // SAFETY: `IPropertyStore::Commit`.
    unsafe { function::<unsafe extern "system" fn(Object) -> i32>(store.0, COMMIT)(store.0) };
    let saved = link.as_other(&I_PERSIST_FILE)?;
    let file = wide(&file.to_string_lossy());
    // SAFETY: `IPersistFile::Save`, which remembers the file as the shortcut's own.
    let done = unsafe { function::<unsafe extern "system" fn(Object, *const u16, i32) -> i32>(saved.0, SAVE)(saved.0, file.as_ptr(), 1) };
    if done < 0 { Err(format!("could not write the shortcut (0x{done:08x})")) } else { Ok(()) }
}

/// Tells Windows that a window belongs to an app's shortcut and not to the browser's, so that the
/// taskbar shows it by itself, under the app's icon and name, and starts the app from there.
fn name_window(window: HWND, app: &Installed) {
    let mut store: Object = null_mut();
    // SAFETY: a plain call for a window of this thread.
    let found = unsafe { SHGetPropertyStoreForWindow(window, &I_PROPERTY_STORE, &mut store) };
    if found < 0 || store.is_null() {
        return; // The window is then shown with the browser's, which is all that is lost.
    }
    let store = Held(store);
    let exe = std::env::current_exe().unwrap_or_default();
    let _ = store.set_property(RELAUNCH_COMMAND, &format!("\"{}\" --app {}", exe.display(), app.id));
    let _ = store.set_property(RELAUNCH_NAME, &app.name);
    if let Some(icon) = &app.icon {
        let _ = store.set_property(RELAUNCH_ICON, &icon.to_string_lossy());
        let file = wide(&icon.to_string_lossy());
        // SAFETY: plain calls. The window keeps the icons it is given.
        unsafe {
            let picture = LoadImageW(null_mut(), file.as_ptr(), IMAGE_ICON, 0, 0, LR_LOADFROMFILE | LR_DEFAULTSIZE);
            if !picture.is_null() {
                SendMessageW(window, WM_SETICON, ICON_BIG as usize, picture as isize);
                SendMessageW(window, WM_SETICON, ICON_SMALL as usize, picture as isize);
            }
        }
    }
    let _ = store.set_property(ID, &app.id);
}

// ---- The command line, and starting for an app ----

/// What the browser was started with, as addresses: `--app <id>` is one that names the app.
pub fn arguments(given: impl Iterator<Item = std::ffi::OsString>) -> Vec<String> {
    let (mut addresses, mut app) = (Vec::new(), false);
    for argument in given {
        if std::mem::take(&mut app) {
            addresses.push(format!("{SCHEME}{}", argument.to_string_lossy()));
        } else if argument == "--app" {
            app = true;
        } else {
            addresses.push(gio::File::for_commandline_arg(argument).uri().into());
        }
    }
    addresses
}

/// Whether these are apps to open and nothing else: the browser then starts with their windows alone.
pub fn starts_alone(data: &Path, addresses: &[String]) -> bool {
    let installed = |address: &String| address.strip_prefix(SCHEME).is_some_and(|id| find(data, id).is_some());
    let alone = !addresses.is_empty() && addresses.iter().all(installed);
    UNSHOWN.set(alone);
    alone
}

/// Whether the browser's own windows wait unseen behind an app's.
pub fn unshown() -> bool {
    UNSHOWN.get()
}

impl Shared {
    /// Opens the apps among what was asked for, and returns the addresses that are left, for the
    /// browser itself. `None` if apps were all there was to open.
    pub fn open_apps(self: &Rc<Self>, addresses: Vec<String>) -> Option<Vec<String>> {
        let (apps, others): (Vec<String>, Vec<String>) = addresses.into_iter().partition(|address| address.starts_with(SCHEME));
        let mut opened = 0;
        for id in apps.iter().filter_map(|address| address.strip_prefix(SCHEME)) {
            opened += usize::from(self.open_app(id).is_some());
        }
        if opened > 0 && others.is_empty() {
            return None;
        }
        // The browser itself is wanted: its windows show, if they have not so far. One that is
        // asked for an app that is no longer installed, as by a shortcut left behind, opens too.
        if UNSHOWN.replace(false) {
            let windows = self.windows.borrow().clone();
            windows.iter().filter(|window| window.normal()).for_each(Browser::present);
        }
        Some(others)
    }

    /// Shows the window of an installed app, opening it if it has none. Returns it, or nothing
    /// if no such app is installed.
    pub fn open_app(self: &Rc<Self>, id: &str) -> Option<Rc<Browser>> {
        let open = self.windows.borrow().iter().find(|window| window.app().is_some_and(|app| app.id == id)).cloned();
        let window = match open {
            Some(window) => window,
            None => {
                let installed = find(&self.data, id)?;
                let any = self.windows.borrow().last().cloned()?;
                let window = any.empty_window(false);
                window.dress_as_app(installed);
                window
            }
        };
        window.present();
        Some(window)
    }

    /// Closes the windows of an app that was uninstalled.
    fn close_app(&self, id: &str) {
        let windows = self.windows.borrow().clone();
        for window in windows.iter().filter(|window| window.app().is_some_and(|app| app.id == id)) {
            window.window().close();
        }
    }
}

// ---- The window of an app ----

/// An app about to be installed.
struct Offer {
    name: String,
    url: String,
    /// A square picture of 256 pixels, and the same to show.
    icon: Option<(Vec<u8>, gdk::Texture)>,
}

impl Browser {
    /// The app this window is of, if it is one's.
    pub fn app(&self) -> Option<Installed> {
        self.accounts.app.borrow().clone()
    }

    pub fn is_app(&self) -> bool {
        self.accounts.app.borrow().is_some()
    }

    /// A window of the browser itself: neither private nor an app. Only these are kept between starts.
    pub fn normal(&self) -> bool {
        !self.private && !self.is_app()
    }

    /// Whether a command is for this window. An app's has few.
    pub fn has_command(&self, name: &str) -> bool {
        !self.is_app() || ACTIONS.contains(&name)
    }

    /// Makes a window that has no tab yet the window of an app: its page, its name in place of
    /// the address, its own menu and few commands, and its name on the desktop.
    fn dress_as_app(self: &Rc<Self>, app: Installed) {
        let window = self.window();
        window.set_default_size(1100, 760);
        window.unmaximize(); // It is not the browser, whose last size is its own.
        window.set_title(Some(&app.name));
        // The bar with the tabs shows only while a page has opened another.
        if let Some(bar) = self.tab_bar().downcast_ref::<adw::TabBar>() {
            bar.set_autohide(true);
        }
        let under = crate::containers::all_under(window.upcast_ref());
        let title = adw::WindowTitle::new(&app.name, "");
        if let Some(header) = under.iter().find_map(|widget| widget.downcast_ref::<adw::HeaderBar>()) {
            header.set_title_widget(Some(&title));
        }
        self.extension_bar.set_visible(false);
        let menu = gio::Menu::new();
        menu.append(Some("Open in R3DBrowser"), Some("win.app-open-in-browser"));
        menu.append(Some("Copy Link"), Some("win.app-copy-link"));
        let last = gio::Menu::new();
        last.append(Some("Uninstall App…"), Some("win.app-uninstall"));
        menu.append_section(None, &last);
        if let Some(button) = under.iter().filter_map(|widget| widget.downcast_ref::<gtk::MenuButton>()).find(|button| button.is_primary()) {
            button.unset_create_popup_func();
            button.set_menu_model(Some(&menu));
        }
        // The commands that are a plain order, without anything chosen: those of a window with tabs go.
        for name in window.list_actions() {
            let plain = window.lookup_action(&name).is_some_and(|action| action.state().is_none() && action.parameter_type().is_none());
            if plain && !ACTIONS.contains(&name.as_str()) {
                window.remove_action(&name);
            }
        }
        type Command = (&'static str, fn(&Rc<Browser>));
        let commands: [Command; 3] = [
            ("app-open-in-browser", |this| {
                if let Some(tab) = this.current() {
                    this.open_in_browser(&tab.uri());
                }
            }),
            ("app-copy-link", |this| {
                if let Some(tab) = this.current() {
                    this.window().clipboard().set_text(&tab.uri());
                    this.notify("Link copied", None);
                }
            }),
            ("app-uninstall", |this| {
                if let Some(app) = this.app() {
                    confirm_uninstall(&this, this.window().upcast_ref(), &app, || {});
                }
            }),
        ];
        for (name, run) in commands {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(clone!(
                #[weak(rename_to = this)]
                self,
                move |_, _| run(&this)
            ));
            window.add_action(&action);
        }
        // The last window anyone can see: the browser's own, which never showed, end with it.
        window.connect_close_request(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                let shared: Rc<Shared> = Rc::clone(&this);
                let id = this.id;
                glib::idle_add_local_once(move || {
                    let seen = shared.windows.borrow().iter().any(|window| window.id != id && window.window().is_visible());
                    if UNSHOWN.get() && !seen {
                        shared.quit();
                    }
                });
                glib::Propagation::Proceed
            }
        ));
        // Minimised: its page is a tab in the background then, which sleeps by the same rules.
        if let Some(surface) = window.surface().and_downcast::<gdk::Toplevel>() {
            surface.connect_state_notify(clone!(
                #[weak(rename_to = this)]
                self,
                move |surface| this.app_hidden(surface.state().intersects(gdk::ToplevelState::MINIMIZED | gdk::ToplevelState::SUSPENDED))
            ));
        }
        name_window(self.hwnd(), &app);
        let url = app.url.clone();
        self.accounts.app.replace(Some(app));
        self.accounts.app_title.replace(Some(title));
        self.laid_out_as_app();
        self.open(&url, true);
    }

    /// Notes that the app's window went out of sight or came back. Out of sight, its page is a
    /// tab in the background, which sleeps by the same rules; back, it wakes.
    pub fn app_hidden(self: &Rc<Self>, hidden: bool) {
        if !self.is_app() || self.accounts.app_hidden.replace(hidden) == hidden {
            return;
        }
        let Some(tab) = self.current() else { return };
        if hidden {
            tab.last_used.set(std::time::Instant::now());
        } else {
            tab.wake();
        }
    }

    /// Whether this is an app whose window nobody can see.
    pub fn out_of_sight(&self) -> bool {
        self.accounts.app_hidden.get()
    }

    /// The first letter of a page's site on a colour of its own, as a picture: for the launcher of
    /// a site that has no icon. Drawn as the window draws, so the window has to be there.
    pub fn letter_icon(&self, uri: &str, size: f32) -> Option<gdk::Texture> {
        use gtk::{graphene, gsk};
        /// The colours of `label.letter` in style.css.
        const COLORS: [u32; 8] = [0xbc4945, 0xa46400, 0x478638, 0x008883, 0x007cb8, 0x6e64c8, 0x9f51a4, 0x596475];
        let name = r3dbrowser_core::history::site(uri);
        if name.is_empty() {
            return None;
        }
        let (first, hue) = r3dbrowser_widgets::icons::letter_of(name);
        let part = |shift: u32| (COLORS[hue] >> shift & 0xff) as f32 / 255.0;
        let snapshot = gtk::Snapshot::new();
        let all = graphene::Rect::new(0.0, 0.0, size, size);
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(all, size / 4.0));
        snapshot.append_color(&gdk::RGBA::new(part(16), part(8), part(0), 1.0), &all);
        let layout = self.window().create_pango_layout(Some(&first));
        let mut font = pango::FontDescription::from_string("Sora, sans-serif Bold");
        font.set_absolute_size(f64::from(size) * 0.6 * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        let ink = layout.pixel_extents().0;
        snapshot.translate(&graphene::Point::new((size - ink.width() as f32) / 2.0 - ink.x() as f32, (size - ink.height() as f32) / 2.0 - ink.y() as f32));
        snapshot.append_layout(&layout, &gdk::RGBA::WHITE);
        snapshot.pop();
        let node = snapshot.to_node()?;
        Some(self.window().renderer()?.render_texture(&node, Some(&all)))
    }

    /// The header of an app's window: the page's name, and its site once it is not the app's
    /// own, since there is no address bar to tell.
    pub fn show_app_title(&self, tab: &Tab) {
        let Some(app) = self.app() else { return };
        let (title, uri) = (tab.page().title(), tab.uri());
        let title = if title.is_empty() || title == "New Tab" { app.name.as_str() } else { title.as_str() };
        self.window().set_title(Some(title));
        if let Some(shown) = &*self.accounts.app_title.borrow() {
            let elsewhere = uri.starts_with("http") && !apps::same_site(&app.url, &uri);
            shown.set_title(title);
            shown.set_subtitle(if elsewhere { r3dbrowser_core::address::host(&uri) } else { String::new() }.as_str());
        }
    }

    /// Opens a page in a window of the browser itself, and shows that window.
    pub fn open_in_browser(self: &Rc<Self>, uri: &str) {
        let shared: Rc<Shared> = Rc::clone(self);
        if let Some(left) = shared.open_apps(vec![uri.to_string()]) {
            let browser = shared.front().unwrap_or_else(|| self.empty_window(false));
            left.iter().for_each(|uri| browser.open(uri, true));
            browser.present();
        }
    }

    /// In an app: whether this click on a link leads away from the app, in which case the page
    /// opens in the browser instead. The app keeps its own site, the site it is on now, as in
    /// the middle of signing in, everything a page does by itself, and what happens in a pop-up.
    pub fn leaves_app(self: &Rc<Self>, tab: &Tab, to: &Going) -> bool {
        let Some(app) = self.app() else { return false };
        let popup = tab.page().parent().is_some();
        if popup || !to.clicked || !to.whole_page || to.redirect || !to.uri.starts_with("http") {
            return false;
        }
        if apps::same_site(&app.url, to.uri) || apps::same_site(&tab.uri(), to.uri) {
            return false;
        }
        // Later: this opens a window while WebKit is still asking.
        let (this, uri) = (self.clone(), to.uri.to_string());
        glib::idle_add_local_once(move || this.open_in_browser(&uri));
        true
    }

    // ---- Installing ----

    /// Offers to install the page in front as an app.
    pub fn install_app(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        let uri = tab.uri();
        if self.private {
            return self.notify("A private window installs nothing", None);
        }
        let Some(view) = tab.view().filter(|_| (uri.starts_with("http://") || uri.starts_with("https://")) && !tab.failed()) else {
            return self.notify("Only a web page can be installed as an app", None);
        };
        let shown = tab.page().icon().and_downcast::<gdk::Texture>().or_else(|| self.icons.of(&uri));
        // What the tab shows, or a letter, as tabs do.
        let letter = self.letter_icon(&uri, 256.0);
        // What the page says about itself, read in a world of our own.
        view.call(&format!("return {}", apps::PAGE_INFO), &[], clone!(
            #[weak(rename_to = this)]
            self,
            move |said| {
                let page: Value = said.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
                glib::spawn_future_local(async move {
                    let offer = app_offer(uri, page, shown, letter).await;
                    this.offer_app(offer);
                });
            }
        ));
    }

    /// The window with the app's icon and name, and Install. A window of its own: nothing GTK
    /// draws can be seen on top of the page.
    fn offer_app(self: &Rc<Self>, offer: Offer) {
        let picture = gtk::Image::builder().pixel_size(96).halign(gtk::Align::Center).css_classes(["icon-dropshadow"]).build();
        match &offer.icon {
            Some((_, shown)) => picture.set_paintable(Some(shown)),
            None => picture.set_paintable(Some(&self.logo)),
        }
        let name = adw::EntryRow::builder().title("Name").text(&offer.name).activates_default(true).build();
        let group = adw::PreferencesGroup::new();
        group.add(&name);
        let site = gtk::Label::builder()
            .label(format!("Opens {} in a window of its own, from the Start menu.", r3dbrowser_core::history::shown(&offer.url).0))
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .css_classes(["dim-label"])
            .build();
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).margin_bottom(24).margin_start(24).margin_end(24).build();
        content.append(&picture);
        content.append(&group);
        content.append(&site);
        let install = gtk::Button::builder().label("Install").css_classes(["suggested-action"]).build();
        let cancel = gtk::Button::builder().label("Cancel").build();
        let header = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
        header.pack_start(&cancel);
        header.pack_end(&install);
        let toolbar = adw::ToolbarView::builder().content(&content).build();
        toolbar.add_top_bar(&header);
        let dialog = adw::Window::builder().transient_for(self.window()).modal(true).title("Install as App").default_width(420).resizable(false).content(&toolbar).build();
        dialog.set_default_widget(Some(&install));
        cancel.connect_clicked(clone!(
            #[weak]
            dialog,
            move |_| dialog.close()
        ));
        install.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            #[weak]
            name,
            move |_| {
                let Some(chosen) = apps::tidy_name(&name.text()) else { return name.add_css_class("error") };
                let exe = std::env::current_exe().unwrap_or_default();
                let png = offer.icon.as_ref().map(|(png, _)| &png[..]);
                let installed = this.start_menu().ok_or("Windows names no Start menu".to_string()).and_then(|menu| self::install(&this.data, &menu, &exe, &chosen, &offer.url, png));
                match installed {
                    Ok(app) => {
                        dialog.close();
                        this.notify(&format!("{} is in the Start menu", app.name), None);
                    }
                    Err(why) => this.notify(&format!("Could not install the app: {why}"), None),
                }
            }
        ));
        dialog.present();
        name.grab_focus();
    }

    /// Where shortcuts go. A test names a folder of its own, so that none reaches the real Start menu.
    fn start_menu(&self) -> Option<PathBuf> {
        if cfg!(test) { Some(self.data.join("start-menu")) } else { start_menu() }
    }
}

/// Name, first page and icon for a page: from the site's manifest if it has one, otherwise from
/// the page. `page` is what `PAGE_INFO` said, `shown` the icon of its tab, `letter` what stands in for one.
async fn app_offer(uri: String, page: Value, shown: Option<gdk::Texture>, letter: Option<gdk::Texture>) -> Offer {
    let links = |key: &str| -> Vec<(String, String)> {
        let pairs = page[key].as_array().into_iter().flatten();
        pairs.filter_map(|pair| Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string()))).collect()
    };
    // Asked for without the page's cookies: a manifest that only a signed-in visitor gets is rare,
    // and the page's title and icon serve then. The network is waited for away from this thread.
    let fetch = async |address: String, most: usize| gio::spawn_blocking(move || crate::net::get(&address, most).ok()).await.ok().flatten();
    let manifest_url = page["manifest"].as_str().filter(|url| url.starts_with("http")).unwrap_or_default().to_string();
    let manifest = match fetch(manifest_url.clone(), MAX_MANIFEST).await {
        Some(text) if !manifest_url.is_empty() => apps::parse_manifest(&String::from_utf8_lossy(&text), &manifest_url, &uri),
        _ => apps::Manifest::default(),
    };
    let square = |texture: &gdk::Texture| launcher_icon(texture, &[256], 256).map(|(png, _, shown)| (png, shown));
    let mut icon = None;
    for address in apps::icon_candidates(&manifest, &links("touch"), &links("icons")).into_iter().take(ICONS_TRIED) {
        let Some(bytes) = fetch(address, MAX_ICON).await else { continue };
        icon = gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok().and_then(|texture| square(&texture));
        if icon.is_some() {
            break;
        }
    }
    let icon = icon.or_else(|| square(&shown?)).or_else(|| square(&letter?));
    let text = |value: &Value| value.as_str().and_then(apps::tidy_name);
    let name = manifest.name.as_deref().and_then(apps::tidy_name).or_else(|| text(&page["name"])).or_else(|| text(&page["title"]));
    Offer { name: name.unwrap_or_else(|| r3dbrowser_core::address::host(&uri)), url: manifest.start_url.clone().unwrap_or(uri), icon }
}

/// Asks, then removes an app's shortcut and icon and closes its windows. `done` runs once it is
/// gone. The question is a window of its own, as it may be asked over a page.
fn confirm_uninstall(browser: &Rc<Browser>, parent: &gtk::Window, installed: &Installed, done: impl Fn() + 'static) {
    let about = format!("It goes from the Start menu. {} stays as it is in R3DBrowser, signed in if you are.", r3dbrowser_core::history::shown(&installed.url).0);
    let dialog = gtk::AlertDialog::builder().modal(true).message(format!("Uninstall {}?", installed.name)).detail(about).buttons(["Cancel", "Uninstall"]).cancel_button(0).default_button(0).build();
    let (browser, id, name) = (browser.clone(), installed.id.clone(), installed.name.clone());
    dialog.choose(Some(parent), gio::Cancellable::NONE, move |chosen| {
        if chosen != Ok(1) {
            return;
        }
        let say = |text: &str| {
            if !crate::settings_window::toast(text) {
                let shown = browser.front().unwrap_or_else(|| browser.clone());
                shown.notify(text, None);
            }
        };
        match uninstall(&browser.data, &id) {
            Ok(()) => {
                browser.close_app(&id);
                done();
                say(&format!("{name} is uninstalled"));
            }
            Err(why) => say(&format!("Could not uninstall the app: {why}")),
        }
    });
}

/// The settings window, for the part of it that lists the apps.
pub struct InSettings {
    browser: Rc<Browser>,
    /// Weak: the window holds the group that holds this.
    window: glib::WeakRef<adw::Window>,
}

impl r3dbrowser_widgets::apps::Host for InSettings {
    const LAUNCHER: &'static str = "the Start menu";

    fn installed(&self) -> impl FnOnce() -> Vec<Installed> + Send + 'static {
        let data = self.browser.data.clone();
        move || list(&data)
    }

    fn open_app(&self, id: &str) -> bool {
        let shared: Rc<Shared> = Rc::clone(&self.browser);
        shared.open_app(id).is_some()
    }

    fn confirm_uninstall(&self, app: &Installed, done: impl Fn() + 'static) {
        if let Some(window) = self.window.upgrade() {
            confirm_uninstall(&self.browser, window.upcast_ref(), app, done);
        }
    }

    fn toast(&self, text: &str) {
        crate::settings_window::toast(text);
    }
}

/// The Apps part of the settings window.
pub fn settings_group(browser: &Rc<Browser>, window: &adw::Window) -> adw::PreferencesGroup {
    let host = Rc::new(InSettings { browser: browser.clone(), window: window.downgrade() });
    let group = r3dbrowser_widgets::apps::group(&host);
    // The group itself holds it only weakly, for a settings window that is the host: here it would
    // be gone at once, and every button of the group with it.
    group.connect_destroy(move |_| {
        let _ = &host;
    });
    group
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts_tests::{passed, serve, start, title, until};
    use crate::containers::all_under;

    #[test]
    fn the_command_line_names_apps_and_addresses() {
        let given = ["https://a.test/", "--app", "com.r3dwolfie.r3dbrowser.app.w0123456789ab", "--app"].map(std::ffi::OsString::from);
        let addresses = arguments(given.into_iter());
        assert_eq!(addresses, ["https://a.test/", "r3dbrowser-app:com.r3dwolfie.r3dbrowser.app.w0123456789ab"]);
        assert_eq!(file_name(" Mail: Box? "), "Mail Box");
        assert_eq!(file_name("..."), "App");
        assert_eq!(file_name(&"x".repeat(200)).len(), 60);
    }

    /// Makes real shortcuts, in a folder of its own.
    #[test]
    fn an_app_is_a_shortcut_and_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (data, menu, exe) = (dir.path().join("profile"), dir.path().join("menu"), std::env::current_exe().unwrap());
        assert!(list(&data).is_empty());
        assert!(install(&data, &menu, &exe, " ", "https://mail.example.com/inbox", None).is_err());
        assert!(install(&data, &menu, &exe, "Mail", "file:///etc/passwd", None).is_err());
        let mail = install(&data, &menu, &exe, "Mail: Box", "https://mail.example.com/inbox", None).unwrap();
        assert!(apps::valid_id(&mail.id) && mail.icon.is_none() && menu.join("Mail Box.lnk").exists());
        // Another page under the same name gets a shortcut of its own; the same page replaces its own.
        let other = install(&data, &menu, &exe, "Mail: Box", "https://mail.example.com/other", None).unwrap();
        install(&data, &menu, &exe, "Post", "https://mail.example.com/inbox", None).unwrap();
        let names: Vec<String> = list(&data).into_iter().map(|app| app.name).collect();
        assert_eq!(names, ["Mail: Box", "Post"]);
        assert!(!menu.join("Mail Box.lnk").exists() && menu.join("Post.lnk").exists());
        assert_eq!(find(&data, &mail.id).map(|app| app.url), Some("https://mail.example.com/inbox".into()));
        // A shortcut deleted by hand is an app uninstalled.
        std::fs::remove_file(menu.join("Post.lnk")).unwrap();
        assert!(find(&data, &mail.id).is_none());
        assert_eq!(list(&data).len(), 1);
        assert!(!about(&data, &mail.id).exists(), "what the profile had of it is gone too");
        uninstall(&data, &other.id).unwrap();
        assert!(list(&data).is_empty() && std::fs::read_dir(&menu).unwrap().count() == 0);
        assert!(uninstall(&data, "../../x").is_err());
    }

    /// A page with a manifest, which names it, its first page and an icon.
    fn serve_shop() -> String {
        serve(|path, _| {
            let manifest = r#"{"name": "Wolf Shop", "start_url": "/start", "icons": [{"src": "/icon.png", "sizes": "512x512"}]}"#;
            match path {
                "/manifest.json" => (String::new(), manifest.to_string()),
                "/elsewhere" => (String::new(), "<title>Elsewhere</title>".to_string()),
                path => (String::new(), format!("<!doctype html><title>Shop {path}</title><link rel=manifest href=/manifest.json>")),
            }
        })
    }

    fn button(under: &impl IsA<gtk::Widget>, label: &str) -> Option<gtk::Button> {
        all_under(under.upcast_ref()).into_iter().filter_map(|widget| widget.downcast::<gtk::Button>().ok()).find(|button| button.label().as_deref() == Some(label))
    }

    fn window_called(name: &str) -> Option<gtk::Window> {
        gtk::Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<gtk::Window>().ok()).find(|window| window.title().as_deref() == Some(name) && window.is_visible())
    }

    /// usage: cargo test -- --ignored --nocapture a_site_is_installed_and_runs_in_a_window_of_its_own
    #[test]
    #[ignore]
    fn a_site_is_installed_and_runs_in_a_window_of_its_own() {
        let (data, _app, browser) = start();
        let site = serve_shop();
        glib::MainContext::default().block_on(async {
            let shared: Rc<Shared> = Rc::clone(&browser);
            browser.open(&format!("{site}/page"), true);
            until("the shop loads", || title(&browser) == "Shop /page").await;
            assert!(browser.normal() && browser.has_command("new-tab"));
            WidgetExt::activate_action(browser.window(), "win.install-app", None).unwrap();
            until("installing is offered, under the name of the manifest", || {
                window_called("Install as App").is_some_and(|offer| all_under(offer.upcast_ref()).iter().any(|widget| widget.downcast_ref::<adw::EntryRow>().is_some_and(|row| row.text() == "Wolf Shop")))
            })
            .await;
            assert!(list(data.path()).is_empty(), "nothing is installed before the answer");
            button(&window_called("Install as App").unwrap(), "Install").unwrap().emit_clicked();
            until("the app is installed", || list(data.path()).len() == 1).await;
            until("the offer goes", || window_called("Install as App").is_none()).await;
            let app = list(data.path()).remove(0);
            assert_eq!((app.name.as_str(), app.url.as_str()), ("Wolf Shop", format!("{site}/start").as_str()), "the first page is the manifest's");
            assert!(data.path().join("start-menu").join("Wolf Shop.lnk").exists(), "its shortcut is where the test asked for it");
            assert!(app.icon.as_ref().is_some_and(|icon| std::fs::read(icon).is_ok_and(|file| file.starts_with(&[0, 0, 1, 0]))), "a site without an icon gets a letter for one");

            // Its window: one page, the app's name, few commands.
            let window = shared.open_app(&app.id).expect("the app does not open");
            until("the app shows its first page", || title(&window) == "Shop /start").await;
            assert!(window.is_app() && !window.normal() && window.tabs.n_pages() == 1);
            assert!(window.window().lookup_action("new-tab").is_none() && window.window().lookup_action("reload").is_some());
            assert!(!window.has_command("new-tab") && window.has_command("zoom-in"));
            until("its window is named after the page", || window.window().title().as_deref() == Some("Shop /start")).await;
            assert!(window.tab_bar().downcast_ref::<adw::TabBar>().is_some_and(|bar| bar.is_autohide()));
            assert!(Rc::ptr_eq(&shared.open_app(&app.id).unwrap(), &window), "an app that is open gets a second window");
            assert!(shared.front().is_some_and(|front| Rc::ptr_eq(&front, &browser)), "links from outside go to an app");
            browser.save_tabs();
            assert!(browser.saved_tabs().iter().all(|window| window.tabs.iter().all(|tab| !tab.uri.ends_with("/start"))), "an app's page is kept as a tab of the browser");

            // The settings list it.
            crate::settings_window::open(&browser, "apps");
            let rows: Vec<String> = window_called("Settings").map(|settings| all_under(settings.upcast_ref()).iter().filter_map(|widget| Some(widget.downcast_ref::<adw::PreferencesRow>()?.title().to_string())).collect()).unwrap_or_default();
            println!("the settings have the rows {rows:?}");
            until("the settings list the app", || window_called("Settings").is_some_and(|settings| all_under(settings.upcast_ref()).iter().any(|widget| widget.downcast_ref::<adw::ActionRow>().is_some_and(|row| row.title() == "Wolf Shop")))).await;
            window_called("Settings").unwrap().close();

            // Uninstalled, its shortcut and its window go.
            uninstall(data.path(), &app.id).unwrap();
            shared.close_app(&app.id);
            until("its window closes", || shared.windows.borrow().len() == 1).await;
            assert!(list(data.path()).is_empty() && shared.open_app(&app.id).is_none());
            assert!(!data.path().join("start-menu").join("Wolf Shop.lnk").exists());
            assert!(browser.window().is_visible(), "the browser went with the app");
        });
        passed("a_site_is_installed_and_runs_in_a_window_of_its_own");
    }
}
