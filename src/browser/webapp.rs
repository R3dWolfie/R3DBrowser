//! A site installed as an app: offering to install the page in front, and the window an app
//! runs in. That window is a browser window with one tab and next to no toolbar, so an app has
//! the browser's cookies, logins, ad blocker, extensions and zoom, and sleeps like a tab does.
use super::{Browser, Tab, WORLD};
use crate::app::App;
use crate::apps::{self, Installed};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::glib::translate::ToGlibPtr;
use gtk::{cairo, gdk, gio, glib, pango};
use serde_json::Value;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;
use webkit6::prelude::*;
use webkit6::{NavigationAction, NavigationType};

/// The commands an app's window has. It has no tabs, address bar or bookmarks to act on.
pub(super) const ACTIONS: &[&str] = &[
    "back", "forward", "reload", "reload-all", "find", "print", "save-page", "screenshot", "zoom-in", "zoom-out", "zoom-reset",
    "fullscreen", "inspect", "close-tab", "close-window",
];
/// A manifest is a few lines of text; an icon is a picture of at most 1024 pixels a side.
const MAX_MANIFEST: usize = 1 << 20;
const MAX_ICON: usize = 8 << 20;
/// How many icons are tried before the page's own small one has to do.
const ICONS_TRIED: usize = 4;
/// A site that does not answer in this many seconds is installed with what the page shows.
const PATIENCE: u32 = 8;
/// An icon smaller than this is too coarse to fill a launcher's square, and goes on a plate.
const SMALL_ICON: i32 = 64;

/// What an app's window knows beyond what every window does.
#[derive(Default)]
pub(super) struct State {
    /// Minimised, or otherwise out of sight: its page may sleep like a tab in the background.
    hidden: Cell<bool>,
}

/// What the page says about itself. Read in our own script world; every address is checked again.
const PAGE_INFO: &str = r#"(() => {
    const links = rel => [...document.querySelectorAll('link[rel][href]')]
        .filter(l => l.rel.toLowerCase().split(/\s+/).includes(rel) && /^https?:/.test(l.href))
        .map(l => [l.href, l.getAttribute('sizes') || '']);
    const name = document.querySelector('meta[name="application-name"]');
    return JSON.stringify({
        manifest: (links('manifest')[0] || [''])[0],
        touch: links('apple-touch-icon').concat(links('apple-touch-icon-precomposed')),
        icons: links('icon'),
        name: name ? name.content : '',
        title: document.title,
    });
})()"#;

/// An app about to be installed.
struct Offer {
    name: String,
    url: String,
    /// The launcher's PNG and its size, and the same picture to show.
    icon: Option<(Vec<u8>, u32)>,
    shown: Option<gdk::Texture>,
    categories: String,
}

/// A site's icon as a launcher shows it: a square PNG in a size every icon theme knows.
fn launcher_icon(icon: &gdk::Texture) -> Option<(Vec<u8>, u32, gdk::Texture)> {
    let (width, height) = (icon.width(), icon.height());
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return None;
    }
    let longest = width.max(height);
    let small = longest < SMALL_ICON;
    let size = if small { 128 } else { apps::ICON_SIZES.iter().copied().find(|s| *s as i32 <= longest)? as i32 };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    icon.download(&mut pixels, width as usize * 4);
    let source = cairo::ImageSurface::create_for_data(pixels, cairo::Format::ARgb32, width, height, width * 4).ok()?;
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).ok()?;
    {
        let context = cairo::Context::new(&surface).ok()?;
        let side = size as f64;
        if small {
            // A light plate with round corners, as `favicons::visible` puts behind dark icons.
            let (radius, turn) = (side * 0.22, std::f64::consts::FRAC_PI_2);
            for (i, (x, y)) in [(side, 0.0), (side, side), (0.0, side), (0.0, 0.0)].into_iter().enumerate() {
                let inward = |edge: f64| if edge == 0.0 { radius } else { edge - radius };
                context.arc(inward(x), inward(y), radius, turn * (i as f64 - 1.0), turn * i as f64);
            }
            context.set_source_rgb(0.96, 0.95, 0.95);
            context.fill().ok()?;
        }
        let scale = if small { side / 2.0 } else { side } / longest as f64;
        context.translate((side - width as f64 * scale) / 2.0, (side - height as f64 * scale) / 2.0);
        context.scale(scale, scale);
        context.set_source_surface(&source, 0.0, 0.0).ok()?;
        context.source().set_filter(cairo::Filter::Best);
        context.paint().ok()?;
    }
    let stride = surface.stride() as usize;
    let bytes = glib::Bytes::from(&*surface.data().ok()?);
    let texture: gdk::Texture = gdk::MemoryTexture::new(size, size, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, stride).upcast();
    Some((texture.save_to_png_bytes().to_vec(), size as u32, texture))
}

