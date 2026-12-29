//! Tab groups in a window: which tab is in which, keeping each group one run of tabs, and the
//! window that names and colours one. The rules are in `r3dbrowser_core::groups`, as on Linux.
use crate::browser::Browser;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::groups::{self, Group};
use r3dbrowser_widgets::editors;
use r3dbrowser_widgets::sidebar::Target;
use r3dbrowser_widgets::tabbar::dot;
use std::rc::Rc;

impl Browser {
    /// A group and how many tabs it has.
    pub fn group(&self, id: u32) -> Option<(Group, usize)> {
        let group = self.layout.groups.borrow().iter().find(|group| group.id == id).cloned()?;
        let count = self.all.borrow().iter().filter(|tab| tab.more.group.get() == Some(id)).count();
        Some((group, count))
    }

    /// The groups of the workspace on screen.
    pub fn groups(&self) -> Vec<Group> {
        let here = self.workspace();
        let tabs = self.all.borrow();
        let used = |group: &&Group| tabs.iter().any(|tab| tab.more.group.get() == Some(group.id) && tab.more.workspace.get() == here);
        self.layout.groups.borrow().iter().filter(used).cloned().collect()
    }

    /// Opens a group that is folded and brings its first tab to the front.
    pub fn show_group(&self, id: u32) {
        self.change_group(id, |group| group.collapsed = false);
        if let Some(tab) = self.group_tabs(id).first() {
            self.select(tab);
        }
    }

    /// The groups of the workspace on screen, on the Tabs page of the main menu as they are now:
    /// each with how many tabs it has, a way to its tabs, and one to its name and colour.
    pub fn list_groups(&self, button: &gtk::MenuButton) {
        use gtk::gio;
        use gtk::gio::prelude::*;
        let Some(model) = button.menu_model() else { return };
        let listed = self.accounts.group_menu.borrow().clone();
        let list = match listed {
            Some(list) => list,
            None => {
                // The page is a submenu of one of the menu's sections.
                let links = |model: &gio::MenuModel, link: &str| (0..model.n_items()).filter_map(|at| Some((at, model.item_link(at, link)?))).collect::<Vec<_>>();
                let label = |model: &gio::MenuModel, at: i32| model.item_attribute_value(at, "label", None).and_then(|label| label.get::<String>());
                let sections = links(&model, "section");
                let pages = sections.iter().flat_map(|(_, section)| links(section, "submenu").into_iter().map(move |(at, page)| (label(section, at), page)));
                let Some(page) = pages.into_iter().find(|(name, _)| name.as_deref() == Some("Tabs")).and_then(|(_, page)| page.downcast::<gio::Menu>().ok()) else { return };
                let list = gio::Menu::new();
                page.append_section(None, &list);
                self.accounts.group_menu.replace(Some(list.clone()));
                list
            }
        };
        list.remove_all();
        for group in self.groups() {
            let count = self.group(group.id).map_or(0, |found| found.1);
            let entries = gio::Menu::new();
            for (label, action) in [("Show Its Tabs", "win.show-group"), ("Rename, Recolour or Dissolve…", "win.edit-group")] {
                let item = gio::MenuItem::new(Some(label), None);
                item.set_action_and_target_value(Some(action), Some(&group.id.to_variant()));
                entries.append_item(&item);
            }
            // An underscore would underline the letter after it.
            list.append_submenu(Some(&format!("{}  ({count})", group.label().replace('_', "__"))), &entries);
        }
    }

    /// The commands of that list, which name a group.
    pub fn connect_group_menu(self: &Rc<Self>) {
        use gtk::gio;
        use gtk::gio::prelude::*;
        let commands: [(&str, fn(&Rc<Browser>, u32)); 2] = [("show-group", |this, id| this.show_group(id)), ("edit-group", |this, id| this.edit_group(id))];
        for (name, run) in commands {
            let action = gio::SimpleAction::new(name, Some(gtk::glib::VariantTy::UINT32));
            let this = Rc::downgrade(self);
            action.connect_activate(move |_, id| {
                if let (Some(this), Some(id)) = (this.upgrade(), id.and_then(|id| id.get::<u32>())) {
                    run(&this, id);
                }
            });
            self.window().add_action(&action);
        }
    }

    fn group_tabs(&self, id: u32) -> Vec<Rc<Tab>> {
        self.in_order().into_iter().filter(|tab| tab.more.group.get() == Some(id)).collect()
    }

