//! Secondary windows: importing, bookmarks, permissions, and choosing a login.
use crate::browser::{Browser, fill};
use crate::import::{self, Cookie, Data, Kind, Wanted};
use crate::passwords::{self, Login};
use crate::store::{Bookmark, Store};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{PermissionRequest, WebView};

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

pub fn permission(browser: &Rc<Browser>, uri: &str, request: &PermissionRequest) {
    let what = if let Some(media) = request.downcast_ref::<webkit6::UserMediaPermissionRequest>() {
        match (media.is_for_video_device(), media.is_for_audio_device()) {
            (true, true) => "use your camera and microphone",
            (true, false) => "use your camera",
            (false, true) => "use your microphone",
            _ => "capture your screen",
        }
    } else if request.is::<webkit6::GeolocationPermissionRequest>() {
        "know your location"
    } else if request.is::<webkit6::NotificationPermissionRequest>() {
        "show notifications"
    } else if request.is::<webkit6::ClipboardPermissionRequest>() {
        "read your clipboard"
    } else if request.is::<webkit6::MediaKeySystemPermissionRequest>() {
        "play protected media"
    } else if request.is::<webkit6::WebsiteDataAccessPermissionRequest>() {
        "use its cookies while embedded in another site"
    } else {
        request.deny();
        return;
    };
    let site = passwords::origin(uri).unwrap_or_else(|| "This page".into());
    let dialog = adw::AlertDialog::new(Some("Permission Request"), Some(&format!("{site} wants to {what}.")));
    dialog.add_responses(&[("deny", "Block"), ("allow", "Allow")]);
    dialog.set_close_response("deny");
    let request = request.clone();
    dialog.connect_response(None, move |_, response| {
        if response == "allow" { request.allow() } else { request.deny() }
    });
    dialog.present(Some(&browser.window));
}

pub fn import(browser: &Rc<Browser>) {
    let profiles = import::profiles(&glib::home_dir());
    if profiles.is_empty() {
        browser.toast("No Brave, Chrome, Chromium or Firefox profiles found");
        return;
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
    let cookies = switch("Cookies", "Keeps you signed in to most sites");
    let primary = adw::PasswordEntryRow::builder().title("Firefox primary password, if you set one").build();

    let group = adw::PreferencesGroup::new();
    let rows: [&gtk::Widget; 6] = [
        source.upcast_ref(), marks.upcast_ref(), history.upcast_ref(), passwords.upcast_ref(), cookies.upcast_ref(),
        primary.upcast_ref(),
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
    start.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        dialog,
        move |start| {
            let profile = profiles[source.selected() as usize].clone();
            let wanted = Wanted {
                bookmarks: marks.is_active(),
                history: history.is_active(),
                passwords: passwords.is_active(),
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
                let done = adw::AlertDialog::new(Some("Import Finished"), Some(&report));
                done.add_response("ok", "OK");
                done.present(Some(&browser.window));
            });
        }
    ));
    dialog.present(Some(&browser.window));
}

/// Stores imported data and describes what happened.
pub async fn apply(browser: &Browser, data: Data) -> String {
    let Data { bookmarks, history, logins, cookies, mut problems } = data;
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
