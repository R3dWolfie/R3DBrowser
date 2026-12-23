//! Ad blocking inside WebKit: filter lists are compiled once to WebKit's own bytecode, which it
//! memory-maps and shares between tabs. No filter engine runs in this process.
//!
//! Hiding rules for particular sites are the exception. WebKit would check all 16,000 of them
//! against every request, which took 100 ms per page, so they are looked up by site here.
use anyhow::{Context, Result};
use futures_channel::oneshot::{self, Receiver};
use r3dbrowser_core::filters::{Kept, MAX_LIST, SiteHiding, VERSION, convert, hiding_css};
// The lists and what is kept of them are the same on Windows.
pub use r3dbrowser_core::filters::{LISTS, Lists};
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::SystemTime;
use webkit6::{UserContentFilter, UserContentFilterStore};

/// Loads `http://` addresses over HTTPS before anything is sent. Local names, bare IP addresses
/// and addresses with a port are left alone: those are routers, printers and work in progress.
const HTTPS_ONLY: &str = r#"[
    {"trigger": {"url-filter": "^http://[^/:]+\\.[a-z][a-z0-9-]*/"}, "action": {"type": "make-https"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.local/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.localhost/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.lan/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.internal/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.home\\.arpa/"}, "action": {"type": "ignore-previous-rules"}}
]"#;

pub struct Blocker {
    store: UserContentFilterStore,
    kept: Kept,
    pub filters: RefCell<Vec<UserContentFilter>>,
    /// Added to a page when HTTPS-only mode is on.
    pub https_only: RefCell<Option<UserContentFilter>>,
    /// The user's lists that were left out of the last update, each with the reason.
    pub failed: RefCell<Vec<(String, String)>>,
    hiding: RefCell<SiteHiding>,
    /// What `new` began to read, until `load` takes it.
    reading: RefCell<Option<Reading>>,
}

/// The filters of an earlier run on their way from the disk. They are 50 MB, and no tab loads
/// before they are here, so the reading starts with the browser and goes on beside it.
struct Reading {
    filters: Vec<Receiver<Option<UserContentFilter>>>,
    https_only: Receiver<Option<UserContentFilter>>,
    hiding: gio::JoinHandle<SiteHiding>,
}

impl Blocker {
    pub fn new(dir: PathBuf) -> Self {
        std::fs::create_dir_all(&dir).expect("cannot create filter directory");
        let this = Self {
            store: UserContentFilterStore::new(dir.to_str().expect("data path is not UTF-8")),
            kept: Kept::new(&dir),
            filters: RefCell::default(),
            https_only: RefCell::default(),
            failed: RefCell::default(),
            hiding: RefCell::default(),
            reading: RefCell::default(),
        };
        let read = |id: &str| {
            let (sender, receiver) = oneshot::channel();
            this.store.load(id, gio::Cancellable::NONE, move |filter| drop(sender.send(filter.ok())));
            receiver
        };
        let kept = this.kept.clone();
        this.reading.replace(Some(Reading {
            filters: this.kept.installed().iter().filter(|id| id.starts_with(VERSION)).map(|id| read(id)).collect(),
            https_only: read(&format!("{VERSION}-https-only")),
            hiding: gio::spawn_blocking(move || kept.hiding()),
        }));
        this
    }

    /// Waits for the filters compiled by an earlier run, which `new` began to read.
    pub async fn load(&self) {
        let Some(reading) = self.reading.take() else { return };
        let mut filters = Vec::new();
        for filter in reading.filters {
            filters.extend(filter.await.ok().flatten());
        }
        self.filters.replace(filters);
        let https_only = match reading.https_only.await.ok().flatten() {
            Some(filter) => Some(filter),
            None => self.store.save_future(&format!("{VERSION}-https-only"), &glib::Bytes::from_static(HTTPS_ONLY.as_bytes())).await.ok(),
        };
        self.https_only.replace(https_only);
        self.hiding.replace(reading.hiding.await.unwrap_or_default());
    }

    /// The stylesheet that hides a site's own ads. Often empty.
    pub fn hiding_css(&self, host: &str) -> String {
        hiding_css(&self.hiding.borrow(), host)
    }

    /// When the filters were last updated.
    pub fn updated(&self) -> Option<SystemTime> {
        self.kept.updated()
    }

    pub fn is_stale(&self, lists: &Lists) -> bool {
        self.kept.is_stale(lists, self.filters.borrow().is_empty())
    }

    /// Downloads and compiles the lists. If a built-in list fails, the current filters stay in
    /// place. A list the user added that fails is left out and noted in `failed`.
    pub async fn update(&self, lists: &Lists) -> Result<()> {
        let session = soup::Session::new();
        let fetch = async |url: &str| crate::update::fetch(&session, url, MAX_LIST).await;
        let failed = lists.update(fetch, async |texts| self.install(texts).await).await?;
        self.failed.replace(failed);
        self.kept.set_chosen(lists)?;
        Ok(())
    }

    pub async fn install(&self, lists: Vec<String>) -> Result<()> {
        let (compiled, hiding) =
            gio::spawn_blocking(move || convert(lists)).await.expect("filter conversion panicked")?;
        let mut filters = Vec::new();
        for (id, json) in &compiled {
            let bytes = glib::Bytes::from(json.as_bytes());
            filters.push(self.store.save_future(id, &bytes).await.with_context(|| format!("compiling {id}"))?);
        }
        let names: Vec<String> = compiled.into_iter().map(|(id, _)| id).collect();
        for old in self.kept.installed().iter().filter(|id| !names.contains(id)) {
            let _ = self.store.remove_future(old).await;
        }
        self.kept.set_hiding(&hiding)?;
        self.kept.set_installed(&names)?;
        self.filters.replace(filters);
        self.hiding.replace(hiding);
        crate::footprint::give_back().await; // Compiling leaves well over 100 MB.
        Ok(())
    }
}
