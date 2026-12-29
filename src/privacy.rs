//! Privacy: what sites may do, cookies, clearing data, and the settings page for all of it and
//! for the ad blocker.
use crate::app::App;
use crate::blocker::LISTS;
use crate::browser::Browser;
use crate::passwords;
use crate::preferences::{Prefs, Removable, choice, host_of, switch};
use crate::settings::Settings;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{CookieAcceptPolicy, PermissionRequest, WebsiteDataTypes};

/// What a site can be allowed for good: the name in the settings file, and the one people see.
const KINDS: &[(&str, &str)] =
    &[("camera", "Camera"), ("microphone", "Microphone"), ("location", "Location"), ("notifications", "Notifications"), ("popups", "Pop-ups"), (crate::calls::KIND, "Calls"), (crate::autoplay::KIND, "Autoplay"), (crate::fingerprint::KIND, "Fingerprinting"), (crate::dark::KIND, "Dark pages")];

/// Applies the privacy settings, and the toolbar density, to one window.
pub fn apply(browser: &Browser) {
    let settings = browser.app.settings.borrow();
    apply_cookies(&settings, &browser.session);
    if settings.compact {
        browser.window.add_css_class("compact");
    } else {
        browser.window.remove_css_class("compact");
    }
}

/// Which cookies a session takes.
pub fn apply_cookies(settings: &Settings, session: &webkit6::NetworkSession) {
    let strict = settings.block_third_party_cookies;
    if let Some(cookies) = session.cookie_manager() {
        cookies.set_accept_policy(if strict { CookieAcceptPolicy::NoThirdParty } else { CookieAcceptPolicy::Always });
    }
}

// ---- Permissions ----

/// The answer the user gave this site earlier: "no" if any of `kinds` is blocked, "yes" if all are
/// allowed, nothing if one of them was never decided.
fn remembered(settings: &Settings, origin: &str, kinds: &[&str]) -> Option<bool> {
    let site = settings.permissions.get(origin)?;
    let answers: Vec<Option<bool>> = kinds.iter().map(|kind| site.get(*kind).copied()).collect();
    if answers.contains(&Some(false)) {
        Some(false)
    } else {
        (!answers.is_empty() && answers.iter().all(|a| *a == Some(true))).then_some(true)
    }
}

/// Answers a page that wants to use something of the user's: from memory, or by asking.
pub fn request(browser: &Rc<Browser>, uri: &str, request: &PermissionRequest) {
    let (what, kinds): (&str, &'static [&'static str]) = if let Some(media) = request.downcast_ref::<webkit6::UserMediaPermissionRequest>() {
        match (media.is_for_video_device(), media.is_for_audio_device()) {
            (true, true) => ("use your camera and microphone", &["camera", "microphone"]),
            (true, false) => ("use your camera", &["camera"]),
            (false, true) => ("use your microphone", &["microphone"]),
            _ => ("capture your screen", &[]),
        }
    } else if request.is::<webkit6::GeolocationPermissionRequest>() {
        ("know your location", &["location"])
    } else if request.is::<webkit6::NotificationPermissionRequest>() {
        ("show notifications", &["notifications"])
    } else if request.is::<webkit6::ClipboardPermissionRequest>() {
        ("read your clipboard", &[])
    } else if request.is::<webkit6::MediaKeySystemPermissionRequest>() {
        ("play protected media", &[])
    } else if request.is::<webkit6::WebsiteDataAccessPermissionRequest>() {
        ("use its cookies while embedded in another site", &[])
    } else {
        request.deny();
        return;
    };
    // A private window neither uses nor adds to what is remembered.
    let origin = passwords::origin(uri).filter(|_| !browser.private && !kinds.is_empty());
    let answer = origin.as_ref().and_then(|origin| remembered(&browser.app.settings.borrow(), origin, kinds));
    if let Some(allow) = answer {
        if allow { request.allow() } else { request.deny() }
        return;
    }
    let site = passwords::origin(uri).unwrap_or_else(|| "This page".into());
    let dialog = adw::AlertDialog::new(Some("Permission Request"), Some(&format!("{site} wants to {what}.")));
    dialog.add_responses(&[("deny", "Block"), ("allow", "Allow")]);
    dialog.set_close_response("deny");
    let remember = gtk::CheckButton::builder().label("Remember for this site").active(kinds == ["notifications"]).build();
    if origin.is_some() {
        dialog.set_extra_child(Some(&remember));
    }
    let (request, app) = (request.clone(), browser.app.clone());
    dialog.connect_response(None, move |_, response| {
        let allow = response == "allow";
        if allow { request.allow() } else { request.deny() }
        if let Some(origin) = origin.as_ref().filter(|_| remember.is_active()) {
            app.change(|s| {
                let site = s.permissions.entry(origin.clone()).or_default();
                kinds.iter().for_each(|kind| {
                    site.insert(kind.to_string(), allow);
                });
            });
        }
    });
    dialog.present(Some(&browser.window));
}

