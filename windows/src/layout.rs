//! The window around the pages: the tabs in a list at the side or in the strip on top, as the
//! settings say, and what a tab is besides its page. The list is the sidebar the Linux version
//! has; it stands beside the pages and never over them, so the page's own window gives way to it.
use crate::browser::Browser;
use crate::overview::Overview;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::groups::{self, Group};
use r3dbrowser_widgets::sidebar::{self, Host, Info, Item, Sidebar, Target};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

/// What a tab is besides its page.
#[derive(Default)]
pub struct More {
    pub group: Cell<Option<u32>>,
    pub workspace: Cell<u32>,
    /// One of several selected tabs.
    pub picked: Cell<bool>,
    /// When it was last in front, on the archive's clock.
    pub used: Cell<u64>,
}

/// What a window knows of its tabs beyond the tab view.
#[derive(Default)]
pub struct Layout {
    parts: OnceCell<Parts>,
    /// The groups of all workspaces of this window.
    pub groups: RefCell<Vec<Group>>,
    /// Set while this code, not the user, reorders tabs.
    pub adjusting: Cell<bool>,
    pub tidy_queued: Cell<bool>,
    /// Set while this code brings another tab to the front without ending the selection.
    pub keep_selection: Cell<bool>,
    /// How many tabs were closed last, if together, and how long the list of closed tabs was then.
    pub closed_together: Cell<(usize, usize)>,
    /// A page fills the screen: nothing stands beside it.
    full: Cell<bool>,
    pub spaces: crate::spaces::State,
    pub split: crate::split::State,
}

/// The widgets made here.
struct Parts {
    sidebar: Rc<Sidebar<Browser>>,
    /// Dragged to resize the sidebar.
    handle: gtk::Box,
    /// The tab view and, over it, the two pages of a split view.
    over: gtk::Overlay,
    /// The pages, or the overview in their place.
    shown: gtk::Stack,
    /// The menu of a tab, for the sidebar. The strip on top has libadwaita's.
    menu: gtk::PopoverMenu,
    overview: Rc<Overview>,
}

fn sidebar_width(width: i32) -> i32 {
    width.clamp(160, 520)
}

/// What only this version shows, and the colours of groups.
pub fn css() -> String {
    const OWN: &str = ".tab-cards { padding: 18px; }
        .tab-card { padding: 14px 10px; border-radius: 12px; background: var(--ink-100); min-width: 150px; }
        .tab-card.selected { background: var(--ink-200); box-shadow: inset 0 0 0 2px var(--red-500); }
        .tab-card.grouped { box-shadow: inset 0 3px var(--group); }
        .tab-card.asleep { opacity: 0.6; }
        .tab-picture { border-radius: 8px; background: var(--ink-0); }
        .tab-overview-bar { padding: 12px 18px 0 18px; }
        .workspace-button { margin: 0 2px; }\n";
    OWN.to_string() + &groups::css()
}

