//! The window: tabs, toolbar, commands, and what is remembered between starts.
use crate::blocker::Blocker;
use crate::history::{self, Places};
use crate::shared::{Kept, KeptWindow, Shared};
use crate::settings::{ACCENTS, Autoplay, Fingerprinting, Scheme, Settings, Startup};
use crate::store::Store;
use crate::tab::{Link, Tab};
use crate::passwords::Vault;
use crate::tabs::{TabMenu, open_popover};
use crate::webkit::Going;
use crate::webkit::{Engine, Ref, Scripts, View};
use crate::{address, crash, dialogs, extensions, fingerprint, keys, password_page, settings_window, spelling, update};
use adw::prelude::*;
use gdk4_win32::Win32Surface;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::filters::Lists;
use r3dbrowser_core::sync::devices::{EACH_ANNOUNCED, SentTab, many_arrived};
use r3dbrowser_widgets::extensions::toolbar;
use r3dbrowser_widgets::{history_view, icons};
use r3dbrowser_widgets::urlbar::{Host, Security, UrlBar};
use std::cell::{Cell, OnceCell, Ref as Borrowed, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus, ReleaseCapture, SetFocus, VK_APPS, VK_ESCAPE, VK_F10};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClientRect, GetWindowLongPtrW, MSG, PostMessageW, SetForegroundWindow, SetWindowLongPtrW, WM_KEYDOWN, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WS_CLIPCHILDREN,
};

struct Action {
    name: &'static str,
    keys: &'static [&'static str],
    run: fn(&Rc<Browser>),
}

const fn action(name: &'static str, keys: &'static [&'static str], run: fn(&Rc<Browser>)) -> Action {
    Action { name, keys, run }
}

/// The commands of the Linux version that work here, with its names and shortcuts.
const ACTIONS: &[Action] = &[
    action("new-tab", &["<Ctrl>t"], |b| b.new_tab()),
    action("close-tab", &["<Ctrl>w"], |b| b.close_tab()),
    action("close-other-tabs", &[], |b| b.close_other_tabs()),
    action("close-tabs-right", &[], |b| b.close_tabs_to_the_right()),
    action("new-tab-right", &[], |b| b.new_tab_to_the_right()),
    action("duplicate-tab", &[], |b| b.duplicate_tab()),
    action("tab-reload", &[], |b| b.reload_tab()),
    action("mute-tab", &["<Ctrl>m"], |b| b.toggle_mute()),
    action("pin-tab", &[], |b| b.toggle_pin()),
    action("move-tab-to-window", &[], |b| b.move_tab_to_new_window()),
    action("history", &["<Ctrl>h"], history_view::show),
    action("clear-history", &["<Ctrl><Shift>Delete"], |b| history_view::clear(b, || {})),
    action("downloads", &["<Ctrl><Shift>y", "<Ctrl>j"], |b| b.show_downloads()),
    action("sleep-tab", &[], |b| b.sleep_tab()),
    action("new-window", &["<Ctrl>n"], |b| drop(b.open_window(false))),
    action("new-private-window", &["<Ctrl><Shift>p"], |b| drop(b.open_window(true))),
    action("close-window", &["<Ctrl><Shift>w"], |b| b.window.close()),
    action("quit", &["<Ctrl>q"], |b| b.quit()),
    action("reopen-tab", &["<Ctrl><Shift>t"], |b| b.reopen_closed()),
    action("new-group", &[], |b| b.new_group()),
    action("ungroup-tab", &[], |b| b.ungroup_tab()),
    action("close-duplicate-tabs", &[], |b| b.close_duplicate_tabs()),
    action("archived-tabs", &[], crate::archive::archived_tabs),
    action("tab-overview", &["<Ctrl><Shift>a"], |b| b.toggle_overview()),
    action("next-workspace", &["<Ctrl><Alt>Page_Down"], |b| b.cycle_workspace(true)),
    action("previous-workspace", &["<Ctrl><Alt>Page_Up"], |b| b.cycle_workspace(false)),
    action("new-workspace", &[], |b| b.new_workspace()),
    action("edit-workspace", &[], |b| b.edit_workspace(b.workspace())),
    action("split-view", &["<Ctrl><Alt>s"], |b| b.toggle_split()),
    action("toggle-sidebar", &["<Ctrl><Alt>z"], |b| b.toggle_sidebar()),
    action("next-tab", &["<Ctrl>Tab", "<Ctrl>Page_Down"], |b| b.cycle_tab(1)),
    action("previous-tab", &["<Ctrl><Shift>Tab", "<Ctrl>Page_Up"], |b| b.cycle_tab(-1)),
    action("move-tab-right", &["<Ctrl><Shift>Page_Down"], |b| b.move_tab(true)),
    action("move-tab-left", &["<Ctrl><Shift>Page_Up"], |b| b.move_tab(false)),
    action("tab-1", &["<Ctrl>1"], |b| b.select_tab(0)),
    action("tab-2", &["<Ctrl>2"], |b| b.select_tab(1)),
    action("tab-3", &["<Ctrl>3"], |b| b.select_tab(2)),
    action("tab-4", &["<Ctrl>4"], |b| b.select_tab(3)),
    action("tab-5", &["<Ctrl>5"], |b| b.select_tab(4)),
    action("tab-6", &["<Ctrl>6"], |b| b.select_tab(5)),
    action("tab-7", &["<Ctrl>7"], |b| b.select_tab(6)),
    action("tab-8", &["<Ctrl>8"], |b| b.select_tab(7)),
    action("last-tab", &["<Ctrl>9"], |b| b.select_tab(b.tabs.n_pages() - 1)),
    action("home", &["<Alt>Home"], |b| b.go_home()),
    action("address", &["<Ctrl>l", "F6"], |b| b.focus_address()),
    action("bookmark", &["<Ctrl>d"], |b| b.toggle_bookmark()),
    action("bookmarks", &["<Ctrl><Shift>o"], r3dbrowser_widgets::bookmarks::show),
    action("back", &["<Alt>Left"], |b| b.go_back()),
    action("forward", &["<Alt>Right"], |b| b.with_view(|v| v.forward())),
    action("reload", &["<Ctrl>r", "F5"], |b| b.reload(false)),
    action("reload-all", &["<Ctrl><Shift>r", "<Ctrl>F5"], |b| b.reload(true)),
    // The toolbar button, which is one or the other.
    action("reload-or-stop", &[], |b| match b.current().and_then(|tab| tab.view()) {
        Some(view) if b.loading.get() => view.stop(),
        _ => b.reload(false),
    }),
    action("find", &["<Ctrl>f"], |b| b.show_find()),
    action("print", &["<Ctrl>p"], |b| b.print_page()),
    action("save-pdf", &[], |b| b.save_pdf()),
    action("install-app", &[], |b| b.install_app()),
    action("dark-site", &["<Ctrl><Alt>d"], |b| b.toggle_dark_site()),
    action("sync-now", &[], |b| b.sync_now()),
    action("update-filters", &[], |b| b.update_filters()),
    action("import", &[], |b| b.import()),
    action("reader-view", &["<Ctrl><Alt>r"], |b| b.toggle_reader()),
    action("translate-page", &[], |b| b.translate_page()),
    action("summarize-kagi", &["<Ctrl><Alt>k"], |b| b.summarize_page()),
    action("send-tab-to-device", &[], |b| b.choose_device()),
    // A switch of the settings takes over the name in the window: this is for the keys and the palette.
    action("vertical-tabs", &[], |b| drop(WidgetExt::activate_action(&b.window, "win.vertical-tabs", None))),
    action("qr-code", &[], |b| b.show_qr_code()),
    action("save-page", &["<Ctrl>s"], |b| b.save_page()),
    action("screenshot", &["<Ctrl><Shift>s"], |b| b.screenshot()),
    action("picture-in-picture", &["<Ctrl><Alt>p"], |b| b.toggle_pip()),
    action("zoom-in", &["<Ctrl>plus", "<Ctrl>equal"], |b| b.zoom(Some(1.1))),
    action("zoom-out", &["<Ctrl>minus"], |b| b.zoom(Some(1.0 / 1.1))),
    action("zoom-reset", &["<Ctrl>0"], |b| b.zoom(None)),
    action("fullscreen", &["F11"], |b| b.window.set_fullscreened(!b.window.is_fullscreen())),
    action("inspect", &["F12", "<Ctrl><Shift>i"], |b| b.with_view(|v| v.inspect())),
    action("task-manager", &["<Shift>Escape"], crate::tasks::show),
    action("command-palette", &["<Ctrl>k"], crate::palette::open),
    action("passwords", &[], password_page::open),
    action("agent-control", &[], crate::agent::preferences),
    action("shortcuts", &["<Ctrl>question"], |b| r3dbrowser_widgets::shortcuts::show::<Shared>(b, None)),
    action("settings", &["<Ctrl>comma"], |b| settings_window::open(b, "general")),
    action("sync", &[], |b| settings_window::open(b, "sync")),
    action("extensions", &[], |b| settings_window::open(b, "extensions")),
    action("check-for-updates", &[], |b| b.check_for_updates(true)),
    action("about", &[], |b| dialogs::about(&b.window, &b.logo)),
];

/// Every command's name, and the default shortcuts of those that only this version has.
pub fn actions() -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
    ACTIONS.iter().map(|action| (action.name, action.keys))
}

/// A page that fills the screen, as a video does.
struct FullScreen {
    tab: Weak<Tab>,
    /// Whether the window filled the screen before the page did, which `F11` does.
    window_did: bool,
}

thread_local! {
    /// The browser opens again after the update that is installed as it ends.
    pub static RESTART: Cell<bool> = const { Cell::new(false) };
}

/// What the button of a note does.
enum Noted {
    File(PathBuf),
    /// A file to open, not to show in its folder.
    Open(PathBuf),
    /// Another device sent this page.
    Tab(String),
    /// A new version is ready: the button closes the browser for it, and opens it again.
    Update,
    Crashes(crash::Found),
    /// Tabs were closed together: the button brings them back.
    Undo,
    /// A crash report was sent without asking: the button stops that.
    Sent,
    /// An extension has something to say, by the key it is known by. It hears of a click by the token.
    Extension { key: String, token: String },
}

pub struct Browser {
    /// Tells it from all other windows there were.
    pub id: u32,
    window: adw::ApplicationWindow,
    /// The buttons of extensions. Not there without any.
    pub extension_bar: gtk::Box,
    pub tabs: adw::TabView,
    pub all: RefCell<Vec<Rc<Tab>>>,
    /// The tab in front, as of when `selected` last ran.
    pub front: RefCell<Weak<Tab>>,
    pub tab_menu: TabMenu,
    /// The sidebar, groups, workspaces and split views.
    pub layout: crate::layout::Layout,
    /// Nothing done in this window is remembered.
    pub private: bool,
    /// What shows containers, and what else accounts.rs keeps for a window.
    pub accounts: crate::accounts::OfWindow,
    shared: Rc<Shared>,
    bar: Rc<UrlBar<Browser>>,
    /// The bookmarks as the menu lists them, and what is open on the account's other devices.
    /// Everything above the page.
    bars: [gtk::Widget; 4],
    full_screen: RefCell<Option<FullScreen>>,
    back: gtk::Button,
    forward: gtk::Button,
    reload: gtk::Button,
    /// Only there if the settings say so.
    pub home: gtk::Button,
    pub menu: gtk::MenuButton,
    pub downloads_button: OnceCell<Rc<crate::downloads::Button>>,
    /// Sites where a private window blocks ads differently from the saved choice.
    flipped: RefCell<BTreeSet<String>>,
    /// What is told about a site when its lock is clicked.
    about_site: glib::WeakRef<gtk::Popover>,
    find: gtk::SearchBar,
    pub find_entry: gtk::SearchEntry,
    pub find_count: gtk::Label,
    note: adw::Banner,
    /// What the note's button does: shows a download in its folder, or asks about a crash.
    noted: RefCell<Option<Noted>>,
    /// Counts the notes, so that each is only hidden by its own timer.
    notes: Cell<u32>,
    /// Addresses, titles and containers of closed tabs, the last one at the end.
    pub closed: RefCell<Vec<(String, String, Option<u32>)>>,
    /// There is a print dialog, or something is being printed.
    pub printing: Cell<bool>,
    /// The window that asks where a page is printed to is open for as long as this is there.
    pub asking_to_print: RefCell<std::rc::Weak<()>>,
    /// Whether the page in front is still loading.
    loading: Cell<bool>,
    /// The buttons of reader view and the like.
    pub tools: crate::covers::Tools,
}

impl std::ops::Deref for Browser {
    type Target = Rc<Shared>;

    fn deref(&self) -> &Rc<Shared> {
        &self.shared
    }
}

fn button(icon: &str, tip: &str, action: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tip).action_name(format!("win.{action}")).build()
}

/// The names of all commands this version has.
pub fn commands() -> impl Iterator<Item = &'static str> {
    ACTIONS.iter().map(|action| action.name)
}

/// The keys of a command as they are now: the user's own, or the defaults.
pub fn keys_of(settings: &Settings, name: &str) -> Vec<String> {
    let own = ACTIONS.iter().find(|action| action.name == name).map_or(&[][..], |action| action.keys);
    crate::shortcuts::keys(settings, name, own)
}

/// The command for a key, if it has one. `key` is the one without Shift, such as "t" or "1".
fn command(settings: &Settings, key: gdk::Key, held: gdk::ModifierType) -> Option<&'static Action> {
    let name = crate::shortcuts::pressed(settings, key, held)?;
    ACTIONS.iter().find(|action| action.name == name)
}

impl Browser {
    /// The browser as it was when it was closed. Returns the window that was used last.
    pub fn new(app: &adw::Application, data: &Path) -> Rc<Self> {
        let shared = Shared::open(data);
        let startup = shared.settings.borrow().startup;
        // Left by a restart into a new version, which brings the tabs back whatever the setting.
        let restarted = std::fs::remove_file(data.join("restore-once")).is_ok();
        let mut saved = if startup == Startup::RestoreTabs || restarted { shared.saved_tabs() } else { Vec::new() };
        // The first start, or one after a start with nothing open.
        if saved.is_empty() {
            saved.push(KeptWindow::default());
        }
        let mut last = None;
        for kept in &saved {
            let window = Self::build(app, shared.clone(), false);
            if kept.tabs.is_empty() {
                window.start_with(startup == Startup::Homepage);
            } else {
                window.restore(kept);
            }
            if let Some(before) = last.replace(window)
                && !crate::apps::unshown()
            {
                Self::present(&before);
            }
        }
        extensions::start(&shared);
        last.expect("there is at least one")
    }

    /// Another window, without a tab.
    pub fn empty_window(&self, private: bool) -> Rc<Self> {
        let app = self.window.application().and_downcast().expect("every window has one");
        Self::build(&app, self.shared.clone(), private)
    }

    /// Another window with a blank tab.
    pub fn open_window(&self, private: bool) -> Rc<Self> {
        let window = self.empty_window(private);
        if private { window.open("", true) } else { window.new_tab() }
        window.present();
        window
    }

    fn build(app: &adw::Application, shared: Rc<Shared>, private: bool) -> Rc<Self> {
        let settings = shared.settings.borrow().clone();
        let tabs = adw::TabView::new();
        tabs.set_shortcuts(adw::TabViewShortcuts::empty()); // Every shortcut is a command, which the user can change.
        let back = button("go-previous-symbolic", "Back", "back");
        let forward = button("go-next-symbolic", "Forward", "forward");
        let reload = button("view-refresh-symbolic", "Reload", "reload-or-stop");
        let home = button("go-home-symbolic", "Homepage", "home");
        let bar = UrlBar::new();
        // A window of its own: nothing GTK draws can be seen on top of WebKit's window.
        bar.attach_window();
        crate::drops::take_text(&bar.entry, clone!(
            #[weak(rename_to = entry)]
            bar.entry,
            move |text| {
                let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
                entry.grab_focus();
                entry.set_text(line);
                entry.set_position(-1);
            }
        ));
        let menu = gtk::MenuButton::builder().icon_name("open-menu-symbolic").tooltip_text("Menu").primary(true).build();
        let header = adw::HeaderBar::builder().title_widget(&bar.entry).build();
        header.pack_start(&back);
        header.pack_start(&forward);
        header.pack_start(&reload);
        header.pack_start(&home);
        header.pack_end(&menu);
        if private {
            let mark = gtk::Box::builder().spacing(6).tooltip_text("Nothing done in this window is remembered").css_classes(["private-mark"]).build();
            mark.append(&gtk::Image::from_icon_name("view-conceal-symbolic"));
            mark.append(&gtk::Label::new(Some("Private")));
            header.pack_end(&mark);
        }
        let downloads_place = gtk::Box::default();
        header.pack_end(&downloads_place);
        let extension_bar = gtk::Box::builder().visible(false).build();
        header.pack_end(&extension_bar);
        let tools = crate::covers::Tools::new();
        header.pack_end(&tools.bar);

        let find_entry = gtk::SearchEntry::builder().placeholder_text("Find in page").width_request(280).build();
        let find_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        find_row.append(&find_entry);
        for (icon, tip, signal) in [("go-up-symbolic", "Previous match", "previous-match"), ("go-down-symbolic", "Next match", "next-match")] {
            let step = gtk::Button::builder().icon_name(icon).tooltip_text(tip).build();
            step.connect_clicked(clone!(
                #[weak]
                find_entry,
                move |_| find_entry.emit_by_name::<()>(signal, &[])
            ));
            find_row.append(&step);
        }
        let find_count = gtk::Label::builder().width_chars(11).xalign(0.0).css_classes(["dim-label", "numeric"]).build();
        find_row.append(&find_count);
        let find = gtk::SearchBar::builder().child(&find_row).show_close_button(true).build();
        find.connect_entry(&find_entry);

        let note = adw::Banner::new("");
        let tab_bar = adw::TabBar::builder().view(&tabs).autohide(false).build();
        let new_tab = button("tab-new-symbolic", "New tab", "new-tab");
        new_tab.add_css_class("flat");
        new_tab.add_css_class("new-tab-button");
        tab_bar.set_end_action_widget(Some(&new_tab));
        // All bars are above the page: nothing GTK draws can be seen on top of WebKit's window.
        let toolbar = adw::ToolbarView::builder().content(&tabs).build();
        let bars: [gtk::Widget; 4] = [header.upcast(), tab_bar.upcast(), note.clone().upcast(), find.clone().upcast()];
        bars.iter().for_each(|bar| toolbar.add_top_bar(bar));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("R3DBrowser")
            .default_width(settings.window_size.0)
            .default_height(settings.window_size.1)
            .maximized(settings.maximized)
            .content(&toolbar)
            .build();
        window.set_size_request(480, 320);
        if private {
            window.add_css_class("private");
        }

        thread_local!(static NEXT: Cell<u32> = const { Cell::new(1) });
        let browser = Rc::new(Self {
            id: NEXT.replace(NEXT.get() + 1),
            window,
            extension_bar,
            tabs,
            all: RefCell::default(),
            front: RefCell::default(),
            tab_menu: TabMenu::default(),
            layout: Default::default(),
            private,
            accounts: Default::default(),
            shared,
            bar,
            bars,
            full_screen: RefCell::default(),
            back,
            forward,
            reload,
            home,
            menu: menu.clone(),
            downloads_button: OnceCell::new(),
            flipped: RefCell::default(),
            about_site: glib::WeakRef::new(),
            find,
            find_entry,
            find_count,
            note,
            noted: RefCell::default(),
            notes: Cell::default(),
            closed: RefCell::default(),
            printing: Cell::default(),
            asking_to_print: RefCell::default(),
            loading: Cell::default(),
            tools,
        });
        browser.shared.windows.borrow_mut().push(browser.clone());
        browser.apply_theme();
        browser.apply_layout();
        browser.connect(app);
        browser.connect_tabs();
        browser.connect_layout();
        browser.connect_containers();
        browser.connect_downloads(&downloads_place);
        crate::agent::connect_window(&browser, &toolbar);
        extensions::show_buttons(&browser);
        extensions::window_event(&browser, "windows.onCreated");
        r3dbrowser_widgets::menu::attach(&browser, &menu);
        // WebKit's windows are children of this one, which must not paint over them.
        WidgetExt::realize(&browser.window);
        // SAFETY: the window exists from here to the end of the program.
        unsafe {
            let style = GetWindowLongPtrW(browser.hwnd(), GWL_STYLE);
            SetWindowLongPtrW(browser.hwnd(), GWL_STYLE, style | WS_CLIPCHILDREN as isize);
        }
        // Windows gives the keyboard to this window, not to the page, when the user comes back from
        // another program or changes the window's size. (GTK's `is-active` is something else: it
        // turns true whenever this window takes the keyboard from the page.)
        if let Some(surface) = browser.window.surface().and_downcast::<gdk::Toplevel>() {
            surface.connect_state_notify(clone!(
                #[weak]
                browser,
                move |_| {
                    if browser.window.is_active() && browser.shared.used(&browser) {
                        extensions::window_event(&browser, "windows.onFocusChanged");
                    }
                    browser.settle_keyboard();
                }
            ));
        }
        browser
    }

