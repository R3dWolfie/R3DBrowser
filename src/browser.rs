//! The window: tabs, address bar, and everything that hooks into a page.
use crate::blocker::Blocker;
use crate::passwords::{self, Login};
use crate::store::Store;
use crate::dialogs;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use webkit6::prelude::*;
use webkit6::{
    CookiePersistentStorage, Download, LoadEvent, MemoryPressureSettings, NavigationPolicyDecision, NetworkSession,
    PolicyDecision, PolicyDecisionType, ResponsePolicyDecision, UserContentInjectedFrames, UserContentManager,
    UserScript, UserScriptInjectionTime, WebContext, WebView, WebViewSessionState,
};

/// Background tabs are unloaded after this long and reload when opened again. The one used last
/// gets more time, since switching back to it is common. Pinned tabs always stay loaded.
const SLEEP_AFTER: Duration = Duration::from_secs(60);
const SLEEP_LAST_USED_AFTER: Duration = Duration::from_secs(5 * 60);
/// Per web process, in MB. WebKit starts dropping caches at a third of this.
const MEMORY_LIMIT: u32 = 1536;
/// Isolated script world, so pages cannot reach the password code.
const WORLD: &str = "r3dbrowser";
const SEARCH: &str = "https://duckduckgo.com/?q=";

pub struct Browser {
    pub window: adw::ApplicationWindow,
    pub store: Store,
    pub session: NetworkSession,
    pub data_dir: PathBuf,
    blocker: Blocker,
    context: WebContext,
    settings: webkit6::Settings,
    tabs: RefCell<Vec<Rc<Tab>>>,
    closed: RefCell<Vec<String>>,
    /// The tab in front, to note when the user leaves it.
    front: RefCell<Weak<Tab>>,
    /// The tab whose context menu is open.
    menu_tab: RefCell<Weak<Tab>>,
    /// WebKit may be holding on to page processes that no tab uses any more.
    spare_processes: Cell<bool>,
    logo: gdk::Texture,
    /// Set once the ad filters are loaded. Until then every tab stays asleep.
    ready: Cell<bool>,
    ui: Ui,
}

struct Ui {
    tab_view: adw::TabView,
    toolbar: adw::ToolbarView,
    toasts: adw::ToastOverlay,
    back: gtk::Button,
    forward: gtk::Button,
    reload: gtk::Button,
    entry: gtk::Entry,
    /// Set while the address bar is changed by code rather than by typing.
    updating: Cell<bool>,
    /// The address bar holds text the user typed and has not submitted.
    typed: Cell<bool>,
    suggestions: gtk::Popover,
    suggestion_list: gtk::ListBox,
    key: gtk::Button,
    star: gtk::Button,
    shield: gtk::Button,
    find: gtk::SearchBar,
    find_entry: gtk::SearchEntry,
    link: gtk::Label,
}

pub struct Tab {
    page: adw::TabPage,
    bin: adw::Bin,
    /// `None` while the tab sleeps or has nothing loaded yet; such tabs have no web process.
    view: RefCell<Option<WebView>>,
    asleep: RefCell<Asleep>,
    last_used: Cell<Instant>,
    edited: Cell<bool>,
    login_form: Cell<bool>,
    recorded: RefCell<String>,
    host: RefCell<String>,
    /// Whether ad blocking is on in `view`; `None` if its filters need to be set again.
    blocking: Cell<Option<bool>>,
}

#[derive(Default)]
struct Asleep {
    uri: String,
    state: Option<glib::Bytes>,
}

impl Tab {
    fn uri(&self) -> String {
        match &*self.view.borrow() {
            Some(view) => view.uri().unwrap_or_default().into(),
            None => self.asleep.borrow().uri.clone(),
        }
    }
}

fn button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).css_classes(["flat"]).build()
}

/// Plain widgets rather than a web page, so a blank tab needs no web process.
fn new_tab_page(logo: &gdk::Texture) -> gtk::Box {
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(20)
        .css_classes(["new-tab"])
        .build();
    let logo = gtk::Image::builder().paintable(logo).pixel_size(112).vexpand(true).valign(gtk::Align::End).build();
    let hint = gtk::Label::builder().label("Search or enter an address").vexpand(true).valign(gtk::Align::Start).build();
    page.append(&logo);
    page.append(&hint);
    page
}

impl Browser {
    pub fn new(app: &adw::Application, data_dir: &Path) -> Rc<Self> {
        let dir = |name: &str| data_dir.join(name).to_str().expect("data path is not UTF-8").to_string();
        let cache = glib::user_cache_dir().join("r3dbrowser");
        let session = NetworkSession::new(Some(&dir("web")), cache.to_str());
        if let Some(cookies) = session.cookie_manager() {
            cookies.set_persistent_storage(&dir("cookies.sqlite"), CookiePersistentStorage::Sqlite);
        }
        if let Some(manager) = session.website_data_manager() {
            manager.set_favicons_enabled(true);
        }
        let mut memory = MemoryPressureSettings::new();
        memory.set_memory_limit(MEMORY_LIMIT);

        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        let display = gdk::Display::default().expect("no display");
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);

