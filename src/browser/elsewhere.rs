//! Netflix and the like: what they show is locked in a way WebKit has no key for, so it plays
//! nothing here. And sites for calls, while those are off. The browser offers to open such a page in
//! another one that is installed.
use super::{Browser, Tab};
use crate::settings::{Elsewhere, Settings};
use adw::prelude::*;
use gtk::gio;
use gtk::glib::{self, clone};
use r3dbrowser_core::elsewhere::Why;
use std::rc::Rc;
use webkit6::LoadEvent;
use webkit6::prelude::*;

const PANEL: &str = "elsewhere";
/// Browsers that bring the key, by a part of their desktop entry's name, the preferred one first.
/// Chromium and those built on WebKit have none.
const WITH_KEY: [&str; 5] = ["firefox", "google-chrome", "brave", "vivaldi", "microsoft-edge"];

pub const CHOICES: &[(&str, Elsewhere)] = &[("Ask", Elsewhere::Ask), ("Open there at once", Elsewhere::Always), ("Do nothing", Elsewhere::Never)];

fn service(settings: &Settings, uri: &str) -> Option<(&'static str, Why)> {
    #[cfg(test)]
    if uri.contains("127.0.0.1") && uri.ends_with("/locked-film") {
        return Some(("Test TV", Why::Protected));
    }
    r3dbrowser_core::elsewhere::service(settings, uri)
}

fn other_browser() -> Option<gio::AppInfo> {
    let installed = gio::AppInfo::recommended_for_type("x-scheme-handler/https");
    let named = |part: &&str| installed.iter().find(|app| app.id().is_some_and(|id| id.to_lowercase().contains(part))).cloned();
    WITH_KEY.iter().find_map(named)
}

impl Browser {
    /// Follows a tab as pages arrive in it. A private window hands nothing to another program.
    pub(super) fn locked_page_arrived(self: &Rc<Self>, tab: &Rc<Tab>, event: LoadEvent) {
        if event != LoadEvent::Committed {
            return;
        }
        tab.close_panel(PANEL);
        let uri = tab.uri();
        let choice = self.app.settings.borrow().elsewhere;
        let found = service(&self.app.settings.borrow(), &uri);
        let Some((service, why)) = found.filter(|_| choice != Elsewhere::Never && !self.private && !tab.controlled()) else { return };
        let Some(other) = other_browser() else { return };
        if choice == Elsewhere::Always {
            if self.open_elsewhere(&other, &uri, service) {
                self.leave(tab);
            }
        } else if tab.offered_elsewhere.replace(service) != service {
            self.offer_elsewhere(tab, service, why, other);
        }
    }