/// Tells the desktop that a window belongs to an app's launcher entry and not to the browser's,
/// so that the taskbar shows it by itself, under the app's icon and name. GTK names every window
/// of a program alike and has no setting for it, so this goes to the display's own interface;
/// where that is missing the window is shown with the browser's, which is all that is lost.
fn name_window(window: &adw::ApplicationWindow, id: &str) {
    use std::ffi::{CString, c_char, c_int, c_ulong, c_void};
    let Ok(name) = CString::new(id) else { return };
    let kind = |window: &adw::ApplicationWindow| window.surface().map(|s| s.type_().name().to_string()).unwrap_or_default();
    // X11 has the name in a property of the window, read when the window is first shown.
    window.connect_realize(clone!(
        #[strong]
        name,
        move |window| {
            let Some(surface) = window.surface().filter(|_| kind(window) == "GdkX11Toplevel") else { return };
            #[repr(C)]
            struct ClassHint {
                name: *mut c_char,
                class: *mut c_char,
            }
            type XDisplay = unsafe extern "C" fn(*mut gdk::ffi::GdkDisplay) -> *mut c_void;
            type Xid = unsafe extern "C" fn(*mut gdk::ffi::GdkSurface) -> c_ulong;
            type SetClassHint = unsafe extern "C" fn(*mut c_void, c_ulong, *mut ClassHint) -> c_int;
            let display = surface.display();
            // SAFETY: these are GTK's and Xlib's own functions, declared as in gdk/x11/gdkx.h and
            // Xutil.h, and looked up in the libraries this program already runs with. The surface
            // is an X11 one, as checked, and Xlib copies the two strings.
            unsafe {
                let loaded = libloading::os::unix::Library::this();
                let (Ok(x_display), Ok(xid), Ok(set)) = (
                    loaded.get::<XDisplay>(b"gdk_x11_display_get_xdisplay\0"),
                    loaded.get::<Xid>(b"gdk_x11_surface_get_xid\0"),
                    loaded.get::<SetClassHint>(b"XSetClassHint\0"),
                ) else {
                    return;
                };
                let mut hint = ClassHint { name: name.as_ptr() as *mut c_char, class: name.as_ptr() as *mut c_char };
                set(x_display(display.to_glib_none().0), xid(surface.to_glib_none().0), &mut hint);
            }
        }
    ));
    // Wayland has it on the window's role, which exists from when the window is shown on. This
    // runs right after, before the window's first picture, so the compositor never shows it
    // under the browser's name.
    window.connect_map(move |window| {
        let Some(surface) = window.surface().filter(|_| kind(window) == "GdkWaylandToplevel") else { return };
        type SetApplicationId = unsafe extern "C" fn(*mut gdk::ffi::GdkSurface, *const c_char);
        // SAFETY: GTK's own function, declared as in gdk/wayland/gdkwaylandtoplevel.h; the
        // surface is a Wayland toplevel, as checked.
        unsafe {
            let loaded = libloading::os::unix::Library::this();
            if let Ok(set) = loaded.get::<SetApplicationId>(b"gdk_wayland_toplevel_set_application_id\0") {
                set(surface.to_glib_none().0, name.as_ptr());
            }
        }
    });
}

impl Browser {
    pub(crate) fn is_app(&self) -> bool {
        self.web_app.is_some()
    }

    /// A window of the browser itself: neither private nor an app. Only these are in the session.
    pub(crate) fn normal(&self) -> bool {
        !self.private && !self.is_app()
    }

    /// The window of an installed app, with its page. The caller adds it to the app's windows.
    pub(crate) fn for_app(app: &Rc<App>, installed: Installed) -> Rc<Self> {
        let url = installed.url.clone();
        let this = Self::build(app, false, Some(installed));
        this.window.set_default_size(1100, 760);
        this.open(&url, true);
        this
    }

