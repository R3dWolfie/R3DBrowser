//! The window: tabs, address bar, and everything that hooks into a page.
#[path = "agent/mod.rs"]
pub(crate) mod agent;

use crate::actions::ACTIONS;
use crate::app::App;
use crate::passwords::{self, Login};
use crate::settings::Startup;
use crate::{dialogs, extensions};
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
    Download, LoadEvent, NavigationPolicyDecision, NetworkSession,
    PolicyDecision, PolicyDecisionType, ResponsePolicyDecision, UserContentInjectedFrames, UserContentManager,
    UserScript, UserScriptInjectionTime, UserStyleLevel, UserStyleSheet, WebView, WebViewSessionState,
};

/// Isolated script world, so pages cannot reach the password code.
const WORLD: &str = "r3dbrowser";

/// One window.
pub struct Browser {
    pub app: Rc<App>,
    pub window: adw::ApplicationWindow,
    /// Nothing done in a private window is remembered.
    pub private: bool,
    pub session: NetworkSession,
    pub(crate) tabs: RefCell<Vec<Rc<Tab>>>,
    pub(crate) extension_bar: gtk::Box,
    closed: RefCell<Vec<String>>,
    /// The tab in front, to note when the user leaves it.
    front: RefCell<Weak<Tab>>,
    /// The tab whose context menu is open.
    menu_tab: RefCell<Weak<Tab>>,
    ui: Ui,
}

struct Ui {
    tab_view: adw::TabView,
    header: adw::HeaderBar,
    toolbar: adw::ToolbarView,
    toasts: adw::ToastOverlay,
    back: gtk::Button,
    forward: gtk::Button,
    reload: gtk::Button,
    home: gtk::Button,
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
    agent_bar: adw::Banner,
}

pub struct Tab {
    control: RefCell<Option<Rc<agent::Control>>>,
    pub(crate) id: u32,
    pub(crate) extension: RefCell<Option<String>>,
    pub(crate) page: adw::TabPage,
    bin: adw::Bin,
    /// `None` while the tab sleeps or has nothing loaded yet; such tabs have no web process.
    pub(crate) view: RefCell<Option<WebView>>,
    asleep: RefCell<Asleep>,
    last_used: Cell<Instant>,
    edited: Cell<bool>,
    login_form: Cell<bool>,
    recorded: RefCell<String>,
    host: RefCell<String>,
    /// Whether ad blocking is on in `view`; `None` if its filters need to be set again.
    blocking: Cell<Option<bool>>,
    /// The site whose hiding rules `view` has, and those rules.
    hiding: RefCell<Option<(String, UserStyleSheet)>>,
}

#[derive(Default)]
struct Asleep {
    uri: String,
    state: Option<glib::Bytes>,
}

impl Tab {
    #[cfg(test)]
    pub(crate) fn mark_controlled(&self) {
        self.control.replace(Some(Rc::new(agent::Control::new(1, 1, webkit6::WebContext::new()))));
    }

    pub(crate) fn controlled(&self) -> bool {
        self.control.borrow().is_some()
    }

