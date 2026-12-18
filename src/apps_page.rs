//! The Apps page of the settings: the sites installed as apps, with Open and Uninstall.
use crate::apps::{self, Installed};
use crate::preferences::{Prefs, keep};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// The list of apps. It is read again whenever the page comes into view, so an app installed or
/// deleted meanwhile, also by hand in the launcher's folder, shows as it is.
struct List {
    prefs: Weak<Prefs>,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
}

pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let group = prefs.group(
        &page,
        "Apps",
        "A site installed as an app has its own entry in your app launcher and opens in a window of its own. “Install as App” in the menu installs the page in front.",
    );
    let list = Rc::new(List { prefs: Rc::downgrade(prefs), group, rows: RefCell::default() });
    keep(&page, list.clone());
    page.connect_map(clone!(
        #[weak]
        list,
        move |_| list.refresh()
    ));
    page
}

impl List {
    fn refresh(self: &Rc<Self>) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let home = prefs.app.launcher_home();
        glib::spawn_future_local(clone!(
            #[weak(rename_to = list)]
            self,
            async move {
                // Launcher entries and their icons are files: read away from this thread.
                let read = gio::spawn_blocking(move || {
                    let with_icon = |app: Installed| (app.icon.as_ref().and_then(|icon| gdk::Texture::from_filename(icon).ok()), app);
                    apps::list(&home).into_iter().map(with_icon).collect::<Vec<_>>()
                });
                list.show(read.await.unwrap_or_default());
            }
        ));
    }

    fn show(self: &Rc<Self>, apps: Vec<(Option<gdk::Texture>, Installed)>) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let mut rows: Vec<adw::ActionRow> = apps.into_iter().map(|(icon, app)| self.row(icon, app)).collect();
        if rows.is_empty() {
            let row = adw::ActionRow::builder().title("No apps yet").build();
            row.add_css_class("dim-label");
            rows.push(row);
        }
        rows.iter().for_each(|row| self.group.add(row));
        self.rows.replace(rows);
    }

    fn row(self: &Rc<Self>, icon: Option<gdk::Texture>, app: Installed) -> adw::ActionRow {
        let site = crate::history::shown(&app.url).0;
        let row = adw::ActionRow::builder().title(&app.name).subtitle(site).use_markup(false).build();
        let picture = gtk::Image::builder().pixel_size(32).build();
        match &icon {
            Some(icon) => picture.set_paintable(Some(icon)),
            None => picture.set_icon_name(Some("application-x-executable-symbolic")),
        }
        row.add_prefix(&picture);
        let open = gtk::Button::builder().label("Open").valign(gtk::Align::Center).css_classes(["flat"]).build();
        let uninstall = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Uninstall")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        open.connect_clicked(clone!(
            #[weak(rename_to = list)]
            self,
            #[strong(rename_to = id)]
            app.id,
            move |_| {
                let Some(prefs) = list.prefs.upgrade() else { return };
                if prefs.app.open_app(&id).is_none() {
                    prefs.toast("That app is no longer installed");
                    list.refresh();
                }
            }
        ));
        uninstall.connect_clicked(clone!(
            #[weak(rename_to = list)]
            self,
            move |_| {
                let Some(prefs) = list.prefs.upgrade() else { return };
                let again = Rc::downgrade(&list);
                crate::browser::confirm_uninstall(&prefs.app, &prefs.window, &app, move || {
                    if let Some(list) = again.upgrade() {
                        list.refresh();
                    }
                });
            }
        ));
        row.add_suffix(&open);
        row.add_suffix(&uninstall);
        row
    }
}
