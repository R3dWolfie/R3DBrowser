//! What both versions show of containers: their pictures, and their part of the settings.
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib, graphene, gsk};
use r3dbrowser_core::containers::{COLORS, Container, ICONS, List, NAME_LENGTH};
use std::cell::RefCell;
use std::rc::Rc;

/// The settings around the group, and the browser behind them.
pub trait Host: Sized + 'static {
    fn containers(&self) -> &List;
    fn toast(&self, text: &str);
    /// The window the dialogs open over.
    fn window(&self) -> gtk::Widget;
    /// A container was renamed or recoloured: what shows it in the windows follows.
    fn containers_changed(&self);
    /// How many tabs are open in a container.
    fn container_tabs(&self, id: u32) -> usize;
    /// Closes a container's tabs and removes it with all its data.
    fn delete_container(self: &Rc<Self>, id: u32) -> impl Future<Output = ()>;
}

/// A shape of `ICONS`, filled.
pub fn picture(shape: &str, color: &gdk::RGBA) -> gdk::Paintable {
    let snapshot = gtk::Snapshot::new();
    if let Ok(path) = gsk::Path::parse(shape) {
        snapshot.append_fill(&path, gsk::FillRule::EvenOdd, color);
    }
    snapshot.to_paintable(Some(&graphene::Size::new(16.0, 16.0))).unwrap_or_else(|| gdk::Paintable::new_empty(16, 16))
}

/// The container's picture in its colour.
pub fn paintable(container: &Container) -> gdk::Paintable {
    let [r, g, b] = container.rgb();
    picture(container.shape(), &gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0))
}

pub fn image(container: &Container, size: i32) -> gtk::Image {
    gtk::Image::builder().paintable(&paintable(container)).pixel_size(size).build()
}

// ---- Settings ----

/// The Containers part of the settings.
pub fn settings_group<H: Host>(prefs: &Rc<H>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Containers")
        .description("Tabs of a container have their own cookies and site data, so one site can be signed in to with several accounts. History, bookmarks and passwords are shared.")
        .build();
    let add = gtk::Button::builder().label("Add Container").css_classes(["flat"]).build();
    group.set_header_suffix(Some(&add));
    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    list(prefs, &group, &rows);
    add.connect_clicked(clone!(
        #[weak]
        prefs,
        #[weak]
        group,
        #[strong]
        rows,
        move |_| match prefs.containers().add("") {
            Ok(container) => {
                list(&prefs, &group, &rows);
                edit(&prefs, &group, &rows, container.id);
            }
            Err(e) => prefs.toast(&format!("Could not save the containers: {e}")),
        }
    ));
    group
}

/// Fills the group with a row for each container.
fn list<H: Host>(prefs: &Rc<H>, group: &adw::PreferencesGroup, rows: &Rc<RefCell<Vec<adw::ActionRow>>>) {
    for row in rows.take() {
        group.remove(&row);
    }
    for container in prefs.containers().all() {
        let id = container.id;
        let row = adw::ActionRow::builder().title(container.label()).use_markup(false).build();
        row.add_prefix(&image(&container, 20));
        let button = |icon: &str, tip: &str| {
            gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build()
        };
        let change = button("document-edit-symbolic", "Rename, recolour or change the picture");
        change.connect_clicked(clone!(
            #[weak]
            prefs,
            #[weak]
            group,
            #[strong]
            rows,
            move |_| edit(&prefs, &group, &rows, id)
        ));
        let delete = button("user-trash-symbolic", "Delete");
        delete.connect_clicked(clone!(
            #[weak]
            prefs,
            #[weak]
            group,
            #[strong]
            rows,
            move |_| confirm_delete(&prefs, &group, &rows, id)
        ));
        row.add_suffix(&change);
        row.add_suffix(&delete);
        group.add(&row);
        rows.borrow_mut().push(row);
    }
}