impl Browser {
    /// Puts the sidebar beside the pages, and follows what happens to the tabs.
    pub fn connect_layout(self: &Rc<Self>) {
        let toolbar = self.window().content().and_downcast::<adw::ToolbarView>().expect("the window's content is its bars and pages");
        toolbar.set_content(gtk::Widget::NONE);
        let over = gtk::Overlay::builder().child(&self.tabs).hexpand(true).build();
        let overview = Overview::new(self);
        let shown = gtk::Stack::builder().hexpand(true).build();
        shown.add_named(&over, Some("pages"));
        shown.add_named(&overview.root, Some("overview"));
        let sidebar = Sidebar::new(self, &self.tabs);
        let handle = gtk::Box::builder().css_classes(["sidebar-handle"]).width_request(5).build();
        handle.set_cursor_from_name(Some("col-resize"));
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.append(&sidebar.root);
        body.append(&handle);
        body.append(&shown);
        toolbar.set_content(Some(&body));

        let menu = gtk::PopoverMenu::builder().menu_model(self.tab_menu.model()).has_arrow(false).halign(gtk::Align::Start).build();
        menu.set_parent(&sidebar.root);
        menu.connect_closed(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                // After the chosen command has run.
                glib::idle_add_local_once(move || {
                    if !this.menu_is_open() {
                        this.tab_menu.set_tab(None);
                    }
                    this.settle_keyboard();
                });
            }
        ));
        let parts = Parts { sidebar, handle, over, shown, menu, overview };
        if self.layout.parts.set(parts).is_err() {
            unreachable!("the window is built once");
        }
        self.connect_sidebar();
        self.connect_tab_changes();
        self.connect_parameters();
        self.connect_selection();
        self.connect_spaces();
        self.connect_archive();
        self.apply_tab_layout();
    }

    fn parts(&self) -> &Parts {
        self.layout.parts.get().expect("made with the window")
    }

    pub fn sidebar(&self) -> Option<Rc<Sidebar<Browser>>> {
        self.layout.parts.get().map(|parts| parts.sidebar.clone())
    }

    /// The tab view and what lies over it.
    pub fn over(&self) -> &gtk::Overlay {
        &self.parts().over
    }

    pub fn shown(&self) -> &gtk::Stack {
        &self.parts().shown
    }

    pub fn overview(&self) -> &Rc<Overview> {
        &self.parts().overview
    }

    pub fn strip(&self) -> adw::TabBar {
        self.tab_bar().clone().downcast().expect("the second bar is the tabs")
    }

    /// The menu of a tab in the sidebar, while it is open.
    pub fn sidebar_menu(&self) -> Option<gtk::Popover> {
        self.layout.parts.get().map(|parts| parts.menu.clone().upcast::<gtk::Popover>()).filter(|menu| menu.is_mapped())
    }

    fn connect_sidebar(self: &Rc<Self>) {
        let parts = self.parts();
        // A link dragged onto the tabs opens in a tab of its own.
        for tabs in [self.tab_bar(), parts.sidebar.root.upcast_ref()] {
            crate::drops::take_text(tabs, clone!(
                #[weak(rename_to = this)]
                self,
                move |text| this.drop_link(&text)
            ));
        }
        let overview = gtk::Button::builder().icon_name("view-grid-symbolic").tooltip_text("Tab overview").action_name("win.tab-overview").css_classes(["flat"]).build();
        let strip = self.strip();
        if let Some(new_tab) = strip.end_action_widget() {
            let end = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            strip.set_end_action_widget(gtk::Widget::NONE);
            end.append(&new_tab);
            end.append(&overview);
            strip.set_end_action_widget(Some(&end));
        }

        let drag = gtk::GestureDrag::new();
        let start = Rc::new(Cell::new((0.0, 0)));
        let pointer = |handle: &gtk::Box, gesture: &gtk::GestureDrag, window: &adw::ApplicationWindow| {
            // In window coordinates: the handle itself moves while it is dragged.
            let (x, y) = gesture.start_point().unwrap_or_default();
            let (dx, dy) = gesture.offset().unwrap_or_default();
            let point = gtk::graphene::Point::new((x + dx) as f32, (y + dy) as f32);
            handle.compute_point(window, &point).map_or(0.0, |p| p.x() as f64)
        };
        drag.connect_drag_begin(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            start,
            move |gesture, _, _| {
                let parts = this.parts();
                start.set((pointer(&parts.handle, gesture, this.window()), parts.sidebar.root.width()));
            }
        ));
        let width = move |this: &Browser, gesture: &gtk::GestureDrag| {
            let (x, width) = start.get();
            width + (pointer(&this.parts().handle, gesture, this.window()) - x) as i32
        };
        drag.connect_drag_update(clone!(
            #[weak(rename_to = this)]
            self,
            #[strong]
            width,
            move |gesture, _, _| this.parts().sidebar.set_width(sidebar_width(width(&this, gesture)))
        ));
        drag.connect_drag_end(clone!(
            #[weak(rename_to = this)]
            self,
            move |gesture, _, _| {
                this.settings.borrow_mut().sidebar_width = sidebar_width(width(&this, gesture));
                this.tab_layout_changed();
            }
        ));
        parts.handle.add_controller(drag);
        self.window().connect_close_request(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                this.parts().menu.unparent();
                glib::Propagation::Proceed
            }
        ));
    }

    /// Follows the tab view: tabs that come, go and move, and those in front.
    fn connect_tab_changes(self: &Rc<Self>) {
        macro_rules! on {
            (|$this:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak(rename_to = $this)] self, move |$($arg),*| { $body; })
            };
        }
        self.tabs.connect_selected_page_notify(on!(|this, _| {
            // A collapsed group shows only its selected tab, so the sidebar's rows may change.
            this.parts().sidebar.sync();
            this.selection_moved();
        }));
        self.tabs.connect_page_attached(on!(|this, _, _, _| this.tidy_soon()));
        self.tabs.connect_page_detached(on!(|this, _, _, _| this.tidy_soon()));
        self.tabs.connect_page_reordered(on!(|this, _, page, _| this.reordered(page)));
        self.tabs.connect_n_pinned_pages_notify(on!(|this, _| this.tidy_soon()));
        // The bar makes its tabs anew when it gets the tabs back from the sidebar.
        self.strip().connect_view_notify(on!(|this, _| {
            glib::idle_add_local_once(move || {
                this.mark_splits();
                this.show_selection();
                this.mark_soon();
            });
        }));
    }

    /// The commands of a tab's menu that say which group, workspace or tab they mean.
    fn connect_parameters(self: &Rc<Self>) {
        let numbered: [(&str, fn(&Rc<Browser>, u32)); 3] = [
            ("move-to-group", |this, id| this.targets().iter().for_each(|tab| this.set_group(tab, Some(id)))),
            ("move-to-workspace", |this, id| this.move_to_workspace(&this.targets(), id)),
            ("split-with", |this, id| {
                let Some(tab) = this.target() else { return };
                let other = this.all.borrow().iter().find(|other| other.id == id).cloned();
                match other {
                    Some(other) => this.split(&tab, &other),
                    None => this.split_with_new_tab(&tab),
                }
            }),
        ];
        for (name, run) in numbered {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::UINT32));
            action.connect_activate(clone!(
                #[weak(rename_to = this)]
                self,
                move |_, id| {
                    if let Some(id) = id.and_then(|id| id.get::<u32>()) {
                        run(&this, id);
                    }
                }
            ));
            self.window().add_action(&action);
        }
        let edit = gio::SimpleAction::new("edit-group", None);
        edit.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _| {
                if let Some(group) = this.target().and_then(|tab| tab.more.group.get()) {
                    this.edit_group(group);
                }
            }
        ));
        self.window().add_action(&edit);
    }

    /// Opens what was dropped on the tabs, if it is an address.
    fn drop_link(self: &Rc<Self>, text: &str) {
        let first = text.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#'));
        let Some(uri) = first.and_then(r3dbrowser_core::address::address) else { return };
        self.open(&uri, true);
    }

    /// Shows the tab bar or the sidebar, as the settings say.
    pub fn apply_tab_layout(self: &Rc<Self>) {
        let Some(parts) = self.layout.parts.get() else { return };
        let (vertical, narrow, width) = {
            let settings = self.settings.borrow();
            (settings.vertical_tabs, settings.sidebar_collapsed, settings.sidebar_width)
        };
        // An app has no tabs to lay out. Its bar shows by itself while a page has opened another.
        let vertical = vertical && !self.is_app();
        let full = self.layout.full.get();
        let strip = self.strip();
        // Whichever is not shown is cut off from the tabs, so it costs nothing with many of them.
        // Hidden before it lets go of the tabs: hiding ends its animations, which need them.
        if vertical {
            strip.set_visible(false);
        }
        let bar_view = (!vertical).then_some(&self.tabs);
        if strip.view().as_ref() != bar_view {
            self.clear_selection();
            strip.set_view(bar_view);
        }
        strip.set_visible(!vertical && !full);
        r3dbrowser_widgets::tabbar::reveal_selected(&strip);
        parts.sidebar.set_narrow(narrow);
        parts.sidebar.set_width(if narrow { sidebar::NARROW } else { sidebar_width(width) });
        parts.sidebar.root.set_visible(vertical && !full);
        parts.handle.set_visible(vertical && !full && !narrow);
        parts.sidebar.set_active(vertical);
        self.show_workspaces();
        self.place_pages();
    }

    /// A setting of how the tabs are laid out was changed in this window: it is kept, and every
    /// window follows.
    pub fn tab_layout_changed(self: &Rc<Self>) {
        self.save_settings();
        let windows = self.windows.borrow().clone();
        windows.iter().for_each(|window| window.apply_tab_layout());
    }

    /// This window has become the window of an app, before its page is there: it has no
    /// workspaces, and its tabs are never at the side.
    pub fn laid_out_as_app(self: &Rc<Self>) {
        self.leave_workspaces();
        self.apply_tab_layout();
    }

    pub fn toggle_sidebar(self: &Rc<Self>) {
        let collapsed = !self.settings.borrow().sidebar_collapsed;
        self.settings.borrow_mut().sidebar_collapsed = collapsed;
        self.tab_layout_changed();
    }

    /// A page fills the screen, or stopped: the sidebar goes and comes with the bars, and of a
    /// split view only the side that asked is left.
    pub fn sides_for_full_screen(self: &Rc<Self>, page: Option<&Rc<Tab>>) {
        self.layout.full.set(page.is_some());
        self.split_full_screen(page);
        self.apply_tab_layout();
    }

    /// Puts the pages on screen where their places are now. A place that moved without changing
    /// its size tells nobody, so this is asked for whenever something beside the pages changes.
    /// The places are only right once the window is laid out again, which is in its next frame.
    pub fn place_pages(self: &Rc<Self>) {
        let place = |this: &Rc<Self>| {
            let this = Rc::downgrade(this);
            glib::idle_add_local_once(move || {
                let Some(this) = this.upgrade() else { return };
                let front = this.current();
                let beside = front.as_ref().and_then(|tab| this.split_partner(tab));
                for tab in front.iter().chain(beside.iter()) {
                    tab.place();
                    tab.place_reader();
                }
            });
        };
        place(self);
        let Some(parts) = self.layout.parts.get() else { return };
        parts.shown.add_tick_callback(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move |_, _| {
                place(&this); // After the frame that begins here.
                glib::ControlFlow::Break
            }
        ));
    }

    /// Whether a menu of a tab is open: the strip's, or the sidebar's.
    pub fn menu_is_open(&self) -> bool {
        self.open_tab_menu().is_some()
    }

    /// Opens the menu of a tab in the sidebar, at a point of `widget`.
    fn show_sidebar_menu(self: &Rc<Self>, page: &adw::TabPage, widget: &gtk::Widget, x: f64, y: f64) {
        let Some(tab) = self.tab_of(page) else { return };
        if !self.in_selection(&tab) {
            self.clear_selection();
        }
        self.tab_menu.set_tab(Some(&tab));
        self.fill_tab_menu(&tab);
        self.add_container_menu(&tab, self.tab_menu.model());
        let parts = self.parts();
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let point = widget.compute_point(&parts.sidebar.root, &point).unwrap_or(point);
        parts.menu.set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        parts.menu.popup();
        self.settle_keyboard();
    }

    /// The same menu for a card of the overview.
    pub fn show_card_menu(self: &Rc<Self>, tab: &Rc<Tab>, card: &gtk::Widget, x: f64, y: f64) {
        self.tab_menu.set_tab(Some(tab));
        self.fill_tab_menu(tab);
        self.add_container_menu(tab, self.tab_menu.model());
        let popover = gtk::PopoverMenu::from_model(Some(self.tab_menu.model()));
        popover.set_parent(card);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.connect_closed(clone!(
            #[weak(rename_to = this)]
            self,
            move |popover| {
                let popover = popover.clone();
                // After the chosen entry has run.
                glib::idle_add_local_once(move || {
                    popover.unparent();
                    this.tab_menu.set_tab(None);
                    this.overview().refresh(&this);
                });
            }
        ));
        popover.popup();
    }

    /// What the sidebar lists: the tabs of the workspace on screen, and their groups.
    fn rows(&self) -> Vec<Item> {
        let tabs = self.in_order();
        let state = |tab: &Rc<Tab>| groups::TabState { pinned: tab.page().is_pinned(), group: tab.more.group.get(), selected: tab.page().is_selected() };
        let states: Vec<_> = tabs.iter().map(state).collect();
        let all = self.layout.groups.borrow();
        let rows = groups::rows(&states, |id| all.iter().any(|group| group.id == id && group.collapsed));
        let item = |row: &groups::Row| match row {
            groups::Row::Header(id) => Item::Header(*id),
            groups::Row::Tab(at) => Item::Tab(tabs[*at].page().clone()),
        };
        rows.iter().map(item).collect()
    }
}

