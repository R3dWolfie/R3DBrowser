//! Extension management, also usable as a page in the settings window.
use crate::{
    app::App,
    extensions::{
        self,
        package::{self, Package, Source, Staged, strings},
    },
};
use adw::prelude::*;
use anyhow::{Context, Result};
use gtk::{gio, glib, glib::clone};
use std::rc::Rc;

fn description(p: &Package) -> String {
    let mut access = Vec::new();
    let mut limits = p.warnings.clone();
    let mut hosts = p.hosts.clone();
    hosts.extend(p.scripts.iter().flat_map(|script| script.allow.iter().cloned()));
    hosts.sort();
    hosts.dedup();
    if hosts.iter().any(|s| s == "<all_urls>" || s == "*://*/*")
        || (hosts.iter().any(|s| s == "http://*/*") && hosts.iter().any(|s| s == "https://*/*"))
    {
        access.push("read and change pages on all websites".to_owned());
    } else if !hosts.is_empty() {
        access.push(format!("read and change pages on {}", hosts.join(", ")));
    }
    for permission in strings(&p.manifest["permissions"]) {
        match permission {
            "browserSettings" => access.push("see your homepage".into()),
            "tabs" => access.push("see tab addresses and titles".into()),
            "storage" => access.push("save data on this device".into()),
            "activeTab" => access.push("use the current tab when clicked".into()),
            "cookies" => access.push("read and change cookies on allowed sites".into()),
            "notifications" => access.push("show notifications".into()),
            "alarms" => access.push("schedule alarms".into()),
            "scripting" => access.push("run scripts on allowed pages".into()),
            "declarativeNetRequest" => access.push("block network requests".into()),
            "webRequest" => access.push("observe requests on allowed sites".into()),
            "webRequestBlocking" => {} // The package warning explains the limit.
            "webNavigation" => access.push("follow navigation on allowed sites".into()),
            "contextMenus" | "menus" => access.push("add menu items on allowed sites".into()),
            s if !package::patterns(s).is_empty() => {}
            s => limits.push(format!("Needs the “{s}” permission, which is unavailable.")),
        }
    }
    let data = &p.manifest["browser_specific_settings"]["gecko"]["data_collection_permissions"];
    for item in strings(&data["required"]).filter(|s| *s != "none") {
        access.push(format!("collect and send {}", extensions::category(item)));
    }
    if p.manifest["background"]["service_worker"].is_string() {
        limits.push("Background scripts run in a page. Service worker features may not work.".into());
    }
    if p.manifest["optional_permissions"].is_array()
        || p.manifest["optional_host_permissions"].is_array()
        || data["optional"].is_array()
    {
        limits.push("Optional access needs your approval.".into());
    }
    limits.sort();
    limits.dedup();
    let mut lines = vec![if access.is_empty() {
        "No extra site access requested.".into()
    } else {
        format!("Can {}.", access.join(", "))
    }];
    lines.extend(limits);
    lines.join("\n")
}

fn refresh(app: &Rc<App>, list: &gtk::ListBox) {
    list.remove_all();
    let installed: Vec<_> = app.extensions.installed.borrow().values().cloned().collect();
    if installed.is_empty() {
        list.append(&adw::ActionRow::builder().title("No extensions installed").build());
    }
    for p in installed {
        let active = app.extensions.active.borrow().get(&p.id).cloned();
        let mut subtitle = description(&p);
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
                    let dialog = adw::AlertDialog::builder()
                        .heading(format!("Remove {}?", p.name))
                        .body("Its saved extension data will also be deleted.")
                        .build();
                    dialog.add_response("cancel", "Cancel");
                    dialog.add_response("remove", "Remove");
                    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
                    if dialog.choose_future(Some(&list)).await == "remove" {
                        if let Err(e) = extensions::remove(&app, &p.id).await {
                            app.toast(&e.to_string());
                        }
                        refresh(&app, &list);
                    }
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
    let source = if let Some(link) = link {
        package::download(&link).await?
    } else {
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
        Source::Path(file.path().context("Choose a local file")?)
    };
    let data = app.data_dir.clone();
    let staged = gio::spawn_blocking(move || Staged::prepare(&data, source))
        .await
        .map_err(|_| anyhow::anyhow!("Cannot open extension"))??;
    let p = &staged.package;
    let previous = app.extensions.installed.borrow().get(&p.id).cloned();
    let ask = previous.as_ref().is_none_or(|old| old.new_tab().is_none()) && p.new_tab().is_some();
    let id = p.id.clone();
    let (heading, button) = if let Some(old) = previous {
        (format!("Replace {} with {}?", old.name, p.name), "Replace")
    } else {
        (format!("Add {}?", p.name), "Add")
    };
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(format!(
            "{}\n\nOnly install extensions you trust. R3DBrowser does not verify signatures.",
            description(p)
        ))
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("install", button);
    dialog.set_response_appearance("install", adw::ResponseAppearance::Suggested);
    if list.root().is_some() && dialog.choose_future(Some(list)).await == "install" {
        extensions::install(app, staged).await?;
        let active = app.extensions.active.borrow().get(&id).cloned();
        if ask && let Some(rt) = active {
            offer_new_tab(app, list, &rt).await;
        }
        refresh(app, list);
    } else {
        gio::spawn_blocking(move || drop(staged)).await.ok();
    }
    Ok(())
}

pub fn page(app: &Rc<App>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder().title("Extensions").icon_name("application-x-addon-symbolic").build();
    let add_group = adw::PreferencesGroup::builder().title("Add an Extension").build();
    let installed = adw::PreferencesGroup::builder()
        .title("Installed Extensions")
        .description(
            "Reload open pages after changes. Extensions are off in private windows. Synced data stays on this device.",
        )
        .build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    installed.add(&list);
    let link = adw::EntryRow::builder().title("Link from addons.mozilla.org").build();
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

pub(crate) async fn offer_new_tab(app: &Rc<App>, parent: &impl IsA<gtk::Widget>, p: &Package) {
    if p.new_tab().is_none() {
        return;
    }
    let dialog = adw::AlertDialog::builder()
        .heading("Change New Tabs?")
        .body(format!("Use {} when you open a new tab? Private windows will keep their current page.", p.name))
        .close_response("keep")
        .default_response("keep")
        .build();
    dialog.add_response("keep", "Keep current page");
    dialog.add_response("use", "Use extension");
    if dialog.choose_future(Some(parent)).await == "use" && app.extensions.active.borrow().contains_key(&p.id) {
        app.change(|s| s.new_tab_extension = Some(p.id.clone()));
    }
}