    /// What only the window of an app has: its name on the desktop, its menu, and going to sleep
    /// while it is out of sight.
    pub(super) fn connect_app(self: &Rc<Self>) {
        let Some(app) = &self.web_app else { return };
        name_window(&self.window, &app.id);

        let menu = gio::Menu::new();
        menu.append(Some("Open in R3DBrowser"), Some("win.app-open-in-browser"));
        menu.append(Some("Copy Link"), Some("win.app-copy-link"));
        let last = gio::Menu::new();
        last.append(Some("Uninstall App…"), Some("win.app-uninstall"));
        menu.append_section(None, &last);
        self.ui.menu.set_menu_model(Some(&menu));
        type Command = (&'static str, fn(&Rc<Browser>));
        let commands: [Command; 3] = [
            ("app-open-in-browser", |this| {
                if let Some(tab) = this.current() {
                    this.open_in_browser(&tab.uri());
                }
            }),
            ("app-copy-link", |this| {
                if let Some(tab) = this.current() {
                    this.window.clipboard().set_text(&tab.uri());
                    this.toast("Link copied");
                }
            }),
            ("app-uninstall", |this| {
                if let Some(app) = this.web_app.clone() {
                    confirm_uninstall(&this.app, &this.window, &app, || {});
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
            self.window.add_action(&action);
        }

        // Minimised, covered whole or on another desktop: the compositor says which only as
        // "not on screen", which is all that matters here.
        self.window.connect_realize(clone!(
            #[weak(rename_to = this)]
            self,
            move |window| {
                let Some(toplevel) = window.surface().and_downcast::<gdk::Toplevel>() else { return };
                toplevel.connect_state_notify(clone!(
                    #[weak]
                    this,
                    move |toplevel| {
                        let out_of_sight = gdk::ToplevelState::MINIMIZED | gdk::ToplevelState::SUSPENDED;
                        this.app_hidden(toplevel.state().intersects(out_of_sight));
                    }
                ));
            }
        ));
    }

    /// Notes that the app's window went out of sight or came back. Out of sight, its page is a
    /// tab in the background, which sleeps by the same rules; back, it wakes.
    pub(crate) fn app_hidden(self: &Rc<Self>, hidden: bool) {
        if !self.is_app() || self.app_state.hidden.replace(hidden) == hidden {
            return;
        }
        let Some(tab) = self.current() else { return };
        if hidden {
            tab.last_used.set(Instant::now());
        } else {
            self.wake(&tab);
            self.refresh();
        }
    }

    /// Whether this is an app whose window nobody can see.
    pub(super) fn out_of_sight(&self) -> bool {
        self.app_state.hidden.get()
    }

    /// The header of an app's window: the page's name, and its site once it is not the app's
    /// own, since there is no address bar to tell.
    pub(super) fn show_app_title(&self, app: &Installed, tab: &Tab, uri: &str) {
        let title = tab.page.title();
        let title = if title.is_empty() || title == "New Tab" { app.name.as_str() } else { title.as_str() };
        self.window.set_title(Some(title));
        if let Some(shown) = &self.ui.app_title {
            let elsewhere = uri.starts_with("http") && !apps::same_site(&app.url, uri);
            shown.set_title(title);
            shown.set_subtitle(&if elsewhere { super::host(uri) } else { String::new() });
        }
    }

    /// Opens a page in a window of the browser itself, and shows that window.
    pub(super) fn open_in_browser(self: &Rc<Self>, uri: &str) {
        let browser = self.app.front();
        browser.open(uri, true);
        browser.window.present();
    }

    /// In an app: whether this click on a link leads away from the app, in which case the page
    /// opens in the browser instead. The app keeps its own site, the site it is on now, as in
    /// the middle of signing in, everything a page does by itself, and what happens in a pop-up.
    pub(super) fn leaves_app(self: &Rc<Self>, tab: &Tab, action: &NavigationAction) -> bool {
        let Some(app) = &self.web_app else { return false };
        let popup = tab.page.parent().is_some();
        if popup || action.navigation_type() != NavigationType::LinkClicked || action.is_redirect() {
            return false;
        }
        let Some(uri) = action.request().and_then(|r| r.uri()).filter(|uri| uri.starts_with("http")) else { return false };
        if apps::same_site(&app.url, &uri) || apps::same_site(&tab.uri(), &uri) {
            return false;
        }
        self.open_in_browser(&uri);
        true
    }

    // ---- Installing ----

    /// Offers to install the page in front as an app.
    pub fn install_app(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        let uri = tab.uri();
        if self.private {
            return self.toast("A private window installs nothing");
        }
        if !(uri.starts_with("http://") || uri.starts_with("https://")) || tab.view().is_none() || tab.failed.borrow().is_some() {
            return self.toast("Only a web page can be installed as an app");
        }
        glib::spawn_future_local(clone!(
            #[strong(rename_to = this)]
            self,
            async move {
                let offer = this.app_offer(&tab).await;
                if let Some(offer) = offer {
                    this.offer_app(offer);
                }
            }
        ));
    }

    /// Name, first page and icon for the page of a tab: from the site's manifest if it has
    /// one, otherwise from the page.
    async fn app_offer(&self, tab: &Rc<Tab>) -> Option<Offer> {
        let view = tab.view()?;
        let uri = view.uri()?.to_string();
        let page = view.evaluate_javascript_future(PAGE_INFO, Some(WORLD), None).await.ok().map(|v| v.to_str());
        let page: Value = page.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let links = |key: &str| -> Vec<(String, String)> {
            let pairs = page[key].as_array().into_iter().flatten();
            pairs.filter_map(|pair| Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string()))).collect()
        };
        // As the page's own requests are made, but without its cookies: a manifest that only a
        // signed-in visitor gets is rare, and the page's title and icon serve then.
        let agent = self.app.web_settings.user_agent().unwrap_or_default();
        let session = soup::Session::builder().user_agent(agent.as_str()).timeout(PATIENCE).build();
        let manifest_url = page["manifest"].as_str().filter(|url| url.starts_with("http")).unwrap_or_default();
        let manifest = match crate::update::fetch(&session, manifest_url, MAX_MANIFEST).await {
            Ok(text) if !manifest_url.is_empty() => apps::parse_manifest(&String::from_utf8_lossy(&text), manifest_url, &uri),
            _ => apps::Manifest::default(),
        };
        let mut icon = None;
        for address in apps::icon_candidates(&manifest, &links("touch"), &links("icons")).iter().take(ICONS_TRIED) {
            let Ok(bytes) = crate::update::fetch(&session, address, MAX_ICON).await else { continue };
            // Reading a picture takes a moment, so not here.
            let read = gio::spawn_blocking(move || gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok().and_then(|t| launcher_icon(&t)));
            icon = read.await.ok().flatten();
            if icon.is_some() {
                break;
            }
        }
        // What the tab shows, or a letter, as tabs do.
        let icon = icon
            .or_else(|| launcher_icon(&view.favicon()?))
            .or_else(|| launcher_icon(&crate::favicons::letter_icon_of(&uri, 256)?));
        let text = |value: &Value| value.as_str().and_then(apps::tidy_name);
        let name = manifest.name.as_deref().and_then(apps::tidy_name).or_else(|| text(&page["name"])).or_else(|| text(&page["title"]));
        Some(Offer {
            name: name.unwrap_or_else(|| super::host(&uri)),
            url: manifest.start_url.clone().unwrap_or(uri),
            categories: apps::categories(&manifest.categories),
            shown: icon.as_ref().map(|(_, _, shown)| shown.clone()),
            icon: icon.map(|(png, size, _)| (png, size)),
        })
    }

    /// The dialog with the app's icon and name, and Install.
    fn offer_app(self: &Rc<Self>, offer: Offer) {
        let picture = gtk::Image::builder().pixel_size(96).halign(gtk::Align::Center).css_classes(["icon-dropshadow"]).build();
        picture.set_paintable(offer.shown.as_ref());
        let name = adw::EntryRow::builder().title("Name").text(&offer.name).activates_default(true).build();
        let group = adw::PreferencesGroup::new();
        group.add(&name);
        let site = gtk::Label::builder()
            .label(format!("Opens {} in a window of its own, from your app launcher.", crate::history::shown(&offer.url).0))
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
        let dialog = adw::Dialog::builder().title("Install as App").content_width(420).child(&toolbar).default_widget(&install).build();
        cancel.connect_clicked(clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        let offer = Rc::new(offer);
        install.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            #[weak]
            name,
            move |install| {
                let install = install.clone();
                let Some(chosen) = apps::tidy_name(&name.text()) else {
                    name.add_css_class("error");
                    return;
                };
                install.set_sensitive(false);
                let (home, exec) = (this.app.launcher_home(), apps::launcher(crate::update::exe().unwrap_or("R3DBrowser".as_ref())));
                let offer = offer.clone();
                let (url, icon, categories) = (offer.url.clone(), offer.icon.clone(), offer.categories.clone());
                glib::spawn_future_local(async move {
                    // Files are written and a tool of the desktop is run: not on this thread.
                    let written = gio::spawn_blocking(move || {
                        apps::install(&home, &exec, &chosen, &url, icon.as_ref().map(|(png, size)| (&png[..], *size)), &categories)
                    });
                    match written.await.unwrap_or_else(|_| Err("it stopped halfway".into())) {
                        Ok(app) => {
                            dialog.close();
                            this.toast(&format!("{} is in your app launcher", app.name));
                        }
                        Err(why) => {
                            install.set_sensitive(true);
                            this.toast(&format!("Could not install the app: {why}"));
                        }
                    }
                });
            }
        ));
        dialog.present(Some(&self.window));
        name.grab_focus();
    }
}

/// Asks, then removes an app's launcher entry and icon and closes its windows. `done` runs
/// once it is gone.
pub(crate) fn confirm_uninstall(app: &Rc<App>, parent: &impl IsA<gtk::Widget>, installed: &Installed, done: impl Fn() + 'static) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Uninstall {}?", installed.name))
        .body(format!(
            "It goes from your app launcher. {} stays as it is in R3DBrowser, signed in if you are.",
            crate::history::shown(&installed.url).0
        ))
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("uninstall", "Uninstall");
    dialog.set_response_appearance("uninstall", adw::ResponseAppearance::Destructive);
    let (app, id, name, done) = (app.clone(), installed.id.clone(), installed.name.clone(), Rc::new(done));
    dialog.connect_response(Some("uninstall"), move |_, _| {
        let (app, id, name, home, done) = (app.clone(), id.clone(), name.clone(), app.launcher_home(), done.clone());
        glib::spawn_future_local(async move {
            let removed = gio::spawn_blocking({
                let id = id.clone();
                move || apps::uninstall(&home, &id)
            });
            match removed.await.unwrap_or_else(|_| Err("it stopped halfway".into())) {
                Ok(()) => {
                    app.close_app(&id);
                    done();
                    app.toast(&format!("{name} is uninstalled"));
                }
                Err(why) => app.toast(&format!("Could not uninstall the app: {why}")),
            }
        });
    });
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Scheme;
    use crate::testing::{self, Input, button, js, pause, shot, until};
    use std::time::Duration;
    use webkit6::WebView;

    /// A square picture in one colour, as a PNG.
    fn png(side: i32, [r, g, b]: [u8; 3]) -> Vec<u8> {
        let pixels: Vec<u8> = (0..side * side).flat_map(|_| [r, g, b, 255]).collect();
        let bytes = glib::Bytes::from_owned(pixels);
        gdk::MemoryTexture::new(side, side, gdk::MemoryFormat::R8g8b8a8, &bytes, side as usize * 4).save_to_png_bytes().to_vec()
    }

    #[test]
    fn icons_are_made_square_in_a_size_launchers_know() {
        let texture = |side: i32| gdk::Texture::from_bytes(&glib::Bytes::from_owned(png(side, [200, 30, 30]))).unwrap();
        for (given, made) in [(1024, 512), (512, 512), (300, 256), (180, 128), (64, 64), (32, 128), (16, 128)] {
            let (bytes, size, shown) = launcher_icon(&texture(given)).unwrap();
            assert_eq!(size, made, "from {given}");
            let read = gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).unwrap();
            assert_eq!((read.width(), read.height(), shown.width()), (made as i32, made as i32, made as i32));
            assert!(apps::ICON_SIZES.contains(&size));
        }
        // A small icon sits on a plate, not stretched to the edges.
        let (_, _, small) = launcher_icon(&texture(16)).unwrap();
        let mut pixels = vec![0u8; 128 * 128 * 4];
        small.download(&mut pixels, 128 * 4);
        let at = |x: usize, y: usize| pixels[(y * 128 + x) * 4..][..4].to_vec();
        assert_eq!(at(64, 64), [30, 30, 200, 255], "the icon is in the middle");
        assert!(at(10, 64)[0] > 230 && at(10, 64)[3] == 255, "the plate shows around it");
        assert_eq!(at(0, 0)[3], 0, "the plate's corners are round");
    }

