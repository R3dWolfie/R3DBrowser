//! Workspaces in a window: separate sets of tabs, as on Linux, with the same list in
//! `workspaces.json`. The tab view of the window holds the tabs of the workspace on screen, and
//! everything else in the window goes on looking at that one. The tabs of the other workspaces
//! wait in tab views that are never shown, one for each workspace, and change places with them
//! when the workspace does. They are left alone there, and go to sleep like any tab in the background.
use crate::browser::Browser;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::workspaces::{NONE, Workspace, neighbour};
use r3dbrowser_widgets::editors;
use r3dbrowser_widgets::sidebar::workspace_icon;
use r3dbrowser_widgets::tabbar::{last_place, move_pages, unseen};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// What a window knows about workspaces.
#[derive(Default)]
pub struct State {
    /// The tab views of the workspaces that are not on screen, made when first needed.
    waiting: RefCell<Vec<(u32, adw::TabView)>>,
    /// The workspace on screen. A private window has the one that is none.
    current: Cell<u32>,
    /// The tab in front of each workspace that is not on screen.
    fronts: RefCell<Vec<(u32, Weak<Tab>)>>,
    /// Tabs are changing places, or leave for another workspace: they neither close nor arrive.
    switching: Cell<bool>,
    /// The switcher in the header bar, for horizontal tabs. Made when there is a second workspace.
    button: RefCell<Option<gtk::MenuButton>>,
}

impl State {
    pub fn switching(&self) -> bool {
        self.switching.get()
    }
}

/// Closes a window of ours when Esc is pressed in it, as a dialog does.
pub fn closes_on_escape(window: &adw::Window) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(clone!(
        #[weak]
        window,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gdk::Key::Escape {
                window.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        }
    ));
    window.add_controller(keys);
}

/// The first widget of a kind under `root`.
fn find<W: IsA<gtk::Widget>>(root: &gtk::Widget) -> Option<W> {
    if let Some(found) = root.downcast_ref::<W>() {
        return Some(found.clone());
    }
    std::iter::successors(root.first_child(), |child| child.next_sibling()).find_map(|child| find(&child))
}

impl Browser {
    /// The workspace on screen.
    pub fn workspace(&self) -> u32 {
        self.layout.spaces.current.get()
    }

    /// The container that new tabs of the workspace on screen open in.
    pub fn workspace_container(&self) -> Option<u32> {
        self.workspaces.get(self.workspace())?.container
    }

    /// For a window that turns out to be an app's, which has no workspaces. It has no tab yet.
    pub fn leave_workspaces(&self) {
        self.layout.spaces.current.set(NONE);
    }

    /// Whether a tab is in the workspace on screen, and so in the window's tab view.
    pub fn in_view(&self, tab: &Tab) -> bool {
        tab.more.workspace.get() == self.workspace()
    }

    /// Whether the tab is the one in front of the workspace on screen.
    pub fn in_front(&self, tab: &Tab) -> bool {
        self.in_view(tab) && tab.page().is_selected()
    }

    /// The tab view that holds a tab.
    pub fn view_of(&self, tab: &Tab) -> adw::TabView {
        let waiting = self.layout.spaces.waiting.borrow();
        let found = waiting.iter().find(|(id, _)| *id == tab.more.workspace.get() && !self.in_view(tab));
        found.map_or_else(|| self.tabs.clone(), |(_, view)| view.clone())
    }

