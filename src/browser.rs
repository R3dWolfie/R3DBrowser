//! The window: tabs, address bar, and everything that hooks into a page.
#[path = "agent/mod.rs"]
pub(crate) mod agent;

use crate::actions::ACTIONS;
pub use crate::address::{address, host, search_uri};
pub(crate) use crate::address::{free_path, safe_name};
use crate::address::to_uri;
use crate::app::{App, SPARE_PAGE, SPARE_TAB};
use crate::passwords::{self, Login};
use crate::settings::Startup;
use crate::downloads;
use crate::groups::Group;
use crate::{dialogs, extensions};
use crate::newtab;
use crate::urlbar::{Security, UrlBar};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use serde_json::Value;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use webkit6::prelude::*;
use webkit6::{
    LoadEvent, NavigationPolicyDecision, NetworkSession,
    PolicyDecision, PolicyDecisionType, ResponsePolicyDecision, UserContentInjectedFrames, UserContentManager,
    UserScript, UserScriptInjectionTime, UserStyleLevel, UserStyleSheet, WebView, WebViewSessionState,
};

mod autofill;
#[cfg(test)]
mod bench;
mod containers;
mod context;
mod elsewhere;
mod errors;
mod files;
mod gestures;
mod panels;
mod print;
mod reader;
pub use reader::SIZES as READER_SIZES;
mod screenshot;
mod passkeys;
mod pip;
pub(crate) mod selection;
mod send;
mod split;
mod summarize;
mod tabs;
mod overview;
mod tidy;
pub use tidy::archived_tabs;
mod translate;
mod workspaces;
pub(crate) use elsewhere::CHOICES as ELSEWHERE;
pub(crate) use translate::settings as translation_settings;
mod webapp;
pub(crate) use webapp::confirm_uninstall;

/// Isolated script world, so pages cannot reach the password code.
pub(crate) const WORLD: &str = "r3dbrowser";
/// Tabs of one site that share a process before the next one gets its own.
const TABS_PER_PROCESS: usize = 4;

/// One window.
pub struct Browser {
    pub app: Rc<App>,
    pub window: adw::ApplicationWindow,
    /// Nothing done in a private window is remembered.
    pub private: bool,
    /// The installed app this window is, if it is one: a site in a window of its own, without
    /// tabs or an address bar.
    pub(crate) web_app: Option<crate::apps::Installed>,
    pub session: NetworkSession,
    pub(crate) tabs: RefCell<Vec<Rc<Tab>>>,
    pub(crate) extension_bar: gtk::Box,
    /// Address, title and container of the tabs closed in this window, oldest first.
    closed: RefCell<Vec<(String, String, Option<u32>)>>,
    groups: RefCell<Vec<Group>>,
    /// The tab in front, to note when the user leaves it.
    front: RefCell<Weak<Tab>>,
    /// Sites where a private window blocks ads differently from the saved choice.
    flipped: RefCell<HashSet<String>>,
    /// The tab whose context menu is open.
    menu_tab: RefCell<Weak<Tab>>,
    /// Set while another tab comes to the front without ending the selection.
    keep_selection: Cell<bool>,
    /// Set while tabs arrive from another window: each comes to the front, but only one stays.
    arriving: Cell<bool>,
    /// How many tabs `closed` held after several were closed at once, and how many those were.
    closed_together: Cell<(usize, usize)>,
    /// The tabs shown side by side.
    split: split::State,
    ui: Ui,
    /// The tab sidebar, the menus and the downloads button, added by `tabs`.
    chrome: OnceCell<tabs::Chrome>,
    /// What shows a tab's container. Empty until a container is used in this window.
    containers: containers::Marks,
    /// The workspaces this window has tabs in, and which of them is on screen.
    spaces: workspaces::State,
    /// This window, for what has to hold on to it.
    me: Weak<Browser>,
    /// Mouse gestures. Empty while they are switched off.
    gestures: gestures::State,
    app_state: webapp::State,
}

struct Ui {
    /// The tabs of the workspace on screen. Every workspace has a tab view of its own, in `views`.
    tab_view: RefCell<adw::TabView>,
    views: gtk::Stack,
    /// Holds `views`, and over it the address of a link and the split views.
    over: gtk::Overlay,
    /// The grid of tabs, around everything else. It has no tab view while it is closed.
    overview: adw::TabOverview,
    toolbar: adw::ToolbarView,
    toasts: adw::ToastOverlay,
    back: gtk::Button,
    forward: gtk::Button,
    reload: gtk::Button,
    home: gtk::Button,
    urlbar: Rc<UrlBar>,
    header: adw::HeaderBar,
    tab_bar: adw::TabBar,
    /// The sidebar goes in front of the page here.
    body: gtk::Box,
    menu: gtk::MenuButton,
    key: gtk::Button,
    reader: gtk::Button,
    shield: gtk::Button,
    find: gtk::SearchBar,
    find_entry: gtk::SearchEntry,
    find_count: gtk::Label,
    link: gtk::Label,
    agent_bar: adw::Banner,
    /// The page's name in the header of an app's window, where the address bar would be.
    app_title: Option<adw::WindowTitle>,
}

pub struct Tab {
    control: RefCell<Option<Rc<agent::Control>>>,
    pub(crate) id: u32,
    pub(crate) extension: RefCell<Option<String>>,
    pub(crate) page: adw::TabPage,
    /// What the tab view holds for this tab. `cover` is in it, except while a split view shows it.
    slot: adw::Bin,
    bin: adw::Bin,
    /// Holds `bin`, and in front of it whatever stands in for the page: an error, for one. The
    /// view stays where it is underneath; WebKit crashes if a view is taken out while it loads.
    cover: gtk::Overlay,
    covering: RefCell<Option<gtk::Widget>>,
    /// `None` while the tab sleeps or has nothing loaded yet; such tabs have no web process.
    pub(crate) view: RefCell<Option<WebView>>,
    asleep: RefCell<Asleep>,
    /// The address that failed to load; its error is shown where the page would be.
    failed: RefCell<Option<String>>,
    /// The address last typed without "https://" in front, which was added as a guess.
    guessed: RefCell<String>,
    /// The origin of the document the view holds; empty until it has shown one.
    committed: RefCell<String>,
    /// A load has started and its page has not arrived: the view's address is not yet that of
    /// the document it holds.
    pub(crate) provisional: Cell<bool>,
    last_used: Cell<Instant>,
    /// When the tab was last in front, on `tidy::Clock`. Kept in the session file.
    used: Cell<u64>,
    /// The workspace whose tab view holds the tab.
    workspace: Cell<u32>,
    /// The tab overview has drawn its page once. From then on the tab view itself notes when
    /// the page has changed and is to be drawn again.
    pictured: Cell<bool>,
    pub(crate) edited: Cell<bool>,
    login_form: Cell<bool>,
    /// What was typed into a login form, until the form is sent. Its origin is that of the
    /// document it was typed into.
    typed_login: RefCell<Option<Login>>,
    autofill: autofill::State,
    /// Whether the page looks like an article; `None` until it has been looked at.
    readerable: Cell<Option<bool>>,
    translate: translate::State,
    /// The service this tab last offered to open in another browser.
    offered_elsewhere: Cell<&'static str>,
    passkeys: passkeys::State,
    files: files::State,
    /// The small window the tab's video plays in, while it does.
    pip: RefCell<Option<pip::Pip>>,
    /// Small windows in the page's corner that wait for an answer, such as the offer to save a
    /// password. Each is named after its kind.
    panels: gtk::Box,
    recorded: RefCell<String>,
    host: RefCell<String>,
    /// Whether ad blocking is on in `view`; `None` if its filters need to be set again.
    blocking: Cell<Option<bool>>,
    /// Whether `view` has the script that darkens light pages.
    pub(crate) dark: Cell<bool>,
    /// The site whose hiding rules `view` has, and those rules.
    hiding: RefCell<Option<(String, UserStyleSheet)>>,
    /// The fingerprinting protection `view` has.
    pub(crate) fingerprint: RefCell<Option<crate::fingerprint::Installed>>,
    pub(crate) calls: RefCell<Option<crate::calls::Installed>>,
    /// The address of the page that is shown.
    pub(crate) shown: RefCell<String>,
    /// Another page opened it, and may wait for an answer from it.
    pub(crate) from_page: Cell<bool>,
    group: Cell<Option<u32>>,
    /// The container whose cookies and site data the tab uses, if any. Never in a private window.
    pub(crate) container: Cell<Option<u32>>,
    /// Selected along with the tab in front, which never has this set itself.
    picked: Cell<bool>,
    muted: Cell<bool>,
    indicator: Cell<tabs::Indicator>,
    /// The window the tab is in now; tabs can be dragged to another one.
    owner: RefCell<Weak<Browser>>,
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
        if let Some(failed) = &*self.failed.borrow() {
            return failed.clone();
        }
        let view = self.view.borrow().clone();
        match view {
            Some(view) => view.uri().unwrap_or_default().into(),
            None => self.asleep.borrow().uri.clone(),
        }
    }

    /// Shows `widget` in place of the page, or the page again.
    fn cover_with(&self, widget: Option<&gtk::Widget>) {
        if let Some(old) = self.covering.replace(widget.cloned()) {
            self.cover.remove_overlay(&old);
        }
        if let Some(widget) = widget {
            self.cover.add_overlay(widget);
        }
    }

    pub(crate) fn owner(&self) -> Option<Rc<Browser>> {
        self.owner.borrow().upgrade()
    }

    pub fn page(&self) -> &adw::TabPage {
        &self.page
    }

    pub(crate) fn last_used(&self) -> Instant {
        self.last_used.get()
    }

    pub fn view(&self) -> Option<WebView> {
        self.view.borrow().clone()
    }
}