    pub(crate) fn uri(&self) -> String {
        let view = self.view.borrow().clone();
        match view {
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
    pub fn new(app: &Rc<App>, private: bool) -> Rc<Self> {
        let ui = Ui::new();
        let window = adw::ApplicationWindow::builder()
            .application(&app.gtk)
            .title("R3DBrowser")
            .default_width(1200)
            .default_height(800)
            .content(&ui.toasts)
            .build();
        if private {
            window.add_css_class("private");
        }
        let extension_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        if !private { ui.header.pack_end(&extension_bar); }
        let this = Rc::new(Self {
            extension_bar,
            app: app.clone(),
            window,
            private,
            session: if private { NetworkSession::new_ephemeral() } else { app.session.clone() },
            tabs: RefCell::default(),
            closed: RefCell::default(),
            front: RefCell::default(),
            menu_tab: RefCell::default(),
            ui,
        });
        this.connect_ui();
        agent::connect_bar(&this);
        extensions::toolbar(&this);
        extensions::window_event(&this, "windows.onCreated");
        for action in ACTIONS {
            let entry = gio::SimpleAction::new(action.name, None);
            entry.connect_activate(clone!(
                #[weak]
                this,
                move |_, _| (action.run)(&this)
            ));
            this.window.add_action(&entry);
        }
        this.apply_settings();
        this.session.connect_download_started(clone!(
            #[weak]
            this,
            move |_, download| {
                // Normal windows share one session; only the window the download began in handles it.
                let view = download.web_view();
                let ours = view.is_some() && this.tabs.borrow().iter().any(|t| *t.view.borrow() == view);
                if ours || (view.is_none() && Rc::ptr_eq(&this.app.front(), &this)) {
                    this.download(download);
                }
            }
        ));
        this
    }

    pub fn apply_settings(&self) {
        self.ui.home.set_visible(self.app.settings.borrow().home_button);
        crate::privacy::apply(self);
    }

    /// Gives tabs that were at the old default zoom the new one.
    pub fn default_zoom_changed(&self, old: f64, new: f64) {
        for view in self.tabs.borrow().iter().filter_map(|t| t.view.borrow().clone()) {
            if (view.zoom_level() - old).abs() < 0.001 {
                view.set_zoom_level(new);
            }
        }
    }

    #[cfg(test)]
    pub fn loaded_tabs(&self) -> usize {
        self.tabs.borrow().iter().filter(|t| t.view.borrow().is_some()).count()
    }

    // ---- Tabs ----

    fn tab_of(&self, page: &adw::TabPage) -> Option<Rc<Tab>> {
        self.tabs.borrow().iter().find(|t| t.page == *page).cloned()
    }

    pub(crate) fn current(&self) -> Option<Rc<Tab>> {
        self.tab_of(&self.ui.tab_view.selected_page()?)
    }

    pub(crate) fn tab_view(&self) -> &adw::TabView { &self.ui.tab_view }

    pub fn current_view(&self) -> Option<WebView> {
        self.current()?.view.borrow().clone()
    }

    /// Adds a tab without loading it. It starts loading when it is first selected.
    pub(crate) fn add_tab(&self, uri: &str, title: &str, parent: Option<&adw::TabPage>) -> Rc<Tab> {
        let bin = adw::Bin::new();
        if uri.is_empty() {
            bin.set_child(Some(&new_tab_page(&self.app.logo)));
        }
        let page = self.ui.tab_view.add_page(&bin, parent);
        page.set_title(if title.is_empty() { "New Tab" } else { title });
        static NEXT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let tab = Rc::new(Tab {
            control: RefCell::default(),
            extension: RefCell::default(),
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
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
            hiding: RefCell::default(),
        });
        self.tabs.borrow_mut().push(tab.clone());
        extensions::created(self, &tab);
        tab
    }

    /// An empty address uses the approved extension or a native blank tab.
    pub fn open(self: &Rc<Self>, uri: &str, select: bool) {
        if uri.is_empty() && extensions::open_new_tab(self, select) { return; }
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
        let (Some(tab), Some(uri)) = (self.current(), to_uri(text, &self.app.settings.borrow().search)) else { return };
        self.ui.suggestions.popdown();
        self.ui.typed.set(false);
        if tab.extension.take().is_some() { tab.view.take(); }
        let view = tab.view.borrow().clone(); // Ends the borrow: `make_view` replaces the value.
        let view = view.unwrap_or_else(|| self.make_view(&tab, None));
        view.load_uri(&uri);
        view.grab_focus();
    }

    pub(crate) fn replace_tab(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str, owner: Option<String>) {
        tab.extension.replace(owner);
        tab.page.set_icon(gio::Icon::NONE);
        tab.view.take();
        tab.bin.set_child(gtk::Widget::NONE);
        tab.login_form.set(false);
        tab.asleep.replace(Asleep { uri: uri.into(), state: None });
        if uri.is_empty() {
            tab.page.set_title("New Tab");
            tab.bin.set_child(Some(&new_tab_page(&self.app.logo)));
        }
        if self.current().is_some_and(|t| t.id == tab.id) {
            self.wake(tab);
            self.refresh();
        }
    }

    fn wake(self: &Rc<Self>, tab: &Rc<Tab>) {
        if !self.app.ready.get() || tab.view.borrow().is_some() || tab.asleep.borrow().uri.is_empty() {
            return;
        }
        let Asleep { uri, state } = tab.asleep.take();
        if tab.extension.borrow().is_some() {
            if let Some(view) = extensions::tab_page(self, tab, &uri) {
                view.connect_title_notify(clone!(#[weak] tab, #[weak(rename_to = this)] self, move |view| {
                    if let Some(title) = view.title() { tab.page.set_title(&title); }
                    this.refresh();
                }));
                view.connect_is_loading_notify(clone!(#[weak(rename_to = this)] self, move |_| this.refresh()));
                tab.view.replace(Some(view.clone()));
                tab.bin.set_child(Some(&view));
            } else {
                tab.extension.take();
                tab.bin.set_child(Some(&new_tab_page(&self.app.logo)));
            }
            return;
        }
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
        self.app.spare_processes.update(|n| n + 1);
    }

    pub fn sleep_idle_tabs(&self, last_used_after: Duration, after: Duration) {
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
            let kept_awake = self.app.settings.borrow().never_sleeps(&tab.host.borrow());
            if idle && !busy && !kept_awake && !tab.edited.get() && !tab.page.is_pinned() {
                self.sleep(tab);
            }
        }
    }

    fn connect_passwords(self: &Rc<Self>, tab: &Rc<Tab>, content: &UserContentManager) {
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
    }

    fn make_view(self: &Rc<Self>, tab: &Rc<Tab>, opener: Option<&WebView>) -> WebView {
        let content = UserContentManager::new();
        if tab.control.borrow().is_none() && !agent::headless() {
            self.connect_passwords(tab, &content);
        }
        let view = WebView::builder().user_content_manager(&content).settings(&self.app.web_settings);
        let context = tab.control.borrow().as_ref().map(|c| c.context.clone());
        let view = match opener {
            Some(opener) => view.related_view(opener),
            None => view.web_context(context.as_ref().unwrap_or(&self.app.context)).network_session(&self.session),
        }
        .vexpand(true)
        .build();
        view.set_zoom_level(self.app.settings.borrow().zoom);
        tab.bin.set_child(Some(&view));
        tab.view.replace(Some(view.clone()));
        tab.blocking.set(None);
        tab.hiding.take();
        self.apply_filters(tab);
        agent::attach(tab, &view);
        self.connect_view(tab, &view);
        // An agent must not reach what extensions can, such as a password manager filling a login.
        if tab.control.borrow().is_none() {
            extensions::attach(self, tab, &view);
        }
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
            agent::indicator(&tab, view.is_playing_audio())
        }));
        view.connect_load_changed(on!(|this, tab, view, event| {
            match event {
                LoadEvent::Started => {
                    this.app.last_load.set(Instant::now());
                    tab.page.set_loading(true);
                    tab.edited.set(false);
                    tab.login_form.set(false);
                }
                LoadEvent::Committed => {
                    let host = host(&view.uri().unwrap_or_default());
                    let old = tab.host.replace(host.clone());
                    if !old.is_empty() && old != host {
                        this.app.spare_processes.update(|n| n + 1); // Another site means another process.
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
            if tab.control.borrow().is_some() { return None }
            let new = this.add_tab("", "", Some(&tab.page));
            let child = this.make_view(&new, Some(view));
            this.ui.tab_view.set_selected_page(&new.page);
            Some(child.upcast())
        }));
        view.connect_close(on!(|this, tab, _| this.ui.tab_view.close_page(&tab.page)));
        view.connect_decide_policy(on!(false, |this, tab, _, decision, kind| {
            if tab.control.borrow().is_some() && agent::blocked(decision, kind) {
                decision.ignore();
                return true;
            }
            this.decide(decision, kind)
        }));
        view.connect_permission_request(on!(false, |this, tab, _, request| {
            crate::privacy::request(&this, &tab.uri(), request);
            true
        }));
        view.connect_enter_fullscreen(on!(false, |this, tab, _| {
            if tab.control.borrow().is_some() { return true }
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
        if !self.private && uri.starts_with("http") && !view.is_loading() && *tab.recorded.borrow() != uri {
            tab.recorded.replace(uri.to_string());
            let _ = self.app.store.visit(&uri, &view.title().unwrap_or_default());
        }
    }

    // ---- Ad blocking ----

    fn apply_filters(&self, tab: &Tab) {
        if tab.extension.borrow().is_some() { return; }
        let Some(view) = tab.view.borrow().clone() else { return };
        let host = host(&view.uri().unwrap_or_default());
        let on = self.app.settings.borrow().block_ads && !self.app.store.is_unblocked(&host);
        let Some(content) = view.user_content_manager() else { return };
        let same = tab.blocking.replace(Some(on)) == Some(on);
        if !same || tab.hiding.borrow().as_ref().is_none_or(|(site, _)| *site != host) {
            if let Some((_, old)) = tab.hiding.take() {
                content.remove_style_sheet(&old);
            }
            let css = if on { self.app.blocker.hiding_css(&host) } else { String::new() };
            let (frames, level) = (UserContentInjectedFrames::TopFrame, UserStyleLevel::User);
            let sheet = UserStyleSheet::new(&css, frames, level, &[], &[]);
            if !css.is_empty() {
                content.add_style_sheet(&sheet);
            }
            tab.hiding.replace(Some((host, sheet)));
        }
        if same {
            return;
        }
        content.remove_all_filters();
        content.remove_script(&self.app.youtube_script);
        if !tab.controlled() {
            extensions::filters(self, &content);
        }
        if on {
            content.add_script(&self.app.youtube_script);
            self.app.blocker.filters.borrow().iter().for_each(|f| content.add_filter(f));
        }
        if self.app.settings.borrow().https_only && let Some(filter) = &*self.app.blocker.https_only.borrow() {
            content.add_filter(filter);
        }
    }

    pub fn reapply_filters(&self) {
        let tabs = self.tabs.borrow().clone();
        for tab in tabs {
            tab.blocking.set(None);
            self.apply_filters(&tab);
        }
    }

    fn toggle_blocking(&self) {
        let Some(tab) = self.current() else { return };
        let host = host(&tab.uri());
        if host.is_empty() {
            return;
        }
        let _ = self.app.store.set_unblocked(&host, !self.app.store.is_unblocked(&host));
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
        let settings = self.app.settings.borrow();
        let unwanted = !settings.offer_passwords || settings.never_save.contains(&login.origin);
        drop(settings);
        if self.private || unwanted {
            return;
        }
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
        if agent::headless() || self.current().is_some_and(|t| t.control.borrow().is_some()) { return }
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
        download.connect_decide_destination(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            false,
            move |download, suggested| {
                crate::preferences::decide_destination(&this, download, suggested);
                true
            }
        ));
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

    pub fn session_json(&self) -> Value {
        let pages = self.ui.tab_view.pages();
        let tabs: Vec<_> = (0..pages.n_items())
            .filter_map(|i| self.tab_of(&pages.item(i)?.downcast().ok()?))
            .filter(|t| t.extension.borrow().is_none() && !t.uri().is_empty())
            .collect();
        let selected = self.ui.tab_view.selected_page();
        json!({
            "selected": tabs.iter().position(|t| Some(&t.page) == selected.as_ref()),
            "tabs": tabs.iter().map(|t| json!({
                "uri": t.uri(), "title": t.page.title().as_str(), "pinned": t.page.is_pinned(),
            })).collect::<Vec<_>>(),
        })
    }

    /// Adds the tabs of a saved window, asleep.
    pub fn restore(&self, json: &Value) {
        // A link from another program may have opened a tab already; that one stays in front.
        let already_open = self.ui.tab_view.n_pages() > 0;
        let tabs = json["tabs"].as_array().into_iter().flatten().map(|t| {
            let tab = self.add_tab(t["uri"].as_str().unwrap_or_default(), t["title"].as_str().unwrap_or_default(), None);
            self.ui.tab_view.set_page_pinned(&tab.page, t["pinned"] == true);
            tab
        });
        let tabs: Vec<_> = tabs.collect();
        if let Some(tab) = tabs.get(json["selected"].as_u64().unwrap_or(0) as usize).filter(|_| !already_open) {
            self.ui.tab_view.set_selected_page(&tab.page);
        }
    }

    /// Runs once the browser is ready to load pages.
    pub fn start(self: &Rc<Self>, startup: Startup) {
        if self.ui.tab_view.n_pages() > 0 {
            self.selected();
        } else if startup == Startup::Homepage {
            let homepage = self.app.settings.borrow().homepage.clone();
            self.open(&homepage, true);
        } else {
            self.open("", true);
        }
    }

    // ---- Interface ----

    pub fn toast(&self, text: &str) {
        self.ui.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    /// Runs whenever another tab comes to the front.
    fn selected(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        let controlled = tab.control.borrow().is_some();
        self.ui.agent_bar.set_revealed(controlled);
        self.wake(&tab);
        extensions::activated(self, &tab);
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
        let allow_fill = tab.login_form.get() && tab.control.borrow().is_none();
        ui.key.set_visible(allow_fill);
        ui.star.set_sensitive(!uri.is_empty());
        let host = host(&uri);
        let blocking = !self.app.store.is_unblocked(&host);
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
        let found = if text.trim().is_empty() { vec![] } else { self.app.store.suggest(text.trim()).unwrap_or_default() };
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
                    extensions::closed(&this, &tab);
                    agent::detach(&tab);
                    if tab.extension.borrow().is_none() && !tab.uri().is_empty() {
                        this.closed.borrow_mut().push(tab.uri());
                    }
                    this.tabs.borrow_mut().retain(|t| t.page != *page);
                    this.app.spare_processes.update(|n| n + 1);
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

        self.window.connect_is_active_notify(on!(|this, win| {
            if win.is_active() {
                extensions::window_event(&this, "windows.onFocusChanged");
            }
        }));
        self.window.connect_close_request(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                let tabs = this.tabs.borrow().clone();
                for tab in tabs { agent::detach(&tab); }
                extensions::window_event(&this, "windows.onRemoved");
                this.app.closed(&this);
                this.ui.suggestions.unparent();
                glib::Propagation::Proceed
            }
        ));
    }

    pub fn with_view(&self, f: impl FnOnce(&WebView)) {
        if let Some(view) = self.current_view() {
            f(&view);
        }
    }

    pub fn toggle_bookmark(&self) {
        let Some(tab) = self.current().filter(|t| !t.uri().is_empty()) else { return };
        match self.app.store.toggle_bookmark(&tab.uri(), &tab.page.title()) {
            Ok(true) => self.toast("Bookmark added"),
            Ok(false) => self.toast("Bookmark removed"),
            Err(e) => self.toast(&format!("Could not save the bookmark: {e:#}")),
        }
    }

    // ---- Actions ----

    pub fn new_tab(self: &Rc<Self>) {
        let settings = self.app.settings.borrow();
        let home = settings.new_tab_is_homepage && (self.private || settings.new_tab_extension.is_none());
        let uri = if home { settings.homepage.clone() } else { String::new() };
        drop(settings);
        self.open(&uri, true);
    }

    pub fn go_home(self: &Rc<Self>) {
        let homepage = self.app.settings.borrow().homepage.clone();
        if homepage.is_empty() { self.open("", true) } else { self.navigate(&homepage) }
    }

    pub fn close_current(&self) {
        if let Some(tab) = self.current() {
            self.ui.tab_view.close_page(&tab.page);
        }
    }

    pub fn reopen_closed(self: &Rc<Self>) {
        let uri = self.closed.borrow_mut().pop();
        if let Some(uri) = uri {
            self.open(&uri, true);
        }
    }

    /// Acts on the tab whose context menu is open, or else on the current one.
    pub fn toggle_pin(&self) {
        let tab = self.menu_tab.take().upgrade().or(self.current());
        if let Some(tab) = tab {
            self.ui.tab_view.set_page_pinned(&tab.page, !tab.page.is_pinned());
        }
    }

    pub fn focus_address(&self) {
        self.ui.entry.grab_focus();
    }

    pub fn show_find(&self) {
        self.ui.find.set_search_mode(true);
        self.ui.find_entry.grab_focus();
    }

    /// Multiplies the zoom of the current page, or resets it to the default.
    pub fn zoom(&self, factor: Option<f64>) {
        let default = self.app.settings.borrow().zoom;
        self.with_view(|v| v.set_zoom_level(factor.map_or(default, |f| (v.zoom_level() * f).clamp(0.25, 5.0))));
    }

    pub fn print(&self) {
        self.with_view(|v| {
            webkit6::PrintOperation::new(v).run_dialog(Some(&self.window));
        });
    }

    pub fn save_page(self: &Rc<Self>) {
        let (Some(view), Some(tab)) = (self.current_view(), self.current()) else { return };
        let name = format!("{}.mhtml", tab.page.title().replace('/', "-"));
        let dialog = gtk::FileDialog::builder().title("Save Page").initial_name(name).build();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let Ok(file) = dialog.save_future(Some(&this.window)).await else { return };
            match view.save_to_file_future(&file, webkit6::SaveMode::Mhtml).await {
                Ok(()) => this.toast("Page saved"),
                Err(e) => this.toast(&format!("Could not save the page: {}", e.message())),
            }
        });
    }
}

impl Ui {
    fn new() -> Self {
        let tab_view = adw::TabView::new();
        let back = button("go-previous-symbolic", "Back");
        let forward = button("go-next-symbolic", "Forward");
        let reload = button("view-refresh-symbolic", "Reload");
        let home = button("go-home-symbolic", "Homepage");
        home.set_action_name(Some("win.home"));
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
            ("Passwords", "win.passwords"),
            ("Settings", "win.settings"),
        ] {
            menu.append(Some(label), Some(action));
        }
        if let Some(action) = ACTIONS.iter().find(|a| a.name == "agent-control") {
            menu.append(Some(action.label), Some("win.agent-control"));
        }
        let menu = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).primary(true).build();

        let header = adw::HeaderBar::builder().title_widget(&entry).build();
        header.pack_start(&back);
        header.pack_start(&forward);
        header.pack_start(&reload);
        header.pack_start(&home);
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
        let agent_bar = adw::Banner::builder().title("An agent is controlling this tab").button_label("Stop").build();
        toolbar.add_top_bar(&agent_bar);
        toolbar.add_top_bar(&find);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&toolbar));
        Self {
            header, tab_view, toolbar, toasts, back, forward, reload, home, entry, updating: Cell::default(), typed: Cell::default(), suggestions,
            suggestion_list, key, star, shield, find, find_entry, link, agent_bar,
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
fn to_uri(text: &str, search: &str) -> Option<String> {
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
    Some(search.replace("%s", &glib::Uri::escape_string(text, None, false)))
}

/// A path in `folder` that does not exist yet, using only the last component of `name`.
pub(crate) fn free_path(folder: &Path, name: &str) -> PathBuf {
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
    use crate::blocker::Blocker;
    use crate::import::{Cookie, Data};
    use crate::settings::SEARCH_ENGINES;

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
            assert_eq!(to_uri(text, SEARCH_ENGINES[0].1).as_deref(), Some(uri), "{text}");
        }
        assert_eq!(to_uri("  ", ""), None);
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
        <img src="/adbanner/1.png"><img src="/photo.png"><div id="sponsor">ad</div><div class="own-ad">ad</div>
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
        let gtk_app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        gtk_app.register(gio::Cancellable::NONE).unwrap();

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
            blocker.install(vec!["/adbanner/*$image\n###sponsor\nother.test#@#body\n127.0.0.1##.own-ad\n".into()]).await.unwrap();
            let app = App::new(&gtk_app, &dir);
            let browser = app.front();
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
            let own_ad = "getComputedStyle(document.querySelector('.own-ad')).display";
            assert_eq!(js(&view, own_ad).await, "none");
            assert_eq!(requests.borrow().iter().find(|r| r.0 == "/one").unwrap().1, "new=v");

            // YouTube's ad slots are taken out of its data, and nothing else is.
            js(&view, include_str!("youtube.js")).await;
            let data = r#"{"adSlots": [1], "videoDetails": {"title": "x"}, "playerResponse": {"playerAds": [1]}, "entries":
                [{"command": {"reelWatchEndpoint": {"adClientParams": {"isAd": true}}}}, {"command": {}}]}"#;
            assert_eq!(
                js(&view, &format!("JSON.stringify(JSON.parse(`{data}`))")).await,
                r#"{"videoDetails":{"title":"x"},"playerResponse":{},"entries":[{"command":{}}]}"#
            );
            assert_eq!(js(&view, "window.ytInitialPlayerResponse = {adPlacements: [1], a: 1}; ytInitialPlayerResponse.adPlacements + ytInitialPlayerResponse.a").await, "NaN");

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
            assert_eq!(js(&view, own_ad).await, "block");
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
            app.free_spare_processes();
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
            // The replacement spare can appear in /proc just after load completion.
            until("WebKit to start its replacement spare", || page_processes() > 2).await;
            assert!(page_processes() > 2, "expected WebKit to hoard processes; is the workaround still needed?");
            app.free_spare_processes();
            until("the old process to end", || page_processes() <= 2).await;
            view.go_back();
            until("going back", || !view.is_loading() && view.uri().unwrap().ends_with("/two")).await;

            // The session and history are on disk.
            app.save_session();
            let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("session.json")).unwrap()).unwrap();
            assert_eq!(saved["windows"][0]["tabs"], json!([{"uri": format!("{base}/two"), "title": "Shop", "pinned": false}]));
            assert_eq!(app.store.suggest("/one").unwrap().len(), 1);

            // A link that starts the browser waits for the filters.
            let (ads, photos) = (hits("/adbanner/1.png"), hits("/photo.png"));
            let browser = App::new(&gtk_app, &dir).front();
            browser.open(&format!("{base}/link"), true);
            until("the link to load", || hits("/photo.png") > photos).await;
            assert_eq!(hits("/adbanner/1.png"), ads, "a page loaded before the filters");
        });
    }
}
