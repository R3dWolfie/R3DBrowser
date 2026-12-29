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
/// cookies by age. What else those sites keep in the browser stays: WebKit's interface here
/// removes it for all sites or for none. Cached files go as a whole, whatever the range.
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
            let this = Rc::downgrade(browser);
            engine.cookies(move |cookies| {
                let Some(browser) = this.upgrade() else { return };
                for cookie in cookies.iter().filter(|cookie| cookie_of(&cookie.domain, &hosts)) {
                    browser.engine().delete_cookie(cookie, || {});
                }
            });
        }
    }
    if what.cache {
        engine.clear_cache();
    }
    if what.history {
        browser.store.clear_history(since)?; // And the searches made since then.
        browser.places.reload();
    }
    Ok(())
}
