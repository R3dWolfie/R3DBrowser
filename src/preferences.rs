//! The settings window: a sidebar of pages, a search field, and the pages that are not big enough
//! for a file of their own. Every control changes the setting at once, through `App::change`.
use crate::app::App;
use crate::browser::Browser;
use crate::settings::{ACCENTS, Scheme, Settings, Startup, valid_search};
use crate::{default_browser, password_manager, privacy, shortcuts};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use webkit6::prelude::*;

/// What the pages of the open settings window share.
pub struct Prefs {
    pub app: Rc<App>,
    pub window: adw::Window,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    sidebar: gtk::ListBox,
    search: gtk::SearchEntry,
}

/// The pages, in the order of the sidebar: name, title and icon.
pub const PAGES: &[(&str, &str, &str)] = &[
    ("general", "General", "preferences-system-symbolic"),
    ("appearance", "Appearance", "applications-graphics-symbolic"),
    ("shortcuts", "Shortcuts", "input-keyboard-symbolic"),
    ("privacy", "Privacy & Ads", "security-high-symbolic"),
    ("passwords", "Passwords & Autofill", "dialog-password-symbolic"),
    ("sync", "Sync", "emblem-synchronizing-symbolic"),
    ("extensions", "Extensions", "application-x-addon-symbolic"),
    ("apps", "Apps", "view-grid-symbolic"),
    ("agents", "AI Agents", "system-run-symbolic"),
    ("about", "About & Updates", "help-about-symbolic"),
];

thread_local! {
    /// The one settings window, while it is open.
    static OPEN: RefCell<Option<Rc<Prefs>>> = RefCell::default();
}

/// Shows the settings window at a page, by its name in `PAGES`.
pub fn open(browser: &Rc<Browser>, page: &str) -> Rc<Prefs> {
    let open = OPEN.with(|open| open.borrow().clone());
    let prefs = open.unwrap_or_else(|| {
        let prefs = build(&browser.app);
        OPEN.with(|open| open.replace(Some(prefs.clone())));
        prefs
    });
    prefs.show_page(page);
    prefs.window.set_transient_for(Some(&browser.window));
    prefs.window.present();
    prefs
}

#[cfg(test)]
pub fn current() -> Option<Rc<Prefs>> {
    OPEN.with(|open| open.borrow().clone())
}

/// Where messages show in the settings window, while that is the window in use.
pub fn toasts() -> Option<adw::ToastOverlay> {
    OPEN.with(|open| open.borrow().as_ref().filter(|prefs| prefs.window.is_active()).map(|prefs| prefs.toasts.clone()))
}

impl Prefs {
    /// A group on a page. The search field finds groups by their titles and their rows.
    pub fn group(&self, page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder().title(title).build();
        if !description.is_empty() {
            group.set_description(Some(description));
        }
        page.add(&group);
        group
    }

    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    /// A message with a button, as for "Undo".
    pub fn toast_with(&self, text: &str, button: &str, clicked: impl Fn() + 'static) {
        let toast = adw::Toast::builder().title(text).use_markup(false).button_label(button).timeout(8).build();
        toast.connect_button_clicked(move |_| clicked());
        self.toasts.add_toast(toast);
    }

    /// Searches the settings for these words, as typing them into the search field does.
    pub fn find(&self, text: &str) {
        self.search.set_text(text);
        self.search(text);
    }

    /// The name of the page shown.
    #[cfg(test)]
    pub fn page(&self) -> Option<String> {
        self.stack.visible_child_name().map(Into::into)
    }

    pub fn show_page(&self, name: &str) {
        let mut row = self.sidebar.first_child();
        while let Some(widget) = row {
            if widget.widget_name() == name {
                self.sidebar.select_row(widget.downcast_ref::<gtk::ListBoxRow>());
            }
            row = widget.next_sibling();
        }
    }
}

fn build(app: &Rc<App>) -> Rc<Prefs> {
    let stack = gtk::Stack::new();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&stack));
    let sidebar = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
    let window = adw::Window::builder().title("Settings").default_width(1040).default_height(760).build();
    window.add_css_class("settings");
    let search = gtk::SearchEntry::builder().placeholder_text("Search settings").margin_start(10).margin_end(10).margin_bottom(6).build();
    let prefs = Rc::new(Prefs { app: app.clone(), window, toasts, stack, sidebar, search });
    let (window, stack, sidebar, search) = (&prefs.window, &prefs.stack, &prefs.sidebar, &prefs.search);

    let pages = [
        general(&prefs),
        appearance(&prefs),
        shortcuts::page(&prefs),
        privacy::page(&prefs),
        password_manager::page(&prefs),
        r3dbrowser_widgets::sync::page(&prefs.app, &prefs.window),
        r3dbrowser_widgets::extensions::page(&prefs.app),
        crate::apps_page::page(&prefs),
        agents(&prefs),
        about(&prefs),
    ];
    for ((name, title, icon), page) in PAGES.iter().zip(&pages) {
        stack.add_titled(page, Some(name), title);
        let line = gtk::Box::builder().spacing(12).margin_top(4).margin_bottom(4).build();
        line.append(&gtk::Image::from_icon_name(icon));
        line.append(&gtk::Label::builder().label(*title).xalign(0.0).build());
        sidebar.append(&gtk::ListBoxRow::builder().child(&line).name(*name).build());
    }
    let nothing = adw::StatusPage::builder().icon_name("edit-find-symbolic").title("No Settings Found").description("Try other words.").build();
    stack.add_named(&nothing, Some("nothing"));

    let side = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(sidebar).hscrollbar_policy(gtk::PolicyType::Never).build()).build();
    side.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Settings", "")).build());
    side.add_top_bar(search);
    let main = adw::ToolbarView::builder().content(&prefs.toasts).build();
    main.add_top_bar(&adw::HeaderBar::new());
    let content = adw::NavigationPage::builder().title("General").child(&main).tag("content").build();
    let split = adw::NavigationSplitView::builder()
        .sidebar(&adw::NavigationPage::builder().title("Settings").child(&side).build())
        .content(&content)
        .min_sidebar_width(230.0)
        .max_sidebar_width(270.0)
        .build();
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 720.0, adw::LengthUnit::Sp));
    narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(narrow);
    window.set_content(Some(&split));

    sidebar.connect_row_selected(clone!(
        #[weak]
        stack,
        #[weak]
        content,
        move |_, row| {
            let Some(row) = row else { return };
            stack.set_visible_child_name(&row.widget_name());
            let title = stack.page(&stack.visible_child().expect("the page was just shown")).title();
            content.set_title(&title.unwrap_or_default());
        }
    ));
    sidebar.connect_row_activated(clone!(
        #[weak]
        split,
        move |_, _| split.set_show_content(true)
    ));
    search.connect_search_changed(clone!(
        #[weak]
        prefs,
        move |search| prefs.search(&search.text())
    ));
    search.set_key_capture_widget(Some(sidebar));

    // Escape and Ctrl+W close the window, as they close a tab or a dialog.
    let keys = gtk::ShortcutController::new();
    for trigger in ["Escape", "<Ctrl>w"] {
        let close = gtk::CallbackAction::new(|window, _| {
            if let Some(window) = window.downcast_ref::<gtk::Window>() {
                window.close();
            }
            glib::Propagation::Stop
        });
        keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(trigger), Some(close)));
    }
    window.add_controller(keys);
    window.connect_close_request(|_| {
        OPEN.with(|open| open.take());
        glib::Propagation::Proceed
    });
    prefs
}