pub fn button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).css_classes(["flat"]).build()
}

impl Browser {
    pub fn new(app: &Rc<App>, private: bool) -> Rc<Self> {
        Self::build(app, private, None)
    }

    fn build(app: &Rc<App>, private: bool, web_app: Option<crate::apps::Installed>) -> Rc<Self> {
        let ui = Ui::new(web_app.is_some());
        let window = adw::ApplicationWindow::builder()
            .application(&app.gtk)
            .title(web_app.as_ref().map_or("R3DBrowser", |a| &a.name))
            .default_width(app.settings.borrow().window_size.0.max(400))
            .default_height(app.settings.borrow().window_size.1.max(300))
            // An app opens as a window: it is not the browser, whose last size is its own.
            .maximized(app.settings.borrow().maximized && web_app.is_none())
            .content(&ui.toasts)
            .build();
        if private {
            window.add_css_class("private");
        }
        let extension_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        if !private && web_app.is_none() { ui.header.pack_end(&extension_bar); }
        let workspace = if private || web_app.is_some() { crate::workspaces::NONE } else { app.front_workspace() };
        let spaces = workspaces::State::new(workspace, ui.tab_view.borrow().clone());
        let this = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            spaces,
            extension_bar,
            app: app.clone(),
            window,
            private,
            web_app,
            session: if private { NetworkSession::new_ephemeral() } else { app.session.clone() },
            tabs: RefCell::default(),
            closed: RefCell::default(),
            front: RefCell::default(),
            flipped: RefCell::default(),
            menu_tab: RefCell::default(),
            keep_selection: Cell::default(),
            arriving: Cell::default(),
            closed_together: Cell::default(),
            split: Default::default(),
            ui,
            groups: RefCell::default(),
            chrome: OnceCell::new(),
            containers: Default::default(),
            gestures: Default::default(),
            app_state: Default::default(),
        });
        this.connect_ui();
        this.build_chrome();
        this.connect_split();
        this.connect_send();
        agent::connect_bar(&this);
        extensions::toolbar(&this);
        extensions::window_event(&this, "windows.onCreated");
        for action in ACTIONS.iter().filter(|a| !this.is_app() || webapp::ACTIONS.contains(&a.name)) {
            let entry = gio::SimpleAction::new(action.name, None);
            entry.connect_activate(clone!(
                #[weak]
                this,
                move |_, _| (action.run)(&this)
            ));
            this.window.add_action(&entry);
        }
        this.connect_app();
        this.apply_settings();
        this.session.connect_download_started(clone!(
            #[weak]
            this,
            move |_, download| {
                // Normal windows share one session; only the window the download began in handles it.
                let view = download.web_view();
                let ours = view.is_some() && this.tabs.borrow().iter().any(|t| *t.view.borrow() == view);
                // A private window has its session to itself.
                if ours || (view.is_none() && (this.private || (!this.is_app() && Rc::ptr_eq(&this.app.front(), &this)))) {
                    downloads::start(&this, download);
                }
            }
        ));
        this
    }

    /// Notes the window's size for the next one. Called when it closes and when the browser quits.
    pub fn remember_size(&self) {
        let (maximized, size) = (self.window.is_maximized(), self.window.default_size());
        if self.normal() && !self.window.is_fullscreen() {
            self.app.change(|s| {
                s.maximized = maximized;
                if !maximized {
                    s.window_size = size;
                }
            });
        }
    }

    pub fn apply_settings(self: &Rc<Self>) {
        self.ui.home.set_visible(self.app.settings.borrow().home_button);
        self.apply_gestures();
        self.apply_tab_layout();
        self.restyle_readers();
        self.apply_dark_pages();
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
        self.tab_of(&self.tab_view().selected_page()?)
    }

    /// The tabs of the workspace on screen.
    pub(crate) fn tab_view(&self) -> adw::TabView {
        self.ui.tab_view.borrow().clone()
    }

    pub fn current_view(&self) -> Option<WebView> {
        self.current()?.view.borrow().clone()
    }

    /// Adds a tab without loading it. It starts loading when it is first selected. It is in the
    /// workspace of the tab that opened it, or else in the one on screen.
    pub(crate) fn add_tab(&self, uri: &str, title: &str, parent: Option<&adw::TabPage>) -> Rc<Tab> {
        let workspace = parent.and_then(|p| self.tab_of(p)).map_or(self.spaces.current(), |t| t.workspace.get());
        self.add_tab_in(workspace, uri, title, parent)
    }

    /// The same, in a workspace.
    fn add_tab_in(&self, workspace: u32, uri: &str, title: &str, parent: Option<&adw::TabPage>) -> Rc<Tab> {
        let bin = adw::Bin::new();
        if uri.is_empty() {
            bin.set_child(Some(&newtab::page(&self.app, self.private)));
        }
        let cover = gtk::Overlay::builder().child(&bin).build();
        let panels = gtk::Box::builder().orientation(gtk::Orientation::Vertical).halign(gtk::Align::End).valign(gtk::Align::Start).build();
        cover.add_overlay(&panels);
        let slot = adw::Bin::builder().child(&cover).build();
        let page = self.space_view(workspace).add_page(&slot, parent);
        if uri.is_empty() {
            page.set_icon(Some(&self.app.logo));
        } else {
            // A restored tab sleeps, so the icon cannot come from its page yet.
            let (icons, uri, page) = (self.app.icons.clone(), uri.to_string(), page.downgrade());
            glib::spawn_future_local(async move {
                let icon = icons.find(&uri).await.or_else(|| crate::favicons::letter_icon(&uri));
                if let (Some(icon), Some(page)) = (icon, page.upgrade())
                    && page.icon().is_none()
                {
                    page.set_icon(Some(&icon));
                }
            });
        }
        // An address is shown as the address bar shows it, until the page says what it is called.
        let shown = crate::history::shown(title).0;
        page.set_title(if title.is_empty() { "New Tab" } else { &shown });
        static NEXT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let tab = Rc::new(Tab {
            control: RefCell::default(),
            extension: RefCell::default(),
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            page,
            slot,
            bin,
            cover,
            covering: RefCell::default(),
            view: RefCell::default(),
            asleep: RefCell::new(Asleep { uri: uri.into(), state: None }),
            failed: RefCell::default(),
            guessed: RefCell::default(),
            committed: RefCell::default(),
            provisional: Cell::default(),
            last_used: Cell::new(Instant::now()),
            used: Cell::new(self.app.now()),
            workspace: Cell::new(workspace),
            pictured: Cell::default(),
            edited: Cell::default(),
            login_form: Cell::default(),
            typed_login: RefCell::default(),
            autofill: Default::default(),
            readerable: Cell::default(),
            translate: Default::default(),
            offered_elsewhere: Cell::default(),
            passkeys: Default::default(),
            files: Default::default(),
            pip: RefCell::default(),
            panels,
            recorded: RefCell::default(),
            host: RefCell::default(),
            blocking: Cell::default(),
            dark: Cell::default(),
            hiding: RefCell::default(),
            fingerprint: RefCell::default(),
            calls: Default::default(),
            shown: RefCell::default(),
            from_page: Cell::default(),
            // A tab opened from a grouped tab belongs with it.
            group: Cell::new(parent.and_then(|p| self.tab_of(p)).and_then(|t| t.group.get())),
            // And a tab opened from a tab in a container stays in it.
            container: Cell::new(parent.and_then(|p| self.tab_of(p)).and_then(|t| t.container.get())),
            picked: Cell::default(),
            muted: Cell::default(),
            indicator: Cell::default(),
            owner: RefCell::default(),
        });
        self.tabs.borrow_mut().push(tab.clone());
        extensions::created(self, &tab);
        tab
    }

    /// An empty address uses the approved extension or a native blank tab. The tab is in the
    /// container of the workspace on screen, if that has one.
    pub fn open(self: &Rc<Self>, uri: &str, select: bool) {
        self.open_in(self.workspace_container(), uri, select);
    }

    /// The same, in a container if one is given.
    pub(crate) fn open_in(self: &Rc<Self>, container: Option<u32>, uri: &str, select: bool) {
        if uri.is_empty() && container.is_none() && extensions::open_new_tab(self, select) { return; }
        let parent = self.tab_view().selected_page().filter(|_| !uri.is_empty());
        let tab = self.add_tab(uri, uri, parent.as_ref());
        self.set_container(&tab, container);
        if select {
            self.select(&tab);
            self.selected();
        } else {
            self.wake(&tab);
        }
    }

    /// Loads whatever is in the address bar into the current tab.
    pub fn navigate(self: &Rc<Self>, text: &str) {
        let uri = to_uri(text, &self.app.settings.borrow().search).map(|uri| crate::links::clean(&self.app.settings.borrow(), &uri));
        let (Some(tab), Some(uri)) = (self.current(), uri) else { return };
        self.ui.urlbar.reset();
        if tab.extension.take().is_some() {
            tab.view.take();
        }
        let guessed = !text.trim().to_lowercase().starts_with("https://") && uri.starts_with("https://");
        tab.guessed.replace(if guessed { uri.clone() } else { String::new() });
        let view = tab.view.borrow().clone(); // Ends the borrow: `make_view` replaces the value.
        let view = view.unwrap_or_else(|| self.make_view(&tab, None));
        crate::calls::prepare(self, &view, &uri);
        extensions::headers::load(self, &view, &uri);
        view.grab_focus();
    }

    pub(crate) fn replace_tab(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str, owner: Option<String>) {
        self.end_pip(tab);
        tab.extension.replace(owner);
        tab.page.set_icon(gio::Icon::NONE);
        tab.view.take();
        tab.bin.set_child(gtk::Widget::NONE);
        tab.login_form.set(false);
        tab.asleep.replace(Asleep { uri: uri.into(), state: None });
        if uri.is_empty() {
            tab.page.set_title("New Tab");
            tab.bin.set_child(Some(&newtab::page(&self.app, self.private)));
        }
        if self.on_screen(tab) {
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
                tab.bin.set_child(Some(&newtab::page(&self.app, self.private)));
            }
            return;
        }
        let view = self.make_view(tab, self.housemate(tab, &uri).as_ref());
        if let Some(state) = state {
            view.restore_session_state(&WebViewSessionState::new(&state));
            if let Some(item) = view.back_forward_list().and_then(|l| l.current_item()) {
                view.go_to_back_forward_list_item(&item);
                return;
            }
        }
        crate::calls::prepare(self, &view, &uri);
        extensions::headers::load(self, &view, &uri);
    }

    /// Drops the tab's web process, keeping its history and scroll position.
    pub(crate) fn sleep(&self, tab: &Tab) {
        self.end_pip(tab);
        let uri = tab.uri();
        let Some(view) = tab.view.take() else { return };
        tab.forget_passkeys();
        tab.failed.take();
        tab.cover_with(None);
        let state = view.session_state().and_then(|s| s.serialize());
        tab.asleep.replace(Asleep { uri, state });
        tab.blocking.set(None);
        tab.bin.set_child(gtk::Widget::NONE);
        self.app.spared(SPARE_TAB);
        self.tab_changed(tab);
    }

    pub fn sleep_idle_tabs(&self, last_used_after: Duration, after: Duration) {
        for (i, tab) in self.sleepy_tabs().iter().enumerate() {
            if tab.last_used.get().elapsed() >= if i == 0 { last_used_after } else { after } {
                self.sleep(tab);
            }
        }
    }

    /// The awake background tabs that lose nothing by sleeping, the one used last first.
    pub(crate) fn sleepy_tabs(&self) -> Vec<Rc<Tab>> {
        let mut tabs = self.tabs.borrow().clone();
        tabs.retain(|tab| {
            let busy = tab.view.borrow().as_ref().is_none_or(|v| {
                let off = webkit6::MediaCaptureState::None;
                v.is_loading()
                    || v.is_playing_audio()
                    || v.camera_capture_state() != off
                    || v.microphone_capture_state() != off
                    || v.display_capture_state() != off
            });
            let kept_awake = self.app.settings.borrow().never_sleeps(&tab.host.borrow());
            !busy && !kept_awake && !tab.edited.get() && !tab.page.is_pinned() && !self.on_screen(tab) && !tab.in_pip()
        });
        tabs.sort_by_key(|t| std::cmp::Reverse(t.last_used.get()));
        tabs
    }

    /// A tab showing this site already, whose process a new tab of the site can join: most of what
    /// a page takes is the site's scripts, which tabs in one process hold once. Every few tabs get
    /// a process of their own, as they also share its one thread.
    fn housemate(&self, tab: &Tab, uri: &str) -> Option<WebView> {
        let host = host(uri);
        if host.is_empty() || tab.control.borrow().is_some() {
            return None;
        }
        let windows = self.app.windows.borrow();
        let mut tabs: Vec<(u32, WebView)> = Vec::new();
        // All of a session: a private window shares with nobody.
        for window in windows.iter().filter(|w| w.session == self.session) {
            let same_session = |t: &&Rc<Tab>| t.container.get() == tab.container.get();
            for other in window.tabs.borrow().iter().filter(same_session).filter(|t| t.control.borrow().is_none() && t.extension.borrow().is_none()) {
                // Its address, not `host`, which still names the last page while another arrives.
                let view = other.view.borrow().clone().filter(|v| crate::browser::host(&v.uri().unwrap_or_default()) == host);
                tabs.extend(view.filter(|_| !other.provisional.get() && other.failed.borrow().is_none()).map(|v| (other.id, v)));
            }
        }
        if tabs.len().is_multiple_of(TABS_PER_PROCESS) { None } else { tabs.into_iter().max_by_key(|t| t.0).map(|t| t.1) }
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
        // Passkeys: a small part in the page's own world, which is all a page can reach, and its
        // way to the browser in ours. Both run before the page's first script.
        content.add_script(&UserScript::new(
            include_str!("passkeys.js"),
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            &[],
            &[],
        ));
        content.add_script(&UserScript::for_world(
            include_str!("passkeys-bridge.js"),
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            WORLD,
            &[],
            &[],
        ));
        content.add_script(&UserScript::for_world(
            include_str!("loop.js"),
            UserContentInjectedFrames::AllFrames,
            UserScriptInjectionTime::Start,
            WORLD,
            &[],
            &[],
        ));
        content.add_script(&UserScript::for_world(
            include_str!("feed.js"),
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::End,
            WORLD,
            &[],
            &[],
        ));
        content.register_script_message_handler_with_reply(passkeys::HANDLER, Some(WORLD));
        content.connect_script_message_with_reply_received(
            Some(passkeys::HANDLER),
            clone!(
                #[weak]
                tab,
                #[upgrade_or]
                false,
                move |_, message, reply| {
                    let Some(context) = message.context() else { return false };
                    let reply = passkeys::Reply(reply.clone(), context);
                    if let (Some(this), Ok(message)) = (tab.owner(), serde_json::from_str(&message.to_str())) {
                        this.passkey_message(&tab, &message, reply);
                    }
                    true
                }
            ),
        );
        content.connect_script_message_received(
            Some(WORLD),
            clone!(
                #[weak]
                tab,
                move |_, message| {
                    if let (Some(this), Ok(message)) = (tab.owner(), serde_json::from_str(&message.to_str())) {
                        this.page_message(&tab, message);
                    }
                }
            ),
        );
    }

    fn make_view(self: &Rc<Self>, tab: &Rc<Tab>, opener: Option<&WebView>) -> WebView {
        self.end_pip(tab);
        let content = UserContentManager::new();
        if tab.control.borrow().is_none() && !agent::headless() {
            self.connect_passwords(tab, &content);
            files::connect(tab, &content);
        }
        crate::consent::connect(tab, &content);
        tab.from_page.set(opener.is_some());
        let settings = opener.and_then(WebViewExt::settings).unwrap_or(self.app.web_settings.clone());
        let view = WebView::builder().user_content_manager(&content).settings(&settings);
        let context = tab.control.borrow().as_ref().map(|c| c.context.clone());
        let view = match opener {
            Some(opener) => view.related_view(opener),
            None => view.web_context(context.as_ref().unwrap_or(&self.app.context)).network_session(&self.session_of(tab)),
        }
        .vexpand(true)
        .build();
        view.set_zoom_level(self.app.settings.borrow().zoom);
        view.set_is_muted(tab.muted.get());
        // Until its first page arrives a view shows this colour: the window's, so that a tab
        // opening or waking in a dark window does not flash white. Pages expect white behind them
        // and get it when they arrive.
        if adw::StyleManager::default().is_dark() {
            view.set_background_color(&gdk::RGBA::new(0.07, 0.06, 0.06, 1.0));
        }
        tab.bin.set_child(Some(&view));
        tab.view.replace(Some(view.clone()));
        tab.owner.replace(Rc::downgrade(self));
        tab.blocking.set(None);
        tab.dark.set(false);
        tab.hiding.take();
        // What a new window shows first, before anything loads, is its opener's.
        tab.fingerprint.take();
        tab.calls.take();
        crate::fingerprint::update(self, tab, &opener.and_then(|o| o.uri()).unwrap_or_default());
        crate::calls::update(self, tab);
        tab.failed.take();
        tab.cover_with(None);
        tab.committed.take();
        tab.provisional.set(false);
        self.apply_filters(tab);
        agent::attach(tab, &view);
        self.connect_view(tab, &view);
        // An agent must not reach what extensions can, such as a password manager filling a login.
        if tab.control.borrow().is_none() {
            extensions::attach(self, tab, &view);
        }
        // Last, because these end the handling of a failure: agents and extensions hear of it first.
        view.connect_load_failed(clone!(
            #[weak]
            tab,
            #[upgrade_or]
            false,
            move |_, _, uri, error| tab.owner().is_some_and(|this| this.load_failed(&tab, uri, error))
        ));
        view.connect_load_failed_with_tls_errors(clone!(
            #[weak]
            tab,
            #[upgrade_or]
            false,
            move |_, uri, certificate, errors| {
                tab.owner().is_some_and(|this| this.certificate_failed(&tab, uri, certificate, errors))
            }
        ));
        self.tab_changed(tab);
        view
    }

    fn connect_view(self: &Rc<Self>, tab: &Rc<Tab>, view: &WebView) {
        // Every handler below holds weak references, so closing a tab frees its view at once. The
        // window is looked up each time: the tab may have been dragged to another one.
        macro_rules! on {
            (|$this:ident, $tab:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak] $tab, move |$($arg),*| {
                    let Some($this) = $tab.owner() else { return };
                    $body;
                })
            };
            ($default:expr, |$this:ident, $tab:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak] $tab, #[upgrade_or] $default, move |$($arg),*| {
                    let Some($this) = $tab.owner() else { return $default };
                    $body
                })
            };
        }
        view.connect_title_notify(on!(|this, tab, view| {
            let title = view.title().filter(|t| !t.is_empty()).or(view.uri()).unwrap_or_default();
            tab.page.set_title(&title);
            this.record(&tab, view);
            this.refresh();
        }));
        view.connect_favicon_notify(on!(|this, tab, view| {
            // Having none yet is no news: a tab that wakes keeps the icon it had. Leaving the
            // site is what takes an icon away.
            let Some(icon) = view.favicon().map(|icon| crate::favicons::visible(&icon)) else { return };
            tab.page.set_icon(Some(&icon));
            if !this.private {
                this.app.icons.remember(&view.uri().unwrap_or_default(), &icon);
            }
        }));
        view.connect_uri_notify(on!(|this, tab, _| {
            let _ = tab;
            this.refresh()
        }));
        view.connect_estimated_load_progress_notify(on!(|this, tab, _| {
            let _ = tab;
            this.refresh()
        }));
        view.connect_is_playing_audio_notify(on!(|this, tab, _| this.tab_changed(&tab)));
        view.connect_camera_capture_state_notify(on!(|this, tab, _| this.tab_changed(&tab)));
        view.connect_microphone_capture_state_notify(on!(|this, tab, _| this.tab_changed(&tab)));
        view.connect_display_capture_state_notify(on!(|this, tab, _| this.tab_changed(&tab)));
        view.connect_load_changed(on!(|this, tab, view, event| {
            match event {
                LoadEvent::Started => {
                    this.app.last_load.set(Instant::now());
                    tab.page.set_loading(true);
                    tab.provisional.set(true);
                    tab.close_list();
                    // A blank tab is named after where it is going. One that wakes keeps its name.
                    if tab.page.title() == "New Tab" && let Some(uri) = view.uri() {
                        tab.page.set_title(&crate::history::shown(&uri).0);
                    }
                    // The error stays until the next page arrives, under that page's address.
                    if tab.failed.borrow().is_some() {
                        tab.failed.replace(view.uri().map(Into::into));
                    }
                    tab.edited.set(false);
                    tab.login_form.set(false);
                }
                LoadEvent::Committed => {
                    let uri = view.uri().unwrap_or_default();
                    // For a page that came back whole from history, without an answer to wait for.
                    crate::fingerprint::update(&this, &tab, &uri);
                    crate::calls::update(&this, &tab);
                    crate::calls::settle(&this, &tab, &uri);
                    tab.committed.replace(passwords::origin(&uri).unwrap_or_else(|| uri.into()));
                    tab.close_panel("popup"); // It was about the page that is gone.
                    tab.forget_forms();
                    this.app.save_session_soon();
                    view.set_background_color(&gdk::RGBA::WHITE);
                    tab.provisional.set(false);
                    this.clear_failure(&tab);
                    this.reader_left(&tab);
                    let host = host(&view.uri().unwrap_or_default());
                    let old = tab.host.replace(host.clone());
                    if !old.is_empty() && old != host {
                        this.app.spared(SPARE_PAGE); // Another site means another process.
                    }
                    let blank = tab.page.icon().as_ref() == Some(this.app.logo.upcast_ref());
                    if blank || (!old.is_empty() && old != host) {
                        // Until the page shows its own, if it has one. A restored tab keeps the one it has.
                        tab.page.set_icon(crate::favicons::letter_icon(&view.uri().unwrap_or_default()).as_ref());
                    }
                    // Zoom belongs to the site. A private window neither reads nor writes it.
                    if old != host || !this.private {
                        let chosen = if this.private { None } else { this.app.store.zoom(&host) };
                        let level = chosen.unwrap_or(this.app.settings.borrow().zoom);
                        if (view.zoom_level() - level).abs() > 0.001 {
                            view.set_zoom_level(level);
                        }
                    }
                }
                LoadEvent::Finished => {
                    tab.provisional.set(false);
                    tab.page.set_loading(false);
                    this.record(&tab, view);
                    this.look_for_article(&tab);
                }
                _ => {}
            }
            this.apply_filters(&tab);
            // A page that has arrived is acted on too: it may have been redirected to its site.
            crate::dark::apply(&this, &tab, matches!(event, LoadEvent::Committed | LoadEvent::Finished));
            this.refresh();
            this.translation_load_changed(&tab, event);
            this.locked_page_arrived(&tab, event);
        }));
        view.connect_web_process_terminated(on!(|this, tab, _, reason| {
            this.sleep(&tab);
            let retry = gtk::Button::builder().label("Reload").halign(gtk::Align::Center).build();
            retry.connect_clicked(clone!(
                #[weak]
                tab,
                move |_| {
                    if let Some(this) = tab.owner() {
                        this.wake(&tab);
                    }
                }
            ));
            // Ended from the task manager, or gone by itself.
            let ended = reason == webkit6::WebProcessTerminationReason::TerminatedByApi;
            if !ended {
                crate::crash::look(&this.app, &[3, 10, 30]); // The system notes a crash some time after it.
            }
            let status = adw::StatusPage::builder()
                .icon_name("computer-fail-symbolic")
                .title(if ended { "This page was ended" } else { "This page crashed" })
                .child(&retry)
                .build();
            tab.bin.set_child(Some(&status));
            this.refresh();
        }));
        view.connect_create(on!(None, |this, tab, view, action| {
            if tab.control.borrow().is_some() { return None }
            // A window the user did not ask for with a click or a key.
            if !action.is_user_gesture() && !this.allows_popups(&tab) {
                this.popup_blocked(&tab, action.request().and_then(|r| r.uri()).map(Into::into).filter(|u: &String| u.starts_with("http")));
                return None;
            }
            // From an app, a link that asks for a new window on another site opens in the browser.
            if this.leaves_app(&tab, action) {
                return None;
            }
            let new = this.add_tab("", "", Some(&tab.page));
            let child = this.make_view(&new, Some(view));
            this.select(&new);
            Some(child.upcast())
        }));
        view.connect_close(on!(|this, tab, _| this.close(&tab)));
        if tab.control.borrow().is_none() && !agent::headless() {
            files::take_drops(tab, &view);
        }
        view.connect_run_file_chooser(on!(false, |this, tab, _, request| this.gives_files(&tab, request)));
        view.connect_print(on!(false, |this, tab, _, job| {
            // A page nobody looks at asks in vain, and one that asks twice has one window.
            if this.on_screen(&tab) && !tab.controlled() && this.window.visible_dialog().is_none() {
                this.ask_to_print(Some(job.clone()), true);
            }
            true
        }));
        view.connect_context_menu(on!(false, |this, tab, _, menu, hit| {
            if tab.controlled() {
                return false;
            }
            // While a gesture may be drawn, the menu waits for the button to come up.
            if this.gesture_menu(&tab, hit.link_uri().map(Into::into)) {
                return true;
            }
            this.fill_context_menu(&tab, menu, hit);
            false
        }));
        view.connect_show_notification(on!(false, |this, tab, _, notification| {
            this.app.show_notification(tab.id, notification);
            true
        }));
        if let Some(finder) = view.find_controller() {
            finder.connect_found_text(on!(|this, tab, _, count| this.show_find_count(&tab, count)));
            finder.connect_failed_to_find_text(on!(|this, tab, _| this.show_find_count(&tab, 0)));
        }
        view.connect_decide_policy(on!(false, |this, tab, _, decision, kind| {
            if tab.control.borrow().is_some() && agent::blocked(decision, kind) {
                decision.ignore();
                return true;
            }
            this.decide(&tab, decision, kind) || extensions::decide(&this, &tab, decision, kind) || crate::autoplay::decide(&this, decision, kind)
        }));
        view.connect_permission_request(on!(false, |this, tab, _, request| {
            crate::privacy::request(&this, &tab.uri(), request);
            true
        }));
        view.connect_enter_fullscreen(on!(false, |this, tab, _| {
            if tab.control.borrow().is_some() { return true }
            this.ui.toolbar.set_reveal_top_bars(false);
            this.split_full_screen(&tab, true);
            false
        }));
        view.connect_leave_fullscreen(on!(false, |this, tab, _| {
            this.ui.toolbar.set_reveal_top_bars(true);
            this.split_full_screen(&tab, false);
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
    fn decide(self: &Rc<Self>, tab: &Tab, decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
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
            if self.leaves_app(tab, &action) {
                decision.ignore();
                return true;
            }
            let held = |key: gdk::ModifierType| action.modifiers() & key.bits() != 0;
            let (ctrl, shift) = (held(gdk::ModifierType::CONTROL_MASK), held(gdk::ModifierType::SHIFT_MASK));
            let link = action.navigation_type() == webkit6::NavigationType::LinkClicked;
            // As everywhere: middle or Ctrl for a tab behind this one, with Shift to go there;
            // Shift alone for a window.
            if link && (action.mouse_button() == gdk::BUTTON_MIDDLE || ctrl) {
                // An app's window has no tabs to open one behind.
                let window = if self.is_app() { self.app.front() } else { self.clone() };
                window.open_in(tab.container.get(), &uri, shift || self.is_app());
            } else if link && shift {
                let window = self.app.open_window(self.private);
                window.open_in(tab.container.get(), &uri, true);
                window.window.present();
            } else {
                return false;
            }
            decision.ignore();
            return true;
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
            // The page is about to arrive, and this is its address after every redirect: the
            // last moment to give it the protection of its own site.
            if response.is_main_frame_main_resource() && let Some(uri) = response.response().and_then(|r| r.uri()) {
                crate::fingerprint::update(self, tab, &uri);
                crate::calls::update(self, tab);
                if crate::calls::cross(self, tab, &uri, response) {
                    return true;
                }
            }
        }
        false
    }

    fn record(&self, tab: &Tab, view: &WebView) {
        let uri = view.uri().unwrap_or_default();
        let title = view.title().unwrap_or_default();
        if self.private || !uri.starts_with("http") || view.is_loading() {
            return;
        }
        // Single-page sites change address without loading; their title change is the visit.
        if *tab.recorded.borrow() != uri {
            tab.recorded.replace(uri.to_string());
            let _ = self.app.store.visit(&uri, &title);
            self.app.places.visited(&uri, &title);
        } else if !title.is_empty() {
            // WebKit can report a page as loaded before it reports its title.
            self.app.places.titled(&self.app.store, &uri, &title);
        }
    }

    // ---- Ad blocking ----

    fn apply_filters(&self, tab: &Tab) {
        if tab.extension.borrow().is_some() { return; }
        let Some(view) = tab.view.borrow().clone() else { return };
        let host = host(&view.uri().unwrap_or_default());
        let on = self.app.settings.borrow().block_ads && !self.ads_allowed(&host);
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
        crate::consent::inject(&content, self.app.settings.borrow().reject_cookies);
        crate::links::inject(&content, &self.app.settings.borrow());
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

    /// Whether the user lets this site show ads, here in this window.
    pub fn ads_allowed(&self, host: &str) -> bool {
        self.app.store.is_unblocked(host) != self.flipped.borrow().contains(host)
    }

    pub fn toggle_blocking(&self) {
        let Some(tab) = self.current() else { return };
        let host = host(&tab.uri());
        if host.is_empty() {
            return;
        }
        if !self.private {
            let _ = self.app.store.set_unblocked(&host, !self.app.store.is_unblocked(&host));
        } else if !self.flipped.borrow_mut().remove(&host) {
            self.flipped.borrow_mut().insert(host);
        }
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
                if message["fill"] == true {
                    glib::spawn_future_local(self.clone().fill_login(tab.clone(), message));
                }
            }
            Some("login-typed") => {
                // The origin is the view's own, and only of a document that has arrived.
                let origin = tab.view().filter(|_| !tab.provisional.get()).and_then(|v| passwords::origin(&v.uri()?));
                let login = origin.map(|origin| Login { origin, username: text("username"), password: text("password") });
                tab.typed_login.replace(login);
            }
            Some("login-sent") => {
                if let Some(login) = tab.typed_login.take() {
                    glib::spawn_future_local(self.clone().offer_to_save(tab.clone(), login));
                }
            }
            _ => self.form_message(tab, &message),
        }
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

    // ---- Session ----

    /// Runs once the browser is ready to load pages.
    pub fn start(self: &Rc<Self>, startup: Startup) {
        if self.tab_view().n_pages() > 0 {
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

    /// A message that is more than a line of text: one with a button, or one that stays.
    pub fn add_toast(&self, toast: adw::Toast) {
        self.ui.toasts.add_toast(toast);
    }

    /// Runs whenever another tab comes to the front.
    fn selected(self: &Rc<Self>) {
        let Some(tab) = self.current().filter(|_| !self.arriving.get()) else { return };
        let controlled = tab.control.borrow().is_some();
        self.ui.agent_bar.set_revealed(controlled);
        self.wake(&tab);
        extensions::activated(self, &tab);
        self.split_selected(&tab);
        self.consider_translation(&tab);
        // Idle time counts from leaving a tab, not from opening it.
        let left = self.front.replace(Rc::downgrade(&tab)).upgrade();
        if let Some(left) = &left {
            left.last_used.set(Instant::now());
            left.used.set(self.app.now());
        }
        self.tab_left(left.as_ref(), &tab);
        tab.last_used.set(Instant::now());
        tab.used.set(self.app.now());
        self.ui.find.set_search_mode(false);
        self.ui.urlbar.reset();
        self.look_for_article(&tab);
        self.refresh();
        match &*tab.view.borrow() {
            Some(view) => view.grab_focus(),
            None => self.ui.urlbar.entry.grab_focus(),
        };
    }

    /// Makes the toolbar match the current tab.
    fn refresh(&self) {
        let Some(tab) = self.current() else { return };
        let view = tab.view.borrow();
        let view = view.as_ref();
        let uri = tab.uri();
        let ui = &self.ui;
        // What WebKit knows belongs to the document it holds, not to an address still being loaded.
        // An address can change before the load it belongs to is announced, so the origin counts too.
        let same_site = *tab.committed.borrow() == passwords::origin(&uri).unwrap_or_else(|| uri.clone());
        let settled = same_site && !tab.provisional.get() && tab.failed.borrow().is_none();
        let verified = view.filter(|_| settled).and_then(|v| v.tls_info()).map(|(_, errors)| errors.is_empty());
        let security = security(&uri, verified);
        ui.urlbar.show(&uri, security, !uri.is_empty() && self.app.store.is_bookmarked(&uri));
        self.show_container(&tab);
        let loading = view.is_some_and(|v| v.is_loading());
        ui.urlbar.entry.set_progress_fraction(if loading { view.map_or(0.0, |v| v.estimated_load_progress()) } else { 0.0 });
        ui.back.set_sensitive(view.is_some_and(|v| v.can_go_back()) || tab.reader().is_some());
        ui.forward.set_sensitive(view.is_some_and(|v| v.can_go_forward()));
        ui.reload.set_sensitive(view.is_some());
        ui.reload.set_icon_name(if loading { "process-stop-symbolic" } else { "view-refresh-symbolic" });
        let allow_fill = tab.login_form.get() && tab.control.borrow().is_none();
        ui.key.set_visible(allow_fill);
        self.show_reader_button(&tab, &ui.reader);
        let host = host(&uri);
        let blocking = !self.ads_allowed(&host);
        ui.shield.set_sensitive(!host.is_empty());
        ui.shield.set_css_classes(if blocking { &["flat", "accent"] } else { &["flat"] });
        ui.shield.set_icon_name(if blocking { "security-high-symbolic" } else { "security-low-symbolic" });
        ui.shield.set_tooltip_text(Some(if blocking {
            "Blocking ads. Click to allow them on this site"
        } else {
            "Ads are allowed on this site. Click to block them"
        }));
        match &self.web_app {
            Some(app) => self.show_app_title(app, &tab, &uri),
            None => self.window.set_title(Some(&format!("{} — R3DBrowser", tab.page.title()))),
        }
    }

    fn connect_ui(self: &Rc<Self>) {
        let ui = &self.ui;
        macro_rules! on {
            (|$this:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak(rename_to = $this)] self, move |$($arg),*| { $body; })
            };
        }
        ui.back.connect_clicked(on!(|this, _| this.go_back()));
        ui.forward.connect_clicked(on!(|this, _| this.with_view(|v| v.go_forward())));
        // The side buttons of a mouse, anywhere in the window. Taken before the page sees them.
        let side = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        side.connect_pressed(on!(|this, gesture, _, _, _| {
            match gesture.current_button() {
                8 => this.go_back(),
                9 => this.with_view(|v| v.go_forward()),
                _ => return,
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        }));
        self.window.add_controller(side);
        ui.reload.connect_clicked(on!(|this, _| {
            let Some(tab) = this.current() else { return };
            match tab.view().filter(|v| v.is_loading()) {
                Some(view) => view.stop_loading(),
                None => this.reload_tab(&tab, false),
            }
        }));
        ui.shield.connect_clicked(on!(|this, _| this.toggle_blocking()));
        ui.key.connect_clicked(on!(|this, _| glib::spawn_future_local(this.fill_password())));

        ui.urlbar.connect(self);

        let options = webkit6::FindOptions::CASE_INSENSITIVE | webkit6::FindOptions::WRAP_AROUND;
        let find = move |view: &WebView, step: fn(&webkit6::FindController)| {
            if let Some(finder) = view.find_controller() {
                step(&finder);
            }
        };
        ui.find_entry.connect_search_changed(on!(|this, entry| this.with_view(|v| {
            if let Some(finder) = v.find_controller() {
                if entry.text().is_empty() {
                    finder.search_finish();
                    this.ui.find_count.set_text("");
                    entry.remove_css_class("error");
                } else {
                    finder.search(&entry.text(), options.bits(), u32::MAX);
                }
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
                this.end_all_pip();
                extensions::window_event(&this, "windows.onRemoved");
                this.remember_size();
                this.app.closed(&this);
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
        crate::sync::changed();
        self.refresh();
    }

    // ---- For the address bar ----

    /// The address and title of every tab, blank ones included.
    pub fn open_pages(&self) -> Vec<(String, String)> {
        self.tabs.borrow().iter().map(|t| (t.uri(), t.page.title().into())).collect()
    }

    /// Brings the tab showing exactly `uri` to the front. Returns whether there is one.
    pub fn switch_to(self: &Rc<Self>, uri: &str) -> bool {
        let tab = self.tabs.borrow().iter().find(|t| t.uri() == uri).cloned();
        let Some(tab) = tab else { return false };
        self.show_tab(&tab);
        self.window.present();
        true
    }

    /// The tab in front, if it is blank and not the window's only one.
    pub fn blank_tab(&self) -> Option<adw::TabPage> {
        let tab = self.current().filter(|t| t.uri().is_empty() && t.view.borrow().is_none())?;
        (self.tab_view().n_pages() > 1).then(|| tab.page.clone())
    }

    pub fn close_page(&self, page: &adw::TabPage) {
        match self.tab_of(page) {
            Some(tab) => self.close(&tab),
            None => self.tab_view().close_page(page),
        }
    }

    pub fn urlbar(&self) -> &Rc<UrlBar> {
        &self.ui.urlbar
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

    pub fn focus_address(&self) {
        self.ui.urlbar.focus();
    }

    /// How many times the text in the find bar is in the page.
    fn show_find_count(&self, tab: &Rc<Tab>, count: u32) {
        if self.current().is_none_or(|current| !Rc::ptr_eq(&current, tab)) {
            return;
        }
        self.ui.find_count.set_text(&match count {
            0 => "No matches".to_string(),
            1 => "1 match".to_string(),
            n => format!("{n} matches"),
        });
        if count == 0 {
            self.ui.find_entry.add_css_class("error");
        } else {
            self.ui.find_entry.remove_css_class("error");
        }
    }

    pub fn show_find(&self) {
        self.ui.find.set_search_mode(true);
        self.ui.find_entry.grab_focus();
    }

    /// Multiplies the zoom of the current page, or resets it to the default.
    pub fn zoom(&self, factor: Option<f64>) {
        let default = self.app.settings.borrow().zoom;
        let (Some(tab), Some(view)) = (self.current(), self.current_view()) else { return };
        let level = factor.map_or(default, |f| (view.zoom_level() * f).clamp(0.25, 5.0));
        view.set_zoom_level(level);
        let host = tab.host.borrow();
        if !self.private && !host.is_empty() {
            let _ = self.app.store.set_zoom(&host, ((level - default).abs() > 0.001).then_some(level));
        }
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
    /// An app's window gets a slim header: no address bar, no tabs, no toolbar buttons.
    fn new(web_app: bool) -> Self {
        let tab_view = adw::TabView::new();
        let views = gtk::Stack::new();
        views.add_child(&tab_view);
        let back = button("go-previous-symbolic", "Back");
        let forward = button("go-next-symbolic", "Forward");
        let reload = button("view-refresh-symbolic", "Reload");
        let home = button("go-home-symbolic", "Homepage");
        home.set_action_name(Some("win.home"));
        let key = button("dialog-password-symbolic", "Fill in a saved password");
        let shield = button("security-high-symbolic", "");
        let reader = reader::button();
        let urlbar = UrlBar::new();

        let menu = gtk::MenuButton::builder().icon_name("open-menu-symbolic").tooltip_text("Menu").primary(true).build();

        let app_title = web_app.then(|| adw::WindowTitle::new("", ""));
        let header = adw::HeaderBar::new();
        header.pack_start(&back);
        match &app_title {
            Some(title) => {
                header.set_title_widget(Some(title));
                header.pack_start(&reload);
                header.pack_end(&menu);
            }
            None => {
                header.set_title_widget(Some(&urlbar.entry));
                header.pack_start(&forward);
                header.pack_start(&reload);
                header.pack_start(&home);
                header.pack_end(&menu);
                header.pack_end(&shield);
                header.pack_end(&key);
                header.pack_end(&reader);
            }
        }

        let find_entry = gtk::SearchEntry::builder().placeholder_text("Find in page").width_request(280).build();
        let find_count = gtk::Label::builder().width_chars(11).xalign(0.0).css_classes(["dim-label", "numeric"]).build();
        let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        find_row.append(&find_entry);
        for (icon, tip, signal) in [("go-up-symbolic", "Previous match", "previous-match"), ("go-down-symbolic", "Next match", "next-match")] {
            let step = button(icon, tip);
            step.connect_clicked(clone!(
                #[weak]
                find_entry,
                move |_| find_entry.emit_by_name::<()>(signal, &[])
            ));
            find_row.append(&step);
        }
        find_row.append(&find_count);
        let find = gtk::SearchBar::builder().child(&find_row).show_close_button(true).build();
        find.connect_entry(&find_entry);

        let link = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::End)
            .ellipsize(pango::EllipsizeMode::Middle)
            .css_classes(["osd", "caption"])
            .can_target(false)
            .visible(false)
            .build();
        let overlay = gtk::Overlay::builder().child(&views).build();
        overlay.add_overlay(&link);

        overlay.set_hexpand(true);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.append(&overlay);
        let toolbar = adw::ToolbarView::builder().content(&body).build();
        // In an app the bar shows only while a pop-up, such as a sign-in, is open beside the page.
        let tab_bar = adw::TabBar::builder().view(&tab_view).autohide(web_app).build();
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&tab_bar);
        let agent_bar = adw::Banner::builder().title("An agent is controlling this tab").button_label("Stop").build();
        toolbar.add_top_bar(&agent_bar);
        toolbar.add_top_bar(&find);
        let layer = gtk::Overlay::builder().child(&toolbar).build();
        if !web_app {
            urlbar.attach(&layer);
        }
        let overview = adw::TabOverview::builder().child(&layer).enable_new_tab(true).build();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&overview));
        Self {
            tab_view: RefCell::new(tab_view), views, over: overlay, overview, toolbar, toasts, back, forward, reload, home, urlbar,
            header, tab_bar, body, menu, key, reader, shield, find, find_entry, find_count, link, agent_bar, app_title,
        }
    }
}

pub async fn fill(view: &WebView, login: &Login) -> bool {
    let data = serde_json::json!({ "username": login.username, "password": login.password });
    autofill::fill(view, &login.origin, "login", &data).await.is_some()
}

/// What the address bar says about the connection. `verified` is what WebKit found for the
/// document shown at `uri`: `None` while there is none, as in a tab that sleeps, loads or failed.
fn security(uri: &str, verified: Option<bool>) -> Security {
    match (uri.split(':').next(), verified) {
        _ if uri.is_empty() => Security::Blank,
        (Some("https"), Some(true)) => Security::Secure,
        (Some("https"), Some(false)) => Security::Untrusted,
        (Some("https"), None) => Security::Unknown,
        (Some("http"), _) => Security::Insecure,
        _ => Security::Local,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocker::Blocker;
    use crate::history;
    use crate::import::{Cookie, Data};
    use serde_json::json;

    #[test]
    fn the_lock_needs_a_verified_document() {
        assert_eq!(security("https://a.test/", Some(true)), Security::Secure);
        assert_eq!(security("https://a.test/", Some(false)), Security::Untrusted);
        // Loading, failed, or asleep: nothing was verified for this address.
        assert_eq!(security("https://a.test/", None), Security::Unknown);
        assert_eq!(security("http://a.test/", None), Security::Insecure);
        assert_eq!(security("http://a.test/", Some(true)), Security::Insecure);
        assert_eq!(security("", Some(true)), Security::Blank);
        assert_eq!(security("file:///x", None), Security::Local);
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

    #[gtk::test]
    #[ignore]
    fn sleeping_tabs_let_go_of_their_page() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = crate::testing::serve(|path, message| {
            crate::testing::page(message, &format!("<!doctype html><title>{path}</title><p>{path}"));
        });
        glib::MainContext::default().block_on(async {
            let app = crate::testing::app(data.path()).await;
            let browser = app.front();
            let mut views = Vec::new();
            for i in 0..3 {
                browser.open(&format!("{base}/{i}"), true);
                let view = browser.current_view().unwrap();
                until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == format!("/{i}"))).await;
                views.push(view.downgrade());
            }
            let sleepy = browser.sleepy_tabs();
            assert_eq!(sleepy.len(), 2);
            for tab in &sleepy {
                browser.sleep(tab);
            }
            for _ in 0..20 {
                crate::testing::pause(100).await;
                if views[..2].iter().all(|v| v.upgrade().is_none()) {
                    break;
                }
            }
            let kept: Vec<_> = views.iter().map(|v| v.upgrade().is_some()).collect();
            assert_eq!(kept, [false, false, true], "a sleeping tab's page stays in memory");
        });
    }

    #[gtk::test]
    #[ignore]
    fn tabs_of_a_site_share_a_process_and_dead_ones_go() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = crate::testing::serve(|path, message| {
            crate::testing::page(message, &format!("<!doctype html><title>{path}</title><script>who='{path}'</script>"));
        });
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = crate::testing::app(data.path()).await;
            let browser = app.front();
            let open = async |browser: &Rc<Browser>, uri: String| {
                browser.open(&uri, true);
                let view = browser.current_view().unwrap();
                until("a page", || !view.is_loading() && view.title().is_some_and(|t| uri.ends_with(t.as_str()))).await;
                view
            };
            // One more than fit in a process.
            let mut views = Vec::new();
            for i in 0..=TABS_PER_PROCESS {
                views.push(open(&browser, format!("{base}/{i}")).await);
            }
            crate::testing::pause(1500).await;
            assert_eq!(page_processes(), 2, "four tabs in one, the fifth in another");
            assert_eq!(js(&views[1], "who + typeof opener + (opener === null)").await, "/1objecttrue", "they share no more than that");
            // Another site and a private window keep to themselves.
            open(&browser, format!("{other}/x")).await;
            let private = app.open_window(true);
            private.window.present();
            open(&private, format!("{base}/p")).await;
            crate::testing::pause(1500).await;
            assert!((4..=5).contains(&page_processes()), "{}; WebKit may keep an empty one ready", page_processes());
            assert_eq!(app.sleepy_tabs(Duration::ZERO).len(), TABS_PER_PROCESS + 1);

            // Closed tabs do not keep their memory for long.
            private.window.close();
            views.clear();
            while browser.pages().len() > 1 {
                browser.close_tab();
            }
            for _ in 0..40 {
                crate::testing::pause(500).await;
                if page_processes() <= 2 {
                    return;
                }
            }
            panic!("{} page processes are left", page_processes());
        });
    }

    /// Feeds such as YouTube Shorts: one notch of the wheel is one video, however fast they come.
    #[gtk::test]
    #[ignore]
    fn a_notch_of_the_wheel_is_one_video() {
        const FEED: &str = "<!doctype html><title>feed</title><style>body{margin:0}
            #feed{height:600px;overflow-y:scroll;scroll-snap-type:y mandatory} section{height:100%;scroll-snap-align:start;scroll-snap-stop:always}
            #plain{height:600px;overflow-y:scroll} #plain div{height:9000px} #notes{height:200px;overflow-y:scroll} #notes p{height:4000px}</style>
            <div id=feed></div><div id=plain><div>text</div></div><script>
            feed.innerHTML = '<section><div id=notes><p>comments</p></div></section>' + '<section>video</section>'.repeat(30);
            // As YouTube does while the first scroll is on its way.
            feed.addEventListener('scroll', () => setTimeout(() => feed.scrollTop = 0, 20), { once: true });</script>";
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = crate::testing::serve(|_, message| crate::testing::page(message, FEED));
        glib::MainContext::default().block_on(async {
            let app = crate::testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&base);
            let view = browser.current_view().unwrap();
            until("the feed", || !view.is_loading() && view.title().is_some_and(|t| t == "feed")).await;
            crate::testing::pause(500).await;
            let mouse = crate::testing::Input::new();
            let (dx, dy) = browser.window.surface_transform();
            let at = view.compute_point(&browser.window, &gtk::graphene::Point::new(400.0, 0.0)).unwrap();
            let point = |y: f32| mouse.move_to(at.x() + dx as f32, at.y() + dy as f32 + y);
            let notches = async |button: u32, count: u32, apart: u64| {
                for _ in 0..count {
                    mouse.send_button(button, true);
                    mouse.send_button(button, false);
                    crate::testing::pause(apart).await;
                }
                crate::testing::pause(1500).await;
            };
            point(450.0);
            crate::testing::pause(400).await;
            for (button, count, apart, rests_at) in [(5, 1, 0, 1), (5, 4, 120, 5), (5, 6, 30, 11), (4, 3, 60, 8), (5, 1, 0, 9), (4, 9, 40, 0)] {
                notches(button, count, apart).await;
                assert_eq!(js(&view, "feed.scrollTop / 600").await, rests_at.to_string(), "after {count} notches {apart} ms apart");
            }
            // Comments over a video, and everything that is no feed, scroll as ever.
            point(100.0);
            notches(5, 1, 0).await;
            assert_eq!(js(&view, "[notes.scrollTop > 20, notes.scrollTop < 200, feed.scrollTop].join()").await, "true,true,0");
            js(&view, "document.querySelector('#plain').scrollIntoView()").await;
            point(400.0);
            notches(5, 1, 0).await;
            assert_eq!(js(&view, "[plain.scrollTop > 20, plain.scrollTop < 300].join()").await, "true,true");
        });
    }

    #[gtk::test]
    #[ignore]
    fn mouse_buttons_work_on_pages() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = crate::testing::serve(|path, message| {
            let body = "<a href=/link style='position:fixed;inset:0;display:block'>link</a><script>addEventListener('mousedown',e=>seen=e.button)</script>";
            crate::testing::page(message, &format!("<!doctype html><title>{path}</title><script>seen=-1</script>{body}"));
        });
        glib::MainContext::default().block_on(async {
            let app = crate::testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&format!("{base}/one"));
            let view = browser.current_view().unwrap();
            let at = async |path: &str| until(path, || !view.is_loading() && view.title().is_some_and(|t| t == path)).await;
            at("/one").await;
            view.load_uri(&format!("{base}/two"));
            at("/two").await;
            crate::testing::pause(500).await;

            let mouse = crate::testing::Input::new();
            let click = |button| mouse.click(view.upcast_ref(), button, &[]);
            click(8);
            at("/one").await;
            assert_eq!(js(&view, "seen").await, "-1", "a page must not take the button that leaves it");
            click(9);
            at("/two").await;
            click(2);
            until("a tab for the link", || browser.pages().len() == 2).await;
            assert!(browser.pages()[0].page.is_selected(), "a middle click opens the link behind the page");
            click(1);
            at("/link").await;
        });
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
            let list = "/adbanner/*$image\n###sponsor\nother.test#@#body\n127.0.0.1##.own-ad\n\
                        ##.not-there\nother.test#@#.not-there\n##.but-here\n127.0.0.1#@#.but-here\n";
            blocker.install(vec![list.into()]).await.unwrap();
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
            // Rules with sites they are not for.
            let hidden = "document.body.insertAdjacentHTML('beforeend', '<i class=not-there></i><i class=but-here></i>');
                ['.not-there', '.but-here'].map((name) => getComputedStyle(document.querySelector(name)).display).join()";
            assert_eq!(js(&view, hidden).await, "none,inline");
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
            let entry = &browser.ui.urlbar.entry;
            browser.focus_address();
            js(&view, "history.pushState(0, '', '/moved')").await;
            until("the address to follow", || entry.text().ends_with("/moved")).await;
            entry.set_text("half-typed");
            js(&view, "history.pushState(0, '', '/one')").await;
            glib::timeout_future(Duration::from_millis(200)).await;
            assert_eq!(entry.text(), "half-typed");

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
            browser.tab_view().set_page_pinned(&tab.page, true);
            browser.sleep_idle_tabs(now, now);
            assert!(tab.view.borrow().is_some(), "a pinned tab was put to sleep");
            browser.tab_view().set_page_pinned(&tab.page, false);
            assert!(tab.last_used.get().elapsed() < Duration::from_secs(1), "idle time must start on leaving the tab");
            browser.sleep_idle_tabs(Duration::from_secs(60), now);
            assert!(tab.view.borrow().is_some(), "the tab used last sleeps later than the others");
            browser.sleep_idle_tabs(now, now);
            assert!(tab.view.borrow().is_none());
            until("the view to be freed", || weak.upgrade().is_none()).await;
            app.free_spare_processes();
            until("its process to end", || page_processes() <= 1).await; // WebKit keeps one ready.
            browser.select(&tab);
            let view = tab.view.borrow().clone().expect("selecting a sleeping tab wakes it");
            until("the tab to wake", || !view.is_loading() && view.uri().is_some_and(|u| u.ends_with("/two"))).await;
            assert!(view.can_go_back());
            glib::timeout_future(Duration::from_millis(500)).await;
            assert_eq!(js(&view, "scrollY").await, "1200");

            // Moving on to another site must not leave the old one's process behind.
            browser.navigate(&format!("{}/other", base.replace("127.0.0.1", "localhost")));
            until("the other site", || !view.is_loading() && view.uri().unwrap().ends_with("/other")).await;
            // WebKit starts its spare a moment after the page. If this times out because WebKit no longer
            // hoards processes, free_spare_processes can go.
            until("WebKit to hoard processes", || page_processes() > 2).await;
            app.free_spare_processes();
            until("the old process to end", || page_processes() <= 2).await;
            view.go_back();
            // The title comes back a moment after the page.
            until("going back", || !view.is_loading() && view.uri().unwrap().ends_with("/two") && view.title().as_deref() == Some("Shop")).await;

            // The session and history are on disk.
            app.save_session();
            let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("session.json")).unwrap()).unwrap();
            assert_eq!(crate::testing::tabs(&saved["windows"][0]), json!([{"uri": format!("{base}/two"), "title": "Shop", "pinned": false}]));
            assert_eq!(history::list(&app.store.db, "/one", 0, 9).unwrap().len(), 1);

            // A private window can allow ads on a site without anything being saved.
            let private = app.open_window(true);
            private.open(&format!("{base}/one"), true);
            until("the private page", || private.current_view().is_some_and(|v| !v.is_loading() && v.uri().is_some())).await;
            private.toggle_blocking();
            assert!(private.ads_allowed("127.0.0.1"));
            assert!(!browser.ads_allowed("127.0.0.1") && !app.store.is_unblocked("127.0.0.1"));
            private.toggle_blocking();
            assert!(!private.ads_allowed("127.0.0.1"));
            private.window.close();

            // A link that starts the browser waits for the filters.
            let (ads, photos) = (hits("/adbanner/1.png"), hits("/photo.png"));
            let browser = App::new(&gtk_app, &dir).front();
            browser.open(&format!("{base}/link"), true);
            until("the link to load", || hits("/photo.png") > photos).await;
            assert_eq!(hits("/adbanner/1.png"), ads, "a page loaded before the filters");
        });
    }
}