    fn connect(self: &Rc<Self>, app: &adw::Application) {
        for action in ACTIONS {
            let entry = gio::SimpleAction::new(action.name, None);
            entry.connect_activate(clone!(
                #[weak(rename_to = this)]
                self,
                move |_, _| (action.run)(&this)
            ));
            self.window.add_action(&entry);
        }
        let keys: Vec<(&str, Vec<String>)> = ACTIONS.iter().map(|action| (action.name, crate::shortcuts::keys(&self.settings.borrow(), action.name, action.keys))).collect();
        for (name, keys) in &keys {
            app.set_accels_for_action(&format!("win.{name}"), &keys.iter().map(String::as_str).collect::<Vec<_>>());
        }
        self.add_choice("search", self.settings.borrow().search.clone(), |settings, search| settings.search = search);
        self.add_choice("accent", self.settings.borrow().accent_hue.to_string(), |settings, hue| {
            settings.accent_hue = hue.parse().unwrap_or(ACCENTS[0].1)
        });
        let scheme = format!("{:?}", self.settings.borrow().scheme);
        self.add_choice("scheme", scheme, |settings, scheme| {
            settings.scheme = match scheme.as_str() {
                "Light" => Scheme::Light,
                "System" => Scheme::System,
                _ => Scheme::Dark,
            }
        });
        self.add_switch("block-ads", self.settings.borrow().block_ads, |this, on| {
            this.settings.borrow_mut().block_ads = on;
            if let Some(blocker) = this.blocker.get() {
                blocker.set_on(on);
            }
            this.renew_scripts();
        });
        self.add_switch("https-only", self.settings.borrow().https_only, |this, on| {
            this.settings.borrow_mut().https_only = on;
            if let Some(blocker) = this.blocker.get() {
                blocker.set_https_only(on);
            }
        });
        self.add_switch("reject-cookies", self.settings.borrow().reject_cookies, |this, on| {
            this.settings.borrow_mut().reject_cookies = on;
            this.renew_scripts();
        });
        self.add_switch("fingerprinting", self.protects(), |this, on| {
            this.settings.borrow_mut().fingerprinting = if on { Fingerprinting::Standard } else { Fingerprinting::Off };
            this.renew_scripts();
        });
        let autoplay = format!("{:?}", self.settings.borrow().autoplay);
        self.add_choice("autoplay", autoplay, |settings, autoplay| {
            settings.autoplay = match autoplay.as_str() {
                "Allow" => Autoplay::Allow,
                "BlockAll" => Autoplay::BlockAll,
                _ => Autoplay::BlockAudio,
            }
        });
        self.add_switch("spell-check", self.settings.borrow().spell_check, |this, on| {
            this.settings.borrow_mut().spell_check = on;
            if let Some(engine) = this.engine.get() {
                engine.check_spelling(on.then(spelling::languages).as_deref());
            }
        });
        let dark = format!("{:?}", self.settings.borrow().dark_pages);
        self.add_choice("dark-pages", dark, |settings, dark| {
            if let Some(choice) = r3dbrowser_core::dark::CHOICES.iter().find(|choice| format!("{:?}", choice.1) == dark) {
                settings.dark_pages = choice.1;
            }
        });
        self.add_switch("vertical-tabs", self.settings.borrow().vertical_tabs, |this, on| {
            this.settings.borrow_mut().vertical_tabs = on;
            this.tab_layout_changed();
        });
        self.add_switch("auto-update", self.settings.borrow().auto_update, |this, on| this.settings.borrow_mut().auto_update = on);
        adw::StyleManager::default().connect_dark_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.apply_theme()
        ));

        self.bar.connect(self);
        self.tools.key.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.fill_password()
        ));
        self.tools.shield.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.toggle_blocking()
        ));

        // A click on the toolbar does not take the keyboard from WebKit's window by itself.
        let click = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        click.connect_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            move |gesture, _, _, _| {
                // But for what is shown for a field of the page, which would close.
                let surface = gesture.current_event().and_then(|event| event.surface());
                if !surface.is_some_and(|surface| this.current().is_some_and(|tab| tab.picks_in(&surface))) {
                    this.take_keyboard();
                }
            }
        ));
        self.window.add_controller(click);
        // The side buttons of a mouse, over the bars. GTK has numbered them in two ways.
        let side = gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        side.connect_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            move |gesture, _, _, _| {
                match gesture.current_button() {
                    4 | 8 => this.side_button(false),
                    5 | 9 => this.side_button(true),
                    _ => return,
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        ));
        self.window.add_controller(side);
        // Afterwards the page has it again. Not from the gesture: a button that is clicked ends it.
        let release = gtk::EventControllerLegacy::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        release.connect_event(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, event| {
                if event.event_type() == gdk::EventType::ButtonRelease {
                    this.settle_keyboard();
                }
                glib::Propagation::Proceed
            }
        ));
        self.window.add_controller(release);

        self.tabs.connect_selected_page_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                glib::idle_add_local_once(move || this.selected());
            }
        ));
        self.tabs.connect_close_page(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |tabs, page| {
                this.note_closed(page);
                tabs.close_page_finish(page, true);
                glib::Propagation::Stop
            }
        ));
        self.tabs.connect_page_detached(clone!(
            #[weak(rename_to = this)]
            self,
            move |tabs, page, _| {
                if this.layout.spaces.switching() {
                    return; // It stays in this window, in another workspace.
                }
                let gone = this.tab_of(page);
                gone.iter().for_each(|tab| this.split_left(tab));
                if let Some(tab) = gone.as_ref().filter(|_| !tabs.is_transferring_page()) {
                    extensions::closed(&this, tab);
                }
                this.all.borrow_mut().retain(|tab| tab.page() != page);
                if tabs.is_transferring_page() {
                    // Another window is about to get it, or this one again. Until then no page is in
                    // the way: one would take the tab for something dropped on it.
                    this.pages_reachable(false);
                    gone.iter().for_each(|tab| tab.close_panels());
                    gone.iter().for_each(|tab| tab.end_requests());
                    gone.iter().for_each(|tab| tab.leave());
                    this.moving.borrow_mut().extend(gone);
                    return; // A window it leaves empty closes once it has arrived.
                }
                if let Some(tab) = &gone {
                    tab.close_panels();
                    tab.end_requests();
                }
                drop(gone); // After the borrow, as this closes the web page.
                this.save_soon();
                this.emptied();
            }
        ));

        self.find_entry.connect_search_changed(clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| this.find_next(&entry.text(), false)
        ));
        self.find_entry.connect_next_match(clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| this.find_next(&entry.text(), false)
        ));
        self.find_entry.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| this.find_next(&entry.text(), false)
        ));
        self.find_entry.connect_previous_match(clone!(
            #[weak(rename_to = this)]
            self,
            move |entry| this.find_next(&entry.text(), true)
        ));
        self.find.connect_search_mode_enabled_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |find| {
                if !find.is_search_mode() {
                    this.with_view(|view| view.end_find());
                    this.focus_page();
                }
            }
        ));
        self.note.connect_button_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |note| {
                note.set_revealed(false);
                match this.noted.take() {
                    Some(Noted::File(path)) => {
                        let file = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
                        file.open_containing_folder(Some(&this.window), gio::Cancellable::NONE, |_| {});
                    }
                    Some(Noted::Open(path)) => gtk::FileLauncher::new(Some(&gio::File::for_path(path))).launch(Some(&this.window), gio::Cancellable::NONE, |_| {}),
                    Some(Noted::Tab(url)) => {
                        if !Host::switch_to(&this, &url) {
                            this.open(&url, true);
                        }
                    }
                    Some(Noted::Crashes(found)) => this.ask_about_crashes(found),
                    Some(Noted::Extension { token, .. }) => r3dbrowser_core::extensions::api::notice_clicked::<Shared>(&this, &token),
                    Some(Noted::Undo) => this.reopen_closed(),
                    Some(Noted::Update) => {
                        // The tabs come back after it, whatever the settings say a start opens.
                        let _ = std::fs::write(this.data.join("restore-once"), "");
                        RESTART.set(true);
                        this.quit();
                    }
                    Some(Noted::Sent) => {
                        this.settings.borrow_mut().send_crash_reports = false;
                        this.save_settings();
                    }
                    None => {}
                }
            }
        ));
        self.window.connect_fullscreened_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |window| {
                if !window.is_fullscreen() {
                    this.end_full_screen(); // F11, or Windows itself.
                }
            }
        ));
        self.menu.connect_active_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.settle_keyboard()
        ));
        self.window.connect_close_request(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |window| {
                // An app's window has a size of its own, and a private one leaves nothing behind.
                if this.normal() && !window.is_fullscreen() {
                    if !window.is_maximized() {
                        this.settings.borrow_mut().window_size = window.default_size();
                    }
                    this.settings.borrow_mut().maximized = window.is_maximized();
                }
                this.end_all_pip();
                this.save_settings();
                this.extensions.close_popup();
                extensions::window_event(&this, "windows.onRemoved");
                let shared = this.shared.clone();
                shared.closed(&this);
                if !shared.windows.borrow().is_empty() {
                    // The others go on, so this one's pages have to end by themselves.
                    drop(this.all.take());
                }
                glib::Propagation::Proceed
            }
        ));
    }

    /// A setting of the menu that is on or off.
    fn add_switch(self: &Rc<Self>, name: &str, on: bool, set: fn(&Rc<Self>, bool)) {
        let action = gio::SimpleAction::new_stateful(name, None, &on.to_variant());
        action.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |action, _| {
                let on = !action.state().and_then(|state| state.get::<bool>()).unwrap_or_default();
                action.set_state(&on.to_variant());
                set(&this, on);
                this.tell_others(action);
                this.save_settings();
            }
        ));
        self.window.add_action(&action);
    }

    /// The menus of the other windows show a setting as it was just chosen in this one.
    fn tell_others(&self, chosen: &gio::SimpleAction) {
        for other in self.others(self) {
            let action = other.window.lookup_action(&chosen.name()).and_downcast::<gio::SimpleAction>();
            if let (Some(action), Some(state)) = (action, chosen.state()) {
                action.set_state(&state);
            }
        }
    }

    /// A setting picked from a list in the menu.
    fn add_choice(self: &Rc<Self>, name: &str, now: String, set: fn(&mut Settings, String)) {
        let action = gio::SimpleAction::new_stateful(name, Some(glib::VariantTy::STRING), &now.to_variant());
        action.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |action, value| {
                let Some(value) = value.and_then(|v| v.get::<String>()) else { return };
                action.set_state(&value.to_variant());
                set(&mut this.settings.borrow_mut(), value);
                this.tell_others(action);
                this.apply_theme();
                this.save_settings();
            }
        ));
        self.window.add_action(&action);
    }

    pub fn apply_theme(&self) {
        let manager = adw::StyleManager::default();
        let scheme = match self.settings.borrow().scheme {
            Scheme::Dark => adw::ColorScheme::ForceDark,
            Scheme::Light => adw::ColorScheme::ForceLight,
            Scheme::System => adw::ColorScheme::Default,
        };
        if manager.color_scheme() != scheme {
            manager.set_color_scheme(scheme);
        }
        // Only this version has the note, so its look is not in the shared style. Nothing is written
        // in a page's area: its colour is what the window over it asks for before there is a page.
        const OWN: &str = "banner > revealer > widget { background: var(--ink-200); color: var(--ink-800); }
            .page-area { color: var(--window-bg-color); }
            .gesture-ink { color: var(--ink-800); }
            popover.page-panel-window > contents { padding: 0; border: none; background: none; box-shadow: none; }
            popover.page-panel-window .page-panel { margin: 0; }
            popover.link-address > contents { padding: 3px 10px; border-radius: 6px; }
            .private-mark { background: var(--accent-bg-color); color: var(--accent-fg-color); border-radius: 999px; padding: 3px 12px; margin: 6px; font-weight: bold; }";
        crate::page_menu::dress(manager.is_dark());
        self.css.load_from_string(&(self.settings.borrow().css(manager.is_dark(), &self.data.join("themes")) + OWN + &crate::layout::css() + &crate::containers::css()));
        self.apply_dark_pages();
    }

    pub fn tab_bar(&self) -> &gtk::Widget {
        &self.bars[1]
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    pub fn present(self: &Rc<Self>) {
        self.window.present();
        // GTK gives a window that is open already the keyboard, but leaves it behind those of other
        // programs. A link clicked there comes with the right to be in front (see single.rs).
        // SAFETY: a plain call, for the window just shown.
        unsafe { SetForegroundWindow(self.hwnd()) };
        self.selected();
    }

    /// The Windows handle of the window, which WebKit's windows are placed in.
    pub fn hwnd(&self) -> HWND {
        let surface = self.window.surface().and_downcast::<Win32Surface>().expect("the window is realized first");
        surface.handle().0 as HWND
    }

    /// WebKit starts with the first web page, so that a blank window opens at once. The ad
    /// blocker starts with it, and pages wait only until it has found the lists it compiled before.
    pub fn engine(self: &Rc<Self>) -> &Engine {
        self.engine.get_or_init(|| {
            let engine = Engine::new(&self.data.join("webkit"));
            extensions::attach(self, &engine);
            crate::location::attach();
            crate::notices::attach(self);
            engine.set_scripts(self.scripts());
            self.calls.replace(crate::calls::scripts(&self.settings.borrow()));
            self.restore_certificates(&engine);
            let settings = self.settings.borrow();
            engine.check_spelling(settings.spell_check.then(spelling::languages).as_deref());
            engine.set_font_sizes(settings.font_size, settings.min_font_size);
            engine.refuse_cookies_of_others(settings.block_third_party_cookies);
            let this = Rc::downgrade(self);
            let failed = move |why: &str| {
                if let Some(this) = this.upgrade() {
                    this.notify(&format!("Could not set up the ad blocker: {why}"), None);
                }
            };
            // Not for an agent's own browser: it would fetch and compile the lists at every start. As on Linux.
            if !crate::agent::headless()
                && let Some(blocker) = Blocker::start(&engine, self.data.join("filters"), settings.block_ads, Lists::of(&settings), failed)
            {
                if settings.https_only {
                    blocker.set_https_only(true);
                }
                let _ = self.blocker.set(blocker);
            }
            engine
        })
    }

    /// The window's size in a page's pixels. Those are GTK's, but for scales between whole numbers,
    /// which WebKit draws at the nearest one (see `View::set_scale`).
    pub fn size_for_pages(&self) -> (f64, f64) {
        let scale = self.window.surface().map_or(1.0, |surface| surface.scale());
        let by = scale / scale.round().max(1.0);
        ((f64::from(self.window.width()) * by).round(), (f64::from(self.window.height()) * by).round())
    }

    /// Whether sites are kept from recognising this computer.
    fn protects(&self) -> bool {
        self.settings.borrow().fingerprinting != Fingerprinting::Off
    }

    /// The script that does it, if they are. Made once, so that a site reads the same all session.
    fn protection(&self) -> Option<std::borrow::Cow<'_, str>> {
        if !self.protects() {
            return None;
        }
        let script = self.protection.get_or_init(fingerprint::script);
        // But for the sites the user took out, under the lock in the address bar.
        let exempt = fingerprint::exempt(&self.settings.borrow());
        Some(if exempt.is_empty() { script.as_str().into() } else { fingerprint::except(script, &exempt).into() })
    }

    /// The same for private windows, with a key of their own that lasts while one of them is open.
    fn private_protection(&self) -> Option<std::borrow::Cow<'_, str>> {
        // Always: neither the setting nor what is remembered for sites holds there.
        Some(self.accounts_of_all().private_seeds.borrow_mut().get_or_insert_with(fingerprint::script).clone().into())
    }

    /// The same for the pages of containers, each with a key of its own.
    fn container_protection(&self) -> Rc<dyn Fn(u32) -> Option<String>> {
        let (on, exempt) = (self.protects(), fingerprint::exempt(&self.settings.borrow()));
        let seeds = self.accounts_of_all().container_seeds.clone();
        Rc::new(move |id| {
            let script = on.then(|| seeds.borrow_mut().entry(id).or_insert_with(fingerprint::script).clone())?;
            Some(if exempt.is_empty() { script } else { fingerprint::except(&script, &exempt) })
        })
    }

    pub fn scripts(&self) -> Scripts<'_> {
        let settings = self.settings.borrow();
        let dark_theme = adw::StyleManager::default().is_dark();
        let dark = r3dbrowser_core::dark::shared_script(&settings, dark_theme);
        let private_dark = r3dbrowser_core::dark::shared_script(&Settings { permissions: Default::default(), ..settings.clone() }, dark_theme);
        let passkeys = Some((crate::passkeys::PAGE, crate::passkeys::BRIDGE));
        Scripts { protection: self.protection(), private_protection: self.private_protection(), container_protection: self.container_protection(), block_ads: settings.block_ads && !self.ads_allowed("www.youtube.com"), private_dark, reject_cookies: settings.reject_cookies, dark, calls: crate::calls::scripts(&settings), passkeys }
    }

    /// The theme or a setting has changed: every page that is open follows, without being loaded
    /// again. A script from here reaches a page and not its frames: those that were loaded without
    /// the look for light pages follow when they are next loaded.
    pub fn apply_dark_pages(&self) {
        let Some(engine) = self.engine.get() else { return };
        let dark = adw::StyleManager::default().is_dark();
        let now = Some((dark, self.scripts().dark));
        if *self.dark.borrow() == now {
            return;
        }
        self.dark.replace(now);
        engine.set_scripts(self.scripts());
        for tab in self.windows.borrow().iter().flat_map(|window| window.all.borrow().clone()) {
            let Some(view) = tab.view() else { continue };
            view.set_dark(dark);
            if r3dbrowser_core::dark::wanted(&self.settings.borrow(), &tab.uri(), dark, tab.browser().is_some_and(|browser| browser.private)) {
                view.call(&format!("{}\nr3dDark.start()", r3dbrowser_core::dark::source()), &[], |_| {});
            } else {
                view.call("globalThis.r3dDark?.stop()", &[], |_| {});
            }
        }
    }

    /// After a change of what our scripts are to do. A page keeps those it was given when it loaded.
    fn renew_scripts(&self) {
        if let Some(engine) = self.engine.get() {
            engine.set_scripts(self.scripts());
            self.with_view(|view| view.reload(false));
        }
    }

    /// Runs `act` when a page may load: at once, but for the first milliseconds after a start, while
    /// the ad blocker finds its compiled lists and the installed extensions, if there are any, start.
    pub fn once_pages_may_load(&self, act: impl FnOnce() + 'static) {
        let shared = self.shared.clone();
        self.extensions.once_ready(move || match shared.blocker.get() {
            Some(blocker) => blocker.once_read(act),
            None => act(),
        });
    }

    /// Its number if it is a private window, which keeps cookies of its own.
    pub fn private_number(&self) -> Option<u32> {
        self.private.then_some(self.id)
    }

    /// With HTTPS everywhere, a page whose site may show ads has no rule list that would see to it: it
    /// is asked for again. Returns whether it was. Not for names of the local network, as in the list.
    pub fn insists_on_https(self: &Rc<Self>, tab: &Rc<Tab>, to: &Going) -> bool {
        let host = address::host(to.uri);
        let public = host.rsplit_once('.').is_some_and(|(_, last)| last.starts_with(|c: char| c.is_ascii_alphabetic()) && !["local", "localhost", "lan", "internal", "arpa"].contains(&last));
        let Some(rest) = to.uri.strip_prefix("http://").filter(|_| to.whole_page && public && to.method() == "GET") else { return false };
        // Not a port of its own, where there is no HTTPS.
        if rest.split('/').next().is_some_and(|name| name.contains(':')) || !self.settings.borrow().https_only || !self.ads_allowed(&host) {
            return false;
        }
        let (tab, uri) = (tab.clone(), format!("https://{rest}"));
        glib::idle_add_local_once(move || tab.load(&uri));
        true
    }

    /// A page is about to go to this address: the ads that its site serves itself are to be hidden,
    /// unless the user lets it show them.
    pub fn hide_ads_on(&self, uri: &str) {
        let host = address::host(uri);
        if host.is_empty() {
            return;
        }
        if let (Some(engine), Some(blocker)) = (self.engine.get(), self.blocker.get()) {
            let hides = self.settings.borrow().block_ads && !self.ads_allowed(&host);
            engine.hide_on(&host, &if hides { blocker.hiding_css(&host) } else { String::new() });
        }
    }

    pub fn tab_of(&self, page: &adw::TabPage) -> Option<Rc<Tab>> {
        self.all.borrow().iter().find(|tab| tab.page() == page).cloned()
    }

    pub fn current(&self) -> Option<Rc<Tab>> {
        self.tabs.selected_page().and_then(|page| self.tab_of(&page))
    }

    /// A line in what is told about a site, with a switch that also closes it.
    pub fn site_switch(self: &Rc<Self>, content: &gtk::Box, popover: &gtk::Popover, text: &str, on: bool, set: impl Fn(&Rc<Self>, bool) + 'static) -> gtk::Switch {
        let switch = gtk::Switch::builder().active(on).valign(gtk::Align::Center).build();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&gtk::Label::builder().label(text).xalign(0.0).hexpand(true).build());
        line.append(&switch);
        content.append(&line);
        switch.connect_active_notify(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            popover,
            move |switch| {
                set(&this, switch.is_active());
                popover.popdown();
            }
        ));
        switch
    }

    /// Whether ads are left alone on a site. A private window knows the saved answers, and keeps its own to itself.
    pub fn ads_allowed(&self, host: &str) -> bool {
        self.store.is_unblocked(host) != self.flipped.borrow().contains(host)
    }

    fn toggle_blocking(&self) {
        let Some(host) = self.current().map(|tab| address::host(&tab.uri())).filter(|host| !host.is_empty()) else { return };
        if !self.private {
            let _ = self.store.set_unblocked(&host, !self.store.is_unblocked(&host));
        } else if !self.flipped.borrow_mut().remove(&host) {
            self.flipped.borrow_mut().insert(host.to_string());
        }
        // The script against its ads is given to all pages, and looks only which site it is on.
        if host.ends_with("youtube.com")
            && let Some(engine) = self.engine.get()
        {
            engine.set_scripts(self.scripts());
        }
        self.with_view(|view| view.reload(false));
    }

    /// A side button of the mouse, or a key for it. Later: WebKit may still be calling.
    pub fn side_button(self: &Rc<Self>, forward: bool) {
        let this = self.clone();
        glib::idle_add_local_once(move || if forward { this.with_view(|view| view.forward()) } else { this.go_back() });
    }

    pub fn with_view(&self, act: impl FnOnce(&View)) {
        if let Some(view) = self.current().and_then(|tab| tab.view()) {
            act(&view);
        }
    }

    /// What stands in front of a tab's title: the icon of its site, or the first letter of that, or
    /// our own for a blank tab.
    pub fn icon_for(&self, uri: &str) -> Option<gdk::Texture> {
        if uri.is_empty() {
            return Some(self.logo.clone());
        }
        self.icons.of(uri).or_else(|| self.letter_icon(uri, 32.0))
    }

    pub fn add_tab(self: &Rc<Self>, uri: &str, parent: Option<&adw::TabPage>) -> Rc<Tab> {
        let tab = Tab::new(self, uri);
        // Beside the tab it comes from, unless that one is in a workspace that is not on screen.
        let beside = parent.filter(|parent| self.tab_of(parent).is_some_and(|opener| self.in_view(&opener)));
        let page = self.tabs.add_page(&tab.slot, beside);
        page.set_title(if uri.is_empty() { "New Tab" } else { uri });
        page.set_icon(self.icon_for(uri).as_ref());
        tab.set_page(page);
        self.all.borrow_mut().push(tab.clone());
        self.born(&tab, parent);
        self.save_soon();
        extensions::created(self, &tab);
        tab
    }

    /// Opens an address in a new tab. An empty one is for a blank tab, or the page of the extension
    /// that has new tabs.
    pub fn open(self: &Rc<Self>, uri: &str, select: bool) {
        if uri.is_empty() && self.workspace_container().is_none() && extensions::open_new_tab(self, select) {
            return;
        }
        self.open_in(self.workspace_container(), uri, select);
    }

    /// The same, in a container if one is given.
    pub fn open_in(self: &Rc<Self>, container: Option<u32>, uri: &str, select: bool) {
        // Beside the tab in front, in its group, and back to that one when it is closed.
        let parent = self.tabs.selected_page().filter(|_| !uri.is_empty());
        let tab = self.add_tab(uri, parent.as_ref());
        self.set_container(&tab, container);
        if select {
            self.tabs.set_selected_page(tab.page());
        } else {
            tab.wake();
        }
    }

    /// Opens an address given from outside, in the tab in front if that one is blank.
    pub fn open_or_fill(self: &Rc<Self>, uri: &str) {
        match self.current().filter(|tab| tab.is_blank()) {
            Some(tab) => tab.load(uri),
            None => self.open(uri, true),
        }
    }

    /// A tab for a page that another page opened.
    pub fn adopt_page(self: &Rc<Self>, configuration: Ref, parent: &adw::TabPage) -> Rc<View> {
        let tab = self.add_tab("", Some(parent)); // In the container of the tab that opened it.
        let view = View::for_page(configuration, self.hwnd(), Rc::new(Link(Rc::downgrade(&tab))));
        tab.adopt(view.clone());
        // A tab of a workspace that is not on screen opened it: it goes there, and stays behind.
        let elsewhere = self.tab_of(parent).filter(|opener| !self.in_view(opener)).map(|opener| opener.more.workspace.get());
        match elsewhere {
            Some(workspace) => self.move_to_workspace(&[tab], workspace),
            None => self.tabs.set_selected_page(tab.page()),
        }
        view
    }

    pub fn close_page(&self, page: &adw::TabPage) {
        // Where it is: the tabs of a workspace that is not on screen wait in a tab view of their own.
        let view = self.tab_of(page).map_or_else(|| self.tabs.clone(), |tab| self.view_of(&tab));
        view.close_page(page);
    }

    fn select_tab(&self, index: i32) {
        if (0..self.tabs.n_pages()).contains(&index) {
            self.tabs.set_selected_page(&self.tabs.nth_page(index));
        }
    }

    fn cycle_tab(&self, by: i32) {
        if let Some(page) = self.tabs.selected_page() {
            self.select_tab((self.tabs.page_position(&page) + by).rem_euclid(self.tabs.n_pages()));
        }
    }

    /// Another tab is in front now.
    fn selected(self: &Rc<Self>) {
        let front = self.current().map_or(Weak::new(), |tab| Rc::downgrade(&tab));
        if self.full_screen.borrow().as_ref().is_some_and(|full| !full.tab.ptr_eq(&front)) {
            self.end_full_screen(); // The page that filled the screen is closed or behind another.
        }
        let Some(tab) = self.current().filter(|_| self.window.is_mapped()) else { return };
        let another = !self.front.borrow().ptr_eq(&Rc::downgrade(&tab));
        let left = self.front.borrow().upgrade();
        if let Some(left) = &left {
            left.take_picture(|| {});
        }
        self.tab_left(left, &tab);
        self.show_requests();
        self.note_front(&tab);
        for other in self.all.borrow().iter() {
            other.forms.in_front(Rc::ptr_eq(other, &tab));
        }
        tab.wake();
        if another {
            extensions::activated(self, &tab);
        }
        self.find.set_search_mode(false);
        self.bar.reset(); // What was typed belonged to the tab that was in front.
        self.look_for_article(&tab);
        self.consider_translation(&tab);
        self.tab_changed(&tab);
        if tab.is_blank() {
            // Ready to type in, but the list stays shut until it is asked for.
            self.take_keyboard();
            self.bar.entry.grab_focus();
        } else {
            self.focus_page();
        }
        self.save_soon();
    }

    /// Brings the toolbar in line with a tab, if it is the one in front.
    pub fn tab_changed(self: &Rc<Self>, tab: &Tab) {
        self.save_soon();
        if self.tabs.selected_page().as_ref() != Some(tab.page()) {
            return;
        }
        self.tools.show(tab);
        crate::agent::show(self, tab);
        let (view, uri) = (tab.view(), tab.uri());
        self.back.set_sensitive(view.as_ref().is_some_and(|v| v.can_go_back()) || tab.reader().is_some());
        self.forward.set_sensitive(view.as_ref().is_some_and(|v| v.can_go_forward()));
        self.reload.set_sensitive(view.is_some());
        let progress = view.map_or(1.0, |v| v.progress());
        let loading = progress < 1.0 && !tab.failed();
        if self.loading.replace(loading) != loading {
            let (icon, tip) = if loading { ("process-stop-symbolic", "Stop") } else { ("view-refresh-symbolic", "Reload") };
            self.reload.set_icon_name(icon);
            self.reload.set_tooltip_text(Some(tip));
        }
        self.bar.entry.set_progress_fraction(if loading { progress } else { 0.0 });
        // A page that did load over HTTPS was verified, or is of a site the user continued to
        // although nobody vouches for its certificate: that one has a warning in place of the lock.
        let security = match uri.split(':').next() {
            _ if uri.is_empty() => Security::Blank,
            Some("https") if loading || tab.failed() || tab.view().is_none() => Security::Unknown,
            Some("https") if self.trusts_by_exception(&address::host(&uri)) => Security::Untrusted,
            Some("https") => Security::Secure,
            Some("http") => Security::Insecure,
            _ => Security::Local,
        };
        self.bar.show(&uri, security, !uri.is_empty() && self.store.is_bookmarked(&uri));
        if self.is_app() {
            return self.show_app_title(tab);
        }
        self.window.set_title(Some(&format!("{} - R3DBrowser{}", tab.page().title(), if self.private { " (Private)" } else { "" })));
    }

    fn reload(&self, without_cache: bool) {
        if let Some(tab) = self.current() {
            match tab.view() {
                Some(view) if !tab.failed() => view.reload(without_cache),
                _ if !tab.is_blank() => tab.load(&tab.uri()),
                _ => {}
            }
        }
    }

    /// Gives a page the whole screen, if it is the one in front. Without the bars' animation,
    /// each step of which would have the page laid out anew.
    pub fn enter_full_screen(self: &Rc<Self>, tab: &Rc<Tab>) -> bool {
        if !self.current().is_some_and(|front| Rc::ptr_eq(&front, tab)) {
            return false;
        }
        // An element of a page that fills the screen already can ask too.
        if self.full_screen.borrow().is_none() {
            self.full_screen.replace(Some(FullScreen { tab: Rc::downgrade(tab), window_did: self.window.is_fullscreen() }));
            self.bars.iter().for_each(|bar| bar.set_visible(false));
            self.sides_for_full_screen(Some(tab));
            self.window.fullscreen();
        }
        self.focus_page();
        true
    }

    /// The page left full screen by itself.
    pub fn left_full_screen(&self, tab: &Rc<Tab>) {
        if self.full_screen.borrow().as_ref().is_some_and(|full| full.tab.ptr_eq(&Rc::downgrade(tab))) {
            self.restore_bars();
        }
    }

    /// A key was pressed in the page in front that may be for the browser: for the list under a
    /// login field, or Esc to end full screen. Returns whether it was.
    pub fn page_key(self: &Rc<Self>, key: u16) -> bool {
        if self.current().is_some_and(|tab| self.list_key(&tab, key)) {
            return true;
        }
        if key == VK_ESCAPE && self.current().is_some_and(|tab| tab.escape_picker()) {
            return true;
        }
        let full = key == VK_ESCAPE && self.full_screen.borrow().is_some();
        if full {
            let this = self.clone();
            glib::idle_add_local_once(move || this.end_full_screen());
        }
        if key == VK_ESCAPE && !full {
            self.clear_selection(); // The page gets the key all the same.
        }
        full
    }

    /// Ends full screen for another reason, and tells the page.
    fn end_full_screen(&self) {
        if let Some(view) = self.restore_bars().and_then(|tab| tab.view()) {
            view.leave_full_screen();
        }
    }

    /// Undoes `enter_full_screen`. Returns the page's tab, if a page did fill the screen.
    fn restore_bars(&self) -> Option<Rc<Tab>> {
        let full = self.full_screen.take()?;
        self.bars.iter().for_each(|bar| bar.set_visible(true));
        if let Some(this) = self.rc() {
            this.sides_for_full_screen(None);
        }
        if !full.window_did {
            self.window.unfullscreen();
        }
        full.tab.upgrade()
    }

    /// Moves the keyboard from WebKit's window to this one, where the bars are needed again.
    pub fn take_keyboard(&self) {
        self.end_full_screen();
        if self.window.is_realized() {
            // SAFETY: the window exists.
            unsafe { SetFocus(self.hwnd()) };
        }
    }

    /// Gives the keyboard to the page, unless something here needs it: a field that is typed in, an
    /// open menu, or a window in front of this one.
    pub fn settle_keyboard(self: &Rc<Self>) {
        let this = self.clone();
        // Once what is going on has come to its end: a menu may lead to a new tab, a click to a field.
        glib::idle_add_local_once(move || {
            if !this.window.is_realized() {
                return; // It has closed meanwhile.
            }
            let typing = GtkWindowExt::focus(&this.window).is_some_and(|widget| widget.is::<gtk::Text>());
            let open = r3dbrowser_widgets::palette::current().is_some() || this.menu.is_active() || this.downloads_open() || this.open_tab_menu().is_some() || open_popover(this.extension_bar.upcast_ref()).is_some() || this.about_site.upgrade().is_some_and(|popover| popover.is_mapped());
            // SAFETY: plain Win32 calls.
            unsafe {
                if open {
                    // GTK keeps the mouse to itself for as long as a menu is open. A click on the
                    // page would be lost, and the menu would stay.
                    ReleaseCapture();
                } else if !typing && GetActiveWindow() == this.hwnd() {
                    this.focus_page();
                }
            }
        });
    }

    /// The page got the keyboard, from a click for example, so no field here is typed in any more,
    /// and a menu that is open is done with.
    pub fn page_has_keyboard(self: &Rc<Self>) {
        let this = self.clone();
        glib::idle_add_local_once(move || {
            this.follow_keyboard();
            // SAFETY: plain Win32 call.
            if this.current().and_then(|tab| tab.front_view()).is_some_and(|view| view.window() == unsafe { GetFocus() }) {
                this.menu.popdown();
                this.close_downloads();
                r3dbrowser_widgets::palette::close(0);
                for menu in this.open_tab_menu().into_iter().chain(open_popover(this.extension_bar.upcast_ref())) {
                    menu.popdown();
                }
                if let Some(popover) = this.about_site.upgrade() {
                    popover.popdown();
                }
                GtkWindowExt::set_focus(&this.window, None::<&gtk::Widget>);
            }
        });
    }

    fn focus_address(&self) {
        self.take_keyboard();
        self.bar.focus();
    }

    /// Loads what was typed or chosen in the tab in front.
    fn navigate(self: &Rc<Self>, text: &str) {
        let uri = address::to_uri(text, &self.settings.borrow().search);
        if let (Some(uri), Some(tab)) = (uri, self.current()) {
            self.bar.reset();
            tab.load(&uri);
            tab.guessed.replace(crate::errors::guessed(text, &uri));
            self.focus_page();
        }
    }

    /// Counts a page that has loaded as visited, or gives the visit the title that came later.
    pub fn visited(&self, uri: &str, title: &str, first: bool) {
        if self.private {
            return;
        }
        if first {
            if let Err(why) = self.store.visit(uri, title) {
                eprintln!("could not write history: {why:#}");
            }
            self.places.visited(uri, title);
        } else if !title.is_empty() {
            self.places.titled(&self.store, uri, title);
        }
    }

    fn toggle_bookmark(self: &Rc<Self>) {
        let Some(tab) = self.current().filter(|tab| !tab.is_blank()) else { return };
        // The star says that it worked; only a failure needs words.
        if let Err(why) = self.store.toggle_bookmark(&tab.uri(), &tab.page().title()) {
            self.notify(&format!("Could not save the bookmark: {why:#}"), None);
        }
        crate::sync::changed();
        self.tab_changed(&tab);
    }

    /// Adds tabs that other devices sent, behind the one in front, and says so. They load once
    /// they are looked at.
    pub fn add_sent_tabs(self: &Rc<Self>, tabs: &[(String, SentTab)], left: usize) {
        for (_, sent) in tabs {
            self.add_tab(&sent.url, None).page().set_title(&sent.name());
        }
        let Some((_, first)) = tabs.first() else { return };
        let text = if tabs.len() == 1 && left == 0 { format!("Tab from {}: {}", first.sender(), first.name()) } else { many_arrived(tabs.len(), left) };
        self.note_with(&text, "Show", Some(Noted::Tab(first.url.clone())));
        // And on the desktop, for whoever is not looking here: a few one by one, many together.
        let notice = |key: &str, title: &str, text: &str, url: &str| {
            let (this, url) = (Rc::downgrade(self), url.to_string());
            crate::desktop::notify(&self.data, &format!("sent {key}"), title, text, move || {
                if let Some(this) = this.upgrade() {
                    this.present();
                    if !r3dbrowser_widgets::urlbar::Host::switch_to(&this, &url) {
                        this.open(&url, true);
                    }
                }
            });
        };
        if tabs.len() <= EACH_ANNOUNCED && left == 0 {
            tabs.iter().for_each(|(id, sent)| notice(id, &format!("Tab from {}", sent.sender()), &sent.name(), &sent.url));
        } else {
            notice("all", "Tabs from your other devices", &text, &first.url);
        }
    }

    pub fn focus_page(&self) {
        if let Some(tab) = self.current().filter(|tab| !tab.failed())
            && let Some(view) = tab.front_view()
        {
            GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
            // SAFETY: the window lives as long as the view.
            unsafe { SetFocus(view.window()) };
        }
    }

    /// How many times the text in the find bar is in the page.
    pub fn show_find_count(&self, tab: &Rc<Tab>, count: u32) {
        if self.current().is_none_or(|current| !Rc::ptr_eq(&current, tab)) || self.find_entry.text().is_empty() {
            return;
        }
        self.find_count.set_text(&match count {
            0 => "No matches".to_string(),
            1 => "1 match".to_string(),
            n => format!("{n} matches"),
        });
        if count == 0 {
            self.find_entry.add_css_class("error");
        } else {
            self.find_entry.remove_css_class("error");
        }
    }

    fn show_find(&self) {
        self.take_keyboard();
        self.find.set_search_mode(true);
        self.find_entry.grab_focus();
    }

    fn find_next(&self, text: &str, backwards: bool) {
        if text.is_empty() {
            self.find_count.set_text("");
            self.find_entry.remove_css_class("error");
        }
        self.with_view(|view| if text.is_empty() { view.end_find() } else { view.find(text, backwards) });
    }

    /// A key press the page had no use for: the shortcuts work there too.
    pub fn key(self: &Rc<Self>, message: &MSG) {
        if !matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            return;
        }
        let menu = message.wParam == usize::from(VK_APPS) || (message.wParam == usize::from(VK_F10) && keys::held(message.lParam) == gdk::ModifierType::SHIFT_MASK);
        if menu {
            return self.page_menu_by_key();
        }
        let display = WidgetExt::display(&self.window);
        let with = |held| display.translate_key(message.wParam as u32, held, 0).map(|(key, ..)| key);
        let Some(key) = with(gdk::ModifierType::empty()) else { return };
        let (this, held) = (self.clone(), keys::held(message.lParam));
        let mut action = command(&self.settings.borrow(), key, held);
        // Ctrl+? is Ctrl+Shift+/ on most keyboards.
        if let Some(sign) = with(gdk::ModifierType::SHIFT_MASK).filter(|_| action.is_none() && held.contains(gdk::ModifierType::SHIFT_MASK)) {
            action = command(&self.settings.borrow(), sign, held - gdk::ModifierType::SHIFT_MASK).filter(|_| sign.to_lower() != key.to_lower());
        }
        let action = action.filter(|action| self.has_command(action.name));
        if let Some(action) = action {
            glib::idle_add_local_once(move || (action.run)(&this));
        } else if !held.is_empty() && !self.private && !self.extensions.registry.active.borrow().is_empty() {
            glib::idle_add_local_once(move || {
                toolbar::press::<Shared>(&this, &this, key, held);
            });
        }
    }

    /// The menu of the page by the keyboard: a right click on what is selected or has the focus.
    fn page_menu_by_key(&self) {
        let Some(view) = self.current().filter(|tab| !tab.failed()).and_then(|tab| tab.front_view()) else { return };
        // As shares of the page, whatever its zoom.
        let place = "let left = 0, top = 0, inside = window, focused = document.activeElement;
            for (let frame; (frame = focused?.contentWindow) && focused.contentDocument; focused = focused.contentDocument.activeElement, inside = frame) {
                const box = focused.getBoundingClientRect(); left += box.left; top += box.top;
            }
            const selected = inside.getSelection();
            const box = /^(INPUT|TEXTAREA|SELECT)$/.test(focused?.tagName) || !selected?.rangeCount || selected.isCollapsed
                ? (focused && focused !== inside.document.body ? focused.getBoundingClientRect() : { left: 8, top: 8, width: 0, height: 0 })
                : selected.getRangeAt(0).getClientRects()[0] ?? { left: 8, top: 8, width: 0, height: 0 };
            const share = (at, size) => Math.min(Math.max(at / size, 0.001), 0.999);
            return share(left + box.left + Math.min(8, box.width / 2), innerWidth) + ' ' + share(top + box.top + box.height / 2, innerHeight)";
        let window = view.window();
        view.call(place, &[], move |said| {
            let Some(said) = said else { return };
            let mut shares = said.split(' ').filter_map(|share| share.parse::<f64>().ok());
            let (Some(across), Some(down)) = (shares.next(), shares.next()) else { return };
            // SAFETY: the messages carry only numbers, and to a window that is gone they do nothing.
            unsafe {
                let mut size: RECT = std::mem::zeroed();
                GetClientRect(window, &mut size);
                let (x, y) = ((across * f64::from(size.right)) as LPARAM, (down * f64::from(size.bottom)) as LPARAM);
                PostMessageW(window, WM_RBUTTONDOWN, 2, y << 16 | x); // MK_RBUTTON
                PostMessageW(window, WM_RBUTTONUP, 0, y << 16 | x);
            }
        });
    }

    /// A line that an extension wants the user to see.
    pub fn note_for_extension(self: &Rc<Self>, text: &str, key: &str, token: &str) {
        // What the browser itself has to ask comes first.
        if self.note.is_revealed() && matches!(*self.noted.borrow(), Some(Noted::Crashes(_) | Noted::Update)) {
            return;
        }
        self.note_with(text, "Open", Some(Noted::Extension { key: key.into(), token: token.into() }));
    }

    /// Takes such a line away, if it is still there.
    pub fn withdraw_note(&self, gone: &str) {
        let shown = matches!(&*self.noted.borrow(), Some(Noted::Extension { key, .. }) if key == gone);
        if shown {
            self.noted.take();
            self.note.set_revealed(false);
        }
    }

    /// Says that tabs were closed, with a button that brings them back.
    pub fn notify_closed(self: &Rc<Self>, text: &str) {
        self.note_with(text, "Undo", Some(Noted::Undo));
    }

    pub fn notify(self: &Rc<Self>, text: &str, file: Option<&Path>) {
        self.note_with(text, if file.is_some() { "Show in Folder" } else { "Close" }, file.map(|file| Noted::File(file.into())));
    }

    /// A note about a file, with a button that opens it.
    pub fn note_to_open(self: &Rc<Self>, text: &str, file: &Path) {
        self.note_with(text, "Open", Some(Noted::Open(file.into())));
    }

    /// A note that stays until it is answered, or another one comes.
    fn note_with(self: &Rc<Self>, text: &str, button: &str, noted: Option<Noted>) {
        // A crash that was not asked about yet is asked about at the next look.
        if let Some(Noted::Crashes(_)) = self.noted.replace(noted) {
            self.crashes.set(false);
        }
        let stays = matches!(*self.noted.borrow(), Some(Noted::Crashes(_)));
        self.note.set_title(&glib::markup_escape_text(text));
        self.note.set_button_label(Some(button));
        self.note.set_revealed(true);
        if stays {
            self.notes.set(self.notes.get() + 1);
            return;
        }
        let number = self.notes.get() + 1;
        self.notes.set(number);
        let seconds = if matches!(*self.noted.borrow(), Some(Noted::Update)) { 30 } else { 10 };
        glib::timeout_add_local_once(
            std::time::Duration::from_secs(seconds),
            clone!(
                #[weak(rename_to = this)]
                self,
                move || {
                    if this.notes.get() == number {
                        this.note.set_revealed(false);
                    }
                }
            ),
        );
    }

    /// Looks for a new version shortly after the start and then once a day, for as long as the
    /// setting is on.
    pub fn keep_updated(self: &Rc<Self>) {
        let shared = Rc::downgrade(&self.shared);
        glib::spawn_future_local(async move {
            // Let the page that is open load first.
            glib::timeout_future_seconds(20).await;
            let mut last = None::<std::time::SystemTime>;
            loop {
                let Some(shared) = shared.upgrade() else { return };
                // The clock on the wall, not a timer: a laptop may sleep through most of a day.
                let due = last.is_none_or(|t| t.elapsed().map_or(true, |age| age.as_secs() >= 24 * 3600));
                if due
                    && shared.settings.borrow().auto_update
                    && let Some(this) = shared.front()
                {
                    last = Some(std::time::SystemTime::now());
                    this.check_for_updates(false);
                }
                drop(shared);
                glib::timeout_future_seconds(3600).await;
            }
        });
    }

    /// `asked` by the user, who then always gets an answer. Otherwise only a new version is
    /// worth a note: there is nothing to do about a check that failed.
    fn check_for_updates(self: &Rc<Self>, asked: bool) {
        let Some(updater) = update::Updater::new(&self.data) else {
            if asked {
                self.notify("This copy of R3DBrowser was not installed by its installer, and cannot update itself.", None);
            }
            return;
        };
        if asked {
            self.notify("Looking for updates…", None);
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let checked = gio::spawn_blocking(move || {
                    updater.tidy();
                    updater.check()
                });
                match checked.await {
                    // It is installed as the browser closes, also when this is not seen.
                    Ok(Ok(update::Outcome::Ready(new))) if asked || !matches!(*this.noted.borrow(), Some(Noted::Crashes(_))) => {
                        this.note_with(&format!("{} is ready.", update::name(new)), "Restart to Update", Some(Noted::Update));
                    }
                    Ok(Ok(update::Outcome::Ready(_))) => {}
                    Ok(Ok(update::Outcome::Failed(new))) => {
                        let text = format!("{} is out, but could not be installed here. Please install it from browser.r3dwolfie.com.", update::name(new));
                        this.notify(&text, None);
                    }
                    Ok(Ok(update::Outcome::Current)) if asked => this.notify("R3DBrowser is up to date.", None),
                    Ok(Err(why)) if asked => this.notify(&format!("Could not look for updates: {why:#}"), None),
                    Ok(Err(why)) => eprintln!("could not look for updates: {why:#}"),
                    _ => {}
                }
            }
        ));
    }

    /// Looks for crashes after each of these waits, in seconds, until there are some: the last
    /// start's, or a page's that just crashed. Asks whether to send what it finds, or sends it,
    /// once that was the answer.
    pub fn look_for_crashes(self: &Rc<Self>, waits: &'static [u64]) {
        if self.crashes.replace(true) {
            return;
        }
        let data = self.data.clone();
        let exe = std::env::current_exe().unwrap_or_default();
        let ours = [exe.parent().map(PathBuf::from).unwrap_or_default(), crate::webkit_dir()];
        glib::spawn_future_local(clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let mut found = None;
                for &wait in waits {
                    glib::timeout_future(std::time::Duration::from_secs(wait)).await;
                    let (data, ours) = (data.clone(), ours.clone());
                    found = gio::spawn_blocking(move || crash::found(&data, &ours)).await.ok().filter(|found| !found.reports.is_empty());
                    if found.is_some() {
                        break;
                    }
                }
                let Some(found) = found else { return this.crashes.set(false) };
                if this.settings.borrow().send_crash_reports {
                    this.send_crashes(found);
                } else {
                    let froze = found.reports.iter().all(|report| report.panic.starts_with("frozen in "));
                    let text = if froze { "R3DBrowser froze for a while. A report would help fix it." } else { "R3DBrowser crashed. A report would help fix it." };
                    this.note_with(text, "Send Report…", Some(Noted::Crashes(found)));
                }
            }
        ));
    }

    /// Asks once whether reports may go by themselves. Whoever says no, or nothing, is asked when
    /// there is one.
    pub fn ask_for_reports(self: &Rc<Self>) {
        if self.settings.borrow().asked_about_reports || self.settings.borrow().send_crash_reports {
            return;
        }
        glib::timeout_add_local_once(std::time::Duration::from_secs(2), clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                this.settings.borrow_mut().asked_about_reports = true;
                this.save_settings();
                dialogs::may_send_reports(&this.window, clone!(
                    #[weak]
                    this,
                    move || {
                        this.settings.borrow_mut().send_crash_reports = true;
                        this.save_settings();
                    }
                ));
            }
        ));
    }

    fn ask_about_crashes(self: &Rc<Self>, found: crash::Found) {
        let shown = found.reports.iter().map(|report| serde_json::to_string_pretty(report).unwrap_or_default()).collect::<Vec<_>>().join("\n\n");
        let found = RefCell::new(Some(found));
        dialogs::crash_report(
            &self.window,
            &shown,
            clone!(
                #[weak(rename_to = this)]
                self,
                move |answer| {
                    let Some(found) = found.take() else { return };
                    match answer {
                        // Closed without an answer: asked again at the next look.
                        None => this.crashes.set(false),
                        Some(dialogs::Send::Always) => {
                            this.settings.borrow_mut().send_crash_reports = true;
                            this.save_settings();
                            this.send_crashes(found);
                        }
                        Some(dialogs::Send::Once) => this.send_crashes(found),
                        Some(dialogs::Send::Not) => {
                            found.done();
                            this.crashes.set(false);
                        }
                    }
                }
            ),
        );
    }

    /// Sends the reports, and lets them go once they are there. What could not be sent waits for the next look.
    fn send_crashes(self: &Rc<Self>, found: crash::Found) {
        let asked = !self.settings.borrow().send_crash_reports;
        glib::spawn_future_local(clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let sent = gio::spawn_blocking(move || {
                    let failed = found.reports.iter().map(crash::send).find_map(Result::err);
                    match failed {
                        None => found.done(),
                        Some(why) => eprintln!("could not send the crash report: {why:#}"),
                    }
                })
                .await;
                this.crashes.set(false);
                if sent.is_ok() && !asked {
                    this.note_with("A crash report was sent.", "Stop Sending Them", Some(Noted::Sent));
                }
            }
        ));
    }

    /// What a tab without an address shows.
    pub fn blank_page(self: &Rc<Self>) -> gtk::Widget {
        r3dbrowser_widgets::newtab::page::<Shared>(self, self.private)
    }

    fn restore(self: &Rc<Self>, window: &KeptWindow) {
        self.restore_workspace(window.workspace);
        let mut tabs = vec![];
        for kept in &window.tabs {
            // It loads once it is looked at; until then the title is all there is to show.
            let tab = self.add_tab(&kept.uri, None);
            self.set_container(&tab, kept.container);
            tab.page().set_title(&kept.title);
            self.tabs.set_page_pinned(tab.page(), kept.pinned);
            tabs.push(tab);
        }
        if tabs.is_empty() {
            self.open("", true);
        }
        self.restore_more(window, &tabs);
    }

    /// The tabs of this window, for the next start: those of every workspace.
    pub fn to_keep(&self) -> KeptWindow {
        let tabs: Vec<_> = self.all_pages().into_iter().filter(|tab| !tab.is_blank() && tab.extension().is_none()).collect();
        let front = self.current().and_then(|now| tabs.iter().position(|tab| Rc::ptr_eq(tab, &now))).unwrap_or(0);
        let keep = |tab: &Rc<Tab>| Kept { uri: tab.uri(), title: tab.page().title().into(), pinned: tab.page().is_pinned(), container: tab.accounts.container.get(), ..self.kept_more(tab) };
        KeptWindow { tabs: tabs.iter().map(keep).collect(), front: front as i32, groups: self.kept_groups(&tabs), workspace: self.workspace() }
    }

    /// The saved logins. The file is opened, and made, when they are first asked for.
    pub fn vault(&self) -> anyhow::Result<&Vault> {
        if self.vault.get().is_none() {
            let _ = self.vault.set(Vault::open(&self.data.join("passwords.db"))?);
        }
        Ok(self.vault.get().expect("set just now"))
    }

    pub fn data(&self) -> &Path {
        &self.data
    }
}

