//! Extension management, also usable as a page in the settings window.
use crate::{
    app::App,
    extensions::{
        self,
        package::{self, Package, Source, Staged, strings},
        store::{self, Origin},
    },
};
use adw::prelude::*;
use anyhow::{Context, Result};
use gtk::{gio, glib, glib::clone};
use std::rc::Rc;

/// The sites an extension can reach, through its permissions or its page scripts.
fn sites(p: &Package) -> Vec<String> {
    let mut hosts = p.hosts.clone();
    hosts.extend(p.scripts.iter().flat_map(|script| script.allow.iter().cloned()));
    hosts.sort();
    hosts.dedup();
    hosts
}

fn data(p: &Package) -> &serde_json::Value {
    &p.manifest["browser_specific_settings"]["gecko"]["data_collection_permissions"]
}

fn access_to(hosts: &[String]) -> Option<String> {
    let has = |pattern: &str| hosts.iter().any(|s| s == pattern);
    if has("<all_urls>") || has("*://*/*") || (has("http://*/*") && has("https://*/*")) {
        return Some("Read and change pages on all websites".into());
    }
    // `https://*.example.org/*` -> `example.org`
    let mut names: Vec<_> = hosts
        .iter()
        .filter_map(|h| h.split_once("://")?.1.split('/').next())
        .map(|h| h.strip_prefix("*.").unwrap_or(h))
        .collect();
    names.sort();
    names.dedup();
    match names.len() {
        0 => None,
        1..=4 => Some(format!("Read and change pages on {}", names.join(", "))),
        n => Some(format!("Read and change pages on {}, and {} more sites", names[..3].join(", "), n - 3)),
    }
}

/// What a permission lets an extension do, as a line for a list.
fn ability(permission: &str) -> Option<&'static str> {
    Some(match permission {
        "browserSettings" => "See your homepage",
        "tabs" => "See tab addresses and titles",
        "storage" => "Save data on this device",
        "activeTab" => "Use the current tab when you click it",
        "cookies" => "Read and change cookies on the sites it has access to",
        "notifications" => "Show notifications",
        "alarms" => "Run at set times",
        "scripting" => "Run scripts on the pages it has access to",
        "declarativeNetRequest" => "Block network requests",
        "declarativeNetRequestWithHostAccess" => "Change requests to the sites it has access to",
        "webRequest" => "See requests on the sites it has access to",
        "webNavigation" => "See where you go on the sites it has access to",
        "contextMenus" | "menus" => "Add menu items",
        _ => return None,
    })
}

/// Permissions that change nothing here: not having them costs no feature, or the package's own
/// warnings already say what is missing.
const SILENT: &[&str] = &[
    "unlimitedStorage", "webRequestBlocking", "webRequestFilterResponse", "dns", "publicSuffix", "clipboardWrite",
    "offscreen", "idle", "geolocation", "declarativeNetRequestFeedback", "webRequestAuthProvider", "favicon", "mozillaAddons",
];

fn missing(permission: &str) -> &str {
    match permission {
        "theme" => "recolouring the browser's own windows",
        "downloads" | "downloads.open" => "saving files",
        "bookmarks" => "bookmarks",
        "history" => "browsing history",
        "sessions" => "closed tabs",
        "topSites" => "most visited sites",
        "nativeMessaging" => "programs on this computer",
        "privacy" => "the browser's privacy settings",
        "proxy" => "the browser's connection settings",
        "identity" => "signing in through the browser",
        "management" => "other extensions",
        "sidePanel" => "its side panel",
        "contextualIdentities" => "container tabs",
        "tabGroups" => "tab groups",
        "search" => "searching",
        "clipboardRead" => "reading the clipboard",
        other => other,
    }
}

