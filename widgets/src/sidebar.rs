//! Vertical tabs: pinned tabs as a grid of icons, then a recycling list of tabs and group headers,
//! and at the bottom the workspaces. The tab view of the workspace on screen stays the one owner
//! of its tabs and their order; this only shows them. What it needs to know of the tabs, and what
//! is done to them from here, goes through `Host`, which the window is.
use crate::icons;
use crate::tabbar::picks;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use r3dbrowser_core::groups::{self, COLORS, Group};
use r3dbrowser_core::permissions::InUse;
use r3dbrowser_core::workspaces::Workspace;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// Width in the icons-only mode.
pub const NARROW: i32 = 50;

#[derive(Clone, PartialEq, Debug)]
pub enum Item {
    Header(u32),
    Tab(adw::TabPage),
}

/// Where a dragged tab was dropped.
pub enum Target {
    Before(adw::TabPage),
    After(adw::TabPage),
    Group(u32),
}

/// What a tab's row shows beyond its page's title and icon.
#[derive(Default)]
pub struct Info {
    pub asleep: bool,
    pub audio: bool,
    pub muted: bool,
    /// Of the camera and the like, by its page.
    pub in_use: InUse,
    /// One of several selected tabs.
    pub picked: bool,
    pub group: Option<Group>,
    /// In a split view: on its left (0) or right (1), and whether that view is on screen.
    pub split: Option<(usize, bool)>,
    /// The CSS class of its container's colour, if it is in one.
    pub container: Option<String>,
}

/// The window around the sidebar.
pub trait Host: Sized + 'static {
    fn row_info(&self, page: &adw::TabPage) -> Info;
    /// A group and how many tabs it has.
    fn group(&self, id: u32) -> Option<(Group, usize)>;
    /// The rows to list, from the tabs of the workspace on screen.
    fn sidebar_items(&self) -> Vec<Item>;
    /// Private windows have no workspaces, and neither have apps.
    fn has_workspaces(&self) -> bool;
    fn toggle_group_collapsed(&self, id: u32);
    fn edit_group(self: &Rc<Self>, id: u32);
    /// A tab was dropped on the tabs of this window. With `join` it takes the group of where it landed.
    fn drop_tabs(self: &Rc<Self>, page: &adw::TabPage, target: Target, join: bool);
    /// Closes a tab, and with it the others if it is one of several selected.
    fn close_with_selection(&self, page: &adw::TabPage);
    fn toggle_mute_page(&self, page: &adw::TabPage);
    /// Opens the menu of a tab at a point of `widget`, which is in the sidebar.
    fn show_tab_menu(&self, page: &adw::TabPage, widget: &gtk::Widget, x: f64, y: f64);
    fn move_page_to_new_window(self: &Rc<Self>, page: &adw::TabPage);
    /// A tab was clicked with Shift or Ctrl held.
    fn pick(&self, page: &adw::TabPage, range: bool, add: bool);
    fn clear_selection(&self);
    fn show_workspace(self: &Rc<Self>, id: u32);
    fn edit_workspace(self: &Rc<Self>, id: u32);
}

/// A workspace's picture: its shape in its colour, or its emoji.
pub fn workspace_icon(workspace: &Workspace, size: i32) -> gtk::Widget {
    let emoji = workspace.icon.trim();
    if workspace.shape().is_none() && !emoji.is_empty() {
        return gtk::Label::builder().label(emoji).css_classes(["workspace-emoji"]).build().upcast();
    }
    let [r, g, b] = COLORS[workspace.color % COLORS.len()].1;
    let color = gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0);
    let shape = workspace.shape().unwrap_or("M8 2.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z");
    gtk::Image::builder().paintable(&icons::shape(shape, &color)).pixel_size(size).build().upcast()
}