impl Host for Browser {
    fn row_info(&self, page: &adw::TabPage) -> Info {
        let Some(tab) = self.tab_of(page) else { return Info::default() };
        let view = tab.view();
        Info {
            asleep: view.is_none() && !tab.is_blank(),
            audio: view.as_ref().is_some_and(|view| view.plays_sound()),
            in_use: view.map(|view| view.in_use()).unwrap_or_default(),
            muted: tab.is_muted(),
            picked: self.in_selection(&tab),
            group: tab.more.group.get().and_then(|id| Browser::group(self, id)).map(|group| group.0),
            split: self.split_side(&tab).map(|side| (side, self.on_screen(&tab))),
            container: self.container_of(&tab).map(|container| container.class()),
        }
    }

    fn group(&self, id: u32) -> Option<(Group, usize)> {
        Browser::group(self, id)
    }

    fn sidebar_items(&self) -> Vec<Item> {
        self.rows()
    }

    fn has_workspaces(&self) -> bool {
        self.normal()
    }

    fn toggle_group_collapsed(&self, id: u32) {
        Browser::toggle_group_collapsed(self, id);
    }

    fn edit_group(self: &Rc<Self>, id: u32) {
        Browser::edit_group(self, id);
    }

    fn drop_tabs(self: &Rc<Self>, page: &adw::TabPage, target: Target, join: bool) {
        Browser::drop_tabs(self, page, target, join);
    }