/// "Camera allowed · Location blocked"
fn describe(site: &std::collections::BTreeMap<String, bool>) -> String {
    let known = KINDS.iter().filter_map(|(kind, name)| Some((name, site.get(*kind)?)));
    // Dark pages are no wish of the site's to allow or block.
    let word = |name: &str, allow: bool| match (name == "Dark pages", allow) {
        (true, true) => "on",
        (true, false) => "off",
        (false, true) => "allowed",
        (false, false) => "blocked",
    };
    known.map(|(name, allow)| format!("{name} {}", word(name, *allow))).collect::<Vec<_>>().join(" · ")
}

// ---- Clearing data ----

#[derive(Clone, Copy)]
pub struct Clear {
    pub history: bool,
    pub cookies: bool,
    pub cache: bool,
    /// How far back, in seconds; `None` for everything.
    pub seconds: Option<i64>,
}

/// Whether a cookie for `domain` (as cookies write it: `.example.com`) belongs to one of the hosts.
fn cookie_of(domain: &str, hosts: &std::collections::BTreeSet<String>) -> bool {
    let domain = domain.trim_start_matches('.');
    hosts.iter().any(|host| host == domain || host.strip_suffix(domain).is_some_and(|h| h.ends_with('.')))
}

/// Removes browsing data of normal windows, containers included. Private windows keep nothing to
/// begin with.
pub async fn clear(app: &Rc<App>, what: Clear) -> anyhow::Result<()> {
    let since = match what.seconds {
        Some(seconds) => glib::DateTime::now_utc()?.to_unix() - seconds,
        None => 0,
    };
    let mut kinds = WebsiteDataTypes::empty();
    if what.cookies {
        kinds |= WebsiteDataTypes::LOCAL_STORAGE
            | WebsiteDataTypes::SESSION_STORAGE
            | WebsiteDataTypes::INDEXEDDB_DATABASES
            | WebsiteDataTypes::SERVICE_WORKER_REGISTRATIONS
            | WebsiteDataTypes::DOM_CACHE;
    }
    if what.cache {
        kinds |= WebsiteDataTypes::DISK_CACHE | WebsiteDataTypes::MEMORY_CACHE | WebsiteDataTypes::OFFLINE_APPLICATION_CACHE;
    }
    // WebKit cannot remove cookies by age, so for a time range the cookies of the sites visited
    // in it go. The history says which, so this comes before clearing it.
    let hosts: std::collections::BTreeSet<String> = match what.seconds {
        Some(_) if what.cookies => app.store.visited_since(since)?.iter().filter_map(|url| host_of(url)).collect(),
        _ => Default::default(),
    };
    // WebKit takes "the last so long", and zero for everything.
    let span = glib::TimeSpan::from_seconds(what.seconds.unwrap_or(0));
    for session in app.stored_sessions() {
        let mut kinds = kinds;
        match (what.seconds, session.cookie_manager()) {
            _ if !what.cookies => {}
            (None, _) | (_, None) => kinds |= WebsiteDataTypes::COOKIES,
            (Some(_), Some(cookies)) => {
                for cookie in cookies.all_cookies_future().await? {
                    let mut cookie = cookie; // Reading a cookie's fields needs it mutable.
                    if cookie.domain().is_some_and(|domain| cookie_of(&domain, &hosts)) {
                        cookies.delete_cookie_future(&cookie).await?;
                    }
                }
            }
        }
        if session != app.session {
            // A container not used in this run has its session for this only: wait for it.
            crate::containers::clear(&session, kinds, span).await;
        } else if let Some(manager) = session.website_data_manager().filter(|_| !kinds.is_empty()) {
            manager.clear(kinds, span, gio::Cancellable::NONE, |_| {});
        }
    }
    if what.history {
        app.store.clear_history(since)?; // And the searches made since then.
        app.places.reload();
    }
    Ok(())
}

// ---- The page ----