/// Calls `visit` for every widget below `root`. Returning false skips that widget's children.
fn walk(root: &gtk::Widget, visit: &mut dyn FnMut(&gtk::Widget) -> bool) {
    let mut child = root.first_child();
    while let Some(widget) = child {
        if visit(&widget) {
            walk(&widget, visit);
        }
        child = widget.next_sibling();
    }
}

impl Prefs {
    /// Shows only the groups, and the pages, that have the words.
    pub fn search(&self, text: &str) {
        let words: Vec<String> = text.to_lowercase().split_whitespace().map(Into::into).collect();
        let mut first = None;
        let mut row = self.sidebar.first_child();
        while let Some(entry) = row {
            let name = entry.widget_name();
            let page = self.stack.child_by_name(&name).expect("every sidebar row has a page");
            let title = self.stack.page(&page).title().unwrap_or_default().to_lowercase();
            let whole_page = words.iter().all(|w| title.contains(w));
            let mut found = whole_page;
            walk(&page, &mut |widget| {
                let Some(group) = widget.downcast_ref::<adw::PreferencesGroup>() else { return true };
                let mut text = format!("{} {}", group.title(), group.description().unwrap_or_default());
                walk(widget, &mut |inner| {
                    if let Some(row) = inner.downcast_ref::<adw::PreferencesRow>() {
                        text += &format!(" {}", row.title());
                        if row.find_property("subtitle").is_some() {
                            text += &format!(" {}", row.property::<Option<String>>("subtitle").unwrap_or_default());
                        }
                    }
                    true
                });
                let text = text.to_lowercase();
                let shown = whole_page || words.iter().all(|w| text.contains(w));
                group.set_visible(shown);
                found |= shown;
                false
            });
            entry.set_visible(found);
            if found && first.is_none() {
                first = Some(entry.clone());
            }
            row = entry.next_sibling();
        }
        let selected = self.sidebar.selected_row().filter(|row| row.is_visible());
        match selected.map(|row| row.upcast()).or(first) {
            Some(row) => {
                self.sidebar.select_row(row.downcast_ref::<gtk::ListBoxRow>());
                self.stack.set_visible_child_name(&row.widget_name());
            }
            None => self.stack.set_visible_child_name("nothing"),
        }
    }
}

// ---- Rows ----

/// A switch for one setting.
pub fn switch(app: &Rc<App>, title: &str, subtitle: &str, get: fn(&Settings) -> bool, set: fn(&mut Settings, bool)) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(get(&app.settings.borrow())).build();
    row.connect_active_notify(clone!(
        #[weak]
        app,
        move |row| app.change(|s| set(s, row.is_active()))
    ));
    row
}

/// A row that offers a few choices. `chosen` gets the position of the one picked.
pub fn choice(title: &str, subtitle: &str, options: &[&str], selected: usize, chosen: impl Fn(usize) + 'static) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).subtitle(subtitle).model(&gtk::StringList::new(options)).selected(selected as u32).build();
    row.connect_selected_notify(move |row| chosen(row.selected() as usize));
    row
}

fn number(title: &str, subtitle: &str, range: (f64, f64), value: f64, changed: impl Fn(f64) + 'static) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(range.0, range.1, 1.0);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_value(value);
    row.connect_value_notify(move |row| changed(row.value()));
    row
}

/// Keeps `value` alive for as long as the widget is, for things only weak references point to.
pub fn keep<T: 'static>(widget: &impl IsA<gtk::Widget>, value: T) {
    widget.connect_destroy(move |_| {
        let _ = &value;
    });
}

/// A list of things the user can remove again, such as sites, inside a group. It lives as long
/// as its group.
pub struct Removable {
    group: glib::WeakRef<adw::PreferencesGroup>,
    rows: RefCell<Vec<adw::ActionRow>>,
    empty: String,
    items: Box<dyn Fn() -> Vec<Item>>,
    remove: Box<dyn Fn(&str)>,
}

/// Title, subtitle, and the key `remove` is called with.
pub type Item = (String, String, String);

impl Removable {
    /// `empty` is what the list says when there is nothing in it. `items` reads what to show;
    /// it is asked again after every `remove`.
    pub fn new(group: &adw::PreferencesGroup, empty: &str, items: impl Fn() -> Vec<Item> + 'static, remove: impl Fn(&str) + 'static) -> Rc<Self> {
        let list = Rc::new(Self {
            group: group.downgrade(),
            rows: RefCell::default(),
            empty: empty.into(),
            items: Box::new(items),
            remove: Box::new(remove),
        });
        keep(group, list.clone());
        list.refresh();
        list
    }

    pub fn refresh(self: &Rc<Self>) {
        let Some(group) = self.group.upgrade() else { return };
        for row in self.rows.take() {
            group.remove(&row);
        }
        let mut rows = Vec::new();
        for (title, subtitle, key) in (self.items)() {
            let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
            let button = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            button.connect_clicked(clone!(
                #[weak(rename_to = list)]
                self,
                move |_| {
                    (list.remove)(&key);
                    list.refresh();
                }
            ));
            row.add_suffix(&button);
            rows.push(row);
        }
        if rows.is_empty() && !self.empty.is_empty() {
            let row = adw::ActionRow::builder().title(&self.empty).build();
            row.add_css_class("dim-label");
            rows.push(row);
        }
        rows.iter().for_each(|row| group.add(row));
        self.rows.replace(rows);
    }
}

/// The host in what someone typed: `https://Mail.Example.com/inbox` or `mail.example.com`.
pub fn host_of(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let rest = text.split_once("://").map_or(text.as_str(), |(_, rest)| rest);
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or_default();
    let valid = host.contains('.') || host == "localhost";
    let valid = valid && host.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '-'));
    valid.then(|| host.to_string())
}

/// A homepage as typed: empty for the new tab page, or an address, with `https://` if it has none.
fn homepage_address(text: &str) -> Option<String> {
    let text = text.trim();
    let lower = text.to_lowercase();
    if text.is_empty() || ["http://", "https://", "file://", "about:"].iter().any(|s| lower.starts_with(s)) {
        return (!text.contains(char::is_whitespace)).then(|| text.to_string());
    }
    host_of(text).map(|_| format!("https://{text}"))
}

/// The address of the page in front.
fn current_address(app: &Rc<App>) -> Option<String> {
    Some(app.front().current_view()?.uri()?.to_string()).filter(|uri| uri.starts_with("http"))
}

// ---- General ----