        let ui = Ui::new();
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("R3DBrowser")
            .default_width(1200)
            .default_height(800)
            .content(&ui.toasts)
            .build();
        let this = Rc::new(Self {
            window,
            store: Store::open(&data_dir.join("browser.db")).expect("cannot open R3DBrowser's database"),
            session,
            data_dir: data_dir.into(),
            blocker: Blocker::new(data_dir.join("filters")),
            context: WebContext::builder().memory_pressure_settings(&memory).build(),
            settings: webkit6::Settings::builder()
                .enable_developer_extras(true)
                .enable_back_forward_navigation_gestures(true)
                .build(),
            tabs: RefCell::default(),
            closed: RefCell::default(),
            front: RefCell::default(),
            menu_tab: RefCell::default(),
            spare_processes: Cell::default(),
            logo: gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!("../data/logo.png")))
                .expect("the bundled logo is a valid PNG"),
            ready: Cell::default(),
            ui,
        });
        this.connect_ui();
        this.add_actions(app);
        this.session.connect_download_started(clone!(
            #[weak]
            this,
            move |_, download| this.download(download)
        ));
        glib::spawn_future_local(clone!(
            #[weak]
            this,
            async move {
                this.blocker.load().await;
                this.ready.set(true);
                this.restore_session();
                this.update_filters(false).await;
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
                    this.sleep_idle_tabs(SLEEP_LAST_USED_AFTER, SLEEP_AFTER);
                    this.free_spare_processes();
                    this.save_session();
                    glib::ControlFlow::Continue
                }
            ),
        );
        this
    }

    // ---- Tabs ----

    fn tab_of(&self, page: &adw::TabPage) -> Option<Rc<Tab>> {
        self.tabs.borrow().iter().find(|t| t.page == *page).cloned()
    }

    fn current(&self) -> Option<Rc<Tab>> {
        self.tab_of(&self.ui.tab_view.selected_page()?)
    }

    pub fn current_view(&self) -> Option<WebView> {
        self.current()?.view.borrow().clone()
    }

    /// Adds a tab without loading it. It starts loading when it is first selected.
    fn add_tab(&self, uri: &str, title: &str, parent: Option<&adw::TabPage>) -> Rc<Tab> {
        let bin = adw::Bin::new();
        if uri.is_empty() {
            bin.set_child(Some(&new_tab_page(&self.logo)));
        }
        let page = self.ui.tab_view.add_page(&bin, parent);
        page.set_title(if title.is_empty() { "New Tab" } else { title });
        let tab = Rc::new(Tab {
            page,
            bin,
            view: RefCell::default(),
            asleep: RefCell::new(Asleep { uri: uri.into(), state: None }),
            last_used: Cell::new(Instant::now()),
            edited: Cell::default(),
            login_form: Cell::default(),
            recorded: RefCell::default(),
            host: RefCell::default(),
            blocking: Cell::default(),
        });
        self.tabs.borrow_mut().push(tab.clone());
        tab
    }

    /// Opens a new tab; an empty `uri` gives a blank one.
    pub fn open(self: &Rc<Self>, uri: &str, select: bool) {
        let parent = self.ui.tab_view.selected_page().filter(|_| !uri.is_empty());
        let tab = self.add_tab(uri, uri, parent.as_ref());
        if select {
            self.ui.tab_view.set_selected_page(&tab.page);
            self.selected();
        } else {
            self.wake(&tab);
        }
    }

    /// Loads whatever is in the address bar into the current tab.
    pub fn navigate(self: &Rc<Self>, text: &str) {
        let (Some(tab), Some(uri)) = (self.current(), to_uri(text)) else { return };
        self.ui.suggestions.popdown();
        self.ui.typed.set(false);
        let view = tab.view.borrow().clone(); // Ends the borrow: `make_view` replaces the value.
        let view = view.unwrap_or_else(|| self.make_view(&tab, None));
        view.load_uri(&uri);
        view.grab_focus();
    }

    fn wake(self: &Rc<Self>, tab: &Rc<Tab>) {
        if !self.ready.get() || tab.view.borrow().is_some() || tab.asleep.borrow().uri.is_empty() {
            return;
        }
        let Asleep { uri, state } = tab.asleep.take();
        let view = self.make_view(tab, None);
        if let Some(state) = state {
            view.restore_session_state(&WebViewSessionState::new(&state));
            if let Some(item) = view.back_forward_list().and_then(|l| l.current_item()) {
                view.go_to_back_forward_list_item(&item);
                return;
            }
        }
        view.load_uri(&uri);
    }

    /// Drops the tab's web process, keeping its history and scroll position.
    fn sleep(&self, tab: &Tab) {
        let Some(view) = tab.view.take() else { return };
        let state = view.session_state().and_then(|s| s.serialize());
        tab.asleep.replace(Asleep { uri: view.uri().unwrap_or_default().into(), state });
        tab.blocking.set(None);
        tab.bin.set_child(gtk::Widget::NONE);
        self.spare_processes.set(true);
    }

    /// WebKit keeps the processes of closed tabs and of sites navigated away from, for reuse. Each
    /// costs as much as an open tab. Clearing its memory cache is the one public way to end them;
    /// the disk cache stays, so going back is still quick.
    fn free_spare_processes(&self) {
        if self.spare_processes.take()
            && let Some(manager) = self.session.website_data_manager()
        {
            let everything = glib::TimeSpan::from_seconds(0);
            manager.clear(webkit6::WebsiteDataTypes::MEMORY_CACHE, everything, gio::Cancellable::NONE, |_| {});
        }
    }

    fn sleep_idle_tabs(&self, last_used_after: Duration, after: Duration) {
        let selected = self.ui.tab_view.selected_page();
        let mut tabs = self.tabs.borrow().clone();
        tabs.retain(|t| t.view.borrow().is_some() && Some(&t.page) != selected.as_ref());
        tabs.sort_by_key(|t| std::cmp::Reverse(t.last_used.get()));
        for (i, tab) in tabs.iter().enumerate() {
            let busy = tab.view.borrow().as_ref().is_none_or(|v| {
                let off = webkit6::MediaCaptureState::None;
                v.is_loading()
                    || v.is_playing_audio()
                    || v.camera_capture_state() != off
                    || v.microphone_capture_state() != off
                    || v.display_capture_state() != off
            });
            let idle = tab.last_used.get().elapsed() >= if i == 0 { last_used_after } else { after };
            if idle && !busy && !tab.edited.get() && !tab.page.is_pinned() {
                self.sleep(tab);
            }
        }
    }

    fn make_view(self: &Rc<Self>, tab: &Rc<Tab>, opener: Option<&WebView>) -> WebView {
        let content = UserContentManager::new();
        content.register_script_message_handler(WORLD, Some(WORLD));
        content.add_script(&UserScript::for_world(
            include_str!("page.js"),
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::End,
            WORLD,
            &[],
            &[],
        ));
        content.connect_script_message_received(
            Some(WORLD),
            clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move |_, message| {
                    if let Ok(message) = serde_json::from_str(&message.to_str()) {
                        this.page_message(&tab, message);
                    }
                }
            ),
        );
        let view = WebView::builder().user_content_manager(&content).settings(&self.settings);
        let view = match opener {
            Some(opener) => view.related_view(opener),
            None => view.web_context(&self.context).network_session(&self.session),
        }
        .vexpand(true)
        .build();
        tab.bin.set_child(Some(&view));
        tab.view.replace(Some(view.clone()));
        tab.blocking.set(None);
        self.apply_filters(tab);
        self.connect_view(tab, &view);
        view
    }

    fn connect_view(self: &Rc<Self>, tab: &Rc<Tab>, view: &WebView) {
        // Every handler below holds weak references, so closing a tab frees its view at once.
        macro_rules! on {
            (|$this:ident, $tab:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak(rename_to = $this)] self, #[weak] $tab, move |$($arg),*| { $body; })
            };
            ($default:expr, |$this:ident, $tab:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak(rename_to = $this)] self, #[weak] $tab, #[upgrade_or] $default, move |$($arg),*| $body)
            };
        }
        view.connect_title_notify(on!(|this, tab, view| {
            let title = view.title().filter(|t| !t.is_empty()).or(view.uri()).unwrap_or_default();
            tab.page.set_title(&title);
            this.record(&tab, view);
            this.refresh();
        }));
        view.connect_favicon_notify(on!(|_this, tab, view| tab.page.set_icon(view.favicon().as_ref())));
        view.connect_uri_notify(on!(|this, tab, _| {
            let _ = tab;
            this.refresh()
        }));
        view.connect_estimated_load_progress_notify(on!(|this, tab, _| {
            let _ = tab;
            this.refresh()
        }));
        view.connect_is_playing_audio_notify(on!(|_this, tab, view| {
            let icon = view.is_playing_audio().then(|| gio::ThemedIcon::new("audio-volume-high-symbolic"));
            tab.page.set_indicator_icon(icon.as_ref())
        }));
        view.connect_load_changed(on!(|this, tab, view, event| {
            match event {
                LoadEvent::Started => {
                    tab.page.set_loading(true);
                    tab.edited.set(false);
                    tab.login_form.set(false);
                }
                LoadEvent::Committed => {
                    let host = host(&view.uri().unwrap_or_default());
                    let old = tab.host.replace(host.clone());
                    if !old.is_empty() && old != host {
                        this.spare_processes.set(true); // Another site means another process.
                    }
                }
                LoadEvent::Finished => {
                    tab.page.set_loading(false);
                    this.record(&tab, view);
                }
                _ => {}
            }
            this.apply_filters(&tab);
            this.refresh();
        }));
        view.connect_web_process_terminated(on!(|this, tab, _, _| {
            this.sleep(&tab);
            let retry = gtk::Button::builder().label("Reload").halign(gtk::Align::Center).build();
            retry.connect_clicked(clone!(
                #[weak]
                this,
                #[weak]
                tab,
                move |_| this.wake(&tab)
            ));
            let status = adw::StatusPage::builder()
                .icon_name("computer-fail-symbolic")
                .title("This page crashed")
                .child(&retry)
                .build();
            tab.bin.set_child(Some(&status));
            this.refresh();
        }));
        view.connect_create(on!(None, |this, tab, view, _| {
            let new = this.add_tab("", "", Some(&tab.page));
            let child = this.make_view(&new, Some(view));
            this.ui.tab_view.set_selected_page(&new.page);
            Some(child.upcast())
        }));
        view.connect_close(on!(|this, tab, _| this.ui.tab_view.close_page(&tab.page)));
        view.connect_decide_policy(on!(false, |this, tab, _, decision, kind| {
            let _ = tab;
            this.decide(decision, kind)
        }));
        view.connect_permission_request(on!(false, |this, tab, _, request| {
            dialogs::permission(&this, &tab.uri(), request);
            true
        }));
        view.connect_enter_fullscreen(on!(false, |this, tab, _| {
            let _ = tab;
            this.ui.toolbar.set_reveal_top_bars(false);
            false
        }));
        view.connect_leave_fullscreen(on!(false, |this, tab, _| {
            let _ = tab;
            this.ui.toolbar.set_reveal_top_bars(true);
            false
        }));
        view.connect_mouse_target_changed(on!(|this, tab, _, target, _| {
            let _ = tab;
            let link = target.link_uri();
            this.ui.link.set_visible(link.is_some());
            this.ui.link.set_text(&link.unwrap_or_default())
        }));
    }

    /// Returns whether the decision was made here; otherwise WebKit's default applies.
    fn decide(self: &Rc<Self>, decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
        if kind == PolicyDecisionType::NavigationAction {
            let action = decision.downcast_ref::<NavigationPolicyDecision>().and_then(|d| d.navigation_action());
            let Some(action) = action else { return false };
            let Some(uri) = action.request().and_then(|r| r.uri()) else { return false };
            let scheme = uri.split(':').next().unwrap_or_default();
            if action.is_user_gesture() && ["mailto", "tel", "magnet"].contains(&scheme) {
                gtk::UriLauncher::new(&uri).launch(Some(&self.window), gio::Cancellable::NONE, |_| {});
                decision.ignore();
                return true;
            }
            let ctrl = action.modifiers() & gdk::ModifierType::CONTROL_MASK.bits() != 0;
            let link = action.navigation_type() == webkit6::NavigationType::LinkClicked;
            if link && (action.mouse_button() == gdk::BUTTON_MIDDLE || ctrl) {
                self.open(&uri, false);
                decision.ignore();
                return true;
            }
        } else if kind == PolicyDecisionType::Response
            && let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>()
        {
            let attachment = response
                .response()
                .and_then(|r| r.http_headers())
                .and_then(|h| h.one("Content-Disposition"))
                .is_some_and(|d| d.trim_start().to_lowercase().starts_with("attachment"));
            if response.is_main_frame_main_resource() && (attachment || !response.is_mime_type_supported()) {
                decision.download();
                return true;
            }
        }
        false
    }

    fn record(&self, tab: &Tab, view: &WebView) {
        let uri = view.uri().unwrap_or_default();
        // Single-page sites change address without loading; their title change is the visit.
        if uri.starts_with("http") && !view.is_loading() && *tab.recorded.borrow() != uri {
            tab.recorded.replace(uri.to_string());
            let _ = self.store.visit(&uri, &view.title().unwrap_or_default());
        }
    }

    // ---- Ad blocking ----

    fn apply_filters(&self, tab: &Tab) {
        let view = tab.view.borrow();
        let Some(view) = &*view else { return };
        let on = !self.store.is_unblocked(&host(&view.uri().unwrap_or_default()));
        if tab.blocking.replace(Some(on)) == Some(on) {
            return;
        }
        let Some(content) = view.user_content_manager() else { return };
        content.remove_all_filters();
        if on {
            self.blocker.filters.borrow().iter().for_each(|f| content.add_filter(f));
        }
    }

    async fn update_filters(&self, force: bool) {
        if !force && !self.blocker.is_stale() {
            return;
        }
        let first_run = self.blocker.filters.borrow().is_empty();
        match self.blocker.update().await {
            Ok(()) => {
                for tab in self.tabs.borrow().iter() {
                    tab.blocking.set(None);
                    self.apply_filters(tab);
                }
                if first_run || force {
                    self.toast("Ad blocker is ready");
                }
            }
            Err(e) if first_run || force => self.toast(&format!("Could not update the ad blocker: {e:#}")),
            Err(_) => {} // The previous filters keep working; the next start tries again.
        }
    }

    fn toggle_blocking(&self) {
        let Some(tab) = self.current() else { return };
        let host = host(&tab.uri());
        if host.is_empty() {
            return;
        }
        let _ = self.store.set_unblocked(&host, !self.store.is_unblocked(&host));
        self.apply_filters(&tab);
        if let Some(view) = &*tab.view.borrow() {
            view.reload();
        }
        self.refresh();
    }

    // ---- Passwords ----

    fn page_message(self: &Rc<Self>, tab: &Rc<Tab>, message: Value) {
        let text = |key: &str| message[key].as_str().unwrap_or_default().to_string();
        match message["type"].as_str() {
            Some("edited") => tab.edited.set(true),
            Some("login-form") => {
                tab.login_form.set(true);
                self.refresh();
            }
            Some("save-login") => {
                let Some(origin) = passwords::origin(&text("url")) else { return };
                let login = Login { origin, username: text("username"), password: text("password") };
                let this = self.clone();
                glib::spawn_future_local(async move { this.offer_to_save(login).await });
            }
            _ => {}
        }
    }

    async fn offer_to_save(self: Rc<Self>, login: Login) {
        let known = passwords::find(&login.origin).await.unwrap_or_default();
        if known.iter().any(|k| k.username == login.username && k.password == login.password) {
            return;
        }
        let toast = adw::Toast::builder()
            .title(format!("Save password for {} on {}?", login.username, host(&login.origin)))
            .use_markup(false)
            .button_label("Save")
            .timeout(20)
            .build();
        let login = Rc::new(login);
        toast.connect_button_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                let login = login.clone();
                glib::spawn_future_local(async move {
                    if let Err(e) = passwords::save(&login).await {
                        this.toast(&format!("{e:#}"));
                    }
                });
            }
        ));
        self.ui.toasts.add_toast(toast);
    }

    async fn fill_password(self: Rc<Self>) {
        let Some(view) = self.current_view() else { return };
        let Some(origin) = passwords::origin(&view.uri().unwrap_or_default()) else { return };
        match passwords::find(&origin).await {
            Ok(logins) if logins.is_empty() => self.toast(&format!("No saved passwords for {}", host(&origin))),
            Ok(mut logins) if logins.len() == 1 => {
                fill(&view, &logins.remove(0)).await;
            }
            Ok(logins) => dialogs::choose_login(&self.ui.key, view, logins),
            Err(e) => self.toast(&format!("Cannot read the system keyring: {e:#}")),
        }
    }

    // ---- Downloads ----

    fn download(self: &Rc<Self>, download: &Download) {
        let failed = Rc::new(Cell::new(false));
        download.connect_decide_destination(|download, suggested| {
            let folder = glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(glib::home_dir);
            download.set_destination(&free_path(&folder, suggested).to_string_lossy());
            true
        });
        download.connect_failed(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            failed,
            move |_, error| {
                failed.set(true);
                this.toast(&format!("Download failed: {}", error.message()));
            }
        ));
        download.connect_finished(clone!(
            #[weak(rename_to = this)]
            self,
            move |download| {
                let Some(path) = download.destination().filter(|_| !failed.get()) else { return };
                let name = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned();
                let toast = adw::Toast::builder()
                    .title(format!("Downloaded {name}"))
                    .use_markup(false)
                    .button_label("Show")
                    .build();
                toast.connect_button_clicked(move |_| {
                    let file = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
                    file.open_containing_folder(gtk::Window::NONE, gio::Cancellable::NONE, |_| {});
                });
                this.ui.toasts.add_toast(toast);
            }
        ));
    }

    // ---- Session ----

    fn save_session(&self) {
        let pages = self.ui.tab_view.pages();
        let tabs: Vec<_> = (0..pages.n_items())
            .filter_map(|i| self.tab_of(&pages.item(i)?.downcast().ok()?))
            .filter(|t| !t.uri().is_empty())
            .collect();
        let selected = self.ui.tab_view.selected_page();
        let json = json!({
            "selected": tabs.iter().position(|t| Some(&t.page) == selected.as_ref()),
            "tabs": tabs.iter().map(|t| json!({"uri": t.uri(), "title": t.page.title().as_str(), "pinned": t.page.is_pinned()})).collect::<Vec<_>>(),
        });
        // Write, then rename: a crash midway must not lose the previous session.
        let path = self.data_dir.join("session.json");
        let new = self.data_dir.join("session.json.new");
        if std::fs::write(&new, json.to_string()).is_ok() {
            let _ = std::fs::rename(new, path);
        }
    }

    fn restore_session(self: &Rc<Self>) {
        // Links passed on the command line may already have opened tabs.
        let already_open = self.ui.tab_view.n_pages() > 0;
        let json = std::fs::read(self.data_dir.join("session.json")).unwrap_or_default();
        let json: Value = serde_json::from_slice(&json).unwrap_or_default();
        let tabs = json["tabs"].as_array().into_iter().flatten().map(|t| {
            let tab = self.add_tab(t["uri"].as_str().unwrap_or_default(), t["title"].as_str().unwrap_or_default(), None);
            self.ui.tab_view.set_page_pinned(&tab.page, t["pinned"] == true);
            tab
        });
        let tabs: Vec<_> = tabs.collect();
        if already_open {
            return self.selected();
        }
        match tabs.get(json["selected"].as_u64().unwrap_or(0) as usize) {
            Some(tab) => {
                self.ui.tab_view.set_selected_page(&tab.page);
                self.selected();
            }
            None => self.open("", true),
        }
    }

    // ---- Interface ----

    pub fn toast(&self, text: &str) {
        self.ui.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    /// Runs whenever another tab comes to the front.
    fn selected(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        self.wake(&tab);
        // Idle time counts from leaving a tab, not from opening it.
        if let Some(left) = self.front.replace(Rc::downgrade(&tab)).upgrade() {
            left.last_used.set(Instant::now());
        }
        tab.last_used.set(Instant::now());
        self.ui.find.set_search_mode(false);
        self.ui.suggestions.popdown();
        self.refresh();
        self.set_address(&tab.uri());
        match &*tab.view.borrow() {
            Some(view) => view.grab_focus(),
            None => self.ui.entry.grab_focus(),
        };
    }

    fn set_address(&self, uri: &str) {
        self.ui.updating.set(true);
        self.ui.entry.set_text(uri);
        self.ui.updating.set(false);
        self.ui.typed.set(false);
    }

    /// Makes the toolbar match the current tab.
    fn refresh(&self) {
        let Some(tab) = self.current() else { return };
        let view = tab.view.borrow();
        let view = view.as_ref();
        let uri = tab.uri();
        let ui = &self.ui;
        if !ui.typed.get() && ui.entry.text() != uri {
            self.set_address(&uri);
        }
        let loading = view.is_some_and(|v| v.is_loading());
        ui.entry.set_progress_fraction(if loading { view.map_or(0.0, |v| v.estimated_load_progress()) } else { 0.0 });
        ui.back.set_sensitive(view.is_some_and(|v| v.can_go_back()));
        ui.forward.set_sensitive(view.is_some_and(|v| v.can_go_forward()));
        ui.reload.set_sensitive(view.is_some());
        ui.reload.set_icon_name(if loading { "process-stop-symbolic" } else { "view-refresh-symbolic" });
        ui.key.set_visible(tab.login_form.get());
        ui.star.set_sensitive(!uri.is_empty());
        let host = host(&uri);
        let blocking = !self.store.is_unblocked(&host);
        ui.shield.set_sensitive(!host.is_empty());
        ui.shield.set_css_classes(if blocking { &["flat", "accent"] } else { &["flat"] });
        ui.shield.set_icon_name(if blocking { "security-high-symbolic" } else { "security-low-symbolic" });
        ui.shield.set_tooltip_text(Some(if blocking {
            "Blocking ads. Click to allow them on this site"
        } else {
            "Ads are allowed on this site. Click to block them"
        }));
        self.window.set_title(Some(&format!("{} — R3DBrowser", tab.page.title())));
    }

    fn suggest(&self) {
        let ui = &self.ui;
        let text = ui.entry.text();
        ui.suggestion_list.remove_all();
        let found = if text.trim().is_empty() { vec![] } else { self.store.suggest(text.trim()).unwrap_or_default() };
        for item in &found {
            ui.suggestion_list.append(&dialogs::link_row(item));
        }
        if found.is_empty() {
            ui.suggestions.popdown();
        } else {
            ui.suggestion_list.unselect_all();
            ui.suggestions.set_size_request(ui.entry.width(), -1);
            ui.suggestions.popup();
        }
    }

    fn connect_ui(self: &Rc<Self>) {
        let ui = &self.ui;
        macro_rules! on {
            (|$this:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak(rename_to = $this)] self, move |$($arg),*| { $body; })
            };
        }
        ui.tab_view.connect_selected_page_notify(on!(|this, _| this.selected()));
        ui.tab_view.connect_close_page(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |tab_view, page| {
                if let Some(tab) = this.tab_of(page) {
                    if !tab.uri().is_empty() {
                        this.closed.borrow_mut().push(tab.uri());
                    }
                    this.tabs.borrow_mut().retain(|t| t.page != *page);
                    this.spare_processes.set(true);
                }
                tab_view.close_page_finish(page, true);
                if tab_view.n_pages() == 0 {
                    this.window.close();
                }
                glib::Propagation::Stop
            }
        ));
        let menu = gio::Menu::new();
        menu.append(Some("Pin or Unpin (Pinned Tabs Never Sleep)"), Some("win.pin-tab"));
        ui.tab_view.set_menu_model(Some(&menu));
        ui.tab_view.connect_setup_menu(on!(|this, _, page| if let Some(tab) = page.and_then(|p| this.tab_of(p)) {
            this.menu_tab.replace(Rc::downgrade(&tab));
        }));
        ui.back.connect_clicked(on!(|this, _| this.with_view(|v| v.go_back())));
        ui.forward.connect_clicked(on!(|this, _| this.with_view(|v| v.go_forward())));
        ui.reload.connect_clicked(on!(|this, _| this.with_view(|v| {
            if v.is_loading() { v.stop_loading() } else { v.reload() }
        })));
        ui.shield.connect_clicked(on!(|this, _| this.toggle_blocking()));
        ui.star.connect_clicked(on!(|this, _| this.toggle_bookmark()));
        ui.key.connect_clicked(on!(|this, _| glib::spawn_future_local(this.fill_password())));

        ui.entry.connect_activate(on!(|this, entry| {
            let row = this.ui.suggestion_list.selected_row().filter(|_| this.ui.suggestions.is_visible());
            match row {
                Some(row) => this.navigate(&row.widget_name()),
                None => this.navigate(&entry.text()),
            }
        }));
        ui.entry.connect_changed(on!(|this, _| if !this.ui.updating.get() {
            this.ui.typed.set(true);
            this.suggest()
        }));
        ui.suggestion_list.connect_row_activated(on!(|this, _, row| this.navigate(&row.widget_name())));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                let (list, popover) = (&this.ui.suggestion_list, &this.ui.suggestions);
                let step = match key {
                    gdk::Key::Down => 1,
                    gdk::Key::Up => -1,
                    gdk::Key::Escape => {
                        popover.popdown();
                        this.set_address(&this.current().map(|t| t.uri()).unwrap_or_default());
                        this.with_view(|v| {
                            v.grab_focus();
                        });
                        return glib::Propagation::Stop;
                    }
                    _ => return glib::Propagation::Proceed,
                };
                if popover.is_visible() {
                    let index = list.selected_row().map_or(-1, |r| r.index()) + step;
                    list.select_row(list.row_at_index(index).as_ref());
                }
                glib::Propagation::Stop
            }
        ));
        ui.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(on!(|this, _| this.ui.suggestions.popdown()));
        ui.entry.add_controller(focus);

        let options = webkit6::FindOptions::CASE_INSENSITIVE | webkit6::FindOptions::WRAP_AROUND;
        let find = move |view: &WebView, step: fn(&webkit6::FindController)| {
            if let Some(finder) = view.find_controller() {
                step(&finder);
            }
        };
        ui.find_entry.connect_search_changed(on!(|this, entry| this.with_view(|v| {
            if let Some(finder) = v.find_controller() {
                finder.search(&entry.text(), options.bits(), u32::MAX);
            }
        })));
        ui.find_entry.connect_activate(on!(|this, _| this.with_view(|v| find(v, |f| f.search_next()))));
        ui.find_entry.connect_next_match(on!(|this, _| this.with_view(|v| find(v, |f| f.search_next()))));
        ui.find_entry.connect_previous_match(on!(|this, _| this.with_view(|v| find(v, |f| f.search_previous()))));
        ui.find.connect_search_mode_enabled_notify(on!(|this, bar| if !bar.is_search_mode() {
            this.with_view(|v| find(v, |f| f.search_finish()))
        }));

        self.window.connect_close_request(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                this.save_session();
                this.ui.suggestions.unparent();
                glib::Propagation::Proceed
            }
        ));
    }

    fn with_view(&self, f: impl FnOnce(&WebView)) {
        if let Some(view) = self.current_view() {
            f(&view);
        }
    }

    fn toggle_bookmark(&self) {
        let Some(tab) = self.current().filter(|t| !t.uri().is_empty()) else { return };
        match self.store.toggle_bookmark(&tab.uri(), &tab.page.title()) {
            Ok(true) => self.toast("Bookmark added"),
            Ok(false) => self.toast("Bookmark removed"),
            Err(e) => self.toast(&format!("Could not save the bookmark: {e:#}")),
        }
    }

    fn add_actions(self: &Rc<Self>, app: &adw::Application) {
        let add = |name: &str, keys: &[&str], run: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(clone!(
                #[weak(rename_to = this)]
                self,
                move |_, _| run(&this)
            ));
            self.window.add_action(&action);
            app.set_accels_for_action(&format!("win.{name}"), keys);
        };
        add("new-tab", &["<Ctrl>t"], |b| b.open("", true));
        add("close-tab", &["<Ctrl>w"], |b| {
            if let Some(tab) = b.current() {
                b.ui.tab_view.close_page(&tab.page);
            }
        });
        add("pin-tab", &[], |b| {
            if let Some(tab) = b.menu_tab.borrow().upgrade() {
                b.ui.tab_view.set_page_pinned(&tab.page, !tab.page.is_pinned());
            }
        });
        add("reopen-tab", &["<Ctrl><Shift>t"], |b| {
            let uri = b.closed.borrow_mut().pop();
            if let Some(uri) = uri {
                b.open(&uri, true);
            }
        });
        add("address", &["<Ctrl>l", "F6"], |b| {
            b.ui.entry.grab_focus();
        });
        add("back", &["<Alt>Left"], |b| b.with_view(|v| v.go_back()));
        add("forward", &["<Alt>Right"], |b| b.with_view(|v| v.go_forward()));
        add("reload", &["<Ctrl>r", "F5"], |b| b.with_view(|v| v.reload()));
        add("find", &["<Ctrl>f"], |b| {
            b.ui.find.set_search_mode(true);
            b.ui.find_entry.grab_focus();
        });
        add("bookmark", &["<Ctrl>d"], |b| b.toggle_bookmark());
        add("bookmarks", &["<Ctrl><Shift>o"], dialogs::bookmarks);
        add("import", &[], dialogs::import);
        add("update-filters", &[], |b| {
            let b = b.clone();
            glib::spawn_future_local(async move { b.update_filters(true).await });
        });
        add("zoom-in", &["<Ctrl>plus", "<Ctrl>equal"], |b| b.with_view(|v| v.set_zoom_level(v.zoom_level() * 1.1)));
        add("zoom-out", &["<Ctrl>minus"], |b| b.with_view(|v| v.set_zoom_level(v.zoom_level() / 1.1)));
        add("zoom-reset", &["<Ctrl>0"], |b| b.with_view(|v| v.set_zoom_level(1.0)));
        add("inspect", &["F12", "<Ctrl><Shift>i"], |b| {
            b.with_view(|v| {
                if let Some(inspector) = v.inspector() {
                    inspector.show();
                }
            })
        });
    }
}