pub fn page(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let app = &prefs.app;
    let page = adw::PreferencesPage::new();

    let group = prefs.group(&page, "Ad Blocker", "");
    let block = switch(app, "Block ads and trackers", "The shield in the toolbar allows them on one site", |s| s.block_ads, |s, on| s.block_ads = on);
    block.connect_active_notify(clone!(
        #[weak]
        app,
        move |_| app.reapply_filters()
    ));
    group.add(&block);
    let updated = adw::ActionRow::builder().title("Filters").build();
    let update = gtk::Button::builder().label("Update Now").valign(gtk::Align::Center).build();
    updated.add_suffix(&update);
    group.add(&updated);

    let lists = prefs.group(&page, "Filter Lists", "Changes are downloaded at once.");
    let add_list = adw::EntryRow::builder().title("Add a list by its address").show_apply_button(true).input_purpose(gtk::InputPurpose::Url).build();

    // After anything about the lists changes: download, then show how it went.
    let own: Rc<std::cell::OnceCell<Rc<Removable>>> = Rc::default();
    let show_state = clone!(
        #[weak]
        app,
        #[weak]
        updated,
        #[strong]
        own,
        move || {
            let age = app.blocker.updated().and_then(|t| t.elapsed().ok());
            updated.set_subtitle(&match age {
                Some(age) => format!("Updated {}", ago(age.as_secs())),
                None => "Not downloaded yet".into(),
            });
            own.get().inspect(|own| own.refresh());
        }
    );
    show_state();
    let refetch = clone!(
        #[weak]
        app,
        #[weak]
        update,
        #[strong]
        show_state,
        move || {
            update.set_sensitive(false);
            update.set_label("Updating…");
            let show_state = show_state.clone();
            glib::spawn_future_local(async move {
                app.update_filters(true).await;
                update.set_sensitive(true);
                update.set_label("Update Now");
                show_state();
            });
        }
    );
    update.connect_clicked({
        let refetch = refetch.clone();
        move |_| refetch()
    });

    for (name, what, url) in LISTS {
        let row = adw::SwitchRow::builder().title(*name).subtitle(*what).active(!app.settings.borrow().disabled_lists.contains(*url)).build();
        let refetch = refetch.clone();
        row.connect_active_notify(clone!(
            #[weak]
            app,
            move |row| {
                app.change(|s| {
                    if row.is_active() { s.disabled_lists.remove(*url) } else { s.disabled_lists.insert(url.to_string()) };
                });
                refetch();
            }
        ));
        lists.add(&row);
    }
    let _ = own.set(Removable::new(
        &lists,
        "",
        clone!(
            #[weak]
            app,
            #[upgrade_or_default]
            move || {
                let failed = app.blocker.failed.borrow().clone();
                let why = |url: &String| failed.iter().find(|f| f.0 == *url).map_or("Your own list".into(), |f| format!("Not in use: {}", f.1));
                app.settings.borrow().custom_lists.iter().map(|url| (url.clone(), why(url), url.clone())).collect()
            }
        ),
        {
            let (app, refetch) = (Rc::downgrade(app), refetch.clone());
            move |url| {
                if let Some(app) = app.upgrade() {
                    app.change(|s| s.custom_lists.retain(|l| l != url));
                    refetch();
                }
            }
        },
    ));
    add_list.connect_apply(clone!(
        #[weak]
        prefs,
        #[strong]
        own,
        move |add| {
            let url = add.text().trim().to_string();
            let known = LISTS.iter().any(|l| l.2 == url) || prefs.app.settings.borrow().custom_lists.contains(&url);
            if !valid_list(&url) {
                add.add_css_class("error");
                prefs.toast("A list address starts with https:// and ends in a file, such as …/filters.txt");
            } else if known {
                prefs.toast("That list is here already");
            } else {
                add.remove_css_class("error");
                add.set_text("");
                prefs.app.change(|s| s.custom_lists.push(url));
                own.get().inspect(|own| own.refresh());
                refetch();
            }
        }
    ));
    lists.add(&add_list);

    let group = prefs.group(&page, "Sites Where Ads Are Allowed", "");
    Removable::new(
        &group,
        "None. The shield in the toolbar allows ads on the site you are looking at.",
        clone!(
            #[weak]
            app,
            #[upgrade_or_default]
            move || app.store.unblocked().unwrap_or_default().into_iter().map(|host| (host.clone(), String::new(), host)).collect()
        ),
        clone!(
            #[weak]
            app,
            move |host| {
                let _ = app.store.set_unblocked(host, false);
                app.reapply_filters();
            }
        ),
    );

    let group = prefs.group(&page, "Connections and Cookies", "");
    let https = switch(
        app,
        "HTTPS-only mode",
        "Loads the secure version of every site. Sites without one do not open; devices on your own network still do",
        |s| s.https_only,
        |s, on| s.https_only = on,
    );
    https.connect_active_notify(clone!(
        #[weak]
        app,
        move |_| app.reapply_filters()
    ));
    group.add(&https);
    group.add(&switch(
        app,
        "Block cookies that follow you",
        "Cookies from other sites than the one you are on, which is how ads track you across the web",
        |s| s.block_third_party_cookies,
        |s, on| s.block_third_party_cookies = on,
    ));
    let reject = switch(
        app,
        "Reject cookie pop-ups",
        "Answers no for you when a site asks about cookies. The shield in the toolbar turns this off on one site",
        |s| s.reject_cookies,
        |s, on| s.reject_cookies = on,
    );
    reject.connect_active_notify(clone!(
        #[weak]
        app,
        move |_| app.reapply_filters()
    ));
    group.add(&reject);
    let chosen = crate::fingerprint::CHOICES.iter().position(|c| c.1 == app.settings.borrow().fingerprinting).unwrap_or_default();
    group.add(&choice(
        "Fingerprinting protection",
        "Sites get slightly different answers about your graphics, sound and screen, so they cannot recognise this computer. The lock in the address bar turns it off on one site",
        &crate::fingerprint::CHOICES.iter().map(|c| c.0).collect::<Vec<_>>(),
        chosen,
        clone!(
            #[weak]
            app,
            move |at| app.change(|s| s.fingerprinting = crate::fingerprint::CHOICES[at].1)
        ),
    ));

    let group = prefs.group(&page, "Site Permissions", "Sites ask before they use your camera, microphone or location, or show notifications. Answers you asked to be remembered are listed here.");
    let choices: Vec<&str> = crate::autoplay::CHOICES.iter().map(|c| c.0).collect();
    let chosen = crate::autoplay::CHOICES.iter().position(|c| c.1 == app.settings.borrow().autoplay).unwrap_or_default();
    group.add(&choice(
        "Autoplay",
        "Video and sound that start by themselves. The lock in the address bar allows them on one site",
        &choices,
        chosen,
        clone!(
            #[weak]
            app,
            move |at| app.change(|s| s.autoplay = crate::autoplay::CHOICES[at].1)
        ),
    ));
    let choices: Vec<&str> = crate::calls::CHOICES.iter().map(|c| c.0).collect();
    let chosen = crate::calls::CHOICES.iter().position(|c| c.1 == app.settings.borrow().calls).unwrap_or_default();
    group.add(&choice(
        "Calls in web pages (WebRTC)",
        "Many do not connect yet: that takes a newer WebKit. A site that has it can learn this computer's addresses, behind some VPNs too",
        &choices,
        chosen,
        clone!(
            #[weak]
            app,
            move |at| app.change(|s| s.calls = crate::calls::CHOICES[at].1)
        ),
    ));
    let choices: Vec<&str> = crate::browser::ELSEWHERE.iter().map(|c| c.0).collect();
    let chosen = crate::browser::ELSEWHERE.iter().position(|c| c.1 == app.settings.borrow().elsewhere).unwrap_or_default();
    group.add(&choice(
        "Netflix, calls and other sites for another browser",
        "Protected video plays only in browsers with a licence for it, such as Firefox",
        &choices,
        chosen,
        clone!(
            #[weak]
            app,
            move |at| app.change(|s| s.elsewhere = crate::browser::ELSEWHERE[at].1)
        ),
    ));
    Removable::new(
        &group,
        "No remembered answers",
        clone!(
            #[weak]
            app,
            #[upgrade_or_default]
            move || app.settings.borrow().permissions.iter().map(|(origin, site)| (passwords::site(origin), describe(site), origin.clone())).collect()
        ),
        clone!(
            #[weak]
            app,
            move |origin| app.change(|s| {
                s.permissions.remove(origin);
            })
        ),
    );

    crate::containers::settings_group(prefs, &page);

    let group = prefs.group(&page, "Clear Browsing Data", "");
    const RANGES: &[(&str, Option<i64>)] = &[
        ("The last hour", Some(3600)),
        ("The last 24 hours", Some(24 * 3600)),
        ("The last 7 days", Some(7 * 24 * 3600)),
        ("The last 4 weeks", Some(28 * 24 * 3600)),
        ("Everything", None),
    ];
    let names: Vec<&str> = RANGES.iter().map(|r| r.0).collect();
    let range = adw::ComboRow::builder().title("From").model(&gtk::StringList::new(&names)).build();
    let check = |title: &str, subtitle: &str, on: bool| adw::SwitchRow::builder().title(title).subtitle(subtitle).active(on).build();
    let history = check("History", "The pages you visited", true);
    let cookies = check("Cookies and site data", "Of the sites you visited in that time. Signs you out of them", true);
    let cache = check("Cached files", "Pages load a little slower the next time", false);
    let clear_row = adw::ButtonRow::builder().title("Clear…").build();
    clear_row.add_css_class("destructive-action");
    group.add(&range);
    group.add(&history);
    group.add(&cookies);
    group.add(&cache);
    group.add(&clear_row);
    clear_row.connect_activated(clone!(
        #[weak]
        prefs,
        move |_| {
            let (name, seconds) = RANGES[range.selected() as usize];
            let what = Clear { history: history.is_active(), cookies: cookies.is_active(), cache: cache.is_active(), seconds };
            let chosen = [(what.history, "history"), (what.cookies, "cookies and site data"), (what.cache, "cached files")];
            let chosen: Vec<&str> = chosen.iter().filter(|c| c.0).map(|c| c.1).collect();
            if chosen.is_empty() {
                prefs.toast("Nothing is switched on to clear");
                return;
            }
            let from = if seconds.is_some() { format!("from {}", name.to_lowercase()) } else { "from all time".into() };
            let body = format!("This removes {} {from}. It cannot be undone.", chosen.join(", "));
            let dialog = adw::AlertDialog::new(Some("Clear Browsing Data?"), Some(&body));
            dialog.add_responses(&[("cancel", "Cancel"), ("clear", "Clear")]);
            dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
            dialog.connect_response(
                Some("clear"),
                clone!(
                    #[weak]
                    prefs,
                    move |_, _| {
                        glib::spawn_future_local(async move {
                            match clear(&prefs.app, what).await {
                                Ok(()) => prefs.toast("Browsing data cleared"),
                                Err(e) => prefs.toast(&format!("Could not clear everything: {e:#}")),
                            }
                        });
                    }
                ),
            );
            dialog.present(Some(&prefs.window));
        }
    ));
    page
}

