//! Secondary windows: importing, bookmarks, and choosing a login.
use crate::browser::{Browser, fill};
use crate::import::{self, Cookie, Data, Kind, Wanted};
use crate::passwords::{self, Login};
use crate::store::{Bookmark, Store};
use crate::wallet;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use std::rc::Rc;
use webkit6::WebView;

/// A two-line row for a link. Its widget name carries the address.
pub fn link_row(item: &Bookmark) -> gtk::ListBoxRow {
    let line = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes([class])
            .build()
    };
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 2);
    lines.append(&line(if item.title.is_empty() { &item.url } else { &item.title }, "body"));
    lines.append(&line(&item.url, "dim-label"));
    gtk::ListBoxRow::builder().child(&lines).name(&item.url).build()
}

pub fn bookmarks(browser: &Rc<Browser>) {
    let search = gtk::SearchEntry::builder().placeholder_text("Search bookmarks").build();
    let list = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
    list.set_placeholder(Some(&gtk::Label::new(Some("No bookmarks"))));
    let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).build();
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&adw::HeaderBar::builder().title_widget(&search).build());
    let dialog = adw::Dialog::builder()
        .title("Bookmarks")
        .content_width(560)
        .content_height(600)
        .child(&toolbar)
        .build();

    let fill_list = clone!(
        #[weak]
        browser,
        #[weak]
        list,
        move |text: &str| {
            list.remove_all();
            for item in browser.app.store.bookmarks(text).unwrap_or_default() {
                list.append(&link_row(&item));
            }
        }
    );
    fill_list("");
    search.connect_search_changed(move |s| fill_list(&s.text()));
    list.connect_row_activated(clone!(
        #[weak]
        browser,
        #[weak]
        dialog,
        move |_, row| {
            browser.open(&row.widget_name(), true);
            dialog.close();
        }
    ));
    dialog.present(Some(&browser.window));
}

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
    let window = window.clone().upcast::<gtk::Window>();
    let profiles = import::profiles(&glib::home_dir());
    if profiles.is_empty() {
        return tell(&window, "Nothing to Import", "No Brave, Chrome, Chromium or Firefox profiles found.");
    }
    let names: Vec<_> = profiles.iter().map(|p| format!("{} — {}", p.browser, p.name)).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let source = adw::ComboRow::builder().title("From").model(&gtk::StringList::new(&names)).build();
    let switch = |title: &str, subtitle: &str| {
        adw::SwitchRow::builder().title(title).subtitle(subtitle).active(true).build()
    };
    let marks = switch("Bookmarks", "");
    let history = switch("History", "");
    let passwords = switch("Passwords", "Saved to your system keyring");
    let wallet = switch("Cards and Addresses", "To your system keyring, without security codes");
    let cookies = switch("Cookies", "Keeps you signed in to most sites");
    let primary = adw::PasswordEntryRow::builder().title("Firefox primary password, if you set one").build();

    let group = adw::PreferencesGroup::new();
    let rows: [&gtk::Widget; 7] = [
        source.upcast_ref(), marks.upcast_ref(), history.upcast_ref(), passwords.upcast_ref(), wallet.upcast_ref(),
        cookies.upcast_ref(), primary.upcast_ref(),
    ];
    rows.iter().for_each(|row| group.add(*row));
    let start = gtk::Button::builder().label("Import").css_classes(["suggested-action"]).build();
    let page = adw::PreferencesPage::new();
    page.add(&group);
    let header = adw::HeaderBar::new();
    header.pack_end(&start);
    let toolbar = adw::ToolbarView::builder().content(&page).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title("Import").content_width(480).child(&toolbar).build();

    let is_firefox = {
        let kinds: Vec<_> = profiles.iter().map(|p| p.kind == Kind::Firefox).collect();
        move |row: &adw::ComboRow| kinds[row.selected() as usize]
    };
    primary.set_visible(is_firefox(&source));
    source.connect_selected_notify(clone!(
        #[weak]
        primary,
        move |row| primary.set_visible(is_firefox(row))
    ));
    let done = Rc::new(done);
    start.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        dialog,
        #[weak]
        window,
        move |start| {
            let done = done.clone();
            let profile = profiles[source.selected() as usize].clone();
            let wanted = Wanted {
                bookmarks: marks.is_active(),
                history: history.is_active(),
                passwords: passwords.is_active(),
                wallet: wallet.is_active(),
                cookies: cookies.is_active(),
            };
            let primary = primary.text().to_string();
            start.set_sensitive(false);
            start.set_label("Importing…");
            glib::spawn_future_local(async move {
                let data = gio::spawn_blocking(move || import::read(&profile, wanted, &primary)).await;
                let report = match data {
                    Ok(data) => apply(&browser, data).await,
                    Err(_) => "The import stopped unexpectedly.".into(),
                };
                dialog.close();
                done();
                // The window may have been closed while the import went on.
                let window = if window.is_visible() { window } else { browser.window.clone().upcast() };
                tell(&window, "Import Finished", &report);
            });
        }
    ));
    dialog.present(Some(&window));
}

fn tell(window: &gtk::Window, heading: &str, text: &str) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(text));
    dialog.add_response("ok", "OK");
    dialog.present(Some(window));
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