/// What an extension may do, and what it cannot do here.
fn description(p: &Package) -> (Vec<String>, Vec<String>) {
    let mut access: Vec<String> = access_to(&sites(p)).into_iter().collect();
    let mut limits = p.warnings.clone();
    let mut lost = Vec::new();
    for permission in strings(&p.manifest["permissions"]).filter(|s| package::patterns(s).is_empty()) {
        match ability(permission) {
            Some(line) => access.push(line.into()),
            // A whole address that is not a web page's, such as `file:///*`.
            None if SILENT.contains(&permission) || permission.contains("://") => {}
            None => lost.push(missing(permission)),
        }
    }
    for item in strings(&data(p)["required"]).filter(|s| *s != "none") {
        access.push(format!("Collect and send {}", extensions::category(item)));
    }
    access.dedup();
    if !lost.is_empty() {
        limits.push(format!("Not available here: {}.", lost.join(", ")));
    }
    if p.manifest["background"]["service_worker"].is_string() {
        limits.push("It was made for Chrome, so some features may not work.".into());
    }
    (access, limits)
}

/// What the new version of an extension may do that the old one could not.
pub fn grown(old: &Package, new: &Package) -> Vec<String> {
    let had = sites(old);
    let hosts: Vec<_> = sites(new).into_iter().filter(|h| !Package::covers(&had, h)).collect();
    let mut more: Vec<String> = access_to(&hosts).into_iter().collect();
    let permissions = strings(&new.manifest["permissions"]).filter(|p| !old.has(p));
    more.extend(permissions.filter_map(ability).map(Into::into));
    let collected: Vec<_> = strings(&data(old)["required"]).collect();
    let items = strings(&data(new)["required"]).filter(|s| *s != "none" && !collected.contains(s));
    more.extend(items.map(|item| format!("Collect and send {}", extensions::category(item))));
    more
}

fn lines(into: &gtk::Box, texts: &[String], class: &str) {
    for text in texts {
        let line = gtk::Box::builder().spacing(8).css_classes([class]).build();
        line.append(&gtk::Label::builder().label("•").valign(gtk::Align::Start).build());
        line.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).hexpand(true).build());
        into.append(&line);
    }
}

/// What the user chose along with adding an extension.
#[derive(Default)]
pub struct Choices {
    pub search: bool,
    pub new_tab: bool,
    pub private: bool,
}

/// Asks whether to install a package, and does if so. This is the only question there is: what
/// an extension would change in the browser is part of it. Returns whether it was installed.
pub async fn offer(app: &Rc<App>, parent: &impl IsA<gtk::Widget>, staged: Staged, origin: Option<Origin>) -> Result<bool> {
    let p = &staged.package;
    let id = p.id.clone();
    let previous = app.extensions.installed.borrow().get(&id).cloned();
    let (heading, button) = match &previous {
        Some(old) if old.name == p.name => (format!("Replace {}?", p.name), "Replace"),
        Some(old) => (format!("Replace {} with {}?", old.name, p.name), "Replace"),
        None => (format!("Add {}?", p.name), "Add"),
    };
    let version = p.manifest["version"].as_str().unwrap_or_default();
    let from = match &origin {
        Some(origin) => format!("Version {version} from {}.", origin.store()),
        None => format!("Version {version} from a file. Only add files you trust: nobody has checked this one."),
    };
    let (access, limits) = description(p);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    if !limits.is_empty() {
        content.append(&gtk::Label::builder().label("Good to Know").xalign(0.0).css_classes(["heading"]).build());
        lines(&content, &limits, "warning");
    }
    let title = if access.is_empty() { "It needs no access to anything" } else { "It Can" };
    content.append(&gtk::Label::builder().label(title).xalign(0.0).margin_top(6).css_classes(["heading"]).build());
    lines(&content, &access, "body");

    let group = adw::PreferencesGroup::builder().margin_top(12).build();
    let row = |title: String, subtitle: &str, on: bool| {
        let row = adw::SwitchRow::builder().title(title).use_markup(false).subtitle(subtitle).active(on).build();
        group.add(&row);
        row
    };
    let settings = app.settings.borrow().clone();
    let engine = extensions::search::provider(p);
    let search = engine.filter(|e| e.1 != settings.search).map(|(name, _)| {
        let wants = p.manifest["chrome_settings_overrides"]["search_provider"]["is_default"] == true;
        let now = format!("Instead of {}", crate::urlbar::engine(&settings));
        row(format!("Search with {name}"), &now, wants && previous.is_none())
    });
    let new_tab = p.new_tab().filter(|_| settings.new_tab_extension.as_ref() != Some(&id)).map(|_| {
        row("Show it in new tabs".into(), "Instead of your most used sites", previous.as_ref().is_none_or(|old| old.new_tab().is_none()))
    });
    let private = p.works_in_private().then(|| {
        row("Also in private windows".into(), "Only what it adds to requests works there, such as signing in", settings.private_extensions.contains(&id))
    });
    if search.is_some() || new_tab.is_some() || private.is_some() {
        content.append(&group);
    }

    let scroll = gtk::ScrolledWindow::builder()
        .child(&content)
        .width_request(380)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(420)
        .build();
    let dialog = adw::AlertDialog::builder().heading(heading).body(from).extra_child(&scroll).close_response("cancel").build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("install", button);
    dialog.set_response_appearance("install", adw::ResponseAppearance::Suggested);
    if parent.root().is_none() || dialog.choose_future(Some(parent)).await != "install" {
        gio::spawn_blocking(move || drop(staged)).await.ok();
        return Ok(false);
    }
    let on = |row: Option<adw::SwitchRow>| row.is_some_and(|row| row.is_active());
    let choices = Choices { search: on(search), new_tab: on(new_tab), private: on(private) };
    extensions::install(app, staged).await?;
    extensions::store::settle(app, &id, origin, choices).await;
    Ok(true)
}