impl Ui {
    fn new() -> Self {
        let tab_view = adw::TabView::new();
        let back = button("go-previous-symbolic", "Back");
        let forward = button("go-next-symbolic", "Forward");
        let reload = button("view-refresh-symbolic", "Reload");
        let key = button("dialog-password-symbolic", "Fill in a saved password");
        let star = button("bookmark-new-symbolic", "Bookmark this page");
        let shield = button("security-high-symbolic", "");
        let new_tab = button("tab-new-symbolic", "New tab");
        new_tab.set_action_name(Some("win.new-tab"));
        let entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Search or enter address")
            .input_purpose(gtk::InputPurpose::Url)
            .css_classes(["address"])
            .build();

        let menu = gio::Menu::new();
        for (label, action) in [
            ("Bookmarks", "win.bookmarks"),
            ("Find in Page", "win.find"),
            ("Reopen Closed Tab", "win.reopen-tab"),
            ("Import from Another Browser…", "win.import"),
            ("Update Ad Blocker", "win.update-filters"),
            ("Developer Tools", "win.inspect"),
        ] {
            menu.append(Some(label), Some(action));
        }
        let menu = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).primary(true).build();

        let header = adw::HeaderBar::builder().title_widget(&entry).build();
        header.pack_start(&back);
        header.pack_start(&forward);
        header.pack_start(&reload);
        header.pack_end(&menu);
        header.pack_end(&new_tab);
        header.pack_end(&shield);
        header.pack_end(&star);
        header.pack_end(&key);

