//! The main menu, with its pages for history, bookmarks, tabs, tools and help.
//! Built anew each time it opens, so shortcuts, history and groups are always current. An entry
//! whose action this version does not have is left out.
use crate::palette::shortcut_label;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use r3dbrowser_core::groups::Group;
use r3dbrowser_core::store::Store;
use r3dbrowser_core::sync::devices::{Device, sendable};
use std::rc::Rc;

/// How many closed tabs, history entries and bookmarks a submenu lists.
const LISTED: usize = 12;

/// What the menu asks of a window of the browser, and has it do.
pub trait Host: Sized + 'static {
    /// Has the actions of the entries, each under its name. An entry without one is left out.
    fn window(&self) -> gtk::Window;
    /// The shortcuts of an action.
    fn keys(&self, action: &str) -> Vec<String>;
    fn is_private(&self) -> bool;
    /// The containers to open a tab in, and the way to manage them. `close` closes the menu.
    fn container_entries(self: &Rc<Self>, page: &gtk::Box, close: impl Fn() + Clone + 'static);
    /// Whether the page in front is one Kagi could read.
    fn can_summarize(&self) -> bool;
    /// Addresses and titles of closed tabs, the newest first.
    fn recently_closed(&self) -> Vec<(String, String)>;
    /// Opens one of those again, by its place among them.
    fn reopen(self: &Rc<Self>, index: usize);
    fn store(&self) -> &Store;
    /// What is open on the account's other computers: the name of each, and addresses and titles.
    fn other_devices(self: &Rc<Self>) -> Vec<(String, Vec<(String, String)>)>;
    /// Opens an address in a new tab in front.
    fn open_address(self: &Rc<Self>, address: &str);
    /// The groups of the workspace on screen, each with how many tabs it has.
    fn groups(&self) -> Vec<(Group, usize)>;
    fn show_group(&self, id: u32);
    fn edit_group(self: &Rc<Self>, id: u32);
    fn has_vertical_tabs(&self) -> bool;
    fn is_split(&self) -> bool;
    /// Address and title of the page in front.
    fn page_in_front(&self) -> Option<(String, String)>;
    /// The devices to send tabs to.
    fn send_targets(self: &Rc<Self>) -> Vec<Device>;
    fn send_to(self: &Rc<Self>, device: &str, tabs: Vec<(String, String)>);
    fn zoom_level(&self) -> f64;
    /// Makes the page larger or smaller by a factor, or with `None` as large as pages are.
    fn zoom(&self, factor: Option<f64>);
}

struct Menu<H: Host> {
    browser: Rc<H>,
    popover: gtk::Popover,
    stack: gtk::Stack,
}

fn button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).css_classes(["flat"]).build()
}

fn row(label: &str, hint: Option<&str>, arrow: bool) -> gtk::Button {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    let text = gtk::Label::builder()
        .label(label)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(36)
        .build();
    line.append(&text);
    if let Some(hint) = hint {
        line.append(&gtk::Label::builder().label(hint).css_classes(["key-hint"]).build());
    }
    if arrow {
        line.append(&gtk::Image::from_icon_name("go-next-symbolic"));
    }
    gtk::Button::builder().child(&line).css_classes(["flat", "menu-item"]).build()
}

fn separator(page: &gtk::Box) {
    page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
}

fn caption(page: &gtk::Box, text: &str) {
    page.append(&gtk::Label::builder().label(text).xalign(0.0).css_classes(["menu-caption"]).build());
}

