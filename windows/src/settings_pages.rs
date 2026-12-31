//! The pages of the settings that are this version's own: General, Appearance, Privacy & Ads,
//! Passwords & Autofill and About & Updates. Their groups are in the order of the Linux version,
//! and what both versions have alike is `widgets/src/prefs_groups.rs`.
use crate::privacy::{self, Clear};
use crate::settings::{Autoplay, Fingerprinting, Settings};
use crate::settings_window::{Prefs, choice, switch};
use crate::shared::Shared;
use crate::default_browser;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{glib, pango};
use r3dbrowser_core::filters::{LISTS, Lists, ago, valid_list};
use r3dbrowser_core::logins;
use r3dbrowser_core::permissions::describe;
use r3dbrowser_widgets::prefs::{self, Removable, group};
use r3dbrowser_widgets::prefs_groups as groups;
use r3dbrowser_widgets::themes;
use std::cell::{OnceCell, Ref};
use std::path::PathBuf;
use std::rc::Rc;

impl prefs::Host for Shared {
    fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    fn change(self: &Rc<Self>, edit: &dyn Fn(&mut Settings)) {
        Shared::change(self, |settings| edit(settings));
    }

    fn current_address(self: &Rc<Self>) -> Option<String> {
        Some(self.front()?.current()?.uri()).filter(|uri| uri.starts_with("http"))
    }

    fn download_folder(&self) -> PathBuf {
        self.download_dir()
    }

    fn theme_pictures(&self) -> PathBuf {
        self.data.join("themes")
    }
}

// ---- AI Agents ----

/// The page of the Linux version. How a terminal starts this browser is written as Windows reads it.
pub fn agents(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let program = std::env::current_exe().unwrap_or_default();
    groups::agents(&prefs.shared, &prefs.frame, &page, &format!("\"{}\"", program.display()));
    page
}

// ---- General ----

pub fn general(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let (host, frame) = (&prefs.shared, &prefs.frame);
    let page = adw::PreferencesPage::new();
    // Not for a copy that was only built or unpacked, which Windows does not know as a browser.
    if default_browser::can_be() {
        group(&page, "Default Browser", "").add(&default_browser_row(prefs));
    }
    groups::startup(host, &page);
    groups::homepage(host, frame, &page);
    groups::search(host, frame, &page);
    groups::downloads(host, frame, &page);
    if let Some(browser) = prefs.browser() {
        crate::page_settings::translation(&browser, &page);
    }
    groups::zoom(host, &page);
    crate::archive::setting(host, &groups::sleeping_tabs(host, &page));
    groups::never_sleep(host, frame, &page);
    groups::picture_in_picture(host, &page);
    crate::page_settings::gesture_rows(&groups::mouse_gestures(host, &page));
    page
}

/// Whether links from other programs open here. Windows lets no program make itself the default:
/// the button opens the page of its settings where the user does.
fn default_browser_row(prefs: &Rc<Prefs>) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    let button = gtk::Button::builder().label("Make Default").valign(gtk::Align::Center).css_classes(["suggested-action"]).build();
    let done = gtk::Image::builder().icon_name("object-select-symbolic").css_classes(["accent"]).build();
    row.add_suffix(&done);
    row.add_suffix(&button);
    let show = clone!(
        #[weak]
        row,
        #[weak]
        button,
        #[weak]
        done,
        move || {
            let is_default = default_browser::is();
            row.set_title(if is_default { "R3DBrowser is your default browser" } else { "R3DBrowser is not your default browser" });
            row.set_subtitle(if is_default { "Links in other programs open here" } else { "Links in other programs open somewhere else" });
            button.set_visible(!is_default);
            done.set_visible(is_default);
        }
    );
    show();
    button.connect_clicked(|_| default_browser::choose());
    // Back from Windows' settings, it may be one now.
    prefs.window.connect_is_active_notify(move |window| {
        if window.is_active() {
            show();
        }
    });
    row
}

// ---- Appearance ----

pub fn appearance(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let host = &prefs.shared;
    let page = adw::PreferencesPage::new();
    groups::theme(host, &page);
    themes::groups(host, &prefs.frame, &page);
    groups::dark_pages(host, &page);
    let layout = group(&page, "Layout", "");
    switch(&layout, "Vertical tabs", "Tabs in a list at the side instead of a strip on top", "vertical-tabs");
    layout.add(&prefs::switch(host, "Compact toolbar", "Smaller buttons and less space around them", |s| s.compact, |s, on| s.compact = on));
    groups::text_on_pages(host, &page, Some(r3dbrowser_core::reader::SIZES));
    page
}

// ---- Privacy & Ads ----

