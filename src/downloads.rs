//! Follows what WebKit downloads. The list and its button are shared (widgets/src/downloads.rs).
use crate::browser::Browser;
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gio, glib};
pub use r3dbrowser_widgets::downloads::{Downloads, State, format_size};
use std::path::PathBuf;
use std::rc::Rc;
use webkit6::{Download, DownloadError};

pub type Button = r3dbrowser_widgets::downloads::Button<Browser>;

impl r3dbrowser_widgets::downloads::Host for Browser {
    fn downloads(&self) -> &Rc<Downloads> {
        &self.app.downloads
    }

    fn is_private(&self) -> bool {
        self.private
    }

    fn window(&self) -> gtk::Window {
        self.window.clone().upcast()
    }

    fn folder(&self) -> PathBuf {
        crate::preferences::download_folder(&self.app.settings.borrow())
    }

    fn fetch(self: &Rc<Self>, uri: &str) {
        self.session.download_uri(uri);
    }
}

/// Follows a download that WebKit has started in a window.
pub fn start(browser: &Rc<Browser>, download: &Download) {
    let downloads = browser.app.downloads.clone();
    let item = downloads.add(browser, &download.request().and_then(|r| r.uri()).unwrap_or_default());
    let running = download.clone();
    item.set_cancel(move || running.cancel());

    download.connect_decide_destination(clone!(
        #[weak]
        browser,
        #[upgrade_or]
        false,
        move |download, suggested| {
            crate::preferences::decide_destination(&browser, download, suggested);
            true
        }
    ));
    download.connect_created_destination(clone!(
        #[weak]
        downloads,
        #[weak]
        item,
        move |_, path| {
            item.path.replace(path.into());
            downloads.changed(true);
        }
    ));
    download.connect_response_notify(clone!(
        #[weak]
        item,
        move |download| item.total.set(download.response().map_or(0, |r| r.content_length()))
    ));
    download.connect_received_data(clone!(
        #[weak]
        item,
        move |download, _| item.received.set(download.received_data_length())
    ));
    download.connect_failed(clone!(
        #[weak]
        item,
        move |_, error| {
            let cancelled = error.matches(DownloadError::CancelledByUser);
            item.state.replace(if cancelled { State::Cancelled } else { State::Failed(error.message().into()) });
        }
    ));
    download.connect_finished(clone!(
        #[weak]
        browser,
        #[weak]
        item,
        move |download| {
            let downloads = &browser.app.downloads;
            item.received.set(download.received_data_length());
            if item.active() {
                item.state.replace(State::Done);
                browser.toast(&format!("Downloaded {}", item.name()));
            } else {
                // WebKit leaves what it had received; half a file is of no use.
                let path = PathBuf::from(&*item.path.borrow());
                gio::spawn_blocking(move || std::fs::remove_file(path));
                if let State::Failed(error) = &*item.state.borrow() {
                    browser.toast(&format!("Download failed: {error}"));
                }
            }
            let state = item.state.borrow().clone();
            downloads.ended(&item, state);
        }
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    #[ignore]
    fn real_downloads() {
        use crate::testing::{self, page, serve, until};
        let (data, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (_server, base, _) = serve(|path, message| {
            if path.starts_with("/file/") {
                message.response_headers().unwrap().append("Content-Disposition", "attachment");
                message.set_response(Some("application/octet-stream"), soup::MemoryUse::Copy, &[7; 5000]);
            } else {
                page(message, "<!doctype html><title>Files</title>");
            }
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            app.change(|s| s.download_dir = folder.path().to_string_lossy().into());
            let browser = app.front();
            let button = browser.downloads_button().unwrap();
            assert!(!button.root.is_visible(), "the button shows before there is a download");
            let done = |browser: &Rc<Browser>, count: usize| {
                let items = app.downloads.items(browser);
                items.len() == count && !items[0].active()
            };

            browser.navigate(&format!("{base}/file/report.pdf"));
            until("the download", || done(&browser, 1)).await;
            let item = app.downloads.items(&browser)[0].clone();
            assert_eq!((item.name().as_str(), item.received.get(), item.state.borrow().clone()), ("report.pdf", 5000, State::Done));
            assert_eq!(std::fs::read(folder.path().join("report.pdf")).unwrap(), [7; 5000]);
            assert_eq!(item.status(), "5.0 kB — 127.0.0.1");
            assert!(button.root.is_visible());
            assert_eq!(button.said(), ["5.0 kB — 127.0.0.1"], "the list says so too, though it was never opened");

            // The same name again gets a new file; the first is not overwritten.
            browser.navigate(&format!("{base}/file/report.pdf"));
            until("the second download", || done(&browser, 2)).await;
            assert!(folder.path().join("report (1).pdf").exists());

            // One that fails says so, and leaves no half file.
            browser.session.download_uri("http://127.0.0.1:9/gone.zip");
            until("the failed download", || done(&browser, 3)).await;
            let failed = app.downloads.items(&browser)[0].clone();
            assert!(matches!(&*failed.state.borrow(), State::Failed(_)), "{:?}", failed.state.borrow());
            assert!(failed.status().starts_with("Failed — "));
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);

            // One that is cancelled, here while the server keeps silent.
            let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            browser.session.download_uri(&format!("http://{}/never.bin", silent.local_addr().unwrap()));
            until("the slow download to start", || app.downloads.items(&browser).len() == 4).await;
            let slow = app.downloads.items(&browser)[0].clone();
            assert!(slow.active() && button.root.has_css_class("downloading"));
            slow.cancel();
            until("the cancelled download", || *slow.state.borrow() == State::Cancelled).await;
            assert!(!button.root.has_css_class("downloading"));

            // A private window's download is its own, and is never written down.
            let private = browser.app.open_window(true);
            private.open("", true);
            private.window.present();
            private.navigate(&format!("{base}/file/secret.txt"));
            until("the private download", || done(&private, 1)).await;
            assert_eq!(app.downloads.items(&browser).len(), 4);
            assert!(private.downloads_button().unwrap().root.is_visible());
            let file = data.path().join("downloads.json");
            until("the list to be saved", || std::fs::read_to_string(&file).is_ok_and(|s| s.contains("never.bin"))).await;
            testing::pause(300).await;
            let saved = std::fs::read_to_string(&file).unwrap();
            assert!(saved.contains("report (1).pdf") && !saved.contains("secret"), "{saved}");
            assert_eq!(Downloads::load(&file).items(&browser).len(), 4);

            // The panel lists them, newest first, and can forget them.
            button.show();
            assert_eq!(button.listed().len(), 4);
            assert_eq!(button.listed()[3].name(), "report.pdf");
            app.downloads.remove(&item);
            assert_eq!(button.listed().len(), 3);
            assert!(folder.path().join("report.pdf").exists(), "removing from the list deleted the file");
            app.downloads.clear_finished(&browser);
            assert!(app.downloads.items(&browser).is_empty() && app.downloads.items(&private).len() == 1);
            assert_eq!(button.said(), ["No downloads"]);
            button.popover.popdown();
            until("the button to go", || !button.root.is_visible()).await;
            private.window.close();
            assert!(app.downloads.items(&browser).is_empty() && app.downloads.items(&private).is_empty());
        });
    }
}
