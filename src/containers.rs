//! Containers: tabs that keep their own cookies and site data, so that one site can be signed in to
//! with several accounts. The list is in `containers.json`; a container's data is in
//! `containers/<id>` of the profile and of the cache. History, bookmarks, passwords and per-site
//! settings are shared by all of them.
use crate::app::App;
use crate::groups::COLORS;
use crate::preferences::Prefs;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, graphene, gsk};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use webkit6::{CookiePersistentStorage, NetworkSession, WebsiteDataTypes};

/// The pictures a container can have: the name in the file, the one people see, and the shape as
/// an SVG path in a square of 16.
pub const ICONS: &[(&str, &str, &str)] = &[
    ("person", "Person", "M8 2a3 3 0 1 0 0 6a3 3 0 1 0 0-6z M2.5 14.5c0-3.2 2.4-5.3 5.5-5.3s5.5 2.1 5.5 5.3z"),
    (
        "briefcase",
        "Briefcase",
        "M2.5 5h11a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1z \
         M5.3 5V3.5a1.2 1.2 0 0 1 1.2-1.2h3a1.2 1.2 0 0 1 1.2 1.2V5H9.3V3.7H6.7V5z M7 8.2h2v1.6H7z",
    ),
    ("bank", "Bank", "M8 1.5L14.5 5.3v1.2h-13V5.3z M3 7.5h2V12H3z M7 7.5h2V12H7z M11 7.5h2V12h-2z M1.5 13h13v1.5h-13z"),
    (
        "cart",
        "Cart",
        "M1 2h2.2l.5 2H14.5L13 9.5H5.2l.4 1.5H13v1.5H4.3L2 3.5H1z \
         M5.5 13a1.2 1.2 0 1 0 0 2.4a1.2 1.2 0 1 0 0-2.4z M11.5 13a1.2 1.2 0 1 0 0 2.4a1.2 1.2 0 1 0 0-2.4z",
    ),
    ("house", "House", "M8 1.8L14.8 8H13v6H9.5v-4h-3v4H3V8H1.2z"),
    ("heart", "Heart", "M8 14S1.5 9.8 1.5 5.6A3.4 3.4 0 0 1 8 4.2a3.4 3.4 0 0 1 6.5 1.4C14.5 9.8 8 14 8 14z"),
    ("star", "Star", "M8 2L9.59 6.32L14.18 6.49L10.57 9.33L11.82 13.76L8 11.2L4.18 13.76L5.43 9.33L1.82 6.49L6.41 6.32z"),
    ("circle", "Circle", "M8 2.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z"),
];

/// How long after a container is deleted its directory is removed once more, in seconds.
const AFTER_LAST_WRITE: u32 = 3;
/// Longer names would push the address out of its bar.
const NAME_LENGTH: usize = 24;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Container {
    /// Never used again once its container is deleted: the directory is named after it.
    pub id: u32,
    pub name: String,
    /// Index into `groups::COLORS`.
    pub color: usize,
    /// A name from `ICONS`.
    pub icon: String,
}

impl Container {
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() { "Unnamed container" } else { self.name.trim() }
    }

    /// The CSS class that sets `--container` to this container's colour.
    pub fn class(&self) -> String {
        format!("container-{}", self.color % COLORS.len())
    }

    fn rgba(&self) -> gdk::RGBA {
        let [r, g, b] = COLORS[self.color % COLORS.len()].1;
        gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
    }

    /// The container's picture in its colour.
    pub fn picture(&self) -> gdk::Paintable {
        let shape = ICONS.iter().find(|i| i.0 == self.icon).unwrap_or(&ICONS[ICONS.len() - 1]).2;
        picture(shape, &self.rgba())
    }

    pub fn image(&self, size: i32) -> gtk::Image {
        gtk::Image::builder().paintable(&self.picture()).pixel_size(size).build()
    }
}

/// A shape of `ICONS`, filled.
pub(crate) fn picture(shape: &str, color: &gdk::RGBA) -> gdk::Paintable {
    let snapshot = gtk::Snapshot::new();
    if let Ok(path) = gsk::Path::parse(shape) {
        snapshot.append_fill(&path, gsk::FillRule::EvenOdd, color);
    }
    snapshot.to_paintable(Some(&graphene::Size::new(16.0, 16.0))).unwrap_or_else(|| gdk::Paintable::new_empty(16, 16))
}

/// One class per colour, each setting `--container`.
pub fn css() -> String {
    let rule = |(i, (_, [r, g, b])): (usize, &(&str, [u8; 3]))| format!(".container-{i} {{ --container: rgb({r} {g} {b}); }}\n");
    COLORS.iter().enumerate().map(rule).collect()
}