    /// A shop on 127.0.0.1 with a manifest, and links to "localhost", which is another site.
    fn shop(path: &str, message: &soup::ServerMessage) {
        let port = message.uri().map_or(0, |uri| uri.port());
        let other = format!("http://localhost:{port}");
        match path {
            "/manifest.json" => {
                let manifest = r#"{"name": "Shop App", "start_url": "/start", "categories": ["shopping", "games"],
                    "icons": [{"src": "/small.png", "sizes": "48x48"}, {"src": "/icon.png", "sizes": "300x300"}]}"#;
                message.set_response(Some("application/manifest+json"), soup::MemoryUse::Copy, manifest.as_bytes());
            }
            "/icon.png" => message.set_response(Some("image/png"), soup::MemoryUse::Copy, &png(300, [200, 30, 30])),
            "/small.png" => message.set_response(Some("image/png"), soup::MemoryUse::Copy, &png(48, [30, 30, 200])),
            // No links here: a click meant for the app that lands in the browser must do nothing.
            "/out" | "/blank" => testing::page(message, &format!("<!doctype html><title>{path}</title>")),
            _ => testing::page(
                message,
                &format!(
                    "<!doctype html><title>{path}</title><link rel=manifest href=/manifest.json>
                    <style>a, button {{ position: fixed; width: 50%; height: 50%; display: block }}</style>
                    <a href=/inside style='left:0;top:0'>inside</a>
                    <a href='{other}/out' style='left:50%;top:0'>out</a>
                    <a target=_blank href='{other}/blank' style='left:0;top:50%'>blank</a>
                    <button style='left:50%;top:50%' onclick=\"window.open('{other}/signin')\">sign in</button>"
                ),
            ),
        }
    }

    async fn at(view: &WebView, path: &str) {
        until(path, || !view.is_loading() && view.title().is_some_and(|t| t == path)).await;
        pause(300).await;
    }

    /// A click in one quarter of the page: 0 and 1 on top, 2 and 3 below.
    fn click(mouse: &Input, browser: &Browser, view: &WebView, quarter: u32) {
        let (x, y) = (view.width() as f32 * (0.25 + 0.5 * (quarter % 2) as f32), view.height() as f32 * (0.25 + 0.5 * (quarter / 2) as f32));
        let (dx, dy) = browser.window.surface_transform();
        let place = view.compute_point(&browser.window, &gtk::graphene::Point::new(x, y)).unwrap();
        mouse.move_to(place.x() + dx as f32, place.y() + dy as f32);
        mouse.send_button(1, true);
        mouse.send_button(1, false);
    }

    /// A picture in dark and in light.
    async fn shots(app: &Rc<App>, name: &str) {
        shot(&format!("{name}-dark")).await;
        app.change(|s| s.scheme = Scheme::Light);
        shot(&format!("{name}-light")).await;
        app.change(|s| s.scheme = Scheme::Dark);
    }

    fn rows(root: &impl IsA<gtk::Widget>) -> Vec<String> {
        let mut titles = vec![];
        let mut stack = vec![root.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = stack.pop() {
            if let Some(row) = widget.downcast_ref::<adw::ActionRow>().filter(|row| row.is_mapped()) {
                titles.push(row.title().to_string());
            }
            stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
        }
        titles
    }

    #[gtk::test]
    #[ignore]
    fn a_site_is_installed_and_runs_in_a_window_of_its_own() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = testing::serve(shop);
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let home = app.launcher_home();
            assert!(home.starts_with(data.path()), "tests must not write into the real launcher");

            // The dialog has the manifest's name and its large icon.
            browser.navigate(&format!("{base}/"));
            let view = browser.current_view().unwrap();
            at(&view, "/").await;
            js(&view, "document.cookie = 'who=me; path=/; max-age=3600'").await;
            browser.install_app();
            until("the dialog", || browser.window.visible_dialog().is_some()).await;
            let dialog = browser.window.visible_dialog().unwrap();
            let name = {
                let mut found = None;
                let mut stack = vec![dialog.clone().upcast::<gtk::Widget>()];
                while let Some(widget) = stack.pop() {
                    stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                    found = found.or(widget.downcast::<adw::EntryRow>().ok());
                }
                found.expect("a field for the name")
            };
            assert_eq!(name.text(), "Shop App");
            assert!(requests.borrow().iter().any(|p| p == "/icon.png") && !requests.borrow().iter().any(|p| p == "/small.png"));
            shots(&app, "app-install").await;
            name.set_text("");
            button(&dialog, "Install").unwrap().emit_clicked();
            pause(300).await;
            assert!(apps::list(&home).is_empty(), "an app needs a name");
            name.set_text("My Shop");
            button(&dialog, "Install").unwrap().emit_clicked();
            until("the app to be installed", || apps::list(&home).len() == 1).await;
            until("the dialog to close", || browser.window.visible_dialog().is_none()).await;
            let installed = apps::list(&home).remove(0);
            assert_eq!((installed.name.as_str(), installed.url.as_str()), ("My Shop", format!("{base}/start").as_str()));
            let entry = std::fs::read_to_string(home.join(format!("applications/{}.desktop", installed.id))).unwrap();
            assert!(entry.contains(&format!("Exec=R3DBrowser --app {}\n", installed.id)), "{entry}");
            assert!(entry.contains("Categories=Game;\n"), "{entry}");
            let icon = installed.icon.clone().unwrap();
            assert_eq!(icon, home.join(format!("icons/hicolor/256x256/apps/{}.png", installed.id)));
            assert_eq!(gdk::Texture::from_filename(&icon).unwrap().width(), 256);

            // The app's window: one page, a slim header, and only the commands that fit.
            let window = app.open_app(&installed.id).unwrap();
            assert!(window.is_app() && !window.normal() && app.windows.borrow().len() == 2);
            assert!(Rc::ptr_eq(&app.open_app(&installed.id).unwrap(), &window), "an app that is open is shown, not opened twice");
            assert!(app.open_app(&apps::id_of("https://nothing.test/")).is_none());
            let page = window.current_view().unwrap();
            at(&page, "/start").await;
            let header = window.ui.app_title.clone().unwrap();
            assert_eq!((header.title().as_str(), header.subtitle().as_str(), window.window.title().unwrap().as_str()), ("/start", "", "/start"));
            assert!(!window.ui.tab_bar.is_tabs_revealed() && window.ui.urlbar.entry.root().is_none() && window.ui.forward.root().is_none());
            for (action, there) in [("back", true), ("reload", true), ("zoom-in", true), ("find", true), ("new-tab", false), ("install-app", false), ("bookmark", false), ("app-uninstall", true)] {
                assert_eq!(window.window.lookup_action(action).is_some(), there, "{action}");
            }
            assert!(browser.window.lookup_action("app-uninstall").is_none());
            assert_eq!(window.workspace(), crate::workspaces::NONE, "an app has no workspaces");
            assert!(window.window.lookup_action("new-workspace").is_none() && window.window.lookup_action("tab-overview").is_none());
            assert!(Rc::ptr_eq(&app.front(), &browser), "links from other programs never open in an app");
            // The desktop is told which launcher entry the window belongs to.
            let class = std::process::Command::new("xprop").args(["-name", "/start", "WM_CLASS"]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&class.stdout).trim(), format!("WM_CLASS(STRING) = \"{0}\", \"{0}\"", installed.id));
            shots(&app, "app-window").await;

            // Nothing to install on a blank tab, and nothing is installed from a private window.
            browser.open("", true);
            browser.install_app();
            pause(300).await;
            assert!(browser.window.visible_dialog().is_none());
            browser.close_tab();
            let private = app.open_window(true);
            private.window.present();
            private.open(&format!("{base}/"), true);
            at(&private.current_view().unwrap(), "/").await;
            private.install_app();
            pause(500).await;
            assert!(private.window.visible_dialog().is_none() && apps::list(&home).len() == 1);
            private.window.close();
            until("the private window to close", || app.windows.borrow().len() == 2).await;

            // Signed in wherever the browser is, with the browser's ad blocker.
            assert_eq!(js(&page, "document.cookie").await, "who=me");
            assert!(window.tabs.borrow()[0].blocking.get().is_some_and(|on| on), "ads are blocked in an app as in a tab");

            // Pages of the site stay; Back works; links to other sites open in the browser.
            let mouse = Input::new();
            window.window.present();
            pause(500).await;
            click(&mouse, &window, &page, 0);
            at(&page, "/inside").await;
            gio::prelude::ActionGroupExt::activate_action(&window.window, "back", None);
            at(&page, "/start").await;
            assert_eq!(browser.pages().len(), 1);
            click(&mouse, &window, &page, 1);
            until("the link to open in the browser", || browser.pages().len() == 2).await;
            assert_eq!(browser.current().unwrap().uri(), format!("{other}/out"));
            // The browser's window came to the front with the link, over the app's.
            window.window.present();
            pause(500).await;
            click(&mouse, &window, &page, 2);
            until("the link for a new window to open in the browser", || browser.pages().len() == 3).await;
            assert_eq!(browser.current().unwrap().uri(), format!("{other}/blank"));
            pause(300).await;
            assert_eq!((page.uri().unwrap().as_str(), window.pages().len()), (format!("{base}/start").as_str(), 1), "the app stays where it is");

            // A pop-up, as for signing in, stays with the app, goes where it likes, and closes.
            window.window.present();
            pause(500).await;
            click(&mouse, &window, &page, 3);
            until("the pop-up", || window.pages().len() == 2).await;
            let popup = window.current_view().unwrap();
            at(&popup, "/signin").await;
            assert!(window.ui.tab_bar.is_tabs_revealed(), "a pop-up can be seen and closed");
            assert_eq!(window.ui.app_title.as_ref().unwrap().subtitle(), "localhost", "the header says when a page is not the app's");
            click(&mouse, &window, &popup, 1);
            at(&popup, "/out").await;
            assert_eq!((browser.pages().len(), window.pages().len()), (3, 2));
            js(&popup, "window.close()").await;
            until("the pop-up to close", || window.pages().len() == 1).await;
            drop(popup);

            // A mouse gesture works here as in a tab.
            click(&mouse, &window, &page, 0);
            at(&page, "/inside").await;
            let (dx, dy) = window.window.surface_transform();
            let from = page.compute_point(&window.window, &gtk::graphene::Point::new(600.0, 300.0)).unwrap();
            mouse.move_to(from.x() + dx as f32, from.y() + dy as f32);
            pause(200).await;
            mouse.send_button(3, true);
            pause(400).await;
            for step in 1..=12 {
                mouse.move_to(from.x() + dx as f32 - step as f32 * 12.0, from.y() + dy as f32);
                pause(15).await;
            }
            mouse.send_button(3, false);
            at(&page, "/start").await;

            // Out of sight for long, the app sleeps like a tab in the background, and wakes when shown.
            window.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert_eq!(window.loaded_tabs(), 1, "an app on screen never sleeps");
            let weak = page.downgrade();
            drop(page);
            window.app_hidden(true);
            window.sleep_idle_tabs(Duration::from_secs(60), Duration::from_secs(60));
            assert_eq!(window.loaded_tabs(), 1, "idle time counts from when the window went out of sight");
            window.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert_eq!(window.loaded_tabs(), 0);
            until("the page to be freed", || weak.upgrade().is_none()).await;
            window.app_hidden(false);
            let page = window.current_view().expect("an app that is shown again wakes");
            at(&page, "/start").await;

            // An app is opened from its launcher, not with the tabs of last time.
            app.save_session();
            let saved: Value = serde_json::from_slice(&std::fs::read(data.path().join("session.json")).unwrap()).unwrap();
            assert_eq!(saved["windows"].as_array().unwrap().len(), 1);
            assert!(!saved.to_string().contains("/start"), "{saved}");

            // The settings list it, with its icon and site.
            let prefs = crate::preferences::open(&browser, "apps");
            until("the app in the settings", || rows(&prefs.window).contains(&"My Shop".to_string())).await;
            shots(&app, "apps-settings").await;
            // An entry deleted by hand is gone from the list the next time it is looked at.
            let entry = home.join(format!("applications/{}.desktop", installed.id));
            let kept = std::fs::read(&entry).unwrap();
            std::fs::remove_file(&entry).unwrap();
            prefs.show_page("general");
            prefs.show_page("apps");
            until("the list to be empty", || rows(&prefs.window).contains(&"No apps yet".to_string())).await;
            std::fs::write(&entry, kept).unwrap();
            prefs.show_page("general");
            prefs.show_page("apps");
            until("the app to be back", || rows(&prefs.window).contains(&"My Shop".to_string())).await;

            // Uninstalling asks first, removes entry and icon, and closes the app's window.
            button(&prefs.window, "Uninstall").unwrap().emit_clicked();
            until("the question", || prefs.window.visible_dialog().is_some_and(|d| d.is::<adw::AlertDialog>())).await;
            assert!(entry.exists());
            button(&prefs.window.visible_dialog().unwrap(), "Uninstall").unwrap().emit_clicked();
            until("the app to be gone", || !entry.exists() && !icon.exists()).await;
            until("its window to close", || app.windows.borrow().len() == 1).await;
            until("the list to be empty", || rows(&prefs.window).contains(&"No apps yet".to_string())).await;
        });
    }

    /// `R3DBrowser --app <id>` with no browser running: the app's window and nothing else, and
    /// the tabs of last time once the browser itself is asked for.
    #[gtk::test]
    #[ignore]
    fn started_for_an_app_the_browser_shows_only_the_app() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = testing::serve(shop);
        glib::MainContext::default().block_on(async {
            adw::init().unwrap();
            let gtk_app = adw::Application::builder().application_id("com.r3dwolfie.r3dbrowser.testapp").flags(gio::ApplicationFlags::NON_UNIQUE).build();
            gtk_app.register(gio::Cancellable::NONE).unwrap();
            let dir = data.path();
            crate::blocker::Blocker::new(dir.join("filters")).install(vec!["###sponsor\n".into()]).await.unwrap();
            let session = serde_json::json!({ "windows": [{ "selected": 0, "tabs": [{ "uri": format!("{base}/kept"), "title": "kept", "pinned": false }] }] });
            std::fs::write(dir.join("session.json"), session.to_string()).unwrap();
            let installed = apps::install(&dir.join("launcher"), "R3DBrowser".as_ref(), "Shop", &format!("{base}/start"), None, "Network;").unwrap();

            let app = App::for_app(&gtk_app, dir, installed.clone());
            until("the browser to be ready", || app.ready.get()).await;
            let window = app.windows.borrow()[0].clone();
            assert!(app.windows.borrow().len() == 1 && window.is_app());
            until("the app's page", || window.current_view().is_some()).await;
            at(&window.current_view().unwrap(), "/start").await;
            // Nothing of the app's goes into the session, and the tabs of last time are still there.
            app.save_session();
            assert!(std::fs::read_to_string(dir.join("session.json")).unwrap().contains("/kept"));

            // The browser's launcher, or a link from another program, brings the browser itself.
            app.activate();
            assert_eq!(app.windows.borrow().len(), 2);
            let browser = app.front();
            assert!(browser.normal());
            until("the tabs of last time", || browser.current_view().is_some()).await;
            at(&browser.current_view().unwrap(), "/kept").await;
            assert_eq!(browser.pages().len(), 1);
            assert_eq!(window.pages().len(), 1, "the app's window is left as it is");
            app.activate();
            assert_eq!(app.windows.borrow().len(), 2);

            // With the app closed and the browser left, starting the app again opens it again.
            window.window.close();
            until("the app's window to close", || app.windows.borrow().len() == 1).await;
            let again = app.open_app(&installed.id).unwrap();
            until("the app's page again", || again.current_view().is_some()).await;
            at(&again.current_view().unwrap(), "/start").await;

            // With the browser's window closed and the app left open, the browser comes back with its tabs.
            browser.window.close();
            until("the browser's window to close", || app.windows.borrow().len() == 1).await;
            app.activate();
            let browser = app.front();
            until("the tabs again", || browser.current_view().is_some()).await;
            at(&browser.current_view().unwrap(), "/kept").await;
            assert_eq!((browser.pages().len(), app.windows.borrow().len()), (1, 2));

            // Uninstalled from its own menu, the app's window closes and the browser stays.
            gio::prelude::ActionGroupExt::activate_action(&again.window, "app-uninstall", None);
            until("the question", || again.window.visible_dialog().is_some_and(|d| d.is::<adw::AlertDialog>())).await;
            button(&again.window.visible_dialog().unwrap(), "Uninstall").unwrap().emit_clicked();
            until("the app to be gone", || apps::list(&app.launcher_home()).is_empty()).await;
            until("its window to close", || app.windows.borrow().len() == 1).await;
            assert!(app.windows.borrow()[0].normal());
            assert!(app.open_app(&installed.id).is_none());
        });
    }
}
