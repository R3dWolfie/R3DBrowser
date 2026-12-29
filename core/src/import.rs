//! Bookmarks and history of other browsers, whose files are the same on every system. Where the
//! files are, and how passwords and cards are unlocked, is the part of each version.
use crate::store::{Bookmark, Visit};
use rusqlite::{Connection, Result};
use serde_json::Value;

/// What is to come along.
#[derive(Clone, Copy, Debug)]
pub struct Wanted {
    pub bookmarks: bool,
    pub history: bool,
    pub passwords: bool,
    /// Payment cards and addresses.
    pub wallet: bool,
    pub cookies: bool,
}

fn is_web(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Chromium times are microseconds since 1601-01-01.
pub fn chromium_time(t: i64) -> i64 {
    t / 1_000_000 - 11_644_473_600
}

fn rows<T>(db: &Connection, sql: &str, f: impl FnMut(&rusqlite::Row) -> Result<T>) -> Result<Vec<T>> {
    db.prepare(sql)?.query_map([], f)?.collect()
}

/// From the file `Bookmarks` of a relative of Chromium.
pub fn chromium_bookmarks(file: &Value) -> Vec<Bookmark> {
    fn walk(node: &Value, out: &mut Vec<Bookmark>) {
        if let Some(url) = node["url"].as_str().filter(|u| is_web(u)) {
            out.push(Bookmark { url: url.into(), title: node["name"].as_str().unwrap_or(url).into() });
        }
        for child in node["children"].as_array().into_iter().flatten() {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    for root in file["roots"].as_object().into_iter().flat_map(|roots| roots.values()) {
        walk(root, &mut out);
    }
    out
}

/// From a copy of the file `History` of a relative of Chromium.
pub fn chromium_history(db: &Connection) -> Result<Vec<Visit>> {
    let all = rows(db, "SELECT url, title, visit_count, last_visit_time FROM urls WHERE hidden=0", |r| {
        Ok(Visit { url: r.get(0)?, title: r.get(1)?, visits: r.get(2)?, last: chromium_time(r.get(3)?) })
    })?;
    Ok(all.into_iter().filter(|v| is_web(&v.url)).collect())
}

/// From a copy of the file `places.sqlite` of Firefox.
pub fn firefox_bookmarks(db: &Connection) -> Result<Vec<Bookmark>> {
    let all = rows(
        db,
        "SELECT p.url, coalesce(b.title, p.title, p.url)
         FROM moz_bookmarks b JOIN moz_places p ON p.id=b.fk WHERE b.type=1",
        |r| Ok(Bookmark { url: r.get(0)?, title: r.get(1)? }),
    )?;
    Ok(all.into_iter().filter(|b| is_web(&b.url)).collect())
}

pub fn firefox_history(db: &Connection) -> Result<Vec<Visit>> {
    let all = rows(
        db,
        "SELECT url, coalesce(title, ''), visit_count, coalesce(last_visit_date, 0) / 1000000
         FROM moz_places WHERE hidden=0 AND visit_count>0",
        |r| Ok(Visit { url: r.get(0)?, title: r.get(1)?, visits: r.get(2)?, last: r.get(3)? }),
    )?;
    Ok(all.into_iter().filter(|v| is_web(&v.url)).collect())
}
