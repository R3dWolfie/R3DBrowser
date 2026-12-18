//! Workspaces in a window. Each workspace has a tab view of its own here, made when it is first
//! shown or given a tab, so its tabs, pinned tabs and groups are apart from the others' by
//! themselves; the tab bar, the sidebar and the overview are pointed at the one on screen. The
//! tabs of the others are left alone and go to sleep like any tab in the background. The list of
//! workspaces is in `crate::workspaces`.
use super::{Browser, Tab};
use crate::groups::COLORS;
use crate::workspaces::{NONE, Workspace, neighbour};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a window knows about workspaces.
pub(super) struct State {
    /// The tab views made so far, by workspace. The one on screen is always among them.
    views: RefCell<Vec<(u32, adw::TabView)>>,
    current: Cell<u32>,
    /// The switcher in the header bar, for horizontal tabs. Made when there is a second workspace.
    button: RefCell<Option<gtk::MenuButton>>,
}

impl State {
    pub(super) fn new(workspace: u32, view: adw::TabView) -> Self {
        Self { views: RefCell::new(vec![(workspace, view)]), current: Cell::new(workspace), button: RefCell::default() }
    }

    pub(super) fn current(&self) -> u32 {
        self.current.get()
    }
}

/// A workspace's picture: its shape in its colour, or its emoji.
pub(crate) fn icon(workspace: &Workspace, size: i32) -> gtk::Widget {
    let emoji = workspace.icon.trim();
    if workspace.shape().is_none() && !emoji.is_empty() {
        return gtk::Label::builder().label(emoji).css_classes(["workspace-emoji"]).build().upcast();
    }
    let [r, g, b] = COLORS[workspace.color % COLORS.len()].1;
    let color = gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0);
    let shape = workspace.shape().unwrap_or("M8 2.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z");
    gtk::Image::builder().paintable(&crate::containers::picture(shape, &color)).pixel_size(size).build().upcast()
}

/// Where a tab that moves to another tab view goes: after its last tab, or after its last pinned
/// one if the tab is pinned, which it stays.
fn last_place(view: &adw::TabView, page: &adw::TabPage) -> i32 {
    if page.is_pinned() { view.n_pinned_pages() } else { view.n_pages() }
}

impl Tab {
    pub(crate) fn workspace(&self) -> u32 {
        self.workspace.get()
    }
}

impl Browser {
    /// The workspace on screen.
    pub(crate) fn workspace(&self) -> u32 {
        self.spaces.current()
    }

    /// The container that new tabs of the workspace on screen open in.
    pub(super) fn workspace_container(&self) -> Option<u32> {
        self.app.workspaces.get(self.workspace())?.container
    }

    /// The tab view of a workspace. Made now if this window has had no use for it yet.
    pub(super) fn space_view(&self, workspace: u32) -> adw::TabView {
        let made = self.spaces.views.borrow().iter().find(|(id, _)| *id == workspace).map(|(_, view)| view.clone());
        if let Some(view) = made {
            return view;
        }
        let view = adw::TabView::new();
        self.ui.views.add_child(&view);
        self.spaces.views.borrow_mut().push((workspace, view.clone()));
        if let Some(this) = self.me.upgrade() {
            this.watch_view(&view);
        }
        view
    }

    /// The tab view that holds a tab.
    pub(crate) fn view_of(&self, tab: &Tab) -> adw::TabView {
        self.space_view(tab.workspace.get())
    }

    /// Makes a tab the one in front of its workspace. Nothing on screen changes if that is
    /// another workspace than the one shown.
    pub(crate) fn select(&self, tab: &Tab) {
        self.view_of(tab).set_selected_page(&tab.page);
    }

    pub(crate) fn close(&self, tab: &Tab) {
        self.view_of(tab).close_page(&tab.page);
    }

    /// Brings a tab to the front, in whichever workspace it is.
    pub(crate) fn show_tab(self: &Rc<Self>, tab: &Tab) {
        // In front of its own workspace first, so that switching to that wakes no other tab.
        self.select(tab);
        self.show_workspace(tab.workspace.get());
    }

    pub(crate) fn show_page(self: &Rc<Self>, page: &adw::TabPage) {
        if let Some(tab) = self.tab_of(page) {
            self.show_tab(&tab);
        }
    }

    /// Whether the tab is the one in front of the workspace on screen.
    pub(crate) fn in_front(&self, tab: &Tab) -> bool {
        tab.workspace.get() == self.workspace() && tab.page.is_selected()
    }

    /// The tabs of every workspace, in the order of the workspaces and then as shown.
    pub(crate) fn all_pages(&self) -> Vec<Rc<Tab>> {
        let mut order = self.app.workspaces.ids();
        order.insert(0, NONE);
        let views = self.spaces.views.borrow().clone();
        let place = |id: &u32| order.iter().position(|o| o == id).unwrap_or(order.len());
        let mut views: Vec<_> = views.iter().collect();
        views.sort_by_key(|(id, _)| place(id));
        let tabs = self.tabs.borrow();
        let of = |page: adw::TabPage| tabs.iter().find(|t| t.page == page).cloned();
        views.iter().flat_map(|(_, view)| (0..view.n_pages()).filter_map(|i| of(view.nth_page(i))).collect::<Vec<_>>()).collect()
    }

    /// How many tabs this window has in a workspace.
    fn workspace_tabs(&self, workspace: u32) -> usize {
        self.tabs.borrow().iter().filter(|t| t.workspace.get() == workspace).count()
    }