impl<H: Host> Menu<H> {
    fn page(&self, name: &str, title: Option<&str>) -> gtk::Box {
        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["menu-page"]).build();
        if let Some(title) = title {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            line.append(&gtk::Image::from_icon_name("go-previous-symbolic"));
            line.append(&gtk::Label::builder().label(title).css_classes(["heading"]).build());
            let back = gtk::Button::builder().child(&line).css_classes(["flat", "menu-item", "menu-back"]).build();
            let stack = self.stack.clone();
            back.connect_clicked(move |_| stack.set_visible_child_name("main"));
            page.append(&back);
            separator(&page);
        }
        self.stack.add_named(&page, Some(name));
        page
    }

    /// An entry for an action, with its shortcut; nothing if the window has no such action.
    fn action(&self, page: &gtk::Box, label: &str, action: &str) {
        let window = self.browser.window();
        // The window of the browser is a map of its actions.
        if window.dynamic_cast_ref::<gio::ActionMap>().is_none_or(|map| map.lookup_action(action).is_none()) {
            return;
        }
        let keys = self.browser.keys(action);
        let hint = keys.first().and_then(|k| shortcut_label(k));
        let button = row(label, hint.as_deref(), false);
        let (popover, window, action) = (self.popover.clone(), window.downgrade(), action.to_string());
        button.connect_clicked(move |_| {
            popover.popdown();
            let (window, action) = (window.clone(), format!("win.{action}"));
            let run = move || {
                if let Some(window) = window.upgrade() {
                    let _ = WidgetExt::activate_action(&window, &action, None);
                }
            };
            // On Windows the closing menu still gives the keyboard back to the page, and what the
            // command opens meanwhile would not hear Escape.
            if cfg!(windows) { drop(glib::idle_add_local_once(run)) } else { run() }
        });
        page.append(&button);
    }

    fn submenu(&self, page: &gtk::Box, label: &str, name: &str) {
        let button = row(label, None, true);
        let (stack, name) = (self.stack.clone(), name.to_string());
        button.connect_clicked(move |_| stack.set_visible_child_name(&name));
        page.append(&button);
    }

    /// An entry that opens a page in a new tab.
    fn link(&self, page: &gtk::Box, title: &str, url: &str) {
        let button = row(if title.trim().is_empty() { url } else { title }, None, false);
        button.set_tooltip_text(Some(url));
        let (popover, url) = (self.popover.clone(), url.to_string());
        button.connect_clicked(clone!(
            #[weak(rename_to = browser)]
            self.browser,
            move |_| {
                popover.popdown();
                browser.open_address(&url);
            }
        ));
        page.append(&button);
    }

    fn fill(&self) {
        let main = self.page("main", None);
        for (label, action) in
            [("New Tab", "new-tab"), ("New Window", "new-window"), ("New Private Window", "new-private-window")]
        {
            self.action(&main, label, action);
        }
        if !self.browser.is_private() {
            self.submenu(&main, "New Container Tab", "containers");
            let containers = self.page("containers", Some("New Container Tab"));
            let popover = self.popover.clone();
            self.browser.container_entries(&containers, move || popover.popdown());
        }
        separator(&main);
        self.submenu(&main, "History", "history");
        self.submenu(&main, "Bookmarks", "bookmarks");
        self.submenu(&main, "Tabs", "groups");
        self.action(&main, "Downloads", "downloads");
        self.action(&main, "Passwords", "passwords");
        self.action(&main, "Extensions and Themes", "extensions");
        self.action(&main, "Sync", "sync");
        separator(&main);
        self.action(&main, "Print…", "print");
        self.action(&main, "Save as PDF…", "save-pdf");
        self.action(&main, "Save Page As…", "save-page");
        self.action(&main, "Screenshot of Whole Page", "screenshot");
        // Nothing done in a private window is written to disk.
        if !self.browser.is_private() {
            self.action(&main, "Install as App…", "install-app");
        }
        self.sending(&main);
        self.action(&main, "Find in Page…", "find");
        self.action(&main, "Reader View", "reader-view");
        self.action(&main, "Translate Page", "translate-page");
        // Only where Kagi could read the page: not for one on this computer or the local network.
        if self.browser.can_summarize() {
            self.action(&main, "Summarize with Kagi", "summarize-kagi");
        }
        self.zoom(&main);
        separator(&main);
        self.action(&main, "Command Palette", "command-palette");
        self.action(&main, "Settings", "settings");
        self.submenu(&main, "More Tools", "tools");
        self.submenu(&main, "Help", "help");
        separator(&main);
        self.action(&main, "Quit", "quit");

        let history = self.page("history", Some("History"));
        self.action(&history, "Show All History", "history");
        self.action(&history, "Reopen Closed Tab", "reopen-tab");
        // Not in a private window, which is shown nothing of what was open before.
        if !self.browser.is_private() {
            self.action(&history, "Archived Tabs", "archived-tabs");
        }
        let closed = self.browser.recently_closed();
        if !closed.is_empty() {
            separator(&history);
            caption(&history, "Recently closed tabs");
        }
        for (index, (url, title)) in closed.iter().enumerate().take(LISTED) {
            let button = row(if title.is_empty() { url } else { title }, None, false);
            button.set_tooltip_text(Some(url));
            let popover = self.popover.clone();
            button.connect_clicked(clone!(
                #[weak(rename_to = browser)]
                self.browser,
                move |_| {
                    popover.popdown();
                    browser.reopen(index);
                }
            ));
            history.append(&button);
        }
        // Nothing is recorded in a private window, and what was before is not shown in one.
        let recent = if self.browser.is_private() { vec![] } else { self.browser.store().recent(LISTED).unwrap_or_default() };
        if !recent.is_empty() {
            separator(&history);
            caption(&history, "Recent pages");
        }
        for visit in &recent {
            self.link(&history, &visit.title, &visit.url);
        }

        // What is open on the account's other computers, as of the last sync. Not in a private window.
        let devices = if self.browser.is_private() { vec![] } else { self.browser.other_devices() };
        if !devices.is_empty() {
            separator(&history);
            self.submenu(&history, "Tabs From Other Devices", "other-tabs");
            let page = self.page("other-tabs", Some("Tabs From Other Devices"));
            for (name, tabs) in &devices {
                caption(&page, name);
                for (url, title) in tabs.iter().take(LISTED) {
                    self.link(&page, title, url);
                }
            }
        }

        let bookmarks = self.page("bookmarks", Some("Bookmarks"));
        self.action(&bookmarks, "Bookmark This Page", "bookmark");
        self.action(&bookmarks, "Show All Bookmarks", "bookmarks");
        let marks = self.browser.store().bookmarks("").unwrap_or_default();
        if !marks.is_empty() {
            separator(&bookmarks);
        }
        for mark in marks.iter().take(LISTED) {
            self.link(&bookmarks, &mark.title, &mark.url);
        }

        let groups = self.page("groups", Some("Tabs"));
        self.action(&groups, "Add This Tab to New Group", "new-group");
        self.action(&groups, "Tab Overview", "tab-overview");
        self.action(&groups, "Close Duplicate Tabs", "close-duplicate-tabs");
        if !self.browser.is_private() {
            self.action(&groups, "New Workspace", "new-workspace");
        }
        let all = self.browser.groups();
        if !all.is_empty() {
            separator(&groups);
        }
        for (group, count) in all {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.append(&gtk::Box::builder().valign(gtk::Align::Center).css_classes(["group-dot".to_string(), group.class()]).build());
            line.append(&gtk::Label::builder().label(group.label()).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::End).build());
            line.append(&gtk::Label::builder().label(count.to_string()).css_classes(["key-hint"]).build());
            let show = gtk::Button::builder().child(&line).hexpand(true).css_classes(["flat", "menu-item"]).build();
            let edit = button("document-edit-symbolic", "Rename, recolour or dissolve");
            let popover = self.popover.clone();
            show.connect_clicked(clone!(
                #[weak(rename_to = browser)]
                self.browser,
                move |_| {
                    popover.popdown();
                    browser.show_group(group.id);
                }
            ));
            let popover = self.popover.clone();
            edit.connect_clicked(clone!(
                #[weak(rename_to = browser)]
                self.browser,
                move |_| {
                    popover.popdown();
                    browser.edit_group(group.id);
                }
            ));
            let both = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            both.append(&show);
            both.append(&edit);
            groups.append(&both);
        }

        let tools = self.page("tools", Some("More Tools"));
        let vertical = self.browser.has_vertical_tabs();
        self.action(&tools, if vertical { "Use Horizontal Tabs" } else { "Use Vertical Tabs" }, "vertical-tabs");
        let split = self.browser.is_split();
        self.action(&tools, if split { "Close Split View" } else { "Split View" }, "split-view");
        self.action(&tools, "Picture-in-Picture", "picture-in-picture");
        self.action(&tools, "Task Manager", "task-manager");
        self.action(&tools, "Developer Tools", "inspect");
        separator(&tools);
        self.action(&tools, "Import from Another Browser…", "import");
        self.action(&tools, "Update Ad Blocker", "update-filters");

        let help = self.page("help", Some("Help"));
        self.action(&help, "Keyboard Shortcuts", "shortcuts");
        self.action(&help, "About R3DBrowser", "about");
        self.stack.set_visible_child_name("main");
    }

    /// Sending the page in front on: to another of the account's devices, or to a phone as a
    /// QR code. Only for a web page.
    fn sending(&self, main: &gtk::Box) {
        let Some(shown) = self.browser.page_in_front().filter(|(address, _)| sendable(address)) else { return };
        let devices = self.browser.send_targets();
        if !devices.is_empty() {
            self.submenu(main, "Send Tab to Device", "send");
            let page = self.page("send", Some("Send Tab to Device"));
            for device in devices {
                let button = row(device.label(), None, false);
                let popover = self.popover.clone();
                button.connect_clicked(clone!(
                    #[weak(rename_to = browser)]
                    self.browser,
                    #[strong]
                    shown,
                    move |_| {
                        popover.popdown();
                        browser.send_to(&device.id, vec![shown.clone()]);
                    }
                ));
                page.append(&button);
            }
            separator(&page);
            self.action(&page, "QR Code for This Page", "qr-code");
        } else {
            // By itself where there is nobody to send to: the menu is long enough as it is.
            self.action(main, "QR Code for This Page", "qr-code");
        }
    }

    /// Zoom works without closing the menu, so several steps take one visit.
    fn zoom(&self, page: &gtk::Box) {
        let percent = |browser: &H| format!("{:.0}%", browser.zoom_level() * 100.0);
        let level = gtk::Button::builder()
            .label(percent(&self.browser))
            .tooltip_text("Reset zoom")
            .css_classes(["flat", "zoom-level", "numeric"])
            .build();
        let line = gtk::Box::builder().spacing(2).css_classes(["menu-item", "zoom-row"]).build();
        line.append(&gtk::Label::builder().label("Zoom").xalign(0.0).hexpand(true).build());
        let steps = [
            ("zoom-out-symbolic", "Zoom out", Some(1.0 / 1.1)),
            ("", "", None),
            ("zoom-in-symbolic", "Zoom in", Some(1.1)),
        ];
        for (icon, tooltip, factor) in steps {
            let step = if factor.is_some() { button(icon, tooltip) } else { level.clone() };
            step.connect_clicked(clone!(
                #[weak(rename_to = browser)]
                self.browser,
                #[weak]
                level,
                move |_| {
                    browser.zoom(factor);
                    level.set_label(&percent(&browser));
                }
            ));
            line.append(&step);
        }
        line.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        let full = button("view-fullscreen-symbolic", "Full screen");
        let popover = self.popover.clone();
        full.connect_clicked(clone!(
            #[weak(rename_to = browser)]
            self.browser,
            move |_| {
                popover.popdown();
                let _ = WidgetExt::activate_action(&browser.window(), "win.fullscreen", None);
            }
        ));
        line.append(&full);
        page.append(&line);
    }
}