pub fn privacy(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let host = &prefs.shared;
    let page = adw::PreferencesPage::new();

    let blocker = group(&page, "Ad Blocker", "");
    switch(&blocker, "Block ads and trackers", "The lock in the address bar allows them on one site", "block-ads");
    filter_lists(prefs, &page, &blocker);

    let allowed = group(&page, "Sites Where Ads Are Allowed", "");
    Removable::new(
        &allowed,
        "None. The lock in the address bar allows ads on the site you are looking at.",
        clone!(
            #[weak]
            host,
            #[upgrade_or_default]
            move || host.store.unblocked().unwrap_or_default().into_iter().map(|site| (site.clone(), String::new(), site)).collect()
        ),
        clone!(
            #[weak]
            host,
            move |site| {
                let _ = host.store.set_unblocked(site, false);
            }
        ),
    );

    let cookies = group(&page, "Connections and Cookies", "");
    switch(&cookies, "HTTPS-only mode", "Loads the secure version of every site. Sites without one do not open; devices on your own network still do", "https-only");
    cookies.add(&prefs::switch(
        host,
        "Block cookies that follow you",
        "Cookies from other sites than the one you are on, which is how ads track you across the web",
        |s| s.block_third_party_cookies,
        |s, on| s.block_third_party_cookies = on,
    ));
    switch(&cookies, "Reject cookie pop-ups", "Answers no for you when a site asks about cookies. Allowing ads on a site turns this off there", "reject-cookies");
    // The window's action for it is a switch.
    let protection = [("Standard", Fingerprinting::Standard), ("Off", Fingerprinting::Off)];
    let now = protection.iter().position(|choice| choice.1 == host.settings.borrow().fingerprinting).unwrap_or_default();
    let about = "Sites get slightly different answers about your graphics, sound and screen, so they cannot recognise this computer. The lock in the address bar turns it off on one site";
    choice(&cookies, "Fingerprinting protection", about, &protection.map(|choice| choice.0), now, clone!(
        #[weak]
        prefs,
        move |at| {
            if prefs.shared.settings.borrow().fingerprinting != protection[at].1 {
                let _ = WidgetExt::activate_action(&prefs.window, "win.fingerprinting", None);
            }
        }
    ));

    let sites = group(&page, "Site Permissions", "Sites ask before they use your camera, microphone or location, or show notifications. Answers you asked to be remembered are listed here.");
    let rules = [("Allow all", Autoplay::Allow), ("Block audio", Autoplay::BlockAudio), ("Block all", Autoplay::BlockAll)];
    let now = rules.iter().position(|rule| rule.1 == host.settings.borrow().autoplay).unwrap_or(1);
    let about = "Video and sound that start by themselves. The lock in the address bar allows them on one site";
    choice(&sites, "Autoplay", about, &rules.map(|rule| rule.0), now, clone!(
        #[weak]
        prefs,
        move |at| {
            let _ = WidgetExt::activate_action(&prefs.window, "win.autoplay", Some(&format!("{:?}", rules[at].1).to_variant()));
        }
    ));
    let now = crate::calls::CHOICES.iter().position(|rule| rule.1 == host.settings.borrow().calls).unwrap_or_default();
    let about = "A site that has it can learn this computer's addresses, behind some VPNs too. The lock in the address bar allows them on one site";
    choice(&sites, "Calls in web pages (WebRTC)", about, &crate::calls::CHOICES.iter().map(|rule| rule.0).collect::<Vec<_>>(), now, clone!(
        #[weak]
        host,
        move |at| host.change(|s| s.calls = crate::calls::CHOICES[at].1)
    ));
    if let Some(browser) = prefs.browser() {
        sites.add(&crate::page_settings::other_browsers(&browser));
    }
    Removable::new(
        &sites,
        "No remembered answers",
        clone!(
            #[weak]
            host,
            #[upgrade_or_default]
            move || host.settings.borrow().permissions.iter().map(|(origin, site)| (logins::site(origin), describe(site), origin.clone())).collect()
        ),
        clone!(
            #[weak]
            host,
            move |origin| host.change(|s| {
                s.permissions.remove(origin);
            })
        ),
    );

    // A private window has no containers; the settings are of the windows that have.
    if let Some(browser) = prefs.shared.front() {
        page.add(&crate::containers::settings_group(&browser, &prefs.window));
    }
    clear_data(prefs, &page);
    page
}

// ---- Apps ----

pub fn apps(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    if let Some(browser) = prefs.shared.front() {
        page.add(&crate::apps::settings_group(&browser, &prefs.window));
    }
    page
}

