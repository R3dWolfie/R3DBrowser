//! What the main menu (widgets/src/menu.rs) asks of a window.
use crate::browser::{Browser, keys_of};
use crate::shared::Shared;
use crate::store::Store;
use adw::prelude::*;
use r3dbrowser_core::groups::Group;
use r3dbrowser_core::sync::devices::Device;
use r3dbrowser_widgets::menu::Host;
use std::rc::Rc;

impl Host for Browser {
    fn window(&self) -> gtk::Window {
        Browser::window(self).clone().upcast()
    }

    fn keys(&self, action: &str) -> Vec<String> {
        keys_of(&self.settings.borrow(), action)
    }

    fn is_private(&self) -> bool {
        self.private
    }

    fn container_entries(self: &Rc<Self>, page: &gtk::Box, close: impl Fn() + Clone + 'static) {
        Browser::container_entries(self, page, close);
    }

    fn can_summarize(&self) -> bool {
        Browser::can_summarize(self)
    }

    fn recently_closed(&self) -> Vec<(String, String)> {
        Browser::recently_closed(self)
    }

    fn reopen(self: &Rc<Self>, index: usize) {
        Browser::reopen(self, index);
    }

    fn store(&self) -> &Store {
        let shared: &Shared = self;
        &shared.store
    }

    fn other_devices(self: &Rc<Self>) -> Vec<(String, Vec<(String, String)>)> {
        crate::sync::other_devices::<Shared>(self)
    }

    fn open_address(self: &Rc<Self>, address: &str) {
        self.open(address, true);
    }

    fn groups(&self) -> Vec<(Group, usize)> {
        Browser::groups(self).into_iter().filter_map(|group| self.group(group.id)).collect()
    }

    fn show_group(&self, id: u32) {
        Browser::show_group(self, id);
    }

    fn edit_group(self: &Rc<Self>, id: u32) {
        Browser::edit_group(self, id);
    }

    fn has_vertical_tabs(&self) -> bool {
        self.settings.borrow().vertical_tabs
    }

    fn is_split(&self) -> bool {
        self.current().is_some_and(|tab| self.split_partner(&tab).is_some())
    }

    fn page_in_front(&self) -> Option<(String, String)> {
        self.current().map(|tab| (tab.uri(), tab.page().title().into()))
    }

    fn send_targets(self: &Rc<Self>) -> Vec<Device> {
        Browser::send_targets(self)
    }

    fn send_to(self: &Rc<Self>, device: &str, tabs: Vec<(String, String)>) {
        Browser::send_to(self, device, tabs);
    }

    fn zoom_level(&self) -> f64 {
        self.current().and_then(|tab| tab.view()).map_or(self.settings.borrow().zoom, |view| view.zoom())
    }

    fn zoom(&self, factor: Option<f64>) {
        Browser::zoom(self, factor);
    }
}