/// Gives a button of the toolbar the menu.
pub fn attach<H: Host>(browser: &Rc<H>, button: &gtk::MenuButton) {
    // Built when first opened: its widgets and icons would be a good part of starting up.
    button.set_create_popup_func(clone!(
        #[weak]
        browser,
        move |button| {
            if button.popover().is_none() {
                let stack = gtk::Stack::builder()
                    .transition_type(gtk::StackTransitionType::SlideLeftRight)
                    .transition_duration(150)
                    .vhomogeneous(false)
                    .interpolate_size(true)
                    .build();
                // As high as its entries, and to be scrolled where the screen is lower than that.
                let scroll = gtk::ScrolledWindow::builder()
                    .child(&stack)
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .propagate_natural_height(true)
                    .build();
                let top = scroll.vadjustment();
                stack.connect_visible_child_notify(move |_| top.set_value(0.0));
                button.set_popover(Some(&gtk::Popover::builder().child(&scroll).css_classes(["main-menu"]).build()));
            }
            let (Some(popover), Some(stack)) = (button.popover(), pages(button)) else { return };
            while let Some(child) = stack.first_child() {
                stack.remove(&child);
            }
            Menu { browser, popover, stack }.fill();
        }
    ));
}

/// The pages of a menu that has been opened.
pub fn pages(button: &gtk::MenuButton) -> Option<gtk::Stack> {
    let scroll = button.popover()?.child().and_downcast::<gtk::ScrolledWindow>()?;
    // GTK puts something between that can be scrolled.
    scroll.child().and_downcast::<gtk::Viewport>()?.child().and_downcast()
}

