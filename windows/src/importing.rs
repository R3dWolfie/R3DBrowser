//! Taking things over from another browser: what the dialog for it (widgets/src/import.rs) starts,
//! and what comes after it.
use crate::browser::Browser;
use crate::import::{self, Found, Kind, Private, Profile};
use crate::password_page;
use crate::store::Store;
use adw::prelude::*;
use gtk::gio;
use r3dbrowser_widgets::import::{Source, ask};
use std::rc::Rc;

fn many(count: usize, one: &str, more: &str) -> String {
    if count == 1 { format!("1 {one}") } else { format!("{count} {more}") }
}

/// Where a browser that keeps its passwords to itself writes them to a file.
fn export_page(browser: &str) -> &'static str {
    match browser {
        "Edge" => "edge://settings/autofill/passwords",
        "Brave" => "brave://password-manager/settings",
        "Vivaldi" => "vivaldi://password-manager/settings",
        "Opera" | "Opera GX" => "opera://password-manager/settings",
        _ => "chrome://password-manager/settings",
    }
}

/// How to get that file, step by step, with the address to copy.
fn steps(browser: &str) -> adw::PreferencesGroup {
    let address = export_page(browser);
    let first = adw::ActionRow::builder().title(format!("1. Open this in {browser}")).subtitle(address).use_markup(false).subtitle_selectable(true).build();
    let copy = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copy the address").valign(gtk::Align::Center).css_classes(["flat"]).build();
    copy.connect_clicked(move |copy| {
        copy.clipboard().set_text(address);
        copy.set_icon_name("object-select-symbolic");
    });
    first.add_suffix(&copy);
    let place = if browser == "Edge" { "It is in the menu with the three dots, above the list" } else { "It may be called “Download file”" };
    let second = adw::ActionRow::builder().title("2. Choose “Export passwords” and save the file").subtitle(place).use_markup(false).build();
    let third = adw::ActionRow::builder().title("3. Come back here and choose that file").use_markup(false).build();
    let group = adw::PreferencesGroup::new();
    for row in [first, second, third] {
        group.add(&row);
    }
    group
}

/// Offers an import in the window it was asked from, which need not be the browser's.
pub fn import_over(browser: &Rc<Browser>, window: &gtk::Window) {
    let profiles = import::profiles(&import::folders());
    let source = |profile: &Profile| Source {
        name: if profile.name.is_empty() { profile.browser.into() } else { format!("{} — {}", profile.browser, profile.name) },
        firefox: profile.kind == Kind::Firefox,
        // The others keep them for themselves.
        cookies: profile.kind == Kind::Firefox,
    };
    let sources = profiles.iter().map(source).collect();
    let (browser, over) = (browser.clone(), window.downgrade());
    ask(window, sources, ("Locked by Windows to your account on this computer", "Locked by Windows too, without security codes"), move |picked| {
        let (browser, over, profile) = (browser.clone(), over.clone(), profiles[picked.source].clone());
        async move {
            let (data, from) = (browser.data().to_path_buf(), profile.clone());
            let read = move || Private::new(&data).map(|private| import::read(&from, private.path(), picked.wanted, &picked.primary));
            let found = match gio::spawn_blocking(read).await {
                Ok(Ok(found)) => found,
                Ok(Err(why)) => return (format!("Nothing was imported.\n\n{why:#}"), None),
                Err(_) => return ("The import stopped unexpectedly.".into(), None),
            };
            let kept_back = found.kept_back;
            let report = keep(&browser, found, profile.browser).await;
            let then = (kept_back > 0).then(|| {
                let then = move || {
                    if let Some(window) = over.upgrade() {
                        offer_file(browser, window, profile.browser, kept_back);
                    }
                };
                Box::new(then) as Box<dyn FnOnce()>
            });
            (report, then)
        }
    });
}

/// Keeps what was found, and says what came along and what did not.
async fn keep(browser: &Rc<Browser>, found: Found, from: &str) -> String {
    let Found { bookmarks, history, logins, kept_back, locked, addresses, cards, cards_left, cookies, mut problems } = found;
    let mut lines = vec![];
    let counts = [(bookmarks.len(), "bookmark", "bookmarks"), (history.len(), "history entry", "history entries")];
    let file = browser.data().join("browser.db");
    let stored = gio::spawn_blocking(move || {
        let mut store = Store::open(&file)?;
        store.import_bookmarks(&bookmarks)?;
        store.import_history(&history)
    });
    match stored.await {
        Ok(Ok(())) => lines.extend(counts.iter().filter(|count| count.0 > 0).map(|(count, one, more)| many(*count, one, more))),
        Ok(Err(why)) => problems.push(format!("Bookmarks and history: {why:#}")),
        Err(_) => problems.push("Bookmarks and history could not be stored".into()),
    }
    browser.places.reload();

    if !logins.is_empty() {
        match browser.vault().and_then(|vault| vault.save_all(&logins)) {
            Ok(_) => lines.push(many(logins.len(), "password", "passwords")),
            Err(why) => problems.push(format!("Passwords: {why:#}")),
        }
    }
    let wallet = browser.vault().and_then(|vault| {
        addresses.iter().try_for_each(|address| vault.save_address(address))?;
        cards.iter().try_for_each(|card| vault.save_card(card))
    });
    match wallet {
        Ok(()) => {
            let counts = [(cards.len(), "card", "cards"), (addresses.len(), "address", "addresses")];
            lines.extend(counts.iter().filter(|count| count.0 > 0).map(|(count, one, more)| many(*count, one, more)));
        }
        Err(why) => problems.push(format!("Cards and addresses: {why:#}")),
    }
    cookies.iter().for_each(|cookie| browser.engine().set_cookie(cookie, || {}));
    if !cookies.is_empty() {
        lines.push(many(cookies.len(), "cookie", "cookies"));
    }
    crate::sync::changed();
    password_page::changed();

    if kept_back > 0 {
        problems.push(format!("{from} keeps {} to itself. The next step shows how to bring them over", many(kept_back, "password", "passwords")));
    }
    if locked > 0 {
        problems.push(format!("{} of {from} could not be unlocked", many(locked, "password", "passwords")));
    }
    if cards_left > 0 {
        problems.push(format!("{from} keeps {} to itself. No other program can read {}", many(cards_left, "card", "cards"), if cards_left == 1 { "it" } else { "them" }));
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

/// Chrome and Edge let no other program read their passwords, but write them into a file for the
/// user, step by step.
fn offer_file(browser: Rc<Browser>, window: gtk::Window, from: &'static str, kept_back: usize) {
    let body = format!("It lets no other program read them, but it can put your {} into a file.", many(kept_back, "password", "passwords"));
    let dialog = adw::AlertDialog::builder().heading(format!("{from} Keeps Its Passwords to Itself")).body(body).extra_child(&steps(from)).close_response("later").default_response("file").build();
    dialog.add_response("later", "Later");
    dialog.add_response("file", "Choose the File…");
    dialog.set_response_appearance("file", adw::ResponseAppearance::Suggested);
    dialog.connect_response(Some("file"), move |_, _| password_page::import_file(&browser));
    dialog.present(r3dbrowser_widgets::over(&window));
}