/// Asks about a new version that wants more access than the one installed.
pub async fn ask_more(parent: &gtk::Widget, new: &Package, more: &[String]) -> bool {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    lines(&content, more, "body");
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Update {}?", new.name))
        .body("The new version wants to do more than the one you have. It could also:")
        .extra_child(&content)
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Keep the Old One");
    dialog.add_response("install", "Update");
    dialog.choose_future(Some(parent)).await == "install"
}

/// Asks whether to remove an extension, and does if so.
pub async fn ask_remove(app: &Rc<App>, parent: &impl IsA<gtk::Widget>, p: &Package) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Remove {}?", p.name))
        .body("What it has saved will be deleted too.")
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("remove", "Remove");
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    if dialog.choose_future(Some(parent)).await == "remove"
        && let Err(e) = extensions::remove(app, &p.id).await
    {
        app.toast(&e.to_string());
    }
}

fn refresh(app: &Rc<App>, list: &gtk::ListBox) {
    list.remove_all();
    let installed: Vec<_> = app.extensions.installed.borrow().values().cloned().collect();
    if installed.is_empty() {
        list.append(&adw::ActionRow::builder().title("No extensions installed").build());
    }
    for p in installed {
        let active = app.extensions.active.borrow().get(&p.id).cloned();
        let (access, limits) = description(&p);
        let mut subtitle = if access.is_empty() { "No access to anything".into() } else { access.join(". ") + "." };
        limits.iter().for_each(|limit| subtitle += &format!("\n{limit}"));
        if active.as_ref().is_some_and(|rt| rt.filter_failed()) {
            subtitle.push_str("\nWebKit could not apply the network rules.");
        }
        let row = adw::ActionRow::builder()
            .title(format!("{}  ·  {}", p.name, p.manifest["version"].as_str().unwrap_or("")))
            .use_markup(false)
            .subtitle(subtitle)
            .build();
        let toggle = gtk::Switch::builder()
            .valign(gtk::Align::Center)
            .active(active.is_some())
            .tooltip_text("Enable extension")
            .build();
        toggle.connect_active_notify(clone!(
            #[weak]
            app,
            #[weak]
            list,
            #[weak]
            p,
            move |switch| {
                let on = switch.is_active();
                glib::spawn_future_local(async move {
                    extensions::enable(&app, &p.id, on).await;
                    extensions::store::reach(&app, &p.id);
                    refresh(&app, &list);
                });
            }
        ));
        if p.options().is_some() {
            let options = gtk::Button::builder()
                .icon_name("preferences-system-symbolic")
                .valign(gtk::Align::Center)
                .tooltip_text("Options")
                .sensitive(active.is_some())
                .css_classes(["flat"])
                .build();
            options.connect_clicked(clone!(
                #[weak]
                app,
                #[weak]
                p,
                move |options| {
                    let rt = app.extensions.active.borrow().get(&p.id).cloned();
                    if let Some(rt) = rt
                        && let Err(error) = rt.options_page(&app, options)
                    {
                        app.toast(&error.to_string());
                    }
                }
            ));
            row.add_suffix(&options);
        }
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text("Remove")
            .css_classes(["flat"])
            .build();
        remove.connect_clicked(clone!(
            #[weak]
            app,
            #[weak]
            list,
            #[weak]
            p,
            move |_| {
                glib::spawn_future_local(async move {
                    ask_remove(&app, &list, &p).await;
                    refresh(&app, &list);
                });
            }
        ));
        row.add_suffix(&remove);
        row.add_suffix(&toggle);
        list.append(&row);
        if let Some(rt) = active.as_ref() {
            access_controls(app, list, rt);
        }
    }
}

