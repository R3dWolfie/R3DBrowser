//! Reader view: an article alone, in R3D colours.
//!
//! Mozilla's Readability (`src/readability/`) reads the article out of a copy of the page, in a
//! script world of its own. It is shown in a second view in front of the page, which stays as it
//! is underneath: closing reader view is taking the second view away. The article is whatever the
//! page says it is, so the second view runs no scripts and decides nothing about the browser.
use super::{Browser, Tab};
use crate::settings::Settings;
pub use r3dbrowser_core::reader::SIZES;
use r3dbrowser_core::reader::{Article, STEP, WORLD, article_script, document, readerable_script, style};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{
    NavigationPolicyDecision, NavigationType, PolicyDecisionType, UserContentInjectedFrames, UserContentManager, UserStyleLevel,
    UserStyleSheet, WebView,
};

/// The widget in front of the page is found again by this name.
const NAME: &str = "reader";

fn restyle(view: &WebView, settings: &Settings) {
    let Some(content) = view.user_content_manager() else { return };
    let css = style(settings, adw::StyleManager::default().is_dark());
    content.remove_all_style_sheets();
    content.add_style_sheet(&UserStyleSheet::new(&css, UserContentInjectedFrames::AllFrames, UserStyleLevel::User, &[], &[]));
}

pub(super) use r3dbrowser_widgets::icons::reader_button as button;

impl Tab {
    /// The view that shows the article, while reader view is open.
    pub(crate) fn reader(&self) -> Option<WebView> {
        let covering = self.covering.borrow();
        covering.as_ref().filter(|w| w.widget_name() == NAME)?.last_child()?.downcast().ok()
    }
}

impl Browser {
    /// The page of `tab` has gone, and with it what was known about it.
    pub(super) fn reader_left(&self, tab: &Tab) {
        tab.readerable.set(None);
        self.close_reader(tab);
    }

    /// Finds out whether the page in front looks like an article, once for each page. A tab in
    /// the background is asked when it comes to the front.
    pub(super) fn look_for_article(self: &Rc<Self>, tab: &Rc<Tab>) {
        let Some(view) = tab.view().filter(|v| !v.is_loading()) else { return };
        let uri = tab.uri();
        let front = self.current().is_some_and(|t| t.id == tab.id);
        if !front || tab.readerable.get().is_some() || tab.controlled() || tab.failed.borrow().is_some() || !uri.starts_with("http") {
            return;
        }
        tab.readerable.set(Some(false));
        let (this, tab) = (Rc::downgrade(self), Rc::downgrade(tab));
        glib::spawn_future_local(async move {
            let found = view.evaluate_javascript_future(&readerable_script(), Some(WORLD), None).await;
            let (Some(this), Some(tab)) = (this.upgrade(), tab.upgrade()) else { return };
            // Only if the page asked is the one still there.
            if tab.view().as_ref() == Some(&view) && tab.uri() == uri && tab.readerable.get() == Some(false) {
                tab.readerable.set(Some(found.is_ok_and(|v| v.to_boolean())));
                this.refresh();
            }
        });
    }

    /// The reader button of the toolbar, for the tab in front.
    pub(super) fn show_reader_button(&self, tab: &Tab, button: &gtk::Button) {
        let open = tab.reader().is_some();
        button.set_visible(open || tab.readerable.get() == Some(true));
        button.set_css_classes(if open { &["flat", "accent"] } else { &["flat"] });
        button.set_tooltip_text(Some(if open { "Close reader view" } else { "Reader view" }));
    }