fn general(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();
    let settings = app.settings.borrow().clone();

    let group = prefs.group(&page, "Default Browser", "");
    group.add(&default_browser_row(prefs));

    let group = prefs.group(&page, "Startup", "");
    let options = [Startup::RestoreTabs, Startup::Homepage, Startup::NewTab];
    let at = options.iter().position(|o| *o == settings.startup).unwrap_or(0);
    group.add(&choice("When R3DBrowser starts", "", &["Continue where you left off", "Open the homepage", "Open a new tab"], at, {
        let app = app.clone();
        move |at| app.change(|s| s.startup = options[at])
    }));

    let group = prefs.group(&page, "Homepage", "Leave the address empty for the new tab page.");
    let home = adw::EntryRow::builder().title("Homepage address").text(&settings.homepage).show_apply_button(true).build();
    let current = gtk::Button::builder().label("Use Current Page").valign(gtk::Align::Center).css_classes(["flat"]).build();
    home.add_suffix(&current);
    home.connect_apply(clone!(
        #[weak]
        prefs,
        move |home| match homepage_address(&home.text()) {
            Some(address) => {
                home.remove_css_class("error");
                home.set_text(&address);
                prefs.app.change(|s| s.homepage = address);
            }
            None => {
                home.add_css_class("error");
                prefs.toast("That is not a web address");
            }
        }
    ));
    current.connect_clicked(clone!(
        #[weak]
        prefs,
        #[weak]
        home,
        move |_| match current_address(&prefs.app) {
            Some(address) => {
                home.set_text(&address);
                home.remove_css_class("error");
                prefs.app.change(|s| s.homepage = address);
            }
            None => prefs.toast("The tab in front has no web page"),
        }
    ));
    group.add(&home);
    group.add(&switch(app, "Open the homepage in new tabs", "", |s| s.new_tab_is_homepage, |s, on| s.new_tab_is_homepage = on));
    group.add(&switch(app, "Show the home button", "In the toolbar", |s| s.home_button, |s, on| s.home_button = on));

    let group = prefs.group(&page, "Search", "");
    let engines = settings.engines();
    let mut names: Vec<&str> = engines.iter().map(|e| e.0.as_str()).collect();
    names.push("Another one");
    let at = engines.iter().position(|e| e.1 == settings.search).unwrap_or(engines.len());
    let custom = adw::EntryRow::builder()
        .title("Search address, with %s where the words go")
        .text(&settings.search)
        .show_apply_button(true)
        .visible(at == engines.len())
        .build();
    group.add(&choice("Search engine", "Used when you type words in the address bar", &names, at, {
        let (app, custom, engines) = (app.clone(), custom.clone(), engines.clone());
        move |at| {
            custom.set_visible(at == engines.len());
            match engines.get(at) {
                Some(engine) => app.change(|s| s.search = engine.1.clone()),
                None => {
                    custom.grab_focus();
                }
            }
        }
    }));
    custom.connect_apply(clone!(
        #[weak]
        prefs,
        move |custom| {
            let address = custom.text().trim().to_string();
            if valid_search(&address) {
                custom.remove_css_class("error");
                prefs.app.change(|s| s.search = address);
                prefs.toast("Search engine changed");
            } else {
                custom.add_css_class("error");
                prefs.toast("A search address looks like https://example.com/search?q=%s");
            }
        }
    ));
    group.add(&custom);

    let group = prefs.group(&page, "Downloads", "");
    let folder = adw::ActionRow::builder().title("Save files to").use_markup(false).subtitle_selectable(true).build();
    let choose = gtk::Button::builder().label("Choose…").valign(gtk::Align::Center).build();
    let reset = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text("Back to the Downloads folder")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    folder.add_suffix(&reset);
    folder.add_suffix(&choose);
    let show_folder = clone!(
        #[weak]
        app,
        #[weak]
        folder,
        #[weak]
        reset,
        move || {
            folder.set_subtitle(&download_folder(&app.settings.borrow()).to_string_lossy());
            reset.set_visible(!app.settings.borrow().download_dir.is_empty());
        }
    );
    show_folder();
    choose.connect_clicked(clone!(
        #[weak]
        prefs,
        #[strong]
        show_folder,
        move |_| {
            let start = gio::File::for_path(download_folder(&prefs.app.settings.borrow()));
            let dialog = gtk::FileDialog::builder().title("Save Files To").initial_folder(&start).build();
            let show_folder = show_folder.clone();
            glib::spawn_future_local(async move {
                let chosen = dialog.select_folder_future(Some(&prefs.window)).await.ok().and_then(|f| f.path());
                if let Some(path) = chosen.and_then(|p| p.to_str().map(String::from)) {
                    prefs.app.change(|s| s.download_dir = path);
                    show_folder();
                }
            });
        }
    ));
    reset.connect_clicked(clone!(
        #[weak]
        app,
        move |_| {
            app.change(|s| s.download_dir.clear());
            show_folder();
        }
    ));
    group.add(&folder);
    group.add(&switch(app, "Always ask where to save", "", |s| s.ask_where_to_save, |s, on| s.ask_where_to_save = on));

    crate::browser::translation_settings(prefs, &page);

    let group = prefs.group(&page, "Zoom", "");
    let mut zooms = vec![50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300];
    let percent = (settings.zoom * 100.0).round() as i32;
    if !zooms.contains(&percent) {
        zooms.push(percent);
        zooms.sort();
    }
    let labels: Vec<String> = zooms.iter().map(|z| format!("{z}%")).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let at = zooms.iter().position(|z| *z == percent).unwrap_or(0);
    group.add(&choice("Default zoom", "Pages you have not zoomed yourself", &labels, at, {
        let app = app.clone();
        move |at| {
            let (old, new) = (app.settings.borrow().zoom, zooms[at] as f64 / 100.0);
            app.change(|s| s.zoom = new);
            for window in app.windows.borrow().iter() {
                window.default_zoom_changed(old, new);
            }
        }
    }));

    let group = prefs.group(
        &page,
        "Sleeping Tabs",
        "Tabs you have not looked at for a while are unloaded to free memory. They come back as you left them when you select them. Pinned tabs and tabs playing sound never sleep.",
    );
    let mut times = vec![0, 1, 5, 15, 30, 60, 240];
    if !times.contains(&settings.sleep_minutes) {
        times.push(settings.sleep_minutes);
        times.sort();
    }
    let labels: Vec<String> = times
        .iter()
        .map(|t| match *t {
            0 => "Never".into(),
            1 => "1 minute".into(),
            t if t % 60 == 0 => format!("{} hour{}", t / 60, if t == 60 { "" } else { "s" }),
            t => format!("{t} minutes"),
        })
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let at = times.iter().position(|t| *t == settings.sleep_minutes).unwrap_or(0);
    group.add(&choice("Put tabs to sleep after", "", &labels, at, {
        let app = app.clone();
        move |at| app.change(|s| s.sleep_minutes = times[at])
    }));
    let mut days = crate::tidy::ARCHIVE_DAYS.to_vec();
    if !days.contains(&settings.archive_days) {
        days.push(settings.archive_days);
        days.sort();
    }
    let labels: Vec<String> = days
        .iter()
        .map(|d| match *d {
            0 => "Never".into(),
            1 => "1 day".into(),
            d => format!("{d} days"),
        })
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let at = days.iter().position(|d| *d == settings.archive_days).unwrap_or(0);
    let about = "They are closed and listed under Archived Tabs. Pinned tabs, tabs playing sound and sites that never sleep stay";
    group.add(&choice("Archive tabs not used for", about, &labels, at, {
        let app = app.clone();
        move |at| app.change(|s| s.archive_days = days[at])
    }));

    let group = prefs.group(&page, "Sites That Never Sleep", "For chat, mail and anything else that must keep running in the background.");
    let add_current = gtk::Button::builder().label("Add Current Site").css_classes(["flat"]).build();
    group.set_header_suffix(Some(&add_current));
    let add = adw::EntryRow::builder().title("Add a site, such as mail.example.com").show_apply_button(true).build();
    group.add(&add);
    let list = Removable::new(
        &group,
        "No sites yet",
        clone!(
            #[weak]
            app,
            #[upgrade_or_default]
            move || app.settings.borrow().never_sleep.iter().map(|site| (site.clone(), String::new(), site.clone())).collect()
        ),
        clone!(
            #[weak]
            app,
            move |site| app.change(|s| {
                s.never_sleep.remove(site);
            })
        ),
    );
    let add_site = clone!(
        #[weak]
        prefs,
        #[upgrade_or]
        false,
        move |text: &str| match host_of(text) {
            Some(host) => {
                prefs.app.change(|s| {
                    s.never_sleep.insert(host);
                });
                list.refresh();
                true
            }
            None => {
                prefs.toast("That is not the name of a site");
                false
            }
        }
    );
    add.connect_apply({
        let add_site = add_site.clone();
        move |add| {
            if add_site(&add.text()) {
                add.set_text("");
            }
        }
    });
    add_current.connect_clicked(clone!(
        #[weak]
        prefs,
        move |_| match current_address(&prefs.app) {
            Some(address) => {
                add_site(&address);
            }
            None => prefs.toast("The tab in front has no web page"),
        }
    ));

    let group = prefs.group(&page, "Picture-in-Picture", "");
    group.add(&switch(
        app,
        "Pop out playing videos",
        "A video playing with sound goes on in a small window when you switch to another tab, and comes back when you return",
        |s| s.pip_auto,
        |s, on| s.pip_auto = on,
    ));

    let group = prefs.group(
        &page,
        "Mouse Gestures",
        "Hold the right mouse button over a page and draw a shape. A right click without moving opens the menu as ever.",
    );
    let gestures = adw::ExpanderRow::builder().title("Mouse gestures").show_enable_switch(true).expanded(true).build();
    gestures.set_enable_expansion(settings.mouse_gestures);
    gestures.connect_enable_expansion_notify(clone!(
        #[weak]
        app,
        move |row| app.change(|s| s.mouse_gestures = row.enables_expansion())
    ));
    for (shape, gesture) in crate::gestures::GESTURES {
        let row = adw::ActionRow::builder().title(gesture.label()).build();
        if gesture.action().is_none() {
            row.set_subtitle("Start on a link");
        }
        row.add_suffix(&gtk::Label::builder().label(crate::gestures::arrows(shape)).css_classes(["keycap"]).build());
        gestures.add_row(&row);
    }
    group.add(&gestures);
    page
}

