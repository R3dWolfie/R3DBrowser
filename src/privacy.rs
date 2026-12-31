//! Privacy: what sites may do, cookies, clearing data, and the settings page for all of it and
//! for the ad blocker.
use crate::app::App;
use crate::blocker::LISTS;
use r3dbrowser_core::address::cookie_of;
use r3dbrowser_core::filters::{ago, valid_list};
use r3dbrowser_core::permissions::{self, InUse, Outcome, Wish, describe};
use crate::browser::Browser;
use crate::{links, passwords};
use crate::preferences::{Prefs, Removable, choice, host_of, switch};
use crate::settings::Settings;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{CookieAcceptPolicy, MediaCaptureState, PermissionRequest, WebsiteDataTypes};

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

/// Answers a page that wants to use something of the user's: from memory, or by asking.
pub fn request(browser: &Rc<Browser>, uri: &str, request: &PermissionRequest) {
    let wish = if let Some(media) = request.downcast_ref::<webkit6::UserMediaPermissionRequest>() {
        Wish::capture(media.is_for_video_device(), media.is_for_audio_device())
    } else if request.is::<webkit6::GeolocationPermissionRequest>() {
        Wish::Location
    } else if request.is::<webkit6::NotificationPermissionRequest>() {
        Wish::Notifications
    } else if request.is::<webkit6::ClipboardPermissionRequest>() {
        Wish::Clipboard
    } else if request.is::<webkit6::MediaKeySystemPermissionRequest>() {
        Wish::ProtectedMedia
    } else if request.is::<webkit6::WebsiteDataAccessPermissionRequest>() {
        Wish::Cookies
    } else {
        request.deny();
        return;
    };
    let (question, site) = match permissions::consider(&browser.app.settings.borrow(), uri, browser.private, wish) {
        Outcome::Known(allow) => return if allow { request.allow() } else { request.deny() },
        Outcome::Ask { question, site } => (question, site),
    };
    let dialog = adw::AlertDialog::new(Some(permissions::HEADING), Some(&question));
    dialog.add_responses(&[("deny", "Block"), ("allow", "Allow")]);
    dialog.set_close_response("deny");
    let remember = gtk::CheckButton::builder().label(permissions::REMEMBER).active(wish.is_for_good()).build();
    if site.is_some() {
        dialog.set_extra_child(Some(&remember));
    }
    let (request, app) = (request.clone(), browser.app.clone());
    dialog.connect_response(None, move |_, response| {
        let allow = response == "allow";
        if allow { request.allow() } else { request.deny() }
        if let Some(site) = site.as_ref().filter(|_| remember.is_active()) {
            app.change(|s| permissions::remember(s, site, wish, allow));
        }
    });
    dialog.present(Some(&browser.window));
}

/// What a page listens to, watches or shows to someone right now.
pub fn in_use(view: &webkit6::WebView) -> InUse {
    let on = |state| state != MediaCaptureState::None;
    InUse { camera: on(view.camera_capture_state()), microphone: on(view.microphone_capture_state()), screen: on(view.display_capture_state()) }
}