pub struct Sidebar<H: Host> {
    pub root: gtk::Box,
    browser: Weak<H>,
    /// The tabs of the workspace on screen.
    view: RefCell<adw::TabView>,
    store: gio::ListStore,
    /// What `store` holds, for comparing.
    items: RefCell<Vec<Item>>,
    /// Exists only while the sidebar is in use.
    list: RefCell<Option<gtk::ListView>>,
    scroll: gtk::ScrolledWindow,
    pinned: gtk::FlowBox,
    pinned_pages: RefCell<Vec<(adw::TabPage, glib::SignalHandlerId)>>,
    /// Row widgets that exist. The list view makes them for the rows on screen and up to a couple
    /// of hundred around them, however many tabs there are.
    rows: RefCell<Vec<Rc<Row>>>,
    footer: gtk::Box,
    /// One button for each workspace, and one for a new workspace.
    spaces: gtk::Box,
    new_tab_label: gtk::Label,
    toggle: gtk::Button,
    narrow: Cell<bool>,
    active: Cell<bool>,
    sync_queued: Cell<bool>,
}

struct Row {
    root: gtk::Box,
    arrow: gtk::Image,
    icon: gtk::Image,
    spinner: adw::Spinner,
    title: gtk::Label,
    count: gtk::Label,
    in_use: gtk::Image,
    audio: gtk::Button,
    close: gtk::Button,
    item: RefCell<Option<Item>>,
    watch: RefCell<Option<glib::SignalHandlerId>>,
}

/// The title of a page, and below it what of the camera and the like it uses.
fn tooltip(page: &adw::TabPage, in_use: InUse) -> String {
    match in_use.icon() {
        Some(_) => format!("{}\n{}", page.title(), in_use.words()),
        None => page.title().into(),
    }
}

fn small_button(icon: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .focus_on_click(false)
        .can_focus(false)
        .css_classes(["flat", "circular", "tab-button"])
        .build()
}

fn set_favicon(image: &gtk::Image, page: &adw::TabPage, view: &adw::TabView) {
    image.set_from_gicon(&page.icon().unwrap_or_else(|| view.default_icon()));
}

impl<H: Host> Sidebar<H> {
    pub fn new(browser: &Rc<H>, view: &adw::TabView) -> Rc<Self> {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let pinned = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(6)
            .halign(gtk::Align::Start)
            .row_spacing(2)
            .column_spacing(2)
            .visible(false)
            .css_classes(["pinned-tabs"])
            .build();

        let new_tab_label = gtk::Label::builder().label("New tab").xalign(0.0).hexpand(true).build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        content.append(&gtk::Image::from_icon_name("list-add-symbolic"));
        content.append(&new_tab_label);
        let new_tab = gtk::Button::builder()
            .child(&content)
            .hexpand(true)
            .tooltip_text("New tab")
            .action_name("win.new-tab")
            .css_classes(["flat", "sidebar-new-tab"])
            .build();
        let toggle = gtk::Button::builder().action_name("win.toggle-sidebar").css_classes(["flat"]).build();
        let overview = gtk::Button::builder()
            .icon_name("view-grid-symbolic")
            .tooltip_text("Tab overview")
            .action_name("win.tab-overview")
            .css_classes(["flat"])
            .build();
        let footer = gtk::Box::builder().spacing(2).css_classes(["sidebar-footer"]).build();
        footer.append(&new_tab);
        footer.append(&overview);
        footer.append(&toggle);
        let spaces = gtk::Box::builder().spacing(2).css_classes(["workspaces"]).build();

        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["tab-sidebar"]).build();
        root.set_hexpand(false); // Not as wide as its longest title would like.
        root.append(&pinned);
        root.append(&scroll);
        root.append(&footer);
        root.append(&spaces);