/// What a new profile starts with, as Firefox does.
fn defaults() -> Vec<Container> {
    let container = |id, name: &str, color, icon: &str| Container { id, name: name.into(), color, icon: icon.into() };
    vec![
        container(1, "Personal", 5, "person"),
        container(2, "Work", 1, "briefcase"),
        container(3, "Banking", 3, "bank"),
        container(4, "Shopping", 7, "cart"),
    ]
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    next: u32,
    containers: Vec<Container>,
}

/// The containers there are, and the WebKit sessions of those used since the browser started.
pub struct Containers {
    file: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    list: RefCell<Vec<Container>>,
    next: Cell<u32>,
    sessions: RefCell<HashMap<u32, NetworkSession>>,
}

impl Containers {
    pub fn load(data_dir: &Path, cache_dir: &Path) -> Self {
        let file = data_dir.join("containers.json");
        let saved: Option<Saved> = std::fs::read(&file).ok().and_then(|json| serde_json::from_slice(&json).ok());
        let (list, next) = match saved {
            Some(mut saved) => {
                let mut seen = std::collections::HashSet::new();
                saved.containers.retain(|c| c.id > 0 && seen.insert(c.id));
                let above = saved.containers.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                (saved.containers, saved.next.max(above))
            }
            None => (defaults(), 5),
        };
        Self {
            file,
            data: data_dir.join("containers"),
            cache: cache_dir.join("containers"),
            list: RefCell::new(list),
            next: Cell::new(next),
            sessions: RefCell::default(),
        }
    }

    pub fn all(&self) -> Vec<Container> {
        self.list.borrow().clone()
    }

    pub fn get(&self, id: u32) -> Option<Container> {
        self.list.borrow().iter().find(|c| c.id == id).cloned()
    }

    /// Where a container keeps its data, and its cache.
    pub fn dirs(&self, id: u32) -> (PathBuf, PathBuf) {
        (self.data.join(id.to_string()), self.cache.join(id.to_string()))
    }

    /// The sessions of the containers used in this run.
    pub fn sessions(&self) -> Vec<NetworkSession> {
        self.sessions.borrow().values().cloned().collect()
    }

    fn save(&self) -> std::io::Result<()> {
        let saved = Saved { next: self.next.get(), containers: self.all() };
        // Write, then rename: a crash midway must not lose the list.
        let new = self.file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(&saved)?)?;
        std::fs::rename(new, &self.file)
    }

    /// A new container in the colour used least so far.
    fn add(&self, name: &str) -> std::io::Result<Container> {
        let uses = |color: usize| self.list.borrow().iter().filter(|c| c.color == color).count();
        let color = (0..COLORS.len() - 1).min_by_key(|c| uses(*c)).unwrap_or(0); // Grey only by choice.
        let container = Container { id: self.next.get(), name: name.into(), color, icon: "circle".into() };
        self.next.set(container.id + 1);
        self.list.borrow_mut().push(container.clone());
        self.save()?;
        Ok(container)
    }

    fn edit(&self, id: u32, edit: impl FnOnce(&mut Container)) -> std::io::Result<()> {
        let before = self.all();
        if let Some(container) = self.list.borrow_mut().iter_mut().find(|c| c.id == id) {
            edit(container);
            container.name = container.name.chars().take(NAME_LENGTH).collect();
        }
        if before == self.all() { Ok(()) } else { self.save() }
    }

    /// Removes directories no container owns: of one deleted while WebKit still wrote to it, or
    /// whose removal failed.
    fn remove_strays(&self) {
        let known: Vec<String> = self.list.borrow().iter().map(|c| c.id.to_string()).collect();
        let roots = [self.data.clone(), self.cache.clone()];
        gio::spawn_blocking(move || {
            for root in roots {
                for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
                    if !known.iter().any(|id| entry.file_name().to_str() == Some(id)) {
                        let _ = std::fs::remove_dir_all(entry.path());
                    }
                }
            }
        });
    }
}

/// Everything a session holds for sites.
async fn clear_all(session: &NetworkSession) {
    clear(session, WebsiteDataTypes::ALL, glib::TimeSpan::from_seconds(0)).await;
}

/// Removes data from a session, and returns when it is gone.
pub async fn clear(session: &NetworkSession, kinds: WebsiteDataTypes, span: glib::TimeSpan) {
    let Some(manager) = session.website_data_manager() else { return };
    let (done, wait) = futures_channel::oneshot::channel();
    manager.clear(kinds, span, gio::Cancellable::NONE, move |_| {
        let _ = done.send(());
    });
    let _ = wait.await;
}