/// The lists the ad blocker uses, and when they were last fetched.
fn filter_lists(prefs: &Rc<Prefs>, page: &adw::PreferencesPage, blocker: &adw::PreferencesGroup) {
    let host = &prefs.shared;
    let updated = adw::ActionRow::builder().title("Filters").build();
    let update = gtk::Button::builder().label("Update Now").valign(gtk::Align::Center).build();
    updated.add_suffix(&update);
    blocker.add(&updated);

    let lists = group(page, "Filter Lists", "Changes are downloaded at once.");
    let add_list = adw::EntryRow::builder().title("Add a list by its address").show_apply_button(true).input_purpose(gtk::InputPurpose::Url).build();
    // After anything about the lists changes: download, then show how it went.
    let own: Rc<OnceCell<Rc<Removable>>> = Rc::default();
    let show_state = clone!(
        #[weak]
        host,
        #[weak]
        updated,
        #[strong]
        own,
        move || {
            let age = host.blocker.get().and_then(|blocker| blocker.updated()).and_then(|at| at.elapsed().ok());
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
        prefs,
        #[weak]
        update,
        #[strong]
        show_state,
        move || {
            // They are WebKit's to compile, which starts with the first page, or here. Until then
            // what was chosen waits in the settings.
            let Some(blocker) = prefs.browser().and_then(|browser| {
                browser.engine();
                browser.blocker.get().cloned()
            }) else {
                return;
            };
            update.set_sensitive(false);
            update.set_label("Updating…");
            let (show_state, lists) = (show_state.clone(), Lists::of(&prefs.shared.settings.borrow()));
            blocker.renew(lists, clone!(
                #[weak]
                prefs,
                move |went| {
                    update.set_sensitive(true);
                    update.set_label("Update Now");
                    show_state();
                    let failed = prefs.shared.blocker.get().map_or(0, |blocker| blocker.failed.borrow().len());
                    match went {
                        Ok(()) if failed > 0 => prefs.frame.toast(&format!("Ad blocker updated, but {failed} of your own lists could not be used")),
                        Ok(()) => prefs.frame.toast("Ad blocker is ready"),
                        Err(why) => prefs.frame.toast(&format!("Could not update the ad blocker: {why}")),
                    }
                }
            ));
        }
    );
    update.connect_clicked({
        let refetch = refetch.clone();
        move |_| refetch()
    });

    for (name, what, url) in LISTS {
        let row = adw::SwitchRow::builder().title(*name).subtitle(*what).active(!host.settings.borrow().disabled_lists.contains(*url)).build();
        let refetch = refetch.clone();
        row.connect_active_notify(clone!(
            #[weak]
            host,
            move |row| {
                host.change(|s| {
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
            host,
            #[upgrade_or_default]
            move || {
                let failed = host.blocker.get().map(|blocker| blocker.failed.borrow().clone()).unwrap_or_default();
                let why = |url: &String| failed.iter().find(|f| f.0 == *url).map_or("Your own list".into(), |f| format!("Not in use: {}", f.1));
                host.settings.borrow().custom_lists.iter().map(|url| (url.clone(), why(url), url.clone())).collect()
            }
        ),
        {
            let (host, refetch) = (Rc::downgrade(host), refetch.clone());
            move |url| {
                if let Some(host) = host.upgrade() {
                    host.change(|s| s.custom_lists.retain(|l| l != url));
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
            let known = LISTS.iter().any(|l| l.2 == url) || prefs.shared.settings.borrow().custom_lists.contains(&url);
            if !valid_list(&url) {
                add.add_css_class("error");
                prefs.frame.toast("A list address starts with https:// and ends in a file, such as …/filters.txt");
            } else if known {
                prefs.frame.toast("That list is here already");
            } else {
                add.remove_css_class("error");
                add.set_text("");
                prefs.shared.change(|s| s.custom_lists.push(url));
                own.get().inspect(|own| own.refresh());
                refetch();
            }
        }
    ));
    lists.add(&add_list);
}

fn clear_data(prefs: &Rc<Prefs>, page: &adw::PreferencesPage) {
    let group = group(page, "Clear Browsing Data", "");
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
                prefs.frame.toast("Nothing is switched on to clear");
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
                        let Some(browser) = prefs.browser() else { return };
                        match privacy::clear(&browser, what) {
                            Ok(()) => prefs.frame.toast("Browsing data cleared"),
                            Err(e) => prefs.frame.toast(&format!("Could not clear everything: {e:#}")),
                        }
                    }
                ),
            );
            dialog.present(Some(&prefs.window));
        }
    ));
}

// ---- Passwords and About ----

/// The logins have a window of their own here, with their settings.
pub fn about(prefs: &Rc<Prefs>) -> adw::PreferencesPage {
    let host = &prefs.shared;
    let page = adw::PreferencesPage::new();
    let top = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(12).margin_bottom(6).build();
    top.append(&gtk::Image::builder().paintable(&host.logo).pixel_size(112).build());
    top.append(&gtk::Label::builder().label("R3DBrowser").css_classes(["title-1"]).margin_top(8).build());
    top.append(&gtk::Label::builder().label(concat!("Version ", env!("CARGO_PKG_VERSION"))).selectable(true).css_classes(["dim-label"]).build());
    top.append(&gtk::Label::builder().label("A fast, light web browser. WebKit inside, never Chromium.").wrap(true).ellipsize(pango::EllipsizeMode::None).build());
    group(&page, "", "").add(&top);

    let updates = group(&page, "Updates", "");
    switch(&updates, "Update automatically", "A new version is installed when you close the browser", "auto-update");
    let check = adw::ActionRow::builder().title("Check for updates now").activatable(true).build();
    check.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    check.connect_activated(clone!(
        #[weak]
        prefs,
        move |_| {
            let _ = WidgetExt::activate_action(&prefs.window, "win.check-for-updates", None);
        }
    ));
    updates.add(&check);
    groups::crash_reports(host, &page);
    page
}