    /// Opens reader view on the page in front, or closes it.
    pub fn toggle_reader(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        if self.close_reader(&tab) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            if !this.open_reader(&tab).await {
                this.toast("No article found on this page");
            }
        });
    }

    /// Returns whether the page had an article to show.
    pub(super) async fn open_reader(self: &Rc<Self>, tab: &Rc<Tab>) -> bool {
        let Some(view) = tab.view().filter(|_| tab.failed.borrow().is_none() && !tab.controlled()) else { return false };
        let uri = tab.uri();
        let found = view.evaluate_javascript_future(&article_script(), Some(WORLD), None).await;
        let Some(article) = found.ok().and_then(|v| serde_json::from_str::<Article>(&v.to_str()).ok()) else { return false };
        // The page may have gone while it was read, or the command may have been given twice.
        if tab.view().as_ref() != Some(&view) || tab.uri() != uri || tab.reader().is_some() {
            return true;
        }
        self.show_article(tab, &view, &uri, &article);
        true
    }

    fn show_article(self: &Rc<Self>, tab: &Rc<Tab>, page: &WebView, uri: &str, article: &Article) {
        // Scripts in the markup never run, here or by a policy the article cannot change. The
        // browser's own questions to the view still do, which tests use.
        let settings = webkit6::Settings::builder()
            .enable_javascript_markup(false)
            .enable_developer_extras(false)
            .javascript_can_open_windows_automatically(false)
            .enable_webgl(false)
            .build();
        // In the page's process and its session: a private window's article leaves as little
        // behind as its page, and a second process is not started for it.
        let reader = WebView::builder().related_view(page).user_content_manager(&UserContentManager::new()).settings(&settings).vexpand(true).build();
        if adw::StyleManager::default().is_dark() {
            reader.set_background_color(&gdk::RGBA::new(0.07, 0.06, 0.06, 1.0));
        }
        restyle(&reader, &self.app.settings.borrow());
        // The article's address is the base, so that its pictures are asked for as its page
        // asked for them.
        let loaded = Rc::new(Cell::new(false));
        reader.connect_decide_policy(clone!(
            #[weak]
            tab,
            #[upgrade_or]
            false,
            move |reader, decision, kind| {
                let Some(action) = decision.downcast_ref::<NavigationPolicyDecision>().and_then(|d| d.navigation_action()) else {
                    return false;
                };
                let clicked = action.navigation_type() == NavigationType::LinkClicked;
                if kind == PolicyDecisionType::NavigationAction && !clicked && !loaded.replace(true) {
                    return false; // The article itself, once.
                }
                decision.ignore();
                let target = action.request().and_then(|r| r.uri()).unwrap_or_default();
                // Only a link that was clicked leads anywhere: an article cannot send its reader away.
                let (Some(this), true) = (tab.owner(), clicked) else { return true };
                let here = reader.uri().unwrap_or_default();
                if target.split('#').next() == here.split('#').next() {
                    // A footnote or a heading of this article. Scrolling needs no script.
                    if let Some(place) = target.split_once('#').map(|t| t.1) {
                        let script = format!("document.getElementById(decodeURIComponent({place:?}))?.scrollIntoView()");
                        reader.evaluate_javascript(&script, Some(WORLD), None, gtk::gio::Cancellable::NONE, |_| {});
                    }
                    return true;
                }
                let held = |key: gdk::ModifierType| action.modifiers() & key.bits() != 0;
                let aside = action.mouse_button() == gdk::BUTTON_MIDDLE || held(gdk::ModifierType::CONTROL_MASK) || kind != PolicyDecisionType::NavigationAction;
                if aside {
                    this.open(&target, held(gdk::ModifierType::SHIFT_MASK));
                } else if let Some(page) = tab.view() {
                    // Opens as a link of the page would; reader view closes when the next page arrives.
                    page.load_uri(&target);
                }
                true
            }
        ));
        reader.connect_context_menu(|_, menu, _| {
            use webkit6::ContextMenuAction as Stock;
            // Nothing that opens a window of WebKit's own, or that reloads a page made here.
            const KEPT: &[Stock] = &[Stock::CopyLinkToClipboard, Stock::CopyImageToClipboard, Stock::CopyImageUrlToClipboard, Stock::Copy, Stock::SelectAll];
            for item in menu.items() {
                if !KEPT.contains(&item.stock_action()) {
                    menu.remove(&item);
                }
            }
            menu.n_items() == 0
        });
        reader.connect_mouse_target_changed(clone!(
            #[weak]
            tab,
            move |_, target, _| {
                if let Some(this) = tab.owner() {
                    let link = target.link_uri();
                    this.ui.link.set_visible(link.is_some());
                    this.ui.link.set_text(&link.unwrap_or_default());
                }
            }
        ));
        // The scheme can change while the article is open.
        let dark = adw::StyleManager::default().connect_dark_notify(clone!(
            #[weak]
            tab,
            #[weak]
            reader,
            move |_| {
                if let Some(this) = tab.owner() {
                    restyle(&reader, &this.app.settings.borrow());
                }
            }
        ));
        let dark = RefCell::new(Some(dark));
        reader.connect_destroy(move |_| {
            if let Some(dark) = dark.take() {
                adw::StyleManager::default().disconnect(dark);
            }
        });
        reader.load_html(&document(article), Some(uri));

        let bar = gtk::Box::builder().spacing(4).css_classes(["reader-bar"]).build();
        bar.append(&gtk::Label::builder().label("Reader View").xalign(0.0).hexpand(true).css_classes(["heading"]).build());
        for (label, tip, up) in [("A−", "Smaller text", false), ("A+", "Larger text", true)] {
            let size = gtk::Button::builder().label(label).tooltip_text(tip).css_classes(["flat"]).build();
            size.connect_clicked(clone!(
                #[weak]
                tab,
                move |_| {
                    if let Some(this) = tab.owner() {
                        this.reader_text_size(up);
                    }
                }
            ));
            bar.append(&size);
        }
        let close = super::button("window-close-symbolic", "Close reader view");
        close.connect_clicked(clone!(
            #[weak]
            tab,
            move |_| {
                if let Some(this) = tab.owner() {
                    this.close_reader(&tab);
                }
            }
        ));
        bar.append(&close);
        let pane = gtk::Box::builder().orientation(gtk::Orientation::Vertical).name(NAME).css_classes(["reader"]).build();
        pane.append(&bar);
        pane.append(&reader);
        tab.cover_with(Some(pane.upcast_ref()));
        reader.grab_focus();
        self.refresh();
    }

    /// Puts the page back in front, as it was. Returns whether reader view was open.
    pub(crate) fn close_reader(&self, tab: &Tab) -> bool {
        if tab.reader().is_none() {
            return false;
        }
        tab.cover_with(None);
        if let Some(view) = tab.view().filter(|_| self.current().is_some_and(|t| t.id == tab.id)) {
            view.grab_focus();
        }
        self.refresh();
        true
    }

    /// One step larger or smaller, for every article that is open and the ones to come.
    pub fn reader_text_size(&self, larger: bool) {
        self.app.change(|s| {
            let size = s.reader_text_size.clamp(SIZES.0, SIZES.1);
            s.reader_text_size = if larger { (size + STEP).min(SIZES.1) } else { (size - STEP.min(size)).max(SIZES.0) };
        });
    }

    /// Colours or text size have changed.
    pub(super) fn restyle_readers(&self) {
        let readers: Vec<_> = self.tabs.borrow().iter().filter_map(|t| t.reader()).collect();
        for reader in readers {
            restyle(&reader, &self.app.settings.borrow());
        }
    }

    /// Back: out of reader view if it is open, otherwise to the page before.
    pub fn go_back(&self) {
        if !self.current().is_some_and(|tab| self.close_reader(&tab)) {
            self.with_view(|v| v.go_back());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{js, page, pause, serve, until};

    const ARTICLE: &str = r#"<!doctype html><html lang="en"><head><title>How Ducks Sleep - The Pond</title>
<meta property="og:site_name" content="The Pond"><meta name="author" content="Mallory Drake">
<script>window.alive = 1; addEventListener("load", () => scrollTo(0, 600));</script></head>
<body><nav><a href="/">Home</a> <a href="/about">About</a></nav>
<article><h1>How Ducks Sleep</h1>
<p>Ducks sleep with one eye open, and the half of the brain behind it awake. PARAGRAPH</p>
<p><img src="/duck.png" alt="A duck" onerror="document.documentElement.dataset.ran = 'img'"> PARAGRAPH</p>
<p>Read <a id="next" href="/next">the next part</a>, or <a id="evil" href="javascript:document.documentElement.dataset.ran='link'">this</a>. PARAGRAPH</p>
<p>PARAGRAPH</p><p>PARAGRAPH</p><p>PARAGRAPH</p>
<script>document.documentElement.dataset.ran = 'script'</script>
</article><footer style="height:3000px">Footer</footer></body></html>"#;

    /// Waits until `script` gives `wanted` in `view`.
    async fn becomes(view: &WebView, script: &str, wanted: &str) {
        let mut last = String::new();
        for _ in 0..100 {
            last = js(view, script).await;
            if last == wanted {
                return;
            }
            pause(50).await;
        }
        panic!("{script} stayed {last}, not {wanted}");
    }

    fn article() -> String {
        let filler = "The ducks at the end of a row keep the eye that faces away from the others open, and turn round now and then to rest the other half. ".repeat(4);
        ARTICLE.replace("PARAGRAPH", &filler)
    }

    #[gtk::test]
    #[ignore]
    fn reader_view_shows_the_article_and_back_returns_to_the_page() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve(|path, message| match path {
            "/plain" => page(message, "<!doctype html><title>Plain</title><body><input></body>"),
            "/next" => page(message, "<!doctype html><title>Next</title><p>Next."),
            // No such picture: its "onerror" would run, if anything did.
            "/duck.png" => message.set_status(404, None),
            _ => page(message, &article()),
        });
        let hits = |path: &str| requests.borrow().iter().filter(|r| *r == path).count();
        glib::MainContext::default().block_on(async {
            let app = crate::testing::app(data.path()).await;
            let browser = app.front();
            let button = browser.ui.reader.clone();

            // A page that is no article has no button, and the command says why nothing happens.
            browser.open(&format!("{base}/plain"), true);
            let plain = browser.current().unwrap();
            until("the plain page to be looked at", || plain.readerable.get() == Some(false) && !plain.view().unwrap().is_loading()).await;
            pause(200).await;
            assert!(!button.is_visible(), "a page without an article offers reader view");
            assert!(!browser.open_reader(&plain).await && plain.reader().is_none());

            // A tab that loads in the background is not looked at until it comes to the front.
            let uri = format!("{base}/article");
            let tab = browser.add_tab(&uri, "", None);
            browser.wake(&tab);
            let view = tab.view().unwrap();
            until("the article to load", || !view.is_loading() && view.title().is_some()).await;
            pause(300).await;
            assert_eq!(tab.readerable.get(), None, "a background tab was looked at");
            browser.select(&tab);
            until("the article to be found", || tab.readerable.get() == Some(true)).await;
            assert!(button.is_visible(), "an article offers no reader view");
            // What every page in front pays for the button.
            let started = std::time::Instant::now();
            view.evaluate_javascript_future(&readerable_script(), Some(WORLD), None).await.unwrap();
            println!("looking for an article took {:?}", started.elapsed());
            becomes(&view, "String(scrollY)", "600").await;

            // Open it as the button does.
            gtk::prelude::WidgetExt::activate_action(&browser.window, "win.reader-view", None).unwrap();
            until("reader view", || tab.reader().is_some()).await;
            let reader = tab.reader().unwrap();
            until("the article in reader view", || !reader.is_loading() && reader.title().is_some()).await;
            assert_eq!(js(&reader, "document.querySelector('h1').textContent").await, "How Ducks Sleep - The Pond");
            assert_eq!(js(&reader, "document.querySelector('.site').textContent").await, "The Pond");
            assert_eq!(js(&reader, "document.querySelector('.about').textContent").await, "Mallory Drake · 3 min read");
            let text = js(&reader, "document.querySelector('article').textContent").await;
            assert!(text.contains("one eye open") && !text.contains("Footer") && !text.contains("About"), "{text}");
            // The address bar and the tab still name the real page.
            assert_eq!(tab.uri(), uri);
            assert_eq!(browser.urlbar().entry.text(), uri.trim_start_matches("http://"));
            assert!(button.has_css_class("accent"));

            // Pictures are fetched; nothing in the article runs.
            until("the article's picture to be asked for again", || hits("/duck.png") >= 2).await;
            pause(300).await;
            // Readability hands on what would run: the handler of the picture.
            let handed = view.evaluate_javascript_future(&article_script(), Some(WORLD), None).await.unwrap().to_str();
            assert!(handed.contains("onerror=") && !handed.contains("javascript:"), "the test lost its bait: {handed}");
            assert_eq!(js(&reader, "document.querySelector('img').src").await, format!("{base}/duck.png"));
            assert_eq!(js(&reader, "String(document.documentElement.dataset.ran)").await, "undefined", "a script ran in reader view");
            assert_eq!(js(&reader, "String(window.alive)").await, "undefined");

            // Text size: the button changes the setting, and the open article follows.
            let size = "String(Math.round(parseFloat(getComputedStyle(document.documentElement).fontSize) * 10))";
            assert_eq!(js(&reader, size).await, "180");
            crate::testing::button(&tab.cover, "A+").unwrap().emit_clicked();
            assert_eq!(app.settings.borrow().reader_text_size, 110);
            becomes(&reader, size, "198").await;
            crate::testing::button(&tab.cover, "A−").unwrap().emit_clicked();
            assert_eq!(app.settings.borrow().reader_text_size, 100);

            // Back leaves reader view. The page underneath was never touched: not loaded again,
            // its scripts' state and its scroll position as they were.
            assert!(browser.ui.back.is_sensitive());
            let weak = reader.downgrade();
            drop(reader);
            browser.ui.back.emit_clicked();
            assert!(tab.reader().is_none() && !button.has_css_class("accent") && button.is_visible());
            assert_eq!(tab.uri(), uri);
            assert_eq!(js(&view, "scrollY + ' ' + window.alive").await, "600 1");
            assert_eq!(hits("/article"), 1, "the page was loaded again");
            until("the reader's view to be freed", || weak.upgrade().is_none()).await;

            // A link in the article opens in the tab, as a link of the page would.
            assert!(browser.open_reader(&tab).await);
            let reader = tab.reader().unwrap();
            until("the article again", || !reader.is_loading() && reader.title().is_some()).await;
            js(&reader, "document.getElementById('next').click(); 0").await;
            until("the link to open in the tab", || view.title().is_some_and(|t| t == "Next")).await;
            assert!(tab.reader().is_none(), "reader view stayed over another page");
            assert_eq!(tab.uri(), format!("{base}/next"));
            pause(200).await;
            assert!(!button.is_visible());
            // And Back from there is the article's page again, not reader view.
            browser.go_back();
            until("the article's page", || view.title().is_some_and(|t| t.starts_with("How Ducks"))).await;
            assert!(tab.reader().is_none());

            // A private window: the article comes through its own session, which keeps nothing.
            let private = app.open_window(true);
            private.window.present();
            private.open(&uri, true);
            let tab = private.current().unwrap();
            until("the private page", || tab.view().is_some_and(|v| !v.is_loading() && v.title().is_some())).await;
            assert!(private.open_reader(&tab).await);
            let reader = tab.reader().unwrap();
            until("the private article", || !reader.is_loading() && reader.title().is_some()).await;
            assert!(reader.network_session().is_some_and(|s| s.is_ephemeral()), "a private article uses a session that keeps data");
            assert_eq!(app.store.recent(10).unwrap().iter().filter(|v| v.url == uri).count(), 1, "only the normal window's visit is remembered");
        });
    }
}
