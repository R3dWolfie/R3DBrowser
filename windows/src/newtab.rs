//! The new tab page as this version has it: `widgets/src/newtab.rs`, the same as on Linux.
use crate::browser::Browser;
use crate::default_browser;
use crate::history::Places;
use crate::shared::Shared;
use crate::store::Store;
use gtk::{gdk, glib};
use gtk::glib::clone;
use gtk::prelude::*;
use r3dbrowser_widgets::icons;
use r3dbrowser_widgets::newtab::Host;
use std::rc::Rc;

impl Host for Shared {
    type Window = Browser;

    const PRIVATE: &'static str = "Pages, searches and cookies from this window are forgotten when it closes. \
                                   Files you download and bookmarks you add are kept.";

    fn window_of(&self, widget: &gtk::Widget) -> Option<Rc<Browser>> {
        let root = widget.root()?;
        let windows = self.windows.borrow();
        windows.iter().find(|browser| browser.window().upcast_ref::<gtk::Root>() == &root).cloned()
    }

    fn store(&self) -> &Store {
        &self.store
    }

    fn places(&self) -> &Rc<Places> {
        &self.places
    }

    fn logo(&self) -> gdk::Paintable {
        self.logo.clone().upcast()
    }

    fn icon(&self, url: &str, size: i32) -> gtk::Widget {
        match self.icons.of(url) {
            Some(icon) => gtk::Image::builder().paintable(&icon).pixel_size(size).build().upcast(),
            None => icons::placeholder(url, size),
        }
    }

    fn offers(self: &Rc<Self>) -> Option<gtk::Widget> {
        if self.settings.borrow().welcomed {
            return None;
        }
        let vertical = clone!(
            #[weak(rename_to = this)]
            self,
            move |on| {
                this.settings.borrow_mut().vertical_tabs = on;
                if let Some(window) = this.front() {
                    window.tab_layout_changed();
                }
            }
        );
        let put_away = clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                this.settings.borrow_mut().welcomed = true;
                this.save_settings();
            }
        );
        // Windows lets nobody but the user choose, on a page of its settings.
        let choose = (default_browser::can_be() && !default_browser::is()).then_some(|_: &gtk::Button| default_browser::choose());
        Some(r3dbrowser_widgets::newtab::welcome(self.settings.borrow().vertical_tabs, vertical, choose, put_away))
    }

    fn focus_address(window: &Rc<Browser>) {
        let _ = WidgetExt::activate_action(window.window(), "win.address", None);
    }
}