    // ---- Following a tab view ----

    /// Follows what happens to the tabs of a workspace. Each tab view is handed over once.
    pub(super) fn watch_view(self: &Rc<Self>, view: &adw::TabView) {
        macro_rules! on {
            (|$this:ident $(, $arg:pat_param)*| $body:expr) => {
                clone!(#[weak(rename_to = $this)] self, move |$($arg),*| { $body; })
            };
        }
        // Every tab shortcut is an action, so that the user can change it.
        view.set_shortcuts(adw::TabViewShortcuts::empty());
        self.set_tab_menu(view);
        view.connect_selected_page_notify(on!(|this, view| {
            // In a workspace that is not on screen, nothing comes to the front.
            if this.tab_view() == *view {
                this.selected();
                // A collapsed group shows only its selected tab, so the sidebar's rows may change.
                if let Some(sidebar) = this.sidebar() {
                    sidebar.sync();
                }
                this.selection_moved();
            }
        }));
        view.connect_close_page(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |view, page| {
                this.closing(page);
                view.close_page_finish(page, true);
                glib::Propagation::Stop
            }
        ));
        view.connect_page_attached(on!(|this, view, page, _| this.attached(view, page)));
        view.connect_page_detached(on!(|this, view, page, _| this.detached(view, page)));
        view.connect_page_reordered(on!(|this, view, page, _| {
            if this.tab_view() == *view {
                this.reordered(page);
            }
            this.container_marks_moved();
        }));
        view.connect_n_pinned_pages_notify(on!(|this, _| {
            this.tidy_soon();
            this.container_marks_moved();
        }));
        view.connect_indicator_activated(on!(|this, _, page| this.toggle_mute_page(page)));
        view.connect_create_window(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            None,
            move |_| {
                let new = this.app.open_window(this.private);
                new.window.present();
                Some(new.tab_view())
            }
        ));
        view.connect_setup_menu(on!(|this, _, page| this.setup_tab_menu(page)));
    }

    /// A tab view lost its last tab. The window goes with its last tab; a workspace that is on
    /// screen while others still have tabs gets a new one instead.
    pub(super) fn emptied(self: &Rc<Self>, view: &adw::TabView) {
        if self.tabs.borrow().is_empty() {
            self.window.close();
        } else if self.tab_view() == *view {
            self.new_tab();
        }
    }

    /// The workspace of a tab view of this window.
    pub(super) fn workspace_of_view(&self, view: &adw::TabView) -> u32 {
        self.spaces.views.borrow().iter().find(|(_, v)| v == view).map_or(self.workspace(), |(id, _)| *id)
    }

    // ---- Switching ----

    /// Puts another workspace on screen, without loading anything.
    fn set_workspace(&self, workspace: u32) {
        let view = self.space_view(workspace);
        self.spaces.current.set(workspace);
        self.ui.tab_view.replace(view.clone());
        self.ui.views.set_visible_child(&view);
        if let Some(sidebar) = self.sidebar() {
            sidebar.set_view(&view);
        }
        let bar = &self.ui.tab_bar;
        if bar.view().is_some() {
            // Hidden while it changes tabs: hiding ends its animations, which need the tabs they
            // are of. Shown again before the next frame, so nothing is seen of it.
            bar.set_visible(false);
            bar.set_view(Some(&view));
            bar.set_visible(true);
        }
    }

    /// Shows the tabs of another workspace. Those of the one left stay as they are.
    pub fn show_workspace(self: &Rc<Self>, workspace: u32) {
        if !self.normal() || workspace == self.workspace() || self.app.workspaces.get(workspace).is_none() {
            return;
        }
        self.leave_overview();
        self.clear_selection();
        self.set_workspace(workspace);
        if self.tab_view().n_pages() == 0 {
            self.new_tab();
        } else {
            self.selected();
        }
        self.tidy_groups();
        self.show_workspaces();
        self.app.save_session_soon();
    }

    /// The same for a window whose tabs are about to be restored: nothing is opened in it.
    pub(super) fn restore_workspace(&self, workspace: u32) {
        if self.normal() && workspace != self.workspace() && self.app.workspaces.get(workspace).is_some() {
            self.set_workspace(workspace);
            if let Some(this) = self.me.upgrade() {
                this.show_workspaces();
            }
        }
    }

    pub fn cycle_workspace(self: &Rc<Self>, forward: bool) {
        if let Some(next) = neighbour(&self.app.workspaces.ids(), self.workspace(), forward) {
            self.show_workspace(next);
        }
    }

    /// Moves tabs to another workspace of this window, where they are the last ones.
    pub(crate) fn move_to_workspace(self: &Rc<Self>, tabs: &[Rc<Tab>], workspace: u32) {
        let Some(to) = self.app.workspaces.get(workspace).filter(|_| self.normal()) else { return };
        let tabs: Vec<_> = tabs.iter().filter(|t| t.workspace.get() != workspace).cloned().collect();
        if tabs.is_empty() {
            return;
        }
        self.clear_selection();
        self.step_aside(&tabs);
        let view = self.space_view(workspace);
        let front = view.selected_page();
        for tab in &tabs {
            // Groups belong to a workspace; a split view ends as its tab leaves.
            tab.group.set(None);
            let from = self.view_of(tab);
            tab.workspace.set(workspace);
            from.transfer_page(&tab.page, &view, last_place(&view, &tab.page));
            tab.last_used.set(std::time::Instant::now());
            self.tab_changed(tab);
        }
        // A tab view puts a tab that arrives in front; that workspace keeps the one it had.
        if let Some(front) = front {
            view.set_selected_page(&front);
        }
        self.tidy_groups();
        self.app.save_session_soon();
        let what = if tabs.len() == 1 { "Tab moved".to_string() } else { format!("{} tabs moved", tabs.len()) };
        self.toast(&format!("{what} to {}", to.label()));
    }

    /// A workspace is being deleted: its tabs here move to `keep`, or close. Then its tab view goes.
    pub(crate) fn workspace_deleted(self: &Rc<Self>, workspace: u32, keep: Option<u32>) {
        let made = self.spaces.views.borrow().iter().find(|(id, _)| *id == workspace).map(|(_, view)| view.clone());
        let Some(view) = made else { return };
        let tabs: Vec<_> = self.all_pages().into_iter().filter(|t| t.workspace.get() == workspace).collect();
        // None of them loads only because the one before it left.
        self.arriving.set(true);
        match keep {
            Some(keep) => {
                // All of them go, in their order, so their groups stay whole.
                let to = self.space_view(keep);
                let front = to.selected_page();
                for tab in &tabs {
                    tab.workspace.set(keep);
                    tab.picked.set(false);
                    view.transfer_page(&tab.page, &to, last_place(&to, &tab.page));
                }
                // The workspace they arrive in keeps its tab in front.
                if let Some(front) = front {
                    to.set_selected_page(&front);
                }
            }
            None => tabs.iter().for_each(|tab| view.close_page(&tab.page)),
        }
        self.arriving.set(false);
        if self.workspace() == workspace {
            self.show_workspace(keep.unwrap_or_else(|| self.app.workspaces.ids().into_iter().find(|id| *id != workspace).unwrap_or(workspace)));
        }
        if self.workspace() != workspace {
            self.spaces.views.borrow_mut().retain(|(id, _)| *id != workspace);
            self.ui.views.remove(&view);
        }
        self.tidy_groups();
    }

    // ---- The switchers ----

    /// Brings the row in the sidebar and the button in the header bar up to date. Call when a
    /// workspace is made, changed, deleted or shown.
    pub(crate) fn show_workspaces(self: &Rc<Self>) {
        let all = self.app.workspaces.all();
        if let Some(sidebar) = self.sidebar() {
            sidebar.show_workspaces(&all, self.workspace());
        }
        let wanted = self.normal() && all.len() > 1;
        if wanted && self.spaces.button.borrow().is_none() {
            let button = gtk::MenuButton::builder().css_classes(["flat", "workspace-button"]).build();
            button.set_create_popup_func(clone!(
                #[weak(rename_to = this)]
                self,
                move |button| button.set_popover(Some(&this.workspace_menu()))
            ));
            self.ui.header.pack_start(&button);
            self.spaces.button.replace(Some(button));
        }
        let button = self.spaces.button.borrow().clone();
        let Some(button) = button else { return };
        // The sidebar has its own row.
        button.set_visible(wanted && !self.app.settings.borrow().vertical_tabs);
        if let Some(current) = self.app.workspaces.get(self.workspace()) {
            button.set_child(Some(&icon(&current, 16)));
            button.set_tooltip_text(Some(&format!("Workspace: {}", current.label())));
        }
    }

    pub(super) fn workspace_button(&self) -> Option<gtk::MenuButton> {
        self.spaces.button.borrow().clone()
    }

    /// The list under the button in the header bar. Made each time it opens.
    fn workspace_menu(self: &Rc<Self>) -> gtk::Popover {
        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["menu-page", "workspace-menu"]).build();
        let popover = gtk::Popover::builder().child(&page).css_classes(["main-menu"]).build();
        let entry = |picture: &gtk::Widget, label: &str, hint: &str| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.append(picture);
            line.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build());
            line.append(&gtk::Label::builder().label(hint).css_classes(["key-hint"]).build());
            gtk::Button::builder().child(&line).css_classes(["flat", "menu-item"]).build()
        };
        for workspace in self.app.workspaces.all() {
            let count = self.workspace_tabs(workspace.id);
            let button = entry(&icon(&workspace, 16), workspace.label(), &count.to_string());
            if workspace.id == self.workspace() {
                button.add_css_class("current");
            }
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                popover,
                move |_| {
                    popover.popdown();
                    this.show_workspace(workspace.id);
                }
            ));
            page.append(&button);
        }
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        for (label, action) in [("New Workspace", "new-workspace"), ("Edit Workspace…", "edit-workspace")] {
            let button = entry(&gtk::Image::new().upcast(), label, "");
            let window = self.window.clone();
            button.connect_clicked(clone!(
                #[weak]
                popover,
                move |_| {
                    popover.popdown();
                    gio::prelude::ActionGroupExt::activate_action(&window, action, None);
                }
            ));
            page.append(&button);
        }
        popover
    }

    /// "Move to Workspace" for a tab's menu, if there is another workspace.
    pub(super) fn add_workspace_menu(&self, menu: &gio::Menu, label: &str) {
        let others = gio::Menu::new();
        for workspace in self.app.workspaces.all().iter().filter(|w| w.id != self.workspace() && self.normal()) {
            let item = gio::MenuItem::new(Some(&workspace.label().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.move-to-workspace"), Some(&workspace.id.to_variant()));
            others.append_item(&item);
        }
        if others.n_items() > 0 {
            menu.append_submenu(Some(label), &others);
        }
    }

    pub(super) fn connect_workspaces(self: &Rc<Self>) {
        let action = gio::SimpleAction::new("move-to-workspace", Some(glib::VariantTy::UINT32));
        action.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, id| {
                if let Some(id) = id.and_then(|v| v.get::<u32>()) {
                    this.move_to_workspace(&this.targets(), id);
                }
            }
        ));
        self.window.add_action(&action);
        self.show_workspaces();
    }

    // ---- Making, changing and deleting ----

    pub fn new_workspace(self: &Rc<Self>) {
        if self.private {
            return self.toast("Private windows have no workspaces");
        }
        match self.app.workspaces.add("") {
            Ok(workspace) => {
                self.app.workspaces_changed();
                self.show_workspace(workspace.id);
                self.edit_workspace(workspace.id);
            }
            Err(e) => self.toast(&format!("Could not save the workspaces: {e}")),
        }
    }

    /// The window for a workspace's name, picture, colour and container, and for deleting it.
    pub fn edit_workspace(self: &Rc<Self>, id: u32) {
        let Some(workspace) = self.app.workspaces.get(id).filter(|_| self.normal()) else { return };
        let app = self.app.clone();
        let change = move |edit: &dyn Fn(&mut Workspace)| {
            if let Err(e) = app.workspaces.edit(id, edit) {
                app.toast(&format!("Could not save the workspaces: {e}"));
            }
            app.workspaces_changed();
        };
        let change = Rc::new(change);

        let name = adw::EntryRow::builder().title("Name").text(&workspace.name).max_length(24).build();
        let emoji = adw::EntryRow::builder().title("Or an emoji as its picture").max_length(8).build();
        if workspace.shape().is_none() {
            emoji.set_text(&workspace.icon);
        }
        let fields = adw::PreferencesGroup::new();
        fields.add(&name);

        // The shapes, in a colour that both palettes show.
        let grey = gdk::RGBA::new(0.55, 0.55, 0.6, 1.0);
        let shapes = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(6)
            .min_children_per_line(6)
            .halign(gtk::Align::Center)
            .row_spacing(4)
            .column_spacing(4)
            .build();
        let mut buttons: Vec<gtk::ToggleButton> = vec![];
        for (shape, label, path) in crate::workspaces::icons() {
            let picture = gtk::Image::builder().paintable(&crate::containers::picture(path, &grey)).pixel_size(18).build();
            let button = gtk::ToggleButton::builder()
                .child(&picture)
                .tooltip_text(label)
                .active(workspace.icon == shape)
                .css_classes(["flat", "workspace-shape"])
                .build();
            if let Some(first) = buttons.first() {
                button.set_group(Some(first));
            }
            button.connect_toggled(clone!(
                #[strong]
                change,
                #[weak]
                emoji,
                move |button| {
                    if button.is_active() {
                        emoji.set_text("");
                        change(&|w| w.icon = shape.into());
                    }
                }
            ));
            shapes.insert(&button, -1);
            buttons.push(button);
        }
        emoji.connect_changed(clone!(
            #[strong]
            change,
            move |emoji| {
                let text = emoji.text().trim().to_string();
                if !text.is_empty() {
                    buttons.iter().for_each(|b| b.set_active(false));
                    change(&|w| w.icon = text.clone());
                }
            }
        ));
        let pictures = adw::PreferencesGroup::new();
        pictures.add(&emoji);

        let colors = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
        let mut first: Option<gtk::ToggleButton> = None;
        for (i, (label, _)) in COLORS.iter().enumerate() {
            let swatch = gtk::ToggleButton::builder()
                .tooltip_text(*label)
                .active(i == workspace.color % COLORS.len())
                .css_classes(["group-swatch".to_string(), format!("group-{i}")])
                .build();
            match &first {
                Some(first) => swatch.set_group(Some(first)),
                None => first = Some(swatch.clone()),
            }
            swatch.connect_toggled(clone!(
                #[strong]
                change,
                move |swatch| {
                    if swatch.is_active() {
                        change(&|w| w.color = i);
                    }
                }
            ));
            colors.append(&swatch);
        }

        // Where its new tabs open.
        let containers = self.app.containers.all();
        let mut names = vec!["No container".to_string()];
        names.extend(containers.iter().map(|c| c.label().to_string()));
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let at = workspace.container.and_then(|id| containers.iter().position(|c| c.id == id)).map_or(0, |at| at + 1);
        let container = adw::ComboRow::builder()
            .title("New tabs open in")
            .model(&gtk::StringList::new(&names))
            .selected(at as u32)
            .build();
        container.connect_selected_notify(clone!(
            #[strong]
            change,
            move |row| {
                let chosen = (row.selected() as usize).checked_sub(1).and_then(|at| containers.get(at)).map(|c| c.id);
                change(&|w| w.container = chosen);
            }
        ));
        let tabs = adw::PreferencesGroup::new();
        tabs.add(&container);

        let delete = gtk::Button::builder().label("Delete Workspace…").css_classes(["destructive-action"]).build();
        // The last workspace stays.
        delete.set_visible(self.app.workspaces.all().len() > 1);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(6)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        for part in [fields.upcast_ref::<gtk::Widget>(), shapes.upcast_ref(), pictures.upcast_ref(), colors.upcast_ref(), tabs.upcast_ref()] {
            content.append(part);
        }
        content.append(&delete);
        let toolbar = adw::ToolbarView::builder().content(&content).build();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        let dialog = adw::Dialog::builder().title("Workspace").content_width(400).child(&toolbar).build();

        name.connect_changed(clone!(
            #[strong]
            change,
            move |name| {
                let text = name.text().to_string();
                change(&|w| w.name = text.clone());
            }
        ));
        name.connect_entry_activated(clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        delete.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            dialog,
            move |_| {
                dialog.close();
                this.delete_workspace(id);
            }
        ));
        dialog.present(Some(&self.window));
        name.grab_focus();
    }

    /// Asks before a workspace is deleted, and what is to become of its tabs.
    pub fn delete_workspace(self: &Rc<Self>, id: u32) {
        let all = self.app.workspaces.all();
        let Some(workspace) = all.iter().find(|w| w.id == id).filter(|_| all.len() > 1) else { return };
        let others: Vec<Workspace> = all.iter().filter(|w| w.id != id).cloned().collect();
        let count: usize = self.app.windows.borrow().iter().map(|w| w.workspace_tabs(id)).sum();
        let dialog = adw::AlertDialog::builder().heading(format!("Delete “{}”?", workspace.label())).build();
        dialog.add_response("cancel", "Cancel");
        let to = gtk::DropDown::from_strings(&others.iter().map(Workspace::label).collect::<Vec<_>>());
        if count == 0 {
            dialog.set_body("It has no tabs.");
            dialog.add_response("close", "Delete");
        } else {
            let tabs = if count == 1 { "Its tab".to_string() } else { format!("Its {count} tabs") };
            dialog.set_body(&format!("{tabs} can move to another workspace, or close with it."));
            dialog.add_response("close", if count == 1 { "Close Tab" } else { "Close Tabs" });
            dialog.add_response("move", if count == 1 { "Move Tab" } else { "Move Tabs" });
            dialog.set_response_appearance("move", adw::ResponseAppearance::Suggested);
            dialog.set_default_response(Some("move"));
            if others.len() > 1 {
                let line = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).build();
                line.append(&gtk::Label::new(Some("Move to")));
                line.append(&to);
                dialog.set_extra_child(Some(&line));
            }
        }
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        dialog.connect_response(None, clone!(
            #[weak(rename_to = this)]
            self,
            move |_, response| {
                let keep = others.get(to.selected() as usize).map(|w| w.id).filter(|_| response == "move");
                if response != "cancel" {
                    this.app.delete_workspace(id, keep);
                }
            }
        ));
        dialog.present(Some(&self.window));
    }
}

