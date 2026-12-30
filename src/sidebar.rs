//! Vertical tabs. The sidebar itself is shared with the Windows version; this is what it asks
//! of the window here.
use crate::browser::Browser;
use crate::groups::Group;
use r3dbrowser_widgets::sidebar::{Host, Info};
use std::rc::Rc;

pub use r3dbrowser_widgets::sidebar::{Item, NARROW, Target};

pub type Sidebar = r3dbrowser_widgets::sidebar::Sidebar<Browser>;

impl Host for Browser {
    fn row_info(&self, page: &adw::TabPage) -> Info {
        let info = self.tab_info(page);
        Info {
            asleep: info.asleep,
            audio: info.audio,
            muted: info.muted,
            in_use: info.in_use,
            picked: info.picked,
            group: info.group,
            split: info.split,
            container: info.container.map(|container| container.class()),
        }
    }

    fn group(&self, id: u32) -> Option<(Group, usize)> {
        Browser::group(self, id)
    }

    fn sidebar_items(&self) -> Vec<Item> {
        Browser::sidebar_items(self)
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
        Browser::toggle_mute_page(self, page);
    }

    fn show_tab_menu(&self, page: &adw::TabPage, widget: &gtk::Widget, x: f64, y: f64) {
        Browser::show_tab_menu(self, page, widget, x, y);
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
