//! What the main menu (widgets/src/menu.rs) asks of a window, and the two small windows of its
//! Help part.
use crate::browser::Browser;
use adw::prelude::*;
use r3dbrowser_core::groups::Group;
use r3dbrowser_core::store::Store;
use r3dbrowser_core::sync::devices::Device;
use r3dbrowser_widgets::menu::Host;
use std::rc::Rc;

#[cfg(test)]
pub use r3dbrowser_widgets::menu::{click, entries, pages};
pub use r3dbrowser_widgets::menu::attach;
/// "<Ctrl>t" as people read it: "Ctrl+T".
pub use r3dbrowser_widgets::palette::shortcut_label;

impl Host for Browser {
    fn window(&self) -> gtk::Window {
        self.window.clone().upcast()
    }

    fn keys(&self, action: &str) -> Vec<String> {
        self.app.keys(action)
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
        &self.app.store
    }

    fn other_devices(self: &Rc<Self>) -> Vec<(String, Vec<(String, String)>)> {
        crate::sync::other_devices(&self.app)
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
        self.app.settings.borrow().vertical_tabs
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
        Browser::zoom_level(self)
    }

    fn zoom(&self, factor: Option<f64>) {
        Browser::zoom(self, factor);
    }
}

/// Every command with its shortcuts, as they are set now.
pub fn shortcuts(browser: &Rc<Browser>) {
    r3dbrowser_widgets::shortcuts::show(&browser.app, Some(browser.window.upcast_ref()));
}

pub fn about(browser: &Rc<Browser>) {
    let dialog = adw::AboutDialog::builder()
        .application_name("R3DBrowser")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A fast, light web browser in R3D colours.\nRust, GTK and WebKitGTK. Never Chromium.")
        .build();
    dialog.present(Some(&browser.window));
}
