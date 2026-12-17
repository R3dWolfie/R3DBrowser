//! The new tab page: the sites used most, as shortcuts the user can pin, edit, remove and add to.
//! Plain widgets rather than a web page, so a blank tab needs no web process.
use crate::app::App;
use crate::browser::{self, Browser};
use crate::history::{self, Tile};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use std::rc::Rc;

/// Two rows of eight on a wide window, with the last place for adding one.
const TILES: usize = 15;
const BOOKMARKS: usize = 4;

struct Page {
    app: Rc<App>,
    tiles: gtk::FlowBox,
    bookmarks: gtk::Box,
}

/// The window a widget is in.
fn browser_of(app: &App, widget: &impl IsA<gtk::Widget>) -> Option<Rc<Browser>> {
    let root = widget.root()?;
    let windows = app.windows.borrow();
    windows.iter().find(|b| b.window.upcast_ref::<gtk::Root>() == &root).cloned()
}

pub fn page(app: &Rc<App>, private: bool) -> gtk::Widget {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(32)
        .valign(gtk::Align::Center)
        .css_classes(["new-tab-column"])
        .build();
    column.append(&gtk::Image::builder().paintable(&app.logo).pixel_size(104).css_classes(["logo"]).build());

    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    pill.append(&gtk::Image::from_icon_name("system-search-symbolic"));
    pill.append(&gtk::Label::new(Some("Search or enter address")));
    let search = gtk::Button::builder().child(&pill).css_classes(["search-pill"]).build();
    search.connect_clicked(clone!(
        #[weak]
        app,
        move |search| {
            if let Some(browser) = browser_of(&app, search) {
                browser.focus_address();
            }
        }
    ));
    column.append(&adw::Clamp::builder().maximum_size(640).child(&search).build());

    if private {
        let note = "Pages, searches and cookies from this window are forgotten when it closes. \
                    Files you download and bookmarks you add are kept.";
        let note = gtk::Label::builder().label(note).wrap(true).justify(gtk::Justification::Center).build();
        note.add_css_class("dim-label");
        column.append(&gtk::Label::builder().label("Private Window").css_classes(["title-2"]).build());
        column.append(&note);
    } else {
        let tiles = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .column_spacing(4)
            .row_spacing(8)
            .halign(gtk::Align::Center)
            .build();
        let bookmarks = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        column.append(&tiles);
        column.append(&bookmarks);
        if !app.settings.borrow().welcomed {
            column.append(&welcome(app));
        }
        let page = Rc::new(Page { app: app.clone(), tiles, bookmarks });
        app.places.watch(&page.tiles, {
            let page = Rc::downgrade(&page);
            move || {
                if let Some(page) = page.upgrade() {
                    page.fill();
                }
            }
        });
        // What is used most changes while the tab is in the background. The page lives as long
        // as this handler, which is as long as the tab stays blank.
        column.connect_map(move |_| page.fill());
    }

    let clamp = adw::Clamp::builder().maximum_size(1000).tightening_threshold(600).child(&column).build();
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .css_classes(["new-tab"])
        .build()
        .upcast()
}

/// Offered once, until put away: what someone coming from another browser wants first.
fn welcome(app: &Rc<App>) -> gtk::Widget {
    let row = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).css_classes(["welcome"]).build();
    let chip = |label: &str| gtk::Button::builder().label(label).css_classes(["offer"]).build();
    let import = chip("Import from Another Browser");
    import.set_action_name(Some("win.import"));
    row.append(&import);
    let vertical = gtk::ToggleButton::builder().label("Vertical Tabs").css_classes(["offer"]).build();
    vertical.set_active(app.settings.borrow().vertical_tabs);
    vertical.connect_toggled(clone!(
        #[weak]
        app,
        move |vertical| app.change(|s| s.vertical_tabs = vertical.is_active())
    ));
    row.append(&vertical);
    let default = chip("Make Default Browser");
    default.connect_clicked(clone!(
        #[weak]
        app,
        move |default| {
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
    ));
    row.append(&default);
    let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Do not show again").css_classes(["flat", "circular"]).build();
    close.connect_clicked(clone!(
        #[weak]
        app,
        #[weak]
        row,
        move |_| {
            row.set_visible(false);
            app.change(|s| s.welcomed = true);
        }
    ));
    row.append(&close);
    row.upcast()
}