/// Ends that at once. The page hears of it as of a device that was pulled out, and has to ask again.
pub fn stop_capture(view: &webkit6::WebView) {
    view.set_camera_capture_state(MediaCaptureState::None);
    view.set_microphone_capture_state(MediaCaptureState::None);
    view.set_display_capture_state(MediaCaptureState::None);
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
    let links = switch(app, links::TITLE, links::ABOUT, |s| s.clean_links, |s, on| s.clean_links = on);
    links.connect_active_notify(clone!(
        #[weak]
        app,
        move |_| app.reapply_filters()
    ));
    group.add(&links);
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, button, js, page, serve, until};

    /// What a page asks for is asked of the user, with the site and what it wants, and the page
    /// hears the answer. One that is remembered is not asked for again.
    #[test]
    #[ignore = "opens windows: scripts/headless.sh 60 cargo test pages_ask_before -- --ignored --nocapture"]
    fn pages_ask_before_they_use_anything() {
        let dir = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(dir.path()).await;
            app.web_settings.set_enable_mock_capture_devices(true);
            let (_server, base, _asked) = serve(|_, message| page(message, "<title>Page</title>"));
            let browser = app.front();
            let view = async |browser: &Rc<Browser>, path: &str| {
                browser.navigate(&format!("{base}{path}"));
                until("the page", || browser.current().is_some_and(|tab| tab.uri().ends_with(path) && tab.view().is_some_and(|v| !v.is_loading() && v.title().as_deref() == Some("Page")))).await;
                browser.current_view().unwrap()
            };
            let asked = |browser: &Rc<Browser>| browser.window.visible_dialog().and_downcast::<adw::AlertDialog>();
            // Starts something that asks, answers, and gives what the page hears.
            let answer = async |browser: &Rc<Browser>, view: &webkit6::WebView, ask: &str, question: &str, keep: Option<bool>, label: &str| {
                js(view, &format!("document.title = 'waiting'; ({ask}).then(said => document.title = 'heard ' + said, why => document.title = 'heard ' + why.name); 0")).await;
                until("the question", || asked(browser).is_some() && view.title().as_deref() == Some("waiting")).await;
                let dialog = asked(browser).unwrap();
                assert_eq!((dialog.heading().unwrap().as_str(), dialog.body().as_str()), ("Permission Request", question));
                let check = dialog.extra_child().and_downcast::<gtk::CheckButton>();
                assert_eq!(check.as_ref().map(|check| check.is_active()), keep);
                button(&dialog, label).unwrap().emit_clicked();
                until("the answer", || view.title().is_some_and(|title| title.starts_with("heard "))).await;
                println!("{question} {label}: {}", view.title().unwrap());
                view.title().unwrap()["heard ".len()..].to_string()
            };
            let notices = "Notification.requestPermission()";
            let one = view(&browser, "/one").await;
            let question = |what: &str| format!("{base} wants to {what}.");
            assert_eq!(answer(&browser, &one, notices, &question("show notifications"), Some(true), "Allow").await, "granted");
            assert_eq!(app.settings.borrow().permissions[&base]["notifications"], true);
            let place = "new Promise((_, no) => navigator.geolocation.getCurrentPosition(() => {}, why => no({ name: 'error ' + why.code })))";
            assert_eq!(answer(&browser, &one, place, &question("know your location"), Some(false), "Block").await, "error 1");
            assert!(!app.settings.borrow().permissions[&base].contains_key("location"), "only what is to be remembered is");
            // WebKit's made-up devices. The screen is asked for every time, whether calls are allowed or not.
            let camera = "navigator.mediaDevices.getUserMedia({ audio: true, video: true }).then(stream => (stream.getTracks().forEach(track => track.stop()), 'got ' + stream.getTracks().length))";
            assert_eq!(answer(&browser, &one, camera, &question("use your camera and microphone"), Some(false), "Allow").await, "got 2");
            assert_eq!(app.settings.borrow().permissions[&base].len(), 1, "it was for once");
            assert_eq!(answer(&browser, &one, "navigator.mediaDevices.getDisplayMedia({ video: true })", &question("capture your screen"), None, "Block").await, "NotAllowedError");
            // A private window neither knows what was answered nor keeps it.
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            let hidden = view(&private, "/two").await;
            assert_eq!(answer(&private, &hidden, place, &question("know your location"), None, "Block").await, "error 1");
            private.window.close();
        });
    }

    /// A tab shows that its page uses the camera or the microphone, wherever tabs are shown, and the
    /// panel behind the lock ends it.
    #[test]
    #[ignore = "opens windows: scripts/headless.sh 90 cargo test a_tab_shows_what -- --ignored --nocapture"]
    fn a_tab_shows_what_its_page_uses() {
        fn find<W: IsA<gtk::Widget>>(root: &gtk::Widget, wanted: &dyn Fn(&W) -> bool) -> Option<W> {
            if let Some(found) = root.downcast_ref::<W>().filter(|widget| widget.is_mapped() && wanted(widget)) {
                return Some(found.clone());
            }
            std::iter::successors(root.first_child(), |child| child.next_sibling()).find_map(|child| find(&child, wanted))
        }
        let dir = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let app = testing::app(dir.path()).await;
            app.web_settings.set_enable_mock_capture_devices(true);
            let (_server, base, _asked) = serve(|path, message| page(message, &format!("<title>Page {path}</title>")));
            let browser = app.front();
            for kind in ["camera", "microphone"] {
                app.change(|s| permissions::set(s, &base, kind, Some(true)));
            }
            let open = async |path: &str| {
                browser.open(&format!("{base}{path}"), true);
                until("the page", || browser.current_view().is_some_and(|view| view.title().is_some_and(|title| title == format!("Page {path}")))).await;
                browser.current().unwrap()
            };
            let icon = |tab: &crate::browser::Tab| tab.page.indicator_icon().and_then(|icon| IconExt::to_string(&icon)).map(String::from).unwrap_or_default();
            let begin = async |tab: &crate::browser::Tab, what: &str| {
                js(&tab.view().unwrap(), &format!("window.ended = 0; navigator.mediaDevices.getUserMedia({what}).then(stream => {{ window.stream = stream; stream.getTracks().forEach(track => track.onended = () => ended++) }}); 0")).await;
            };
            let first = open("/first").await;
            assert_eq!(icon(&first), "");
            begin(&first, "{ audio: true, video: true }").await;
            until("the camera shows", || icon(&first) == "camera-web-symbolic").await;
            assert_eq!(first.page.indicator_tooltip(), "Uses your camera and microphone");
            assert!(!first.page.is_indicator_activatable(), "a click on it does nothing by accident");
            testing::shot("in-use-tab").await;
            // Of a tab in the back too, and there apart from another that only listens.
            let second = open("/second").await;
            begin(&second, "{ audio: true }").await;
            until("the microphone shows", || icon(&second) == "audio-input-microphone-symbolic").await;
            assert_eq!((second.page.indicator_tooltip().as_str(), icon(&first).as_str()), ("Uses your microphone", "camera-web-symbolic"));
            // In the sidebar.
            app.change(|s| s.vertical_tabs = true);
            let window: gtk::Widget = browser.window.clone().upcast();
            let shown = |name: &str| find::<gtk::Image>(&window, &|image| image.has_css_class("in-use") && image.icon_name().as_deref() == Some(name)).is_some();
            until("the sidebar shows both", || shown("camera-web-symbolic") && shown("audio-input-microphone-symbolic")).await;
            testing::shot("in-use-sidebar").await;
            // Where there is only room for icons, in place of the sites'.
            app.change(|s| s.sidebar_collapsed = true);
            let alone = |name: &str| find::<gtk::Image>(&window, &|image| image.icon_name().as_deref() == Some(name) && image.parent().is_some_and(|row| row.has_css_class("recording"))).is_some();
            until("the narrow sidebar shows both", || alone("camera-web-symbolic") && alone("audio-input-microphone-symbolic")).await;
            testing::shot("in-use-narrow").await;
            app.change(|s| s.sidebar_collapsed = false);
            until("the wide one as before", || shown("camera-web-symbolic") && !alone("camera-web-symbolic")).await;
            let title = first.page.title();
            let pinned = || find::<gtk::Button>(&window, &|button| button.has_css_class("pinned-tab") && button.tooltip_text().as_deref() == Some(&format!("{title}\nUses your camera and microphone")));
            browser.tab_view().set_page_pinned(&first.page, true);
            until("the pinned tab shows it", || pinned().and_then(|button| button.child()).and_downcast::<gtk::Image>().and_then(|image| image.icon_name()).as_deref() == Some("camera-web-symbolic")).await;
            browser.tab_view().set_page_pinned(&first.page, false);
            app.change(|s| s.vertical_tabs = false);
            // In the overview, which is libadwaita's.
            let overview = find::<adw::TabOverview>(&window, &|_| true).unwrap();
            WidgetExt::activate_action(&browser.window, "win.tab-overview", None).unwrap();
            let grid = std::iter::successors(overview.first_child(), |child| child.next_sibling()).find(|child| child.has_css_class("overview")).unwrap();
            let marked = |name: &str| find::<gtk::Image>(&grid, &|image| image.gicon().and_then(|icon| IconExt::to_string(&icon)).as_deref() == Some(name)).is_some();
            until("the overview shows both", || overview.is_open() && marked("camera-web-symbolic") && marked("audio-input-microphone-symbolic")).await;
            testing::pause(700).await;
            testing::shot("in-use-overview").await;
            assert!(overview.is_open());
            overview.set_open(false);
            until("the overview closes", || !grid.is_mapped()).await;
            // Behind the lock.
            browser.show_tab(&first);
            let lock = find::<gtk::Entry>(&window, &|entry| entry.icon_name(gtk::EntryIconPosition::Primary).is_some()).unwrap();
            lock.emit_by_name::<()>("icon-press", &[&gtk::EntryIconPosition::Primary]);
            let said = |text: &str| find::<gtk::Label>(lock.upcast_ref(), &|label| label.label() == text).is_some();
            until("the panel says it", || said("Uses your camera and microphone")).await;
            testing::shot("in-use-panel").await;
            let stop = find::<gtk::Button>(lock.upcast_ref(), &|button| button.label().as_deref() == Some("Stop")).unwrap();
            stop.emit_clicked();
            until("the icon goes", || icon(&first).is_empty()).await;
            until("the panel closes", || !said("Uses your camera and microphone")).await;
            assert_eq!(js(&first.view().unwrap(), "ended + stream.getTracks().map(track => track.readyState).join()").await, "2ended,ended");
            assert_eq!(icon(&second), "audio-input-microphone-symbolic", "the other page goes on");
            assert_eq!(describe(&app.settings.borrow().permissions[&base]), "Camera allowed · Microphone allowed", "the answer stays");
            // And its page may ask again.
            begin(&first, "{ video: true }").await;
            until("the camera shows again", || icon(&first) == "camera-web-symbolic").await;
            assert_eq!(first.page.indicator_tooltip(), "Uses your camera");
        });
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