    fn offer_elsewhere(self: &Rc<Self>, tab: &Rc<Tab>, service: &'static str, why: Why, other: gio::AppInfo) {
        let name = other.name();
        let open = |always: bool| -> Box<dyn Fn()> {
            let other = other.clone();
            Box::new(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move || {
                    if always {
                        this.app.change(|s| s.elsewhere = Elsewhere::Always);
                    }
                    if this.open_elsewhere(&other, &tab.uri(), service) && always {
                        this.leave(&tab);
                    }
                }
            ))
        };
        let text = match why {
            Why::Protected => format!("{service} plays only in browsers with a licence for its copy protection. {name} has one."),
            Why::Calls => format!("Calls in web pages do not work well here yet. {name} can make them."),
        };
        let label = format!("Open in {name}");
        tab.show_panel(PANEL, &format!("Open {service} in {name}?"), &text, vec![(&label, open(false)), ("Always", open(true))]);
    }

    fn open_elsewhere(&self, other: &gio::AppInfo, uri: &str, service: &str) -> bool {
        let opened = other.launch_uris(&[uri], gtk::gdk::Display::default().map(|d| d.app_launch_context()).as_ref());
        match &opened {
            Ok(()) => self.toast(&format!("{service} opened in {}", other.name())),
            Err(why) => self.toast(&format!("Could not start {}: {why}", other.name())),
        }
        opened.is_ok()
    }

    /// Back to where the page was opened from, or the tab goes, as it was for this page alone.
    fn leave(self: &Rc<Self>, tab: &Rc<Tab>) {
        match tab.view().filter(|view| view.can_go_back()) {
            Some(view) => view.go_back(),
            None => {
                if self.tab_view().n_pages() == 1 {
                    self.new_tab();
                }
                self.close_page(tab.page());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, button, page, pause, serve, until};

    /// Not Firefox itself but a program of its name, which writes down what it was asked to open.
    #[test]
    #[ignore = "opens windows: scripts/headless.sh 60 cargo test locked_pages -- --ignored"]
    fn locked_pages_open_in_another_browser() {
        let data = std::env::var("XDG_DATA_HOME").expect("run this through scripts/headless.sh");
        let asked = std::path::Path::new(&data).join("asked");
        let entries = std::path::Path::new(&data).join("applications");
        std::fs::create_dir_all(&entries).unwrap();
        let script = std::path::Path::new(&data).join("stand-in");
        std::fs::write(&script, format!("#!/bin/sh\necho \"$1\" >> '{}'\n", asked.display())).unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let entry = format!("[Desktop Entry]\nType=Application\nName=Stand-in\nExec={} %u\nMimeType=x-scheme-handler/https;\n", script.display());
        std::fs::write(entries.join("firefox.desktop"), entry).unwrap();
        std::fs::write(entries.join("mimeinfo.cache"), "[MIME Cache]\nx-scheme-handler/https=firefox.desktop;\n").unwrap();
        let opened = || std::fs::read_to_string(&asked).unwrap_or_default().lines().map(String::from).collect::<Vec<_>>();

        let dir = tempfile::tempdir().unwrap();
        gtk::glib::MainContext::default().block_on(async {
            let app = testing::app(dir.path()).await;
            assert_eq!(other_browser().expect("the stand-in is found").name(), "Stand-in");
            let (_server, base, _) = serve(|path, message| page(message, &format!("<title>{path}</title>")));
            let film = format!("{base}/locked-film");
            let browser = app.front();
            let go = async |to: &str| {
                browser.navigate(&format!("{base}{to}"));
                until("the page", || browser.current().is_some_and(|tab| tab.view().is_some_and(|v| !v.is_loading() && v.title().as_deref() == Some(to)))).await;
            };
            let offer = || button(&browser.window, "Open in Stand-in");
            go("/start").await;
            assert!(offer().is_none(), "other pages offer nothing");
            go("/locked-film").await;
            until("the offer", || offer().is_some()).await;
            testing::shot("elsewhere").await;
            offer().unwrap().emit_clicked();
            until("it opens there", || opened() == [film.clone()]).await;
            assert_eq!(browser.current().unwrap().uri(), film, "asked for once, this page stays");
            go("/start").await;
            go("/locked-film").await;
            pause(300).await;
            assert!(offer().is_none(), "one offer for each tab");

            // At once: the other browser has the page, and the tab is back where it was.
            app.change(|s| s.elsewhere = Elsewhere::Always);
            go("/start").await;
            browser.navigate(&film);
            until("it opens there again", || opened().len() == 2).await;
            until("the tab is back", || browser.current().is_some_and(|tab| tab.uri().ends_with("/start"))).await;
            // In a tab of its own, which goes.
            let tabs = browser.tab_view().n_pages();
            browser.open(&film, true);
            until("a third time", || opened().len() == 3).await;
            until("its tab is gone", || browser.tab_view().n_pages() == tabs).await;

            app.change(|s| s.elsewhere = Elsewhere::Never);
            go("/locked-film").await;
            let private = app.open_window(true);
            app.change(|s| s.elsewhere = Elsewhere::Always);
            private.window.present();
            private.open(&film, true);
            until("the private page", || private.current().is_some_and(|tab| tab.view().is_some_and(|v| v.title().as_deref() == Some("/locked-film")))).await;
            pause(300).await;
            assert_eq!(opened().len(), 3, "not when switched off, and nothing leaves a private window");
        });
    }
}
