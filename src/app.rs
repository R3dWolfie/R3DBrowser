//! What all windows share: settings, stored data, the ad blocker, and the WebKit context.
use crate::actions::ACTIONS;
use crate::blocker::{Blocker, Lists};
use crate::browser::{Browser, agent};
use crate::downloads::Downloads;
use crate::favicons::Icons;
use crate::history::Places;
use crate::settings::{Scheme, Settings, Startup};
use crate::store::Store;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use webkit6::{
    CookiePersistentStorage, NetworkSession, UserContentInjectedFrames, UserScript, UserScriptInjectionTime, WebContext,
};

/// WebKit's spare processes make the next page 150 to 400 ms faster, so they are only freed once
/// no page has loaded for this long, or sooner if many have piled up.
const IDLE_BEFORE_FREEING: Duration = Duration::from_secs(120);
const MANY_SPARE_PROCESSES: u32 = 12;

pub struct App {
    pub gtk: adw::Application,
    pub data_dir: PathBuf,
    pub settings: RefCell<Settings>,
    pub agent: RefCell<Option<agent::Server>>,
    pub store: Store,
    /// History read off the main thread, and the most used sites.
    pub places: Rc<Places>,
    pub icons: Rc<Icons>,
    pub blocker: Blocker,
    pub extensions: crate::extensions::Registry,
    pub downloads: Rc<Downloads>,
    pub context: WebContext,
    /// For normal windows. Each private window has its own, kept in memory only.
    pub session: NetworkSession,
    pub web_settings: webkit6::Settings,
    /// Added to views where ads are blocked.
    pub youtube_script: UserScript,
    pub logo: gdk::Texture,
    pub windows: RefCell<Vec<Rc<Browser>>>,
    /// Set once the ad filters are loaded. Until then every tab stays asleep.
    pub ready: Cell<bool>,
    /// About how many page processes WebKit holds on to that no tab uses any more.
    pub spare_processes: Cell<u32>,
    /// When a page last started loading, in any window.
    pub last_load: Cell<Instant>,
    css: gtk::CssProvider,
}