fn default_browser_row(prefs: &Rc<Prefs>) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title("Checking…").build();
    let button = gtk::Button::builder().label("Make Default").valign(gtk::Align::Center).css_classes(["suggested-action"]).visible(false).build();
    let done = gtk::Image::builder().icon_name("object-select-symbolic").css_classes(["accent"]).visible(false).build();
    row.add_suffix(&done);
    row.add_suffix(&button);
    let show = clone!(
        #[weak]
        row,
        #[weak]
        button,
        #[weak]
        done,
        move |is_default: bool| {
            row.set_title(if is_default { "R3DBrowser is your default browser" } else { "R3DBrowser is not your default browser" });
            row.set_subtitle(if is_default { "Links in other programs open here" } else { "Links in other programs open somewhere else" });
            button.set_visible(!is_default);
            button.set_sensitive(true);
            done.set_visible(is_default);
        }
    );
    glib::spawn_future_local({
        let show = show.clone();
        async move { show(gio::spawn_blocking(default_browser::is_default).await.unwrap_or(false)) }
    });
    button.connect_clicked(clone!(
        #[weak]
        prefs,
        move |button| {
            button.set_sensitive(false);
            let show = show.clone();
            glib::spawn_future_local(async move {
                let (data, system) = (glib::user_data_dir(), glib::system_data_dirs());
                let made = gio::spawn_blocking(move || default_browser::make_default(&data, &system, include_bytes!("../data/logo.png")));
                match made.await.unwrap_or_else(|_| Err("it stopped unexpectedly".into())) {
                    Ok(()) => {
                        show(true);
                        prefs.toast("R3DBrowser is now your default browser");
                    }
                    Err(why) => {
                        show(false);
                        prefs.toast(&format!("Could not make R3DBrowser the default browser: {why}"));
                    }
                }
            });
        }
    ));
    row
}

/// Where downloads go unless the user is asked.
pub fn download_folder(settings: &Settings) -> PathBuf {
    if settings.download_dir.is_empty() {
        glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(glib::home_dir)
    } else {
        PathBuf::from(&settings.download_dir)
    }
}

/// Gives a download its place: in the downloads folder, or wherever the user says when asked.
pub fn decide_destination(browser: &Rc<Browser>, download: &webkit6::Download, suggested: &str) {
    let settings = browser.app.settings.borrow();
    let folder = download_folder(&settings);
    if !settings.ask_where_to_save {
        let _ = std::fs::create_dir_all(&folder);
        download.set_destination(&crate::browser::free_path(&folder, suggested).to_string_lossy());
        return;
    }
    let name = crate::browser::safe_name(suggested);
    let dialog = gtk::FileDialog::builder().title("Save File").initial_folder(&gio::File::for_path(folder)).initial_name(name).build();
    let (download, window) = (download.clone(), browser.window.clone());
    glib::spawn_future_local(async move {
        match dialog.save_future(Some(&window)).await.ok().and_then(|file| file.path()) {
            Some(path) => {
                download.set_allow_overwrite(true); // The dialog has asked already.
                download.set_destination(&path.to_string_lossy());
            }
            None => download.cancel(),
        }
    });
}

// ---- Appearance ----

