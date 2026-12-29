//! Clearing what browsing leaves behind: history, cookies and site data, cached files.
use crate::browser::Browser;
use anyhow::Result;
use r3dbrowser_core::address::{cookie_of, host_of};
use r3dbrowser_core::history;
use std::collections::BTreeSet;
use std::rc::Rc;

#[derive(Clone, Copy)]
pub struct Clear {
    pub history: bool,
    pub cookies: bool,
    pub cache: bool,
    /// How far back, in seconds; `None` for everything.
    pub seconds: Option<i64>,
}

/// Removes browsing data of ordinary windows. Private windows keep nothing to begin with.
///
/// For a time range, the cookies of the sites visited in it go, as on Linux: WebKit cannot remove
/// cookies by age. What sites keep beside them, and cached files, go if they are of that time.
pub fn clear(browser: &Rc<Browser>, what: Clear) -> Result<()> {
    let since = what.seconds.map_or(0, |seconds| history::now() - seconds);
    // The history says which sites were visited, so this comes before clearing it.
    let hosts: BTreeSet<String> = match what.seconds {
        Some(_) if what.cookies => browser.store.visited_since(since)?.iter().filter_map(|url| host_of(url)).collect(),
        _ => BTreeSet::new(),
    };
    // WebKit is started for it if need be: what is to go is in its files.
    let engine = browser.engine();
    match what.seconds {
        _ if !what.cookies => {}
        None => engine.clear_site_data(),
        Some(_) => {
            engine.clear_since(None, true, false, since);
            let (this, hosts) = (Rc::downgrade(browser), hosts.clone());
            engine.cookies(move |cookies| {
                let Some(browser) = this.upgrade() else { return };
                for cookie in cookies.iter().filter(|cookie| cookie_of(&cookie.domain, &hosts)) {
                    browser.engine().delete_cookie(cookie, || {});
                }
            });
        }
    }
    if what.cache {
        match what.seconds {
            None => engine.clear_cache(),
            Some(_) => engine.clear_since(None, false, true, since),
        }
    }
    // The containers that keep anything, likewise: each has cookies and a cache of its own.
    for container in browser.containers().all() {
        let folder = browser.containers().dirs(container.id).0;
        if !folder.exists() {
            continue;
        }
        let store = engine.container_store(container.id, &folder);
        if store.is_null() {
            continue;
        }
        match what.seconds {
            _ if !what.cookies => {}
            None => engine.clear_site_data_of(store),
            Some(_) => {
                engine.clear_since(Some(store), true, false, since);
                let (this, hosts, id) = (Rc::downgrade(browser), hosts.clone(), container.id);
                engine.cookies_of(store, move |cookies| {
                    let Some(browser) = this.upgrade() else { return };
                    // Asked for again: the container may have been deleted meanwhile.
                    let Some(folder) = browser.containers().get(id).map(|_| browser.containers().dirs(id).0).filter(|folder| folder.exists()) else { return };
                    let store = browser.engine().container_store(id, &folder);
                    for cookie in cookies.iter().filter(|cookie| cookie_of(&cookie.domain, &hosts)) {
                        browser.engine().delete_cookie_of(store, cookie, || {});
                    }
                });
            }
        }
        if what.cache {
            match what.seconds {
                None => engine.clear_cache_of(store),
                Some(_) => engine.clear_since(Some(store), false, true, since),
            }
        }
    }
    if what.history {
        browser.store.clear_history(since)?; // And the searches made since then.
        browser.places.reload();
    }
    Ok(())
}