impl Page {
    fn fill(self: &Rc<Self>) {
        self.tiles.remove_all();
        for tile in self.app.places.tiles(&self.app.store, TILES) {
            self.tiles.append(&self.tile(&tile));
        }
        let add = tile_button("Add Shortcut", &gtk::Image::builder().icon_name("list-add-symbolic").pixel_size(24).build());
        add.add_css_class("add");
        add.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |add| this.edit(add.upcast_ref(), None)
        ));
        self.tiles.append(&add);
        // The box is as wide as the columns it may have, so empty ones would push the tiles left.
        let columns = (self.tiles.observe_children().n_items()).min(8);
        self.tiles.set_min_children_per_line(columns.min(2));
        self.tiles.set_max_children_per_line(columns);
        // Tab should go from shortcut to shortcut, not stop on the box around each as well.
        let mut child = self.tiles.first_child();
        while let Some(wrapper) = child {
            wrapper.set_focusable(false);
            child = wrapper.next_sibling();
        }

        while let Some(old) = self.bookmarks.first_child() {
            self.bookmarks.remove(&old);
        }
        let recent = self.app.store.recent_bookmarks(BOOKMARKS).unwrap_or_default();
        if recent.is_empty() {
            return;
        }
        let heading = gtk::Label::builder().label("Recent Bookmarks").css_classes(["section"]).build();
        let chips = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(BOOKMARKS as u32)
            .column_spacing(8)
            .row_spacing(8)
            .halign(gtk::Align::Center)
            .build();
        for bookmark in recent {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            line.append(&self.app.icons.widget(&bookmark.url, 16));
            let name = if bookmark.title.is_empty() { history::tidy(&bookmark.url) } else { bookmark.title };
            line.append(&gtk::Label::builder().label(name).ellipsize(pango::EllipsizeMode::End).max_width_chars(22).build());
            let chip = gtk::Button::builder().child(&line).tooltip_text(&bookmark.url).css_classes(["chip"]).build();
            chip.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |chip| this.open(chip.upcast_ref(), &bookmark.url, false)
            ));
            chips.append(&chip);
            if let Some(wrapper) = chip.parent() {
                wrapper.set_focusable(false);
            }
        }
        self.bookmarks.append(&heading);
        self.bookmarks.append(&chips);
    }

    fn open(&self, from: &gtk::Widget, url: &str, new_tab: bool) {
        if let Some(browser) = browser_of(&self.app, from) {
            if new_tab { browser.open(url, false) } else { browser.navigate(url) }
        }
    }

    fn tile(self: &Rc<Self>, tile: &Tile) -> gtk::Widget {
        let name = if tile.title.is_empty() || !tile.pinned { history::site(&tile.url).to_string() } else { tile.title.clone() };
        let name = if name.is_empty() { tile.url.clone() } else { name };
        let button = tile_button(&name, &self.app.icons.widget(&tile.url, 32));
        button.set_tooltip_text(Some(&if tile.title.is_empty() { tile.url.clone() } else { format!("{}\n{}", tile.title, tile.url) }));
        let url = tile.url.clone();
        button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |button| this.open(button.upcast_ref(), &url, false)
        ));

        let menu = gio::Menu::new();
        menu.append(Some("Open in New Tab"), Some("tile.open"));
        menu.append(Some(if tile.pinned { "Unpin" } else { "Pin" }), Some("tile.pin"));
        menu.append(Some("Edit…"), Some("tile.edit"));
        menu.append(Some("Remove"), Some("tile.remove"));
        let more = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text("Pin, edit or remove")
            .menu_model(&menu)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .css_classes(["flat", "circular", "tile-menu"])
            .build();
        let overlay = gtk::Overlay::builder().child(&button).css_classes(["tile-box"]).build();
        overlay.add_overlay(&more);
        if tile.pinned {
            let pin = gtk::Image::builder()
                .icon_name("view-pin-symbolic")
                .pixel_size(12)
                .halign(gtk::Align::Start)
                .valign(gtk::Align::Start)
                .can_target(false)
                .css_classes(["tile-pin"])
                .build();
            overlay.add_overlay(&pin);
        }

        let actions = gio::SimpleActionGroup::new();
        let add = |name: &str, run: Box<dyn Fn(&Rc<Self>, &gtk::Widget, &Tile)>| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                overlay,
                #[strong]
                tile,
                move |_, _| run(&this, overlay.upcast_ref(), &tile)
            ));
            actions.add_action(&action);
        };
        add("open", Box::new(|this, from, tile| this.open(from, &tile.url, true)));
        add("edit", Box::new(|this, from, tile| this.edit(from, Some(tile))));
        add(
            "pin",
            Box::new(|this, _, tile| {
                let store = &this.app.store;
                let _ = if tile.pinned { store.unpin(&tile.url) } else { store.pin(None, &tile.url, &tile.title) };
                this.fill_later();
            }),
        );
        add(
            "remove",
            Box::new(|this, _, tile| {
                let _ = this.app.store.hide_tile(&tile.url);
                this.fill_later();
            }),
        );
        overlay.insert_action_group("tile", Some(&actions));
        let right_click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        right_click.connect_pressed(clone!(
            #[weak]
            more,
            move |_, _, _, _| more.popup()
        ));
        overlay.add_controller(right_click);
        overlay.upcast()
    }

    /// Refills once the menu that asked for it has closed: it belongs to a tile that goes away.
    fn fill_later(self: &Rc<Self>) {
        let this = self.clone();
        glib::idle_add_local_once(move || this.fill());
    }

    /// Asks for the name and address of a shortcut: a new one, or `old` to change.
    fn edit(self: &Rc<Self>, from: &gtk::Widget, old: Option<&Tile>) {
        let name = adw::EntryRow::builder().title("Name").text(old.map_or("", |t| t.title.as_str())).build();
        let address = adw::EntryRow::builder()
            .title("Address")
            .text(old.map_or("", |t| t.url.as_str()))
            .input_purpose(gtk::InputPurpose::Url)
            .activates_default(true)
            .build();
        name.set_activates_default(true);
        let rows = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        rows.append(&name);
        rows.append(&address);
        let dialog = adw::AlertDialog::builder()
            .heading(if old.is_some() { "Edit Shortcut" } else { "Add Shortcut" })
            .extra_child(&rows)
            .default_response("save")
            .close_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("save", if old.is_some() { "Save" } else { "Add" })]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        let valid = clone!(
            #[weak]
            dialog,
            #[weak]
            address,
            move || dialog.set_response_enabled("save", browser::address(&address.text()).is_some())
        );
        valid();
        address.connect_changed(move |_| valid());
        let was_pinned = old.filter(|t| t.pinned).map(|t| t.url.clone());
        dialog.connect_response(
            Some("save"),
            clone!(
                #[weak(rename_to = this)]
                self,
                move |_, _| {
                    let Some(url) = browser::address(&address.text()) else { return };
                    let _ = this.app.store.pin(was_pinned.as_deref(), &url, name.text().trim());
                    this.fill();
                }
            ),
        );
        dialog.present(Some(from));
    }
}

/// A shortcut: a rounded square with an icon in it and a name below.
fn tile_button(name: &str, icon: &impl IsA<gtk::Widget>) -> gtk::Button {
    let square = gtk::CenterBox::builder().center_widget(icon).halign(gtk::Align::Center).css_classes(["tile-icon"]).build();
    let label = gtk::Label::builder()
        .label(name)
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(10)
        .width_chars(10)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&square);
    content.append(&label);
    gtk::Button::builder().child(&content).css_classes(["flat", "tile"]).build()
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
}