/// The menu's buttons: label and shortcut of each, on every page. An open menu only.
pub fn entries(button: &gtk::MenuButton) -> Vec<(String, String)> {
    let mut entries = vec![];
    for button in buttons(button) {
        let labels = labels(&button);
        let text = |shortcut: bool| labels.iter().find(|l| l.has_css_class("key-hint") == shortcut).map(|l| l.text().to_string());
        if let Some(label) = text(false) {
            entries.push((label, text(true).unwrap_or_default()));
        }
    }
    entries
}

fn buttons(button: &gtk::MenuButton) -> Vec<gtk::Button> {
    let mut found = vec![];
    let mut stack: Vec<gtk::Widget> = button.popover().and_then(|p| p.child()).into_iter().collect();
    while let Some(widget) = stack.pop() {
        stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
        if let Ok(button) = widget.downcast::<gtk::Button>() {
            found.push(button);
        }
    }
    found
}

/// Presses the button with this tooltip in an open menu.
pub fn click(button: &gtk::MenuButton, tooltip: &str) {
    let all = buttons(button);
    let button = all.iter().find(|b| b.tooltip_text().is_some_and(|t| t == tooltip)).expect("no such button");
    button.emit_clicked();
}

/// Presses the entry with this label in an open menu.
pub fn choose(button: &gtk::MenuButton, label: &str) {
    let named = |button: &gtk::Button| labels(button).iter().any(|text| text.label() == label);
    buttons(button).into_iter().find(named).expect("no such entry").emit_clicked();
}

fn labels(button: &gtk::Button) -> Vec<gtk::Label> {
    let mut labels = vec![];
    let mut stack = vec![button.clone().upcast::<gtk::Widget>()];
    while let Some(widget) = stack.pop() {
        match widget.downcast::<gtk::Label>() {
            Ok(label) => labels.push(label),
            Err(widget) => stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling())),
        }
    }
    labels
}