/// A filter list is fetched from the web, as a file.
fn valid_list(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or(url.strip_prefix("http://")).unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    host_of(host).is_some() && !path.is_empty() && !url.contains(char::is_whitespace)
}

/// "5 minutes ago"
fn ago(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_permissions() {
        let mut settings = Settings::default();
        let site = settings.permissions.entry("https://meet.test".into()).or_default();
        site.insert("camera".into(), true);
        site.insert("location".into(), false);
        let answer = |kinds: &[&str]| remembered(&settings, "https://meet.test", kinds);
        assert_eq!(answer(&["camera"]), Some(true));
        assert_eq!(answer(&["location"]), Some(false));
        assert_eq!(answer(&["microphone"]), None);
        assert_eq!(answer(&["camera", "microphone"]), None, "the microphone was never allowed");
        assert_eq!(answer(&["camera", "location"]), Some(false));
        assert_eq!(answer(&[]), None, "screen capture and the clipboard are asked for every time");
        assert_eq!(remembered(&settings, "https://other.test", &["camera"]), None);
        assert_eq!(remembered(&settings, "http://meet.test", &["camera"]), None, "another origin");
        assert_eq!(describe(&settings.permissions["https://meet.test"]), "Camera allowed · Location blocked");
    }

    #[test]
    fn list_addresses_and_ages() {
        assert!(valid_list("https://example.com/filters/list.txt"));
        for bad in ["", "example.com/list.txt", "https://example.com", "https://example.com/", "https://exa mple.com/a.txt", "file:///etc/passwd"] {
            assert!(!valid_list(bad), "{bad}");
        }
        let hosts = std::collections::BTreeSet::from(["www.shop.test".to_string(), "127.0.0.1".to_string()]);
        for (domain, theirs) in [(".shop.test", true), ("www.shop.test", true), ("shop.test", true), ("127.0.0.1", true), ("other.test", false), ("op.test", false), ("cdn.www.shop.test", false)] {
            assert_eq!(cookie_of(domain, &hosts), theirs, "{domain}");
        }
        assert_eq!([ago(5), ago(60), ago(7300), ago(3 * 86400)], ["just now", "1 minute ago", "2 hours ago", "3 days ago"]);
    }
}
