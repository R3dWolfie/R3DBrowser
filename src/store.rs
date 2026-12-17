//! Bookmarks, history and per-site ad-block exceptions, in one SQLite file.
use anyhow::Result;
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

pub struct Store {
    pub(crate) db: Connection,
}

pub struct Visit {
    pub url: String,
    pub title: String,
    pub visits: i64,
    /// Unix seconds.
    pub last: i64,
}

pub struct Bookmark {
    pub url: String,
    pub title: String,
}

pub fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join("r3dbrowser")
}

/// Creates a directory that only its owner can look into, or makes an existing one so. Everything
/// kept in it is then private whatever mode the files get, also those WebKit writes.
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS history(
                 url TEXT PRIMARY KEY, title TEXT NOT NULL, visits INTEGER NOT NULL, last INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS bookmarks(url TEXT PRIMARY KEY, title TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS unblocked(host TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS certificates(host TEXT PRIMARY KEY, pem TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS zoom(host TEXT PRIMARY KEY, level REAL NOT NULL);",
        )?;
        crate::history::migrate(&db)?;
        Ok(Self { db })
    }

    pub fn visit(&self, url: &str, title: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO history VALUES(?1, ?2, 1, unixepoch())
             ON CONFLICT(url) DO UPDATE SET title=?2, visits=visits+1, last=unixepoch()",
            [url, title],
        )?;
        Ok(())
    }

    /// Merges imported history. Importing the same profile twice changes nothing.
    pub fn import_history(&mut self, visits: &[Visit]) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut q = tx.prepare(
                "INSERT INTO history VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(url) DO UPDATE SET visits=max(visits, ?3), last=max(last, ?4)",
            )?;
            for v in visits {
                q.execute(params![v.url, v.title, v.visits, v.last])?;
            }
        }
        Ok(tx.commit()?)
    }

    pub fn import_bookmarks(&mut self, bookmarks: &[Bookmark]) -> Result<()> {
        let tx = self.db.transaction()?;
        for b in bookmarks {
            tx.execute("INSERT OR IGNORE INTO bookmarks VALUES(?1, ?2)", [&b.url, &b.title])?;
        }
        Ok(tx.commit()?)
    }

    /// Adds the bookmark, or removes it if it exists. Returns whether it is now bookmarked.
    pub fn toggle_bookmark(&self, url: &str, title: &str) -> Result<bool> {
        if self.db.execute("DELETE FROM bookmarks WHERE url=?1", [url])? > 0 {
            return Ok(false);
        }
        self.db.execute("INSERT INTO bookmarks VALUES(?1, ?2)", [url, title])?;
        Ok(true)
    }

    pub fn bookmarks(&self, filter: &str) -> Result<Vec<Bookmark>> {
        self.query(
            "SELECT url, title FROM bookmarks
             WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
             ORDER BY title COLLATE NOCASE LIMIT 200",
            filter,
        )
    }

    /// The pages visited last, newest first.
    pub fn recent(&self, limit: usize) -> Result<Vec<Bookmark>> {
        let mut q = self.db.prepare_cached("SELECT url, title FROM history ORDER BY last DESC, rowid DESC LIMIT ?1")?;
        let rows = q.query_map([limit as i64], |r| Ok(Bookmark { url: r.get(0)?, title: r.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn query(&self, sql: &str, text: &str) -> Result<Vec<Bookmark>> {
        let escaped = text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        let mut q = self.db.prepare_cached(sql)?;
        let rows = q.query_map([format!("%{escaped}%")], |r| {
            Ok(Bookmark { url: r.get(0)?, title: r.get(1)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The addresses visited since `since` (Unix seconds).
    pub fn visited_since(&self, since: i64) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached("SELECT url FROM history WHERE last >= ?1")?;
        let urls = q.query_map([since], |r| r.get(0))?;
        Ok(urls.collect::<rusqlite::Result<_>>()?)
    }

    /// The sites where ads are allowed.
    pub fn unblocked(&self) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached("SELECT host FROM unblocked ORDER BY host")?;
        let hosts = q.query_map([], |r| r.get(0))?;
        Ok(hosts.collect::<rusqlite::Result<_>>()?)
    }

    /// The certificates the user accepted although they could not be verified: host and PEM.
    pub fn certificates(&self) -> Result<Vec<(String, String)>> {
        let mut q = self.db.prepare_cached("SELECT host, pem FROM certificates")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Accepts `pem` for `host`, replacing an earlier one; `None` forgets the host.
    pub fn set_certificate(&self, host: &str, pem: Option<&str>) -> Result<()> {
        match pem {
            Some(pem) => self.db.execute("INSERT OR REPLACE INTO certificates VALUES(?1, ?2)", [host, pem])?,
            None => self.db.execute("DELETE FROM certificates WHERE host=?1", [host])?,
        };
        Ok(())
    }

    /// The zoom the user chose for a site, if it is not the default.
    pub fn zoom(&self, host: &str) -> Option<f64> {
        let mut q = self.db.prepare_cached("SELECT level FROM zoom WHERE host=?1").ok()?;
        q.query_row([host], |r| r.get(0)).ok()
    }

    /// Remembers a site's zoom; `None` puts it back on the default.
    pub fn set_zoom(&self, host: &str, level: Option<f64>) -> Result<()> {
        match level {
            Some(level) => self.db.execute("INSERT OR REPLACE INTO zoom VALUES(?1, ?2)", params![host, level])?,
            None => self.db.execute("DELETE FROM zoom WHERE host=?1", [host])?,
        };
        Ok(())
    }

    pub fn is_unblocked(&self, host: &str) -> bool {
        self.db
            .query_row("SELECT 1 FROM unblocked WHERE host=?1", [host], |_| Ok(()))
            .is_ok()
    }

    pub fn set_unblocked(&self, host: &str, unblocked: bool) -> Result<()> {
        let sql = if unblocked {
            "INSERT OR IGNORE INTO unblocked VALUES(?1)"
        } else {
            "DELETE FROM unblocked WHERE host=?1"
        };
        self.db.execute(sql, [host])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_directories_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let old = home.path().join("old");
        std::fs::create_dir(&old).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        for dir in [old, home.path().join("new/profile")] {
            private_dir(&dir).unwrap();
            assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700, "{}", dir.display());
        }
    }

    #[test]
    fn import_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(&dir.path().join("t.db")).unwrap();
        let visit = |url: &str, visits| Visit { url: url.into(), title: "Rust".into(), visits, last: 5 };
        let history = [visit("https://a.test/rust", 50), visit("https://b.test/rust", 3)];
        for _ in 0..2 {
            s.import_history(&history).unwrap();
            s.import_bookmarks(&[Bookmark { url: "https://b.test/rust".into(), title: "Rust".into() }]).unwrap();
        }
        let urls: Vec<_> = s.bookmarks("rust").unwrap().into_iter().map(|b| b.url).collect();
        assert_eq!(urls, ["https://b.test/rust"]);
        let visits: i64 = s.db.query_row("SELECT sum(visits) FROM history", [], |r| r.get(0)).unwrap();
        assert_eq!(visits, 53);
        assert!(s.bookmarks("100%").unwrap().is_empty(), "LIKE wildcards must be escaped");

        s.set_unblocked("b.test", true).unwrap();
        s.set_unblocked("a.test", true).unwrap();
        assert_eq!(s.unblocked().unwrap(), ["a.test", "b.test"]);
        assert_eq!(s.visited_since(5).unwrap().len(), 2);
        s.set_zoom("a.test", Some(1.5)).unwrap();
        s.set_zoom("a.test", Some(1.25)).unwrap();
        assert_eq!((s.zoom("a.test"), s.zoom("b.test")), (Some(1.25), None));
        s.set_zoom("a.test", None).unwrap();
        assert_eq!(s.zoom("a.test"), None);
        s.set_certificate("router.test", Some("old")).unwrap();
        s.set_certificate("router.test", Some("new")).unwrap();
        assert_eq!(s.certificates().unwrap(), [("router.test".to_string(), "new".to_string())]);
        s.set_certificate("router.test", None).unwrap();
        assert!(s.certificates().unwrap().is_empty());
        s.clear_history(6).unwrap();
        assert_eq!(s.visited_since(0).unwrap().len(), 2);
        s.clear_history(5).unwrap();
        assert_eq!(s.visited_since(0).unwrap().len(), 0);
        assert_eq!(s.bookmarks("").unwrap().len(), 1, "clearing history keeps bookmarks");
    }
}
