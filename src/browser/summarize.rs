//! Summarize with Kagi: Kagi's summary of a page, shown beside it. `src/summarize.rs` makes the
//! address and knows which pages Kagi can reach.
//!
//! Translating goes through Kagi's extension, which changes the page itself. Its version
//! 0.1.12 has no command for summaries, and a summary is a page of its own anyway, so this
//! opens kagi.com's summarizer in a tab. It uses the cookies of the tab it came from: the
//! window's, a container's, or a private window's own, where Kagi asks to sign in first.
use super::{Browser, Tab};
use crate::summarize;
use adw::prelude::*;
use std::rc::Rc;

/// A window narrower than this shows the summary in a tab of its own: two pages side by side
/// would both be too narrow to read.
const WIDE_ENOUGH: i32 = 1000;

impl Browser {
    /// Whether the page in front is one Kagi can summarize.
    pub(crate) fn can_summarize(&self) -> bool {
        self.current().is_some_and(|tab| summarize::public(&tab.uri()))
    }

    /// Summarizes the page in front: the Summarize with Kagi command.
    pub fn summarize_page(self: &Rc<Self>) {
        if let Some(tab) = self.current() {
            self.summarize(&tab, &tab.uri());
        }
    }

    /// Opens Kagi's summary of `page` next to `tab`: beside it in a split view, so the page
    /// stays readable, or in the next tab when the window is narrow or the tab is in a split
    /// view already.
    pub(super) fn summarize(self: &Rc<Self>, tab: &Rc<Tab>, page: &str) {
        let key_moments = self.app.settings.borrow().summary_key_moments;
        let Some(address) = summarize::address(page, key_moments) else {
            return self.toast("Kagi can only summarize public web pages");
        };
        let summary = self.add_tab(&address, "Kagi Summary", Some(&tab.page));
        let in_front = self.current().is_some_and(|current| Rc::ptr_eq(&current, tab));
        if in_front && self.split_side(tab).is_none() && self.window.width() >= WIDE_ENOUGH {
            self.split(tab, &summary);
        } else {
            self.ui.tab_view.set_selected_page(&summary.page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Scheme;
    use crate::testing::{self, page, pause, serve, shot, until};
    use gtk::{gio, glib};

    const ARTICLE: &str = "https://example.org/wolves?in=winter";
    /// What Kagi would show, about. Nothing in this test reaches kagi.com or any other site.
    const STAND_IN: &str = "<title>Kagi Summary</title><body style='font:16px sans-serif;margin:40px;max-width:34em'>\
        <p style='color:#888'>A stand-in for kagi.com, for this test.</p><h2>Summary</h2>\
        <p>Wolves travel far in winter. Packs hunt together and share what they catch, and the young learn by watching.</p></body>";

    /// `scripts/headless.sh 120 cargo test -- --ignored --exact browser::summarize::tests::the_summary_opens_beside_the_page`
    #[gtk::test]
    #[ignore]
    fn the_summary_opens_beside_the_page() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve(|path, message| match path {
            "/summarizer/" => page(message, STAND_IN),
            _ => page(message, "<title>An Article</title><body style='font:16px serif;margin:40px'><h1>Wolves in Winter</h1><p>A long article about wolves.</p></body>"),
        });
        // SAFETY: nothing else in this test reads or writes the environment at this point.
        unsafe { std::env::set_var("R3DBROWSER_SUMMARIZER", format!("{base}/summarizer/")) };
        let summary_of = |kind: &str| format!("{base}/summarizer/?url=https%3A%2F%2Fexample.org%2Fwolves%3Fin%3Dwinter&summary={kind}");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.open(&format!("{base}/article"), true);
            let article = browser.current().unwrap();
            until("the article to load", || article.page.title() == "An Article").await;

            // A page on this computer is not Kagi's to fetch: the command is not offered and does nothing.
            assert!(!browser.can_summarize());
            browser.ui.menu.popup();
            assert!(!crate::menu::entries(&browser.ui.menu).iter().any(|entry| entry.0 == "Summarize with Kagi"));
            browser.ui.menu.popdown();
            let shortcut = app.keys("summarize-kagi");
            assert_eq!(shortcut, ["<Ctrl><Alt>k"]);
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "summarize-kagi", None);
            pause(300).await;
            assert_eq!(browser.pages().len(), 2, "a summary of a local page was asked for");
            assert!(!requests.borrow().iter().any(|path| path == "/summarizer/"));

            // For a public page, the summary opens beside the page, which stays the one in front.
            browser.summarize(&article, ARTICLE);
            until("the summarizer to be asked", || requests.borrow().iter().any(|path| path == "/summarizer/")).await;
            let summary = browser.split_partner(&article).expect("no split view");
            until("the summary to load", || summary.page.title() == "Kagi Summary").await;
            assert_eq!(summary.uri(), summary_of("summary"));
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &article) && browser.split_side(&article) == Some(0));
            assert!(browser.on_screen(&summary) && browser.on_screen(&article));
            let at = |tab: &Rc<Tab>| browser.pages().iter().position(|t| Rc::ptr_eq(t, tab)).unwrap();
            assert_eq!(at(&summary), at(&article) + 1, "the summary is not next to its page");
            if std::env::var("SHOTS").is_ok() {
                pause(5200).await; // Until the words about the local page have gone.
                for (scheme, look) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
                    app.change(|s| s.scheme = scheme);
                    shot(&format!("summary-{look}")).await;
                }
            }

            // With the split view in use, another summary gets a tab of its own, next to the
            // page and in front. As key moments, if that is what the settings say.
            app.change(|s| s.summary_key_moments = true);
            browser.summarize(&article, ARTICLE);
            let second = browser.current().unwrap();
            assert!(!Rc::ptr_eq(&second, &article) && !Rc::ptr_eq(&second, &summary));
            assert_eq!(second.uri(), summary_of("takeaway"));
            assert!(browser.split_partner(&article).is_some_and(|p| Rc::ptr_eq(&p, &summary)), "the split view was changed");
            assert!(browser.split_side(&second).is_none());

            // In a narrow window there is no room for two pages: a tab of its own again.
            app.change(|s| {
                s.summary_key_moments = false;
                s.window_size = (700, 600);
            });
            let narrow = app.open_window(false);
            narrow.window.present();
            narrow.open(&format!("{base}/article"), true);
            let page = narrow.current().unwrap();
            until("the narrow window", || page.page.title() == "An Article" && narrow.window.width() > 0).await;
            assert!(narrow.window.width() < WIDE_ENOUGH, "{}", narrow.window.width());
            narrow.summarize(&page, ARTICLE);
            let summary = narrow.current().unwrap();
            assert!(!Rc::ptr_eq(&summary, &page) && summary.uri() == summary_of("summary") && narrow.split_side(&page).is_none());
            narrow.window.close();

            // A private window asks with its own cookies, in its own tabs.
            app.change(|s| s.window_size = (1200, 800));
            let private = app.open_window(true);
            private.window.present();
            private.open(&format!("{base}/article"), true);
            let page = private.current().unwrap();
            until("the private window", || page.page.title() == "An Article" && private.window.width() >= WIDE_ENOUGH).await;
            let before = browser.pages().len();
            private.summarize(&page, ARTICLE);
            let summary = private.split_partner(&page).expect("no split view in the private window");
            assert_eq!(summary.uri(), summary_of("summary"));
            until("the private summary to load", || summary.page.title() == "Kagi Summary").await;
            assert_eq!(browser.pages().len(), before, "the summary opened in another window");
            private.window.close();
        });
    }
}