pub(crate) fn site_dialog(name: &str) -> (adw::AlertDialog, gtk::Entry) {
    let entry = gtk::Entry::builder().placeholder_text("https://example.org").build();
    let dialog = adw::AlertDialog::builder()
        .heading("Allow a Site")
        .body(format!("Enter a site that {name} requested access to. Access applies to the whole site."))
        .extra_child(&entry)
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("next", "Continue");
    (dialog, entry)
}

fn access_controls(app: &Rc<App>, list: &gtk::ListBox, rt: &Rc<extensions::Runtime>) {
    if rt.new_tab().is_some() {
        let chosen = app.settings.borrow().new_tab_extension.as_ref() == Some(&rt.id);
        let choice = adw::SwitchRow::builder()
            .title(format!("Use {} for new tabs", rt.name))
            .use_markup(false)
            .active(chosen)
            .build();
        choice.connect_active_notify(clone!(
            #[weak]
            app,
            #[weak]
            rt,
            #[weak]
            list,
            move |row| {
                app.change(|s| s.new_tab_extension = row.is_active().then(|| rt.id.clone()));
                refresh(&app, &list);
            }
        ));
        list.append(&choice);
    }
    if rt.works_in_private() {
        let private = adw::SwitchRow::builder()
            .title(format!("Use {} in private windows", rt.name))
            .subtitle("Only what it adds to requests works there, such as signing in")
            .use_markup(false)
            .active(app.settings.borrow().private_extensions.contains(&rt.id))
            .build();
        private.connect_active_notify(clone!(
            #[weak]
            app,
            #[weak]
            rt,
            move |row| {
                app.change(|s| {
                    if row.is_active() {
                        s.private_extensions.insert(rt.id.clone());
                    } else {
                        s.private_extensions.remove(&rt.id);
                    }
                })
            }
        ));
        list.append(&private);
    }
    let sites = strings(&rt.manifest["optional_host_permissions"])
        .chain(strings(&rt.manifest["optional_permissions"]))
        .any(|k| !package::patterns(k).is_empty());
    let grants = app.settings.borrow().extension_grants.get(&rt.id).cloned().unwrap_or_default();
    if !sites && grants.is_empty() {
        return;
    }
    let access = adw::ActionRow::builder().title("Optional access").use_markup(false).build();
    if sites {
        let site = gtk::Button::builder().label("Allow a site…").valign(gtk::Align::Center).build();
        site.connect_clicked(clone!(
            #[weak]
            app,
            #[weak]
            list,
            #[weak]
            rt,
            move |_| {
                glib::spawn_future_local(async move {
                    let (dialog, entry) = site_dialog(&rt.name);
                    if dialog.choose_future(Some(&list)).await == "next" {
                        let address = entry.text();
                        match rt.grant_site(&app, &list, address.trim()).await {
                            Ok(true) => refresh(&app, &list),
                            Ok(false) => (),
                            Err(e) => {
                                let error = adw::AlertDialog::builder()
                                    .heading("Could Not Allow Site")
                                    .body(e.to_string())
                                    .build();
                                error.add_response("ok", "OK");
                                error.present(Some(&list));
                            }
                        }
                    }
                });
            }
        ));
        access.add_suffix(&site);
    }
    if !grants.is_empty() {
        access.set_subtitle(
            &grants
                .iter()
                .map(|s| s.strip_prefix("data:").map(extensions::category).unwrap_or_else(|| s.clone()))
                .collect::<Vec<_>>()
                .join(", "),
        );
        let reset = gtk::Button::builder()
            .label("Reset")
            .tooltip_text("Remove optional permissions and restart the extension")
            .valign(gtk::Align::Center)
            .build();
        reset.connect_clicked(clone!(
            #[weak]
            app,
            #[weak]
            list,
            #[weak]
            rt,
            move |_| {
                glib::spawn_future_local(async move {
                    rt.reset_access(&app).await;
                    refresh(&app, &list);
                });
            }
        ));
        access.add_suffix(&reset);
    }
    list.append(&access);
}

