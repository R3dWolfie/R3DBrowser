//! Extension management: a page of the settings.
use super::dialogs::{offer, say_not_added, site_dialog};
use super::{Host, Place};
use adw::prelude::*;
use anyhow::{Context, Result};
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::extensions::access::description;
use r3dbrowser_core::extensions::package::{self, Source, Staged, strings};
use r3dbrowser_core::extensions::permissions::category_name;
use r3dbrowser_core::extensions::{self, Runtime, store};
use std::rc::Rc;

fn over(widget: &impl IsA<gtk::Widget>) -> Place {
    Some(widget.clone().upcast())
}

fn refresh<H: Host>(app: &Rc<H>, list: &gtk::ListBox) {
    list.remove_all();
    let installed: Vec<_> = app.extensions().installed.borrow().values().cloned().collect();
    if installed.is_empty() {
        list.append(&adw::ActionRow::builder().title("No extensions installed").build());
    }
    for p in installed {
        let active = app.extensions().active.borrow().get(&p.id).cloned();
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
                    let rt = app.extensions().active.borrow().get(&p.id).cloned();
                    if let Some(rt) = rt
                        && let Err(error) = app.show_options(&rt, Some(&over(options)))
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
                    app.ask_remove(&over(&list), &p).await;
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

fn access_controls<H: Host>(app: &Rc<H>, list: &gtk::ListBox, rt: &Rc<Runtime<H>>) {
    if rt.new_tab().is_some() {
        let chosen = app.settings().new_tab_extension.as_ref() == Some(&rt.id);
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
            .active(app.settings().private_extensions.contains(&rt.id))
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
    let grants = app.settings().extension_grants.get(&rt.id).cloned().unwrap_or_default();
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
                        match rt.grant_site(&app, &over(&list), address.trim()).await {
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
                .map(|s| s.strip_prefix("data:").map(category_name).unwrap_or_else(|| s.clone()))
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

async fn add<H: Host>(app: &Rc<H>, list: &gtk::ListBox, link: Option<String>, folder: bool) -> Result<()> {
    if let Some(link) = link {
        let place = store::place::<H>(&link).context("Use the link of an extension's page on addons.mozilla.org or the Chrome Web Store")?;
        if store::add(app, &over(list), &place).await? {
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
    let data = app.data_dir().to_path_buf();
    let staged = gio::spawn_blocking(move || Staged::prepare(&data, source))
        .await
        .map_err(|_| anyhow::anyhow!("Cannot open extension"))??;
    if offer(app, &over(list), staged, None).await? {
        refresh(app, list);
    }
    Ok(())
}

pub fn page<H: Host>(app: &Rc<H>) -> adw::PreferencesPage {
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
                        if list.root().is_some() {
                            say_not_added(&over(&list), &format!("{e:#}")).await;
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
