//! History, past searches and the sites used most: what the address bar, the new tab page and the
//! history window are filled from. No widgets here.
use crate::store::{Bookmark, Store, Visit};
use anyhow::Result;
use gtk::glib::prelude::*;
use gtk::{gio, glib};
use rusqlite::types::Value;
use rusqlite::{Connection, InterruptHandle, OpenFlags, params, params_from_iter};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// What a page is worth to its user, from how often and how recently it was visited: a visit
/// counts in full for four days, then less and less. `?1` is the current time.
const FRECENCY: &str = "visits * CASE
    WHEN ?1 - last < 345600 THEN 100
    WHEN ?1 - last < 1209600 THEN 70
    WHEN ?1 - last < 2678400 THEN 50
    WHEN ?1 - last < 7776000 THEN 30
    ELSE 10 END";
/// What one visit just now adds to `FRECENCY`.
const FRESH_VISIT: f64 = 100.0;
/// A bookmark is worth this many points on top of its visits.
const BOOKMARK: f64 = 150.0;
/// Sites kept in memory for completion and the new tab page.
const SITES: usize = 3000;

/// Adds what this module stores to a database of any earlier version. Only ever adds.
pub fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS searches(query TEXT PRIMARY KEY, last INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS pins(url TEXT PRIMARY KEY, title TEXT NOT NULL, position INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS hidden_sites(site TEXT PRIMARY KEY);
         CREATE INDEX IF NOT EXISTS history_last ON history(last);",
    )?;
    Ok(())
}

pub fn now() -> i64 {
    glib::real_time() / 1_000_000
}

// ---- Addresses ----

/// The host (with any port) of an http or https address, and what follows it.
fn parts(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    Some((host.rsplit_once('@').map_or(host, |(_, host)| host), &rest[end..]))
}

/// The site a web address belongs to: its host without "www.". Empty for anything else.
pub fn site(url: &str) -> &str {
    parts(url).map_or("", |(host, _)| host.strip_prefix("www.").unwrap_or(host))
}

/// An address as people say it: no scheme, no "www." and no trailing slash.
pub fn tidy(url: &str) -> String {
    match parts(url) {
        Some((_, rest)) => format!("{}{}", site(url), rest.strip_suffix('/').unwrap_or(rest)),
        None => url.into(),
    }
}

/// The same for two addresses of one page: with or without "www.", "https" or the last slash.
pub fn key(url: &str) -> String {
    let mut key = tidy(url);
    key.truncate(key.trim_end_matches('#').trim_end_matches('/').len());
    key
}

/// The address with its scheme hidden, and where the host is in it, for showing in the bar.
pub fn shown(url: &str) -> (String, std::ops::Range<usize>) {
    match parts(url) {
        Some((host, rest)) => {
            let at = url.find(host).unwrap_or(0);
            let text = &url[at..];
            (text.strip_suffix('/').filter(|_| rest == "/").unwrap_or(text).into(), 0..host.len())
        }
        None => (url.into(), 0..0),
    }
}

/// The words typed, each of which a suggestion must contain.
pub fn tokens(text: &str) -> Vec<String> {
    text.split_whitespace().take(6).map(str::to_lowercase).collect()
}

fn like(text: &str) -> String {
    format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

// ---- Suggestions ----

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub score: f64,
    pub bookmarked: bool,
    /// Showing in a tab right now.
    pub open: bool,
}

impl Page {
    pub fn matches(&self, tokens: &[String]) -> bool {
        let (url, title) = (self.url.to_lowercase(), self.title.to_lowercase());
        tokens.iter().all(|t| url.contains(t) || title.contains(t))
    }
}

/// Bookmarks and history containing every token, the most used first. More than will be shown,
/// since `rank` reorders and merges them.
pub fn search(db: &Connection, tokens: &[String], now: i64) -> Result<Vec<Page>> {
    let wanted: String = (2..tokens.len() + 2)
        .map(|n| format!(" AND (url LIKE ?{n} ESCAPE '\\' OR title LIKE ?{n} ESCAPE '\\')"))
        .collect();
    let values = || params_from_iter(std::iter::once(Value::from(now)).chain(tokens.iter().map(|t| like(t).into())));
    let page = |score_bonus: f64, bookmarked| {
        move |r: &rusqlite::Row| {
            Ok(Page { url: r.get(0)?, title: r.get(1)?, score: r.get::<_, f64>(2)? + score_bonus, bookmarked, open: false })
        }
    };
    let mut marks = db.prepare_cached(&format!(
        "SELECT url, title, coalesce((SELECT {FRECENCY} FROM history h WHERE h.url = b.url), 0) AS score
         FROM bookmarks b WHERE 1{wanted} ORDER BY score DESC LIMIT 20"
    ))?;
    let mut pages = marks.query_map(values(), page(BOOKMARK, true))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut history = db.prepare_cached(&format!(
        "SELECT url, title, {FRECENCY} AS score FROM history WHERE 1{wanted} ORDER BY score DESC LIMIT 40"
    ))?;
    let visited = history.query_map(values(), page(0.0, false))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut marked = db.prepare_cached("SELECT 1 FROM bookmarks WHERE url = ?1")?;
    for mut page in visited {
        if pages.iter().any(|p| p.url == page.url) {
            continue;
        }
        if marked.exists([&page.url])? {
            page.bookmarked = true;
            page.score += BOOKMARK;
        }
        pages.push(page);
    }
    Ok(pages)
}