impl App {
    /// The session of a container, made when the container is first used in a run. `None` if there
    /// is no such container.
    pub fn container_session(self: &Rc<Self>, id: u32) -> Option<NetworkSession> {
        if let Some(session) = self.containers.sessions.borrow().get(&id) {
            return Some(session.clone());
        }
        self.containers.get(id)?;
        let session = self.new_container_session(id)?;
        self.containers.sessions.borrow_mut().insert(id, session.clone());
        Some(session)
    }

    /// A session like the one of normal windows, with its data elsewhere.
    fn new_container_session(self: &Rc<Self>, id: u32) -> Option<NetworkSession> {
        let (data, cache) = self.containers.dirs(id);
        for dir in [&data, &cache] {
            if let Err(e) = crate::store::private_dir(dir) {
                self.toast(&format!("Could not create the container's folder: {e}"));
                return None;
            }
        }
        let session = NetworkSession::new(data.join("web").to_str(), cache.to_str());
        if let Some(cookies) = session.cookie_manager() {
            cookies.set_persistent_storage(data.join("cookies.sqlite").to_str()?, CookiePersistentStorage::Sqlite);
        }
        crate::privacy::apply_cookies(&self.settings.borrow(), &session);
        if let Some(manager) = session.website_data_manager() {
            manager.set_favicons_enabled(true); // Or its tabs would have no icons.
        }
        for (host, pem) in self.store.certificates().unwrap_or_default() {
            if let Ok(certificate) = gio::TlsCertificate::from_pem(&pem) {
                session.allow_tls_certificate_for_host(&certificate, &host);
            }
        }
        session.connect_download_started(clone!(
            #[weak(rename_to = app)]
            self,
            move |_, download| {
                let view = download.web_view();
                let windows = app.windows.borrow().clone();
                let ours = |w: &&Rc<crate::browser::Browser>| view.is_some() && w.tabs.borrow().iter().any(|t| *t.view.borrow() == view);
                let window = windows.iter().find(ours).cloned().unwrap_or_else(|| app.front());
                crate::downloads::start(&window, download);
            }
        ));
        Some(session)
    }

    /// Every session that keeps data on disk: that of normal windows, and one for each container
    /// that has any. Those of containers not used in this run are made for the caller only.
    pub fn stored_sessions(self: &Rc<Self>) -> Vec<NetworkSession> {
        let mut sessions = vec![self.session.clone()];
        for container in self.containers.all() {
            let loaded = self.containers.sessions.borrow().get(&container.id).cloned();
            let used = || self.containers.dirs(container.id).0.exists();
            sessions.extend(loaded.or_else(|| used().then(|| self.new_container_session(container.id)).flatten()));
        }
        sessions
    }

    /// Makes the cookie setting hold in the containers too.
    pub fn apply_to_containers(&self) {
        for session in self.containers.sessions() {
            crate::privacy::apply_cookies(&self.settings.borrow(), &session);
        }
    }

    /// Runs once at the start.
    pub fn tidy_containers(&self) {
        self.containers.remove_strays();
    }

    /// Call after a container was renamed or recoloured.
    fn containers_changed(&self) {
        for window in self.windows.borrow().clone() {
            window.containers_changed();
        }
    }

    /// How many tabs are open in a container.
    fn container_tabs(&self, id: u32) -> usize {
        self.windows.borrow().iter().map(|w| w.tabs.borrow().iter().filter(|t| t.container() == Some(id)).count()).sum()
    }

    /// Closes a container's tabs and removes it with all its data.
    pub async fn delete_container(self: &Rc<Self>, id: u32) {
        for window in self.windows.borrow().clone() {
            window.close_container(id);
        }
        self.containers.list.borrow_mut().retain(|c| c.id != id);
        if let Err(e) = self.containers.save() {
            self.toast(&format!("Could not save the containers: {e}"));
        }
        let session = self.containers.sessions.borrow_mut().remove(&id);
        if let Some(session) = session {
            // WebKit has the files open; emptied first, so that nothing is left to write back.
            clear_all(&session).await;
        }
        let (data, cache) = self.containers.dirs(id);
        let remove = move || {
            let gone = |dir: &Path| !dir.exists() || std::fs::remove_dir_all(dir).is_ok();
            gone(&data) & gone(&cache)
        };
        if !gio::spawn_blocking(remove.clone()).await.unwrap_or(false) {
            self.toast("Could not remove all of the container's data");
        }
        // WebKit's cache writes what it just loaded a second late, also after it was emptied.
        glib::timeout_add_seconds_local_once(AFTER_LAST_WRITE, move || drop(gio::spawn_blocking(remove)));
    }
}