impl crate::app::App {
    /// The workspace of the window in use, for a window that is about to open.
    pub fn front_workspace(&self) -> u32 {
        let active = self.gtk.active_window();
        let windows = self.windows.borrow();
        let mut normal = windows.iter().filter(|w| w.normal());
        let front = normal.clone().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(normal.next());
        front.map_or(self.workspaces.first(), |w| w.workspace())
    }

    /// Call after a workspace was made, changed or deleted.
    pub fn workspaces_changed(&self) {
        for window in self.windows.borrow().clone() {
            window.show_workspaces();
        }
    }

    /// Deletes a workspace. Its tabs move to `keep` in every window, or close.
    pub fn delete_workspace(self: &Rc<Self>, id: u32, keep: Option<u32>) {
        if self.workspaces.all().len() < 2 || self.workspaces.get(id).is_none() {
            return;
        }
        let keep = keep.filter(|keep| *keep != id && self.workspaces.get(*keep).is_some());
        // Off the list first, so that no window turns to it again.
        match self.workspaces.remove(id) {
            Ok(_) => {
                for window in self.windows.borrow().clone() {
                    window.workspace_deleted(id, keep);
                }
            }
            Err(e) => self.toast(&format!("Could not save the workspaces: {e}")),
        }
        self.workspaces_changed();
        self.save_session_soon();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::Item;
    use crate::testing::{self, page, pause, serve, until};
    use crate::workspaces::HOME;
    use serde_json::Value;
    use webkit6::prelude::*;

    fn titles(browser: &Browser) -> String {
        browser.pages().iter().map(|t| t.page.title().to_string()).collect::<Vec<_>>().join(",")
    }

    fn listed(browser: &Browser) -> String {
        let sidebar = browser.sidebar().unwrap();
        sidebar.sync_now();
        let name = |item: &Item| match item {
            Item::Header(id) => format!("[{}]", browser.group(*id).unwrap().0.label()),
            Item::Tab(page) => page.title().into(),
        };
        sidebar.items().iter().map(name).collect::<Vec<_>>().join(",")
    }

    async fn open(browser: &Rc<Browser>, base: &str, name: &str) -> Rc<Tab> {
        browser.open(&format!("{base}/{name}"), true);
        let view = browser.current_view().unwrap();
        until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == format!("Tab {name}"))).await;
        browser.current().unwrap()
    }

    fn served() -> (soup::Server, String, Rc<RefCell<Vec<String>>>) {
        serve(|path, message| page(message, &format!("<!doctype html><title>Tab {}</title><body>page", &path[1..])))
    }

    fn act(browser: &Browser, action: &str) {
        gio::prelude::ActionGroupExt::activate_action(&browser.window, action, None);
    }

    /// The buttons of the workspaces in the sidebar's row, by their tooltips.
    fn row(browser: &Browser) -> Vec<String> {
        let sidebar = browser.sidebar().unwrap();
        let mut found = vec![];
        let mut stack = vec![sidebar.root.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = stack.pop() {
            if widget.has_css_class("workspace") || widget.has_css_class("workspace-add") {
                let mark = if widget.has_css_class("selected") { "*" } else { "" };
                found.push(format!("{}{mark}", widget.tooltip_text().unwrap_or_default()));
            } else {
                let children: Vec<_> = std::iter::successors(widget.first_child(), |c| c.next_sibling()).collect();
                stack.extend(children.into_iter().rev());
            }
        }
        found
    }

    #[gtk::test]
    #[ignore]
    fn switching_workspaces_hides_and_shows_the_right_tabs() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = served();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.change(|s| s.vertical_tabs = true);
            // With the one workspace every profile has, only the button for another is there.
            assert_eq!(row(&browser), ["New workspace"]);
            assert!(browser.workspace_button().is_none() && browser.workspace() == HOME);
            browser.close(&browser.pages()[0]); // The blank tab it started with.
            let a = open(&browser, &base, "a").await;
            let b = open(&browser, &base, "b").await;
            let c = open(&browser, &base, "c").await;
            assert_eq!(titles(&browser), "Tab a,Tab b,Tab c");

            // A new workspace starts with a new tab, and shows only its own.
            act(&browser, "new-workspace");
            let work = app.workspaces.all()[1].id;
            until("the editor", || browser.window.visible_dialog().is_some()).await;
            // What is typed and chosen in it is kept at once.
            let editor = browser.window.visible_dialog().unwrap();
            let name = {
                let mut stack = vec![editor.clone().upcast::<gtk::Widget>()];
                std::iter::from_fn(move || {
                    let widget = stack.pop()?;
                    stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                    Some(widget)
                })
                .find_map(|w| w.downcast::<adw::EntryRow>().ok().filter(|row| row.title() == "Name"))
                .expect("a field for the name")
            };
            name.set_text("Work");
            testing::button(&editor, "Briefcase").unwrap().emit_clicked();
            testing::button(&editor, "Purple").unwrap().emit_clicked();
            let made = app.workspaces.get(work).unwrap();
            assert_eq!((made.name.as_str(), made.icon.as_str(), made.color), ("Work", "briefcase", 6));
            assert_eq!(row(&browser), ["Home", "Work*", "New workspace"]);
            testing::shot("workspace-editor").await;
            if std::env::var("SHOTS").is_ok() {
                app.change(|s| s.scheme = crate::settings::Scheme::Light);
                testing::shot("workspace-editor-light").await;
                app.change(|s| s.scheme = crate::settings::Scheme::Dark);
            }
            browser.window.visible_dialog().unwrap().close();
            assert_eq!((browser.workspace(), titles(&browser).as_str(), listed(&browser).as_str()), (work, "New Tab", "New Tab"));
            assert_eq!(row(&browser), ["Home", "Work*", "New workspace"]);
            let loads = requests.borrow().len();
            let x = open(&browser, &base, "x").await;
            browser.close(&browser.pages()[0]);
            let y = open(&browser, &base, "y").await;
            assert_eq!(listed(&browser), "Tab x,Tab y");
            assert_eq!(x.workspace(), work);
            // The tab that was in front of Home is behind now: it may sleep, and Home's others too.
            assert!(!browser.on_screen(&c) && !browser.in_front(&c) && c.view().is_some());
            let sleepy = browser.sleepy_tabs();
            assert!(sleepy.iter().any(|t| Rc::ptr_eq(t, &c)), "the tab in front of a workspace out of sight cannot sleep");
            assert_eq!(sleepy.len(), 4);
            assert!(!c.view().unwrap().is_mapped() && y.view().unwrap().is_mapped());

            // Groups and pinned tabs are a workspace's own.
            browser.tab_view().set_page_pinned(&x.page, true);
            let reading = browser.start_group(&y);
            assert_eq!(browser.groups().len(), 1);
            testing::shot("workspaces-sidebar").await;
            if std::env::var("SHOTS").is_ok() {
                app.change(|s| s.scheme = crate::settings::Scheme::Light);
                testing::shot("workspaces-sidebar-light").await;
                app.change(|s| s.scheme = crate::settings::Scheme::Dark);
            }

            // Back and forth with the keys' commands, around the ends. Nothing loads again.
            act(&browser, "next-workspace");
            assert_eq!((browser.workspace(), listed(&browser).as_str()), (HOME, "Tab a,Tab b,Tab c"));
            assert!(browser.groups().is_empty() && browser.tab_view().n_pinned_pages() == 0);
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &c) && c.view().unwrap().is_mapped() && !y.view().unwrap().is_mapped());
            assert_eq!(row(&browser), ["Home*", "Work", "New workspace"]);
            until("the window to be named after the tab in front", || browser.window.title().is_some_and(|t| t.starts_with("Tab c"))).await;
            act(&browser, "previous-workspace");
            assert_eq!((browser.workspace(), listed(&browser).as_str()), (work, "[Unnamed group],Tab y"));
            assert_eq!(browser.tab_view().n_pinned_pages(), 1);
            act(&browser, "previous-workspace");
            assert_eq!(requests.borrow().len(), loads + 2, "switching loaded a page again");
            assert_eq!(app.keys("next-workspace"), ["<Ctrl><Alt>Page_Down"]);
            assert_eq!(app.keys("previous-workspace"), ["<Ctrl><Alt>Page_Up"]);

            // The horizontal tab bar shows the same tabs, and the header bar has the switcher.
            app.change(|s| s.vertical_tabs = false);
            assert!(browser.ui.tab_bar.view() == Some(browser.tab_view()) && browser.tab_view().n_pages() == 3);
            let button = browser.workspace_button().expect("a button for the workspaces");
            assert!(button.is_visible() && button.tooltip_text().is_some_and(|t| t == "Workspace: Home"));
            button.popup();
            testing::shot("workspaces-header").await;
            button.popdown();
            browser.show_workspace(work);
            assert!(browser.ui.tab_bar.view() == Some(browser.tab_view()) && browser.tab_view().n_pages() == 2);
            browser.show_workspace(HOME);
            app.change(|s| s.vertical_tabs = true);
            assert!(!button.is_visible());

            // A tab's menu moves it, and several selected ones, to another workspace.
            browser.pick(&a.page, false, true);
            browser.fill_tab_menu(&a);
            browser.menu_tab.replace(Rc::downgrade(&a));
            let labels = |menu: &gio::Menu| {
                let mut found = vec![];
                let mut menus: Vec<gio::MenuModel> = vec![menu.clone().upcast()];
                while let Some(menu) = menus.pop() {
                    for i in 0..menu.n_items() {
                        found.extend(menu.item_attribute_value(i, "label", None).and_then(|l| l.get::<String>()));
                        menus.extend(menu.item_link(i, "section"));
                        menus.extend(menu.item_link(i, "submenu"));
                    }
                }
                found
            };
            let shown = labels(&browser.tab_view().menu_model().and_downcast::<gio::Menu>().unwrap());
            assert!(shown.iter().any(|l| l == "Move 2 Tabs to Workspace") && shown.iter().any(|l| l == "Work"), "{shown:?}");
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "move-to-workspace", Some(&work.to_variant()));
            browser.menu_tab.take();
            assert_eq!(listed(&browser), "Tab b");
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &b) && a.workspace() == work && c.workspace() == work);
            let views = |tab: &Rc<Tab>| tab.view().is_some();
            assert!(views(&a) && views(&c), "a tab that moved was loaded again or put to sleep");
            browser.show_workspace(work);
            assert_eq!(listed(&browser), "[Unnamed group],Tab y,Tab a,Tab c");
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &y), "moving tabs to a workspace changed its tab in front");

            // A workspace with a container opens its new tabs in it.
            app.workspaces.edit(work, |w| w.container = Some(2)).unwrap();
            act(&browser, "new-tab");
            assert_eq!(browser.current().unwrap().container(), Some(2));
            browser.close_tab();
            browser.show_workspace(HOME);
            act(&browser, "new-tab");
            assert_eq!(browser.current().unwrap().container(), None);
            browser.close_tab();

            // Closing the last tab of a workspace leaves a new one, while another has tabs.
            browser.close(&b);
            until("a new tab", || titles(&browser) == "New Tab").await;
            assert_eq!(app.windows.borrow().len(), 1);

            // Deleting a workspace asks first, and moves its tabs or closes them.
            browser.delete_workspace(work);
            until("the question", || browser.window.visible_dialog().is_some()).await;
            let question = browser.window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
            assert_eq!(question.heading().as_deref(), Some("Delete “Work”?"));
            assert_eq!(question.body().as_str(), "Its 4 tabs can move to another workspace, or close with it.");
            testing::shot("workspace-delete").await;
            question.emit_by_name::<()>("response", &[&"move"]);
            question.close();
            until("the workspace to go", || app.workspaces.all().len() == 1).await;
            assert_eq!(listed(&browser), "New Tab,[Unnamed group],Tab y,Tab a,Tab c");
            assert_eq!(browser.tab_view().n_pinned_pages(), 1);
            assert_eq!(browser.group(reading).map(|g| g.1), Some(1), "a group did not come along whole");
            assert_eq!(browser.spaces.views.borrow().len(), 1);
            assert_eq!(row(&browser), ["New workspace"]);
            assert!(browser.workspace_button().is_some_and(|b| !b.is_visible()));
            assert_eq!(requests.borrow().len(), loads + 2);

            // And the other way: its tabs close with it.
            let play = app.workspaces.add("Play").unwrap().id;
            app.workspaces_changed();
            browser.move_to_workspace(&[a.clone(), c.clone()], play);
            browser.show_workspace(play);
            app.delete_workspace(play, None);
            assert_eq!((browser.workspace(), app.workspaces.ids()), (HOME, vec![HOME]));
            assert_eq!(listed(&browser), "New Tab,[Unnamed group],Tab y");
            pause(200).await;
            assert_eq!(app.windows.borrow().len(), 1);

            // A private window has none.
            let private = app.open_window(true);
            assert_eq!(private.workspace(), NONE);
            private.new_workspace();
            assert_eq!(app.workspaces.all().len(), 1);
        });
    }

    #[gtk::test]
    #[ignore]
    fn workspaces_come_back_with_the_session() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = served();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            // As after some months of use, so that a time of use can lie in the past.
            app.clock.set(crate::tidy::Clock { wall: crate::history::now() as u64, age: 9_000_000 });
            browser.close(&browser.pages()[0]);
            open(&browser, &base, "a").await;
            let b = open(&browser, &base, "b").await;
            let work = app.workspaces.add("Work").unwrap().id;
            let play = app.workspaces.add("Play").unwrap().id;
            app.workspaces_changed();
            browser.select(&browser.pages()[0]);
            browser.show_workspace(work);
            browser.close(&browser.pages()[0]);
            let x = open(&browser, &base, "x").await;
            let y = open(&browser, &base, "y").await;
            open(&browser, &base, "z").await;
            browser.tab_view().set_page_pinned(&x.page, true);
            let group = browser.start_group(&y);
            browser.change_group(group, |g| g.name = "Reading".into());
            browser.select(&y);
            browser.set_used(&b, 5);

            let saved = browser.session_json();
            let tab = |at: usize, key: &str| saved["tabs"][at][key].clone();
            assert_eq!(saved["workspace"], work);
            assert_eq!(testing::tabs(&saved)[0], serde_json::json!({ "uri": format!("{base}/a"), "title": "Tab a", "pinned": false, "front": true }));
            assert_eq!((tab(1, "used"), tab(1, "workspace"), tab(1, "front")), (5.into(), Value::Null, Value::Null));
            assert_eq!((tab(2, "workspace"), tab(2, "pinned"), tab(3, "group")), (work.into(), true.into(), group.into()));
            assert_eq!(saved["selected"], 3);
            let loads = requests.borrow().len();
            app.save_session();
            let file: Value = serde_json::from_slice(&std::fs::read(data.path().join("session.json")).unwrap()).unwrap();
            assert!(file["clock"]["wall"].as_u64().is_some_and(|wall| wall > 1_700_000_000), "{}", file["clock"]);

            let again = testing::app(data.path()).await;
            let restored = again.front();
            until("the tabs to come back", || restored.all_pages().len() == 5).await;
            assert_eq!(again.workspaces.ids(), [HOME, work, play]);
            assert_eq!(restored.workspace(), work);
            let view = restored.current_view().expect("the tab in front is awake");
            until("the tab in front to load", || !view.is_loading() && view.title().is_some_and(|t| t == "Tab y")).await;
            assert_eq!(titles(&restored), "Tab x,Tab y,Tab z");
            assert_eq!((restored.tab_view().n_pinned_pages(), restored.groups()[0].label()), (1, "Reading"));
            assert_eq!(testing::tabs(&restored.session_json()), testing::tabs(&saved));
            assert_eq!(restored.session_json()["workspace"], work);
            // Only the tab on screen was loaded; Home's wait for their workspace to be shown.
            assert_eq!((restored.loaded_tabs(), requests.borrow().len()), (1, loads + 1));
            assert_eq!(restored.all_pages()[1].used.get(), 5, "when a tab was last used is not kept");
            restored.show_workspace(HOME);
            let view = restored.current_view().expect("its tab in front wakes");
            until("Home's tab in front", || !view.is_loading() && view.title().is_some_and(|t| t == "Tab a")).await;
            assert_eq!((titles(&restored).as_str(), restored.loaded_tabs()), ("Tab a,Tab b", 2));
            // A workspace nothing was open in starts with a new tab.
            restored.show_workspace(play);
            assert_eq!(titles(&restored), "New Tab");

            // A workspace deleted while the browser was not running: its tabs are in the first one.
            let old = again.open_window(false);
            old.restore(&serde_json::json!({ "workspace": 77, "tabs": [
                { "uri": format!("{base}/gone"), "title": "Gone", "workspace": 77 },
                { "uri": format!("{base}/old"), "title": "Old" },
            ] }));
            assert_eq!((old.workspace(), titles(&old).as_str()), (HOME, "Gone,Old"));
        });
    }

    /// What a workspace out of sight gives back: its tabs sleep like any tab in the background,
    /// the one that was in front of it too. Three windows would keep three pages awake. Prints
    /// what that is in memory, for pages that hold a few megabytes of text each.
    #[gtk::test]
    #[ignore]
    fn the_tabs_of_a_workspace_out_of_sight_sleep() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| {
            let body = "<script>keep = Array.from({length: 400000}, (_, i) => 'line ' + i + ' of text that a page holds')</script>";
            page(message, &format!("<!doctype html><title>Tab {}</title><body>page{body}", &path[1..]));
        });
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.close(&browser.pages()[0]);
            // Of different sites, so that each has a process of its own.
            let a = open(&browser, &base, "a").await;
            let work = app.workspaces.add("Work").unwrap().id;
            browser.show_workspace(work);
            browser.close(&browser.pages()[0]);
            let b = open(&browser, &other, "b").await;
            let used = async || {
                pause(4000).await;
                gio::spawn_blocking(crate::tasks::used).await.unwrap() >> 20
            };
            let awake = used().await;
            assert_eq!(browser.loaded_tabs(), 2);

            // What the browser does by itself once a tab has been left alone for long enough.
            browser.sleep_idle_tabs(std::time::Duration::ZERO, std::time::Duration::ZERO);
            assert!(a.view().is_none(), "the tab in front of a workspace out of sight stays awake");
            assert!(b.view().is_some(), "the tab on screen was put to sleep");
            app.free_spare_processes();
            let asleep = used().await;
            println!("whole browser with two workspaces, a page in front of each: {awake} MB; with the hidden one asleep: {asleep} MB");

            // A tab playing sound would stay; one that sleeps wakes when its workspace is shown.
            browser.show_workspace(HOME);
            let view = a.view().expect("the tab in front wakes with its workspace");
            until("its page", || !view.is_loading() && view.title().is_some_and(|t| t == "Tab a")).await;
        });
    }
}