/// Whether `word` begins a word of `text`.
fn starts_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| !text[..at].chars().next_back().is_some_and(char::is_alphanumeric))
}

/// How well a page fits what was typed, as a factor on its score.
fn fit(tokens: &[String], page: &Page) -> f64 {
    let (address, title) = (tidy(&page.url).to_lowercase(), page.title.to_lowercase());
    match tokens {
        [only] if address.starts_with(only.as_str()) => {
            if address.contains('/') { 2.0 } else { 4.0 }
        }
        _ if tokens.iter().all(|t| starts_word(&address, t) || starts_word(&title, t)) => 1.5,
        _ => 1.0,
    }
}

/// Orders pages for what was typed, best first, keeping one of each page.
pub fn rank(tokens: &[String], pages: Vec<Page>, limit: usize) -> Vec<Page> {
    let mut scored: Vec<(f64, Page)> = pages.into_iter().map(|p| ((p.score + 1.0) * fit(tokens, &p), p)).collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: Vec<Page> = vec![];
    for (_, page) in scored {
        let same = key(&page.url);
        match out.iter_mut().find(|p| key(&p.url) == same) {
            Some(kept) => {
                kept.bookmarked |= page.bookmarked;
                kept.open |= page.open;
                if kept.title.is_empty() {
                    kept.title = page.title;
                }
            }
            None => out.push(page),
        }
    }
    out.truncate(limit);
    out
}

// ---- Sites ----

/// A site and how much it is used, over all its pages.
#[derive(Clone, Debug)]
pub struct Site {
    /// The host without "www.".
    pub site: String,
    /// The page that stands for the site: its front page if that was visited, else its most used.
    pub url: String,
    pub title: String,
    pub score: f64,
    pub visits: i64,
}

impl Site {
    /// The front page of the site, with the scheme and host it is really visited under.
    fn front(&self) -> String {
        let (host, _) = parts(&self.url).unwrap_or_default();
        format!("{}{host}/", &self.url[..self.url.find(host).unwrap_or(0)])
    }
}

/// What the address bar adds to a half-typed host.
#[derive(Debug, PartialEq)]
pub struct Completion {
    /// The whole text of the bar; everything after what was typed is the completion.
    pub text: String,
    pub url: String,
    pub title: String,
}

/// Completes the start of a host to the most used site that begins with it. Only sites visited
/// more than once: one stray visit should not hijack a letter.
pub fn complete(sites: &[Site], typed: &str) -> Option<Completion> {
    let lower = typed.to_ascii_lowercase();
    let host = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")).unwrap_or(&lower);
    if host.is_empty() || !typed.is_ascii() || host.contains(['/', '?', '#', '@', ' ']) {
        return None;
    }
    // "www." is not part of a site's name unless the user types it.
    let (host, www) = host.strip_prefix("www.").map_or((host, ""), |rest| (rest, "www."));
    let site = sites.iter().find(|s| s.visits > 1 && s.site.starts_with(host) && (www.is_empty() || !host.is_empty()))?;
    let front = site.front();
    Some(Completion {
        text: format!("{typed}{}/", &site.site[host.len()..]),
        title: if key(&site.url) == key(&front) { site.title.clone() } else { String::new() },
        url: front,
    })
}