    fn close_with_selection(&self, page: &adw::TabPage) {
        Browser::close_with_selection(self, page);
    }

    fn toggle_mute_page(&self, page: &adw::TabPage) {
        if let Some(tab) = self.tab_of(page) {
            tab.set_muted(!tab.is_muted());
        }
    }

    fn show_tab_menu(&self, page: &adw::TabPage, widget: &gtk::Widget, x: f64, y: f64) {
        if let Some(this) = self.rc() {
            this.show_sidebar_menu(page, widget, x, y);
        }
    }

    fn move_page_to_new_window(self: &Rc<Self>, page: &adw::TabPage) {
        Browser::move_page_to_new_window(self, page);
    }

    fn pick(&self, page: &adw::TabPage, range: bool, add: bool) {
        Browser::pick(self, page, range, add);
    }

    fn clear_selection(&self) {
        Browser::clear_selection(self);
    }

    fn show_workspace(self: &Rc<Self>, id: u32) {
        Browser::show_workspace(self, id);
    }

    fn edit_workspace(self: &Rc<Self>, id: u32) {
        Browser::edit_workspace(self, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r3dbrowser_core::filters::LISTS;
    use r3dbrowser_core::tidy::GRACE;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible};

    /// A site on this machine whose pages are called after their paths.
    fn serve() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..length]).split(' ').nth(1).unwrap_or_default().to_string();
                let body = format!("<!doctype html><title>Tab {path}</title><body style='background:teal'>");
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + &body).as_bytes());
            }
        });
        site
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out: {what}");
            glib::timeout_future(Duration::from_millis(50)).await;
        }
        println!("ok: {what}"); // The last one printed tells where it stopped.
    }

    /// Whether the page of a tab is on screen, as far as Windows knows.
    fn shown(tab: &Tab) -> bool {
        tab.view().is_some_and(|view| unsafe { IsWindowVisible(view.window()) } != 0)
    }

    /// Where the page of a tab is on the screen: left and right.
    fn sides(tab: &Tab) -> (i32, i32) {
        let mut place = RECT::default();
        if let Some(view) = tab.view() {
            unsafe { GetWindowRect(view.window(), &mut place) };
        }
        (place.left, place.right)
    }

    fn titles(browser: &Browser) -> String {
        browser.in_order().iter().map(|tab| tab.page().title().replace("Tab /", "")).collect::<Vec<_>>().join(" ")
    }

    /// The tabs go to the side and back, are grouped, shown two at a time, kept in workspaces,
    /// selected and closed together, tidied and archived, and all of it is kept for the next
    /// start. Needs our own build of WebKit; opens a window for some seconds.
    /// usage: cargo test -- --ignored tabs_are_laid_out_grouped_and_kept
    #[test]
    #[ignore]
    fn tabs_are_laid_out_grouped_and_kept() {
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
        browser.present();
        let site = serve();
        glib::MainContext::default().block_on(async {
            let run = |command: &str| WidgetExt::activate_action(browser.window(), &format!("win.{command}"), None).unwrap();
            let front = || browser.current().unwrap();
            let is_front = |tab: &Rc<Tab>| browser.current().is_some_and(|front| Rc::ptr_eq(&front, tab));
            let first = front();
            first.load(&format!("{site}/0"));
            until("the first page loads", || first.page().title() == "Tab /0" && shown(&first)).await;
            let mut tabs = vec![first];
            for number in 1..4 {
                let tab = browser.add_tab(&format!("{site}/{number}"), None);
                tab.page().set_title(&format!("Tab /{number}"));
                tabs.push(tab);
            }
            assert_eq!(titles(&browser), "0 1 2 3");

            // Vertical tabs: the list stands beside the page, which gives way to it.
            let sidebar = browser.sidebar().unwrap();
            let (left, _) = sides(&tabs[0]);
            run("vertical-tabs");
            until("the tabs are at the side", || sidebar.root.is_mapped() && !browser.tab_bar().is_visible()).await;
            until("and the page has moved over", || sides(&tabs[0]).0 > left).await;
            assert_eq!(sidebar.items().len(), 4);
            let wide = sides(&tabs[0]).0;
            run("toggle-sidebar");
            until("only icons take less room", || sides(&tabs[0]).0 < wide && sides(&tabs[0]).0 > left).await;
            assert!(browser.settings.borrow().sidebar_collapsed && browser.settings.borrow().vertical_tabs);
            run("toggle-sidebar");
            run("vertical-tabs");
            until("the tabs are on top again", || browser.tab_bar().is_visible() && !sidebar.root.is_visible()).await;
            until("and the page has its width back", || sides(&tabs[0]).0 == left).await;
            assert!(sidebar.items().is_empty(), "a sidebar that is not shown follows no tabs");

            // Groups: a tab joins at the end of its group, and shows the group's colour.
            let group = browser.start_group(&tabs[2]);
            browser.set_group(&tabs[0], Some(group));
            browser.change_group(group, |group| group.name = "Work".into());
            assert_eq!(titles(&browser), "1 2 0 3");
            assert_eq!(browser.group(group).map(|group| (group.0.name, group.1)), Some(("Work".to_string(), 2)));
            assert!(tabs[2].page().indicator_icon().is_some() && tabs[1].page().indicator_icon().is_none());
            println!("ok: two tabs are a group");

            // Split view: two pages on screen, side by side.
            browser.split(&tabs[0], &tabs[3]);
            assert_eq!((titles(&browser).as_str(), tabs[3].more.group.get()), ("1 2 0 3", Some(group)));
            until("both pages of a split view are on screen", || shown(&tabs[0]) && shown(&tabs[3])).await;
            until("the left one left of the right one", || sides(&tabs[3]).1 > sides(&tabs[3]).0 && sides(&tabs[0]).1 <= sides(&tabs[3]).0 && sides(&tabs[0]).1 > sides(&tabs[0]).0).await;
            assert!(browser.sleepy_tabs().iter().all(|tab| !Rc::ptr_eq(tab, &tabs[3])), "the side that is not in front stays awake");
            let half = sides(&tabs[3]).1 - sides(&tabs[3]).0;
            browser.select(&tabs[1]);
            until("another tab has the window to itself", || shown(&tabs[1]) && !shown(&tabs[0]) && !shown(&tabs[3])).await;
            browser.select(&tabs[3]);
            until("the split view is back with either of its tabs", || shown(&tabs[0]) && shown(&tabs[3]) && !shown(&tabs[1]) && is_front(&tabs[3])).await;
            run("split-view");
            until("without it, one page is left", || !shown(&tabs[0]) && shown(&tabs[3])).await;
            until("which is as wide as the window", || sides(&tabs[3]).1 - sides(&tabs[3]).0 > half + 100).await;
            assert!(browser.split_partner(&tabs[3]).is_none());

            // Workspaces: each has its own tabs, and only those of the one on screen are in the tab view.
            let work = browser.workspaces.add("Work").unwrap();
            browser.show_workspaces();
            browser.move_to_workspace(&[tabs[1].clone()], work.id);
            assert_eq!((browser.tabs.n_pages(), browser.all.borrow().len(), browser.in_view(&tabs[1])), (3, 4, false));
            browser.show_workspace(work.id);
            assert_eq!((browser.tabs.n_pages(), browser.workspace()), (1, work.id));
            until("the tab that moved is in front of its workspace", || is_front(&tabs[1]) && shown(&tabs[1]) && !shown(&tabs[3])).await;
            // Its new tabs open in the container it has, and a tab opened from one of them stays there.
            let personal = browser.containers().all()[0].id;
            browser.workspaces.edit(work.id, |work| work.container = Some(personal)).unwrap();
            browser.open(&format!("{site}/5"), false);
            let fifth = browser.all.borrow().last().unwrap().clone();
            fifth.page().set_title("Tab /5");
            assert_eq!((fifth.more.workspace.get(), fifth.accounts.container.get()), (work.id, Some(personal)));
            let beside = browser.add_tab("", Some(fifth.page()));
            assert_eq!(beside.accounts.container.get(), Some(personal));
            browser.close_page(beside.page());
            until("the tab opened beside it is closed", || browser.tabs.n_pages() == 2).await;
            run("next-workspace");
            until("the first workspace is back as it was", || titles(&browser) == "2 0 3" && is_front(&tabs[3]) && shown(&tabs[3]) && !shown(&tabs[1])).await;
            assert_eq!(browser.all_pages().len(), 5);

            // All of it is kept for the next start.
            let kept = browser.to_keep();
            let paths: Vec<_> = kept.tabs.iter().map(|tab| tab.uri.trim_start_matches(site.as_str()).to_string()).collect();
            assert_eq!(paths, ["/2", "/0", "/3", "/1", "/5"]);
            assert_eq!((kept.front, kept.groups.len(), kept.groups[0].name.as_str()), (2, 1, "Work"));
            assert!(kept.tabs[..3].iter().all(|tab| tab.group == Some(group) && tab.workspace == browser.workspace()));
            assert_eq!(kept.tabs[3..].iter().map(|tab| (tab.workspace == work.id, tab.front, tab.group, tab.container)).collect::<Vec<_>>(), [(true, true, None, None), (true, false, None, Some(personal))]);
            browser.save_tabs();
            let saved = browser.saved_tabs();
            assert_eq!((saved.len(), saved[0].tabs.len(), saved[0].tabs[3].workspace, saved[0].groups.len()), (1, 5, work.id, 1));
            println!("ok: groups and workspaces are kept");

            // Several tabs are selected, closed together, and come back together.
            browser.pick(tabs[2].page(), false, true);
            assert_eq!(browser.selection().len(), 2);
            run("close-tab");
            until("two tabs close at once", || browser.tabs.n_pages() == 1 && is_front(&tabs[0])).await;
            run("reopen-tab");
            until("and come back at once", || browser.tabs.n_pages() == 3).await;
            until("the last of them in front", || front().page().title() == "Tab /3" && shown(&front())).await;

            // A page that is open twice is closed once.
            browser.add_tab(&format!("{site}/0"), None);
            run("close-duplicate-tabs");
            until("the duplicate is closed", || browser.in_order().iter().filter(|tab| tab.uri().ends_with("/0")).count() == 1).await;
            assert_eq!(browser.tabs.n_pages(), 3);

            // The overview stands in the place of the page.
            let page = front();
            run("tab-overview");
            until("the overview is shown, and no page", || browser.overview_open() && !shown(&page)).await;
            run("tab-overview");
            until("the page is back", || !browser.overview_open() && shown(&page)).await;

            // Tabs left alone go to the archive, from every workspace, and come back where they were.
            let day = 24 * 60 * 60;
            let archived = browser.archive_idle_tabs(browser.now() + 10 * day, day, GRACE);
            assert_eq!(archived, 4, "all but the one on screen");
            until("old tabs are closed", || browser.all.borrow().len() == 1).await;
            let list = browser.store.archived().unwrap();
            assert_eq!(list.len(), 4);
            let was_at_work = list.iter().find(|tab| tab.workspace == work.id && tab.url.ends_with("/1")).unwrap();
            browser.reopen_archived(was_at_work.id);
            until("an archived tab comes back in its workspace", || browser.workspace() == work.id && front().uri().ends_with("/1") && shown(&front())).await;
            let was_personal = browser.store.archived().unwrap().into_iter().find(|tab| tab.url.ends_with("/5")).unwrap();
            assert_eq!(was_personal.container, Some(personal));
            browser.reopen_archived(was_personal.id);
            until("and one that was in a container comes back in it", || front().uri().ends_with("/5") && front().accounts.container.get() == Some(personal)).await;
            assert_eq!(browser.store.archived().unwrap().len(), 2);
        });
        println!("tabs_are_laid_out_grouped_and_kept passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }
}
