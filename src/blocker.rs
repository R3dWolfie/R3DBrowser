//! Ad blocking inside WebKit: filter lists are compiled once to WebKit's own bytecode, which it
//! memory-maps and shares between tabs. No filter engine runs in this process.
//!
//! Hiding rules for particular sites are the exception. WebKit would check all 16,000 of them
//! against every request, which took 100 ms per page, so they are looked up by site here.
use anyhow::{Context, Result, ensure};
use futures_channel::oneshot::{self, Receiver};
use r3dbrowser_core::filters::{SiteHiding, VERSION, convert};
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use webkit6::{UserContentFilter, UserContentFilterStore};

/// The lists the user can switch off: name, what it does, address.
pub const LISTS: &[(&str, &str, &str)] = &[
    ("EasyList", "Ads", "https://easylist.to/easylist/easylist.txt"),
    ("EasyPrivacy", "Trackers", "https://easylist.to/easylist/easyprivacy.txt"),
    ("uBlock filters", "Ads that slip through, pop-ups, cookie tricks", "https://ublockorigin.github.io/uAssets/filters/filters.min.txt"),
    ("uBlock privacy", "More trackers", "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt"),
];
/// Fixes for pages the lists above break. Used whenever one of them is.
const UNBREAK: &str = "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt";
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
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);
/// Several times the size of the largest list in use.
const MAX_LIST: usize = 32 << 20;

/// Which lists to use, by address.
#[derive(Default, PartialEq)]
pub struct Lists {
    pub builtin: Vec<String>,
    /// Added by the user. One that cannot be used is left out; the rest still work.
    pub custom: Vec<String>,
}

impl Lists {
    pub fn of(settings: &crate::settings::Settings) -> Self {
        let on = LISTS.iter().map(|l| l.2).filter(|url| !settings.disabled_lists.contains(*url));
        Self { builtin: on.map(Into::into).collect(), custom: settings.custom_lists.clone() }
    }

    fn is_empty(&self) -> bool {
        self.builtin.is_empty() && self.custom.is_empty()
    }

    fn names(&self) -> String {
        self.builtin.iter().chain(&self.custom).map(|url| format!("{url}\n")).collect()
    }
}

pub struct Blocker {
    store: UserContentFilterStore,
    /// Names of the installed filters; its modification time is the last update.
    stamp: PathBuf,
    /// The addresses of the lists the installed filters were made from.
    chosen: PathBuf,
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
            stamp: dir.join("updated"),
            chosen: dir.join("lists"),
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
        let hiding = this.hiding_path();
        this.reading.replace(Some(Reading {
            filters: this.installed().iter().filter(|id| id.starts_with(VERSION)).map(|id| read(id)).collect(),
            https_only: read(&format!("{VERSION}-https-only")),
            hiding: gio::spawn_blocking(move || serde_json::from_slice(&std::fs::read(hiding).unwrap_or_default()).unwrap_or_default()),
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

    fn hiding_path(&self) -> PathBuf {
        self.stamp.with_file_name("hiding.json")
    }

    /// The stylesheet that hides a site's own ads. Often empty.
    pub fn hiding_css(&self, host: &str) -> String {
        let hiding = self.hiding.borrow();
        let parents = std::iter::successors(Some(host), |h| h.split_once('.').map(|(_, parent)| parent));
        // One rule per selector: an invalid selector would void a whole list of them.
        let selectors = parents.filter_map(|domain| hiding.get(domain)).flatten();
        selectors.map(|s| format!("{s}{{display:none!important}}\n")).collect()
    }

    fn installed(&self) -> Vec<String> {
        let names = std::fs::read_to_string(&self.stamp).unwrap_or_default();
        names.lines().map(Into::into).collect()
    }

    /// When the filters were last updated.
    pub fn updated(&self) -> Option<SystemTime> {
        std::fs::metadata(&self.stamp).and_then(|m| m.modified()).ok()
    }

    pub fn is_stale(&self, lists: &Lists) -> bool {
        let age = self.updated().and_then(|t| t.elapsed().ok());
        let changed = std::fs::read_to_string(&self.chosen).ok().is_some_and(|names| names != lists.names());
        (self.filters.borrow().is_empty() && !lists.is_empty()) || age.is_none_or(|a| a > MAX_AGE) || changed
    }

    /// Downloads and compiles the lists. If a built-in list fails, the current filters stay in
    /// place. A list the user added that fails is left out and noted in `failed`.
    pub async fn update(&self, lists: &Lists) -> Result<()> {
        let session = soup::Session::new();
        let fetch = async |url: &str| -> Result<String> {
            let body = crate::update::fetch(&session, url, MAX_LIST).await?;
            let text = String::from_utf8_lossy(&body).into_owned();
            ensure!(!text.trim_start().starts_with('<'), "this is a web page, not a filter list");
            Ok(text)
        };
        let mut texts = Vec::new();
        let unbreak = (!lists.builtin.is_empty()).then_some(UNBREAK.to_string());
        for url in lists.builtin.iter().chain(&unbreak) {
            texts.push(fetch(url).await.with_context(|| url.clone())?);
        }
        let mut failed = Vec::new();
        let builtin = texts.len();
        for url in &lists.custom {
            match fetch(url).await {
                Ok(text) => texts.push(text),
                Err(e) => failed.push((url.clone(), format!("{e:#}"))),
            }
        }
        if let Err(e) = self.install(texts.clone()).await {
            // One of the user's lists may be too large or malformed: go on without them.
            if texts.len() == builtin {
                return Err(e);
            }
            texts.truncate(builtin);
            self.install(texts).await?;
            failed = lists.custom.iter().map(|url| (url.clone(), format!("{e:#}"))).collect();
        }
        self.failed.replace(failed);
        std::fs::write(&self.chosen, lists.names())?;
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
        for old in self.installed().iter().filter(|id| !names.contains(id)) {
            let _ = self.store.remove_future(old).await;
        }
        std::fs::write(self.hiding_path(), serde_json::to_vec(&hiding)?)?;
        std::fs::write(&self.stamp, names.join("\n"))?;
        self.filters.replace(filters);
        self.hiding.replace(hiding);
        crate::footprint::give_back().await; // Compiling leaves well over 100 MB.
        Ok(())
    }
}