/// Every site in history, most used first.
fn load_sites(db: &Connection, now: i64) -> Result<Vec<Site>> {
    struct Best {
        site: Site,
        /// Front page first, then https, then the most used.
        rank: (bool, bool, f64),
    }
    let mut sites: HashMap<String, Best> = HashMap::new();
    let mut q = db.prepare(&format!("SELECT url, title, visits, {FRECENCY} FROM history"))?;
    let mut rows = q.query([now])?;
    while let Some(row) = rows.next()? {
        let (url, title) = (row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?);
        let (visits, score): (i64, f64) = (row.get(2)?, row.get(3)?);
        let Some((_, rest)) = parts(url) else { continue };
        let rank = (rest.is_empty() || rest == "/", url.starts_with("https"), score);
        match sites.get_mut(site(url)) {
            Some(best) => {
                best.site.score += score;
                best.site.visits += visits;
                if rank > best.rank {
                    best.rank = rank;
                    best.site.url = url.into();
                    best.site.title = title.into();
                }
            }
            None => {
                let site = Site { site: site(url).into(), url: url.into(), title: title.into(), score, visits };
                sites.insert(site.site.clone(), Best { site, rank });
            }
        }
    }
    let mut sites: Vec<Site> = sites.into_values().map(|b| b.site).collect();
    sites.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.site.cmp(&b.site)));
    sites.truncate(SITES);
    Ok(sites)
}

/// A shortcut on the new tab page, also offered when the address bar opens.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub url: String,
    pub title: String,
    pub pinned: bool,
}

/// The user's pins, then the most used sites they have not removed.
pub fn tiles(pins: Vec<Bookmark>, sites: &[Site], hidden: &HashSet<String>, count: usize) -> Vec<Tile> {
    let mut tiles: Vec<Tile> = pins.into_iter().map(|p| Tile { url: p.url, title: p.title, pinned: true }).collect();
    let pinned: HashSet<String> = tiles.iter().map(|t| site(&t.url).to_string()).collect();
    let rest = sites.iter().filter(|s| !hidden.contains(&s.site) && !pinned.contains(&s.site));
    tiles.extend(rest.map(|s| Tile { url: s.url.clone(), title: s.title.clone(), pinned: false }));
    tiles.truncate(count);
    tiles
}

// ---- Reading without holding up the window ----

/// Reads history away from the main thread, and remembers the most used sites.
pub struct Places {
    path: PathBuf,
    reader: Arc<Mutex<Connection>>,
    stop: InterruptHandle,
    /// Counts searches, so that one overtaken by a newer one can be dropped.
    latest: Arc<AtomicU64>,
    sites: RefCell<Vec<Site>>,
    /// The sites are about to be read again.
    reloading: Cell<bool>,
    /// Called when the sites change, for as long as the object each belongs to lives.
    watchers: RefCell<Vec<(glib::WeakRef<glib::Object>, Rc<dyn Fn()>)>>,
}

impl Places {
    /// `path` is the database `Store` has already opened.
    pub fn new(path: &Path) -> Result<Rc<Self>> {
        let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        reader.busy_timeout(std::time::Duration::from_secs(5))?;
        let this = Rc::new(Self {
            path: path.into(),
            stop: reader.get_interrupt_handle(),
            reader: Arc::new(Mutex::new(reader)),
            latest: Arc::default(),
            sites: RefCell::default(),
            reloading: Cell::default(),
            watchers: RefCell::default(),
        });
        this.reload();
        Ok(this)
    }

    /// Runs a query on another thread. A newer call cancels this one, which then gives `None`:
    /// only the answer for the latest keystroke is wanted.
    pub async fn read_latest<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Option<T> {
        let mine = self.latest.fetch_add(1, Ordering::SeqCst) + 1;
        self.stop.interrupt();
        let (reader, latest) = (self.reader.clone(), self.latest.clone());
        let answer = gio::spawn_blocking(move || {
            let reader = reader.lock().unwrap_or_else(|e| e.into_inner());
            if latest.load(Ordering::SeqCst) != mine {
                return None;
            }
            query(&reader).ok()
        });
        answer.await.ok().flatten().filter(|_| self.latest.load(Ordering::SeqCst) == mine)
    }

    /// Reads the sites again, after history changed in bulk. Asking many times in a row, as when
    /// deleting entry after entry, reads once.
    pub fn reload(self: &Rc<Self>) {
        if self.reloading.replace(true) {
            return;
        }
        let (this, path) = (Rc::downgrade(self), self.path.clone());
        glib::spawn_future_local(async move {
            glib::timeout_future(std::time::Duration::from_millis(50)).await;
            if let Some(this) = this.upgrade() {
                this.reloading.set(false);
            }
            let sites = gio::spawn_blocking(move || {
                // Its own connection: this must not be cancelled by typing, nor hold typing up.
                let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                load_sites(&db, now())
            });
            if let (Ok(Ok(sites)), Some(this)) = (sites.await, this.upgrade()) {
                this.sites.replace(sites);
                this.changed();
            }
        });
    }

    fn changed(&self) {
        let watchers: Vec<_> = self.watchers.borrow().iter().map(|w| w.1.clone()).collect();
        watchers.iter().for_each(|w| w());
    }

