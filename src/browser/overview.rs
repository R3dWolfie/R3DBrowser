//! The tab overview: libadwaita's grid of the tabs of the workspace on screen, to pick one from.
//! It is around everything else in the window, and has no tab view while it is closed, so it
//! holds no thumbnail widgets then.
use super::{Browser, Tab};
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use std::rc::Rc;

/// Marks what stands in for the page of a sleeping tab.
const CARD: &str = "sleeping-card";

/// What a sleeping tab shows in the overview: its icon and title. It has no page to take a
/// picture of, and is not woken for one.
fn card(tab: &Tab) -> gtk::Widget {
    let icon = gtk::Image::builder().pixel_size(192).build();
    if let Some(picture) = tab.page.icon() {
        icon.set_from_gicon(&picture);
    }
    let title = gtk::Label::builder()
        .label(tab.page.title())
        .wrap(true)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .justify(gtk::Justification::Center)
        .max_width_chars(20)
        .build();
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(48)
        .valign(gtk::Align::Center)
        .halign(gtk::Align::Center)
        .build();
    card.append(&icon);
    card.append(&title);
    adw::Bin::builder().child(&card).css_classes([CARD]).build().upcast()
}

impl Browser {
    pub(super) fn connect_overview(self: &Rc<Self>) {
        let overview = &self.ui.overview;
        overview.connect_create_tab(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or_panic]
            move |_| {
                this.new_tab();
                this.tab_view().selected_page().expect("a new tab is in front")
            }
        ));
        // libadwaita has no signal for the overview having closed: `open` changes as it starts to.
        // Its grid goes off screen when it is done, and until then the overview needs the tabs.
        let Some(grid) = self.overview_grid() else { return };
        grid.connect_unmap(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                // Once libadwaita is done with closing it.
                glib::idle_add_local_once(move || this.overview_closed());
            }
        ));
    }

    /// Opens the overview of the tabs of this workspace, or closes it.
    pub fn toggle_overview(self: &Rc<Self>) {
        let overview = &self.ui.overview;
        if overview.is_open() {
            return overview.set_open(false);
        }
        let view = self.tab_view();
        match overview.view() {
            // Still closing over another workspace's tabs.
            Some(old) if old != view && self.overview_grid().is_some_and(|grid| grid.is_mapped()) => return,
            Some(old) if old == view => {}
            _ => overview.set_view(Some(&view)),
        }
        self.clear_selection();
        self.ui.urlbar.reset();
        for tab in self.pages() {
            let asleep = self.tab_info(&tab.page).asleep && tab.bin.child().is_none();
            if asleep {
                tab.bin.set_child(Some(&card(&tab)));
            }
            // A page is drawn for its picture the first time; after that the tab view draws it
            // again only if it was on screen since. Drawing wakes the page's process for a frame,
            // so not every tab every time. A card is drawn each time: its tab may have slept since.
            if asleep || !tab.pictured.replace(true) {
                tab.page.invalidate_thumbnail();
            }
        }
        overview.set_open(true);
    }

    /// The part of the overview that shows the tabs. It is on screen while the overview is open,
    /// opening or closing.
    fn overview_grid(&self) -> Option<gtk::Widget> {
        std::iter::successors(self.ui.overview.first_child(), |c| c.next_sibling()).find(|c| c.has_css_class("overview"))
    }

    /// Closes the overview at once, as far as this window goes: the workspace under it changes.
    pub(super) fn leave_overview(&self) {
        if self.ui.overview.is_open() {
            self.ui.overview.set_open(false);
        }
    }

    /// The overview has closed: it lets go of the tabs, and with them of its thumbnails.
    fn overview_closed(&self) {
        let overview = &self.ui.overview;
        if overview.is_open() {
            return; // Opened again meanwhile.
        }
        overview.set_view(None::<&adw::TabView>);
        for tab in self.tabs.borrow().iter() {
            if tab.bin.child().is_some_and(|child| child.has_css_class(CARD)) {
                tab.bin.set_child(gtk::Widget::NONE);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn overview(&self) -> &adw::TabOverview {
        &self.ui.overview
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, page, pause, serve, until};
    use webkit6::prelude::*;

    /// The cards of the overview: each tab's widget there, by the tab's title.
    fn thumbnails(browser: &Browser) -> Vec<(String, gtk::Widget)> {
        let mut found = vec![];
        let mut stack = vec![browser.overview().clone().upcast::<gtk::Widget>()];
        while let Some(widget) = stack.pop() {
            if widget.css_name() == "tabthumbnail" {
                let page: Option<adw::TabPage> = widget.property("page");
                found.extend(page.map(|page| (page.title().to_string(), widget)));
            } else if widget.css_name() != "tabview" {
                stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    }

    fn act(browser: &Browser, action: &str) {
        gtk::gio::prelude::ActionGroupExt::activate_action(&browser.window, action, None);
    }

    async fn open(browser: &Rc<Browser>, base: &str, name: &str) -> Rc<Tab> {
        browser.open(&format!("{base}/{name}"), true);
        let view = browser.current_view().unwrap();
        until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == format!("Tab {name}"))).await;
        browser.current().unwrap()
    }

    const PAGE: &str = "<!doctype html><title>Tab NAME</title><body style='background:linear-gradient(#335,#a44);color:white;font:60px sans-serif'>NAME";

    #[gtk::test]
    #[ignore]
    fn the_overview_opens_and_picks_a_tab() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve(|path, message| page(message, &PAGE.replace("NAME", &path[1..])));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.close(&browser.pages()[0]);
            open(&browser, &base, "a").await;
            open(&browser, &base, "b").await;
            let c = open(&browser, &base, "c").await;
            // Two that sleep: one that was never opened, and one that was.
            let d = browser.add_tab(&format!("{base}/d"), "Tab d", None);
            let e = open(&browser, &base, "e").await;
            browser.select(&c);
            browser.sleep(&e);
            let overview = browser.overview().clone();
            assert!(overview.view().is_none() && thumbnails(&browser).is_empty(), "a closed overview holds the tabs");
            assert_eq!(app.keys("tab-overview"), ["<Ctrl><Shift>a"]);
            let loads = requests.borrow().len();

            act(&browser, "tab-overview");
            assert!(overview.is_open() && overview.view() == Some(browser.tab_view()));
            let names = |browser: &Browser| thumbnails(browser).into_iter().map(|t| t.0).collect::<Vec<_>>().join(",");
            assert_eq!(names(&browser), "Tab a,Tab b,Tab c,Tab d,Tab e");
            // The sleeping ones show a card and go on sleeping.
            let carded = |tab: &Tab| tab.bin.child().is_some_and(|child| child.has_css_class(CARD));
            assert!(carded(&d) && carded(&e) && !carded(&c));
            pause(1200).await;
            assert!(d.view().is_none() && e.view().is_none());
            assert_eq!(requests.borrow().len(), loads, "the overview loaded a page");
            testing::shot("overview").await;
            if std::env::var("SHOTS").is_ok() {
                // Opened anew, so that the cards are drawn in the other colours.
                for (scheme, name) in [(crate::settings::Scheme::Light, Some("overview-light")), (crate::settings::Scheme::Dark, None)] {
                    act(&browser, "tab-overview");
                    until("the tabs to be let go", || overview.view().is_none()).await;
                    app.change(|s| s.scheme = scheme);
                    act(&browser, "tab-overview");
                    pause(1200).await;
                    if let Some(name) = name {
                        testing::shot(name).await;
                    }
                }
            }

            // A click on a card goes to its tab, which wakes.
            let card = thumbnails(&browser).into_iter().find(|t| t.0 == "Tab d").unwrap().1;
            testing::Input::new().click(&card, 1, &[]);
            until("the tab that was picked", || browser.current().is_some_and(|t| Rc::ptr_eq(&t, &d))).await;
            until("the overview to close", || !overview.is_open()).await;
            let view = d.view().expect("the tab picked wakes");
            until("its page", || !view.is_loading() && view.title().is_some_and(|t| t == "Tab d")).await;
            assert_eq!(requests.borrow().len(), loads + 1);
            // Closed, it lets go of the tabs and their thumbnails, and the cards are gone.
            until("the overview to let go of the tabs", || overview.view().is_none()).await;
            assert!(thumbnails(&browser).is_empty());
            assert!(!carded(&d) && e.bin.child().is_none() && e.view().is_none());

            // Its button for a new tab, and its search.
            act(&browser, "tab-overview");
            until("the overview", || overview.is_open() && thumbnails(&browser).len() == 5).await;
            let new_tab = thumbnails(&browser)[0].1.root().and_then(|root| {
                let mut stack = vec![root.upcast::<gtk::Widget>()];
                std::iter::from_fn(move || {
                    let widget = stack.pop()?;
                    stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                    Some(widget)
                })
                .find(|w| w.has_css_class("pill") && w.has_css_class("new-tab-button"))
            });
            new_tab.and_downcast::<gtk::Button>().expect("the overview's button for a new tab").emit_clicked();
            until("a new tab in front", || browser.current().is_some_and(|t| t.uri().is_empty()) && !overview.is_open()).await;
            assert_eq!(browser.pages().len(), 6);
            // The command closes it too.
            until("the tabs to be let go", || overview.view().is_none()).await;
            act(&browser, "tab-overview");
            assert!(overview.is_open());
            act(&browser, "tab-overview");
            assert!(!overview.is_open());

            // It shows the tabs of the workspace on screen only.
            until("the tabs to be let go", || overview.view().is_none()).await;
            let work = app.workspaces.add("Work").unwrap().id;
            browser.show_workspace(work);
            act(&browser, "tab-overview");
            assert_eq!(names(&browser), "New Tab");
            // Leaving the workspace closes it.
            browser.show_workspace(crate::workspaces::HOME);
            assert!(!overview.is_open());
        });
    }

    /// What the overview costs with twenty loaded tabs. Prints; `scripts/headless.sh` draws in
    /// software, so the pictures are in this process's memory, which a graphics card would hold.
    #[gtk::test]
    #[ignore]
    fn overview_memory_with_twenty_tabs() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| page(message, &PAGE.replace("NAME", &path[1..])));
        // This process's own memory and what it shares with the pages' processes, and the whole
        // browser, in MB.
        async fn resident() -> [i64; 3] {
            let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            let of = |name: &str| {
                let line = status.lines().find(|l| l.starts_with(name)).unwrap_or_default().to_string();
                line.split_whitespace().nth(1).and_then(|kb| kb.parse::<i64>().ok()).unwrap_or(0) / 1024
            };
            let all = gtk::gio::spawn_blocking(crate::tasks::used).await.unwrap_or(0);
            [of("RssAnon:"), of("RssShmem:"), (all >> 20) as i64]
        }
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            // Awake for as long as this takes.
            app.change(|s| s.sleep_minutes = 0);
            browser.close(&browser.pages()[0]);
            for i in 0..20 {
                open(&browser, &base, &format!("{i}")).await;
            }
            let settle = async |milliseconds: u64| {
                pause(milliseconds).await;
                crate::footprint::give_back().await;
                pause(500).await;
                resident().await
            };
            let before = settle(15000).await;
            let mut report = format!("MB [own, shared with pages, whole browser], 20 tabs awake: {before:?} before");
            let more = |now: [i64; 3]| [now[0] - before[0], now[1] - before[1], now[2] - before[2]];
            for round in 1..=3 {
                act(&browser, "tab-overview");
                until("the overview", || thumbnails(&browser).len() == 20).await;
                let open = settle(4000).await;
                act(&browser, "tab-overview");
                until("the overview to let go of the tabs", || browser.overview().view().is_none()).await;
                let closed = settle(4000).await;
                let later = settle(15000).await;
                report += &format!("\nround {round}: open +{:?}, closed +{:?}, 20 s later +{:?}", more(open), more(closed), more(later));
            }
            println!("{report}");
            assert!(thumbnails(&browser).is_empty());
        });
    }
}