    /// Shows what a tab is in besides its title: that it makes sound, or its group. The strip
    /// on top has one small icon for it, the sidebar a row of its own.
    pub fn mark_tab(&self, tab: &Tab) {
        let page = tab.page();
        let group = tab.more.group.get().and_then(|id| self.group(id)).map(|group| group.0);
        let sound = tab.view().is_some_and(|view| view.plays_sound());
        let themed = |name: &str| Some(gio::ThemedIcon::new(name).upcast::<gio::Icon>());
        let controlled = tab.accounts.agent.controlled();
        let (icon, tip) = match &group {
            _ if controlled => (themed("input-keyboard-symbolic"), "An agent controls this tab".to_string()),
            _ if tab.is_muted() => (themed("audio-volume-muted-symbolic"), "Unmute tab".to_string()),
            _ if sound => (themed("audio-volume-high-symbolic"), "Mute tab".to_string()),
            Some(group) => (Some(dot(group.color).upcast()), group.label().to_string()),
            None => (None, String::new()),
        };
        page.set_indicator_icon(icon.as_ref());
        page.set_indicator_activatable(!controlled && (tab.is_muted() || sound));
        page.set_indicator_tooltip(&tip);
        if let Some(sidebar) = self.sidebar() {
            sidebar.update(page);
        }
    }

    /// Shows a tab's row in the sidebar as the tab is now, after a change that the tab's page
    /// knows nothing of, such as its container.
    pub fn mark_row(&self, tab: &Tab) {
        if let (Some(sidebar), true) = (self.sidebar(), tab.has_page()) {
            sidebar.update(tab.page());
        }
    }

    /// Starts a group with the targeted tabs and asks for its name.
    pub fn new_group(self: &Rc<Self>) {
        let tabs = self.targets();
        let Some((first, rest)) = tabs.split_first() else { return };
        let id = self.start_group(first);
        rest.iter().for_each(|tab| self.set_group(tab, Some(id)));
        self.edit_group(id);
    }

    pub fn start_group(&self, tab: &Rc<Tab>) -> u32 {
        let group = groups::new_group(&self.layout.groups.borrow());
        let id = group.id;
        self.layout.groups.borrow_mut().push(group);
        self.set_group(tab, Some(id));
        id
    }

    pub fn ungroup_tab(&self) {
        // Each leaves past the end of its group, so the last goes first or they would change order.
        for tab in self.targets().iter().rev().filter(|tab| tab.more.group.get().is_some()) {
            self.set_group(tab, None);
        }
    }

    pub fn set_group(&self, tab: &Rc<Tab>, group: Option<u32>) {
        if !self.in_view(tab) {
            return; // Groups are of the workspace on screen.
        }
        let group = group.filter(|id| self.layout.groups.borrow().iter().any(|group| group.id == *id));
        if group.is_some() && tab.page().is_pinned() {
            self.tabs.set_page_pinned(tab.page(), false);
        }
        if let Some(last) = group.and_then(|id| self.group_tabs(id).pop()) {
            // Join at the end of the group.
            let from = self.tabs.page_position(tab.page());
            let to = self.tabs.page_position(last.page());
            self.reorder(tab.page(), if from < to { to } else { to + 1 });
        } else if group.is_none() && let Some(last) = tab.more.group.get().and_then(|id| self.group_tabs(id).pop()) {
            // Leave past the end of the group, not from its middle.
            let from = self.tabs.page_position(tab.page());
            self.reorder(tab.page(), self.tabs.page_position(last.page()).max(from));
        }
        tab.more.group.set(group);
        self.mark_tab(tab);
        self.tidy_groups();
    }

    pub fn reorder(&self, page: &adw::TabPage, position: i32) {
        self.layout.adjusting.set(true);
        self.tabs.reorder_page(page, position);
        self.layout.adjusting.set(false);
    }

    /// The user moved a tab along the tab bar.
    pub fn reordered(&self, page: &adw::TabPage) {
        if self.layout.adjusting.get() {
            return;
        }
        if let Some(tab) = self.tab_of(page) {
            let tabs = self.in_order();
            let position = tabs.iter().position(|other| Rc::ptr_eq(other, &tab)).unwrap_or(0);
            let near = |at: Option<usize>| at.and_then(|at| tabs.get(at)).filter(|tab| !tab.page().is_pinned()).and_then(|tab| tab.more.group.get());
            let group = groups::group_after_move(near(position.checked_sub(1)), tab.more.group.get(), near(Some(position + 1)));
            tab.more.group.set(group.filter(|_| !page.is_pinned()));
            self.mark_tab(&tab);
            self.split_moved(&tab);
        }
        self.tidy_groups();
    }

