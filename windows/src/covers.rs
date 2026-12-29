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

/// Puts WebKit's window over an empty area of the window it is in, in real pixels. Returns whether the
/// area has a size yet: it has none when it is first shown, and a page that is made that small lays itself
/// out for nothing. YouTube even starts its player anew, and the film with it.
pub fn fit(view: &View, area: &gtk::DrawingArea) -> bool {
    let Some(native) = area.native() else { return false };
    let (Some(bounds), Some(surface)) = (area.compute_bounds(&native), native.surface()) else { return false };
    if bounds.width() < 1.0 || bounds.height() < 1.0 {
        return false;
    }
    let (left, top) = native.surface_transform(); // The shadow around a window belongs to it.
    let scale = surface.scale();
    let pixels = |value: f64| (value * scale).round() as i32;
    let (x, y) = (pixels(bounds.x() as f64 + left), pixels(bounds.y() as f64 + top));
    let right = pixels(bounds.x() as f64 + left + bounds.width() as f64);
    let bottom = pixels(bounds.y() as f64 + top + bounds.height() as f64);
    backdrop::tint(view.window(), area.color());
    view.set_scale(scale);
    view.place(x, y, right - x, bottom - y);
    true
}

/// Shows a page where an area is once that is on screen, and keeps it there.
pub fn follow(view: &Rc<View>, area: &gtk::DrawingArea) {
    area.connect_resize(clone!(
        #[weak]
        view,
        move |area, _, _| {
            let area = area.clone();
            // The place in the window is only known once the layout is done.
            glib::idle_add_local_once(move || {
                if fit(&view, &area) && area.is_mapped() && !view.is_shown() {
                    view.set_visible(true);
                }
            });
        }
    ));
    area.connect_map(clone!(
        #[weak]
        view,
        move |area| {
            if fit(&view, area) {
                view.set_visible(true);
            }
        }
    ));
}

/// An empty area that marks where a page belongs. The page is shown while the area is, and follows it.
pub fn area_for(view: &Rc<View>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().hexpand(true).vexpand(true).css_classes(["page-area"]).build();
    follow(view, &area);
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
    let (keys, focused, side) = (Rc::downgrade(browser), Rc::downgrade(browser), Rc::downgrade(browser));
    crate::wheel::hook(
        view.window(),
        Rc::new(move |key| keys.upgrade().is_some_and(|browser| browser.page_key(key))),
        Rc::new(move || {
            if let Some(browser) = focused.upgrade() {
                browser.page_has_keyboard();
            }
        }),
        Rc::new(move |forward| {
            if let Some(browser) = side.upgrade() {
                browser.side_button(forward);
            }
        }),
    );
    view.set_visible(false);
}

/// The buttons these features have in the toolbar.
pub struct Tools {
    pub bar: gtk::Box,
    reader: gtk::Button,
    pub shield: gtk::Button,
    /// Shown on a page with a login form.
    pub key: gtk::Button,
    /// Show nothing: they are asked what colour the theme gives a gesture's trail, what is under
    /// its name, and the name itself.
    colours: [gtk::Label; 3],
}

impl Tools {
    pub fn new() -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let reader = r3dbrowser_widgets::icons::reader_button();
        let key = gtk::Button::builder().icon_name("dialog-password-symbolic").tooltip_text("Fill in a saved password").css_classes(["flat"]).visible(false).build();
        let shield = gtk::Button::builder().css_classes(["flat"]).build();
        for button in [&reader, &key, &shield] {
            bar.append(button);
        }
        let colours = ["gesture-trail", "page-area", "gesture-ink"].map(|class| gtk::Label::builder().css_classes([class]).can_target(false).build());
        colours.iter().for_each(|label| bar.append(label));
        Self { bar, reader, shield, key, colours }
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
        if let Some(browser) = tab.browser() {
            let host = r3dbrowser_core::address::host(&tab.uri());
            let blocking = browser.settings.borrow().block_ads && !browser.ads_allowed(&host);
            self.shield.set_sensitive(!host.is_empty() && browser.settings.borrow().block_ads);
            self.shield.set_css_classes(if blocking { &["flat", "accent"] } else { &["flat"] });
            self.shield.set_icon_name(if blocking { "security-high-symbolic" } else { "security-low-symbolic" });
            self.shield.set_tooltip_text(Some(if blocking { "Blocking ads. Click to allow them on this site" } else { "Ads are allowed on this site. Click to block them" }));
            self.key.set_visible(tab.forms.login.get() && !tab.accounts.agent.controlled());
        }
        // Only where Kagi could read the page: not for one on this computer or the local network.
        if let Some(browser) = tab.browser()
            && let Some(summarize) = browser.window().lookup_action("summarize-kagi").and_downcast::<gtk::gio::SimpleAction>()
        {
            summarize.set_enabled(browser.can_summarize());
        }
    }
}

