//! The new tab page as this version has it: `widgets/src/newtab.rs`, the same as on Linux.
use crate::browser::Browser;
use crate::history::Places;
use crate::shared::Shared;
use crate::store::Store;
use gtk::gdk;
use gtk::prelude::*;
use r3dbrowser_widgets::icons;
use r3dbrowser_widgets::newtab::Host;
use std::rc::Rc;

impl Host for Shared {
    type Window = Browser;

    const PRIVATE: &'static str = "Pages, searches and cookies from this window are forgotten when the last private window closes. \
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

    fn focus_address(window: &Rc<Browser>) {
        let _ = WidgetExt::activate_action(window.window(), "win.address", None);
    }
}
