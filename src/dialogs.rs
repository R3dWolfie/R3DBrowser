//! Secondary windows: importing, bookmarks, and choosing a login.
use crate::browser::{Browser, fill};
use crate::import::{self, Cookie, Data, Kind};
use crate::passwords::{self, Login};
use crate::store::Store;
use crate::wallet;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_widgets::import::Source;
use std::rc::Rc;
use webkit6::WebView;

pub fn choose_login(button: &gtk::Button, view: WebView, logins: Vec<Login>) {
    let list = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
    for login in &logins {
        list.append(&gtk::Label::builder().label(&login.username).xalign(0.0).build());
    }
    let popover = gtk::Popover::builder().child(&list).build();
    popover.set_parent(button);
    popover.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    let logins = Rc::new(logins);
    list.connect_row_activated(clone!(
        #[weak]
        popover,
        move |_, row| {
            let (view, logins, index) = (view.clone(), logins.clone(), row.index() as usize);
            glib::spawn_future_local(async move { fill(&view, &logins[index]).await });
            popover.popdown();
        }
    ));
    popover.popup();
}

pub fn import(browser: &Rc<Browser>) {
    import_over(browser, &browser.window, || {});
}

/// Offers an import in the window it was asked from, which need not be the browser's. Runs `done`
/// once something was imported.
pub fn import_over(browser: &Rc<Browser>, window: &impl IsA<gtk::Window>, done: impl Fn() + 'static) {
    let profiles = import::profiles(&glib::home_dir());
    let source = |profile: &import::Profile| Source { name: format!("{} — {}", profile.browser, profile.name), firefox: profile.kind == Kind::Firefox, cookies: true };
    let sources = profiles.iter().map(source).collect();
    let (browser, done) = (browser.clone(), Rc::new(done));
    r3dbrowser_widgets::import::ask(window.upcast_ref(), sources, ("Saved to your system keyring", "To your system keyring, without security codes"), move |picked| {
        let (browser, done, profile) = (browser.clone(), done.clone(), profiles[picked.source].clone());
        async move {
            let data = gio::spawn_blocking(move || import::read(&profile, picked.wanted, &picked.primary)).await;
            let report = match data {
                Ok(data) => apply(&browser, data).await,
                Err(_) => "The import stopped unexpectedly.".into(),
            };
            done();
            (report, None)
        }
    });
}

/// Stores imported data and describes what happened.
pub async fn apply(browser: &Browser, data: Data) -> String {
    let Data { bookmarks, history, logins, cards, addresses, cookies, mut problems } = data;
    let mut lines = vec![];
    let path = browser.app.data_dir.join("browser.db");
    let counts = [(bookmarks.len(), "bookmarks"), (history.len(), "history entries")];
    let stored = gio::spawn_blocking(move || {
        let mut store = Store::open(&path)?;
        store.import_bookmarks(&bookmarks)?;
        store.import_history(&history)
    })
    .await
    .expect("storing the import panicked");
    browser.app.places.reload();
    crate::sync::changed();
    match stored {
        Ok(()) => lines.extend(counts.iter().filter(|c| c.0 > 0).map(|(n, what)| format!("{n} {what}"))),
        Err(e) => problems.push(format!("Bookmarks and history: {e:#}")),
    }

    let mut saved = 0;
    for login in &logins {
        match passwords::save(login).await {
            Ok(()) => saved += 1,
            Err(e) => {
                problems.push(format!("Passwords: {e:#}")); // The next ones would fail the same way.
                break;
            }
        }
    }
    if saved > 0 {
        lines.push(format!("{saved} passwords"));
    }

    let (cards, wrong): (Vec<_>, Vec<_>) = cards.into_iter().partition(|c| wallet::valid_number(&c.number));
    if !wrong.is_empty() {
        problems.push(format!("Cards: {} have a number that cannot be right", wrong.len()));
    }
    let mut saved = (0, 0);
    let stored = async {
        for card in &cards {
            wallet::save_card(card).await?;
            saved.0 += 1;
        }
        for address in &addresses {
            wallet::save_address(address).await?;
            saved.1 += 1;
        }
        anyhow::Ok(())
    };
    if let Err(e) = stored.await {
        problems.push(format!("Cards and addresses: {e:#}"));
    }
    lines.extend([(saved.0, "cards"), (saved.1, "addresses")].iter().filter(|c| c.0 > 0).map(|(n, what)| format!("{n} {what}")));

    let mut kept = 0;
    if let Some(manager) = browser.session.cookie_manager() {
        for cookie in cookies.iter().filter_map(to_soup) {
            kept += manager.add_cookie_future(&cookie).await.is_ok() as usize;
        }
    }
    if kept > 0 {
        lines.push(format!("{kept} cookies"));
    }
    if lines.is_empty() {
        lines.push("Nothing was imported.".into());
    }
    if !problems.is_empty() {
        lines.push(String::new());
        lines.extend(problems);
    }
    lines.join("\n")
}

/// `None` for cookies that have already expired.
fn to_soup(cookie: &Cookie) -> Option<soup::Cookie> {
    let mut out = soup::Cookie::new(&cookie.name, &cookie.value, &cookie.domain, &cookie.path, -1);
    if let Some(expires) = cookie.expires {
        let expires = glib::DateTime::from_unix_utc(expires).ok()?;
        if expires <= glib::DateTime::now_utc().ok()? {
            return None;
        }
        out.set_expires(&expires);
    }
    out.set_secure(cookie.secure);
    out.set_http_only(cookie.http_only);
    out.set_same_site_policy(match cookie.same_site {
        0 => soup::SameSitePolicy::None,
        2 => soup::SameSitePolicy::Strict,
        _ => soup::SameSitePolicy::Lax,
    });
    Some(out)
}
