//! What all windows share: settings, stored data, the ad blocker, and the WebKit context.
use crate::actions::ACTIONS;
use crate::blocker::{Blocker, Lists};
use crate::browser::{Browser, Tab, agent};
use crate::downloads::Downloads;
use crate::favicons::Icons;
use crate::history::Places;
use crate::settings::{Scheme, Settings, Startup};
use crate::store::Store;
use crate::tasks;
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

/// WebKit keeps the process of a closed or sleeping tab, in case its site is opened again soon. It
/// holds as much memory as the tab did, so it goes after this long.
pub const SPARE_TAB: Duration = Duration::from_secs(8);
/// The page a tab left for another site is kept whole, and going back to it is instant. That costs
/// as much as another tab, so it is for a visit made by mistake, not for later.
pub const SPARE_PAGE: Duration = Duration::from_secs(15);
/// Freeing also empties the cache of pages in use, so not while one is loading.
const SINCE_LAST_LOAD: Duration = Duration::from_secs(4);
/// How long a tab in the background stays, at the least, when memory runs short.
const LEAST_AWAKE: Duration = Duration::from_secs(15);
/// How long the tab used last stays when memory runs short: long enough to go back and forth.
const BACK_AND_FORTH: Duration = Duration::from_secs(60);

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
    /// Empty while no account is signed in.
    pub sync: crate::sync::Sync,
    pub context: WebContext,
    /// For normal windows. Each private window has its own, kept in memory only.
    pub session: NetworkSession,
    /// Tabs with cookies of their own. Each container's session is made when it is first used.
    pub containers: crate::containers::Containers,
    /// The sets of tabs a window can show. Each window has its own tabs in them.
    pub workspaces: crate::workspaces::Workspaces,
    /// The time that tabs age by on their way to the archive.
    pub(crate) clock: Cell<crate::tidy::Clock>,
    /// When the browser started, or the computer last woke.
    awake_since: Cell<Instant>,
    /// The session file as it was at the start, until the tabs are restored from it.
    saved_session: RefCell<Value>,
    pub web_settings: webkit6::Settings,
    /// The same with WebRTC, for pages that may make calls.
    pub call_settings: webkit6::Settings,
    /// Added to views where ads are blocked.
    pub youtube_script: UserScript,
    pub logo: gdk::Texture,
    pub windows: RefCell<Vec<Rc<Browser>>>,
    /// Set once the ad filters are loaded. Until then every tab stays asleep.
    pub ready: Cell<bool>,
    /// When to end the processes WebKit holds on to that no tab uses any more, if there are any.
    free_at: Cell<Option<Instant>>,
    /// When a page last started loading, in any window.
    pub last_load: Cell<Instant>,
    /// Notifications of pages that are on the desktop now, by WebKit's number for them.
    notifications: RefCell<std::collections::HashMap<u64, webkit6::Notification>>,
    /// Whether the tabs of last time have been brought back, so that there is a session to
    /// save. Not yet, if the browser was started for an app alone and has had no window of its
    /// own since.
    restored: Cell<bool>,
    save_queued: Cell<bool>,
    css: gtk::CssProvider,
}

/// How many of `tabs` equally large tabs are too many for the browser to keep to its budget.
fn too_many(used: u64, budget: u64, tabs: u64) -> usize {
    used.saturating_sub(budget).div_ceil((used / tabs).max(1)) as usize
}

/// Page processes drop what they can make again (compiled scripts, decoded images, finished
/// styles) well before they are large. WebKit by itself starts at 1 GB, for each of them. Not more
/// often or sooner than this: every ten seconds from 500 MB on made videos in YouTube's Shorts stutter.
fn web_context() -> WebContext {
    let mut memory = webkit6::MemoryPressureSettings::new();
    memory.set_memory_limit(1024);
    memory.set_conservative_threshold(0.4);
    memory.set_strict_threshold(0.9);
    memory.set_poll_interval(30.0);
    WebContext::builder().memory_pressure_settings(&memory).build()
}

/// The settings of WebKit for pages without WebRTC, and for those that may make calls. The same
/// where the installed WebKit has none.
fn web_settings() -> (webkit6::Settings, webkit6::Settings) {
    let make = |calls| {
        webkit6::Settings::builder()
            .enable_developer_extras(true)
            .enable_back_forward_navigation_gestures(true)
            // Every wish for a new window is put to `Browser`, which blocks the unasked ones
            // and says so. WebKit would block them without a word.
            .javascript_can_open_windows_automatically(true)
            .enable_webrtc(calls)
            .build()
    };
    let without = make(false);
    let feature = |name: &str| {
        let all = webkit6::Settings::all_features()?;
        (0..all.length()).filter_map(|at| all.get(at)).find(|feature| feature.identifier().as_deref() == Some(name))
    };
    // What changes the sound and picture of a call has a switch of its own, which stays on.
    if let Some(feature) = feature("WebRTCEncodedTransform") {
        without.set_feature_enabled(&feature, false);
    }
    let with = if feature("PeerConnection").is_some() { make(true) } else { without.clone() };
    (without, with)
}