fn appearance(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();
    let settings = app.settings.borrow().clone();

    let group = prefs.group(&page, "Theme", "");
    let themes = gtk::Box::builder().spacing(12).homogeneous(true).build();
    let mut first: Option<gtk::ToggleButton> = None;
    for (scheme, label, class) in [(Scheme::Dark, "Dark", "dark"), (Scheme::Light, "Light", "light"), (Scheme::System, "Follow System", "system")] {
        let preview = gtk::Box::builder().css_classes(["theme-preview", class]).height_request(64).build();
        preview.append(&gtk::Box::builder().css_classes(["bar"]).hexpand(true).valign(gtk::Align::Start).height_request(14).build());
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
        content.append(&preview);
        content.append(&gtk::Label::new(Some(label)));
        let button = gtk::ToggleButton::builder().child(&content).active(settings.scheme == scheme).css_classes(["theme"]).build();
        match &first {
            Some(first) => button.set_group(Some(first)),
            None => first = Some(button.clone()),
        }
        button.connect_toggled(clone!(
            #[weak]
            app,
            move |button| {
                if button.is_active() {
                    app.change(|s| s.scheme = scheme);
                }
            }
        ));
        themes.append(&button);
    }
    group.add(&themes);
    let group = prefs.group(&page, "Pages", "");
    let choices: Vec<&str> = crate::dark::CHOICES.iter().map(|c| c.0).collect();
    let chosen = crate::dark::CHOICES.iter().position(|c| c.1 == settings.dark_pages).unwrap_or_default();
    group.add(&choice(
        "Dark pages",
        "Light sites are shown dark. Ctrl+Alt+D turns it off on one site",
        &choices,
        chosen,
        clone!(
            #[weak]
            app,
            move |at| app.change(|s| s.dark_pages = crate::dark::CHOICES[at].1)
        ),
    ));

    let group = prefs.group(&page, "Accent Colour", "");
    let swatches = gtk::Box::builder().spacing(10).valign(gtk::Align::Center).margin_top(10).margin_bottom(10).build();
    let hue = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 359.0, 1.0);
    hue.set_value(settings.accent_hue as f64);
    hue.set_hexpand(true);
    hue.add_css_class("hue");
    // The wheel over the slider scrolls the page like anywhere else, instead of changing the colour.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    wheel.connect_scroll(clone!(
        #[weak]
        hue,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, _, dy| {
            let scrolled = hue.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>();
            if let Some(page) = scrolled.map(|s| s.vadjustment()) {
                page.set_value(page.value() + dy * page.step_increment().max(40.0));
            }
            glib::Propagation::Stop
        }
    ));
    hue.add_controller(wheel);
    // Their colours cannot come from the palette: each shows a hue other than the current one.
    let colours = gtk::CssProvider::new();
    let css: String = ACCENTS.iter().map(|(_, hue)| format!("button.swatch.hue-{hue} {{ background-color: oklch(0.6 0.19 {hue}); }}\n")).collect();
    colours.load_from_string(&css);
    gtk::style_context_add_provider_for_display(&gdk::Display::default().expect("no display"), &colours, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    let buttons: Rc<Vec<(u16, gtk::ToggleButton)>> = Rc::new(
        ACCENTS
            .iter()
            .map(|(name, hue)| {
                let button = gtk::ToggleButton::builder().tooltip_text(*name).css_classes(["swatch", &format!("hue-{hue}")]).build();
                button.set_child(Some(&gtk::Image::from_icon_name("object-select-symbolic")));
                swatches.append(&button);
                (*hue, button)
            })
            .collect(),
    );
    // Set while the controls are made to match the setting, so that they do not change it back.
    let syncing = Rc::new(Cell::new(false));
    let sync = clone!(
        #[weak]
        app,
        #[weak]
        hue,
        #[strong]
        buttons,
        #[strong]
        syncing,
        move || {
            syncing.set(true);
            let now = app.settings.borrow().accent_hue;
            buttons.iter().for_each(|(hue, button)| button.set_active(*hue == now));
            hue.set_value(now as f64);
            syncing.set(false);
        }
    );
    sync();
    for (colour, button) in buttons.iter() {
        let colour = *colour;
        button.connect_toggled(clone!(
            #[weak]
            app,
            #[strong]
            syncing,
            #[strong]
            sync,
            move |_| {
                if !syncing.get() {
                    app.change(|s| s.accent_hue = colour);
                    sync();
                }
            }
        ));
    }
    // Dragging the slider recolours everything as it moves, but not more often than the screen
    // can show, and the settings file is not rewritten for every step in between.
    let pending: Rc<Cell<Option<glib::SourceId>>> = Rc::default();
    hue.connect_value_changed(clone!(
        #[weak]
        app,
        #[strong]
        sync,
        move |hue| {
            if syncing.get() {
                return;
            }
            if let Some(timer) = pending.take() {
                timer.remove();
            }
            let (value, pending_done, sync) = (hue.value() as u16, pending.clone(), sync.clone());
            pending.set(Some(glib::timeout_add_local_once(Duration::from_millis(30), move || {
                pending_done.take();
                app.change(|s| s.accent_hue = value);
                sync();
            })));
        }
    ));
    let presets = adw::ActionRow::builder().title("Colour").build();
    presets.add_suffix(&swatches);
    group.add(&presets);
    let custom = adw::ActionRow::builder().title("Any colour").build();
    custom.add_suffix(&hue);
    group.add(&custom);

    let group = prefs.group(&page, "Layout", "");
    group.add(&switch(app, "Vertical tabs", "Tabs in a list at the side instead of a strip on top", |s| s.vertical_tabs, |s, on| s.vertical_tabs = on));
    group.add(&switch(app, "Compact toolbar", "Smaller buttons and less space around them", |s| s.compact, |s, on| s.compact = on));

    let group = prefs.group(&page, "Text on Pages", "");
    group.add(&number("Font size", "For pages that do not choose one. Most browsers use 16", (9.0, 40.0), settings.font_size as f64, {
        let app = app.clone();
        move |size| app.change(|s| s.font_size = size as u32)
    }));
    group.add(&number("Smallest font size", "No page shows text smaller than this. 0 for no limit", (0.0, 24.0), settings.min_font_size as f64, {
        let app = app.clone();
        move |size| app.change(|s| s.min_font_size = size as u32)
    }));
    let sizes = crate::browser::READER_SIZES;
    group.add(&number("Reader view text size", "In percent. The A− and A+ buttons of reader view change it too", (sizes.0 as f64, sizes.1 as f64), settings.reader_text_size.clamp(sizes.0, sizes.1) as f64, {
        let app = app.clone();
        move |size| app.change(|s| s.reader_text_size = size as u32)
    }));
    group.add(&switch(app, "Check spelling", "Of what you type, in the languages your system is set to", |s| s.spell_check, |s, on| s.spell_check = on));
    page
}

// ---- Agents and About ----

fn agents(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();
    let about = "Programs like Claude Code and Codex can open pages here, read them and click for you. \
                 They use the sites you are signed in to, only in tabs they open or you share with them. \
                 They never see saved passwords or private windows.";
    let group = prefs.group(&page, "AI Agents", about);
    group.add(&switch(app, "Allow agents", "Any program running under your account can connect while this is on", |s| s.agent_control, |s, on| {
        s.agent_control = on;
        s.agent_search &= on;
    }));
    group.add(&switch(app, "Search history and bookmarks", "Agents can look up addresses and titles you have visited", |s| s.agent_search, |s, on| s.agent_search = on));

    let group = prefs.group(&page, "Connect an Agent", "Run one of these once in a terminal.");
    let program = std::env::current_exe().unwrap_or_default();
    let program = gtk::glib::shell_quote(&program).to_string_lossy().into_owned();
    for (name, command) in [
        ("Claude Code", format!("claude mcp add r3dbrowser -- {program} --mcp")),
        ("Codex", format!("codex mcp add r3dbrowser -- {program} --mcp")),
    ] {
        let row = adw::ActionRow::builder().title(name).subtitle(&command).subtitle_selectable(true).use_markup(false).build();
        let copy = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copy").valign(gtk::Align::Center).css_classes(["flat"]).build();
        copy.connect_clicked(clone!(
            #[weak]
            prefs,
            move |button| {
                button.clipboard().set_text(&command);
                prefs.toast("Copied");
            }
        ));
        row.add_suffix(&copy);
        group.add(&row);
    }
    page
}

