//! The questions about an extension: whether to add it, what else it may do, and removing it.
use super::{Host, Place};
use adw::prelude::*;
use anyhow::Result;
use gtk::gio;
use r3dbrowser_core::extensions::access::{Choices, description};
use r3dbrowser_core::extensions::package::{Package, Staged};
use r3dbrowser_core::extensions::store::{self, Origin};
use r3dbrowser_core::extensions::{self, search};
use std::rc::Rc;

/// Shows a dialog and waits for the answer. A window of its own belongs to the browser's window used
/// last: it opens over that one, and cannot get lost behind it.
async fn answer(dialog: adw::AlertDialog, over: &Place) -> gtk::glib::GString {
    if over.is_none() {
        dialog.connect_root_notify(|dialog| {
            let app = gio::Application::default().and_downcast::<gtk::Application>();
            let window = dialog.root().and_downcast::<gtk::Window>();
            if let (Some(window), Some(browser)) = (window, app.and_then(|app| app.active_window())) {
                window.set_transient_for(Some(&browser));
                window.set_modal(true);
            }
        });
    }
    dialog.choose_future(over.as_ref()).await
}

fn lines(into: &gtk::Box, texts: &[String], class: &str) {
    for text in texts {
        let line = gtk::Box::builder().spacing(8).css_classes([class]).build();
        line.append(&gtk::Label::builder().label("•").valign(gtk::Align::Start).build());
        line.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).hexpand(true).build());
        into.append(&line);
    }
}

/// Asks whether to install a package, and does if so. This is the only question there is: what
/// an extension would change in the browser is part of it. Returns whether it was installed.
pub async fn offer<H: Host>(app: &Rc<H>, over: &Place, staged: Staged, origin: Option<Origin>) -> Result<bool> {
    let p = &staged.package;
    let id = p.id.clone();
    let previous = app.extensions().installed.borrow().get(&id).cloned();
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
    let settings = app.settings().clone();
    let engine = search::provider(p);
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
    // What it was asked from may have closed during the download.
    let gone = over.as_ref().is_some_and(|widget| widget.root().is_none());
    if gone || answer(dialog, over).await != "install" {
        gio::spawn_blocking(move || drop(staged)).await.ok();
        return Ok(false);
    }
    let on = |row: Option<adw::SwitchRow>| row.is_some_and(|row| row.is_active());
    let choices = Choices { search: on(search), new_tab: on(new_tab), private: on(private) };
    extensions::install(app, staged).await?;
    store::settle(app, &id, origin, choices).await;
    Ok(true)
}

/// Asks about a new version that wants more access than the one installed.
pub async fn ask_more(over: &Place, new: &Package, more: &[String]) -> bool {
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
    answer(dialog, over).await == "install"
}

/// Asks whether to remove an extension, and does if so.
pub async fn ask_remove<H: Host>(app: &Rc<H>, over: &Place, p: &Package) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Remove {}?", p.name))
        .body("What it has saved will be deleted too.")
        .close_response("cancel")
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("remove", "Remove");
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    if answer(dialog, over).await == "remove"
        && let Err(e) = extensions::remove(app, &p.id).await
    {
        app.toast(&e.to_string());
    }
}

pub fn site_dialog(name: &str) -> (adw::AlertDialog, gtk::Entry) {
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

/// Asks whether an extension may do what it did not when it was added.
pub async fn ask_access(over: &Place, name: &str, lines: &[String]) -> bool {
    let dialog = adw::AlertDialog::builder()
        .heading("Allow More Access?")
        .body(format!("{name} wants to do the following.\n\n{}", lines.join("\n")))
        .close_response("deny")
        .build();
    dialog.add_response("deny", "Deny");
    dialog.add_response("allow", "Allow");
    answer(dialog, over).await == "allow"
}

/// Tells why an extension was not added.
pub async fn say_not_added(over: &Place, why: &str) {
    let dialog = adw::AlertDialog::builder().heading("Could Not Add Extension").body(why).build();
    dialog.add_response("ok", "OK");
    answer(dialog, over).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::glib;
    use std::cell::Cell;
    use std::time::Duration;

    fn find(widget: &gtk::Widget) -> Option<adw::AlertDialog> {
        let itself = widget.downcast_ref::<adw::AlertDialog>().filter(|dialog| dialog.is_mapped()).cloned();
        itself.or_else(|| std::iter::successors(widget.first_child(), |child| child.next_sibling()).find_map(|child| find(&child)))
    }

    /// As on Windows, where nothing can be laid over a page.
    #[test]
    #[ignore]
    fn a_question_without_a_window_gets_its_own() {
        let app = adw::Application::builder().flags(gio::ApplicationFlags::NON_UNIQUE).build();
        app.register(gio::Cancellable::NONE).unwrap();
        let browser = adw::ApplicationWindow::builder().application(&app).default_width(600).default_height(400).build();
        browser.present();
        glib::MainContext::default().block_on(async {
            for response in ["allow", "deny"] {
                let done = Rc::new(Cell::new(None));
                let task = glib::spawn_future_local({
                    let done = done.clone();
                    async move { done.set(Some(ask_access(&None, "Probe", &["Show notifications".into()]).await)) }
                });
                let mut dialog = None;
                for _ in 0..100 {
                    glib::timeout_future(Duration::from_millis(50)).await;
                    dialog = gtk::Window::list_toplevels().iter().find_map(find);
                    if dialog.is_some() {
                        break;
                    }
                }
                let dialog = dialog.expect("the question is shown");
                let window = dialog.root().and_downcast::<gtk::Window>().unwrap();
                assert!(window.transient_for().as_ref() == Some(browser.upcast_ref()) && window.is_modal(), "it can get lost");
                assert!(dialog.body().contains("Probe wants to do the following.") && done.get().is_none());
                dialog.set_close_response(response);
                dialog.close();
                task.await.unwrap();
                assert_eq!(done.get(), Some(response == "allow"));
            }
        });
    }
}