    /// The tab view a workspace's tabs wait in while it is not on screen.
    fn waiting(self: &Rc<Self>, workspace: u32) -> adw::TabView {
        let made = self.layout.spaces.waiting.borrow().iter().find(|(id, _)| *id == workspace).map(|(_, view)| view.clone());
        if let Some(view) = made {
            return view;
        }
        let view = adw::TabView::new();
        view.set_shortcuts(adw::TabViewShortcuts::empty()); // Every shortcut is a command, which the user can change.
        // A tab that closes there is one that closed, as in the view on screen.
        view.connect_close_page(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |view, page| {
                this.note_closed(page);
                view.close_page_finish(page, true);
                glib::Propagation::Stop
            }
        ));
        view.connect_page_detached(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, page, _| {
                if this.layout.spaces.switching.get() {
                    return;
                }
                let gone = this.tab_of(page);
                if let Some(tab) = &gone {
                    this.split_left(tab);
                    crate::extensions::closed(&this, tab);
                }
                this.all.borrow_mut().retain(|tab| tab.page() != page);
                drop(gone); // After the borrow, as this closes the web page.
                this.tidy_soon();
                this.emptied();
            }
        ));
        self.layout.spaces.waiting.borrow_mut().push((workspace, view.clone()));
        view
    }

    /// Makes a tab the one in front of its workspace. Nothing on screen changes if that is
    /// another workspace than the one shown.
    pub fn select(&self, tab: &Rc<Tab>) {
        if self.in_view(tab) {
            return self.tabs.set_selected_page(tab.page());
        }
        let mut fronts = self.layout.spaces.fronts.borrow_mut();
        fronts.retain(|(id, _)| *id != tab.more.workspace.get());
        fronts.push((tab.more.workspace.get(), Rc::downgrade(tab)));
    }

    /// Brings a tab to the front, in whichever workspace it is.
    pub fn show_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        // In front of its own workspace first, so that switching to that wakes no other tab.
        self.select(tab);
        self.show_workspace(tab.more.workspace.get());
    }

    /// The tabs of every workspace, in the order of the workspaces and then as shown.
    pub fn all_pages(&self) -> Vec<Rc<Tab>> {
        let mut order = self.workspaces.ids();
        order.insert(0, NONE);
        let place = |id: u32| order.iter().position(|other| *other == id).unwrap_or(order.len());
        let mut views = self.layout.spaces.waiting.borrow().clone();
        views.push((self.workspace(), self.tabs.clone()));
        views.sort_by_key(|(id, _)| place(*id));
        let tabs = self.all.borrow();
        let of = |page: adw::TabPage| tabs.iter().find(|tab| *tab.page() == page).cloned();
        views.iter().flat_map(|(_, view)| (0..view.n_pages()).filter_map(|at| of(view.nth_page(at))).collect::<Vec<_>>()).collect()
    }

    /// Whether a tab is the one in front of a workspace that is not on screen.
    pub fn is_front_elsewhere(&self, tab: &Rc<Tab>) -> bool {
        !self.in_view(tab) && self.layout.spaces.fronts.borrow().iter().any(|(_, front)| front.upgrade().is_some_and(|front| Rc::ptr_eq(&front, tab)))
    }

    /// How many tabs this window has in a workspace.
    fn workspace_tabs(&self, workspace: u32) -> usize {
        self.all.borrow().iter().filter(|tab| tab.more.workspace.get() == workspace).count()
    }

    /// A tab view lost a tab. The window goes with its last tab; a workspace that is on screen
    /// while others still have tabs gets a new one instead. Later than anything a tab that moves
    /// still has to do with this window.
    pub fn emptied(self: &Rc<Self>) {
        glib::idle_add_local_full(glib::Priority::LOW, clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                if !this.moving.borrow().is_empty() || this.layout.spaces.switching.get() {
                    return glib::ControlFlow::Break; // What arrives decides.
                }
                if this.all.borrow().is_empty() {
                    this.window().close();
                } else if this.tabs.n_pages() == 0 {
                    this.new_tab();
                }
                glib::ControlFlow::Break
            }
        ));
    }

    // ---- Switching ----

    /// Runs `act` while tabs change tab views inside this window. Nothing that follows the tab
    /// views takes them for closed, or for dragged in from another window, and none of them is
    /// drawn only because it passed through the front.
    fn moving_tabs(&self, act: impl FnOnce()) {
        unseen(&self.tabs, &self.strip(), || {
            self.layout.spaces.switching.set(true);
            act();
            self.layout.spaces.switching.set(false);
        });
    }

    /// Puts another workspace on screen, without loading anything.
    fn set_workspace(self: &Rc<Self>, workspace: u32) {
        let state = &self.layout.spaces;
        let leaving = self.workspace();
        if let Some(front) = self.current() {
            self.select_later(leaving, &front);
        }
        let (away, back) = (self.waiting(leaving), self.waiting(workspace));
        // A split view lies over the tab view, and is of the workspace that goes.
        self.hide_split();
        self.moving_tabs(|| {
            move_pages(&self.tabs, &away);
            state.current.set(workspace);
            move_pages(&back, &self.tabs);
            let front = state.fronts.borrow().iter().find(|(id, _)| *id == workspace).and_then(|(_, tab)| tab.upgrade());
            if let Some(front) = front.filter(|tab| self.in_view(tab)) {
                self.tabs.set_selected_page(front.page());
            }
        });
        state.fronts.borrow_mut().retain(|(id, _)| *id != workspace);
    }

    /// Notes which tab is in front of a workspace that is not on screen.
    fn select_later(&self, workspace: u32, tab: &Rc<Tab>) {
        let mut fronts = self.layout.spaces.fronts.borrow_mut();
        fronts.retain(|(id, _)| *id != workspace);
        fronts.push((workspace, Rc::downgrade(tab)));
    }

    /// Shows the tabs of another workspace. Those of the one left stay as they are.
    pub fn show_workspace(self: &Rc<Self>, workspace: u32) {
        if !self.normal() || workspace == self.workspace() || self.workspaces.get(workspace).is_none() {
            return;
        }
        self.leave_overview();
        self.clear_selection();
        self.set_workspace(workspace);
        if self.tabs.n_pages() == 0 {
            self.new_tab();
        }
        self.tidy_groups();
        self.show_workspaces();
        self.save_soon();
    }

    /// The workspace a window starts in, before it has a tab: the one of the window used last.
    fn start_workspace(&self) -> u32 {
        if !self.normal() {
            return NONE;
        }
        let windows = self.windows.borrow();
        let other = windows.iter().rev().find(|window| window.normal() && !std::ptr::eq(&***window, self));
        other.map(|window| window.workspace()).filter(|id| self.workspaces.get(*id).is_some()).unwrap_or_else(|| self.workspaces.first())
    }

    /// Puts a window whose tabs are about to be restored into the workspace it was in.
    pub fn restore_workspace(&self, workspace: u32) {
        if self.normal() && self.tabs.n_pages() == 0 && self.workspaces.get(workspace).is_some() {
            self.layout.spaces.current.set(workspace);
        }
    }

    /// The workspace a saved tab belongs in: its own, or the first one if that was deleted since.
    pub fn workspace_for(&self, saved: u32) -> u32 {
        match self.workspaces.get(saved) {
            _ if !self.normal() => NONE,
            Some(_) => saved,
            None => self.workspaces.first(),
        }
    }

    /// Sends the tabs that were added here for another workspace to where they wait, in their
    /// order, and brings `fronts` to the front of theirs. For a window that is being restored.
    pub fn sort_into_workspaces(self: &Rc<Self>, fronts: &[Rc<Tab>]) {
        let strays: Vec<_> = self.in_order().into_iter().filter(|tab| !self.in_view(tab)).collect();
        if !strays.is_empty() {
            let front = self.tabs.selected_page().filter(|page| self.tab_of(page).is_some_and(|tab| self.in_view(&tab)));
            self.moving_tabs(|| {
                for tab in &strays {
                    let view = self.waiting(tab.more.workspace.get());
                    self.tabs.transfer_page(tab.page(), &view, last_place(&view, tab.page()));
                }
                if let Some(front) = &front {
                    self.tabs.set_selected_page(front);
                }
            });
        }
        fronts.iter().filter(|tab| !self.in_view(tab)).for_each(|tab| self.select(tab));
    }

    pub fn cycle_workspace(self: &Rc<Self>, forward: bool) {
        if let Some(next) = neighbour(&self.workspaces.ids(), self.workspace(), forward) {
            self.show_workspace(next);
        }
    }

    /// Moves tabs to another workspace of this window, where they are the last ones.
    pub fn move_to_workspace(self: &Rc<Self>, tabs: &[Rc<Tab>], workspace: u32) {
        let Some(to) = self.workspaces.get(workspace).filter(|_| self.normal()) else { return };
        let tabs: Vec<_> = tabs.iter().filter(|tab| self.in_view(tab) && workspace != self.workspace()).cloned().collect();
        if tabs.is_empty() {
            return;
        }
        self.clear_selection();
        self.step_aside(&tabs);
        let view = self.waiting(workspace);
        let has_front = self.layout.spaces.fronts.borrow().iter().any(|(id, tab)| *id == workspace && tab.upgrade().is_some());
        for tab in &tabs {
            // Groups belong to a workspace; a split view ends as its tab leaves.
            self.split_left(tab);
            tab.more.group.set(None);
        }
        let front = self.tabs.selected_page().filter(|page| !tabs.iter().any(|tab| tab.page() == page));
        self.moving_tabs(|| {
            for tab in &tabs {
                self.tabs.transfer_page(tab.page(), &view, last_place(&view, tab.page()));
                tab.more.workspace.set(workspace);
                tab.last_used.set(std::time::Instant::now());
            }
            if let Some(front) = &front {
                self.tabs.set_selected_page(front);
            }
        });
        // That workspace keeps the tab it had in front. An empty one shows the first that came.
        if !has_front {
            self.select_later(workspace, &tabs[0]);
        }
        tabs.iter().for_each(|tab| self.mark_tab(tab));
        self.tidy_groups();
        self.emptied();
        self.save_soon();
        let what = if tabs.len() == 1 { "Tab moved".to_string() } else { format!("{} tabs moved", tabs.len()) };
        self.notify(&format!("{what} to {}", to.label()), None);
    }

    /// A workspace is being deleted: its tabs here move to `keep`, or close.
    fn workspace_deleted(self: &Rc<Self>, workspace: u32, keep: Option<u32>) {
        if !self.normal() {
            return;
        }
        if self.workspace() == workspace {
            // Its tabs are easier to send away from where they wait.
            let other = keep.or_else(|| self.workspaces.ids().into_iter().find(|id| *id != workspace));
            let Some(other) = other else { return };
            self.leave_overview();
            self.clear_selection();
            self.set_workspace(other);
        }
        let tabs: Vec<_> = self.all_pages().into_iter().filter(|tab| tab.more.workspace.get() == workspace).collect();
        let view = self.waiting(workspace);
        match keep {
            Some(keep) => {
                // All of them go, in their order, so their groups stay whole.
                let to = if keep == self.workspace() { self.tabs.clone() } else { self.waiting(keep) };
                let front = to.selected_page();
                self.moving_tabs(|| {
                    for tab in &tabs {
                        tab.more.workspace.set(keep);
                        tab.more.picked.set(false);
                        view.transfer_page(tab.page(), &to, last_place(&to, tab.page()));
                    }
                    // The workspace they arrive in keeps its tab in front.
                    if let Some(front) = &front {
                        to.set_selected_page(front);
                    }
                });
            }
            None => tabs.iter().for_each(|tab| view.close_page(tab.page())),
        }
        self.layout.spaces.waiting.borrow_mut().retain(|(id, _)| *id != workspace);
        self.layout.spaces.fronts.borrow_mut().retain(|(id, _)| *id != workspace);
        if self.tabs.n_pages() == 0 {
            self.new_tab();
        }
        self.tidy_groups();
        self.show_workspaces();
    }

    // ---- The switchers ----

    /// Brings the row in the sidebar and the button in the header bar up to date. Call when a
    /// workspace is made, changed, deleted or shown.
    pub fn show_workspaces(self: &Rc<Self>) {
        let all = self.workspaces.all();
        if let Some(sidebar) = self.sidebar() {
            sidebar.show_workspaces(&all, self.workspace());
        }
        let wanted = self.normal() && all.len() > 1;
        if wanted && self.layout.spaces.button.borrow().is_none() {
            let Some(header) = self.window().content().and_then(|content| find::<adw::HeaderBar>(&content)) else { return };
            let button = gtk::MenuButton::builder().css_classes(["flat", "workspace-button"]).build();
            button.set_create_popup_func(clone!(
                #[weak(rename_to = this)]
                self,
                move |button| button.set_popover(Some(&this.workspace_menu()))
            ));
            button.connect_active_notify(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.settle_keyboard()
            ));
            header.pack_start(&button);
            self.layout.spaces.button.replace(Some(button));
        }
        let button = self.layout.spaces.button.borrow().clone();
        let Some(button) = button else { return };
        // The sidebar has its own row.
        button.set_visible(wanted && !self.settings.borrow().vertical_tabs);
        if let Some(current) = self.workspaces.get(self.workspace()) {
            button.set_child(Some(&workspace_icon(&current, 16)));
            button.set_tooltip_text(Some(&format!("Workspace: {}", current.label())));
        }
    }

    /// The list of workspaces under the button in the header bar, while it is open.
    pub fn open_workspace_menu(&self) -> Option<gtk::Popover> {
        let button = self.layout.spaces.button.borrow().clone()?;
        button.popover().filter(|_| button.is_active())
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
        for workspace in self.workspaces.all() {
            let count = self.workspace_tabs(workspace.id);
            let button = entry(&workspace_icon(&workspace, 16), workspace.label(), &count.to_string());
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
            let window = self.window().clone();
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
    pub fn add_workspace_menu(&self, menu: &gio::Menu, label: &str) {
        let others = gio::Menu::new();
        for workspace in self.workspaces.all().iter().filter(|workspace| workspace.id != self.workspace() && self.normal()) {
            let item = gio::MenuItem::new(Some(&workspace.label().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.move-to-workspace"), Some(&workspace.id.to_variant()));
            others.append_item(&item);
        }
        if others.n_items() > 0 {
            menu.append_submenu(Some(label), &others);
        }
    }

    pub fn connect_spaces(self: &Rc<Self>) {
        self.layout.spaces.current.set(self.start_workspace());
    }

    // ---- Making, changing and deleting ----

    /// Call after a workspace was made, changed or deleted.
    fn workspaces_changed(&self) {
        let windows = self.windows.borrow().clone();
        windows.iter().for_each(|window| window.show_workspaces());
    }

    pub fn new_workspace(self: &Rc<Self>) {
        if self.private {
            return self.notify("Private windows have no workspaces", None);
        }
        if !self.normal() {
            return;
        }
        match self.workspaces.add("") {
            Ok(workspace) => {
                self.workspaces_changed();
                self.show_workspace(workspace.id);
                self.edit_workspace(workspace.id);
            }
            Err(why) => self.notify(&format!("Could not save the workspaces: {why}"), None),
        }
    }

    /// The window for a workspace's name, picture and colour, and for deleting it. A window of
    /// its own: nothing drawn in the browser's window shows above a page.
    pub fn edit_workspace(self: &Rc<Self>, id: u32) {
        let Some(workspace) = self.workspaces.get(id).filter(|_| self.normal()) else { return };
        let this = Rc::downgrade(self);
        let change = move |edit: &dyn Fn(&mut Workspace)| {
            let Some(this) = this.upgrade() else { return };
            if let Err(why) = this.workspaces.edit(id, edit) {
                this.notify(&format!("Could not save the workspaces: {why}"), None);
            }
            this.workspaces_changed();
        };

        let change = Rc::new(change);
        let editor = editors::workspace(&workspace, self.workspaces.all().len() < 2, clone!(
            #[strong]
            change,
            move |edit| change(edit)
        ));
        let (name, delete) = (editor.name, editor.delete);

        // Where its new tabs open.
        let containers = self.containers().all();
        let mut names = vec!["No container".to_string()];
        names.extend(containers.iter().map(|container| container.label().to_string()));
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let at = workspace.container.and_then(|id| containers.iter().position(|container| container.id == id)).map_or(0, |at| at + 1);
        let container = adw::ComboRow::builder().title("New tabs open in").model(&gtk::StringList::new(&names)).selected(at as u32).build();
        container.connect_selected_notify(clone!(
            #[strong]
            change,
            move |row| {
                let chosen = (row.selected() as usize).checked_sub(1).and_then(|at| containers.get(at)).map(|container| container.id);
                change(&|workspace| workspace.container = chosen);
            }
        ));
        let tabs = adw::PreferencesGroup::new();
        tabs.add(&container);
        editor.content.insert_child_after(&tabs, Some(&editor.colors));
        let window = adw::Window::builder().transient_for(self.window()).modal(true).title("Workspace").default_width(400).resizable(false).content(&editor.root).build();
        closes_on_escape(&window);

        name.connect_entry_activated(clone!(
            #[weak]
            window,
            move |_| window.close()
        ));
        delete.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            window,
            move |_| {
                window.close();
                this.ask_to_delete_workspace(id);
            }
        ));
        window.present();
        name.grab_focus();
    }

    /// Asks before a workspace is deleted, and what is to become of its tabs.
    fn ask_to_delete_workspace(self: &Rc<Self>, id: u32) {
        let all = self.workspaces.all();
        let Some(workspace) = all.iter().find(|workspace| workspace.id == id).filter(|_| all.len() > 1) else { return };
        let others: Vec<Workspace> = all.iter().filter(|workspace| workspace.id != id).cloned().collect();
        let count: usize = self.windows.borrow().iter().map(|window| window.workspace_tabs(id)).sum();
        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(18).margin_bottom(18).margin_start(18).margin_end(18).build();
        column.append(&gtk::Label::builder().label(format!("Delete “{}”?", workspace.label())).wrap(true).xalign(0.0).css_classes(["title-3"]).build());
        let to = gtk::DropDown::from_strings(&others.iter().map(Workspace::label).collect::<Vec<_>>());
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let button = |label: &str, class: &str| {
            let button = gtk::Button::with_label(label);
            if !class.is_empty() {
                button.add_css_class(class);
            }
            buttons.append(&button);
            button
        };
        let cancel = button("Cancel", "");
        let body = if count == 0 {
            "It has no tabs.".to_string()
        } else {
            let tabs = if count == 1 { "Its tab".to_string() } else { format!("Its {count} tabs") };
            format!("{tabs} can move to another workspace, or close with it.")
        };
        column.append(&gtk::Label::builder().label(body).wrap(true).xalign(0.0).build());
        let close = button(if count == 0 { "Delete" } else if count == 1 { "Close Tab" } else { "Close Tabs" }, "destructive-action");
        let moves = (count > 0).then(|| button(if count == 1 { "Move Tab" } else { "Move Tabs" }, "suggested-action"));
        if count > 0 && others.len() > 1 {
            let line = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).build();
            line.append(&gtk::Label::new(Some("Move to")));
            line.append(&to);
            column.append(&line);
        }
        column.append(&buttons);
        let window = adw::Window::builder().transient_for(self.window()).modal(true).title("R3DBrowser").default_width(420).resizable(false).content(&column).build();
        closes_on_escape(&window);
        if let Some(moves) = &moves {
            window.set_default_widget(Some(moves));
        }
        cancel.connect_clicked(clone!(
            #[weak]
            window,
            move |_| window.close()
        ));
        let answer = |button: &gtk::Button, moving: bool| {
            let others = others.clone();
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                window,
                #[weak]
                to,
                move |_| {
                    window.close();
                    this.delete_workspace(id, others.get(to.selected() as usize).map(|workspace| workspace.id).filter(|_| moving));
                }
            ));
        };
        answer(&close, false);
        moves.iter().for_each(|moves| answer(moves, true));
        window.present();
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
                let windows = self.windows.borrow().clone();
                windows.iter().for_each(|window| window.workspace_deleted(id, keep));
            }
            Err(why) => self.notify(&format!("Could not save the workspaces: {why}"), None),
        }
        self.workspaces_changed();
        self.save_soon();
    }
}