impl App {
    pub fn new(gtk: &adw::Application, data_dir: &Path) -> Rc<Self> {
        let dir = |name: &str| data_dir.join(name).to_str().expect("data path is not UTF-8").to_string();
        let cache = glib::user_cache_dir().join("r3dbrowser");
        let session = NetworkSession::new(Some(&dir("web")), cache.to_str());
        if let Some(cookies) = session.cookie_manager() {
            cookies.set_persistent_storage(&dir("cookies.sqlite"), CookiePersistentStorage::Sqlite);
        }
        if let Some(manager) = session.website_data_manager() {
            manager.set_favicons_enabled(true);
        }
        let css = gtk::CssProvider::new();
        let display = gdk::Display::default().expect("no display");
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

        let this = Rc::new(Self {
            gtk: gtk.clone(),
            data_dir: data_dir.into(),
            settings: RefCell::new(Settings::load(&data_dir.join("settings.json"))),
            agent: RefCell::default(),
            store: Store::open(&data_dir.join("browser.db")).expect("cannot open R3DBrowser's database"),
            places: Places::new(&data_dir.join("browser.db")).expect("cannot open R3DBrowser's database"),
            icons: Icons::new(&session),
            blocker: Blocker::new(data_dir.join("filters")),
            extensions: Default::default(),
            downloads: Downloads::load(&data_dir.join("downloads.json")),
            context: WebContext::new(),
            session,
            web_settings: webkit6::Settings::builder()
                .enable_developer_extras(true)
                .enable_back_forward_navigation_gestures(true)
                .build(),
            youtube_script: UserScript::new(
                include_str!("youtube.js"),
                UserContentInjectedFrames::AllFrames,
                UserScriptInjectionTime::Start,
                &["https://*.youtube.com/*", "https://*.youtube-nocookie.com/*"],
                &[],
            ),
            logo: gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!("../data/logo.png")))
                .expect("the bundled logo is a valid PNG"),
            windows: RefCell::default(),
            ready: Cell::default(),
            spare_processes: Cell::default(),
            last_load: Cell::new(Instant::now()),
            css,
        });
        this.apply_settings();
        for (host, pem) in this.store.certificates().unwrap_or_default() {
            if let Ok(certificate) = gio::TlsCertificate::from_pem(&pem) {
                this.session.allow_tls_certificate_for_host(&certificate, &host);
            }
        }
        gtk.connect_shutdown(clone!(#[weak] this, move |_| {
            this.agent.take();
        }));
        adw::StyleManager::default().connect_dark_notify(clone!(
            #[weak]
            this,
            move |_| this.apply_theme()
        ));
        crate::extensions::register(&this);
        this.open_window(false);
        glib::spawn_future_local(clone!(
            #[weak]
            this,
            async move {
                this.blocker.load().await;
                crate::extensions::load(&this).await;
                this.ready.set(true);
                this.restore_session();
                agent::sync(&this);
                if !agent::headless() {
                    crate::update::start(&this);
                    this.update_filters(false).await;
                }
            }
        ));
        glib::timeout_add_seconds_local(
            30,
            clone!(
                #[weak]
                this,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    this.tick();
                    glib::ControlFlow::Continue
                }
            ),
        );
        this
    }

    fn tick(&self) {
        let after = Duration::from_secs(60 * self.settings.borrow().sleep_minutes as u64);
        if !after.is_zero() {
            for window in self.windows.borrow().iter() {
                window.sleep_idle_tabs(after * 5, after);
            }
        }
        let idle = self.last_load.get().elapsed();
        if idle >= IDLE_BEFORE_FREEING || (self.spare_processes.get() >= MANY_SPARE_PROCESSES && idle.as_secs() >= 20) {
            self.free_spare_processes();
        }
        self.save_session();
    }

    // ---- Windows ----

    pub fn open_window(self: &Rc<Self>, private: bool) -> Rc<Browser> {
        let window = Browser::new(self, private);
        self.windows.borrow_mut().push(window.clone());
        window
    }

    /// The window used last, for links from other programs. Never a private one.
    pub fn front(self: &Rc<Self>) -> Rc<Browser> {
        let active = self.gtk.active_window();
        let windows = self.windows.borrow().clone();
        let mut normal = windows.iter().filter(|w| !w.private);
        let front = normal.clone().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(normal.next());
        front.cloned().unwrap_or_else(|| self.open_window(false))
    }

    /// Called while a window closes.
    pub fn closed(self: &Rc<Self>, window: &Rc<Browser>) {
        // The last window's tabs come back at the next start; those of earlier ones are done with.
        if self.windows.borrow().iter().filter(|w| !w.private).count() == 1 && !window.private {
            self.save_session();
        }
        let (this, window) = (self.clone(), window.clone());
        glib::idle_add_local_once(move || {
            this.windows.borrow_mut().retain(|w| !Rc::ptr_eq(w, &window));
            this.spare_processes.update(|n| n + 1);
        });
    }

    pub fn quit(&self) {
        self.save_session();
        self.gtk.quit();
    }

    // ---- Settings ----

    /// Changes settings, saves them, and applies them everywhere.
    pub fn change(&self, edit: impl FnOnce(&mut Settings)) {
        let old = self.settings.borrow().clone();
        edit(&mut self.settings.borrow_mut());
        if *self.settings.borrow() == old {
            return;
        }
        if let Err(e) = self.settings.borrow().save(&self.data_dir.join("settings.json")) {
            self.toast(&format!("Could not save the settings: {e}"));
        }
        self.apply_settings();
        let window = self.windows.borrow().first().cloned();
        if let Some(window) = window {
            agent::sync(&window.app);
        }
    }

    fn apply_settings(&self) {
        let scheme = self.settings.borrow().scheme;
        adw::StyleManager::default().set_color_scheme(match scheme {
            Scheme::Dark => adw::ColorScheme::ForceDark,
            Scheme::Light => adw::ColorScheme::ForceLight,
            Scheme::System => adw::ColorScheme::Default,
        });
        self.apply_theme();
        self.apply_keys();
        self.web_settings.set_default_font_size(self.settings.borrow().font_size);
        self.web_settings.set_minimum_font_size(self.settings.borrow().min_font_size);
        let windows = self.windows.borrow().clone();
        for window in windows {
            window.apply_settings();
        }
    }

    fn apply_theme(&self) {
        let css = self.settings.borrow().css(adw::StyleManager::default().is_dark());
        self.css.load_from_string(&(css + &crate::groups::css()));
    }

    pub fn apply_keys(&self) {
        for action in ACTIONS {
            let keys = self.keys(action.name);
            let keys: Vec<_> = keys.iter().map(String::as_str).collect();
            self.gtk.set_accels_for_action(&format!("win.{}", action.name), &keys);
        }
    }

    /// The shortcuts of an action: the user's own, or the defaults.
    pub fn keys(&self, action: &str) -> Vec<String> {
        if let Some(keys) = self.settings.borrow().keys.get(action) {
            return keys.clone();
        }
        let action = ACTIONS.iter().find(|a| a.name == action);
        action.into_iter().flat_map(|a| a.keys).map(|k| k.to_string()).collect()
    }

    /// Shows a message in the front window.
    pub fn toast(&self, text: &str) {
        let active = self.gtk.active_window();
        let windows = self.windows.borrow();
        let window = windows.iter().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(windows.first());
        if let Some(window) = window {
            window.toast(text);
        }
    }

    /// Accepts a certificate that could not be verified, for this host only. A private window
    /// forgets it when it closes; otherwise it holds until the user takes it back.
    pub fn trust_certificate(&self, window: &Browser, host: &str, certificate: &gio::TlsCertificate) {
        window.session.allow_tls_certificate_for_host(certificate, host);
        if !window.private
            && let Some(pem) = certificate.certificate_pem()
            && let Err(e) = self.store.set_certificate(host, Some(&pem))
        {
            self.toast(&format!("Could not remember the certificate: {e:#}"));
        }
    }

    // ---- Ad blocker and memory ----

    pub async fn update_filters(&self, force: bool) {
        let lists = Lists::of(&self.settings.borrow());
        if !force && !self.blocker.is_stale(&lists) {
            return;
        }
        let first_run = self.blocker.updated().is_none();
        match self.blocker.update(&lists).await {
            Ok(()) => {
                self.reapply_filters();
                let failed = self.blocker.failed.borrow().len();
                if failed > 0 {
                    self.toast(&format!("Ad blocker updated, but {failed} of your own lists could not be used"));
                } else if first_run || force {
                    self.toast("Ad blocker is ready");
                }
            }
            Err(e) if first_run || force => self.toast(&format!("Could not update the ad blocker: {e:#}")),
            Err(_) => {} // The previous filters keep working; the next start tries again.
        }
    }

    pub fn reapply_filters(&self) {
        for window in self.windows.borrow().iter() {
            window.reapply_filters();
        }
    }

    /// WebKit keeps the processes of closed tabs and of sites navigated away from, for reuse. Each
    /// costs as much as an open tab. Clearing its memory cache is the one public way to end them;
    /// the disk cache stays, so going back is still quick.
    pub fn free_spare_processes(&self) {
        if self.spare_processes.take() == 0 {
            return;
        }
        let mut sessions = vec![self.session.clone()];
        sessions.extend(self.windows.borrow().iter().filter(|w| w.private).map(|w| w.session.clone()));
        for manager in sessions.iter().filter_map(|s| s.website_data_manager()) {
            let everything = glib::TimeSpan::from_seconds(0);
            manager.clear(webkit6::WebsiteDataTypes::MEMORY_CACHE, everything, gio::Cancellable::NONE, |_| {});
        }
    }

    // ---- Session ----

    pub fn save_session(&self) {
        let windows: Vec<Value> =
            self.windows.borrow().iter().filter(|w| !w.private).map(|w| w.session_json()).collect();
        if !self.ready.get() || windows.is_empty() {
            return; // Nothing has been restored yet, or only private windows are left.
        }
        // Write, then rename: a crash midway must not lose the previous session.
        let new = self.data_dir.join("session.json.new");
        if std::fs::write(&new, json!({ "windows": windows }).to_string()).is_ok() {
            let _ = std::fs::rename(new, self.data_dir.join("session.json"));
        }
    }

    fn restore_session(self: &Rc<Self>) {
        let first = self.windows.borrow().iter().find(|w| !w.private).cloned();
        let Some(first) = first else { return };
        let startup = self.settings.borrow().startup;
        // Left by a restart into a new version, which brings the tabs back whatever the setting.
        let restarted = std::fs::remove_file(self.data_dir.join("restore-once")).is_ok();
        if startup == Startup::RestoreTabs || restarted {
            let json = std::fs::read(self.data_dir.join("session.json")).unwrap_or_default();
            let json: Value = serde_json::from_slice(&json).unwrap_or_default();
            // Version 0.1 saved a single window without the list around it.
            let windows = json["windows"].as_array().cloned().unwrap_or_else(|| vec![json]);
            for (i, window) in windows.iter().enumerate() {
                if i == 0 {
                    first.restore(window);
                } else {
                    let next = self.open_window(false);
                    next.restore(window);
                    next.window.present();
                }
            }
        }
        for window in self.windows.borrow().clone() {
            window.start(startup);
        }
    }
}