impl history_view::Window for Browser {
    /// Nothing GTK draws can be seen on top of a page, so a dialog here has a window of its own.
    fn below(&self) -> Option<gtk::Widget> {
        None
    }

    fn open_behind(self: &Rc<Self>, url: &str) {
        self.open(url, false);
    }

    fn say(self: &Rc<Self>, text: &str) {
        self.notify(text, None);
    }
}

impl Host for Browser {
    fn store(&self) -> &Store {
        &self.store
    }

    fn places(&self) -> &Rc<Places> {
        &self.places
    }

    fn settings(&self) -> Borrowed<'_, Settings> {
        self.settings.borrow()
    }

    fn private(&self) -> bool {
        self.private
    }

    /// The tabs of every window of this kind.
    fn open_pages(&self) -> Vec<(String, String)> {
        let windows = self.windows.borrow();
        let tabs = windows.iter().filter(|window| window.private == self.private && !window.is_app()).flat_map(|window| window.all.borrow().clone());
        tabs.map(|tab| (tab.uri(), tab.page().title().into())).collect()
    }

    fn icon(&self, url: &str, size: i32) -> gtk::Widget {
        match self.icons.of(url) {
            Some(icon) => gtk::Image::builder().paintable(&icon).pixel_size(size).build().upcast(),
            None => icons::placeholder(url, size),
        }
    }

    fn navigate(self: &Rc<Self>, url: &str) {
        Browser::navigate(self, url);
    }

    fn open_tab(self: &Rc<Self>, url: &str) {
        self.open(url, true);
    }

    fn switch_to(self: &Rc<Self>, url: &str) -> bool {
        let wanted = history::key(url);
        let windows = self.windows.borrow().clone();
        let found = windows.iter().filter(|window| window.private == self.private && !window.is_app()).find_map(|window| {
            let tab = window.all.borrow().iter().find(|tab| !tab.is_blank() && history::key(&tab.uri()) == wanted).cloned();
            tab.map(|tab| (window.clone(), tab))
        });
        let Some((window, found)) = found else { return false };
        self.bar.reset();
        // The blank tab the user typed in has served its purpose.
        let blank = self.current().filter(|tab| tab.is_blank() && self.tabs.n_pages() > 1);
        window.show_tab(&found);
        if !Rc::ptr_eq(&window, self) {
            window.present();
        }
        if let Some(blank) = blank {
            self.close_page(blank.page());
        }
        true
    }

    fn focus_page(&self) {
        Browser::focus_page(self);
    }

    fn toggle_bookmark(self: &Rc<Self>) {
        Browser::toggle_bookmark(self);
    }

    fn in_use(self: &Rc<Self>) -> (r3dbrowser_core::permissions::InUse, Option<Box<dyn Fn()>>) {
        let Some(view) = self.current().and_then(|tab| tab.view()) else { return Default::default() };
        (view.in_use(), view.stops_capture().map(|stop| Box::new(stop) as Box<dyn Fn()>))
    }

    fn identity_rows(self: &Rc<Self>, uri: &str, security: Security, content: &gtk::Box, popover: &gtk::Popover) {
        let host = address::host(uri);
        if !host.is_empty() {
            let everywhere = self.settings.borrow().block_ads;
            let text = if everywhere { "Block ads on this site" } else { "Ad blocking is off in settings" };
            content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let blocks = self.site_switch(content, popover, text, everywhere && !self.ads_allowed(&host), |this, _| this.toggle_blocking());
            blocks.set_sensitive(everywhere);
        }
        if !self.private && r3dbrowser_core::logins::origin(uri).is_some() {
            let allowed = r3dbrowser_core::autoplay::policy(&self.settings.borrow(), uri, false) == Autoplay::Allow;
            let uri = uri.to_string();
            let dark_theme = adw::StyleManager::default().is_dark();
            let dark = r3dbrowser_core::dark::wanted(&self.settings.borrow(), &uri, dark_theme, false);
            let site = uri.clone();
            self.site_switch(content, popover, "Autoplay on this site", allowed, move |this, on| {
                r3dbrowser_core::autoplay::set_site(&mut this.settings.borrow_mut(), &site, on);
                this.save_settings();
                this.with_view(|view| view.reload(false));
            });
            if self.protects() {
                let (site, protected) = (uri.clone(), !fingerprint::exempt(&self.settings.borrow()).contains(&r3dbrowser_core::logins::origin(&uri).unwrap_or_default()));
                self.site_switch(content, popover, "Fingerprinting protection on this site", protected, move |this, on| {
                    fingerprint::set_site(&mut this.settings.borrow_mut(), &site, !on);
                    this.save_settings();
                    this.renew_scripts(); // A page keeps what it was given when it loaded.
                });
            }
            crate::calls::site_row(self, &uri, content, popover);
            self.site_switch(content, popover, "Dark pages on this site", dark, move |this, on| {
                r3dbrowser_core::dark::set_site(&mut this.settings.borrow_mut(), &uri, on, dark_theme);
                this.save_settings();
                this.apply_dark_pages();
            });
        }
        if security == Security::Untrusted && !self.private {
            let forget = gtk::Button::builder().label("Stop Trusting This Certificate").build();
            let site = host.clone();
            forget.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                popover,
                move |_| {
                    this.distrust_certificate(&site);
                    popover.popdown();
                    this.reload(false);
                }
            ));
            content.append(&forget);
        }
        self.about_site.set(Some(popover));
        popover.connect_closed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.settle_keyboard()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r3dbrowser_core::filters::LISTS;
    use r3dbrowser_widgets::urlbar::Item;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel, ReleaseDC, SelectObject};
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, GetKeyboardState, SetKeyboardState, VK_CONTROL, VK_ESCAPE, VK_F11};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetSystemMetrics, GetWindowRect, IsWindowVisible, PostMessageW, SendMessageW, SM_CXSCREEN, SM_CYSCREEN, SetCursorPos, WM_KEYUP,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PRINTCLIENT,
    };

    /// A site on this machine. The link and the buttons fill the page, so that a click hits them.
    fn serve() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let big = "style='position:fixed;inset:0;width:100%;height:100%;display:block;border:0;background:teal'";
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default().to_string();
                let (extra, body) = match path.as_str() {
                    "/" => ("", "<title>Shop</title>first needle".to_string()),
                    // It keeps the browser waiting, as many a real site does.
                    "/slow" => {
                        std::thread::sleep(Duration::from_secs(1));
                        ("", "<title>Slow</title><body style='background:teal'>".into())
                    }
                    "/two" => ("", "<title>Two</title>needle needle".into()),
                    // Copies a request that belongs to a frame which is gone.
                    "/gone" => ("", "<title>Copying</title><body><script>const frame = document.body.appendChild(document.createElement('iframe')), \
                        R = frame.contentWindow.Request, first = new R('/x', { method: 'POST', body: 'x' }); frame.remove(); \
                        setTimeout(() => { let how = 'copied'; try { new R(first) } catch (why) { how = 'refused' } document.title = `Alive, ${how}` }, 100)</script>".into()),
                    // It takes its time over every key.
                    "/busy" => ("", "<title>Busy</title><script>onkeydown = () => { const end = performance.now() + 500; while (performance.now() < end); }</script>".into()),
                    "/card" => {
                        let turn = "setTimeout(() => { card.style.willChange = 'transform'; setTimeout(() => document.title = 'Card', 300) }, 300)";
                        ("", format!("<body style='margin:0'><div id='card' style='height:100vh;background:teal'></div><script>{turn}</script>"))
                    }
                    "/link" => ("", format!("<title>Link</title><a {big} href='/opened' target='_blank'>open</a>")),
                    "/opened" => ("", format!("<title>Opened</title><button {big} onclick='window.close()'>close</button>")),
                    // It asks once, however often it is clicked.
                    "/ask" => ("", format!("<title>Ask</title><button {big} onclick='if (!this.name) {{ this.name = 1; document.title = confirm(\"Sure?\") }}'>ask</button>")),
                    // It saves once, however often it is clicked.
                    "/save" => ("", format!("<title>Save</title><a {big} href='/two' download='saved.html' onclick='if (this.name) return false; this.name = 1'>save</a>")),
                    "/popup" => ("", "<title>Popup</title><script>open('/opened')</script>".into()),
                    // A click has it fill the screen, the next one ends that. It says how large it is.
                    "/full" => ("", format!("<title>Full</title><button {big} onclick='document.fullscreenElement ? document.exitFullscreen() : this.requestFullscreen().catch(why => refused = why)'>full</button>\
                        <script>let refused = \"\"; setInterval(() => document.title = `${{document.fullscreenElement ? \"full\" : \"small\"}} ${{innerWidth}}x${{innerHeight}} ${{refused}}`, 100)</script>")),
                    "/file" => ("Content-Disposition: attachment; filename=\"report.txt\"\r\n", "the report".into()),
                    "/tall" => ("", "<title>Tall</title><div style='height:5000px'></div><script>let n = 0; onscroll = () => document.title = `moves ${++n}`</script>".into()),
                    _ => ("", "<title>Nothing</title>".into()),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + &body).as_bytes());
            }
        });
        site
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        until_within(20, what, done).await;
    }

    async fn until_within(seconds: u64, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(seconds), "timed out: {what}");
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        println!("ok: {what}"); // The last one printed tells where a crash happened.
    }

    fn title(browser: &Browser) -> String {
        browser.tabs.selected_page().map(|page| page.title().to_string()).unwrap_or_default()
    }

    /// Puts the mouse itself over the page in front, 200 pixels from its corner, and says where on the
    /// screen that is. WebKit asks Windows to tell when the mouse leaves: if it is elsewhere, that comes
    /// right after a move that is only posted, and a click or a turn of the wheel with it does nothing.
    fn point(window: HWND) -> POINT {
        let mut at = POINT { x: 200, y: 200 };
        unsafe {
            ClientToScreen(window, &mut at);
            SetCursorPos(at.x, at.y);
        }
        at
    }

    fn click(browser: &Browser) {
        let window = browser.current().unwrap().view().unwrap().window();
        point(window);
        let at = (200 << 16 | 200) as LParam;
        for (message, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
            unsafe { PostMessageW(window, message, buttons, at) };
        }
    }
    type LParam = windows_sys::Win32::Foundation::LPARAM;

    /// Clicks until it has an effect. On GitHub's computers, in about one run in eight, a click late
    /// in the test did nothing, before `point` put the mouse there. It is still said aloud if one does.
    async fn click_until(browser: &Browser, what: &str, done: impl Fn() -> bool) {
        let polls = Cell::new(0);
        until(what, || {
            if polls.get() % 40 == 0 {
                if polls.get() > 0 {
                    println!("the click on the page did nothing; clicking again");
                }
                click(browser);
            }
            polls.set(polls.get() + 1);
            done()
        })
        .await;
    }

    /// Whether the page in front can be seen: those with something to click are teal all over.
    fn is_teal(browser: &Browser) -> bool {
        const WITH_CONTENT_FROM_THE_GRAPHICS_CARD: u32 = 2;
        // GitHub's computers have no graphics card, and a picture of the window taken there does
        // not show the page, with a build of WebKit that shows it on a real one. The workflow sets
        // this, and the test then checks everything but what is on screen.
        if std::env::var_os("R3DBROWSER_TEST_NO_PICTURE").is_some() {
            return true;
        }
        let Some(view) = browser.current().and_then(|tab| tab.view()) else { return false };
        unsafe {
            let (mut window, mut page) = (RECT::default(), RECT::default());
            GetWindowRect(browser.hwnd(), &mut window);
            GetWindowRect(view.window(), &mut page);
            let screen = GetDC(std::ptr::null_mut());
            let picture = CreateCompatibleDC(screen);
            let pixels = CreateCompatibleBitmap(screen, window.right - window.left, window.bottom - window.top);
            let before = SelectObject(picture, pixels);
            PrintWindow(browser.hwnd(), picture, WITH_CONTENT_FROM_THE_GRAPHICS_CARD);
            let color = GetPixel(picture, page.left - window.left + 100, page.top - window.top + 100);
            SelectObject(picture, before);
            DeleteObject(pixels);
            DeleteDC(picture);
            ReleaseDC(std::ptr::null_mut(), screen);
            color == 0x808000 // Blue, green, red.
        }
    }

    const TEAL: u32 = 0xff008080;

    /// What the window of the page in front paints in its corner, whether or not there is a screen:
    /// alpha, red, green, blue.
    fn painted(browser: &Browser) -> u32 {
        let window = browser.current().unwrap().view().unwrap().window();
        crate::backdrop::corner(|picture| unsafe { SendMessageW(window, WM_PRINTCLIENT, picture.addr(), 0) })
    }

    /// Nothing can be seen through a page that is still to come, nor a white one before it.
    async fn comes_over_the_browsers_colour(browser: &Rc<Browser>, site: &str) {
        browser.bar.entry.set_text(&format!("{site}/slow"));
        browser.bar.entry.emit_activate();
        until("the page has its place", || {
            let mut size = RECT::default();
            unsafe { GetClientRect(browser.current().unwrap().view().unwrap().window(), &mut size) };
            size.right > 0
        })
        .await;
        let first = painted(browser);
        assert_eq!(first >> 24, 0xff, "a page that has not come yet is not transparent");
        let start = Instant::now();
        loop {
            let now = painted(browser);
            if now == TEAL {
                break;
            }
            assert_eq!(now, first, "it keeps the browser's own colour until it comes");
            assert!(start.elapsed() < Duration::from_secs(20), "timed out: the slow page is painted");
            glib::timeout_future(Duration::from_millis(5)).await;
        }
        until("the slow page is complete", || title(browser) == "Slow" && !browser.loading.get()).await;
    }

    /// Presses Ctrl and a key inside the page.
    async fn ctrl(browser: &Browser, key: u8) {
        ctrl_for(browser, key, 700).await;
    }

    /// The same, held for so many milliseconds.
    async fn ctrl_for(browser: &Browser, key: u8, held: u64) {
        let window = browser.current().unwrap().view().unwrap().window();
        let mut keys = [0u8; 256];
        unsafe {
            GetKeyboardState(keys.as_mut_ptr());
            keys[VK_CONTROL as usize] = 0x80;
            SetKeyboardState(keys.as_ptr());
            PostMessageW(window, WM_KEYDOWN, key.into(), 1);
            glib::timeout_future(Duration::from_millis(held)).await;
            PostMessageW(window, WM_KEYUP, key.into(), 1);
            keys[VK_CONTROL as usize] = 0;
            SetKeyboardState(keys.as_ptr());
        }
    }

    /// Opens a window for some seconds. usage: cargo test -- --ignored real_pages
    #[test]
    #[ignore]
    fn real_pages() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&PathBuf::from(std::env::var_os("R3DBROWSER_WEBKIT").expect("dot-source env.ps1 first"))).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().download_dir = data.path().join("got").to_string_lossy().into();
        // Without filter lists: this test is about pages, and stays off the internet.
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve();
        glib::MainContext::default().block_on(async {
            assert!(browser.current().unwrap().view().is_none(), "a blank tab needs no page process");
            assert!(browser.menu.popover().is_none(), "the menu is not built before it is opened");
            browser.menu.popup();
            until("the menu opens", || browser.menu.popover().is_some_and(|menu| menu.is_visible())).await;
            browser.menu.popdown();
            let go = async |path: &str, name: &str| {
                browser.bar.entry.set_text(&format!("{site}{path}"));
                browser.bar.entry.emit_activate();
                until(&format!("{path} loads"), || title(&browser) == name).await;
                until("it is complete", || !browser.loading.get()).await;
            };

            go("/", "Shop").await;
            go("/two", "Two").await;
            until("the address is shown", || browser.bar.entry.text().ends_with("/two")).await;
            assert!(browser.bar.entry.has_css_class("insecure"));
            until("there is a page to go back to", || browser.back.is_sensitive()).await;
            browser.with_view(|view| view.back());
            until("back", || title(&browser) == "Shop").await;

            // WebKit's window lies exactly over the place GTK left for it, also after a resize.
            let covers = || {
                let tab = browser.current().unwrap();
                let (mut shown, mut corner) = (RECT::default(), POINT::default());
                unsafe {
                    GetWindowRect(tab.view().unwrap().window(), &mut shown);
                    ClientToScreen(browser.hwnd(), &mut corner);
                }
                let bounds = tab.stack.compute_bounds(&browser.window).unwrap();
                let (left, top) = browser.window.surface_transform();
                let scale = browser.window.surface().unwrap().scale();
                let near = |pixels: i32, units: f64| (pixels as f64 - units * scale).abs() <= 1.0;
                near(shown.left - corner.x, bounds.x() as f64 + left)
                    && near(shown.top - corner.y, bounds.y() as f64 + top)
                    && near(shown.right - shown.left, bounds.width() as f64)
                    && near(shown.bottom - shown.top, bounds.height() as f64)
            };
            until("the page is in its place", covers).await;
            browser.show_find();
            browser.find_entry.set_text("needle");
            until("it makes room for the find bar", covers).await;
            browser.find.set_search_mode(false);

            // History, in the tables the Linux version has, and what the address bar makes of it.
            let visits = |text: &str| {
                let found = history::list(&browser.store.db, text, 0, 9).unwrap();
                found.into_iter().map(|visit| visit.title).collect::<Vec<_>>()
            };
            until("the visits are in history, with their titles", || visits("/two") == ["Two"] && visits("").len() == 2).await;
            let bar = &browser.bar;
            let type_text = |text: &str| {
                bar.entry.set_text(text);
                bar.entry.set_position(-1);
            };
            let offered = || {
                let pages = bar.items().into_iter().filter_map(|item| match item {
                    Item::Page(page) => Some(page.title),
                    _ => None,
                });
                pages.collect::<Vec<_>>()
            };
            browser.focus_address();
            until("the list opens with the sites used most", || bar.is_open() && offered() == ["Shop"]).await;
            type_text("tw");
            until("the address bar offers a page from history", || offered() == ["Two"]).await;
            glib::timeout_future(Duration::from_millis(500)).await;
            assert!(bar.is_open(), "the list stays open while typing");
            assert!(covers(), "and the page stays where it is");
            bar.press(gdk::Key::Down, gdk::ModifierType::empty());
            assert!(bar.entry.text().ends_with("/two"));
            bar.press(gdk::Key::Return, gdk::ModifierType::empty());
            until("choosing it loads the page", || title(&browser) == "Two").await;
            assert!(!bar.is_open());
            browser.focus_address();
            type_text("127");
            until("a site used before is completed", || *bar.entry.text() == format!("{}/", &site["http://".len()..])).await;
            bar.press(gdk::Key::Return, gdk::ModifierType::empty());
            until("Enter goes to it", || title(&browser) == "Shop").await;
            until("it is complete", || !browser.loading.get()).await;

            // Bookmarks: the star, Ctrl+D, the menu, and the file they are kept in.
            let star = || bar.entry.icon_name(gtk::EntryIconPosition::Secondary).unwrap_or_default();
            until("the star is empty", || star() == "non-starred-symbolic").await;
            ctrl(&browser, b'D').await;
            until("Ctrl+D bookmarks the page", || star() == "starred-symbolic").await;
            go("/two", "Two").await;
            until("another page has no star", || star() == "non-starred-symbolic").await;
            browser.menu.popup();
            until("the menu opens", || browser.menu.popover().is_some_and(|menu| menu.is_visible())).await;
            let entries = r3dbrowser_widgets::menu::entries(&browser.menu);
            for (entry, keys) in [("New Tab", "Ctrl+T"), ("Bookmark This Page", "Ctrl+D"), ("Show All History", "Ctrl+H"), ("More Tools", ""), ("Task Manager", "Shift+Escape"), ("Shop", "")] {
                assert!(entries.contains(&(entry.into(), keys.into())), "{entry} {keys} is not in {entries:?}");
            }
            r3dbrowser_widgets::menu::click(&browser.menu, &format!("{site}/"));
            until("the menu opens the bookmark", || title(&browser) == "Shop" && star() == "starred-symbolic").await;
            browser.close_page(browser.current().unwrap().page()); // It opened in a tab of its own.
            until("the tab before is in front", || title(&browser) == "Two" && browser.tabs.n_pages() == 1).await;
            until("it is complete", || !browser.loading.get()).await;
            let kept = Store::open(&data.path().join("browser.db")).unwrap().bookmarks("").unwrap();
            assert_eq!(kept.iter().map(|mark| (mark.url.as_str(), mark.title.as_str())).collect::<Vec<_>>(), [(format!("{site}/").as_str(), "Shop")]);

            // A link to a new tab, which then closes itself.
            go("/link", "Link").await;
            until("the page can be seen", || is_teal(&browser)).await;
            click(&browser);
            until("the link opens a tab", || browser.tabs.n_pages() == 2 && title(&browser) == "Opened").await;
            until("it is complete", || !browser.loading.get()).await;
            glib::timeout_future(Duration::from_millis(500)).await;
            click(&browser);
            until("the page closes its tab", || browser.tabs.n_pages() == 1).await;

            // Shortcuts work while the page has the keyboard.
            ctrl(&browser, b'T').await;
            until("Ctrl+T opens a tab", || browser.tabs.n_pages() == 2).await;
            comes_over_the_browsers_colour(&browser, &site).await;
            let first = browser.all.borrow()[0].clone();
            assert_eq!(unsafe { IsWindowVisible(first.view().unwrap().window()) }, 0, "a tab behind is hidden");
            assert_eq!(first.page().title(), "Link");
            ctrl(&browser, b'W').await;
            until("Ctrl+W closes it", || browser.tabs.n_pages() == 1).await;
            assert_eq!(painted(&browser) >> 24, 0xff, "nor is the tab behind it before it is drawn again");
            until("the tab behind it can be seen again", || is_teal(&browser)).await;
            browser.window.minimize();
            glib::timeout_future(Duration::from_secs(1)).await;
            browser.window.unminimize();
            browser.window.present();
            until("so can a window that was minimized", || is_teal(&browser)).await;
            // The menu takes the keyboard, and the page has it again once the menu is closed.
            let on_page = || unsafe { GetFocus() } == browser.current().unwrap().view().unwrap().window();
            browser.focus_page();
            until("the page has the keyboard", on_page).await;
            browser.menu.popup();
            until("the menu is open", || browser.menu.is_active()).await;
            glib::timeout_future(Duration::from_millis(300)).await;
            browser.menu.popdown();
            until("the page has the keyboard again", on_page).await;
            // So does coming back from another program, or making the window larger.
            let typing = || GtkWindowExt::focus(&browser.window).is_some_and(|widget| widget.is::<gtk::Text>());
            glib::timeout_future(Duration::from_millis(500)).await; // The menu is gone for good.
            browser.take_keyboard(); // As a mouse button does that goes down on the toolbar.
            glib::timeout_future(Duration::from_millis(300)).await;
            assert!(!on_page(), "it stays here until the button is up, or a menu would open without it");
            browser.window.maximize();
            until("the page of a larger window has the keyboard", on_page).await;
            browser.window.unmaximize();
            browser.window.minimize();
            glib::timeout_future(Duration::from_secs(1)).await;
            assert!(!on_page());
            browser.window.unminimize();
            browser.window.present();
            until("the page has the keyboard when the window is back", on_page).await;
            // The address bar keeps it while it is typed in, until the page is clicked.
            browser.focus_address();
            browser.settle_keyboard();
            glib::timeout_future(Duration::from_millis(300)).await;
            assert!(typing() && !on_page(), "the address bar keeps the keyboard");
            unsafe { SetFocus(browser.current().unwrap().view().unwrap().window()) }; // As WebKit does on a click.
            until("the address bar is not typed in any more", || !typing()).await;
            assert!(on_page());
            // This crashed the page: WebKit did not look whether there still is a frame.
            go("/gone", "Alive, refused").await;
            go("/busy", "Busy").await;
            // A click on the page closes the menu.
            browser.take_keyboard();
            browser.menu.popup();
            until("the menu is open, and a click can reach the page", || browser.menu.is_active() && unsafe { GetCapture() }.is_null()).await;
            glib::timeout_future(Duration::from_millis(300)).await;
            assert!(browser.menu.is_active() && !on_page(), "and it stays open");
            click(&browser);
            until("a click on the page closes the menu", || !browser.menu.is_active()).await;
            until("and the page has the keyboard", on_page).await;
            // A page that is busy hands a key back long after Ctrl was let go.
            ctrl_for(&browser, b'T', 60).await;
            until("a short Ctrl+T on a busy page opens a tab", || browser.tabs.n_pages() == 2).await;
            browser.close_page(browser.current().unwrap().page());
            until("one tab again", || browser.tabs.n_pages() == 1).await;
            // The graphics card takes this page over after WebKit has painted it once.
            go("/card", "Card").await;
            until("a page the graphics card draws can be seen", || is_teal(&browser)).await;
            browser.window.minimize();
            glib::timeout_future(Duration::from_secs(1)).await;
            browser.window.unminimize();
            browser.window.present();
            until("one does not see through it once it was minimized", || painted(&browser) >> 24 == 0xff).await;
            until("and it is drawn again", || is_teal(&browser)).await;

            // One notch of the wheel moves the page in several small steps, not in one jump.
            go("/tall", "Tall").await;
            let window = browser.current().unwrap().view().unwrap().window();
            let at = point(window);
            unsafe { PostMessageW(window, WM_MOUSEWHEEL, (-120i16 as u16 as usize) << 16, (at.y as LParam) << 16 | (at.x as LParam & 0xffff)) };
            glib::timeout_future(Duration::from_secs(1)).await;
            let moves: u32 = title(&browser).trim_start_matches("moves ").parse().unwrap_or(0);
            assert!(moves >= 4, "the wheel glides, but it moved {moves} times");

            go("/popup", "Popup").await;
            glib::timeout_future(Duration::from_millis(500)).await;
            assert_eq!(browser.tabs.n_pages(), 1, "a page opens no windows by itself");

            go("/ask", "Ask").await;
            let dialog = || gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<adw::Window>().ok()).find(|w| w.is_visible());
            click_until(&browser, "the question is shown", || dialog().is_some()).await;
            dialog().unwrap().default_widget().and_downcast::<gtk::Button>().unwrap().emit_clicked();
            until("the page gets the answer", || title(&browser) == "true").await;

            browser.bar.entry.set_text(&format!("{site}/file"));
            browser.bar.entry.emit_activate();
            until("the download is announced", || browser.note.is_revealed()).await;
            assert_eq!(browser.note.title(), "Downloaded report.txt");
            let listed: Vec<_> = browser.downloads.items(&browser).iter().map(|item| item.status()).collect();
            assert_eq!(listed, ["10 bytes — 127.0.0.1"]);
            let tabs = browser.tabs.n_pages();
            browser.open(&format!("{site}/file"), true);
            until("a tab opened for a download goes again", || browser.downloads.items(&browser).len() == 2 && browser.tabs.n_pages() == tabs).await;
            assert_eq!(std::fs::read_to_string(data.path().join("got/report.txt")).unwrap(), "the report");
            browser.note.set_revealed(false);
            go("/save", "Save").await;
            click_until(&browser, "a link can ask for a download", || browser.note.is_revealed()).await;
            assert_eq!(browser.note.title(), "Downloaded saved.html");
            assert_eq!(title(&browser), "Save", "the page stays");

            browser.bar.entry.set_text("http://127.0.0.1:1/");
            browser.bar.entry.emit_activate();
            until("a page that cannot load says so", || browser.current().unwrap().failed()).await;
            assert_eq!(browser.current().unwrap().uri(), "http://127.0.0.1:1/");
            glib::timeout_future(Duration::from_millis(300)).await;
            assert!(visits("127.0.0.1:1/").is_empty(), "a page that did not load was not visited");
            assert!(visits("/file").is_empty(), "nor was a download");
            go("/", "Shop").await;

            browser.save_tabs();
            let saved = browser.saved_tabs();
            assert_eq!(saved.iter().map(|window| (window.tabs.len(), window.tabs[0].uri.clone(), window.tabs[0].title.as_str(), window.front)).collect::<Vec<_>>(), [(1, format!("{site}/"), "Shop", 0)]);
            browser.restore(&saved[0]);
            let restored = browser.all.borrow().last().unwrap().clone();
            assert_eq!(restored.page().title(), "Shop");
            assert!(restored.view().is_none(), "a restored tab waits until it is looked at");
        });
        println!("real_pages passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// A page fills the screen and gives it back, in every way there is to end it. Needs our own
    /// build of WebKit, with `0005-full-screen-on-windows.patch`, and covers the screen for some
    /// seconds. usage: cargo test -- --ignored page_fills_the_screen
    #[test]
    #[ignore]
    fn page_fills_the_screen() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&PathBuf::from(std::env::var_os("R3DBROWSER_WEBKIT").expect("dot-source env.ps1 first"))).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        // Without filter lists: this test is about pages, and stays off the internet.
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.settings.borrow_mut().maximized = false;
        browser.present();
        let site = serve();
        glib::MainContext::default().block_on(async {
            let page = format!("{site}/full");
            browser.open_or_fill(&page);
            until("the page loads", || title(&browser).starts_with("small ")).await;
            let tab = browser.current().unwrap();
            let says = |what: &str| tab.page().title().starts_with(what);
            let bars = || browser.bars.iter().any(|bar| bar.is_mapped());
            let screen = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            // WebKit's window, in real pixels, and the size the page itself sees.
            let fills = || {
                let mut shown = RECT::default();
                unsafe { GetWindowRect(tab.view().unwrap().window(), &mut shown) };
                (shown.left, shown.top, shown.right, shown.bottom) == (0, 0, screen.0, screen.1)
            };
            let restored = || bars() && !browser.window.is_fullscreen() && browser.full_screen.borrow().is_none();
            let small = || !fills() && restored();
            let press = |key: u16| unsafe { PostMessageW(tab.view().unwrap().window(), WM_KEYDOWN, key.into(), 1) };
            assert!(small());
            let before = title(&browser);
            let enter = async || {
                click_until(&browser, "the page fills the screen", || says("full ")).await;
                until("its window covers the screen, without bars", || fills() && !bars() && browser.window.is_fullscreen()).await;
                until("the page has the new size", || title(&browser).split(' ').nth(1) != before.split(' ').nth(1)).await;
            };

            enter().await;
            press(VK_ESCAPE);
            until("Esc ends it", || says("small ") && small()).await;
            until("the page has its old size again", || title(&browser) == before).await;

            enter().await;
            click_until(&browser, "the page ends it", || says("small ") && small()).await;

            enter().await;
            press(VK_F11);
            until("F11 ends it, and the page knows", || says("small ") && small()).await;

            enter().await;
            browser.open(&format!("{site}/two"), true);
            // Its size is only sure once it is in front again.
            until("another tab in front ends it", restored).await;
            until("the page behind it knows", || says("small ")).await;
            println!("the page behind it still has the size of the screen: {}", fills());
            browser.tabs.set_selected_page(tab.page());
            until("the page is in front again, in its place", || browser.current().is_some_and(|front| Rc::ptr_eq(&front, &tab)) && small()).await;

            enter().await;
            browser.focus_address();
            until("going to the address bar ends it", || says("small ") && small()).await;
            browser.focus_page();

            // In a window that fills the screen already, only the bars go and come back.
            browser.window.fullscreen();
            until("the window fills the screen by itself", || browser.window.is_fullscreen() && bars()).await;
            click_until(&browser, "the page fills it too", || says("full ") && fills() && !bars()).await;
            press(VK_ESCAPE);
            until("Esc leaves the window as it was", || says("small ") && bars() && browser.window.is_fullscreen()).await;
            browser.window.unfullscreen();
            until("and the window can leave it", small).await;

            enter().await;
            tab.view().unwrap().load(&format!("{site}/two"));
            until("going to another page ends it", || says("Two") && small()).await;

            tab.load(&page);
            until("the page loads again", || says("small ")).await;
            enter().await;
            browser.close_page(tab.page());
            until("closing the tab ends it", || {
                title(&browser) == "Two" && restored()
            })
            .await;
        });
        println!("page_fills_the_screen passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// A site on this machine whose pages ask for two scripts: one that EasyList knows as an ad by
    /// its name ("/adserver."), and one of the site's own. And the paths that were asked for.
    fn serve_ads() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..length]).split(' ').nth(1).unwrap_or_default().to_string();
                let (kind, body) = match path.as_str() {
                    "/adserver.js" => ("text/javascript", "window.ad = true"),
                    "/own.js" => ("text/javascript", "window.own = true"),
                    _ => ("text/html", "<title>Loading</title><script src='/adserver.js'></script><script src='/own.js'></script>\
                        <script>document.title = location.pathname + (window.own ? '' : ' broken') + (window.ad ? ' with the ad' : ' without the ad')</script>"),
                };
                seen.lock().unwrap().push(path);
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + body).as_bytes());
            }
        });
        (site, asked)
    }

    /// What Windows says the processes of WebKit and of this test weigh.
    fn print_memory(when: &str) {
        let listed = std::process::Command::new("tasklist").output().map(|list| String::from_utf8_lossy(&list.stdout).into_owned());
        println!("memory {when}:");
        for line in listed.unwrap_or_default().lines().filter(|line| line.starts_with("WebKit") || line.to_lowercase().starts_with("r3dbrowser")) {
            println!("  {line}");
        }
    }

    /// The real lists, downloaded and compiled, keep an ad from being asked for, and the switch in
    /// the menu lets it through again. Needs the internet, and opens a window for a minute or two.
    /// usage: cargo test -- --ignored ads_are_blocked
    #[test]
    #[ignore]
    fn ads_are_blocked() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&PathBuf::from(std::env::var_os("R3DBROWSER_WEBKIT").expect("dot-source env.ps1 first"))).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.present();
        let (site, asked) = serve_ads();
        let count = |script: &str| asked.lock().unwrap().iter().filter(|path| *path == script).count();
        glib::MainContext::default().block_on(async {
            let go = async |path: &str, ad: &str| {
                browser.bar.entry.set_text(&format!("{site}{path}"));
                browser.bar.entry.emit_activate();
                until(&format!("{path} loads {ad}"), || title(&browser) == format!("{path} {ad}")).await;
                until("it is complete", || !browser.loading.get()).await;
            };
            let switch = || gio::prelude::ActionGroupExt::activate_action(&browser.window, "block-ads", None);

            // Whether a page would load at once, and not when the main loop next turns: at the
            // start that is after the window has been drawn.
            let at_once = |blocker: &Blocker| {
                let ran = Rc::new(Cell::new(false));
                blocker.once_read(clone!(
                    #[strong]
                    ran,
                    move || ran.set(true)
                ));
                ran.get()
            };

            // A new profile has no lists yet, and its first page does not wait for them.
            browser.engine();
            let blocker = browser.blocker.get().expect("this build of WebKit has content rule lists switched off").clone();
            assert!(at_once(&blocker), "with no lists to find, the first page waits for nothing");
            let start = Instant::now();
            go("/first", "with the ad").await;
            println!("the first page of a new profile is there after {:?}", start.elapsed());
            assert_eq!(count("/adserver.js"), 1);
            print_memory("before there are lists");
            until_within(300, "the lists are downloaded and compiled", || blocker.lists() > 0).await;
            println!("the lists of a new profile are at work after {:?}", start.elapsed());
            for file in std::fs::read_dir(data.path().join("filters")).unwrap().flatten() {
                println!("  {} bytes in {}", file.metadata().unwrap().len(), file.file_name().to_string_lossy());
            }

            go("/second", "without the ad").await;
            assert_eq!((count("/adserver.js"), count("/own.js")), (1, 2), "the ad is not asked for, the site's own script is");
            print_memory("with the lists at work");

            switch();
            assert!(!browser.settings.borrow().block_ads);
            assert!(!Settings::load(&data.path().join("settings.json")).block_ads, "the switch is kept");
            go("/third", "with the ad").await;
            assert_eq!(count("/adserver.js"), 2, "switched off, the ad is asked for");
            switch();
            assert!(Settings::load(&data.path().join("settings.json")).block_ads);
            go("/fourth", "without the ad").await;
            assert_eq!(count("/adserver.js"), 2, "and switched on again it is not, without a restart");

            // The next start finds the compiled lists and compiles nothing.
            let stamp = || std::fs::metadata(data.path().join("filters/updated")).unwrap().modified().unwrap();
            let compiled = stamp();
            let start = Instant::now();
            let lists = Lists::of(&browser.settings.borrow());
            let again = Blocker::start(browser.engine(), data.path().join("filters"), true, lists, |why| panic!("{why}")).unwrap();
            assert!(!at_once(&again), "a page waits for the lists there are");
            while again.lists() < blocker.lists() {
                assert!(start.elapsed() < Duration::from_secs(20), "timed out: the compiled lists are found again");
                glib::timeout_future(Duration::from_millis(2)).await;
            }
            println!("a start with compiled lists has them at work after {:?}", start.elapsed());
            glib::timeout_future(Duration::from_secs(2)).await;
            assert_eq!(stamp(), compiled, "nothing was compiled again");
            go("/fifth", "without the ad").await;
            assert_eq!(count("/adserver.js"), 2);

            // Switched off, no page waits for lists it will not use. Last: this takes the lists out of the pages.
            let lists = Lists::of(&browser.settings.borrow());
            let off = Blocker::start(browser.engine(), data.path().join("filters"), false, lists, |why| panic!("{why}")).unwrap();
            assert!(at_once(&off), "switched off, a page waits for nothing");
        });

        // A real next start: another process, with a profile that has these lists and nothing else.
        let next = tempfile::tempdir().unwrap();
        std::fs::create_dir(next.path().join("filters")).unwrap();
        for file in std::fs::read_dir(data.path().join("filters")).unwrap().flatten() {
            std::fs::copy(file.path(), next.path().join("filters").join(file.file_name())).unwrap();
        }
        let started = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture", "browser::tests::a_start_with_compiled_lists_filters_its_first_page"])
            .env(PROFILE, next.path())
            .status()
            .unwrap();
        assert!(started.success(), "the start with compiled lists failed");
        println!("ads_are_blocked passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// A page with a video two seconds long, 320 by 180, VP9 and Opus in WebM: its left half is
    /// red, its right half blue. The page plays it, draws it into a canvas halfway through, and
    /// says in its title what happens. Made once with ffmpeg; `video_plays` says how.
    fn serve_video() -> String {
        const PAGE: &str = "<title>Loading</title><body style='margin:0;background:teal'>\
            <video id='v' muted playsinline width='320' height='180' src='/video.webm'></video><canvas id='c' width='320' height='180'></canvas>\
            <script>\
            const v = document.getElementById('v'), c = document.getElementById('c').getContext('2d');\
            let picture = 'none', most = 0;\
            const at = (x, y) => Array.from(c.getImageData(x, y, 1, 1).data).join(',');\
            const can = type => { try { return typeof MediaSource === 'function' && MediaSource.isTypeSupported(type) ? 'yes' : 'no' } catch (e) { return 'threw' } };\
            const say = what => document.title = `${what} time=${most.toFixed(2)} of=${v.duration} size=${v.videoWidth}x${v.videoHeight} picture=${picture} \
            source=${typeof MediaSource},${can('video/webm; codecs=\"vp9\"')},${can('audio/webm; codecs=\"opus\"')},${can('video/mp4; codecs=\"av01.0.05M.08\"')},${can('video/mp4; codecs=\"avc1.42E01E\"')} \
            plain=${v.canPlayType('video/webm; codecs=\"vp9, opus\"')},${v.canPlayType('video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"')}`;\
            v.ontimeupdate = () => {\
                most = Math.max(most, v.currentTime);\
                if (picture === 'none' && v.currentTime > 0.5) { c.drawImage(v, 0, 0, 320, 180); picture = at(40, 90) + '/' + at(280, 90) }\
                if (!v.ended) say('playing');\
            };\
            v.onloadedmetadata = () => say('known');\
            v.onended = () => say('ended');\
            v.onerror = () => say(`failed ${v.error && v.error.code} ${v.error && v.error.message}`);\
            v.play().catch(why => say(`refused ${why}`));\
            </script>";
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..length]).split(' ').nth(1).unwrap_or_default().to_string();
                let (kind, body): (&str, &[u8]) = match path.as_str() {
                    "/video.webm" => ("video/webm", &include_bytes!("../video-test-vp9-opus.webm")[..]),
                    "/plain" => ("text/html", &b"<title>Plain</title>no video here"[..]),
                    "/media.webm" => ("video/webm", &include_bytes!("../video-test-media-source.webm")[..]),
                    "/source" => ("text/html", SOURCE_PAGE.as_bytes()),
                    _ => ("text/html", PAGE.as_bytes()),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
            }
        });
        site
    }

    /// A page that plays four seconds of video through Media Source, as video sites do: it cuts
    /// the file where its clusters begin, appends what is before the first one and then each
    /// cluster by itself, plays, is busy for 1.5 seconds and counts the frames that costs, jumps to
    /// 2.5 seconds, plays to the end, and says in its title what happens. The file is like the one
    /// of `serve_video`, with a cluster for each second: `media_source_plays` says how it was made.
    const SOURCE_PAGE: &str = r#"<title>Loading</title><body style='margin:0;background:teal'>
        <video id='v' muted playsinline width='320' height='180'></video><canvas id='c' width='320' height='180'></canvas>
        <script>
        const v = document.getElementById('v'), c = document.getElementById('c').getContext('2d');
        let appended = 0, parts = 0, most = 0, picture = 'none', landed = 'none', after = 'none', lost = 'none', busy = false, jumped = false;
        const draw = () => { c.clearRect(0, 0, 320, 180); c.drawImage(v, 0, 0, 320, 180); return [[40, 90], [280, 90]].map(at => Array.from(c.getImageData(at[0], at[1], 1, 1).data).join(',')).join('/') };
        const asked = ['video/webm; codecs="vp09.00.51.08.01.01.01.01.00"', 'audio/webm; codecs="opus"', 'video/mp4; codecs="av01.0.08M.08"', 'audio/mp4; codecs="mp4a.40.2"', 'video/mp4; codecs="avc1.640028"'];
        const can = () => { try { return asked.map(type => MediaSource.isTypeSupported(type) ? 'yes' : 'no').join(',') } catch (why) { return 'threw' } };
        const buffered = () => v.buffered.length ? v.buffered.end(v.buffered.length - 1).toFixed(2) : 'nothing';
        const say = what => document.title = `${what} time=${most.toFixed(2)} of=${v.duration} size=${v.videoWidth}x${v.videoHeight} appended=${appended}/${parts} buffered=${buffered()} picture=${picture} landed=${landed} after=${after} lost=${lost} can=${can()}`;
        const dropped = () => v.getVideoPlaybackQuality().droppedVideoFrames;
        v.ontimeupdate = () => {
            if (!busy && v.currentTime > 0) {
                busy = true;
                const before = dropped(), end = performance.now() + 1500;
                while (performance.now() < end);
                setTimeout(() => lost = dropped() - before, 200);
            }
            most = Math.max(most, v.currentTime);
            if (picture === 'none' && v.currentTime > 0.5) picture = draw();
            if (!jumped && lost !== 'none' && v.currentTime >= 1) { jumped = true; v.currentTime = 2.5 }
            if (landed !== 'none' && after === 'none' && v.currentTime > 3) after = draw();
            if (!v.ended) say('playing');
        };
        v.onseeked = () => { landed = v.currentTime.toFixed(2); say('playing') };
        v.onended = () => say('ended');
        v.onerror = () => say(`failed ${v.error && v.error.code} ${v.error && v.error.message}`);
        (async () => {
            const data = new Uint8Array(await (await fetch('/media.webm')).arrayBuffer());
            const cuts = [];
            for (let at = 0; at + 4 <= data.length; at++) if (data[at] === 0x1F && data[at + 1] === 0x43 && data[at + 2] === 0xB6 && data[at + 3] === 0x75) cuts.push(at);
            const pieces = [data.subarray(0, cuts[0]), ...cuts.map((at, index) => data.subarray(at, index + 1 < cuts.length ? cuts[index + 1] : data.length))];
            parts = pieces.length;
            const source = new MediaSource();
            v.src = URL.createObjectURL(source);
            await new Promise(opened => source.addEventListener('sourceopen', opened, { once: true }));
            const buffer = source.addSourceBuffer('video/webm; codecs="vp9, opus"');
            for (const piece of pieces) {
                await new Promise((done, failed) => {
                    buffer.addEventListener('updateend', done, { once: true });
                    buffer.addEventListener('error', () => failed('an append was refused'), { once: true });
                    buffer.appendBuffer(piece);
                });
                appended++;
                say('appending');
            }
            source.endOfStream();
            await v.play();
        })().catch(why => say(`failed ${why}`));
        </script>"#;

    /// Asks Windows what the browser's and WebKit's processes weigh, and which of GLib's and
    /// GStreamer's libraries and plugins each has loaded, without waiting for the answer: the
    /// private working set is what a process alone costs, and takes a second to ask for.
    fn weigh() -> std::process::Child {
        let ask = "Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter 'Name like ''WebKit%'' or Name like ''R3DBrowser%''' | ForEach-Object { $one = $_; \
            $media = @((Get-Process -Id $one.IDProcess -ErrorAction SilentlyContinue).Modules.ModuleName | Where-Object { $_ -match '^(glib|gobject|gio|gmodule|gst|intl|pcre2|ffi|orc|opus|dav1d)' } | Sort-Object) -join ','; \
            '  {0} {1}: private working set {2:N0} K, working set {3:N0} K, committed {4:N0} K, media libraries [{5}]' -f $one.Name, $one.IDProcess, ($one.WorkingSetPrivate / 1KB), ($one.WorkingSet / 1KB), ($one.PrivateBytes / 1KB), $media }";
        std::process::Command::new("powershell").args(["-NoProfile", "-Command", ask]).stdout(std::process::Stdio::piped()).spawn().unwrap()
    }

    fn print_weight(when: &str, asked: std::process::Child) -> String {
        let answer = asked.wait_with_output().map(|answer| String::from_utf8_lossy(&answer.stdout).into_owned()).unwrap_or_default();
        println!("memory {when}:\n{}", answer.trim_end());
        answer
    }

    /// A plain `<video>` plays to its end, and its picture is really there. Needs our own build of
    /// WebKit with GStreamer, and GStreamer where `env.ps1` says; opens a window for some seconds.
    /// usage: cargo test -- --ignored video_plays
    /// The video: ffmpeg -f lavfi -i color=c=0xE04020:s=160x180:r=25:d=2 -f lavfi -i color=c=0x2040E0:s=160x180:r=25:d=2
    /// -f lavfi -i sine=frequency=440:sample_rate=48000:duration=2 -filter_complex "[0:v][1:v]hstack=inputs=2,format=yuv420p[v]"
    /// -map "[v]" -map 2:a -c:v libvpx-vp9 -b:v 0 -crf 40 -g 25 -c:a libopus -b:a 24k -ac 2 -shortest video-test-vp9-opus.webm
    #[test]
    #[ignore]
    fn video_plays() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let data = tempfile::tempdir().unwrap();
        crate::find_gstreamer(data.path());
        crate::webkit::load(&PathBuf::from(std::env::var_os("R3DBROWSER_WEBKIT").expect("dot-source env.ps1 first"))).unwrap();
        adw::init().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        // Without filter lists: this test is about video, and stays off the internet.
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve_video();
        let begun = Instant::now();
        glib::MainContext::default().block_on(async {
            // First a page without a video: what GStreamer costs while nothing plays.
            browser.bar.entry.set_text(&format!("{site}/plain"));
            browser.bar.entry.emit_activate();
            until("a page without a video loads", || title(&browser) == "Plain").await;
            println!("the first page is there {:?} after the window was asked for", begun.elapsed());
            glib::timeout_future(Duration::from_secs(3)).await;
            let before = print_weight("with one page and no video yet", weigh());
            // Until a page plays something, none of WebKit's processes has loaded GStreamer or GLib.
            let early: Vec<&str> = before.lines().filter(|line| line.trim_start().starts_with("WebKit") && !line.ends_with("[]")).collect();
            assert!(early.is_empty() && before.contains("WebKitWebProcess"), "GLib and GStreamer wait for the first video: {before}");
            print_memory("the same, as the list of tasks has it");

            browser.bar.entry.set_text(&format!("{site}/"));
            browser.bar.entry.emit_activate();
            // The first video of a new profile also waits for GStreamer to look through its plugins.
            let (start, mut said) = (Instant::now(), String::new());
            let mut playing = None;
            while !said.starts_with("ended ") {
                if playing.is_none() && said.starts_with("playing ") {
                    playing = Some(weigh());
                }
                assert!(!browser.current().unwrap().failed(), "the page stopped working after: {said}");
                assert!(!said.starts_with("failed ") && !said.starts_with("refused "), "{said}");
                assert!(start.elapsed() < Duration::from_secs(90), "timed out: the video plays to its end. The page last said: {said}");
                glib::timeout_future(Duration::from_millis(50)).await;
                let now = title(&browser);
                if now != said {
                    println!("{:>5.1} s: {now}", start.elapsed().as_secs_f32());
                    said = now;
                }
            }
            let word = |name: &str| said.split(' ').find_map(|word| word.strip_prefix(name)).unwrap_or_default().to_string();
            let time: f32 = word("time=").parse().unwrap();
            assert!((1.5..=2.2).contains(&time), "the time went on to the video's end: {said}");
            assert_eq!(word("size="), "320x180", "{said}");
            // What the canvas got: red on the left and blue on the right, as near as a video keeps colours.
            let picture: Vec<Vec<i32>> = word("picture=").split('/').map(|pixel| pixel.split(',').map(|part| part.parse().unwrap_or(-1)).collect()).collect();
            let near = |pixel: &[i32], colour: [i32; 3]| pixel.len() == 4 && pixel[3] == 255 && (0..3).all(|part| (pixel[part] - colour[part]).abs() < 48);
            assert!(picture.len() == 2 && near(&picture[0], [0xE0, 0x40, 0x20]) && near(&picture[1], [0x20, 0x40, 0xE0]), "the picture is the video's: {said}");
            print_weight("while the video played", playing.expect("it said it was playing"));
            // The page process is still there, and still answers.
            glib::timeout_future(Duration::from_secs(5)).await;
            let after = print_weight("five seconds after the video ended", weigh());
            let loaded = |name: &str| after.lines().any(|line| line.contains("WebKitWebProcess") && line.contains(name));
            assert!(loaded("gstreamer-1.0-0.dll") && loaded("gstmatroska.dll"), "the page that played has GStreamer and its plugins: {after}");
            assert!(!after.lines().any(|line| (line.contains("WebKitNetworkProcess") || line.contains("WebKitGPUProcess")) && line.contains("gst")), "and no other process has: {after}");
            assert!(!browser.current().unwrap().failed(), "the page stopped working after the video");
            assert!(title(&browser).starts_with("ended "));
        });
        println!("video_plays passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// Two sites, one address in numbers and one by name, whose pages read what tells computers
    /// apart and put it in their title. Each shows a frame of the other, which reads its canvas too.
    fn serve_readers() -> (String, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let other = if request.contains("Host: localhost") { "127.0.0.1" } else { "localhost" };
                let agent = request.lines().find_map(|line| line.strip_prefix("User-Agent: ")).unwrap_or_default();
                let (kind, body) = match request.split(' ').nth(1).unwrap_or_default() {
                    "/probe.js" => ("text/javascript", include_str!("../../src/fingerprint-probe.js").to_string()),
                    "/inner" => ("text/html", "<!doctype html><body><script src=/probe.js></script>".into()),
                    _ => (
                        "text/html",
                        format!("<!doctype html><title>reading</title><body><script src=/probe.js></script><iframe src=http://{other}:{port}/inner></iframe>\
                            <script>const show = async () => {{ try {{ const out = await read(); while (!window.framed) await new Promise(r => setTimeout(r, 50)); \
                            const missing = ['AudioContext', 'webkitAudioContext', 'OfflineAudioContext', 'AudioBuffer', 'AudioWorkletNode', 'MediaRecorder', 'RTCPeerConnection', 'MediaSource', 'Notification', 'Worker', 'SharedWorker', 'WebAssembly', 'WebSocket', 'IntersectionObserver', 'OffscreenCanvas', 'WebGL2RenderingContext', 'IDBFactory', 'Gamepad', 'PictureInPictureWindow', 'PaymentRequest', 'SpeechSynthesis', 'VideoDecoder', 'ReadableStream', 'WebTransport', 'BroadcastChannel', 'CookieStore', 'Navigation', 'PublicKeyCredential', 'TrustedTypePolicyFactory'].filter(name => !(name in self)); console.log(missing); \
                            document.title = 'read ' + JSON.stringify({{...out, shapes: hash(out.shapes), inside: [innerWidth, innerHeight], agents: ['{agent}', navigator.userAgent], framed, missing}}) }} catch (why) {{ document.title = 'failed ' + why }} }}; show()</script>"),
                    ),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes()));
            }
        });
        (format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"))
    }

    /// A site to sign in to. The title says what its fields hold, and what the page can see of ours.
    fn serve_logins() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let field = |id: &str, top: u32, more: &str| format!("<input id={id} name={id} {more} style='position:absolute;left:0;top:{top}px;width:500px;height:100px'>");
        // Without a button, Enter does not send a form that has two fields.
        let say = "<button form='f' style='position:absolute;left:0;top:450px'>Go</button><script>setInterval(() => document.title = `Login ${u.value}/${p.value} ${window.webkit?.messageHandlers?.r3dbrowser}/${window.r3dforms} ${location.search}`, 50)</script>";
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..length]).split([' ', '?']).nth(1).unwrap_or_default().to_string();
                let body = match path.as_str() {
                    "/login" => format!("<title>Loading</title><form id='f' action='/done'>{}{}</form>{say}", field("u", 0, "autocomplete=username"), field("p", 150, "type=password")),
                    "/new" => format!(
                        "<title>Loading</title><form id='f' action='/done'>{}{}{}</form>{say}",
                        field("u", 0, "autocomplete=username"),
                        field("p", 150, "type=password autocomplete=new-password"),
                        field("again", 300, "type=password autocomplete=new-password")
                    ),
                    _ => "<title>Done</title>".into(),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + &body).as_bytes());
            }
        });
        site
    }

    /// Long pages whose title says how far down they are, and one that shows OneTrust's cookie
    /// pop-up, whose title says which button was pressed.
    fn serve_pages() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..length]).split(' ').nth(1).unwrap_or_default().to_string();
                let body = match path.as_str() {
                    "/popup" => r#"<!doctype html><title>waiting</title><h1>News</h1><div id="onetrust-consent-sdk"><div id="onetrust-banner-sdk" role="region"
                        style="position:fixed;bottom:0;left:0;right:0;padding:20px"><p id="onetrust-policy-text">We use cookies to improve your visit.</p>
                        <button id="onetrust-pc-btn-handler" onclick="document.title='settings'">Cookies Settings</button>
                        <button id="onetrust-reject-all-handler" onclick="document.title='rejected'; this.closest('div').remove()">Reject All</button>
                        <button id="onetrust-accept-btn-handler" onclick="document.title='accepted'; this.closest('div').remove()">Accept All Cookies</button></div></div>"#.to_string(),
                    "/dark" => "<!doctype html><title>dark</title><style>body { background: #151515; color: #eee }</style>Dark by itself".into(),
                    "/framed" => "<!doctype html><title>framed</title><body style='background:#fff;color:#111'>Light<iframe src=/one></iframe>".into(),
                    "/file.pdf" => "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
                        3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 400 300]>>endobj\ntrailer<</Root 1 0 R>>\n".to_string(),
                    _ => format!("<!doctype html><title>x</title><body style='height:5000px'><input style='position:absolute;left:0;top:0;width:500px;height:100px'>\
                        <script>const say = () => document.title = `Page {path} ${{Math.round(scrollY)}}`; say(); setInterval(say, 50)</script>"),
                };
                let kind = if path.ends_with(".pdf") { "application/pdf" } else { "text/html" };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + &body).as_bytes());
            }
        });
        site
    }

    /// A page can read a file the user gave it, every time, also one whose time is a full second, as
    /// those of a camera or from an archive are. Needs our own build of WebKit; opens a window for
    /// some seconds.
    /// usage: cargo test -- --ignored a_chosen_file_is_read
    #[test]
    #[ignore]
    fn a_chosen_file_is_read() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let photo = data.path().join("holiday.jpg");
        std::fs::write(&photo, "a photo").unwrap();
        std::fs::File::options().write(true).open(&photo).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000)).unwrap();
        let site = serve_pages();
        const READ: &str = "const file = document.querySelector('#chosen')?.files[0];
            if (!file) return 'none yet';
            let failed = 0;
            for (let i = 0; i < 60; i++) await file.arrayBuffer().catch(() => failed++);
            return [file.name, file.size, file.lastModified, failed].join()";
        glib::MainContext::default().block_on(async {
            browser.open(&format!("{site}/framed"), true);
            let there = || browser.current().and_then(|tab| tab.view()).is_some_and(|view| view.title() == "framed" && !view.is_loading());
            until("the page", there).await;
            browser.with_view(|view| view.choose(&gio::File::for_path(&photo).uri()));
            let said = Rc::new(RefCell::new(String::from("none yet")));
            until("it has the file", || {
                let (heard, asked) = (said.clone(), said.borrow().clone());
                if asked == "none yet" {
                    *said.borrow_mut() = "asked".into();
                    browser.with_view(|view| view.call_in(None, READ, &[], move |now| *heard.borrow_mut() = now.unwrap_or("no answer".into())));
                }
                said.borrow().contains(',')
            })
            .await;
            assert_eq!(*said.borrow(), "holiday.jpg,7,1600000000000,0");
            app.quit();
        });
        println!("a_chosen_file_is_read passed");
        std::process::exit(0); // As the program ends: WebKit's own threads are still there.
    }

    /// What a page wants done at once is done at once. Needs our own build of WebKit; opens a window
    /// for some seconds.
    /// usage: cargo test -- --ignored timers_go_off_when_they_are_due
    #[test]
    #[ignore]
    fn timers_go_off_when_they_are_due() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve_pages();
        // The middle one of 30 each: a timer that is due, one in 5 ms, and a message to itself. Each is
        // asked for in a frame: WebKit makes a timer wait 8 ms on purpose that other timers led to.
        const MEASURE: &str = "const late = (start) => new Promise((done) => requestAnimationFrame(() => { const asked = performance.now(); start(() => done(performance.now() - asked)); }));
            const middle = async (start) => {
                const all = [];
                for (let i = 0; i < 30; i++) {
                    all.push(await late(start));
                    await new Promise((done) => setTimeout(done, 20));
                }
                return all.sort((a, b) => a - b)[15];
            };
            const message = (done) => { const channel = new MessageChannel(); channel.port1.onmessage = done; channel.port2.postMessage(0); };
            return [await middle((done) => setTimeout(done, 0)), await middle((done) => setTimeout(done, 5)), await middle(message)].join()";
        glib::MainContext::default().block_on(async {
            browser.open(&format!("{site}/framed"), true);
            let there = || browser.current().and_then(|tab| tab.view()).is_some_and(|view| view.title() == "framed" && !view.is_loading());
            until("the page", there).await;
            let said = Rc::new(RefCell::new(String::new()));
            let heard = said.clone();
            browser.with_view(|view| view.call(MEASURE, &[], move |now| *heard.borrow_mut() = now.unwrap_or("no answer".into())));
            until("it has measured", || !said.borrow().is_empty()).await;
            println!("now, in 5 ms, a message: {} ms", said.borrow());
            let times: Vec<f64> = said.borrow().split(',').map(|time| time.parse().unwrap()).collect();
            assert!(times[0] < 5.0 && (4.5..9.0).contains(&times[1]) && times[2] < 5.0, "late: {times:?}");
            app.quit();
        });
        println!("timers_go_off_when_they_are_due passed");
        std::process::exit(0); // As the program ends: WebKit's own threads are still there.
    }

    /// Whoever takes over the process of a page can do nothing with it outside of the page. Needs our
    /// own build of WebKit; opens a window for some seconds.
    /// usage: cargo test -- --ignored pages_run_in_a_sandbox
    #[test]
    #[ignore]
    fn pages_run_in_a_sandbox() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let secret = data.path().join("secret.txt");
        std::fs::write(&secret, "mine").unwrap();
        let site = serve_pages();
        glib::MainContext::default().block_on(async {
            // One of a site, and one of another that has another process.
            for site in [site.clone(), site.replace("127.0.0.1", "localhost")] {
                browser.open(&format!("{site}/framed"), true);
                let there = || browser.current().and_then(|tab| tab.view()).is_some_and(|view| view.title() == "framed" && !view.is_loading());
                until("the page", there).await;
                let (worked, left_out) = browser.current().unwrap().view().unwrap().trespass(&secret);
                assert!(worked.is_empty() && left_out == 0, "a page is able {worked:?}, and {left_out} had no sandbox");
            }
            app.quit();
        });
        println!("pages_run_in_a_sandbox passed");
        std::process::exit(0); // As the program ends: WebKit's own threads are still there.
    }

    /// Pages are told of a dark browser, in every process, and light ones are darkened, as the theme,
    /// the setting and the site's switch say, without being loaded again. Needs our own build of
    /// WebKit; opens a window for some seconds.
    /// usage: cargo test -- --ignored light_pages_are_darkened
    #[test]
    #[ignore]
    fn light_pages_are_darkened() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve_pages();
        let other = site.replace("127.0.0.1", "localhost");
        /// Whether the page is told of a dark browser, whether it is darkened, and its frame, and
        /// what it was given to keep.
        const STATE: &str = "const marked = (page) => page.documentElement.hasAttribute('r3d-dark');
            return [document.title, matchMedia('(prefers-color-scheme: dark)').matches, marked(document), ...Array.from(frames, (frame) => marked(frame.document)), globalThis.kept].join()";
        glib::MainContext::default().block_on(async {
            let becomes = async |wanted: &str| {
                let last = Rc::new(RefCell::new(String::new()));
                let polls = Cell::new(0);
                until(&format!("the page is {wanted}"), || {
                    if polls.replace(polls.get() + 1) % 20 == 0 {
                        println!("{wanted}: {}", last.borrow());
                        let last = last.clone();
                        browser.with_view(|view| view.call(STATE, &[], move |said| *last.borrow_mut() = said.unwrap_or("no answer".into())));
                    }
                    *last.borrow() == wanted
                })
                .await;
            };
            let choose = |action: &str, value: &str| WidgetExt::activate_action(&browser.window, &format!("win.{action}"), Some(&value.to_variant())).unwrap();
            choose("scheme", "Dark");
            browser.open(&format!("{site}/framed"), true);
            becomes("framed,true,true,true,").await;
            // Another site has another process, which has to hear of it as well.
            browser.navigate(&format!("{other}/dark"));
            becomes("dark,true,false,").await;
            browser.navigate(&format!("{site}/framed"));
            becomes("framed,true,true,true,").await;
            browser.with_view(|view| view.call("globalThis.kept = 'kept'", &[], |_| {}));
            choose("scheme", "Light");
            becomes("framed,false,false,false,kept").await;
            choose("dark-pages", "Always");
            becomes("framed,false,true,true,kept").await;
            // The switch under the lock: for this site alone, and from then on.
            r3dbrowser_core::dark::set_site(&mut browser.settings.borrow_mut(), &site, false, false);
            browser.apply_dark_pages();
            becomes("framed,false,false,false,kept").await;
            browser.navigate(&format!("{other}/framed"));
            becomes("framed,false,true,true,").await;
            browser.navigate(&format!("{site}/framed"));
            becomes("framed,false,false,false,").await;
            choose("dark-pages", "Off");
            browser.navigate(&format!("{other}/framed"));
            becomes("framed,false,false,false,").await;
        });
        println!("light_pages_are_darkened passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// Tabs sleep, but not one that is typed in, and come back where they were; they are muted,
    /// copied and closed; and a cookie pop-up is rejected. Needs our own build of WebKit; opens a
    /// window for some seconds.
    /// usage: cargo test -- --ignored tabs_sleep_and_come_back
    #[test]
    #[ignore]
    fn tabs_sleep_and_come_back() {
        use windows_sys::Win32::UI::WindowsAndMessaging::WM_CHAR;
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve_pages();
        glib::MainContext::default().block_on(async {
            let run = |command: &str| WidgetExt::activate_action(&browser.window, &format!("win.{command}"), None).unwrap();
            browser.open(&format!("{site}/one"), true);
            until("the first page loads", || title(&browser) == "Page /one 0").await;
            let first = browser.current().unwrap();
            first.load(&format!("{site}/two"));
            until("another one in the same tab", || title(&browser) == "Page /two 0").await;
            assert!(browser.sleepy_tabs().is_empty(), "the tab in front stays awake");
            first.view().unwrap().call("scrollTo(0, 1500)", &[], |_| {});
            until("it is scrolled", || title(&browser) == "Page /two 1500").await;
            first.set_muted(true);

            browser.open(&format!("{site}/three"), true);
            until("a second tab", || title(&browser) == "Page /three 0").await;
            until("the first one may sleep", || browser.sleepy_tabs().len() == 1).await;
            browser.sleep_idle_tabs(Duration::from_secs(600), Duration::ZERO);
            assert!(first.view().is_some(), "the tab used last stays a while longer");
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert!(first.view().is_none());
            until("it keeps its name and its icon", || first.page().title() == "Page /two 1500" && first.page().indicator_icon().is_some()).await;
            assert_eq!(first.uri(), format!("{site}/two"));

            browser.tabs.set_selected_page(first.page());
            // The tab itself has kept its title, so the page is asked.
            until("it is where it was", || first.view().is_some_and(|view| view.title() == "Page /two 1500")).await;
            let view = first.view().unwrap();
            until("and can go back", || view.can_go_back()).await;
            assert!(first.is_muted());
            run("mute-tab");
            assert!(!first.is_muted());

            run("duplicate-tab");
            until("a copy of it", || browser.tabs.n_pages() == 4).await;
            let copy = browser.current().unwrap();
            until("which shows the same", || copy.view().is_some_and(|view| view.title() == "Page /two 1500")).await;
            assert!(!Rc::ptr_eq(&copy, &first));
            until("which can go back too", || copy.view().is_some_and(|view| view.can_go_back())).await;

            browser.tabs.set_selected_page(first.page());
            until("the first tab again", || title(&browser) == "Page /two 1500").await;
            view.call("scrollTo(0, 0)", &[], |_| {});
            until("its field shows", || title(&browser) == "Page /two 0").await;
            for (message, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
                unsafe { PostMessageW(view.window(), message, buttons, (50 << 16 | 100) as LParam) };
            }
            glib::timeout_future(Duration::from_millis(500)).await; // The page takes the click, and the keyboard goes to the field.
            unsafe { PostMessageW(view.window(), WM_CHAR, 'x' as usize, 1) };
            until("something is typed", || first.edited.get()).await;
            browser.tabs.set_selected_page(copy.page());
            until("the copy is in front", || title(&browser) == "Page /two 1500").await;
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert!(first.view().is_some(), "what is typed is not lost");

            run("close-other-tabs");
            until("one tab is left", || browser.tabs.n_pages() == 1).await;
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &copy));
            copy.load(&format!("{site}/popup"));
            until("the pop-up is rejected", || title(&browser) == "rejected").await;
        });
        println!("tabs_sleep_and_come_back passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// A page is printed into a PDF file, and a PDF is shown and not downloaded. Needs our own build of
    /// WebKit, with 0018 and 0019; opens a window for some seconds.
    /// usage: cargo test -- --ignored pages_are_printed_and_pdfs_shown
    #[test]
    #[ignore]
    fn pages_are_printed_and_pdfs_shown() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let data = tempfile::tempdir().unwrap();
        crate::find_gstreamer(data.path());
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.settings.borrow_mut().download_dir = data.path().join("downloads").to_string_lossy().into();
        browser.present();
        let site = serve_pages();
        glib::MainContext::default().block_on(async {
            browser.open(&format!("{site}/long"), true);
            until("the page loads", || title(&browser) == "Page /long 0").await;
            let view = browser.current().unwrap().view().unwrap();
            let sheets = Rc::new(RefCell::new(None));
            let seen = sheets.clone();
            view.lay_out(&view.main_frame(), (595.0, 842.0), move |found| drop(seen.replace(Some(found))));
            until("it is laid out for paper", || sheets.borrow().is_some()).await;
            let found = sheets.take().unwrap();
            println!("sheets, as high as a width of one: {found:?}");
            assert!(found.len() > 2 && found.iter().all(|ratio| (1.0..1.6).contains(ratio)));
            view.end_printing();

            let file = data.path().join("printed.pdf");
            browser.print(&view, None, "A page", crate::print::Onto::File(&file));
            until("it is printed", || !browser.printing.get() && file.exists()).await;
            let printed = std::fs::read(&file).unwrap();
            println!("{} bytes", printed.len());
            assert!(printed.starts_with(b"%PDF") && printed.len() > 2000);
            until("the page is back on the screen", || title(&browser) == "Page /long 0").await;

            browser.open(&format!("{site}/file.pdf"), true);
            let shown = Rc::new(RefCell::new(String::new()));
            until("the PDF is shown", || {
                let said = shown.clone();
                if let Some(view) = browser.current().and_then(|tab| tab.view()) {
                    view.call("return `${document.contentType} ${document.querySelector('iframe')?.src}`", &[], move |text| drop(said.replace(text.unwrap_or_default())));
                }
                shown.borrow().starts_with("application/pdf webkit-pdfjs-viewer://pdfjs/web/viewer.html")
            }).await;
            assert!(!data.path().join("downloads").exists(), "nothing is downloaded");
        });
        println!("pages_are_printed_and_pdfs_shown passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// A page that says which cookies it was sent, has an icon, and leaves a cookie of its own.
    fn serve_cookies() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let (kind, body) = if request.starts_with("GET /icon.png") {
                    ("image/png", include_bytes!("../../data/logo.png").to_vec())
                } else {
                    let sent = request.lines().find_map(|line| line.strip_prefix("Cookie: ")).unwrap_or("none");
                    ("text/html", format!("<!doctype html><title>Cookies {sent}</title><link rel=icon sizes=512x512 href=/icon.png>").into_bytes())
                };
                let name = request.split(' ').nth(1).unwrap_or_default().trim_matches('/').replace(['.', '?'], "");
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\nSet-Cookie: {name}=1; Max-Age=9999\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
            }
        });
        site
    }

    /// A private window starts without cookies, shares them with no other kind of window, and leaves
    /// nothing behind; a tab moves into a window of its own with its page; sites have icons. Needs our
    /// own build of WebKit; opens windows for some seconds.
    /// usage: cargo test -- --ignored private_windows_forget
    #[test]
    #[ignore]
    fn private_windows_forget() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetParent, IsWindowVisible};
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve_cookies();
        glib::MainContext::default().block_on(async {
            let visited = |path: &str| history::list(&browser.store.db, "", 0, 100).unwrap().iter().any(|visit| visit.url.ends_with(path));
            browser.open(&format!("{site}/plain"), true);
            until("a first visit", || title(&browser) == "Cookies none").await;
            until("the tab has the site's icon", || browser.current().unwrap().page().icon().is_some()).await;
            assert!(browser.icons.of(&site).is_some(), "and it is kept");
            browser.open(&format!("{site}/again"), true);
            until("a second one", || title(&browser) == "Cookies plain=1").await;
            until("both are in history", || visited("/plain") && visited("/again")).await;

            let private = browser.open_window(true);
            assert!(private.private && browser.windows.borrow().len() == 2);
            private.open(&format!("{site}/secret"), true);
            until("a private window knows no cookies", || title(&private) == "Cookies none").await;
            private.open(&format!("{site}/more"), true);
            until("but keeps its own while it is open", || title(&private) == "Cookies secret=1").await;
            browser.open(&format!("{site}/third"), true);
            until("which no other window sees", || title(&browser) == "Cookies plain=1; again=1").await;
            assert!(!visited("/secret") && !visited("/more"));
            assert!(browser.saved_tabs().is_empty() || browser.saved_tabs().len() == 1);
            browser.save_tabs();
            let saved = std::fs::read_to_string(data.path().join("tabs.json")).unwrap();
            assert!(saved.contains("/third") && !saved.contains("/secret") && !saved.contains("/more"), "{saved}");
            assert!(browser.front().is_some_and(|front| !front.private), "links from outside do not go there");

            private.window.close();
            until("it is closed", || browser.windows.borrow().len() == 1).await;
            drop(private);
            let private = browser.open_window(true);
            private.open(&format!("{site}/new"), true);
            until("the next one starts from nothing", || title(&private) == "Cookies none").await;
            private.window.close();
            until("and is closed too", || browser.windows.borrow().len() == 1).await;
            drop(private);

            let moved = browser.current().unwrap();
            let page = moved.view().unwrap().window();
            WidgetExt::activate_action(&browser.window, "win.move-tab-to-window", None).unwrap();
            until("the tab has a window of its own", || browser.windows.borrow().len() == 2).await;
            let other = browser.windows.borrow().iter().find(|window| !Rc::ptr_eq(window, &browser)).cloned().unwrap();
            until("and is in front there", || other.current().is_some_and(|tab| Rc::ptr_eq(&tab, &moved))).await;
            assert_eq!(moved.view().unwrap().window(), page, "the page went along and was not loaded again");
            // SAFETY: plain Win32 calls.
            until("it is shown there", || unsafe { GetParent(page) == other.hwnd() && IsWindowVisible(page) != 0 }).await;
            assert!(browser.current().unwrap().view().is_none_or(|view| unsafe { IsWindowEnabled(view.window()) != 0 }));
            assert!(!browser.all.borrow().iter().any(|tab| Rc::ptr_eq(tab, &moved)));
            browser.save_tabs();
            assert_eq!(browser.saved_tabs().len(), 2, "both windows come back");
            other.window.close();
            until("it closes alone", || browser.windows.borrow().len() == 1).await;
            drop((other, moved));
            glib::timeout_future(Duration::from_millis(500)).await; // For what a closed window may have left to do.
            assert!(browser.window.is_visible());

            // The last ordinary window closes while a private one stays: its tabs still come back.
            let private = browser.open_window(true);
            browser.window.close();
            until("only the private window is left", || private.windows.borrow().len() == 1).await;
            private.save_tabs();
            private.window.close();
            until("and then none", || private.windows.borrow().is_empty()).await;
            assert!(private.saved_tabs().iter().any(|window| window.tabs.iter().any(|tab| tab.uri.ends_with("/again"))));
        });
        println!("private_windows_forget passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// Signs in as a person does, keeps the login, has it filled in again, and picks one of two
    /// from the list. Needs our own build of WebKit; opens a window for some seconds.
    /// usage: cargo test -- --ignored logins_are_saved_and_filled
    #[test]
    #[ignore]
    fn logins_are_saved_and_filled() {
        use crate::passwords::{Entry, Login};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_RETURN};
        use windows_sys::Win32::UI::WindowsAndMessaging::WM_CHAR;
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve_logins();
        let entry = |name: &str| Entry { origin: site.clone(), username: name.into() };
        glib::MainContext::default().block_on(async {
            let pause = |ms: u64| glib::timeout_future(Duration::from_millis(ms));
            let visits = Cell::new(0);
            let go = async |path: &str| {
                // Each visit has a number, which the page says: the one before it looks the same.
                visits.set(visits.get() + 1);
                let visit = format!("?{}", visits.get());
                browser.bar.entry.set_text(&format!("{site}{path}{visit}"));
                browser.bar.entry.emit_activate();
                until(&format!("{path} loads"), || title(&browser).starts_with("Login ") && title(&browser).ends_with(&format!(" {visit}"))).await;
            };
            let page = || browser.current().unwrap().view().unwrap().window();
            let click_at = async |top: i32| {
                for (message, buttons) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
                    unsafe { PostMessageW(page(), message, buttons, (top << 16 | 100) as LParam) };
                }
                pause(300).await;
            };
            let type_in = async |text: &str| {
                for letter in text.encode_utf16() {
                    unsafe { PostMessageW(page(), WM_CHAR, letter.into(), 1) };
                }
                pause(300).await;
            };
            let press = async |key: u16| {
                // Without the two highest bits Windows takes letting go for pressing it once more.
                const LET_GO: LParam = 0xc000_0001;
                unsafe { PostMessageW(page(), WM_KEYDOWN, key.into(), 1) };
                unsafe { PostMessageW(page(), WM_KEYUP, key.into(), LET_GO) };
                pause(200).await;
            };
            let sign_in = async |name: &str, secret: &str| {
                go("/login").await;
                click_at(50).await;
                type_in(name).await;
                click_at(200).await;
                type_in(secret).await;
                assert!(title(&browser).starts_with(&format!("Login {name}/{secret} ")), "{}", title(&browser));
                press(VK_RETURN).await;
                until("signed in", || title(&browser) == "Done").await;
            };
            let offer = || browser.offered(&browser.current().unwrap());
            let listed = || browser.listed(&browser.current().unwrap());
            let secret = |name: &str| browser.vault().unwrap().secret(&entry(name)).unwrap();

            sign_in("me", "one").await;
            until("saving is offered", || offer().is_some_and(|(heading, _)| heading == "Save Password?")).await;
            assert_eq!(secret("me"), None, "nothing is kept before the answer");
            offer().unwrap().1[0].emit_clicked();
            until("the offer goes", || offer().is_none()).await;
            assert_eq!(secret("me").as_deref(), Some("one"));

            go("/login").await;
            until("the only login is filled in", || title(&browser).starts_with("Login me/one ")).await;
            assert!(title(&browser).contains(" undefined/undefined "), "the page sees nothing of ours: {}", title(&browser));

            // With two, the user picks.
            browser.vault().unwrap().save(&Login { origin: site.clone(), username: "other".into(), password: "two".into() }).unwrap();
            go("/login").await;
            pause(1500).await;
            assert!(title(&browser).starts_with("Login / "), "none of two is filled in unasked: {}", title(&browser));
            click_at(50).await;
            until("a click lists both", || listed() == ["me", "other", "Manage Passwords"]).await;
            pause(600).await; // It takes nothing at once, see `GUARD`.
            let selected = || browser.selected_login(&browser.current().unwrap());
            assert_eq!(listed().len(), 3, "the list stays open");
            press(VK_DOWN).await;
            assert_eq!(selected(), Some(0), "Down selects the first");
            press(VK_DOWN).await;
            assert_eq!(selected(), Some(1), "and then the second");
            press(VK_RETURN).await;
            until("the second one is filled in", || title(&browser).starts_with("Login other/two ")).await;
            pause(1000).await;
            assert!(title(&browser).starts_with("Login "), "the Enter that picked it did not send the form");
            assert!(listed().is_empty(), "and the list does not come back");
            go("/login").await;
            click_at(50).await;
            until("they are listed again", || listed().len() == 3).await;
            type_in("ot").await;
            until("typing narrows the list", || listed() == ["other", "Manage Passwords"]).await;
            press(VK_ESCAPE).await;
            until("Esc closes it", || listed().is_empty()).await;

            sign_in("me", "changed").await;
            until("a new password is offered as an update", || offer().is_some_and(|(heading, _)| heading == "Update Password?")).await;
            // It waits, also while another tab is in front.
            browser.open("", true);
            until("the offer is not over another tab", || browser.offered(&browser.all.borrow()[0]).is_none()).await;
            browser.close_page(browser.current().unwrap().page());
            until("it is back with its tab", || offer().is_some()).await;
            offer().unwrap().1[0].emit_clicked();
            until("the offer goes", || offer().is_none()).await;
            assert_eq!(secret("me").as_deref(), Some("changed"));
            sign_in("me", "changed").await;
            pause(1000).await;
            assert!(offer().is_none(), "what is known is not offered");

            go("/new").await;
            click_at(200).await;
            until("a strong password is offered", || listed() == ["Use a Strong Password", "Manage Passwords"]).await;
            pause(600).await;
            press(VK_DOWN).await;
            press(VK_RETURN).await;
            let made = || title(&browser).split(['/', ' ']).nth(2).unwrap_or_default().to_string();
            until("it is filled in", || made().chars().count() >= 12).await;
            click_at(50).await;
            type_in("fresh").await;
            click_at(200).await;
            press(VK_RETURN).await;
            until("signed up", || title(&browser) == "Done").await;
            until("saving it is offered", || offer().is_some()).await;
            offer().unwrap().1[0].emit_clicked();
            until("it is kept", || secret("fresh").is_some_and(|made| made.chars().count() == 20)).await;

            sign_in("nobody", "x1").await;
            until("saving is offered again", || offer().is_some()).await;
            offer().unwrap().1[2].emit_clicked();
            assert!(browser.settings.borrow().never_save.contains(&site));
            sign_in("nobody", "x2").await;
            pause(1000).await;
            assert!(offer().is_none() && secret("nobody").is_none(), "never here means never");

            // The window with all of them.
            WidgetExt::activate_action(&browser.window, "win.passwords", None).unwrap();
            let window = || gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok()).find(|w| w.title().as_deref() == Some("Settings"));
            until("the window with the passwords opens", || window().is_some_and(|w| w.is_mapped())).await;
            pause(500).await;
            window().unwrap().close();
            until("and closes", || window().is_none()).await;
        });
        println!("logins_are_saved_and_filled passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// What a page reads of this computer is the same each time on one site, something else on
    /// another, and neither is the truth. As the Linux version's test of the same name.
    /// usage: cargo test -- --ignored sites_cannot_recognise_the_computer
    #[test]
    #[ignore]
    fn sites_cannot_recognise_the_computer() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let data = tempfile::tempdir().unwrap();
        crate::find_gstreamer(data.path());
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        // Without filter lists: this test stays off the internet.
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let (first, second) = serve_readers();
        glib::MainContext::default().block_on(async {
            let visits = Cell::new(0);
            let read = async |site: &str| -> serde_json::Value {
                visits.set(visits.get() + 1);
                let address = format!("{site}/?{}", visits.get());
                browser.open(&address, true);
                until("the page has read", || title(&browser).starts_with("read {") || title(&browser).starts_with("failed ")).await;
                let said = title(&browser);
                println!("{address}: {said}");
                serde_json::from_str(said.strip_prefix("read ").expect("the page can read all of it")).unwrap()
            };
            let switch = || WidgetExt::activate_action(&browser.window, "win.fingerprinting", None).unwrap();
            assert!(browser.protects(), "on from the start");
            browser.engine();
            switch();
            let (real, real_elsewhere) = (read(&first).await, read(&second).await);
            // Web Audio is not in every build of WebKit.
            let noisy = ["canvas", "pixels", "blob", "webgl", "audio", "copied"].into_iter().filter(|what| real.get(what).is_some());
            // Without protection every site reads the same, but from a canvas: there this WebKit,
            // newer than Linux's, adds noise of its own.
            assert_eq!(real["webgl"], real_elsewhere["webgl"]);
            switch();
            let (one, two, again) = (read(&first).await, read(&second).await, read(&first).await);
            for what in noisy {
                assert_eq!(one[what], again[what], "{what} on one site, read twice");
                assert_ne!(one[what], two[what], "{what} on two sites");
                assert_ne!(one[what], real[what], "{what} with and without protection");
                assert_ne!(two[what], real_elsewhere[what], "{what} with and without protection");
            }
            if let (Some(noisy), Some(real)) = (one["audio"].as_f64(), real["audio"].as_f64()) {
                assert!((noisy - real).abs() < 0.001, "the noise cannot be heard");
            }
            for seen in [&one, &two] {
                assert_eq!((&seen["small"], &seen["flat"]), (&true.into(), &true.into()), "flat colour stays exact");
                assert_eq!(seen["card"], "Apple Inc.,Apple GPU");
                assert_eq!(seen["cores"], 8);
                assert_eq!(seen["agents"], serde_json::json!([crate::webkit::USER_AGENT, crate::webkit::USER_AGENT]), "in the request and in the page");
                assert_eq!(seen["shapes"], real["shapes"], "the functions look like the engine's");
                assert_eq!(seen["frame"], seen["canvas"], "a frame made on the spot");
                assert_eq!(seen["framed"], seen["canvas"], "a frame of another site reads what the site around it reads");
                let screen: Vec<u32> = seen["screen"].as_str().unwrap().split(',').map(|n| n.parse().unwrap()).collect();
                let window: Vec<u32> = seen["window"].as_str().unwrap().split(',').map(|n| n.parse().unwrap()).collect();
                let inside: Vec<u32> = seen["inside"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap() as u32).collect();
                assert!(window[0] >= inside[0] && window[1] > inside[1] && inside[0] > 200, "the window is larger than the page: {window:?}, {inside:?}");
                let common = [[1366, 768], [1536, 864], [1920, 1080], [2560, 1440], [3840, 2160]].into_iter().find(|size| size[0] >= window[0] && size[1] >= window[1]);
                assert_eq!(Some([screen[0], screen[1]]), common, "the smallest common screen the window fits on");
                assert_eq!((screen[..2].to_vec(), [screen[4], screen[5]]), (screen[2..4].to_vec(), [0, 0]));
            }
            // A site the user took out reads what is real, and the other one still does not.
            fingerprint::set_site(&mut browser.settings.borrow_mut(), &first, true);
            browser.renew_scripts();
            let (exempt, kept) = (read(&first).await, read(&second).await);
            assert_eq!(exempt["webgl"], real["webgl"], "a site that goes without protection");
            assert_eq!(kept["webgl"], two["webgl"], "the other site is protected as before");
        });
        println!("sites_cannot_recognise_the_computer passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// A page decodes sound files, places a sound in a room, plays one and stops, as games and chat
    /// sites do (audio-test.html). Needs our own build of WebKit with Web Audio, and its GStreamer.
    /// usage: cargo test -- --ignored web_audio_plays
    /// The sound: ffmpeg -f lavfi -i sine=frequency=440:sample_rate=44100:duration=0.5
    /// -f lavfi -i sine=frequency=880:sample_rate=44100:duration=0.5
    /// -filter_complex "[0][1]join=inputs=2:channel_layout=stereo" -c:a libvorbis -q:a 2 audio-test-vorbis.ogg
    #[test]
    #[ignore]
    fn web_audio_plays() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let data = tempfile::tempdir().unwrap();
        crate::find_gstreamer(data.path());
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.settings.borrow_mut().autoplay = Autoplay::Allow; // Nobody clicks on this page.
        // The noise that protection puts into sounds is tested elsewhere.
        browser.settings.borrow_mut().fingerprinting = Fingerprinting::Off;
        browser.present();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let sound = String::from_utf8_lossy(&request[..length]).contains("/tone.ogg ");
                let (kind, body): (&str, &[u8]) =
                    if sound { ("audio/ogg", include_bytes!("../audio-test-vorbis.ogg")) } else { ("text/html", include_bytes!("../audio-test.html")) };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
            }
        });
        glib::MainContext::default().block_on(async {
            browser.open(&site, true);
            let (start, mut said) = (Instant::now(), String::new());
            while !said.starts_with("done ") {
                assert!(!browser.current().unwrap().failed(), "the page stopped working at: {said}");
                assert!(!said.starts_with("failed") && start.elapsed() < Duration::from_secs(90), "after {:?}: {said}", start.elapsed());
                glib::timeout_future(Duration::from_millis(50)).await;
                let now = title(&browser);
                if now != said {
                    println!("{:5.1} s: {now}", start.elapsed().as_secs_f32());
                    said = now;
                }
            }
            let out: serde_json::Value = serde_json::from_str(said.strip_prefix("done ").unwrap()).unwrap();
            let number = |what: &str, at: usize| out[what][at].as_f64().unwrap();
            for (what, off) in [("wav", 0.0), ("vorbis", 2000.0)] {
                assert_eq!(out[what][0], 2, "{what} has two channels");
                assert!((number(what, 1) - 22050.0).abs() <= off, "{what} is whole");
                assert!((number(what, 2) - 440.0).abs() < 12.0 && (number(what, 3) - 880.0).abs() < 12.0, "{what}: left and right are the right ones");
            }
            assert!((number("room", 0) - 440.0).abs() < 5.0 && number("room", 2) > number("room", 1) * 1.3, "a sound on the right is louder there");
            assert_eq!(out["state"][1], "running");
            let heard = out["heard"].as_f64().unwrap();
            assert!((heard - 440.0).abs() < 30.0 || (heard - 880.0).abs() < 30.0, "what plays is the tone: {heard} Hz");
            assert_eq!((&out["ended"], &out["closed"]), (&"yes".into(), &"closed".into()));
            let clock = out["clock"].as_f64().unwrap();
            assert!((0.9..1.1).contains(&clock), "its clock goes at the right speed: {clock}");
            assert_eq!(out["second"], serde_json::json!(["running", true]), "a page can start again after it stopped");
        });
        println!("web_audio_plays passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// Crashes the page processes this test started, and no others, with a function that does so.
    /// Returns how many.
    fn crash_page_processes(library: &str, function: &std::ffi::CStr) -> usize {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        use windows_sys::Win32::System::Threading::{CreateRemoteThread, OpenProcess, PROCESS_ALL_ACCESS};
        let filter = format!("ParentProcessId={} AND Name='WebKitWebProcess.exe'", std::process::id());
        let ask = format!("(Get-CimInstance Win32_Process -Filter \"{filter}\").ProcessId");
        let listed = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &ask]).output().unwrap();
        let ids = String::from_utf8_lossy(&listed.stdout).lines().filter_map(|line| line.trim().parse::<u32>().ok()).collect::<Vec<_>>();
        // A thread of theirs calls it. A breakpoint, without a debugger, is a crash like any other.
        // Windows has a library at the same place in every process.
        // SAFETY: the name ends in a zero, and the function takes nothing and returns nothing.
        let start = unsafe {
            let library: Vec<u16> = library.encode_utf16().chain([0]).collect();
            let found = GetProcAddress(GetModuleHandleW(library.as_ptr()), function.as_ptr().cast()).expect("the function is there");
            std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>(found)
        };
        let crash = |id| unsafe {
            CreateRemoteThread(OpenProcess(PROCESS_ALL_ACCESS, 0, id), std::ptr::null(), 0, Some(start), std::ptr::null(), 0, std::ptr::null_mut())
        };
        ids.into_iter().filter(|&id| !crash(id).is_null()).count()
    }

    fn button(within: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(button) = within.downcast_ref::<gtk::Button>().filter(|button| button.label().as_deref() == Some(label)) {
            return Some(button.clone());
        }
        let mut child = within.first_child();
        while let Some(widget) = child {
            if let Some(found) = button(&widget, label) {
                return Some(found);
            }
            child = widget.next_sibling();
        }
        None
    }

    /// Takes crash reports as the real server does, and hands them on.
    fn serve_crashes() -> (String, std::sync::mpsc::Receiver<serde_json::Value>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/v1/crash", listener.local_addr().unwrap());
        let (tell, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (mut request, mut chunk) = (Vec::new(), [0; 4096]);
                let report = loop {
                    let length = stream.read(&mut chunk).unwrap_or(0);
                    request.extend_from_slice(&chunk[..length]);
                    let text = String::from_utf8_lossy(&request);
                    let body = text.split_once("\r\n\r\n").and_then(|(_, body)| serde_json::from_str(body).ok());
                    if body.is_some() || length == 0 {
                        break body;
                    }
                };
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
                if let Some(report) = report {
                    let _ = tell.send(report);
                }
            }
        });
        (address, heard)
    }

    /// The process of a page crashes: the browser finds Windows' record of that, asks, sends a
    /// report only when told to, and does not ask twice. usage: cargo test -- --ignored a_crashed_page_is_reported
    #[test]
    #[ignore]
    fn a_crashed_page_is_reported() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let (address, heard) = serve_crashes();
        unsafe { std::env::set_var("R3DBROWSER_CRASH_ADDRESS", address) };
        crash::record();
        crate::webkit::load(&crate::webkit_dir()).unwrap();
        adw::init().unwrap();
        let data = tempfile::tempdir().unwrap();
        // Crashes that other tests made on purpose are not this one's.
        let ours = [std::env::current_exe().unwrap().parent().unwrap().to_path_buf(), crate::webkit_dir()];
        crash::found(data.path(), &ours).done();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        // Without filter lists: this test stays off the internet.
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve();
        glib::MainContext::default().block_on(async {
            browser.open_or_fill(&format!("{site}/two"));
            until("the page loads", || title(&browser) == "Two").await;
            println!("crashed {} page processes", crash_page_processes("kernel32.dll", c"DebugBreak"));
            until("the browser says that the page crashed", || browser.current().unwrap().failed()).await;
            until_within(60, "it found Windows' record, and asks", || browser.note.is_revealed()).await;
            browser.note.emit_by_name::<()>("button-clicked", &[]);
            let send = || gtk::Window::list_toplevels().iter().find_map(|window| button(window, "Send"));
            until("it shows the report", || send().is_some()).await;
            assert!(heard.try_recv().is_err(), "nothing is sent before the answer");
            send().unwrap().emit_clicked();
            let report = RefCell::new(None);
            until("the report arrives", || {
                report.replace(heard.try_recv().ok());
                report.borrow().is_some()
            })
            .await;
            let report = report.take().unwrap();
            println!("{report}");
            assert_eq!((report["process"].as_str(), report["code"].as_str()), (Some("WebKitWebProcess.exe"), Some("0x80000003")));
            assert!(!report.to_string().contains(":\\") && !report.to_string().contains("127.0.0.1"), "no path and no address: {report}");
            assert!(!browser.settings.borrow().send_crash_reports, "Send is for this time only");
            until("that was all", || !browser.crashes.get()).await;
            let again = crash::found(data.path(), &ours);
            assert!(again.reports.is_empty(), "asked about again: {:?}", again.reports);

            // WebKit gives up by itself when one of its checks fails. The report says who asked
            // for it, here Windows' start of a thread, and not the function that ends it all.
            browser.open(&format!("{site}/"), true);
            until("another page loads", || title(&browser) == "Shop").await;
            assert!(crash_page_processes("JavaScriptCore.dll", c"WTFCrash") > 0);
            let given_up = RefCell::new(vec![]);
            until_within(60, "Windows has recorded that too", || {
                given_up.replace(crash::found(data.path(), &ours).reports);
                !given_up.borrow().is_empty()
            })
            .await;
            let report = serde_json::to_value(&given_up.borrow()[0]).unwrap();
            println!("{report}");
            assert_eq!((report["process"].as_str(), report["code"].as_str()), (Some("WebKitWebProcess.exe"), Some("0xc0000420")));
            assert!(!report["module"].as_str().unwrap().eq_ignore_ascii_case("JavaScriptCore.dll"), "{report}");
        });
        println!("a_crashed_page_is_reported passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// Keeps hold of WebKit's page processes, so that it can be asked later how one of them ended.
    fn page_processes() -> Vec<(u32, isize)> {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let listed = std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq WebKitWebProcess.exe", "/FO", "CSV", "/NH"]).output();
        let listed = listed.map(|list| String::from_utf8_lossy(&list.stdout).into_owned()).unwrap_or_default();
        let ids = listed.lines().filter_map(|line| line.split(',').nth(1)?.trim_matches('"').parse::<u32>().ok());
        ids.map(|id| (id, unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) } as isize)).collect()
    }

    /// With what each of them ended, if it has: a crash leaves the number of its kind.
    fn how_they_ended(processes: &[(u32, isize)]) -> String {
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;
        let mut said = String::new();
        for &(id, process) in processes {
            let mut code = 0u32;
            if process != 0 && unsafe { GetExitCodeProcess(process as _, &mut code) } != 0 {
                said += &format!("page process {id} ended with 0x{code:08X} (0x00000103 is still running); ");
            }
        }
        said
    }

    /// A video fed through Media Source in pieces plays to its end, also while the page is busy, a
    /// jump inside what is buffered lands where it was asked to, and the picture is there before and
    /// after. Needs what `video_plays` needs. usage: cargo test -- --ignored media_source_plays
    /// The video: ffmpeg -f lavfi -i color=c=0xE04020:s=160x180:r=25:d=4 -f lavfi -i color=c=0x2040E0:s=160x180:r=25:d=4
    /// -f lavfi -i sine=frequency=440:sample_rate=48000:duration=4 -filter_complex "[0:v][1:v]hstack=inputs=2,format=yuv420p[v]"
    /// -map "[v]" -map 2:a -c:v libvpx-vp9 -b:v 0 -crf 40 -g 25 -keyint_min 25 -c:a libopus -b:a 24k -ac 2 -shortest
    /// -live 1 -cluster_time_limit 1000 -f webm video-test-media-source.webm
    #[test]
    #[ignore]
    fn media_source_plays() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let data = tempfile::tempdir().unwrap();
        crate::find_gstreamer(data.path());
        crate::webkit::load(&PathBuf::from(std::env::var_os("R3DBROWSER_WEBKIT").expect("dot-source env.ps1 first"))).unwrap();
        adw::init().unwrap();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = Browser::new(&app, data.path());
        // Without filter lists: this test is about video, and stays off the internet.
        browser.settings.borrow_mut().disabled_lists = LISTS.iter().map(|list| list.2.to_string()).collect();
        browser.present();
        let site = serve_video();
        glib::MainContext::default().block_on(async {
            browser.bar.entry.set_text(&format!("{site}/source"));
            browser.bar.entry.emit_activate();
            let (start, mut said) = (Instant::now(), String::new());
            let mut pages = Vec::new();
            while !said.starts_with("ended ") {
                if browser.current().unwrap().failed() {
                    glib::timeout_future(Duration::from_millis(500)).await;
                    panic!("the page stopped working after: {said}. {}", how_they_ended(&pages));
                }
                assert!(!said.starts_with("failed "), "{said}");
                assert!(start.elapsed() < Duration::from_secs(90), "timed out: the video plays to its end. The page last said: {said}");
                glib::timeout_future(Duration::from_millis(50)).await;
                let now = title(&browser);
                if now != said {
                    println!("{:>5.1} s: {now}", start.elapsed().as_secs_f32());
                    said = now;
                    if pages.is_empty() && said.starts_with("appending ") {
                        pages = page_processes();
                    }
                }
            }
            let word = |name: &str| said.split(' ').find_map(|word| word.strip_prefix(name)).unwrap_or_default().to_string();
            assert_eq!(word("appended="), "6/6", "what is before the first cluster, and five clusters: {said}");
            assert_eq!(word("size="), "320x180", "{said}");
            let time: f32 = word("time=").parse().unwrap();
            assert!((3.5..=4.2).contains(&time), "the time went on to the video's end: {said}");
            let landed: f32 = word("landed=").parse().expect("the jump ended");
            assert!((2.4..=2.7).contains(&landed), "the jump landed where it was asked to: {said}");
            // Red on the left and blue on the right, before the jump and after it.
            let near = |pixel: &[i32], colour: [i32; 3]| pixel.len() == 4 && pixel[3] == 255 && (0..3).all(|part| (pixel[part] - colour[part]).abs() < 48);
            for name in ["picture=", "after="] {
                let picture: Vec<Vec<i32>> = word(name).split('/').map(|pixel| pixel.split(',').map(|part| part.parse().unwrap_or(-1)).collect()).collect();
                assert!(picture.len() == 2 && near(&picture[0], [0xE0, 0x40, 0x20]) && near(&picture[1], [0x20, 0x40, 0xE0]), "the picture is the video's ({name}): {said}");
            }
            // The page kept its main thread busy for 1.5 seconds, 37 frames. The video goes on with what
            // it has ready (0013 of our patches), as when YouTube takes in the next piece of a video.
            let lost: u32 = word("lost=").parse().expect("the page counted the lost frames");
            assert!(lost <= 3, "a busy page does not stop its video: {said}");
            // What YouTube asks about first: VP9 and Opus in WebM. The rest depends on the computer.
            assert!(word("can=").starts_with("yes,yes,"), "VP9 and Opus through Media Source: {said}");
            // The page process is still there.
            glib::timeout_future(Duration::from_secs(1)).await;
            assert!(!browser.current().unwrap().failed(), "the page stopped working after the video");
            print_weight("after the video played through Media Source", weigh());
        });
        println!("media_source_plays passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }

    /// Names the profile for the test below.
    const PROFILE: &str = "R3DBROWSER_TEST_PROFILE";

    /// The second half of `ads_are_blocked`, which starts it in a process of its own with a
    /// profile that holds compiled lists: the tab restored from the last run waits the moment it
    /// takes to find them, so its very first request is filtered. Does nothing run by itself.
    #[test]
    #[ignore]
    fn a_start_with_compiled_lists_filters_its_first_page() {
        let Some(data) = std::env::var_os(PROFILE).map(PathBuf::from) else { return };
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        crate::webkit::load(&PathBuf::from(std::env::var_os("R3DBROWSER_WEBKIT").expect("dot-source env.ps1 first"))).unwrap();
        adw::init().unwrap();
        let (site, asked) = serve_ads();
        let count = |script: &str| asked.lock().unwrap().iter().filter(|path| *path == script).count();
        std::fs::write(data.join("tabs.json"), format!("[[[\"{site}/restored\",\"Restored\"]],0]")).unwrap();
        let stamp = || std::fs::metadata(data.join("filters/updated")).unwrap().modified().unwrap();
        let compiled = stamp();
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let start = Instant::now();
        let browser = Browser::new(&app, &data);
        browser.present();
        glib::MainContext::default().block_on(async {
            while title(&browser) != "/restored without the ad" {
                assert!(start.elapsed() < Duration::from_secs(20), "timed out: the restored tab loads without the ad, but shows {}", title(&browser));
                glib::timeout_future(Duration::from_millis(2)).await;
            }
            println!("a start with compiled lists shows its restored page after {:?}", start.elapsed());
            assert_eq!((count("/adserver.js"), count("/own.js")), (0, 1), "the first request for an ad is already kept back");
            glib::timeout_future(Duration::from_secs(2)).await;
            assert_eq!(stamp(), compiled, "nothing was compiled again");
        });
        println!("a_start_with_compiled_lists_filters_its_first_page passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }
}