        let suggestion_list = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
        let suggestions =
            gtk::Popover::builder().autohide(false).has_arrow(false).can_focus(false).child(&suggestion_list).build();
        suggestions.set_parent(&entry);

        let find_entry = gtk::SearchEntry::new();
        let find = gtk::SearchBar::builder().child(&find_entry).show_close_button(true).build();
        find.connect_entry(&find_entry);

        let link = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .ellipsize(pango::EllipsizeMode::Middle)
            .css_classes(["osd", "caption"])
            .can_target(false)
            .visible(false)
            .build();
        let overlay = gtk::Overlay::builder().child(&tab_view).build();
        overlay.add_overlay(&link);

        let toolbar = adw::ToolbarView::builder().content(&overlay).build();
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&adw::TabBar::builder().view(&tab_view).build());
        toolbar.add_top_bar(&find);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&toolbar));
        Self {
            tab_view, toolbar, toasts, back, forward, reload, entry, updating: Cell::default(), typed: Cell::default(), suggestions,
            suggestion_list, key, star, shield, find, find_entry, link,
        }
    }
}

pub async fn fill(view: &WebView, login: &Login) -> bool {
    let args = glib::VariantDict::new(None);
    args.insert("url", &login.origin);
    args.insert("username", &login.username);
    args.insert("password", &login.password);
    view.call_async_javascript_function_future(include_str!("fill.js"), Some(&args.end()), Some(WORLD), None)
        .await
        .is_ok_and(|filled| filled.to_boolean())
}

