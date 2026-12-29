//! Reader view: an article alone, in R3D colours.
//!
//! As on Linux, Mozilla's Readability reads the article out of a copy of the page, in a script
//! world of its own, and it is shown in a second page in place of the first, which stays as it is:
//! closing reader view is taking the second page away. The article is whatever the page says it
//! is, so the second page runs no scripts and decides nothing about the browser.
use crate::browser::Browser;
use crate::tab::Tab;
use crate::webkit::plain::Plain;
use crate::webkit::{Answer, Cancel, Click, Events, Going, Progress, Question, Ref, View};
use crate::{backdrop, covers};
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_core::reader::{Article, SIZES, STEP, WORLD, article_script, document, readerable_script, style};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;

/// The name of the article in a tab's stack.
const NAME: &str = "reader";

/// What a tab holds while reader view is open.
pub struct Reader {
    pub view: Rc<View>,
    plain: Plain,
    /// The bar above the article, and the place of the article under it.
    pane: gtk::Box,
    /// The scheme can change while the article is open.
    dark: Option<glib::SignalHandlerId>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(dark) = self.dark.take() {
            adw::StyleManager::default().disconnect(dark);
        }
    }
}

/// What WebKit holds of an article's page.
struct Link {
    tab: Weak<Tab>,
    /// The article itself has been let in, which happens once.
    loaded: Cell<bool>,
}

impl Link {
    fn browser(&self) -> Option<Rc<Browser>> {
        self.tab.upgrade().and_then(|tab| tab.browser())
    }

    /// A link of the article was clicked. Only that leads anywhere: an article cannot send its reader away.
    fn follow(tab: &Rc<Tab>, target: &str, click: Click) {
        let (Some(browser), Some(reader)) = (tab.browser(), tab.reader()) else { return };
        if target.split('#').next() == reader.shown().split('#').next() {
            // A footnote or a heading of this article.
            if let Some(place) = target.split_once('#').map(|target| target.1) {
                reader.call_in(Some(WORLD), "document.getElementById(decodeURIComponent(place))?.scrollIntoView(); return ''", &[("place", place)], |_| {});
            }
            return;
        }
        // Here, it opens as a link of the page would, which closes reader view.
        browser.open_apart(tab, target, click);
    }
}

impl Events for Link {
    fn changed(&self) {}

    fn started(&self) {}

    fn arrived(&self) {
        if let Some(reader) = self.tab.upgrade().and_then(|tab| tab.reader()) {
            backdrop::arrived(reader.window());
        }
    }

    fn failed(&self, _: &str, _: i32, _: &str) {}

    fn may_go(&self, to: &Going) -> bool {
        if !to.clicked {
            return to.whole_page && !self.loaded.replace(true);
        }
        if let Some(tab) = self.tab.upgrade() {
            let (target, click) = (to.uri.to_string(), to.click.unwrap_or(Click::Here));
            // Later: WebKit is still calling.
            glib::idle_add_local_once(move || Self::follow(&tab, &target, click));
        }
        false
    }

    fn crashed(&self) {
        if let Some(tab) = self.tab.upgrade() {
            glib::idle_add_local_once(move || {
                tab.close_reader();
            });
        }
    }

    fn new_page(&self, _: Ref, _: &crate::webkit::Opening) -> Option<Rc<View>> {
        None
    }

    fn close(&self) {}

    fn over_link(&self, link: Option<&str>) {
        if let Some(tab) = self.tab.upgrade() {
            let link = link.map(String::from);
            glib::idle_add_local_once(move || tab.show_link(link.as_deref()));
        }
    }

    fn key(&self, message: &MSG) {
        if let Some(browser) = self.browser() {
            browser.key(message);
        }
    }

    fn ask(&self, _: &str, _: Question, answer: Answer) {
        answer(None);
    }

    fn enter_full_screen(&self, ready: Box<dyn FnOnce()>) {
        ready();
    }

    fn left_full_screen(&self) {}

    fn download(&self, _: &str, _: &str, _: i64, _: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)> {
        None
    }
}

impl Tab {
    /// The page that shows the article, while reader view is open.
    pub fn reader(&self) -> Option<Rc<View>> {
        self.reader.borrow().as_ref().map(|reader| reader.view.clone())
    }

    /// The page the user looks at: the article, or the tab's own.
    pub fn front_view(&self) -> Option<Rc<View>> {
        self.reader().or_else(|| self.view())
    }

    /// Puts the article where its place in the window is now.
    pub fn place_reader(&self) {
        if let Some(reader) = &*self.reader.borrow()
            && let Some(area) = reader.pane.last_child().and_downcast::<gtk::DrawingArea>()
        {
            covers::fit(&reader.view, &area);
        }
    }

    /// Puts the page back in front, as it was. Returns whether reader view was open.
    pub fn close_reader(&self) -> bool {
        let Some(reader) = self.reader.take() else { return false };
        if self.stack.visible_child_name().as_deref() == Some(NAME) {
            self.stack.set_visible_child_name("web");
        }
        self.stack.remove(&reader.pane);
        drop(reader);
        if let Some(browser) = self.browser() {
            if browser.current().is_some_and(|front| std::ptr::eq(&*front, self)) {
                browser.focus_page();
            }
            browser.tools.show(self);
        }
        true
    }
}

fn restyle(browser: &Browser, plain: &Plain) {
    plain.set_style(&style(&browser.settings.borrow(), adw::StyleManager::default().is_dark()));
}