// ---- Settings ----

/// The Containers part of the settings window.
pub fn settings_group(prefs: &Rc<Prefs>, page: &adw::PreferencesPage) {
    let group = prefs.group(
        page,
        "Containers",
        "Tabs of a container have their own cookies and site data, so one site can be signed in to with several accounts. History, bookmarks and passwords are shared.",
    );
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
        move |_| match prefs.app.containers.add("") {
            Ok(container) => {
                list(&prefs, &group, &rows);
                edit(&prefs, &group, &rows, container.id);
            }
            Err(e) => prefs.toast(&format!("Could not save the containers: {e}")),
        }
    ));
}

/// Fills the group with a row for each container.
fn list(prefs: &Rc<Prefs>, group: &adw::PreferencesGroup, rows: &Rc<RefCell<Vec<adw::ActionRow>>>) {
    for row in rows.take() {
        group.remove(&row);
    }
    for container in prefs.app.containers.all() {
        let id = container.id;
        let row = adw::ActionRow::builder().title(container.label()).use_markup(false).build();
        row.add_prefix(&container.image(20));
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
fn edit(prefs: &Rc<Prefs>, group: &adw::PreferencesGroup, rows: &Rc<RefCell<Vec<adw::ActionRow>>>, id: u32) {
    let Some(container) = prefs.app.containers.get(id) else { return };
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
            if let Err(e) = prefs.app.containers.edit(id, edit) {
                prefs.toast(&format!("Could not save the containers: {e}"));
            }
            list(&prefs, &group, &rows);
            prefs.app.containers_changed();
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
    dialog.present(Some(&prefs.window));
    name.grab_focus();
}

fn confirm_delete(prefs: &Rc<Prefs>, group: &adw::PreferencesGroup, rows: &Rc<RefCell<Vec<adw::ActionRow>>>, id: u32) {
    let Some(container) = prefs.app.containers.get(id) else { return };
    let tabs = match prefs.app.container_tabs(id) {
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
                        prefs.app.delete_container(id).await;
                        list(&prefs, &group, &rows);
                        prefs.toast("Container deleted");
                    }
                ));
            }
        ),
    );
    dialog.present(Some(&prefs.window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_starts_with_four_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let containers = Containers::load(dir.path(), &dir.path().join("cache"));
        let names: Vec<_> = containers.all().iter().map(|c| c.name.clone()).collect();
        assert_eq!(names, ["Personal", "Work", "Banking", "Shopping"]);
        assert!(!dir.path().join("containers.json").exists(), "nothing is written until something changes");
        assert!(containers.all().iter().all(|c| ICONS.iter().any(|i| i.0 == c.icon) && c.color < COLORS.len()));

        let school = containers.add("School").unwrap();
        assert_eq!((school.id, school.color), (5, 0), "a new one takes the next number and an unused colour");
        containers.edit(2, |c| (c.name, c.color) = ("An employer with a very long name indeed".into(), 8)).unwrap();
        assert_eq!(containers.get(2).unwrap().name, "An employer with a very ");
        containers.edit(1, |c| c.name = "  ".into()).unwrap();
        assert_eq!(containers.get(1).unwrap().label(), "Unnamed container");
        assert_eq!(containers.get(2).unwrap().class(), "container-8");
        assert_eq!(containers.dirs(5).0, dir.path().join("containers/5"));

        // A deleted container's number is not given out again: its directory may still be there.
        containers.list.borrow_mut().retain(|c| c.id != 5);
        containers.save().unwrap();
        let again = Containers::load(dir.path(), &dir.path().join("cache"));
        assert_eq!(again.all(), containers.all());
        assert_eq!(again.add("").unwrap().id, 6);
        assert!(again.get(5).is_none() && again.sessions().is_empty());
    }

    #[test]
    fn a_damaged_list_is_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("containers.json");
        std::fs::write(&file, r#"{"next":2,"containers":[{"id":7,"name":"A"},{"id":7,"name":"B"},{"id":0,"name":"C"}]}"#).unwrap();
        let containers = Containers::load(dir.path(), dir.path());
        assert_eq!(containers.all().len(), 1);
        assert_eq!(containers.add("").unwrap().id, 8, "never the number of a container there is");
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(Containers::load(dir.path(), dir.path()).all().len(), 4);
        assert!(css().contains(".container-0 { --container: rgb("));
    }
}
