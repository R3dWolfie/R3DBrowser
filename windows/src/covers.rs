//! What the features of a page have in common here: a page of WebKit's that is shown in another
//! place than its tab's, the buttons they put into the toolbar, and what ends when a page goes.
use crate::browser::Browser;
use crate::tab::Tab;
use crate::webkit::View;
use crate::backdrop;
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use std::rc::Rc;

/// Puts WebKit's window over an empty area of the window it is in, in real pixels.
pub fn fit(view: &View, area: &gtk::DrawingArea) {
    let Some(native) = area.native() else { return };
    let (Some(bounds), Some(surface)) = (area.compute_bounds(&native), native.surface()) else { return };
    let (left, top) = native.surface_transform(); // The shadow around a window belongs to it.
    let scale = surface.scale();
    let pixels = |value: f64| (value * scale).round() as i32;
    let (x, y) = (pixels(bounds.x() as f64 + left), pixels(bounds.y() as f64 + top));
    let right = pixels(bounds.x() as f64 + left + bounds.width() as f64);
    let bottom = pixels(bounds.y() as f64 + top + bounds.height() as f64);
    backdrop::tint(view.window(), area.color());
    view.set_scale(scale);
    view.place(x, y, right - x, bottom - y);
}

/// An empty area that marks where a page belongs. The page is shown while the area is, and follows it.
pub fn area_for(view: &Rc<View>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().hexpand(true).vexpand(true).css_classes(["page-area"]).build();
    area.connect_resize(clone!(
        #[weak]
        view,
        move |area, _, _| {
            let area = area.clone();
            // The place in the window is only known once the layout is done.
            glib::idle_add_local_once(move || fit(&view, &area));
        }
    ));
    area.connect_map(clone!(
        #[weak]
        view,
        move |area| {
            fit(&view, area);
            view.set_visible(true);
        }
    ));
    area.connect_unmap(clone!(
        #[weak]
        view,
        move |_| view.set_visible(false)
    ));
    area
}

/// Gives a page of the browser's own what a tab's page has: the browser's colour until it is
/// drawn, a wheel that glides, and keys that reach the browser.
pub fn dress(browser: &Rc<Browser>, view: &Rc<View>) {
    let page = Rc::downgrade(view);
    backdrop::lay(view.window(), true, move || {
        if let Some(page) = page.upgrade() {
            page.redraw();
        }
    });
    let (keys, focused) = (Rc::downgrade(browser), Rc::downgrade(browser));
    crate::wheel::hook(
        view.window(),
        Rc::new(move |key| keys.upgrade().is_some_and(|browser| browser.page_key(key))),
        Rc::new(move || {
            if let Some(browser) = focused.upgrade() {
                browser.page_has_keyboard();
            }
        }),
    );
    view.set_visible(false);
}

/// The buttons these features have in the toolbar.
pub struct Tools {
    pub bar: gtk::Box,
    reader: gtk::Button,
    /// Show nothing: they are asked what colour the theme gives a gesture's trail, what is under
    /// its name, and the name itself.
    colours: [gtk::Label; 3],
}

impl Tools {
    pub fn new() -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let reader = r3dbrowser_widgets::icons::reader_button();
        bar.append(&reader);
        let colours = ["gesture-trail", "page-area", "gesture-ink"].map(|class| gtk::Label::builder().css_classes([class]).can_target(false).build());
        colours.iter().for_each(|label| bar.append(label));
        Self { bar, reader, colours }
    }

    /// The colours of a gesture's trail, of what is under its name, and of the name.
    pub fn gesture_colours(&self) -> (gtk::gdk::RGBA, gtk::gdk::RGBA, gtk::gdk::RGBA) {
        (self.colours[0].color(), self.colours[1].color(), self.colours[2].color())
    }

    /// Brings them in line with a tab, if it is the one in front.
    pub fn show(&self, tab: &Tab) {
        if !tab.browser().and_then(|browser| browser.current()).is_some_and(|front| std::ptr::eq(&*front, tab)) {
            return;
        }
        let open = tab.reader().is_some();
        self.reader.set_visible(open || tab.readerable.get() == Some(true));
        self.reader.set_css_classes(if open { &["flat", "accent"] } else { &["flat"] });
        self.reader.set_tooltip_text(Some(if open { "Close reader view" } else { "Reader view" }));
    }
}

impl Tab {
    /// The page of the tab is about to go, or to be another one: what was made of it ends.
    pub fn page_goes(&self) {
        self.readerable.set(None);
        self.end_pip();
        self.close_reader();
    }
}

/// What the body of a function returns in a page, in the world of our scripts, once it has.
pub async fn asked(view: &View, body: &str, arguments: &[(&str, &str)]) -> Option<String> {
    let (said, heard) = futures_channel::oneshot::channel();
    view.call(body, arguments, move |answer| drop(said.send(answer)));
    heard.await.ok().flatten()
}

/// What can be seen of a page, once WebKit has drawn it.
pub async fn picture(view: &View) -> Option<crate::webkit::Picture> {
    let (said, heard) = futures_channel::oneshot::channel();
    view.picture(move |picture| drop(said.send(picture)));
    heard.await.ok().flatten()
}