fn about(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();
    let group = prefs.group(&page, "", "");
    let top = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(12).margin_bottom(6).build();
    top.append(&gtk::Image::builder().paintable(&app.logo).pixel_size(112).build());
    top.append(&gtk::Label::builder().label("R3DBrowser").css_classes(["title-1"]).margin_top(8).build());
    let version = gtk::Label::builder().label(concat!("Version ", env!("CARGO_PKG_VERSION"))).selectable(true).css_classes(["dim-label"]).build();
    top.append(&version);
    top.append(&gtk::Label::builder().label("A fast, light web browser. WebKit inside, never Chromium.").wrap(true).ellipsize(pango::EllipsizeMode::None).build());
    group.add(&top);

    // A copy from a package has nothing to switch: it never checks by itself.
    let packaged = crate::update::packaged();
    let group = prefs.group(&page, "Updates", if packaged { "Your package manager updates this copy of R3DBrowser" } else { "" });
    if !packaged {
        group.add(&switch(app, "Update automatically", "New versions are fetched in the background and used at the next start", |s| s.auto_update, |s, on| s.auto_update = on));
    }
    let check = adw::ActionRow::builder().title("Check for updates now").activatable(true).build();
    check.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    check.connect_activated(clone!(
        #[weak]
        app,
        move |_| {
            let _ = WidgetExt::activate_action(&app.front().window, "win.check-for-updates", None);
        }
    ));
    group.add(&check);
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_sites_and_homepages() {
        for (typed, host) in [
            ("mail.example.com", Some("mail.example.com")),
            (" https://Mail.Example.com:8443/inbox?x=1 ", Some("mail.example.com")),
            ("localhost:3000", Some("localhost")),
            ("exam ple.com", None),
            ("example", None),
            (".example.com", None),
            ("", None),
        ] {
            assert_eq!(host_of(typed).as_deref(), host, "{typed}");
        }
        for (typed, address) in [
            ("", Some("")),
            ("example.com/start", Some("https://example.com/start")),
            ("http://localhost:3000/", Some("http://localhost:3000/")),
            ("about:blank", Some("about:blank")),
            ("two words", None),
            ("https://a.test/two words", None),
        ] {
            assert_eq!(homepage_address(typed).as_deref(), address, "{typed}");
        }
    }

    const PAGE: &str = r#"<!doctype html><title>Shop</title><div id="sponsor">ad</div><p>Text</p>"#;

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..300 {
            if done() {
                return;
            }
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for: {what}");
    }

    /// The row with this title on a page of the settings window.
    fn row<T: IsA<gtk::Widget>>(prefs: &Prefs, page: &str, title: &str) -> T {
        let mut found = None;
        walk(&prefs.stack.child_by_name(page).unwrap(), &mut |widget| {
            if widget.downcast_ref::<adw::PreferencesRow>().is_some_and(|row| row.title() == title) {
                found = widget.clone().downcast::<T>().ok();
            }
            true
        });
        found.unwrap_or_else(|| panic!("no row called {title} on the {page} page"))
    }

    fn shown_pages(prefs: &Prefs) -> Vec<String> {
        let mut names = Vec::new();
        let mut row = prefs.sidebar.first_child();
        while let Some(entry) = row {
            if entry.is_visible() {
                names.push(entry.widget_name().to_string());
            }
            row = entry.next_sibling();
        }
        names
    }

    /// Drives the real window: `scripts/headless.sh 180 cargo test settings_take -- --ignored`.
    #[gtk::test]
    #[ignore]
    fn settings_take_effect_and_passwords_round_trip() {
        use crate::blocker::{Blocker, LISTS};
        use crate::passwords::{self, Entry};
        use crate::shortcuts::{self, Accel};
        let env = |name: &str| std::env::var(name).unwrap_or_default();
        assert_eq!(env("SECRET_BACKEND"), "file", "refusing to touch a real keyring");
        assert!(env("XDG_CONFIG_HOME").contains("r3dbrowser-test"), "refusing to touch the real desktop settings");
        let data = tempfile::tempdir().unwrap();
        // Programs started from here, such as xdg-settings, must not find the real home either.
        unsafe { std::env::set_var("HOME", data.path().join("home")) };
        adw::init().unwrap();
        // Its own name: the other window test registers a nameless application in this process.
        let gtk_app = adw::Application::builder().application_id("com.r3dwolfie.r3dbrowser.SettingsTest").flags(gio::ApplicationFlags::NON_UNIQUE).build();
        gtk_app.register(gio::Cancellable::NONE).unwrap();

        let server = soup::Server::builder().build();
        server.add_handler(None, |_, message, path, _| {
            let (kind, body) = match path {
                "/file" => {
                    message.response_headers().unwrap().append("Content-Disposition", "attachment; filename=\"report.txt\"");
                    ("text/plain", "the report")
                }
                "/list.txt" => ("text/plain", "###sponsor\n"),
                "/bad.txt" => return message.set_status(404, None),
                _ => ("text/html", PAGE),
            };
            message.set_status(200, None);
            message.set_response(Some(kind), soup::MemoryUse::Copy, body.as_bytes());
        });
        server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
        let base = format!("http://127.0.0.1:{}", server.uris()[0].port());

        glib::MainContext::default().block_on(async {
            let dir = data.path().to_path_buf();
            // No built-in lists, so that nothing is fetched from the internet.
            let off: Vec<&str> = LISTS.iter().map(|l| l.2).collect();
            std::fs::write(dir.join("settings.json"), serde_json::json!({ "disabled_lists": off }).to_string()).unwrap();
            Blocker::new(dir.join("filters")).install(vec!["/no-such-ad/*$image\n".into()]).await.unwrap();
            let app = App::new(&gtk_app, &dir);
            let browser = app.front();
            browser.window.present();
            until("the browser to be ready", || app.ready.get()).await;
            let on_disk = || Settings::load(&dir.join("settings.json"));
            let js = async |script: &str| {
                let view = app.front().current_view().unwrap();
                view.evaluate_javascript_future(script, None, None).await.unwrap().to_str().to_string()
            };

            // The window, its pages and its search.
            app.store.set_unblocked("ads.test", true).unwrap();
            let prefs = open(&browser, "passwords");
            assert_eq!(prefs.stack.visible_child_name().as_deref(), Some("passwords"));
            assert!(Rc::ptr_eq(&open(&browser, "general"), &prefs), "a second settings window opened");
            let all = ["general", "appearance", "shortcuts", "privacy", "passwords", "sync", "extensions", "apps", "agents", "about"];

            // Turning agents off also takes back their access to history.
            app.change(|s| s.agent_search = true);
            let allow = row::<adw::SwitchRow>(&prefs, "agents", "Allow agents");
            allow.set_active(true);
            assert!(app.settings.borrow().agent_control);
            allow.set_active(false);
            assert!(!app.settings.borrow().agent_control && !app.settings.borrow().agent_search);
            assert_eq!(shown_pages(&prefs), all);
            for page in all {
                prefs.show_page(page);
                assert_eq!(prefs.stack.visible_child_name().as_deref(), Some(page));
            }
            prefs.search("cookies follow");
            assert_eq!(shown_pages(&prefs), ["privacy"]);
            assert_eq!(prefs.stack.visible_child_name().as_deref(), Some("privacy"));
            assert!(!row::<adw::SwitchRow>(&prefs, "privacy", "Block ads and trackers").is_mapped());
            assert!(row::<adw::SwitchRow>(&prefs, "privacy", "Block cookies that follow you").is_mapped());
            prefs.search("reject cookie");
            assert_eq!(shown_pages(&prefs), ["privacy"]);
            assert!(row::<adw::SwitchRow>(&prefs, "privacy", "Reject cookie pop-ups").is_mapped());
            assert!(!row::<adw::SwitchRow>(&prefs, "privacy", "Block ads and trackers").is_mapped());
            prefs.search("zoom");
            assert_eq!(shown_pages(&prefs), ["general", "shortcuts"]);
            prefs.search("no such setting");
            assert_eq!(prefs.stack.visible_child_name().as_deref(), Some("nothing"));
            prefs.search("");
            assert_eq!(shown_pages(&prefs), all);

            // Switches and numbers act at once, in every window, and are saved.
            let second = app.open_window(false);
            let compact = row::<adw::SwitchRow>(&prefs, "appearance", "Compact toolbar");
            compact.set_active(true);
            assert!(browser.window.has_css_class("compact") && second.window.has_css_class("compact"));
            assert!(on_disk().compact);
            assert!(app.open_window(true).window.has_css_class("compact"), "a new window ignores the settings");
            compact.set_active(false);
            assert!(!second.window.has_css_class("compact") && !on_disk().compact);
            second.window.close();

            row::<adw::SpinRow>(&prefs, "appearance", "Font size").set_value(21.0);
            row::<adw::SpinRow>(&prefs, "appearance", "Smallest font size").set_value(12.0);
            assert_eq!((app.web_settings.default_font_size(), app.web_settings.minimum_font_size()), (21, 12));
            app.change(|s| s.scheme = Scheme::Light);
            assert!(!adw::StyleManager::default().is_dark());
            app.change(|s| s.scheme = Scheme::Dark);
            assert!(adw::StyleManager::default().is_dark());

            let cookies = browser.session.cookie_manager().unwrap();
            assert_eq!(cookies.accept_policy_future().await.unwrap(), webkit6::CookieAcceptPolicy::NoThirdParty);
            row::<adw::SwitchRow>(&prefs, "privacy", "Block cookies that follow you").set_active(false);
            assert_eq!(cookies.accept_policy_future().await.unwrap(), webkit6::CookieAcceptPolicy::Always);

            // Shortcuts reach GTK, and a moved one leaves its old action.
            app.change(|s| shortcuts::assign(s, "pin-tab", None, &Accel::parse("<Ctrl>t").unwrap()));
            assert_eq!(gtk_app.accels_for_action("win.pin-tab"), ["<Control>t"]);
            assert!(gtk_app.accels_for_action("win.new-tab").is_empty());
            assert_eq!(gtk_app.accels_for_action("win.settings"), ["<Control>comma"]);
            app.change(|s| s.keys.clear());
            assert_eq!(gtk_app.accels_for_action("win.new-tab"), ["<Control>t"]);

            // The homepage, typed without "https://", and new tabs that open it.
            let home = row::<adw::EntryRow>(&prefs, "general", "Homepage address");
            home.set_text("two words");
            home.emit_by_name::<()>("apply", &[]);
            assert_eq!(app.settings.borrow().homepage, "");
            home.set_text(&format!("{base}/home"));
            home.emit_by_name::<()>("apply", &[]);
            assert_eq!(on_disk().homepage, format!("{base}/home"));
            row::<adw::SwitchRow>(&prefs, "general", "Open the homepage in new tabs").set_active(true);
            browser.new_tab();
            until("the homepage in the new tab", || browser.current_view().is_some_and(|v| !v.is_loading() && v.uri().is_some_and(|u| u.ends_with("/home")))).await;

            // The default zoom reaches open pages.
            row::<adw::ComboRow>(&prefs, "general", "Default zoom").set_selected(8); // 150%
            assert_eq!(app.settings.borrow().zoom, 1.5);
            assert_eq!(browser.current_view().unwrap().zoom_level(), 1.5);

            // A site on the list stays awake when everything else would sleep.
            let never = row::<adw::EntryRow>(&prefs, "general", "Add a site, such as mail.example.com");
            never.set_text(&format!("{base}/inbox"));
            never.emit_by_name::<()>("apply", &[]);
            assert!(app.settings.borrow().never_sleep.contains("127.0.0.1"));
            // Lists can be emptied again with the button on each row.
            let remove = |page: &str, title: &str| {
                let mut button = None;
                walk(row::<adw::ActionRow>(&prefs, page, title).upcast_ref(), &mut |widget| {
                    button = button.take().or(widget.clone().downcast::<gtk::Button>().ok());
                    true
                });
                button.expect("a row without a remove button").emit_clicked();
            };
            remove("general", "127.0.0.1");
            assert!(app.settings.borrow().never_sleep.is_empty());
            row::<adw::ActionRow>(&prefs, "general", "No sites yet");
            remove("privacy", "ads.test");
            assert!(!app.store.is_unblocked("ads.test"));
            never.set_text("127.0.0.1");
            never.emit_by_name::<()>("apply", &[]);
            row::<adw::SwitchRow>(&prefs, "general", "Open the homepage in new tabs").set_active(false);
            browser.new_tab();
            let loaded = browser.loaded_tabs();
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert_eq!(browser.loaded_tabs(), loaded, "a tab of a site that never sleeps was unloaded");
            app.change(|s| s.never_sleep.clear());
            browser.sleep_idle_tabs(Duration::ZERO, Duration::ZERO);
            assert_eq!(browser.loaded_tabs(), loaded - 1);

            // Downloads go to the chosen folder.
            let downloads = dir.join("my downloads");
            app.change(|s| s.download_dir = downloads.to_str().unwrap().into());
            browser.navigate(&format!("{base}/file"));
            until("the download", || std::fs::read(downloads.join("report.txt")).is_ok_and(|f| f == b"the report")).await;

            // A list added by address is used; one that cannot be fetched is named, and harms nothing.
            browser.navigate(&format!("{base}/shop"));
            until("the shop", || browser.current_view().is_some_and(|v| !v.is_loading() && v.uri().is_some_and(|u| u.ends_with("/shop")))).await;
            assert_eq!(js("getComputedStyle(sponsor).display").await, "block");
            let add = row::<adw::EntryRow>(&prefs, "privacy", "Add a list by its address");
            add.set_text("not an address");
            add.emit_by_name::<()>("apply", &[]);
            assert!(app.settings.borrow().custom_lists.is_empty());
            for list in ["list.txt", "bad.txt"] {
                add.set_text(&format!("{base}/{list}"));
                add.emit_by_name::<()>("apply", &[]);
            }
            assert_eq!(on_disk().custom_lists, [format!("{base}/list.txt"), format!("{base}/bad.txt")]);
            let bad = format!("{base}/bad.txt");
            until("the lists to be fetched", || app.blocker.failed.borrow().iter().any(|f| f.0 == bad)).await;
            until("the page to lose its ad", || browser.current_view().is_some_and(|v| !v.is_loading())).await;
            browser.current_view().unwrap().reload();
            glib::timeout_future(Duration::from_millis(300)).await;
            until("the reload", || browser.current_view().is_some_and(|v| !v.is_loading())).await;
            assert_eq!(js("getComputedStyle(sponsor).display").await, "none");
            until("the failed list to be marked", || row::<adw::ActionRow>(&prefs, "privacy", &bad).subtitle().is_some_and(|s| s.starts_with("Not in use"))).await;
            assert_eq!(row::<adw::ActionRow>(&prefs, "privacy", &format!("{base}/list.txt")).subtitle().as_deref(), Some("Your own list"));
            // Switching the blocker off shows the ad again without a restart.
            row::<adw::SwitchRow>(&prefs, "privacy", "Block ads and trackers").set_active(false);
            browser.current_view().unwrap().reload();
            glib::timeout_future(Duration::from_millis(300)).await;
            until("the reload", || browser.current_view().is_some_and(|v| !v.is_loading())).await;
            assert_eq!(js("getComputedStyle(sponsor).display").await, "block");

            // Clearing: history from the last hour and cookies go, bookmarks stay.
            assert!(app.store.recent(9).unwrap().iter().any(|p| p.url.contains("/shop")));
            let cookie = soup::Cookie::new("id", "1", "127.0.0.1", "/", 3600);
            cookies.add_cookie_future(&cookie).await.unwrap();
            let other = soup::Cookie::new("id", "2", "unvisited.test", "/", 3600);
            cookies.add_cookie_future(&other).await.unwrap();
            privacy::clear(&app, privacy::Clear { history: true, cookies: true, cache: true, seconds: Some(3600) }).await.unwrap();
            assert!(app.store.recent(9).unwrap().is_empty());
            let mut left = 1;
            for _ in 0..100 {
                left = cookies.cookies_future(&base).await.unwrap().len();
                if left == 0 {
                    break;
                }
                glib::timeout_future(Duration::from_millis(50)).await;
            }
            assert_eq!(left, 0, "the cookie is still there");
            assert_eq!(cookies.all_cookies_future().await.unwrap().len(), 1, "a site not visited in that hour keeps its cookie");
            privacy::clear(&app, privacy::Clear { history: false, cookies: true, cache: false, seconds: None }).await.unwrap();
            for _ in 0..100 {
                left = cookies.all_cookies_future().await.unwrap().len();
                if left == 0 {
                    break;
                }
                glib::timeout_future(Duration::from_millis(50)).await;
            }
            assert_eq!(left, 0, "clearing everything left a cookie");

            // Passwords, through the same code as the buttons, against libsecret's file backend.
            for left_over in passwords::list().await.unwrap() {
                passwords::delete(&left_over).await.unwrap();
            }
            let (_page, logins) = password_manager::manager(&prefs);
            // The file backend locks up when something is stored while something else is read.
            until("the cards and addresses to be read", || logins.wallet().loaded()).await;
            logins.reload().await;
            assert_eq!(logins.shown(), 0);
            let first = logins.store(None, "Shop.test/login", "me@shop.test", "kV7#mQ2$xL9@").await.unwrap();
            assert_eq!(first, Entry { origin: "https://shop.test".into(), username: "me@shop.test".into() });
            assert_eq!(logins.shown(), 1);
            let found = passwords::find("https://shop.test").await.unwrap();
            assert_eq!((found.len(), found[0].password.as_str()), (1, "kV7#mQ2$xL9@"));
            assert!(logins.store(None, "shop.test", "me@shop.test", "another").await.is_err(), "a second login for the same name");
            assert!(logins.store(None, "not a site", "me", "pw").await.is_err());
            assert!(logins.store(None, "shop.test", "other", "").await.is_err());
            assert_eq!(logins.shown(), 1);

            // Editing replaces: a new name does not leave the old login behind.
            let edited = logins.store(Some(&first), "shop.test", "me", "kV7#mQ2$xL9@").await.unwrap();
            assert_eq!(passwords::list().await.unwrap(), [edited.clone()]);
            logins.store(Some(&edited), "shop.test", "me", "123456").await.unwrap();
            assert_eq!(passwords::secret(&edited).await.unwrap().as_deref(), Some("123456"));
            logins.store(None, "http://other.test:8080", "me", "123456").await.unwrap();
            logins.store(None, "fine.test", "me", "correct horse battery staple").await.unwrap();
            assert_eq!(logins.shown(), 3);
            logins.check().await;
            let problems = logins.problems_for_test();
            assert_eq!(problems.len(), 2);
            assert!(problems[&edited].contains("most common") && problems[&edited].contains("Also the password for other.test:8080"));

            logins.search_for_test("OTHER");
            assert_eq!(logins.shown(), 1);
            logins.search_for_test("");

            // Export, delete everything, import: the same logins are back.
            let csv = logins.export_csv().await.unwrap();
            assert!(csv.contains("\"https://fine.test\",\"me\",\"correct horse battery staple\""));
            for entry in passwords::list().await.unwrap() {
                logins.delete(&entry).await;
            }
            assert_eq!(logins.shown(), 0);
            assert!(passwords::find("https://shop.test").await.unwrap().is_empty());
            assert_eq!(logins.import_csv(&csv).await.unwrap(), (3, 0));
            assert_eq!(logins.shown(), 3);
            assert_eq!(passwords::secret(&edited).await.unwrap().as_deref(), Some("123456"));
            for entry in passwords::list().await.unwrap() {
                passwords::delete(&entry).await.unwrap();
            }

            // A copied password says it is one, so clipboard managers leave it out of their history.
            let clipboard = browser.window.clipboard();
            password_manager::copy_secret(&clipboard, "s3cret");
            assert!(clipboard.formats().contain_mime_type("x-kde-passwordManagerHint"));
            assert_eq!(clipboard.read_text_future().await.unwrap().as_deref(), Some("s3cret"));

            // Becoming the default browser, in the throwaway profile only.
            let (data_home, logo) = (glib::user_data_dir(), include_bytes!("../data/logo.png"));
            assert!(data_home.starts_with(env("XDG_DATA_HOME")) && !env("XDG_DATA_HOME").is_empty());
            assert!(!gio::spawn_blocking(default_browser::is_default).await.unwrap());
            let home = data_home.clone();
            gio::spawn_blocking(move || default_browser::make_default(&home, &[], logo)).await.unwrap().unwrap();
            assert!(gio::spawn_blocking(default_browser::is_default).await.unwrap());
            let entry = std::fs::read_to_string(data_home.join("applications").join(default_browser::DESKTOP_FILE)).unwrap();
            assert!(entry.contains("x-scheme-handler/https;") && entry.contains("\nExec="));
            assert!(data_home.join("icons/hicolor/256x256/apps/com.r3dwolfie.r3dbrowser.png").exists());
            let mime = std::fs::read_to_string(std::path::Path::new(&env("XDG_CONFIG_HOME")).join("mimeapps.list")).unwrap();
            assert!(mime.contains("x-scheme-handler/https=com.r3dwolfie.r3dbrowser.desktop"));

            prefs.window.close();
            assert!(OPEN.with(|open| open.borrow().is_none()));
        });
    }
}