impl Browser {
    /// Finds out whether the page in front looks like an article, once for each page. A tab in
    /// the background is asked when it comes to the front.
    pub fn look_for_article(self: &Rc<Self>, tab: &Rc<Tab>) {
        let Some(view) = tab.view().filter(|view| !view.is_loading()) else { return };
        let uri = tab.uri();
        let front = self.current().is_some_and(|front| Rc::ptr_eq(&front, tab));
        if !front || tab.readerable.get().is_some() || tab.failed() || tab.extension().is_some() || !uri.starts_with("http") {
            return;
        }
        tab.readerable.set(Some(false));
        let (this, tab, asked) = (Rc::downgrade(self), Rc::downgrade(tab), view.clone());
        let script = format!("return String({})", readerable_script());
        view.call_in(Some(WORLD), &script, &[], move |found| {
            let (Some(this), Some(tab)) = (this.upgrade(), tab.upgrade()) else { return };
            // Only if the page asked is the one still there.
            if tab.view().as_ref() == Some(&asked) && tab.uri() == uri && tab.readerable.get() == Some(false) {
                tab.readerable.set(Some(found.as_deref() == Some("true")));
                this.tools.show(&tab);
            }
        });
    }

    /// Opens reader view on the page in front, or closes it.
    pub fn toggle_reader(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        if tab.close_reader() {
            return;
        }
        let this = self.clone();
        self.open_reader(&tab, move |found| {
            if !found {
                this.notify("No article found on this page", None);
            }
        });
    }

    /// Tells `done` whether the page had an article to show.
    pub fn open_reader(self: &Rc<Self>, tab: &Rc<Tab>, done: impl FnOnce(bool) + 'static) {
        let Some(view) = tab.view().filter(|_| !tab.failed() && tab.extension().is_none()) else { return done(false) };
        let (this, tab, asked, uri) = (self.clone(), tab.clone(), view.clone(), tab.uri());
        view.call_in(Some(WORLD), &format!("return {}", article_script()), &[], move |found| {
            let Some(article) = found.and_then(|found| serde_json::from_str::<Article>(&found).ok()) else { return done(false) };
            // Later: this is called from inside WebKit, and a page is about to be made.
            glib::idle_add_local_once(move || {
                // The page may have gone while it was read, or the command may have been given twice.
                if tab.view().as_ref() == Some(&asked) && tab.uri() == uri && tab.reader().is_none() {
                    this.show_article(&tab, &uri, &article);
                }
                done(true);
            });
        });
    }

    fn show_article(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str, article: &Article) {
        tab.end_pip();
        // In the page's session: a private window's article leaves as little behind as its page.
        let plain = self.engine().plain(self.private_number());
        restyle(self, &plain);
        let reader = View::for_page(plain.configuration(), self.hwnd(), Rc::new(Link { tab: Rc::downgrade(tab), loaded: Cell::default() }));
        reader.set_dark(adw::StyleManager::default().is_dark());
        reader.plain_menu();
        covers::dress(self, &reader);
        // The article's address is the base, so that its pictures are asked for as its page
        // asked for them.
        reader.load_html(&document(article), uri);

        let bar = gtk::Box::builder().spacing(4).css_classes(["reader-bar"]).build();
        bar.append(&gtk::Label::builder().label("Reader View").xalign(0.0).hexpand(true).css_classes(["heading"]).build());
        for (label, tip, up) in [("A−", "Smaller text", false), ("A+", "Larger text", true)] {
            let size = gtk::Button::builder().label(label).tooltip_text(tip).css_classes(["flat"]).build();
            size.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| this.reader_text_size(up)
            ));
            bar.append(&size);
        }
        let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close reader view").css_classes(["flat"]).build();
        close.connect_clicked(clone!(
            #[weak]
            tab,
            move |_| {
                tab.close_reader();
            }
        ));
        bar.append(&close);
        let area = covers::area_for(&reader);
        let pane = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["reader"]).build();
        pane.append(&bar);
        pane.append(&area);
        let dark = adw::StyleManager::default().connect_dark_notify(clone!(
            #[weak]
            tab,
            move |manager| {
                if let (Some(this), Some(reader)) = (tab.browser(), &*tab.reader.borrow()) {
                    reader.view.set_dark(manager.is_dark());
                    restyle(&this, &reader.plain);
                }
            }
        ));
        tab.stack.add_named(&pane, Some(NAME));
        tab.reader.replace(Some(Reader { view: reader, plain, pane, dark: Some(dark) }));
        // Showing it hides the page under it.
        tab.stack.set_visible_child_name(NAME);
        self.focus_page();
        self.tools.show(tab);
    }

    /// One step larger or smaller, for every article that is open and the ones to come.
    pub fn reader_text_size(&self, larger: bool) {
        let size = self.settings.borrow().reader_text_size.clamp(SIZES.0, SIZES.1);
        self.set_reader_text_size(if larger { size + STEP } else { size - STEP.min(size) });
    }

    pub fn set_reader_text_size(&self, size: u32) {
        self.settings.borrow_mut().reader_text_size = size.clamp(SIZES.0, SIZES.1);
        self.save_settings();
        for tab in self.windows.borrow().iter().flat_map(|window| window.all.borrow().clone()) {
            if let Some(reader) = &*tab.reader.borrow() {
                restyle(self, &reader.plain);
            }
        }
    }

    /// Back: out of reader view if it is open, otherwise to the page before.
    pub fn go_back(&self) {
        let Some(tab) = self.current() else { return };
        if !tab.close_reader()
            && let Some(view) = tab.view()
        {
            view.back();
        }
    }
}