impl App {
    pub fn new(gtk: &adw::Application, data_dir: &Path) -> Rc<Self> {
        Self::start(gtk, data_dir, None)
    }

    /// The browser started from an app's launcher: with the app's window and none of its own,
    /// until it is asked for one.
    pub fn for_app(gtk: &adw::Application, data_dir: &Path, app: crate::apps::Installed) -> Rc<Self> {
        Self::start(gtk, data_dir, Some(app))
    }

    fn start(gtk: &adw::Application, data_dir: &Path, only: Option<crate::apps::Installed>) -> Rc<Self> {
        let dir = |name: &str| data_dir.join(name).to_str().expect("data path is not UTF-8").to_string();
        let cache = glib::user_cache_dir().join("r3dbrowser");
        for dir in [data_dir, &cache] {
            crate::store::private_dir(dir).expect("cannot create the profile directory");
        }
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

        let saved_session: Value =
            std::fs::read(data_dir.join("session.json")).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default();
        // Read before the first tab, which notes the time it is made.
        let clock = serde_json::from_value(saved_session["clock"].clone()).unwrap_or_default();
        let (web_settings, call_settings) = web_settings();
        let this = Rc::new(Self {
            workspaces: crate::workspaces::Workspaces::load(data_dir),
            clock: Cell::new(clock),
            awake_since: Cell::new(Instant::now()),
            saved_session: RefCell::new(saved_session),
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
            sync: Default::default(),
            context: web_context(),
            containers: crate::containers::Containers::load(data_dir, &cache),
            session,
            web_settings,
            call_settings,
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
            free_at: Cell::default(),
            last_load: Cell::new(Instant::now()),
            notifications: RefCell::default(),
            restored: Cell::default(),
            save_queued: Cell::default(),
            css,
        });
        this.apply_settings();
        this.read_clock();
        // Spelling is checked in the languages the system is set to; WebKit skips those it has
        // no dictionary for.
        let names = glib::language_names();
        let mut languages: Vec<&str> = names.iter().filter_map(|n| n.split(['.', '@']).next()).filter(|n| n.len() == 5).collect();
        languages.dedup();
        this.context.set_spell_checking_languages(&languages);
        let clicked = gio::SimpleAction::new("notification", Some(glib::VariantTy::new("(ut)").expect("a valid type")));
        clicked.connect_activate(clone!(
            #[weak]
            this,
            move |_, target| {
                if let Some((tab, id)) = target.and_then(|t| t.get::<(u32, u64)>()) {
                    this.notification_clicked(tab, id);
                }
            }
        ));
        gtk.add_action(&clicked);
        // A tab another device sent, clicked on the desktop.
        let sent = gio::SimpleAction::new("sent-tab", Some(glib::VariantTy::STRING));
        sent.connect_activate(clone!(
            #[weak]
            this,
            move |_, target| {
                if let Some(url) = target.and_then(|t| t.get::<String>()) {
                    crate::sync::devices::show_sent(&this, &url);
                }
            }
        ));
        gtk.add_action(&sent);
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
            move |_| {
                this.apply_theme();
                // Dark pages can go with the theme.
                let windows = this.windows.borrow().clone();
                windows.iter().for_each(|window| window.apply_dark_pages());
            }
        ));
        crate::extensions::register(&this);
        this.tidy_containers();
        match only {
            Some(app) => this.app_window(app).window.present(),
            None => drop(this.open_window(false)),
        }
        glib::spawn_future_local(clone!(
            #[weak]
            this,
            async move {
                this.blocker.load().await;
                crate::extensions::load(&this).await;
                this.ready.set(true);
                this.restore_session(true);
                agent::sync(&this);
                if !agent::headless() {
                    crate::update::start(&this);
                    crate::sync::start(&this);
                    this.update_filters(false).await;
                }
            }
        ));
        let every = |seconds, run: fn(&Rc<Self>)| {
            glib::timeout_add_seconds_local(
                seconds,
                clone!(
                    #[weak]
                    this,
                    #[upgrade_or]
                    glib::ControlFlow::Break,
                    move || {
                        run(&this);
                        glib::ControlFlow::Continue
                    }
                ),
            );
        };
        every(5, |this| this.save_memory());
        every(10, |_| drop(glib::spawn_future_local(crate::footprint::give_back_if_grown())));
        every(30, |this| {
            this.archive_idle_tabs();
            this.save_session();
        });
        this
    }

    /// Brings the archive's clock up to date. Returns the setting, in seconds.
    fn read_clock(&self) -> u64 {
        let after = self.settings.borrow().archive_days as u64 * 24 * 60 * 60;
        let mut clock = self.clock.get();
        if clock.advance(crate::history::now().max(0) as u64, after) {
            self.awake_since.set(Instant::now());
        }
        self.clock.set(clock);
        after
    }

    /// Closes the tabs that were not used for as long as the settings say into the archive.
    /// Runs every half minute, which is also what keeps the clock going.
    fn archive_idle_tabs(&self) {
        let after = self.read_clock();
        let windows = self.windows.borrow().clone();
        let archived: usize = windows.iter().map(|w| w.archive_idle_tabs(self.now(), after, self.awake_since.get().elapsed())).sum();
        if archived > 0 {
            let tabs = if archived == 1 { "1 tab".to_string() } else { format!("{archived} tabs") };
            self.toast(&format!("Archived {tabs} not used for a while"));
        }
    }

    /// The same without waiting for the browser to have run for a while.
    #[cfg(test)]
    pub(crate) fn archive_now(&self) -> usize {
        let after = self.read_clock();
        let windows = self.windows.borrow().clone();
        windows.iter().map(|w| w.archive_idle_tabs(self.now(), after, crate::tidy::GRACE)).sum()
    }

    fn save_memory(self: &Rc<Self>) {
        let after = Duration::from_secs(60 * self.settings.borrow().sleep_minutes as u64);
        if !after.is_zero() {
            for window in self.windows.borrow().iter() {
                window.sleep_idle_tabs(after * 5, after);
            }
            glib::spawn_future_local(self.clone().keep_to_budget());
        }
        if self.free_at.get().is_some_and(|at| at <= Instant::now()) && self.last_load.get().elapsed() >= SINCE_LAST_LOAD {
            self.free_spare_processes();
        }
    }

    /// Puts the background tabs used longest ago to sleep early while the whole browser takes more
    /// memory than it should.
    async fn keep_to_budget(self: Rc<Self>) {
        let candidates = || {
            let mut tabs = self.sleepy_tabs(Duration::ZERO);
            let last = tabs.pop().filter(|(_, tab)| tab.last_used().elapsed() >= BACK_AND_FORTH);
            tabs.retain(|(_, tab)| tab.last_used().elapsed() >= LEAST_AWAKE);
            tabs.extend(last);
            tabs
        };
        if candidates().is_empty() {
            return; // Nothing to gain, so nothing to measure.
        }
        let Ok(used) = gio::spawn_blocking(tasks::used).await else { return };
        let tabs = candidates();
        for (window, tab) in tabs.iter().take(too_many(used, tasks::BUDGET, tabs.len() as u64 + 2)) {
            window.sleep(tab);
        }
    }

    /// The background tabs of all windows that may sleep and were left at least this long ago, the
    /// one used longest ago first.
    pub fn sleepy_tabs(&self, after: Duration) -> Vec<(Rc<Browser>, Rc<Tab>)> {
        let windows = self.windows.borrow().clone();
        let mut tabs: Vec<_> = windows.iter().flat_map(|w| w.sleepy_tabs().into_iter().map(|t| (w.clone(), t))).collect();
        tabs.retain(|(_, tab)| tab.last_used().elapsed() >= after);
        tabs.sort_by_key(|(_, tab)| tab.last_used());
        tabs
    }

    /// Notes that WebKit now holds a process no tab uses, to be ended after a while.
    pub fn spared(&self, after: Duration) {
        let at = Instant::now() + after;
        self.free_at.set(Some(self.free_at.get().map_or(at, |earlier| earlier.min(at))));
    }

    // ---- Windows ----

    pub fn open_window(self: &Rc<Self>, private: bool) -> Rc<Browser> {
        let window = Browser::new(self, private);
        self.windows.borrow_mut().push(window.clone());
        window
    }

    /// The window used last, for links from other programs. Never a private one or an app's.
    pub fn front(self: &Rc<Self>) -> Rc<Browser> {
        let active = self.gtk.active_window();
        let windows = self.windows.borrow().clone();
        let mut normal = windows.iter().filter(|w| w.normal());
        let front = normal.clone().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(normal.next());
        front.cloned().unwrap_or_else(|| {
            let window = self.open_window(false);
            // The browser's own first window while apps or private windows were all that was open,
            // as after a start for an app alone: it begins as the browser does, with its tabs.
            if self.ready.get() {
                self.restore_session(false);
            }
            window
        })
    }

    /// Shows the browser itself, as its launcher asks: the window used last, or a new one with
    /// what a start shows if apps and private windows are all that is open.
    pub fn activate(self: &Rc<Self>) {
        let window = self.front();
        if self.ready.get() && window.tab_view().n_pages() == 0 {
            window.start(self.settings.borrow().startup);
        }
        window.window.present();
    }

    // ---- Apps ----

    /// Where launcher entries and their icons go: the user's data folder. Tests get a folder of
    /// their own, whatever the environment says, so that none can reach the real launcher.
    pub fn launcher_home(&self) -> PathBuf {
        if cfg!(test) { self.data_dir.join("launcher") } else { glib::user_data_dir() }
    }

    fn app_window(self: &Rc<Self>, app: crate::apps::Installed) -> Rc<Browser> {
        let window = Browser::for_app(self, app);
        self.windows.borrow_mut().push(window.clone());
        window
    }

    /// Shows the window of an installed app, opening it if it has none. Returns it, or nothing
    /// if no such app is installed.
    pub fn open_app(self: &Rc<Self>, id: &str) -> Option<Rc<Browser>> {
        let open = self.windows.borrow().iter().find(|w| w.web_app.as_ref().is_some_and(|a| a.id == id)).cloned();
        let window = match open {
            Some(window) => window,
            None => {
                let window = self.app_window(crate::apps::find(&self.launcher_home(), id)?);
                if self.ready.get() {
                    window.start(self.settings.borrow().startup);
                }
                window
            }
        };
        window.window.present();
        Some(window)
    }

    /// Closes the windows of an app that was uninstalled.
    pub fn close_app(&self, id: &str) {
        let windows = self.windows.borrow().clone();
        for window in windows.iter().filter(|w| w.web_app.as_ref().is_some_and(|a| a.id == id)) {
            window.window.close();
        }
    }

    /// Called while a window closes.
    pub fn closed(self: &Rc<Self>, window: &Rc<Browser>) {
        // The last window's tabs come back at the next start; those of earlier ones are done with.
        if self.windows.borrow().iter().filter(|w| w.normal()).count() == 1 && window.normal() {
            self.save_session();
        }
        let (this, window) = (self.clone(), window.clone());
        glib::idle_add_local_once(move || {
            this.windows.borrow_mut().retain(|w| !Rc::ptr_eq(w, &window));
            this.spared(SPARE_TAB);
        });
    }

    pub fn quit(&self) {
        let front = self.windows.borrow().iter().find(|w| w.window.is_active()).or(self.windows.borrow().first()).cloned();
        if let Some(front) = front {
            front.remember_size();
        }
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
        for web in [&self.web_settings, &self.call_settings] {
            web.set_default_font_size(self.settings.borrow().font_size);
            web.set_minimum_font_size(self.settings.borrow().min_font_size);
        }
        self.context.set_spell_checking_enabled(self.settings.borrow().spell_check);
        self.apply_to_containers();
        let windows = self.windows.borrow().clone();
        for window in windows {
            window.apply_settings();
        }
    }

    fn apply_theme(&self) {
        let css = self.settings.borrow().css(adw::StyleManager::default().is_dark(), &self.data_dir.join("themes"));
        self.css.load_from_string(&(css + &crate::groups::css() + &crate::containers::css()));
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

    /// Shows a message in the window in use.
    pub fn toast(&self, text: &str) {
        if let Some(settings) = crate::preferences::toasts() {
            return settings.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
        }
        let active = self.gtk.active_window();
        let windows = self.windows.borrow();
        let window = windows.iter().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(windows.first());
        if let Some(window) = window {
            window.toast(text);
        }
    }

    /// Puts a page's notification on the desktop. Clicking it goes to the tab it came from.
    pub fn show_notification(self: &Rc<Self>, tab: u32, notification: &webkit6::Notification) {
        let id = notification.id();
        let shown = gio::Notification::new(&notification.title().unwrap_or_default());
        shown.set_body(notification.body().as_deref());
        shown.set_default_action_and_target_value("app.notification", Some(&(tab, id).to_variant()));
        self.gtk.send_notification(Some(&format!("page-{id}")), &shown);
        self.notifications.borrow_mut().insert(id, notification.clone());
        notification.connect_closed(clone!(
            #[weak(rename_to = this)]
            self,
            move |notification| {
                let id = notification.id();
                if this.notifications.borrow_mut().remove(&id).is_some() {
                    this.gtk.withdraw_notification(&format!("page-{id}"));
                }
            }
        ));
    }

    fn notification_clicked(&self, tab: u32, id: u64) {
        let windows = self.windows.borrow().clone();
        for window in windows {
            let found = window.tabs.borrow().iter().find(|t| t.id == tab).cloned();
            if let Some(found) = found {
                window.show_tab(&found);
                window.window.present();
            }
        }
        let notification = self.notifications.borrow_mut().remove(&id);
        if let Some(notification) = notification {
            notification.clicked();
        }
    }

    /// Accepts a certificate that could not be verified, for this host only. A private window
    /// forgets it when it closes; otherwise it holds until the user takes it back.
    pub fn trust_certificate(&self, window: &Browser, host: &str, certificate: &gio::TlsCertificate) {
        window.session.allow_tls_certificate_for_host(certificate, host);
        for session in self.containers.sessions().iter().filter(|_| !window.private) {
            session.allow_tls_certificate_for_host(certificate, host);
        }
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
        if self.free_at.take().is_none() {
            return;
        }
        let mut sessions = vec![self.session.clone()];
        sessions.extend(self.windows.borrow().iter().filter(|w| w.private).map(|w| w.session.clone()));
        sessions.extend(self.containers.sessions());
        for manager in sessions.iter().filter_map(|s| s.website_data_manager()) {
            let everything = glib::TimeSpan::from_seconds(0);
            manager.clear(webkit6::WebsiteDataTypes::MEMORY_CACHE, everything, gio::Cancellable::NONE, |_| {});
        }
        glib::spawn_future_local(crate::footprint::give_back());
    }

    // ---- Session ----

    /// Saves the session in a moment. Called when a tab opens, closes or goes elsewhere, so that
    /// being killed, as at the end of a desktop session, loses next to nothing.
    pub fn save_session_soon(self: &Rc<Self>) {
        if !self.save_queued.replace(true) {
            glib::timeout_add_seconds_local_once(2, clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    this.save_queued.set(false);
                    this.save_session();
                }
            ));
        }
    }

    pub fn save_session(&self) {
        // An app is opened from its launcher, not with the tabs of last time.
        let windows: Vec<Value> =
            self.windows.borrow().iter().filter(|w| w.normal()).map(|w| w.session_json()).collect();
        if !self.ready.get() || !self.restored.get() || windows.is_empty() {
            return; // Nothing has been restored yet, or only private windows and apps are left.
        }
        // Write, then rename: a crash midway must not lose the previous session.
        let new = self.data_dir.join("session.json.new");
        if std::fs::write(&new, json!({ "windows": windows, "clock": self.clock.get() }).to_string()).is_ok() {
            let _ = std::fs::rename(new, self.data_dir.join("session.json"));
        }
    }

    /// Brings back the tabs of last time, and starts the windows that wait for that. At the
    /// start of the browser that is every window. Later, when the browser was started for an app
    /// alone and now gets a window of its own, it is that window; the others are long running.
    fn restore_session(self: &Rc<Self>, at_start: bool) {
        let startup = self.settings.borrow().startup;
        let mut waiting: Vec<_> = self.windows.borrow().iter().filter(|w| at_start || w.normal()).cloned().collect();
        if let Some(first) = waiting.iter().find(|w| w.normal()).cloned() {
            self.restored.set(true);
            // Left by a restart into a new version, which brings the tabs back whatever the setting.
            let restarted = std::fs::remove_file(self.data_dir.join("restore-once")).is_ok();
            if startup == Startup::RestoreTabs || restarted {
                // What was read at the start, or what the browser's last window left when it closed.
                let json = if at_start {
                    self.saved_session.take()
                } else {
                    std::fs::read(self.data_dir.join("session.json")).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default()
                };
                // Version 0.1 saved a single window without the list around it.
                let windows = json["windows"].as_array().cloned().unwrap_or_else(|| vec![json]);
                for (i, window) in windows.iter().enumerate() {
                    if i == 0 {
                        first.restore(window);
                    } else {
                        let next = self.open_window(false);
                        next.restore(window);
                        next.window.present();
                        waiting.push(next);
                    }
                }
            }
        }
        self.saved_session.take();
        for window in waiting {
            window.start(startup);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enough_tabs_sleep_to_keep_to_the_budget() {
        assert_eq!(too_many(900, 1000, 3), 0);
        assert_eq!(too_many(1000, 1000, 3), 0);
        assert_eq!(too_many(1001, 1000, 3), 1);
        assert_eq!(too_many(4000, 2000, 8), 4);
        assert_eq!(too_many(0, 1000, 1), 0);
        assert!(tasks::used() > 1 << 20);
    }
}