async fn add(app: &Rc<App>, list: &gtk::ListBox, link: Option<String>, folder: bool) -> Result<()> {
    if let Some(link) = link {
        let place = store::place(&link).context("Use the link of an extension's page on addons.mozilla.org or the Chrome Web Store")?;
        if store::add(app, list.upcast_ref(), &place).await? {
            refresh(app, list);
        }
        return Ok(());
    }
    let dialog = gtk::FileDialog::builder()
        .title(if folder { "Choose Extension Folder" } else { "Choose ZIP, XPI or CRX" })
        .build();
    let window = list.root().and_then(|r| r.downcast::<gtk::Window>().ok());
    let file = if folder {
        dialog.select_folder_future(window.as_ref()).await
    } else {
        dialog.open_future(window.as_ref()).await
    };
    let Ok(file) = file else { return Ok(()) };
    let source = Source::Path(file.path().context("Choose a local file")?);
    let data = app.data_dir.clone();
    let staged = gio::spawn_blocking(move || Staged::prepare(&data, source))
        .await
        .map_err(|_| anyhow::anyhow!("Cannot open extension"))??;
    if offer(app, list, staged, None).await? {
        refresh(app, list);
    }
    Ok(())
}

pub fn page(app: &Rc<App>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder().title("Extensions").icon_name("application-x-addon-symbolic").build();
    let add_group = adw::PreferencesGroup::builder().title("Add an Extension").build();
    let installed = adw::PreferencesGroup::builder()
        .title("Installed Extensions")
        .description(
            "Extensions are off in private windows. Those from a store are kept up to date. Synced data stays on this device.",
        )
        .build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    installed.add(&list);
    let link = adw::EntryRow::builder().title("Link from addons.mozilla.org or the Chrome Web Store").build();
    let add_button = gtk::Button::builder().label("Add").valign(gtk::Align::Center).sensitive(false).build();
    link.connect_changed(clone!(
        #[weak]
        add_button,
        move |entry| add_button.set_sensitive(!entry.text().trim().is_empty())
    ));
    link.add_suffix(&add_button);
    let local =
        adw::ActionRow::builder().title("From this device").subtitle("ZIP, XPI, CRX or an unpacked folder").build();
    let file = gtk::Button::builder().label("File…").valign(gtk::Align::Center).build();
    let folder = gtk::Button::builder().label("Folder…").valign(gtk::Align::Center).build();
    local.add_suffix(&file);
    local.add_suffix(&folder);
    for (button, online, dir) in [(&file, false, false), (&folder, false, true), (&add_button, true, false)] {
        button.connect_clicked(clone!(
            #[weak]
            app,
            #[weak]
            list,
            #[weak]
            link,
            #[weak]
            add_group,
            move |_| {
                let url = online.then(|| link.text().to_string());
                add_group.set_sensitive(false);
                glib::spawn_future_local(async move {
                    if let Err(e) = add(&app, &list, url, dir).await {
                        let dialog = adw::AlertDialog::builder()
                            .heading("Could Not Add Extension")
                            .body(format!("{e:#}"))
                            .build();
                        dialog.add_response("ok", "OK");
                        if list.root().is_some() {
                            dialog.present(Some(&list));
                        }
                    }
                    add_group.set_sensitive(true);
                });
            }
        ));
    }
    add_group.add(&local);
    add_group.add(&link);
    page.add(&add_group);
    page.add(&installed);
    refresh(app, &list);
    page
}