    /// A tab was dropped in the sidebar. With `join` it takes the group of where it landed.
    pub fn drop_tab(self: &Rc<Self>, page: &adw::TabPage, target: Target, join: bool) {
        if self.tab_of(page).is_none() {
            // From another window: bring it here first.
            let windows = self.windows.borrow().clone();
            let Some(from) = windows.iter().find(|window| window.tab_of(page).is_some()) else { return };
            if from.private != self.private {
                return self.notify("Tabs cannot move between private and normal windows", None);
            }
            from.tabs.transfer_page(page, &self.tabs, self.tabs.n_pages());
        }
        let Some(tab) = self.tab_of(page).filter(|tab| self.in_view(tab)) else { return };
        let (anchor, after, group) = match target {
            Target::Before(anchor) => (anchor, false, None),
            Target::After(anchor) => (anchor, true, None),
            Target::Group(id) => match self.group_tabs(id).first() {
                Some(first) => (first.page().clone(), false, Some(id)),
                None => return,
            },
        };
        let group = group.or_else(|| self.tab_of(&anchor).and_then(|tab| tab.more.group.get())).filter(|_| join);
        if anchor != *page {
            if page.is_pinned() {
                self.tabs.set_page_pinned(page, false);
            }
            let (from, to) = (self.tabs.page_position(page), self.tabs.page_position(&anchor) + after as i32);
            self.reorder(page, if from < to { to - 1 } else { to });
        }
        tab.more.group.set(group);
        self.mark_tab(&tab);
        self.split_moved(&tab);
        self.tidy_groups();
    }

    pub fn toggle_group_collapsed(&self, id: u32) {
        self.change_group(id, |group| group.collapsed = !group.collapsed);
        if self.group(id).is_some_and(|(group, _)| group.collapsed) {
            self.group_tabs(id).iter().for_each(|tab| tab.more.picked.set(false)); // Out of sight.
            self.show_selection();
        }
    }

    pub fn change_group(&self, id: u32, edit: impl FnOnce(&mut Group)) {
        if let Some(group) = self.layout.groups.borrow_mut().iter_mut().find(|group| group.id == id) {
            edit(group);
        }
        for tab in self.group_tabs(id) {
            self.mark_tab(&tab);
        }
        self.tidy_groups();
    }

    fn ungroup(&self, id: u32) {
        for tab in self.group_tabs(id) {
            tab.more.group.set(None);
            self.mark_tab(&tab);
        }
        self.tidy_groups();
    }

    fn close_group(&self, id: u32) {
        for tab in self.group_tabs(id) {
            self.close_page(tab.page());
        }
        self.tidy_groups();
    }

    pub fn tidy_soon(self: &Rc<Self>) {
        self.save_soon();
        if !self.layout.tidy_queued.replace(true) {
            glib::idle_add_local_once(clone!(
                #[weak(rename_to = this)]
                self,
                move || this.tidy_groups()
            ));
        }
    }

    /// Keeps each group one run of tabs, forgets groups without tabs, and updates the sidebar.
    pub fn tidy_groups(&self) {
        self.layout.tidy_queued.set(false);
        if self.layout.spaces.switching() {
            return; // Not while half the tabs of a workspace are here and half are not.
        }
        self.tidy_splits();
        let tabs: Vec<_> = self.in_order().into_iter().filter(|tab| !tab.page().is_pinned()).collect();
        let order = groups::contiguous(&tabs.iter().map(|tab| tab.more.group.get()).collect::<Vec<_>>());
        if order.iter().enumerate().any(|(position, from)| position != *from) {
            for (position, from) in order.iter().enumerate() {
                self.reorder(tabs[*from].page(), self.tabs.n_pinned_pages() + position as i32);
            }
        }
        let all = self.all.borrow().clone();
        let before = self.layout.groups.borrow().len();
        self.layout.groups.borrow_mut().retain(|group| all.iter().any(|tab| tab.more.group.get() == Some(group.id)));
        if before != self.layout.groups.borrow().len() {
            all.iter().for_each(|tab| self.mark_tab(tab));
        }
        if let Some(sidebar) = self.sidebar() {
            sidebar.sync_now();
        }
        if !self.selection().is_empty() {
            self.show_selection(); // The bar makes new widgets for tabs that were pinned or moved.
        }
        self.overview().refresh(self);
    }

    /// The window for naming, colouring and dissolving a group. A window of its own: nothing
    /// drawn in the browser's window shows above a page.
    pub fn edit_group(self: &Rc<Self>, id: u32) {
        let Some((group, _)) = self.group(id) else { return };
        let this = Rc::downgrade(self);
        let editor = editors::group(&group, move |edit| {
            if let Some(this) = this.upgrade() {
                this.change_group(id, |group| edit(group));
                this.save_soon();
            }
        });
        let (name, ungroup, close) = (editor.name, editor.ungroup, editor.close);
        let window = adw::Window::builder().transient_for(self.window()).modal(true).title("Tab Group").default_width(380).resizable(false).content(&editor.root).build();
        crate::spaces::closes_on_escape(&window);

        name.connect_entry_activated(clone!(
            #[weak]
            window,
            move |_| window.close()
        ));
        ungroup.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            window,
            move |_| {
                this.ungroup(id);
                window.close();
            }
        ));
        close.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            window,
            move |_| {
                window.close();
                this.close_group(id);
            }
        ));
        window.present();
        name.grab_focus();
    }
}