/// The window for a container's name, colour and picture.
fn edit<H: Host>(prefs: &Rc<H>, group: &adw::PreferencesGroup, rows: &Rc<RefCell<Vec<adw::ActionRow>>>, id: u32) {
    let Some(container) = prefs.containers().get(id) else { return };
    let name = adw::EntryRow::builder().title("Name").text(&container.name).max_length(NAME_LENGTH as i32).build();
    let fields = adw::PreferencesGroup::new();
    fields.add(&name);
    let change = clone!(
        #[weak]
        prefs,
        #[weak]
        group,
        #[strong]
        rows,
        move |edit: &dyn Fn(&mut Container)| {
            if let Err(e) = prefs.containers().edit(id, edit) {
                prefs.toast(&format!("Could not save the containers: {e}"));
            }
            list(&prefs, &group, &rows);
            prefs.containers_changed();
        }
    );
    // One of each row is chosen at a time.
    let choices = |tips: Vec<&str>, chosen: usize, classes: &dyn Fn(usize) -> Vec<String>, picked: Rc<dyn Fn(usize)>| {
        let line = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
        let mut first: Option<gtk::ToggleButton> = None;
        for (i, tip) in tips.into_iter().enumerate() {
            let button = gtk::ToggleButton::builder().tooltip_text(tip).active(i == chosen).css_classes(classes(i)).build();
            match &first {
                Some(first) => button.set_group(Some(first)),
                None => first = Some(button.clone()),
            }
            let picked = picked.clone();
            button.connect_toggled(move |button| {
                if button.is_active() {
                    picked(i);
                }
            });
            line.append(&button);
        }
        line
    };
    let colors = choices(
        COLORS.iter().map(|c| c.0).collect(),
        container.color % COLORS.len(),
        &|i| vec!["group-swatch".into(), format!("group-{i}")],
        Rc::new({
            let change = change.clone();
            move |i| change(&|c| c.color = i)
        }),
    );
    let icons = choices(
        ICONS.iter().map(|i| i.1).collect(),
        ICONS.iter().position(|i| i.0 == container.icon).unwrap_or(ICONS.len() - 1),
        &|_| vec!["flat".into(), "container-picture".into()],
        Rc::new({
            let change = change.clone();
            move |i| change(&|c| c.icon = ICONS[i].0.into())
        }),
    );
    // The pictures are drawn in the text colour here: the swatches above show the colour.
    let mut button = icons.first_child();
    for (_, _, shape) in ICONS {
        let Some(toggle) = button.and_downcast::<gtk::ToggleButton>() else { break };
        let ink = if adw::StyleManager::default().is_dark() { gdk::RGBA::new(0.9, 0.9, 0.9, 1.0) } else { gdk::RGBA::new(0.2, 0.2, 0.2, 1.0) };
        toggle.set_child(Some(&gtk::Image::builder().paintable(&picture(shape, &ink)).pixel_size(18).build()));
        button = toggle.next_sibling();
    }
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(6)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.append(&fields);
    content.append(&colors);
    content.append(&icons);
    let toolbar = adw::ToolbarView::builder().content(&content).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder().title("Container").content_width(400).child(&toolbar).build();
    name.connect_changed({
        let change = change.clone();
        move |name| change(&|c| c.name = name.text().into())
    });
    name.connect_entry_activated(clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    dialog.present(Some(&prefs.window()));
    name.grab_focus();
}

fn confirm_delete<H: Host>(prefs: &Rc<H>, group: &adw::PreferencesGroup, rows: &Rc<RefCell<Vec<adw::ActionRow>>>, id: u32) {
    let Some(container) = prefs.containers().get(id) else { return };
    let tabs = match prefs.container_tabs(id) {
        0 => String::new(),
        1 => "Its tab closes. ".into(),
        n => format!("Its {n} tabs close. "),
    };
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Delete “{}”?", container.label()))
        .body(format!("{tabs}Its cookies and site data are removed, which signs you out of the sites you used in it. This cannot be undone."))
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(
        Some("delete"),
        clone!(
            #[weak]
            prefs,
            #[weak]
            group,
            #[strong]
            rows,
            move |_, _| {
                glib::spawn_future_local(clone!(
                    #[strong]
                    rows,
                    async move {
                        prefs.delete_container(id).await;
                        list(&prefs, &group, &rows);
                        prefs.toast("Container deleted");
                    }
                ));
            }
        ),
    );
    dialog.present(Some(&prefs.window()));
}
