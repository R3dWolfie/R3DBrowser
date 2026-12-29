//! The new tab page as this version has it: `widgets/src/newtab.rs`, and below it what someone
//! coming from another browser is offered once.
use crate::app::App;
use crate::browser::Browser;
use crate::history::Places;
use crate::store::Store;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use std::rc::Rc;

pub fn page(app: &Rc<App>, private: bool) -> gtk::Widget {
    r3dbrowser_widgets::newtab::page(app, private)
}

impl r3dbrowser_widgets::newtab::Host for App {
    type Window = Browser;

    const PRIVATE: &'static str = "Pages, searches and cookies from this window are forgotten when it closes. \
                                   Files you download and bookmarks you add are kept.";

    fn window_of(&self, widget: &gtk::Widget) -> Option<Rc<Browser>> {
        let root = widget.root()?;
        let windows = self.windows.borrow();
        windows.iter().find(|b| b.window.upcast_ref::<gtk::Root>() == &root).cloned()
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
        self.icons.widget(url, size)
    }

    fn focus_address(window: &Rc<Browser>) {
        window.focus_address();
    }

    fn offers(self: &Rc<Self>) -> Option<gtk::Widget> {
        (!self.settings.borrow().welcomed).then(|| welcome(self))
    }
}

/// Offered once, until put away: what someone coming from another browser wants first.
fn welcome(app: &Rc<App>) -> gtk::Widget {
    let make_default = clone!(
        #[weak]
        app,
        move |default: &gtk::Button| {
            default.set_sensitive(false);
            glib::spawn_future_local(async move {
                let (data, system) = (glib::user_data_dir(), glib::system_data_dirs());
                let made = gio::spawn_blocking(move || crate::default_browser::make_default(&data, &system, include_bytes!("../data/logo.png")));
                match made.await.unwrap_or_else(|_| Err("it stopped unexpectedly".into())) {
                    Ok(()) => app.toast("R3DBrowser is now your default browser"),
                    Err(why) => app.toast(&format!("Could not make R3DBrowser the default browser: {why}")),
                }
            });
        }
    );
    let vertical = clone!(
        #[weak]
        app,
        move |on| app.change(|s| s.vertical_tabs = on)
    );
    let put_away = clone!(
        #[weak]
        app,
        move || app.change(|s| s.welcomed = true)
    );
    r3dbrowser_widgets::newtab::welcome(app.settings.borrow().vertical_tabs, vertical, Some(make_default), put_away)
}

#[cfg(test)]
mod tests {
    use crate::testing::{self, button};
    use adw::prelude::*;
    use gtk::glib;

    #[gtk::test]
    #[ignore]
    fn first_offers_are_made_once() {
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let page = |browser: &crate::browser::Browser| browser.tab_view().selected_page().unwrap().child();
            assert!(button(&page(&browser), "Import from Another Browser").is_some());
            assert!(button(&page(&browser), "Make Default Browser").is_some());
            button(&page(&browser), "Vertical Tabs").unwrap().emit_clicked();
            assert!(app.settings.borrow().vertical_tabs);
            button(&page(&browser), "Do not show again").unwrap().emit_clicked();
            assert!(app.settings.borrow().welcomed);
            browser.new_tab();
            assert!(button(&page(&browser), "Vertical Tabs").is_none(), "offered again after it was put away");

            // The size of the window is kept for the next one.
            browser.window.set_default_size(900, 700);
            browser.remember_size();
            assert_eq!(app.settings.borrow().window_size, (900, 700));
            assert_eq!(app.open_window(false).window.default_size(), (900, 700));
        });
    }

    #[gtk::test]
    #[ignore]
    fn shortcuts_are_shown_unpinned_and_removed() {
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.store.pin(None, "https://a.test/", "A").unwrap();
            app.store.pin(None, "https://b.test/", "B").unwrap();
            browser.new_tab();
            let page = browser.tab_view().selected_page().unwrap().child();
            let tile = |name: &str| button(&page, &format!("{name}\nhttps://{}.test/", name.to_lowercase()));
            testing::until("the shortcuts", || tile("A").is_some() && tile("B").is_some()).await;

            // Unpinned, a site that was never visited has no place among the most used.
            tile("A").unwrap().activate_action("tile.pin", None).unwrap();
            testing::until("the shortcut to go once it is unpinned", || tile("A").is_none()).await;
            assert_eq!(app.store.pins().unwrap().len(), 1);
            assert!(tile("B").is_some(), "the other shortcut went too");

            // Removed, it stays away.
            tile("B").unwrap().activate_action("tile.remove", None).unwrap();
            testing::until("the shortcut to go once it is removed", || tile("B").is_none()).await;
            assert!(app.places.tiles(&app.store, 15).is_empty());
        });
    }
}
