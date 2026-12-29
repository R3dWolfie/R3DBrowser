//! Containers: cookies and site data of their own for some tabs, beside those of the ordinary ones.
//! Everything else is shared with them: the processes, the settings, and what is added to every
//! page, so an extension works in a container's tabs as in any other.
use super::*;

/// What the pages of containers load with, by the container's number. Made when a container is
/// first used in a run.
#[derive(Default)]
pub(super) struct Stores(RefCell<HashMap<u32, (Owned, Owned)>>);

impl Stores {
    /// Calls `act` with the cookies and site data of each container used so far.
    pub(super) fn each_store(&self, act: impl Fn(Ref)) {
        let stores: Vec<Ref> = self.0.borrow().values().map(|made| made.0.0).collect();
        stores.into_iter().for_each(act);
    }
}

impl Engine {
    /// What a page of this container is made with. Its cookies and site data are kept in `data`,
    /// laid out as the profile is for ordinary tabs (see `Engine::new`).
    pub(super) fn container(&self, id: u32, data: &Path) -> Ref {
        let mut stores = self.containers.0.borrow_mut();
        let made = stores.entry(id).or_insert_with(|| {
            let store = Owned(wk!(WKWebsiteDataStoreConfigurationCreate()));
            let place = |name: &str| string(&data.join(name).to_string_lossy());
            wk!(WKWebsiteDataStoreConfigurationSetNetworkCacheDirectory(store.0, place("cache").0));
            wk!(WKWebsiteDataStoreConfigurationSetCacheStorageDirectory(store.0, place("cache-storage").0));
            wk!(WKWebsiteDataStoreConfigurationSetIndexedDBDatabaseDirectory(store.0, place("indexed-db").0));
            wk!(WKWebsiteDataStoreConfigurationSetLocalStorageDirectory(store.0, place("local-storage").0));
            wk!(WKWebsiteDataStoreConfigurationSetGeneralStorageDirectory(store.0, place("storage").0));
            wk!(WKWebsiteDataStoreConfigurationSetResourceLoadStatisticsDirectory(store.0, place("statistics").0));
            wk!(WKWebsiteDataStoreConfigurationSetServiceWorkerRegistrationDirectory(store.0, place("service-workers").0));
            wk!(WKWebsiteDataStoreConfigurationSetCookieStorageFile(store.0, place("cookies.db").0));
            let store = Owned(wk!(WKWebsiteDataStoreCreateWithConfiguration(store.0)));
            wk!(WKWebsiteDataStoreEnableDefaultNetworkProxySettings(store.0));
            self.tell_of_certificates(store.0);
            let configuration = Self::configure(&store, &self.context, &self.preferences, self.contents.container(id));
            extension::serve_files(&configuration);
            (store, configuration)
        });
        made.1.0
    }

    /// The cookies and site data of a container, opened if it was not used in this run: for
    /// clearing them. Lent for as long as the container is not deleted.
    pub fn container_store(&self, id: u32, data: &Path) -> Ref {
        self.container(id, data);
        self.containers.0.borrow().get(&id).map_or(null(), |made| made.0.0)
    }

    /// A container's cookies are taken or refused as everyone's are. Said with every new page,
    /// as for ordinary ones, and when the setting changes.
    pub(super) fn tell_container_about_cookies(&self, id: u32) {
        let store = self.containers.0.borrow().get(&id).map(|made| made.0.0);
        if let Some(store) = store {
            self.tell_store_about_cookies(store);
        }
    }

    pub(super) fn tell_containers_about_cookies(&self) {
        let ids: Vec<u32> = self.containers.0.borrow().keys().copied().collect();
        ids.into_iter().for_each(|id| self.tell_container_about_cookies(id));
    }

    /// Lets go of a container's cookies and site data: for when it is deleted, once its pages are
    /// closed. What is on disk is the caller's to remove.
    pub fn forget_container(&self, id: u32) {
        self.containers.0.borrow_mut().remove(&id);
        let gone = self.contents.containers.borrow_mut().remove(&id);
        drop(gone);
    }

    /// How many containers were used in this run.
    #[cfg(test)]
    pub fn containers_used(&self) -> usize {
        self.containers.0.borrow().len()
    }
}

impl View {
    /// A page in a container, which keeps what sites store in `data`.
    pub fn in_container(engine: &Engine, id: u32, data: &Path, parent: HWND, events: Rc<dyn Events>) -> Rc<Self> {
        let view = Self::for_page(engine.container(id, data), parent, events);
        engine.tell_container_about_cookies(id);
        view
    }
}