        let this = Rc::new(Self {
            root,
            browser: Rc::downgrade(browser),
            view: RefCell::new(view.clone()),
            store,
            items: RefCell::default(),
            list: RefCell::default(),
            scroll,
            pinned,
            pinned_pages: RefCell::default(),
            rows: RefCell::default(),
            footer,
            spaces,
            new_tab_label,
            toggle,
            narrow: Cell::default(),
            active: Cell::default(),
            sync_queued: Cell::default(),
        });
        this.connect();
        this
    }

    /// Makes the list of tabs. Taken apart again when the sidebar goes out of use, so that
    /// horizontal tabs pay nothing for it.
    fn build_list(self: &Rc<Self>) {
        let factory = gtk::SignalListItemFactory::new();
        let list = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(self.store.clone())))
            .factory(&factory)
            .single_click_activate(true)
            .css_classes(["tabs"])
            .build();
        let row_of = |this: &Self, item: &glib::Object| {
            let child = item.downcast_ref::<gtk::ListItem>()?.child()?;
            this.rows.borrow().iter().find(|r| *r.root.upcast_ref::<gtk::Widget>() == child).cloned()
        };
        factory.connect_setup(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, item| {
                let row = this.new_row();
                item.downcast_ref::<gtk::ListItem>().expect("a list item").set_child(Some(&row.root));
                this.rows.borrow_mut().push(row);
            }
        ));
        factory.connect_bind(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, item| {
                let Some(row) = row_of(&this, item) else { return };
                let boxed = item.downcast_ref::<gtk::ListItem>().and_then(|i| i.item());
                let Some(boxed) = boxed.and_downcast::<glib::BoxedAnyObject>() else { return };
                let item = boxed.borrow::<Item>().clone();
                if let Item::Tab(page) = &item {
                    // Title, icon, loading and selection all arrive as property changes of the page.
                    let watch = page.connect_notify_local(
                        None,
                        clone!(
                            #[weak]
                            this,
                            #[weak]
                            row,
                            move |_, _| this.paint(&row)
                        ),
                    );
                    row.watch.replace(Some(watch));
                }
                row.item.replace(Some(item));
                this.paint(&row);
            }
        ));
        factory.connect_unbind(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, item| {
                let Some(row) = row_of(&this, item) else { return };
                let (item, watch) = (row.item.take(), row.watch.take());
                if let (Some(Item::Tab(page)), Some(watch)) = (item, watch) {
                    page.disconnect(watch);
                }
            }
        ));
        factory.connect_teardown(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, item| {
                if let Some(row) = row_of(&this, item) {
                    this.rows.borrow_mut().retain(|r| !Rc::ptr_eq(r, &row));
                }
            }
        ));
        list.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, position| {
                let item = this.items.borrow().get(position as usize).cloned();
                match item {
                    Some(Item::Tab(page)) => this.open(&page),
                    Some(Item::Header(group)) => {
                        if let Some(browser) = this.browser.upgrade() {
                            browser.toggle_group_collapsed(group);
                        }
                    }
                    None => {}
                }
            }
        ));
        self.scroll.set_child(Some(&list));
        self.list.replace(Some(list));
    }

    fn connect(self: &Rc<Self>) {
        // Dropping below the last tab moves a tab to the end.
        let drop = gtk::DropTarget::new(adw::TabPage::static_type(), gdk::DragAction::MOVE);
        drop.connect_drop(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            false,
            move |_, value, _, _| {
                let (Ok(page), Some(browser)) = (value.get::<adw::TabPage>(), this.browser.upgrade()) else {
                    return false;
                };
                let last = this.items.borrow().iter().rev().find_map(|i| match i {
                    Item::Tab(last) => Some(last.clone()),
                    Item::Header(_) => None,
                });
                if let Some(last) = last.filter(|last| *last != page) {
                    browser.drop_tabs(&page, Target::After(last), false);
                }
                true
            }
        ));
        self.scroll.add_controller(drop);
    }

    fn new_row(self: &Rc<Self>) -> Rc<Row> {
        let arrow = gtk::Image::builder().css_classes(["group-arrow"]).build();
        let icon = gtk::Image::builder().pixel_size(16).build();
        let spinner = adw::Spinner::builder().width_request(16).height_request(16).build();
        let title = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::End).build();
        let count = gtk::Label::builder().xalign(1.0).css_classes(["count", "caption", "numeric"]).build();
        let in_use = gtk::Image::builder().pixel_size(16).css_classes(["in-use"]).build();
        let audio = small_button("audio-volume-high-symbolic", "Mute tab");
        let close = small_button("window-close-symbolic", "Close tab");
        close.add_css_class("tab-close");
        let root = gtk::Box::builder().spacing(8).build();
        for child in [arrow.upcast_ref::<gtk::Widget>(), icon.upcast_ref(), spinner.upcast_ref(), title.upcast_ref()] {
            root.append(child);
        }
        for child in [count.upcast_ref::<gtk::Widget>(), in_use.upcast_ref(), audio.upcast_ref(), close.upcast_ref()] {
            root.append(child);
        }
        let row = Rc::new(Row {
            root,
            arrow,
            icon,
            spinner,
            title,
            count,
            in_use,
            audio,
            close,
            item: RefCell::default(),
            watch: RefCell::default(),
        });

        let page = |row: &Row| match &*row.item.borrow() {
            Some(Item::Tab(page)) => Some(page.clone()),
            _ => None,
        };
        row.close.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            row,
            move |_| {
                if let (Some(page), Some(browser)) = (page(&row), this.browser.upgrade()) {
                    browser.close_with_selection(&page);
                }
            }
        ));
        row.audio.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            row,
            move |_| {
                if let (Some(page), Some(browser)) = (page(&row), this.browser.upgrade()) {
                    browser.toggle_mute_page(&page);
                }
            }
        ));
        let middle = gtk::GestureClick::builder().button(gdk::BUTTON_MIDDLE).build();
        middle.connect_released(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            row,
            move |gesture, _, _, _| {
                if let (Some(page), Some(browser)) = (page(&row), this.browser.upgrade()) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    browser.close_with_selection(&page);
                }
            }
        ));
        row.root.add_controller(middle);
        row.root.add_controller(self.picking(clone!(
            #[weak]
            row,
            #[upgrade_or]
            None,
            move || page(&row)
        )));
        let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        menu.connect_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            row,
            move |gesture, _, x, y| {
                let Some(browser) = this.browser.upgrade() else { return };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let item = row.item.borrow().clone();
                match item {
                    Some(Item::Tab(page)) => browser.show_tab_menu(&page, row.root.upcast_ref(), x, y),
                    Some(Item::Header(group)) => browser.edit_group(group),
                    None => {}
                }
            }
        ));
        row.root.add_controller(menu);

        let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        drag.connect_prepare(clone!(
            #[weak]
            row,
            #[upgrade_or]
            None,
            move |source, x, y| {
                let page = page(&row)?;
                source.set_icon(Some(&gtk::WidgetPaintable::new(Some(&row.root))), x as i32, y as i32);
                Some(gdk::ContentProvider::for_value(&page.to_value()))
            }
        ));
        drag.connect_drag_cancel(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            row,
            #[upgrade_or]
            false,
            move |_, _, reason| {
                // Let go outside every window: the tab gets a window of its own.
                let (Some(page), Some(browser)) = (page(&row), this.browser.upgrade()) else { return false };
                if reason != gdk::DragCancelReason::NoTarget {
                    return false;
                }
                browser.move_page_to_new_window(&page);
                true
            }
        ));
        row.root.add_controller(drag);

        let drop = gtk::DropTarget::new(adw::TabPage::static_type(), gdk::DragAction::MOVE);
        let mark = |row: &Row, class: Option<&str>| {
            for old in ["drop-before", "drop-after", "drop-into"] {
                if Some(old) != class {
                    row.root.remove_css_class(old);
                }
            }
            if let Some(class) = class {
                row.root.add_css_class(class);
            }
        };
        drop.connect_motion(clone!(
            #[weak]
            row,
            #[upgrade_or]
            gdk::DragAction::empty(),
            move |_, _, y| {
                let class = match &*row.item.borrow() {
                    Some(Item::Header(_)) => "drop-into",
                    _ if y < row.root.height() as f64 / 2.0 => "drop-before",
                    _ => "drop-after",
                };
                mark(&row, Some(class));
                gdk::DragAction::MOVE
            }
        ));
        drop.connect_leave(clone!(
            #[weak]
            row,
            move |_| mark(&row, None)
        ));
        drop.connect_drop(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            row,
            #[upgrade_or]
            false,
            move |_, value, _, y| {
                mark(&row, None);
                let (Ok(dragged), Some(browser)) = (value.get::<adw::TabPage>(), this.browser.upgrade()) else {
                    return false;
                };
                let item = row.item.borrow().clone();
                let target = match item {
                    Some(Item::Header(group)) => Target::Group(group),
                    Some(Item::Tab(page)) if y < row.root.height() as f64 / 2.0 => Target::Before(page),
                    Some(Item::Tab(page)) => Target::After(page),
                    None => return false,
                };
                browser.drop_tabs(&dragged, target, true);
                true
            }
        ));
        row.root.add_controller(drop);
        row
    }

    /// Sees clicks on a tab before the widget under it does, and takes those with Ctrl or Shift.
    fn picking(self: &Rc<Self>, page: impl Fn() -> Option<adw::TabPage> + 'static) -> gtk::GestureClick {
        let click = gtk::GestureClick::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        click.connect_pressed(clone!(
            #[weak(rename_to = this)]
            self,
            move |gesture, _, _, _| {
                let Some((range, add)) = picks(gesture.current_event_state()) else { return };
                if let (Some(page), Some(browser)) = (page(), this.browser.upgrade()) {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    browser.pick(&page, range, add);
                }
            }
        ));
        click
    }

    /// A plain click: goes to the tab, with nothing else selected.
    fn open(&self, page: &adw::TabPage) {
        if let Some(browser) = self.browser.upgrade() {
            browser.clear_selection();
        }
        let view = self.view.borrow().clone();
        view.set_selected_page(page);
    }

    /// Shows the tabs of another workspace.
    pub fn set_view(self: &Rc<Self>, view: &adw::TabView) {
        self.view.replace(view.clone());
        self.sync_now();
    }

    /// Lists the workspaces under the tabs. With only one there is nothing to choose, so only
    /// the button for a new one is there.
    pub fn show_workspaces(self: &Rc<Self>, all: &[Workspace], current: u32) {
        while let Some(child) = self.spaces.first_child() {
            self.spaces.remove(&child);
        }
        let Some(browser) = self.browser.upgrade() else { return };
        self.spaces.set_visible(browser.has_workspaces());
        for workspace in all.iter().filter(|_| all.len() > 1) {
            let button = gtk::Button::builder()
                .child(&workspace_icon(workspace, 16))
                .tooltip_text(workspace.label())
                .css_classes(["flat".to_string(), "workspace".to_string(), workspace.class()])
                .build();
            if workspace.id == current {
                button.add_css_class("selected");
            }
            let id = workspace.id;
            button.connect_clicked(clone!(
                #[weak]
                browser,
                move |_| browser.show_workspace(id)
            ));
            let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
            menu.connect_pressed(clone!(
                #[weak]
                browser,
                move |gesture, _, _, _| {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    browser.edit_workspace(id);
                }
            ));
            button.add_controller(menu);
            self.spaces.append(&button);
        }
        let add = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("New workspace")
            .action_name("win.new-workspace")
            .css_classes(["flat", "workspace-add"])
            .build();
        // At the end of the row, away from the workspaces.
        add.set_hexpand(true);
        add.set_halign(if self.narrow.get() { gtk::Align::Fill } else { gtk::Align::End });
        self.spaces.append(&add);
    }

    /// Marks the tabs that are selected now.
    pub fn show_selection(&self) {
        let rows = self.rows.borrow().clone();
        rows.iter().for_each(|row| self.paint(row));
        let Some(browser) = self.browser.upgrade() else { return };
        for (i, (page, _)) in self.pinned_pages.borrow().iter().enumerate() {
            // Not made anew: this runs while one of them is being clicked.
            let Some(button) = self.pinned.child_at_index(i as i32).and_then(|c| c.child()) else { continue };
            if browser.row_info(page).picked {
                button.add_css_class("picked");
            } else {
                button.remove_css_class("picked");
            }
        }
    }

    /// Makes a row show its tab or group as it is now.
    fn paint(&self, row: &Row) {
        let Some(browser) = self.browser.upgrade() else { return };
        let narrow = self.narrow.get();
        let item = row.item.borrow().clone();
        let mut classes = vec!["tab-row".to_string()];
        match item {
            Some(Item::Tab(page)) => {
                let info = browser.row_info(&page);
                let loading = page.is_loading();
                row.arrow.set_visible(false);
                row.count.set_visible(false);
                row.spinner.set_visible(loading);
                row.icon.set_visible(!loading);
                set_favicon(&row.icon, &page, &self.view.borrow());
                row.title.set_visible(!narrow);
                row.title.set_hexpand(true);
                row.title.set_max_width_chars(1); // Titles fill the sidebar; they do not widen it.
                row.count.set_hexpand(false);
                row.icon.set_hexpand(narrow);
                row.spinner.set_hexpand(narrow);
                row.title.set_text(&page.title());
                row.root.set_tooltip_text(Some(&tooltip(&page, info.in_use)));
                row.in_use.set_visible(!narrow && info.in_use.icon().is_some());
                row.in_use.set_icon_name(info.in_use.icon());
                row.in_use.set_tooltip_text(Some(&info.in_use.words()));
                if let Some(icon) = info.in_use.icon().filter(|_| narrow) {
                    row.icon.set_icon_name(Some(icon)); // There is room for this alone.
                    classes.push("recording".into());
                }
                row.audio.set_visible(!narrow && (info.audio || info.muted));
                row.audio.set_icon_name(if info.muted {
                    "audio-volume-muted-symbolic"
                } else {
                    "audio-volume-high-symbolic"
                });
                row.audio.set_tooltip_text(Some(if info.muted { "Unmute tab" } else { "Mute tab" }));
                row.close.set_visible(!narrow);
                if page.is_selected() {
                    classes.push("selected".into());
                }
                if info.picked {
                    classes.push("picked".into());
                }
                if info.asleep {
                    classes.push("asleep".into());
                }
                if page.needs_attention() {
                    classes.push("attention".into());
                }
                if let Some(group) = info.group {
                    classes.extend(["grouped".into(), group.class()]);
                }
                if let Some((side, shown)) = info.split {
                    classes.push(if side == 0 { "split-first" } else { "split-second" }.into());
                    if shown {
                        classes.push("split-shown".into());
                    }
                }
                if let Some(container) = info.container {
                    classes.extend(["contained".into(), container]);
                }
            }
            Some(Item::Header(id)) => {
                let Some((group, count)) = browser.group(id) else { return };
                row.arrow.set_visible(true);
                row.arrow.set_icon_name(Some(if group.collapsed { "pan-end-symbolic" } else { "pan-down-symbolic" }));
                for widget in [row.icon.upcast_ref::<gtk::Widget>(), row.spinner.upcast_ref(), row.in_use.upcast_ref(), row.audio.upcast_ref()] {
                    widget.set_visible(false);
                }
                row.close.set_visible(false);
                row.title.set_visible(!narrow);
                // The name is a chip as wide as its text; the count takes the rest of the row.
                row.title.set_hexpand(false);
                row.title.set_max_width_chars(16);
                row.count.set_hexpand(true);
                row.arrow.set_hexpand(narrow);
                row.title.set_text(group.label());
                row.count.set_visible(!narrow);
                row.count.set_text(&count.to_string());
                let state = if group.collapsed { "collapsed" } else { "expanded" };
                row.root.set_tooltip_text(Some(&format!("{} — {count} tabs, {state}", group.label())));
                classes.extend(["group-header".into(), group.class()]);
            }
            None => return,
        }
        if narrow {
            classes.push("narrow".into());
        }
        let classes: Vec<_> = classes.iter().map(String::as_str).collect();
        row.root.set_css_classes(&classes);
    }

    /// Repaints the row of a tab after something changed that is not a property of its page:
    /// sleeping, sound, the camera, its group.
    pub fn update(self: &Rc<Self>, page: &adw::TabPage) {
        if !self.active.get() {
            return;
        }
        if page.is_pinned() {
            self.fill_pinned(true);
            return;
        }
        let rows = self.rows.borrow().clone();
        for row in rows.iter().filter(|r| *r.item.borrow() == Some(Item::Tab(page.clone()))) {
            self.paint(row);
        }
    }

    /// Updates the list soon. Many changes in a row, as when a session is restored, cost one pass.
    pub fn sync(self: &Rc<Self>) {
        if !self.active.get() || self.sync_queued.replace(true) {
            return;
        }
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = this)]
            self,
            move || this.sync_now()
        ));
    }

    pub fn sync_now(self: &Rc<Self>) {
        self.sync_queued.set(false);
        let Some(browser) = self.browser.upgrade() else { return };
        let new = if self.active.get() { browser.sidebar_items() } else { vec![] };
        let change = groups::splice(&self.items.borrow(), &new);
        if let Some((position, removed, added)) = change {
            let added: Vec<_> = new[added].iter().map(|i| glib::BoxedAnyObject::new(i.clone())).collect();
            self.items.replace(new);
            self.store.splice(position as u32, removed as u32, &added);
        }
        let rows = self.rows.borrow().clone();
        rows.iter().for_each(|row| self.paint(row)); // Counts and colours, for the rows that exist.
        self.fill_pinned(false);
        self.reveal_selected();
    }

    fn reveal_selected(&self) {
        let selected = self.view.borrow().selected_page();
        let position = self.items.borrow().iter().position(|i| matches!(i, Item::Tab(p) if Some(p) == selected.as_ref()));
        if let Some(position) = position {
            if let Some(list) = &*self.list.borrow() {
                list.scroll_to(position as u32, gtk::ListScrollFlags::NONE, None);
            }
        }
    }

    fn fill_pinned(self: &Rc<Self>, force: bool) {
        let Some(browser) = self.browser.upgrade() else { return };
        let view = self.view.borrow().clone();
        let pages: Vec<adw::TabPage> = if self.active.get() {
            (0..view.n_pinned_pages()).map(|i| view.nth_page(i)).collect()
        } else {
            vec![]
        };
        if !force && pages.iter().eq(self.pinned_pages.borrow().iter().map(|p| &p.0)) {
            return;
        }
        for (page, watch) in self.pinned_pages.take() {
            page.disconnect(watch);
        }
        self.pinned.remove_all();
        self.pinned.set_visible(!pages.is_empty());
        for page in pages {
            let info = browser.row_info(&page);
            let child: gtk::Widget = if let Some(icon) = info.in_use.icon() {
                gtk::Image::builder().icon_name(icon).pixel_size(16).css_classes(["in-use"]).build().upcast()
            } else if page.is_loading() {
                adw::Spinner::builder().width_request(16).height_request(16).build().upcast()
            } else {
                let image = gtk::Image::builder().pixel_size(16).build();
                set_favicon(&image, &page, &view);
                image.upcast()
            };
            let button = gtk::Button::builder()
                .child(&child)
                .tooltip_text(tooltip(&page, info.in_use))
                .css_classes(["flat", "pinned-tab"])
                .build();
            if page.is_selected() {
                button.add_css_class("selected");
            }
            if info.picked {
                button.add_css_class("picked");
            }
            if info.asleep {
                button.add_css_class("asleep");
            }
            if info.audio || info.muted {
                button.add_css_class("sound");
            }
            if let Some((side, shown)) = info.split {
                button.add_css_class(if side == 0 { "split-first" } else { "split-second" });
                if shown {
                    button.add_css_class("split-shown");
                }
            }
            if let Some(container) = info.container {
                button.add_css_class("contained");
                button.add_css_class(&container);
            }
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                page,
                move |_| this.open(&page)
            ));
            let middle = gtk::GestureClick::builder().button(gdk::BUTTON_MIDDLE).build();
            middle.connect_released(clone!(
                #[weak]
                browser,
                #[weak]
                page,
                move |_, _, _, _| browser.close_with_selection(&page)
            ));
            button.add_controller(middle);
            let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
            menu.connect_pressed(clone!(
                #[weak]
                browser,
                #[weak]
                page,
                #[weak]
                button,
                move |_, _, x, y| browser.show_tab_menu(&page, button.upcast_ref(), x, y)
            ));
            button.add_controller(menu);
            self.pinned.insert(&button, -1);
            if let Some(around) = button.parent() {
                // Not on the button, whose own gesture would come first.
                around.add_controller(self.picking(clone!(
                    #[weak]
                    page,
                    #[upgrade_or]
                    None,
                    move || Some(page)
                )));
            }
            // Rebuilding the few pinned icons is simpler than keeping each one up to date.
            let sidebar = Rc::downgrade(self);
            let watch = page.connect_notify_local(None, move |page, _| {
                if let Some(sidebar) = sidebar.upgrade() {
                    let page = page.clone();
                    glib::idle_add_local_once(move || sidebar.update(&page));
                }
            });
            self.pinned_pages.borrow_mut().push((page, watch));
        }
    }

    /// Whether the sidebar is in use. An unused one holds no rows and follows no tabs.
    pub fn set_active(self: &Rc<Self>, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if active {
            self.build_list();
        } else {
            self.scroll.set_child(gtk::Widget::NONE);
            self.list.take();
            for row in self.rows.take() {
                let (item, watch) = (row.item.take(), row.watch.take());
                if let (Some(Item::Tab(page)), Some(watch)) = (item, watch) {
                    page.disconnect(watch);
                }
            }
        }
        self.sync_now();
    }

    /// Icons only.
    pub fn set_narrow(&self, narrow: bool) {
        let icon = if narrow { "sidebar-show-symbolic" } else { "sidebar-show-right-symbolic" };
        self.toggle.set_icon_name(icon);
        self.toggle.set_tooltip_text(Some(if narrow { "Show tab titles" } else { "Show only icons" }));
        self.new_tab_label.set_visible(!narrow);
        let orientation = if narrow { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal };
        self.footer.set_orientation(orientation);
        self.spaces.set_orientation(orientation);
        if let Some(add) = self.spaces.last_child() {
            add.set_halign(if narrow { gtk::Align::Fill } else { gtk::Align::End });
        }
        if narrow {
            self.root.add_css_class("narrow");
        } else {
            self.root.remove_css_class("narrow");
        }
        if self.narrow.replace(narrow) != narrow {
            let rows = self.rows.borrow().clone();
            rows.iter().for_each(|row| self.paint(row));
        }
    }

    pub fn set_width(&self, width: i32) {
        self.root.set_width_request(width);
        // A flow box asks for the width of a full line, so a line must fit the sidebar.
        self.pinned.set_max_children_per_line(((width - 8) / 36).max(1) as u32);
    }

    /// Row widgets alive now, and tabs listed. For tests.
    pub fn counts(&self) -> (usize, usize) {
        (self.rows.borrow().len(), self.items.borrow().len())
    }

    /// What shows a tab: its row or its button among the pinned ones. For tests.
    pub fn widget(&self, page: &adw::TabPage) -> Option<gtk::Widget> {
        if let Some(i) = self.pinned_pages.borrow().iter().position(|(p, _)| p == page) {
            return self.pinned.child_at_index(i as i32)?.child();
        }
        self.rows.borrow().iter().find(|r| *r.item.borrow() == Some(Item::Tab(page.clone()))).map(|r| r.root.clone().upcast())
    }

    /// For tests.
    pub fn items(&self) -> Vec<Item> {
        self.items.borrow().clone()
    }
}