fn host(uri: &str) -> String {
    let uri = glib::Uri::parse(uri, glib::UriFlags::NONE).ok();
    uri.filter(|u| u.scheme().starts_with("http")).and_then(|u| u.host()).unwrap_or_default().to_lowercase()
}

/// Turns address bar text into something to load: an address if it looks like one, else a search.
fn to_uri(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    if ["http://", "https://", "file://", "about:"].iter().any(|s| lower.starts_with(s)) {
        return Some(text.into());
    }
    let authority = lower.split(['/', '?', '#']).next().unwrap_or_default();
    let name = authority.rsplit_once(':').map_or(authority, |(name, port)| {
        if port.parse::<u16>().is_ok() { name } else { authority }
    });
    let is_ip = name.parse::<std::net::Ipv4Addr>().is_ok() || name.starts_with('[');
    if !text.contains(char::is_whitespace) {
        if name == "localhost" || is_ip {
            return Some(format!("http://{text}"));
        }
        let top = name.rsplit('.').next().unwrap_or_default();
        let is_domain = name.contains('.')
            && !name.starts_with('.')
            && top.len() > 1
            && top.chars().all(|c| c.is_alphabetic() || c == '-' || top.starts_with("xn--"))
            && !name.contains([':', '@', '(']);
        if is_domain {
            return Some(format!("https://{text}"));
        }
    }
    Some(format!("{SEARCH}{}", glib::Uri::escape_string(text, None, false)))
}