    /// Calls `watcher` whenever the sites change, until `owner` is gone.
    pub fn watch(&self, owner: &impl IsA<glib::Object>, watcher: impl Fn() + 'static) {
        let mut watchers = self.watchers.borrow_mut();
        watchers.retain(|w| w.0.upgrade().is_some());
        watchers.push((owner.upcast_ref().downgrade(), Rc::new(watcher)));
    }

    /// Counts a visit at once, without reading history again.
    pub fn visited(&self, url: &str, title: &str) {
        let Some((_, rest)) = parts(url) else { return };
        let mut sites = self.sites.borrow_mut();
        let mut at = match sites.iter().position(|s| s.site == site(url)) {
            Some(at) => at,
            None => {
                sites.push(Site { site: site(url).into(), url: url.into(), title: title.into(), score: 0.0, visits: 0 });
                sites.len() - 1
            }
        };
        let site = &mut sites[at];
        site.score += FRESH_VISIT;
        site.visits += 1;
        if site.url == url || (rest == "/" && key(&site.url) != key(url)) {
            site.url = url.into();
            site.title = title.into();
        }
        while at > 0 && sites[at - 1].score < sites[at].score {
            sites.swap(at - 1, at);
            at -= 1;
        }
    }

    /// Gives a visit recorded without a title the one that arrived late.
    pub fn titled(&self, store: &Store, url: &str, title: &str) {
        let _ = store.db.execute("UPDATE history SET title = ?2 WHERE url = ?1 AND title = ''", [url, title]);
        if let Some(site) = self.sites.borrow_mut().iter_mut().find(|s| s.url == url && s.title.is_empty()) {
            site.title = title.into();
        }
    }

    pub fn complete(&self, typed: &str) -> Option<Completion> {
        complete(&self.sites.borrow(), typed)
    }

    pub fn tiles(&self, store: &Store, count: usize) -> Vec<Tile> {
        tiles(store.pins().unwrap_or_default(), &self.sites.borrow(), &store.hidden_sites().unwrap_or_default(), count)
    }
}

// ---- Writing, and the small reads that are quick enough for the main thread ----

