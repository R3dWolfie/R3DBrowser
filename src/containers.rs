//! Containers: tabs that keep their own cookies and site data, so that one site can be signed in to
//! with several accounts. The list is in `containers.json`; a container's data is in
//! `containers/<id>` of the profile and of the cache. History, bookmarks, passwords and per-site
//! settings are shared by all of them.
use crate::app::App;
use crate::preferences::Prefs;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
pub use r3dbrowser_core::containers::{Container, ICONS, List, css};
pub use r3dbrowser_widgets::containers::{image, paintable, picture};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use webkit6::{CookiePersistentStorage, NetworkSession, WebsiteDataTypes};

/// How long after a container is deleted its directory is removed once more, in seconds.
const AFTER_LAST_WRITE: u32 = 3;
/// The containers there are, and the WebKit sessions of those used since the browser started.
pub struct Containers {
    list: List,
    sessions: RefCell<HashMap<u32, NetworkSession>>,
}

impl std::ops::Deref for Containers {
    type Target = List;

    fn deref(&self) -> &List {
        &self.list
    }
}

impl Containers {
    pub fn load(data_dir: &Path, cache_dir: &Path) -> Self {
        Self { list: List::load(data_dir, cache_dir), sessions: RefCell::default() }
    }

    /// The sessions of the containers used in this run.
    pub fn sessions(&self) -> Vec<NetworkSession> {
        self.sessions.borrow().values().cloned().collect()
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
        if let Err(e) = self.containers.remove(id) {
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

impl r3dbrowser_widgets::containers::Host for Prefs {
    fn containers(&self) -> &List {
        &self.app.containers
    }

    fn toast(&self, text: &str) {
        Prefs::toast(self, text);
    }

    fn window(&self) -> gtk::Widget {
        self.window.clone().into()
    }

    fn containers_changed(&self) {
        self.app.containers_changed();
    }

    fn container_tabs(&self, id: u32) -> usize {
        self.app.container_tabs(id)
    }

    async fn delete_container(self: &Rc<Self>, id: u32) {
        self.app.delete_container(id).await;
    }
}

/// The Containers part of the settings window.
pub fn settings_group(prefs: &Rc<Prefs>, page: &adw::PreferencesPage) {
    page.add(&r3dbrowser_widgets::containers::settings_group(prefs));
}