/// A path in `folder` that does not exist yet, using only the last component of `name`.
fn free_path(folder: &Path, name: &str) -> PathBuf {
    let name = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or("download");
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    (0..)
        .map(|i| folder.join(if i == 0 { name.into() } else { format!("{stem} ({i}){extension}") }))
        .find(|p| !p.exists())
        .expect("infinite iterator")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{Cookie, Data};

    #[test]
    fn address_bar() {
        for (text, uri) in [
            ("example.com", "https://example.com"),
            ("example.com:8443/a?b=c d", "https://duckduckgo.com/?q=example.com%3A8443%2Fa%3Fb%3Dc%20d"),
            ("example.com:8443/a", "https://example.com:8443/a"),
            ("localhost:3000", "http://localhost:3000"),
            ("127.0.0.1/x", "http://127.0.0.1/x"),
            ("HTTPS://Example.com", "HTTPS://Example.com"),
            ("rust lang", "https://duckduckgo.com/?q=rust%20lang"),
            ("3.14", "https://duckduckgo.com/?q=3.14"),
            ("me@example.com", "https://duckduckgo.com/?q=me%40example.com"),
            ("javascript:alert(1)", "https://duckduckgo.com/?q=javascript%3Aalert%281%29"),
        ] {
            assert_eq!(to_uri(text).as_deref(), Some(uri), "{text}");
        }
        assert_eq!(to_uri("  "), None);
    }

    #[test]
    fn downloads_stay_in_their_folder_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        assert_eq!(free_path(dir.path(), "a.txt"), dir.path().join("a (1).txt"));
        assert_eq!(free_path(dir.path(), "../../.bashrc"), dir.path().join(".bashrc"));
        assert_eq!(free_path(dir.path(), ".."), dir.path().join("download"));
    }

    const PAGE: &str = r#"<!doctype html><title>Shop</title>
        <img src="/adbanner/1.png"><img src="/photo.png"><div id="sponsor">ad</div>
        <form><input type="text" name="u"><input type="password" name="p"></form>
        <div style="height:5000px"></div>"#;

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    /// Counts the WebKit page processes descending from this one.
    fn page_processes() -> usize {
        let mut parents = std::collections::HashMap::new();
        let mut pages = vec![];
        for pid in std::fs::read_dir("/proc").unwrap().flatten().filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok()) {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let Some((name, rest)) = stat.rsplit_once(')') else { continue };
            parents.insert(pid, rest.split(' ').nth(2).unwrap().parse::<u32>().unwrap());
            if name.contains("WebKitWebProces") {
                pages.push(pid);
            }
        }
        let ours = |pid: &&u32| std::iter::successors(Some(**pid), |p| parents.get(p).copied()).any(|p| p == std::process::id());
        pages.iter().filter(ours).count()
    }

    async fn js(view: &WebView, script: &str) -> String {
        view.evaluate_javascript_future(script, None, None).await.unwrap().to_str().into()
    }

    /// Needs a display, so it only runs on request: see README.md.
    #[gtk::test]
    #[ignore]
    fn real_pages() {
        let data = tempfile::tempdir().unwrap();
        adw::init().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();

        let requests: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let server = soup::Server::builder().build();
        server.add_handler(None, {
            let requests = requests.clone();
            move |_, message, path, _| {
                let cookie = message.request_headers().and_then(|h| h.one("Cookie")).unwrap_or_default();
                requests.borrow_mut().push((path.into(), cookie.into()));
                message.set_status(200, None);
                message.set_response(Some("text/html"), soup::MemoryUse::Copy, PAGE.as_bytes());
            }
        });
        server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
        let base = format!("http://127.0.0.1:{}", server.uris()[0].port());
        let hits = |path: &str| requests.borrow().iter().filter(|r| r.0 == path).count();

        glib::MainContext::default().block_on(async {
            let dir = data.path().to_path_buf();
            let blocker = Blocker::new(dir.join("filters"));
            blocker.install(vec!["/adbanner/*$image\n###sponsor\nother.test#@#body\n".into()]).await.unwrap();
            let browser = Browser::new(&app, &dir);
            browser.window.present();
            until("the first tab", || browser.current().is_some()).await;
            assert!(browser.current_view().is_none(), "a blank tab must not start a web process");

            let cookie = |name: &str, expires| Cookie {
                domain: "127.0.0.1".into(), name: name.into(), value: "v".into(), path: "/".into(), expires,
                secure: false, http_only: true, same_site: 1,
            };
            let data = Data { cookies: vec![cookie("new", Some(4_000_000_000)), cookie("old", Some(1))], ..Data::default() };
            assert_eq!(dialogs::apply(&browser, data).await, "1 cookies");

            // Blocking, element hiding and cookies.
            browser.navigate(&format!("{base}/one"));
            let tab = browser.current().unwrap();
            let view = browser.current_view().unwrap();
            until("the page", || !view.is_loading() && hits("/photo.png") == 1).await;
            assert_eq!(hits("/adbanner/1.png"), 0, "the ad was requested");
            assert_eq!(js(&view, "getComputedStyle(sponsor).display").await, "none");
            assert_eq!(requests.borrow().iter().find(|r| r.0 == "/one").unwrap().1, "new=v");

            // Filling a login, but never on another origin.
            until("the login form", || tab.login_form.get()).await;
            let mut login = Login { origin: "https://evil.test".into(), username: "me".into(), password: "pw\"'".into() };
            assert!(!fill(&view, &login).await);
            assert_eq!(js(&view, "document.forms[0].p.value").await, "");
            login.origin = base.clone();
            assert!(fill(&view, &login).await);
            assert_eq!(js(&view, "document.forms[0].u.value + document.forms[0].p.value").await, "mepw\"'");
            assert_eq!(js(&view, "typeof window.webkit?.messageHandlers?.r3dbrowser").await, "undefined", "pages can reach our handler");

            // The address bar follows the page even while focused, unless the user is typing.
            browser.ui.entry.grab_focus();
            js(&view, "history.pushState(0, '', '/moved')").await;
            until("the address to follow", || browser.ui.entry.text().ends_with("/moved")).await;
            browser.ui.entry.set_text("half-typed");
            js(&view, "history.pushState(0, '', '/one')").await;
            glib::timeout_future(Duration::from_millis(200)).await;
            assert_eq!(browser.ui.entry.text(), "half-typed");

            // Allowing ads on one site.
            browser.toggle_blocking();
            until("the ad", || hits("/adbanner/1.png") == 1).await;
            until("the reload", || !view.is_loading()).await;
            assert_eq!(js(&view, "getComputedStyle(sponsor).display").await, "block");
            browser.toggle_blocking();

            // Sleeping keeps history and scroll position, and spares tabs with typed text.
            browser.navigate(&format!("{base}/two"));
            until("page two", || !view.is_loading() && view.uri().unwrap().ends_with("/two")).await;
            js(&view, "scrollTo(0, 1200)").await;
            glib::timeout_future(Duration::from_millis(500)).await;
            let weak = view.downgrade();
            drop(view);
            browser.open("", true);
            tab.edited.set(true);
            let now = Duration::ZERO;
            browser.sleep_idle_tabs(now, now);
            assert!(tab.view.borrow().is_some(), "a tab with typed text was put to sleep");
            tab.edited.set(false);
            browser.ui.tab_view.set_page_pinned(&tab.page, true);
            browser.sleep_idle_tabs(now, now);
            assert!(tab.view.borrow().is_some(), "a pinned tab was put to sleep");
            browser.ui.tab_view.set_page_pinned(&tab.page, false);
            assert!(tab.last_used.get().elapsed() < Duration::from_secs(1), "idle time must start on leaving the tab");
            browser.sleep_idle_tabs(Duration::from_secs(60), now);
            assert!(tab.view.borrow().is_some(), "the tab used last sleeps later than the others");
            browser.sleep_idle_tabs(now, now);
            assert!(tab.view.borrow().is_none());
            until("the view to be freed", || weak.upgrade().is_none()).await;
            browser.free_spare_processes();
            until("its process to end", || page_processes() <= 1).await; // WebKit keeps one ready.
            browser.ui.tab_view.set_selected_page(&tab.page);
            let view = tab.view.borrow().clone().expect("selecting a sleeping tab wakes it");
            until("the tab to wake", || !view.is_loading() && view.uri().is_some_and(|u| u.ends_with("/two"))).await;
            assert!(view.can_go_back());
            glib::timeout_future(Duration::from_millis(500)).await;
            assert_eq!(js(&view, "scrollY").await, "1200");

            // Moving on to another site must not leave the old one's process behind.
            browser.navigate(&format!("{}/other", base.replace("127.0.0.1", "localhost")));
            until("the other site", || !view.is_loading() && view.uri().unwrap().ends_with("/other")).await;
            assert!(page_processes() > 2, "expected WebKit to hoard processes; is the workaround still needed?");
            browser.free_spare_processes();
            until("the old process to end", || page_processes() <= 2).await;
            view.go_back();
            until("going back", || !view.is_loading() && view.uri().unwrap().ends_with("/two")).await;

            // The session and history are on disk.
            browser.save_session();
            let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("session.json")).unwrap()).unwrap();
            assert_eq!(saved["tabs"], json!([{"uri": format!("{base}/two"), "title": "Shop", "pinned": false}]));
            assert_eq!(browser.store.suggest("/one").unwrap().len(), 1);

            // A link that starts the browser waits for the filters.
            let (ads, photos) = (hits("/adbanner/1.png"), hits("/photo.png"));
            let browser = Browser::new(&app, &dir);
            browser.open(&format!("{base}/link"), true);
            until("the link to load", || hits("/photo.png") > photos).await;
            assert_eq!(hits("/adbanner/1.png"), ads, "a page loaded before the filters");
        });
    }
}