/// A page of the history window, newest first. An empty `filter` lists everything.
pub fn list(db: &Connection, filter: &str, offset: usize, limit: usize) -> Result<Vec<Visit>> {
    let tokens = tokens(filter);
    let wanted: String = (3..tokens.len() + 3)
        .map(|n| format!(" AND (url LIKE ?{n} ESCAPE '\\' OR title LIKE ?{n} ESCAPE '\\')"))
        .collect();
    let mut q = db.prepare_cached(&format!(
        "SELECT url, title, visits, last FROM history WHERE 1{wanted} ORDER BY last DESC LIMIT ?1 OFFSET ?2"
    ))?;
    let values = [limit, offset].into_iter().map(|n| Value::from(n as i64)).chain(tokens.iter().map(|t| like(t).into()));
    let rows = q.query_map(params_from_iter(values), |r| {
        Ok(Visit { url: r.get(0)?, title: r.get(1)?, visits: r.get(2)?, last: r.get(3)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Store {
    pub fn is_bookmarked(&self, url: &str) -> bool {
        let q = self.db.prepare_cached("SELECT 1 FROM bookmarks WHERE url = ?1");
        q.and_then(|mut q| q.exists([url])).unwrap_or(false)
    }

    /// The bookmarks added last.
    pub fn recent_bookmarks(&self, limit: usize) -> Result<Vec<Bookmark>> {
        let mut q = self.db.prepare_cached("SELECT url, title FROM bookmarks ORDER BY rowid DESC LIMIT ?1")?;
        let rows = q.query_map([limit as i64], |r| Ok(Bookmark { url: r.get(0)?, title: r.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Remembers something searched for from the address bar.
    pub fn add_search(&self, query: &str) -> Result<()> {
        let query = query.trim();
        if query.is_empty() || query.len() > 200 {
            return Ok(());
        }
        self.db.execute(
            // Replacing gives the row a new rowid, which orders searches made in the same second.
            "INSERT OR REPLACE INTO searches VALUES(?1, unixepoch())",
            [query],
        )?;
        self.db.execute(
            "DELETE FROM searches WHERE query NOT IN (SELECT query FROM searches ORDER BY last DESC, rowid DESC LIMIT 300)",
            [],
        )?;
        Ok(())
    }

    /// Past searches containing `text`, the latest first.
    pub fn searches(&self, text: &str, limit: usize) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached(
            "SELECT query FROM searches WHERE query LIKE ?1 ESCAPE '\\' ORDER BY last DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = q.query_map(params![like(text), limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_search(&self, query: &str) -> Result<()> {
        self.db.execute("DELETE FROM searches WHERE query = ?1", [query])?;
        Ok(())
    }

    pub fn delete_visit(&self, url: &str) -> Result<()> {
        self.db.execute("DELETE FROM history WHERE url = ?1", [url])?;
        Ok(())
    }

    /// Forgets every page of a site, with or without "www.".
    pub fn delete_site(&self, site: &str) -> Result<()> {
        if site.is_empty() {
            return Ok(());
        }
        for start in ["https://", "http://", "https://www.", "http://www."] {
            // '0' is the character after '/': this is every address under the host, by the index.
            self.db.execute(
                "DELETE FROM history WHERE url = ?1 OR (url >= ?1 || '/' AND url < ?1 || '0')",
                [format!("{start}{site}")],
            )?;
        }
        Ok(())
    }

    /// Forgets the pages and searches from `since` (Unix seconds) on.
    pub fn clear_history(&self, since: i64) -> Result<()> {
        self.db.execute("DELETE FROM history WHERE last >= ?1", [since])?;
        self.db.execute("DELETE FROM searches WHERE last >= ?1", [since])?;
        Ok(())
    }

    /// The shortcuts the user put on the new tab page, in their order.
    pub fn pins(&self) -> Result<Vec<Bookmark>> {
        let mut q = self.db.prepare_cached("SELECT url, title FROM pins ORDER BY position, rowid")?;
        let rows = q.query_map([], |r| Ok(Bookmark { url: r.get(0)?, title: r.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Pins a shortcut, or changes one: `old` is the address it had, if it was pinned before.
    pub fn pin(&self, old: Option<&str>, url: &str, title: &str) -> Result<()> {
        let position: Option<i64> = match old {
            Some(old) => self.db.query_row("SELECT position FROM pins WHERE url = ?1", [old], |r| r.get(0)).ok(),
            None => None,
        };
        let position = match position {
            Some(position) => position,
            None => self.db.query_row("SELECT coalesce(max(position), 0) + 1 FROM pins", [], |r| r.get(0))?,
        };
        self.db.execute("DELETE FROM pins WHERE url = ?1", [old.unwrap_or(url)])?;
        self.db.execute(
            "INSERT INTO pins VALUES(?1, ?2, ?3) ON CONFLICT(url) DO UPDATE SET title = ?2",
            params![url, title, position],
        )?;
        self.db.execute("DELETE FROM hidden_sites WHERE site = ?1", [site(url)])?;
        Ok(())
    }

    pub fn unpin(&self, url: &str) -> Result<()> {
        self.db.execute("DELETE FROM pins WHERE url = ?1", [url])?;
        Ok(())
    }

    /// Takes a shortcut off the new tab page for good, pinned or not.
    pub fn hide_tile(&self, url: &str) -> Result<()> {
        self.unpin(url)?;
        if !site(url).is_empty() {
            self.db.execute("INSERT OR IGNORE INTO hidden_sites VALUES(?1)", [site(url)])?;
        }
        Ok(())
    }

    pub fn hidden_sites(&self) -> Result<HashSet<String>> {
        let mut q = self.db.prepare_cached("SELECT site FROM hidden_sites")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86400;
    const NOW: i64 = 2_000_000_000;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        (dir, store)
    }

    fn visit(url: &str, title: &str, visits: i64, days_ago: i64) -> Visit {
        Visit { url: url.into(), title: title.into(), visits, last: NOW - days_ago * DAY }
    }

    fn page(url: &str, title: &str, score: f64) -> Page {
        Page { url: url.into(), title: title.into(), score, bookmarked: false, open: false }
    }

    fn urls(pages: &[Page]) -> Vec<&str> {
        pages.iter().map(|p| p.url.as_str()).collect()
    }

    #[test]
    fn addresses_are_tidied_and_compared() {
        assert_eq!(tidy("https://www.example.com/"), "example.com");
        assert_eq!(tidy("http://example.com:8080/a/b/?q=1"), "example.com:8080/a/b/?q=1");
        assert_eq!(tidy("https://user@example.com/a/"), "example.com/a");
        assert_eq!(tidy("file:///home/me/a.html"), "file:///home/me/a.html");
        assert_eq!(site("https://www.example.com/a"), "example.com");
        assert_eq!(site("about:blank"), "");
        assert_eq!(key("https://www.example.com/a/"), key("http://example.com/a"));
        assert_eq!(key("https://example.com/#"), key("https://example.com"));
        assert_ne!(key("https://example.com/a"), key("https://example.com/b"));
        assert_ne!(key("https://example.com/#/inbox"), key("https://example.com/"));
        assert_eq!(shown("https://www.example.com/"), ("www.example.com".into(), 0..15));
        assert_eq!(shown("https://example.com/a?b"), ("example.com/a?b".into(), 0..11));
        assert_eq!(shown("about:blank"), ("about:blank".into(), 0..0));
    }

    #[test]
    fn an_old_database_gains_the_new_tables_and_keeps_its_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("browser.db");
        // Exactly what version 0.1 created.
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE history(url TEXT PRIMARY KEY, title TEXT NOT NULL, visits INTEGER NOT NULL, last INTEGER NOT NULL);
             CREATE TABLE bookmarks(url TEXT PRIMARY KEY, title TEXT NOT NULL);
             CREATE TABLE unblocked(host TEXT PRIMARY KEY);
             INSERT INTO history VALUES('https://a.test/', 'A', 7, 1700000000);
             INSERT INTO bookmarks VALUES('https://b.test/', 'B');
             INSERT INTO unblocked VALUES('c.test');",
        )
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let store = Store::open(&path).unwrap();
            let row: (String, i64, i64) =
                store.db.query_row("SELECT title, visits, last FROM history", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
            assert_eq!(row, ("A".into(), 7, 1700000000));
            assert!(store.is_bookmarked("https://b.test/"));
            assert!(store.is_unblocked("c.test"));
            store.add_search("rust").unwrap();
            store.pin(None, "https://a.test/", "A").unwrap();
            assert_eq!(store.searches("", 5).unwrap(), ["rust"]);
            let plan: String = store
                .db
                .query_row("EXPLAIN QUERY PLAN SELECT url FROM history ORDER BY last DESC LIMIT 5", [], |r| r.get(3))
                .unwrap();
            assert!(plan.contains("history_last"), "{plan}");
        }
    }

    #[test]
    fn suggestions_rank_by_visits_and_recency_and_merge_repeats() {
        let (_dir, mut store) = store();
        store
            .import_history(&[
                visit("https://old.test/rust", "Rust", 40, 400),     // 400 points
                visit("https://new.test/rust", "Rust", 5, 1),        // 500
                visit("https://rare.test/rust", "Rust", 1, 1),       // 100
                visit("https://www.new.test/rust/", "Rust", 1, 200), // The same page as new.test/rust.
                visit("https://rust-lang.org/", "Rust Language", 2, 20), // 100, but its address starts with what is typed.
                visit("https://marked.test/", "Rust book", 1, 300),  // 10, and bookmarked.
                visit("https://other.test/", "Python", 99, 0),
            ])
            .unwrap();
        store.import_bookmarks(&[Bookmark { url: "https://marked.test/".into(), title: "Rust book".into() }]).unwrap();
        store.import_bookmarks(&[Bookmark { url: "https://unvisited.test/rust".into(), title: "".into() }]).unwrap();

        let found = search(&store.db, &tokens("rust"), NOW).unwrap();
        let ranked = rank(&tokens("rust"), found, 10);
        assert_eq!(urls(&ranked), [
            "https://new.test/rust",
            "https://old.test/rust",
            "https://rust-lang.org/",
            "https://marked.test/",
            "https://unvisited.test/rust",
            "https://rare.test/rust",
        ]);
        assert!(ranked[3].bookmarked && !ranked[0].bookmarked);

        let found = search(&store.db, &tokens("RUST lang"), NOW).unwrap();
        assert_eq!(urls(&found), ["https://rust-lang.org/"], "every word must match, in any case");
        assert!(search(&store.db, &tokens("100%"), NOW).unwrap().is_empty(), "LIKE wildcards must be escaped");
    }

    #[test]
    fn rank_prefers_the_site_typed_and_keeps_tab_and_bookmark_marks() {
        let mut open = page("http://www.you.test/", "", 0.0);
        open.open = true;
        let pages = vec![
            page("https://video.test/watch?v=you", "You", 600.0),
            page("https://you.test/", "You Site", 300.0),
            page("https://you.test/deep/page", "Deep", 500.0),
            open,
        ];
        let ranked = rank(&tokens("you"), pages, 10);
        assert_eq!(urls(&ranked), ["https://you.test/", "https://you.test/deep/page", "https://video.test/watch?v=you"]);
        assert!(ranked[0].open, "the open tab is the same page as the first result");
        assert_eq!(rank(&tokens("you"), ranked.clone(), 2).len(), 2);
    }

    #[test]
    fn hosts_complete_to_the_most_used_site() {
        let (_dir, mut store) = store();
        store
            .import_history(&[
                visit("https://www.youtube.com/", "YouTube", 30, 1),
                visit("https://www.youtube.com/watch?v=1", "A video", 50, 1),
                visit("https://yourcompany.test/", "Work", 20, 1),
                visit("https://yonder.test/", "Once", 1, 0),
                visit("http://router.lan/status", "Router", 4, 2),
                visit("file:///tmp/a.html", "File", 99, 0),
            ])
            .unwrap();
        let sites = load_sites(&store.db, NOW).unwrap();
        assert_eq!(sites.iter().map(|s| s.site.as_str()).collect::<Vec<_>>(), ["youtube.com", "yourcompany.test", "router.lan", "yonder.test"]);
        assert_eq!((sites[0].url.as_str(), sites[0].visits), ("https://www.youtube.com/", 80), "a site is shown by its front page");

        let done = |typed: &str| complete(&sites, typed).map(|c| (c.text, c.url));
        assert_eq!(done("you"), Some(("youtube.com/".into(), "https://www.youtube.com/".into())));
        assert_eq!(done("You"), Some(("Youtube.com/".into(), "https://www.youtube.com/".into())));
        assert_eq!(done("your"), Some(("yourcompany.test/".into(), "https://yourcompany.test/".into())));
        assert_eq!(done("www.you"), Some(("www.youtube.com/".into(), "https://www.youtube.com/".into())));
        assert_eq!(done("https://you"), Some(("https://youtube.com/".into(), "https://www.youtube.com/".into())));
        assert_eq!(done("rou"), Some(("router.lan/".into(), "http://router.lan/".into())), "the scheme the site is visited with");
        assert_eq!(complete(&sites, "you").unwrap().title, "YouTube");
        assert_eq!(complete(&sites, "rou").unwrap().title, "", "the title of another page is not the site's");
        for nothing in ["yon", "w", "www.", "tube", "youtube.com/", "you tube", "", "é"] {
            assert_eq!(done(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn a_visit_counts_at_once() {
        let (dir, mut store) = store();
        store.import_history(&[visit("https://d.test/", "", 1, 900)]).unwrap();
        store.import_history(&[visit("https://a.test/", "A", 3, 0), visit("https://b.test/", "B", 2, 0)]).unwrap();
        let places = Places { sites: RefCell::new(load_sites(&store.db, NOW).unwrap()), ..unloaded(dir.path()) };
        places.visited("https://www.c.test/page", "C page");
        places.visited("https://b.test/x", "B x");
        places.visited("https://b.test/y", "B y");
        places.visited("about:blank", "");
        places.visited("https://d.test/", "");
        places.titled(&store, "https://d.test/", "D");
        places.titled(&store, "https://a.test/", "Not A");
        assert_eq!(places.sites.borrow().iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["B", "A", "D", "C page"]);
        let mut titles: Vec<String> = list(&store.db, ".test", 0, 9).unwrap().into_iter().map(|v| v.title).collect();
        titles.sort();
        assert_eq!(titles, ["A", "B", "D"], "only a missing title is filled in");
        let sites = places.sites.borrow();
        let seen: Vec<_> = sites.iter().map(|s| (s.site.as_str(), s.url.as_str(), s.visits)).collect();
        assert_eq!(seen, [
            ("b.test", "https://b.test/", 4),
            ("a.test", "https://a.test/", 3),
            ("d.test", "https://d.test/", 2),
            ("c.test", "https://www.c.test/page", 1),
        ]);
    }

    fn unloaded(dir: &Path) -> Places {
        let reader = Connection::open(dir.join("t.db")).unwrap();
        Places {
            path: dir.join("t.db"),
            stop: reader.get_interrupt_handle(),
            reader: Arc::new(Mutex::new(reader)),
            latest: Arc::default(),
            sites: RefCell::default(),
            reloading: Cell::default(),
            watchers: RefCell::default(),
        }
    }

    #[test]
    fn tiles_are_pins_then_top_sites_without_the_removed_ones() {
        let (_dir, mut store) = store();
        store
            .import_history(&[
                visit("https://a.test/", "A", 9, 0),
                visit("https://b.test/", "B", 8, 0),
                visit("https://c.test/", "C", 7, 0),
                visit("https://d.test/", "D", 6, 0),
            ])
            .unwrap();
        let sites = load_sites(&store.db, NOW).unwrap();
        store.pin(None, "https://mine.test/", "Mine").unwrap();
        store.pin(None, "https://www.c.test/start", "C start").unwrap();
        store.hide_tile("https://a.test/").unwrap();
        let shown = |store: &Store| -> Vec<String> {
            let tiles = tiles(store.pins().unwrap(), &sites, &store.hidden_sites().unwrap(), 4);
            tiles.iter().map(|t| format!("{}{}", if t.pinned { "*" } else { "" }, t.title)).collect()
        };
        assert_eq!(shown(&store), ["*Mine", "*C start", "B", "D"]);
        // Editing keeps the place; removing a pin keeps its site away; pinning brings a site back.
        store.pin(Some("https://mine.test/"), "https://mine.test/new", "Mine 2").unwrap();
        store.hide_tile("https://www.c.test/start").unwrap();
        store.pin(None, "https://a.test/", "A").unwrap();
        assert_eq!(shown(&store), ["*Mine 2", "*A", "B", "D"]);
        assert_eq!(store.pins().unwrap().len(), 2);
    }

    #[test]
    fn searches_and_deleting() {
        let (_dir, mut store) = store();
        for query in ["rust book", "weather", " rust book ", ""] {
            store.add_search(query).unwrap();
        }
        assert_eq!(store.searches("", 5).unwrap(), ["rust book", "weather"]);
        assert_eq!(store.searches("WEA", 5).unwrap(), ["weather"]);
        store.delete_search("weather").unwrap();
        assert_eq!(store.searches("", 5).unwrap(), ["rust book"]);

        let seen = |url: &str, title: &str, days_ago: i64| Visit { url: url.into(), title: title.into(), visits: 1, last: now() - days_ago * DAY - 60 };
        store
            .import_history(&[
                seen("https://a.test/", "A", 0),
                seen("http://www.a.test/x?y", "A x", 0),
                seen("https://a.test:8080/", "Another port", 1),
                seen("https://a.test.evil.test/", "Not A", 0),
                seen("https://ba.test/", "Not A either", 3),
                seen("https://old.test/", "Old", 30),
            ])
            .unwrap();
        let left = |store: &Store| -> Vec<String> {
            list(&store.db, "", 0, 50).unwrap().into_iter().map(|v| tidy(&v.url)).collect()
        };
        store.delete_site("a.test").unwrap();
        assert_eq!(left(&store), ["a.test.evil.test", "a.test:8080", "ba.test", "old.test"]);
        store.delete_visit("https://a.test:8080/").unwrap();
        assert_eq!(list(&store.db, "evil not", 0, 50).unwrap().len(), 1);
        assert_eq!(list(&store.db, "", 1, 1).unwrap()[0].title, "Not A either");
        store.clear_history(now() - 3600).unwrap();
        assert_eq!(left(&store), ["ba.test", "old.test"]);
        assert!(store.searches("", 5).unwrap().is_empty());
        store.clear_history(0).unwrap();
        assert!(left(&store).is_empty());
    }

    /// Typing must stay instant with a long history: a search is cancelled by the next keystroke
    /// and, even when it runs to the end, takes a fraction of a frame's worth of patience.
    #[test]
    fn a_hundred_thousand_pages_are_searched_quickly() {
        let (dir, mut store) = store();
        let words = ["rust", "news", "video", "docs", "mail", "shop", "wiki", "code", "maps", "music"];
        let history: Vec<Visit> = (0..100_000)
            .map(|i| {
                let (a, b) = (words[i % 10], words[(i / 10) % 10]);
                let url = format!("https://www.{a}{}.example.com/{b}/{i}?ref={}", i % 500, i * 7919 % 1000);
                visit(&url, &format!("{b} page {i} of {a} — Example Site"), (i % 13) as i64 + 1, (i % 400) as i64)
            })
            .collect();
        store.import_history(&history).unwrap();

        let reader = Connection::open_with_flags(dir.path().join("t.db"), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        // Unoptimised code is about ten times slower, and shared build machines slower still.
        let limit = if cfg!(debug_assertions) { 2000 } else { 200 };
        let time = |what: &str, run: &dyn Fn() -> usize| {
            let start = std::time::Instant::now();
            let rows = run();
            let took = start.elapsed();
            println!("{what}: {rows} rows in {took:?}");
            assert!(took.as_millis() < limit, "{what} took {took:?}");
        };
        for text in ["r", "rust", "rust docs 4", "example.com/wiki", "nothing matches this"] {
            time(&format!("search {text:?}"), &|| search(&reader, &tokens(text), NOW).unwrap().len());
        }
        time("first history page", &|| list(&reader, "", 0, 150).unwrap().len());
        time("history filter", &|| list(&reader, "maps 77", 0, 150).unwrap().len());
        time("sites", &|| load_sites(&reader, NOW).unwrap().len());
    }
}