impl Tab {
    /// The page of the tab is about to go, or to be another one: what was made of it ends.
    pub fn page_goes(&self) {
        self.readerable.set(None);
        self.end_pip();
        self.close_reader();
        self.close_panels();
        self.end_requests();
        crate::desktop::plays_no_more(self);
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

impl Tab {
    /// Shows a panel with this heading and text over the page's top right corner, in place of an
    /// earlier one of its kind. Each button closes it, then runs its action. Nothing GTK draws
    /// shows above a page, so the panel is a window of its own.
    pub fn show_panel(self: &Rc<Self>, kind: &'static str, heading: &str, text: &str, buttons: Vec<(&str, Box<dyn Fn()>)>) {
        self.close_panel(kind);
        let panel = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["page-panel"]).build();
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        top.append(&gtk::Label::builder().label(heading).xalign(0.0).hexpand(true).css_classes(["heading"]).build());
        let close = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text("Close").css_classes(["flat", "circular"]).build();
        close.connect_clicked(clone!(
            #[weak(rename_to = tab)]
            self,
            move |_| tab.close_panel(kind)
        ));
        top.append(&close);
        panel.append(&top);
        panel.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).max_width_chars(38).build());
        let row = gtk::Box::builder().spacing(8).margin_top(8).homogeneous(true).build();
        for (number, (label, action)) in buttons.into_iter().enumerate() {
            let button = gtk::Button::builder().label(label).build();
            if number == 0 {
                button.add_css_class("suggested-action");
            }
            button.connect_clicked(clone!(
                #[weak(rename_to = tab)]
                self,
                move |_| {
                    tab.close_panel(kind);
                    action();
                }
            ));
            row.append(&button);
        }
        panel.append(&row);
        let window = gtk::Popover::builder().child(&panel).has_arrow(false).autohide(false).position(gtk::PositionType::Bottom).halign(gtk::Align::End).css_classes(["page-panel-window"]).build();
        window.set_parent(&self.stack);
        window.set_pointing_to(Some(&gtk::gdk::Rectangle::new((self.stack.width() - 12).max(0), 0, 1, 1)));
        self.panels.borrow_mut().push((kind, window.clone()));
        window.popup();
    }

    /// The panel of this kind, if it is shown.
    #[cfg(test)]
    pub fn panel(&self, kind: &str) -> Option<gtk::Popover> {
        self.panels.borrow().iter().find(|panel| panel.0 == kind).map(|panel| panel.1.clone())
    }

    pub fn close_panel(&self, kind: &str) {
        let closed: Vec<_> = self.panels.borrow_mut().extract_if(.., |panel| panel.0 == kind).collect();
        for (_, window) in closed {
            window.popdown();
            window.unparent();
        }
    }

    /// The tab is going: its panels are windows that would be left behind.
    pub fn close_panels(&self) {
        for (_, window) in self.panels.take() {
            window.unparent();
        }
    }
}

impl Browser {
    /// The site a tab's page is of, as permissions are kept for it.
    fn origin_of(tab: &Tab) -> String {
        let shown = tab.view().map(|view| view.shown()).unwrap_or_default();
        r3dbrowser_core::logins::origin(&shown).unwrap_or(shown)
    }

    /// Whether the page of a tab may open windows by itself: where the user said so.
    pub fn allows_popups(&self, tab: &Tab) -> bool {
        let settings = self.settings.borrow();
        !self.private && settings.permissions.get(&Self::origin_of(tab)).and_then(|site| site.get("popups")) == Some(&true)
    }

    /// Says that a page wanted to open a window by itself, and lets the user open it after all.
    pub fn popup_blocked(self: &Rc<Self>, tab: &Rc<Tab>, uri: Option<String>) {
        let origin = Self::origin_of(tab);
        let site = r3dbrowser_core::logins::site(&origin);
        let text = match &uri {
            Some(uri) => format!("{site} wanted to open {}", r3dbrowser_core::history::shown(uri).0),
            None => format!("{site} wanted to open a window"),
        };
        let open = clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            #[strong]
            uri,
            move || {
                if let Some(uri) = &uri {
                    let new = this.add_tab(uri, Some(tab.page()));
                    this.tabs.set_selected_page(new.page());
                }
            }
        );
        let mut buttons: Vec<(&str, Box<dyn Fn()>)> = Vec::new();
        if uri.is_some() {
            buttons.push(("Open It", Box::new(open.clone())));
        }
        if !self.private && origin.starts_with("http") {
            let this = Rc::downgrade(self);
            buttons.push(("Always Allow Here", Box::new(move || {
                if let Some(this) = this.upgrade() {
                    this.settings.borrow_mut().permissions.entry(origin.clone()).or_default().insert("popups".into(), true);
                    this.save_settings();
                }
                open();
            })));
        }
        tab.show_panel("popup", "Pop-up Blocked", &text, buttons);
    }
}
