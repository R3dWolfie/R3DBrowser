//! Containers in a window: opening a tab in one, moving a tab to another, and what shows which
//! container a tab is in. The containers themselves are in `crate::containers`.
use super::{Browser, Tab, selection};
use crate::containers::Container;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webkit6::NetworkSession;

/// What a window needs to show containers. Nothing is made, and nothing here does any work, until
/// one of its tabs is in a container.
#[derive(Default)]
pub(super) struct Marks {
    used: Cell<bool>,
    /// The lines on the tabs of the tab bar are about to be set again.
    queued: Cell<bool>,
    chip: RefCell<Option<Chip>>,
}

/// The container's name at the end of the address bar.
struct Chip {
    root: gtk::Box,
    image: gtk::Image,
    label: gtk::Label,
    /// What it shows, and whether the bookmark star is next to it.
    shown: RefCell<(Option<Container>, bool)>,
}

impl Tab {
    pub(crate) fn container(&self) -> Option<u32> {
        self.container.get()
    }
}

impl Browser {
    /// The session a tab's pages load in.
    pub(super) fn session_of(self: &Rc<Self>, tab: &Tab) -> NetworkSession {
        let session = tab.container.get().and_then(|id| self.app.container_session(id));
        if session.is_none() && tab.container.take().is_some() {
            self.tab_changed(tab); // Its container is gone.
        }
        session.unwrap_or_else(|| self.session.clone())
    }

    /// Puts a tab that has no page yet in a container, or in none.
    pub(crate) fn set_container(&self, tab: &Tab, container: Option<u32>) {
        let container = container.filter(|id| !self.private && self.app.containers.get(*id).is_some());
        if tab.container.replace(container) != container {
            self.containers.used.set(self.containers.used.get() || container.is_some());
            self.tab_changed(tab);
            self.mark_soon();
        }
    }

    pub fn new_container_tab(self: &Rc<Self>, container: u32) {
        let settings = self.app.settings.borrow();
        let uri = if settings.new_tab_is_homepage { settings.homepage.clone() } else { String::new() };
        drop(settings);
        self.open_in(Some(container), &uri, true);
    }

    /// Loads a tab's page again in another container, or in none. Its history comes along; what
    /// the page held does not, as that belongs to where it was signed in.
    pub(crate) fn move_to_container(self: &Rc<Self>, tab: &Rc<Tab>, container: Option<u32>) {
        if tab.container.get() == container || tab.controlled() || tab.extension.borrow().is_some() {
            return;
        }
        self.sleep(tab);
        self.set_container(tab, container);
        if tab.page.is_selected() {
            self.wake(tab);
            self.refresh();
        }
    }

    /// Closes the tabs of a container that is being deleted, and forgets those closed earlier.
    pub(crate) fn close_container(self: &Rc<Self>, container: u32) {
        let (theirs, others): (Vec<_>, Vec<_>) = self.pages().into_iter().partition(|t| t.container.get() == Some(container));
        if theirs.is_empty() {
            return;
        }
        if others.is_empty() {
            self.open("", true); // The window stays.
        }
        for tab in theirs {
            self.ui.tab_view.close_page(&tab.page);
        }
        self.closed.borrow_mut().retain(|closed| closed.2 != Some(container));
        self.closed_together.take();
    }

    /// A container was renamed or recoloured.
    pub(crate) fn containers_changed(&self) {
        if !self.containers.used.get() {
            return;
        }
        for tab in self.tabs.borrow().iter().filter(|t| t.container.get().is_some()) {
            self.tab_changed(tab);
        }
        self.mark_soon();
        self.refresh();
    }

    // ---- What shows a tab's container ----

    /// Sets the lines on the tabs of the tab bar in a moment. The sidebar asks `tab_info` itself.
    fn mark_soon(&self) {
        if !self.containers.used.get() || self.containers.queued.replace(true) {
            return;
        }
        // By the window, as this is also called while the browser is not yet behind an `Rc`.
        let (app, window) = (Rc::downgrade(&self.app), self.window.downgrade());
        // Before the next frame is drawn: a tab that is loading draws one after the other, and
        // on a slow display nothing less urgent gets its turn.
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            let this = app.upgrade().zip(window.upgrade()).and_then(|(app, window)| {
                let windows = app.windows.borrow();
                windows.iter().find(|w| w.window == window).cloned()
            });
            if let Some(this) = this {
                this.mark_tabs();
            }
            glib::ControlFlow::Break
        });
    }

    fn mark_tabs(&self) {
        self.containers.queued.set(false);
        for (widget, page) in selection::bar_tabs(&self.ui.tab_bar) {
            let container = self.tab_info(&page).container;
            let class = container.as_ref().map(Container::class);
            for old in widget.css_classes().iter().filter(|c| c.starts_with("container-") && Some(c.as_str()) != class.as_deref()) {
                widget.remove_css_class(old);
            }
            match class {
                Some(class) => {
                    widget.add_css_class("contained");
                    widget.add_css_class(&class);
                }
                None => widget.remove_css_class("contained"),
            }
        }
    }

    /// Shows the container of the tab in front in the address bar. Runs whenever the toolbar is
    /// brought up to date, so it leaves early.
    pub(super) fn show_container(&self, tab: &Tab) {
        if tab.container.get().is_none() && self.containers.chip.borrow().is_none() {
            return;
        }
        let container = tab.container.get().and_then(|id| self.app.containers.get(id));
        let state = (container, !tab.uri().is_empty());
        if self.containers.chip.borrow().is_none() {
            self.containers.chip.replace(Some(self.make_chip()));
        }
        let chip = self.containers.chip.borrow();
        let Some(chip) = chip.as_ref() else { return };
        if *chip.shown.borrow() == state {
            return;
        }
        let entry = &self.ui.urlbar.entry;
        let text = std::iter::successors(entry.first_child(), |c| c.next_sibling()).find(|c| c.is::<gtk::Text>());
        for class in chip.root.css_classes().iter().filter(|c| c.starts_with("container-") && *c != "container-chip") {
            chip.root.remove_css_class(class);
        }
        chip.root.set_visible(state.0.is_some());
        let mut room = 0;
        if let Some(container) = &state.0 {
            chip.image.set_paintable(Some(&container.picture()));
            chip.label.set_text(container.label());
            chip.root.add_css_class(&container.class());
            chip.root.set_tooltip_text(Some(&format!("This tab is in the container “{}”", container.label())));
            // Left of the bookmark star, which is there for every page.
            chip.root.set_margin_end(if state.1 { 36 } else { 8 });
            room = chip.root.measure(gtk::Orientation::Horizontal, -1).1 + 6;
        }
        // The address ends where the name begins.
        if let Some(text) = text {
            text.set_margin_end(room);
        }
        chip.shown.replace(state);
    }

    /// Puts the address bar under a layer for the container's name. Done when a window first shows
    /// a tab in a container.
    fn make_chip(&self) -> Chip {
        let image = gtk::Image::builder().pixel_size(14).build();
        let label = gtk::Label::new(None);
        let root = gtk::Box::builder()
            .spacing(5)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .can_target(false)
            .css_classes(["container-chip"])
            .build();
        root.append(&image);
        root.append(&label);
        let entry = &self.ui.urlbar.entry;
        let layer = gtk::Overlay::builder().hexpand(true).build();
        self.ui.header.set_title_widget(gtk::Widget::NONE);
        layer.set_child(Some(entry));
        layer.add_overlay(&root);
        self.ui.header.set_title_widget(Some(&layer));
        Chip { root, image, label, shown: RefCell::new((None, false)) }
    }

    // ---- Menus ----

    pub(super) fn connect_containers(self: &Rc<Self>) {
        let ui = &self.ui;
        // The tab bar makes a new widget for a tab that arrives, is pinned, or comes back with the bar.
        ui.tab_view.connect_page_attached(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, page, _| {
                // One that comes from another window may be the first here to be in a container.
                if this.tab_of(page).is_some_and(|t| t.container.get().is_some()) {
                    this.containers.used.set(true);
                }
                this.mark_soon();
            }
        ));
        ui.tab_view.connect_page_reordered(clone!(#[weak(rename_to = this)] self, move |_, _, _| this.mark_soon()));
        ui.tab_view.connect_n_pinned_pages_notify(clone!(#[weak(rename_to = this)] self, move |_| this.mark_soon()));
        ui.tab_bar.connect_view_notify(clone!(#[weak(rename_to = this)] self, move |_| this.mark_soon()));
        if self.private {
            return; // A private window keeps nothing, so it has nothing to keep apart.
        }
        let action = |name: &str, run: fn(&Rc<Browser>, u32)| {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::UINT32));
            action.connect_activate(clone!(
                #[weak(rename_to = this)]
                self,
                move |_, id| {
                    if let Some(id) = id.and_then(|v| v.get::<u32>()) {
                        run(&this, id);
                    }
                }
            ));
            self.window.add_action(&action);
        };
        action("new-container-tab", |this, id| this.new_container_tab(id));
        // Zero stands for no container.
        action("reopen-in-container", |this, id| {
            this.targets().iter().for_each(|tab| this.move_to_container(tab, Some(id).filter(|id| *id != 0)));
        });

        // Right-click or a long press on either new-tab button lists the containers.
        let mut buttons: Vec<gtk::Widget> = ui.tab_bar.end_action_widget().into_iter().collect();
        let mut below: Vec<gtk::Widget> = self.sidebar().map(|s| s.root.clone().upcast()).into_iter().collect();
        while let Some(widget) = below.pop() {
            if widget.has_css_class("sidebar-new-tab") {
                buttons.push(widget);
            } else {
                below.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
            }
        }
        for button in buttons {
            let right = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
            right.connect_pressed(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                button,
                move |gesture, _, _, _| {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    this.show_new_tab_menu(&button);
                }
            ));
            button.add_controller(right);
            let long = gtk::GestureLongPress::new();
            long.connect_pressed(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                button,
                move |gesture, _, _| {
                    // Or letting go would open a plain tab as well.
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    this.show_new_tab_menu(&button);
                }
            ));
            button.add_controller(long);
        }
    }

    /// The containers to open a tab in, under a new-tab button. Made for this one use.
    pub(crate) fn show_new_tab_menu(self: &Rc<Self>, button: &gtk::Widget) {
        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["menu-page", "container-menu"]).build();
        let popover = gtk::Popover::builder().child(&page).css_classes(["main-menu"]).build();
        page.append(&gtk::Label::builder().label("New container tab").xalign(0.0).css_classes(["menu-caption"]).build());
        self.container_entries(&page, clone!(#[weak] popover, move || popover.popdown()));
        popover.set_parent(button);
        popover.connect_closed(|popover| {
            // After the chosen entry has run.
            glib::idle_add_local_once(clone!(#[strong] popover, move || popover.unparent()));
        });
        popover.popup();
    }

    /// An entry for each container that opens a tab in it, and one for the settings. `close`
    /// closes the menu they are in.
    pub(crate) fn container_entries(self: &Rc<Self>, page: &gtk::Box, close: impl Fn() + Clone + 'static) {
        let entry = |picture: &gtk::Image, label: &str| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.append(picture);
            line.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build());
            gtk::Button::builder().child(&line).css_classes(["flat", "menu-item"]).build()
        };
        for container in self.app.containers.all() {
            let button = entry(&container.image(16), container.label());
            button.set_tooltip_text(Some(&format!("New tab in {}", container.label())));
            let close = close.clone();
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    close();
                    this.new_container_tab(container.id);
                }
            ));
            page.append(&button);
        }
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let manage = entry(&gtk::Image::from_icon_name("emblem-system-symbolic"), "Manage Containers…");
        manage.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                close();
                crate::preferences::open(&this, "privacy");
            }
        ));
        page.append(&manage);
    }

    /// "Reopen in Container" for the tab menu.
    pub(super) fn add_container_menu(&self, tab: &Tab, section: &gio::Menu) {
        if self.private || tab.controlled() || tab.extension.borrow().is_some() {
            return;
        }
        let menu = gio::Menu::new();
        let add = |label: &str, id: u32| {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some("win.reopen-in-container"), Some(&id.to_variant()));
            menu.append_item(&item);
        };
        for container in self.app.containers.all().iter().filter(|c| Some(c.id) != tab.container.get()) {
            add(container.label(), container.id);
        }
        if tab.container.get().is_some() {
            add("No Container", 0);
        }
        section.append_submenu(Some("Reopen in Container"), &menu);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, js, page, pause, serve, until};
    use webkit6::WebView;
    use webkit6::prelude::*;

    const PERSONAL: u32 = 1;
    const WORK: u32 = 2;

    /// A site that says who is signed in, by its cookie.
    fn site() -> (soup::Server, String, Rc<RefCell<Vec<String>>>) {
        serve(|_, message| {
            let cookie = message.request_headers().and_then(|h| h.one("Cookie")).unwrap_or_default();
            page(message, &format!("<!doctype html><title>Site</title><body><p id=sent>{cookie}</p><a href=/next>next</a>"));
        })
    }

    async fn loaded(browser: &Rc<Browser>) -> WebView {
        let view = browser.current_view().expect("the tab in front has a page");
        until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == "Site")).await;
        view
    }

    /// Signs the page in as `who`: a cookie, local storage and a database.
    async fn sign_in(view: &WebView, who: &str) {
        let script = format!(
            "document.cookie = 'who={who}; max-age=86400; path=/'; localStorage.setItem('who', '{who}');
             await new Promise(done => indexedDB.open('db-{who}').onsuccess = done); return 'done'"
        );
        let call = view.call_async_javascript_function_future(&script, None, None, None);
        assert_eq!(call.await.unwrap().to_str(), "done");
    }

    /// What the page knows of an earlier visit: its cookie, local storage and databases.
    async fn known(view: &WebView) -> String {
        let script = "(async () => document.cookie + '|' + (localStorage.getItem('who') || '') + '|'
            + (await indexedDB.databases()).map(d => d.name).sort().join(','))()";
        let call = view.call_async_javascript_function_future(&format!("return await {script}"), None, None, None);
        call.await.unwrap().to_str().into()
    }

    #[gtk::test]
    #[ignore]
    fn containers_share_no_cookies_or_storage() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = site();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            assert!(app.containers.sessions().is_empty() && !data.path().join("containers").exists(), "made before any use");
            assert!(browser.containers.chip.borrow().is_none() && !browser.containers.used.get());

            browser.open(&base, true);
            let plain = loaded(&browser).await;
            sign_in(&plain, "nobody").await;
            let plain_tab = browser.current().unwrap();

            browser.open_in(Some(PERSONAL), &base, true);
            let personal = loaded(&browser).await;
            let personal_tab = browser.current().unwrap();
            assert_eq!(known(&personal).await, "||", "a container saw the cookies of normal tabs");
            sign_in(&personal, "me").await;

            browser.new_container_tab(WORK);
            assert!(browser.current_view().is_none(), "a blank tab has no page");
            browser.navigate(&base);
            let work = loaded(&browser).await;
            let work_tab = browser.current().unwrap();
            assert_eq!(known(&work).await, "||", "a container saw the cookies of another");
            sign_in(&work, "employee").await;

            assert_eq!(known(&plain).await, "who=nobody|nobody|db-nobody");
            assert_eq!(known(&personal).await, "who=me|me|db-me");
            assert_eq!(known(&work).await, "who=employee|employee|db-employee");
            assert_eq!(app.containers.sessions().len(), 2);
            assert!(data.path().join("containers/1").is_dir() && data.path().join("containers/2").is_dir());
            assert!(!data.path().join("containers/3").exists(), "a container nobody used has a directory");

            // What is opened from a tab stays in its container: a link in a new tab, a copy.
            let linked = browser.add_tab(&format!("{base}/next"), "", Some(&work_tab.page));
            assert_eq!(linked.container(), Some(WORK));
            browser.tab_view().set_selected_page(&linked.page);
            let view = loaded(&browser).await;
            assert_eq!(js(&view, "document.getElementById('sent').textContent").await, "who=employee");
            browser.tab_view().set_selected_page(&personal_tab.page);
            browser.duplicate_tab();
            assert_eq!(browser.current().unwrap().container(), Some(PERSONAL));
            assert_eq!(known(&loaded(&browser).await).await, "who=me|me|db-me");
            // A page opened by a page is in the same session, so it must say the same.
            let popup = browser.add_tab("", "", Some(&work_tab.page));
            let child = browser.make_view(&popup, Some(&work));
            assert_eq!(popup.container(), Some(WORK));
            assert_eq!(child.network_session(), app.container_session(WORK));
            // A new tab of the same site does not join the process of another container's tab.
            let fresh = browser.add_tab(&base, "", None);
            assert!(browser.housemate(&fresh, &base).is_some_and(|v| v == plain), "normal tabs of a site share a process");
            browser.set_container(&fresh, Some(3));
            assert!(browser.housemate(&fresh, &base).is_none(), "a tab would join another container's session");
            // Plain new tabs, and tabs opened from elsewhere, are in no container.
            browser.tab_view().set_selected_page(&work_tab.page);
            browser.open(&base, false);
            browser.new_tab();
            assert!(browser.tabs.borrow().iter().rev().take(2).all(|t| t.container().is_none()), "the two newest tabs");

            // The tab says where it is: in the address bar, the tab bar and the sidebar.
            browser.tab_view().set_selected_page(&work_tab.page);
            let chip = || browser.containers.chip.borrow().as_ref().map(|c| (c.root.is_visible(), c.label.text().to_string()));
            assert_eq!(chip(), Some((true, "Work".into())));
            pause(200).await;
            let marked = |tab: &Rc<Tab>| {
                let bar = selection::bar_tabs(&browser.ui.tab_bar);
                let widget = &bar.iter().find(|(_, page)| *page == tab.page).unwrap().0;
                (widget.has_css_class("contained"), widget.has_css_class("container-1"), widget.has_css_class("container-5"))
            };
            assert_eq!(marked(&work_tab), (true, true, false), "Work is orange");
            assert_eq!(marked(&personal_tab), (true, false, true), "Personal is blue");
            assert_eq!(marked(&plain_tab), (false, false, false));
            browser.tab_view().set_selected_page(&plain_tab.page);
            assert_eq!(chip(), Some((false, "Work".into())), "a normal tab shows a container");
            app.change(|s| s.vertical_tabs = true);
            let sidebar = browser.sidebar().unwrap();
            sidebar.sync_now();
            pause(200).await;
            assert!(sidebar.widget(&work_tab.page).unwrap().has_css_class("container-1"));
            assert!(!sidebar.widget(&plain_tab.page).unwrap().has_css_class("contained"));
            app.change(|s| s.vertical_tabs = false);
            pause(200).await;
            assert_eq!(marked(&work_tab), (true, true, false), "the line was lost with the tab bar");

            // The address bar works as before under the container's name.
            browser.tab_view().set_selected_page(&work_tab.page);
            let bar = browser.urlbar().clone();
            bar.focus();
            bar.entry.set_text(&format!("{base}/typed"));
            bar.entry.set_position(-1);
            bar.press(gtk::gdk::Key::Return, gtk::gdk::ModifierType::empty());
            until("the typed address to load", || work.uri().is_some_and(|uri| uri.ends_with("/typed")) && !work.is_loading()).await;
            assert_eq!(js(&work, "document.getElementById('sent').textContent").await, "who=employee");
            assert_eq!((work_tab.container(), chip()), (Some(WORK), Some((true, "Work".into()))));
            let text = std::iter::successors(bar.entry.first_child(), |c| c.next_sibling()).find(|c| c.is::<gtk::Text>()).unwrap();
            assert!(text.margin_end() > 40, "the address runs under the container's name");

            // Moved to another container, the same address is another visit.
            browser.fill_tab_menu(&work_tab);
            let mut labels = vec![];
            let mut models: Vec<gio::MenuModel> = browser.ui.tab_view.menu_model().into_iter().collect();
            while let Some(model) = models.pop() {
                for i in 0..model.n_items() {
                    labels.extend(model.item_attribute_value(i, "label", None).and_then(|l| l.get::<String>()));
                    models.extend(model.item_link(i, "section").into_iter().chain(model.item_link(i, "submenu")));
                }
            }
            for label in ["Reopen in Container", "Personal", "Banking", "Shopping", "No Container"] {
                assert!(labels.iter().any(|l| l == label), "{label} is not in the tab menu: {labels:?}");
            }
            assert!(!labels.iter().any(|l| l == "Work"), "the tab menu offers the container the tab is in");
            browser.menu_tab.replace(Rc::downgrade(&work_tab));
            let reopen = |id: u32| gio::prelude::ActionGroupExt::activate_action(&browser.window, "reopen-in-container", Some(&id.to_variant()));
            reopen(PERSONAL);
            assert_eq!((work_tab.container(), chip()), (Some(PERSONAL), Some((true, "Personal".into()))));
            assert_eq!(known(&loaded(&browser).await).await, "who=me|me|db-me");
            reopen(0);
            assert_eq!(work_tab.container(), None);
            assert_eq!(known(&loaded(&browser).await).await, "who=nobody|nobody|db-nobody");
            reopen(WORK);
            assert_eq!(known(&loaded(&browser).await).await, "who=employee|employee|db-employee");
            browser.menu_tab.take();

            // Private windows have no containers, whatever asks.
            let private = app.open_window(true);
            private.open_in(Some(WORK), &base, true);
            assert!(private.current().unwrap().container().is_none());
            assert!(private.window.lookup_action("new-container-tab").is_none());
            private.window.close();

            // Clearing cookies signs out everywhere.
            let everything = crate::privacy::Clear { history: false, cookies: true, cache: true, seconds: None };
            crate::privacy::clear(&app, everything).await.unwrap();
            for view in [&personal, &plain] {
                let mut left = String::from("?");
                for _ in 0..100 {
                    left = js(view, "document.cookie").await;
                    if left.is_empty() {
                        break;
                    }
                    pause(100).await;
                }
                assert_eq!(left, "", "clearing data left a cookie");
            }
        });
    }

    #[gtk::test]
    #[ignore]
    fn a_tab_keeps_its_container() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = site();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.open_in(Some(WORK), &base, true);
            let tab = browser.current().unwrap();
            sign_in(&loaded(&browser).await, "employee").await;

            // Asleep and awake again.
            browser.open(&format!("{base}/other"), true);
            let other = browser.current().unwrap();
            loaded(&browser).await;
            browser.sleep(&tab);
            assert!(tab.view().is_none() && tab.container() == Some(WORK));
            browser.tab_view().set_selected_page(&tab.page);
            assert_eq!(known(&loaded(&browser).await).await, "who=employee|employee|db-employee");

            // Closed and reopened, alone and with others.
            browser.close_tab();
            until("the tab to close", || browser.pages().len() == 2).await;
            browser.reopen_closed();
            let tab = browser.current().unwrap();
            assert_eq!(tab.container(), Some(WORK));
            assert_eq!(known(&loaded(&browser).await).await, "who=employee|employee|db-employee");
            browser.close_together(vec![tab.clone(), other.clone()]);
            until("the tabs to close", || browser.pages().len() == 1).await;
            browser.reopen_closed();
            until("the tabs to come back", || browser.pages().len() == 3).await;
            let back: Vec<_> = browser.pages().into_iter().filter(|t| t.container() == Some(WORK)).collect();
            assert_eq!(back.len(), 1, "one of the two was in a container");
            let tab = back[0].clone();

            // In a window of its own.
            browser.move_page_to_new_window(&tab.page);
            let window = app.windows.borrow().last().unwrap().clone();
            assert!(Rc::ptr_eq(&window.pages()[0], &tab) && tab.container() == Some(WORK));
            window.tab_view().set_selected_page(&tab.page);
            assert_eq!(known(&loaded(&window).await).await, "who=employee|employee|db-employee");
            pause(200).await;
            let bar = selection::bar_tabs(&window.ui.tab_bar);
            assert!(bar[0].0.has_css_class("container-1"), "the tab lost its line on the way");

            // In the session file, and after a restart.
            assert_eq!(window.session_json()["tabs"][0]["container"], WORK);
            assert!(browser.session_json()["tabs"][0].get("container").is_none(), "a normal tab names a container");
            // Cookies reach the disk a moment after they are set.
            until("the cookie to be saved", || {
                std::fs::metadata(data.path().join("containers/2/cookies.sqlite")).is_ok_and(|f| f.len() > 0)
            })
            .await;
            pause(1500).await;
            app.save_session();
            let again = testing::app(data.path()).await;
            until("the windows to come back", || again.windows.borrow().len() == 2).await;
            let restored = again.windows.borrow().iter().find(|w| w.pages().iter().any(|t| t.container().is_some())).cloned();
            let restored = restored.expect("no restored tab is in a container");
            assert_eq!(restored.pages()[0].container(), Some(WORK));
            restored.tab_view().set_selected_page(&restored.pages()[0].page);
            let view = loaded(&restored).await;
            assert_eq!(view.network_session(), again.container_session(WORK));
            assert_eq!(js(&view, "document.cookie").await, "who=employee", "the container's cookies did not last");

            // A container that is gone leaves a normal tab.
            let stale = serde_json::json!({ "tabs": [{ "uri": base, "title": "Old", "pinned": false, "container": 99 }] });
            let old = again.open_window(false);
            old.restore(&stale);
            assert!(old.pages()[0].container().is_none());
        });
    }

    #[gtk::test]
    #[ignore]
    fn deleting_a_container_removes_its_data() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = site();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.close_page(&browser.pages()[0].page);
            browser.open_in(Some(WORK), &base, true);
            sign_in(&loaded(&browser).await, "employee").await;
            browser.open_in(Some(WORK), &format!("{base}/two"), true);
            loaded(&browser).await;
            let (dir, cache) = app.containers.dirs(WORK);
            until("the cookie to be saved", || std::fs::metadata(dir.join("cookies.sqlite")).is_ok_and(|f| f.len() > 0)).await;
            assert!(dir.is_dir() && cache.is_dir());
            // One closed earlier would come back in a container that is gone.
            browser.close_tab();
            until("the tab to close", || browser.pages().len() == 1).await;
            assert_eq!(browser.recently_closed().len(), 1);

            // A directory left by a container deleted in an earlier run goes at the start.
            let stray = data.path().join("containers/77");
            std::fs::create_dir_all(&stray).unwrap();
            app.tidy_containers();
            until("the stray directory to go", || !stray.exists()).await;
            assert!(dir.is_dir(), "a container's own directory was taken for a stray");

            app.delete_container(WORK).await;
            assert!(!dir.exists() && !cache.exists(), "the container's data is still there");
            assert!(app.containers.get(WORK).is_none() && app.containers.sessions().is_empty());
            assert_eq!(app.containers.all().len(), 3);
            until("its tabs to close", || browser.pages().iter().all(|t| t.container().is_none())).await;
            assert_eq!(browser.pages().len(), 1, "the window keeps a tab");
            assert!(browser.recently_closed().is_empty());
            pause(4500).await;
            assert!(!dir.exists() && !cache.exists(), "WebKit wrote the container's data back");

            // Its number is not given out again, and the list is kept.
            let list = std::fs::read_to_string(data.path().join("containers.json")).unwrap();
            assert!(list.contains("Banking") && !list.contains("Work"));
        });
    }

    /// With SHOTS=directory, saves a picture of the screen there, to look at.
    async fn shot(name: &str) {
        let Ok(dir) = std::env::var("SHOTS") else { return };
        pause(700).await;
        let display = std::env::var("DISPLAY").unwrap();
        let args = ["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", "1280x900", "-i", &display, "-frames:v", "1"];
        let _ = std::process::Command::new("ffmpeg").args(args).arg(format!("{dir}/{name}.png")).status();
    }

    fn inside<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>, found: impl Fn(&T) -> bool) -> Option<T> {
        let mut below = vec![root.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = below.pop() {
            below.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
            if let Some(found) = widget.downcast_ref::<T>().filter(|w| found(w)) {
                return Some(found.clone());
            }
        }
        None
    }

    #[gtk::test]
    #[ignore]
    fn containers_in_menus_and_settings() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = site();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.window.set_default_size(1280, 900);
            browser.navigate(&base);
            loaded(&browser).await;
            for (container, pinned) in [(PERSONAL, false), (WORK, false), (3, true)] {
                browser.open_in(Some(container), &format!("{base}/{container}"), true);
                loaded(&browser).await;
                browser.tab_view().set_page_pinned(&browser.current().unwrap().page, pinned);
            }
            browser.tab_view().set_selected_page(&browser.pages()[3].page);
            let dark = |dark: bool| app.change(|s| s.scheme = if dark { crate::settings::Scheme::Dark } else { crate::settings::Scheme::Light });
            for (name, is_dark) in [("light", false), ("dark", true)] {
                dark(is_dark);
                shot(&format!("tabs-{name}")).await;
                app.change(|s| s.vertical_tabs = true);
                shot(&format!("sidebar-{name}")).await;
                app.change(|s| s.vertical_tabs = false);
            }

            // The main menu lists the containers on a page of its own.
            browser.ui.menu.popup();
            let entries = crate::menu::entries(&browser.ui.menu);
            for label in ["New Container Tab", "Personal", "Work", "Banking", "Shopping", "Manage Containers…"] {
                assert!(entries.iter().any(|e| e.0 == label), "{label} is not in the menu: {entries:?}");
            }
            let stack = inside::<gtk::Stack>(&browser.ui.menu.popover().unwrap(), |_| true).unwrap();
            stack.set_visible_child_name("containers");
            for (name, is_dark) in [("dark", true), ("light", false)] {
                dark(is_dark);
                shot(&format!("menu-{name}")).await;
            }
            let count = browser.pages().len();
            crate::menu::click(&browser.ui.menu, "New tab in Shopping");
            assert_eq!((browser.pages().len(), browser.current().unwrap().container()), (count + 1, Some(4)));
            assert!(!browser.ui.menu.popover().unwrap().is_visible());

            // A right click on the new-tab button does too, and a plain click still opens a plain tab.
            let button = browser.ui.tab_bar.end_action_widget().unwrap();
            let input = testing::Input::new();
            input.click(&button, 3, &[]);
            until("the list of containers", || inside::<gtk::Popover>(&button, |p| p.is_visible()).is_some()).await;
            assert_eq!(browser.pages().len(), count + 1, "the right click opened a tab");
            for (name, is_dark) in [("light", false), ("dark", true)] {
                dark(is_dark);
                shot(&format!("new-tab-button-{name}")).await;
            }
            let popover = inside::<gtk::Popover>(&button, |p| p.is_visible()).unwrap();
            inside::<gtk::Button>(&popover, |b| b.tooltip_text().is_some_and(|t| t == "New tab in Banking")).unwrap().emit_clicked();
            assert_eq!((browser.pages().len(), browser.current().unwrap().container()), (count + 2, Some(3)));
            until("the list to go", || inside::<gtk::Popover>(&button, |_| true).is_none()).await;
            // Holding the button down lists them too, and letting go then opens nothing.
            let root = button.root().unwrap();
            let middle = gtk::graphene::Point::new(button.width() as f32 / 2.0, button.height() as f32 / 2.0);
            let at = button.compute_point(&root, &middle).unwrap();
            let (dx, dy) = root.native().unwrap().surface_transform();
            input.move_to(at.x() + dx as f32, at.y() + dy as f32);
            input.send_button(1, true);
            until("the list after a long press", || inside::<gtk::Popover>(&button, |p| p.is_visible()).is_some()).await;
            input.send_button(1, false);
            pause(300).await;
            assert_eq!(browser.pages().len(), count + 2, "the long press opened a tab as well");
            inside::<gtk::Popover>(&button, |p| p.is_visible()).unwrap().popdown();
            until("the list to go", || inside::<gtk::Popover>(&button, |_| true).is_none()).await;
            input.click(&button, 1, &[]);
            until("a plain tab", || browser.pages().len() == count + 3).await;
            assert_eq!(browser.current().unwrap().container(), None);

            // Settings: the list, a new container, its name and colour, and deleting it.
            let prefs = crate::preferences::open(&browser, "privacy");
            let window = prefs.window.clone();
            until("the settings", || window.is_mapped()).await;
            let group = inside::<adw::PreferencesGroup>(&window, |g| g.title() == "Containers").expect("no Containers in the settings");
            let rows = || {
                let mut names = vec![];
                let mut below = vec![group.clone().upcast::<gtk::Widget>()];
                while let Some(widget) = below.pop() {
                    below.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                    names.extend(widget.downcast_ref::<adw::ActionRow>().map(|r| r.title().to_string()));
                }
                names.sort();
                names
            };
            assert_eq!(rows(), ["Banking", "Personal", "Shopping", "Work"]);
            let scroll = group.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>().unwrap();
            pause(300).await;
            let top = group.compute_bounds(&scroll.child().unwrap()).map_or(0.0, |b| b.y() as f64);
            scroll.vadjustment().set_value(top - 40.0);
            for (name, is_dark) in [("dark", true), ("light", false)] {
                dark(is_dark);
                shot(&format!("settings-{name}")).await;
            }
            testing::button(&window, "Add Container").unwrap().emit_clicked();
            let dialog = window.visible_dialog().expect("it asks for the new container's name");
            let name = inside::<adw::EntryRow>(&dialog, |_| true).unwrap();
            name.set_text("School");
            let green = inside::<gtk::ToggleButton>(&dialog, |b| b.tooltip_text().is_some_and(|t| t == "Green")).unwrap();
            green.set_active(true);
            inside::<gtk::ToggleButton>(&dialog, |b| b.tooltip_text().is_some_and(|t| t == "Star")).unwrap().set_active(true);
            let school = app.containers.all().last().cloned().unwrap();
            assert_eq!((school.id, school.name.as_str(), school.color, school.icon.as_str()), (5, "School", 3, "star"));
            assert_eq!(rows(), ["Banking", "Personal", "School", "Shopping", "Work"]);
            for (name, is_dark) in [("light", false), ("dark", true)] {
                dark(is_dark);
                shot(&format!("edit-{name}")).await;
            }
            dialog.force_close();

            // Renaming and recolouring reaches the tabs that are open.
            browser.open_in(Some(5), &base, true);
            loaded(&browser).await;
            let chip = || browser.containers.chip.borrow().as_ref().map(|c| c.label.text().to_string()).unwrap();
            assert_eq!(chip(), "School");
            testing::button(&inside::<adw::ActionRow>(&group, |r| r.title() == "School").unwrap(), "Rename, recolour or change the picture").unwrap().emit_clicked();
            let dialog = window.visible_dialog().unwrap();
            inside::<adw::EntryRow>(&dialog, |_| true).unwrap().set_text("Uni");
            inside::<gtk::ToggleButton>(&dialog, |b| b.tooltip_text().is_some_and(|t| t == "Purple")).unwrap().set_active(true);
            dialog.force_close();
            assert_eq!(chip(), "Uni");
            pause(200).await;
            let bar = selection::bar_tabs(&browser.ui.tab_bar);
            let tab = browser.current().unwrap();
            assert!(bar.iter().find(|(_, page)| *page == tab.page).unwrap().0.has_css_class("container-6"), "the tab kept the old colour");

            // Deleting asks first, then closes the container's tabs.
            let count = browser.pages().len();
            testing::button(&inside::<adw::ActionRow>(&group, |r| r.title() == "Uni").unwrap(), "Delete").unwrap().emit_clicked();
            let dialog = window.visible_dialog().and_downcast::<adw::AlertDialog>().expect("it deletes without asking");
            assert!(dialog.body().starts_with("Its tab closes."), "{}", dialog.body());
            for (name, is_dark) in [("dark", true), ("light", false)] {
                dark(is_dark);
                shot(&format!("delete-{name}")).await;
            }
            assert!(app.containers.get(5).is_some() && browser.pages().len() == count, "deleted before the answer");
            dialog.emit_by_name_with_details::<()>("response", glib::Quark::from_str("delete"), &[&"delete"]);
            dialog.force_close();
            until("the container to go", || app.containers.get(5).is_none() && rows().len() == 4).await;
            until("its tab to close", || browser.pages().len() == count - 1).await;
            until("its data to go", || !data.path().join("containers/5").exists()).await;
            window.close();
        });
    }

    /// Not a check: prints what the first tab in a container costs. Run with --nocapture.
    #[gtk::test]
    #[ignore]
    fn measure_the_first_container_tab() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = site();
        let (_second, other, _) = site();
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let me = std::process::id();
            let measure = |what: &'static str| async move {
                pause(3000).await;
                let processes = gio::spawn_blocking(move || crate::tasks::snapshot(me)).await.unwrap();
                let mut kinds: std::collections::BTreeMap<&str, (usize, u64)> = Default::default();
                for process in &processes {
                    let kind = kinds.entry(crate::tasks::kind(&process.name)).or_default();
                    *kind = (kind.0 + 1, kind.1 + process.memory);
                }
                let total: u64 = processes.iter().map(|p| p.memory).sum();
                let parts: Vec<_> = kinds.iter().map(|(kind, (count, memory))| format!("{kind} ×{count} {:.1} MB", *memory as f64 / 1e6)).collect();
                println!("MEASURE {what}: {:.1} MB in {} processes — {}", total as f64 / 1e6, processes.len(), parts.join(", "));
                total
            };
            browser.open(&base, true);
            loaded(&browser).await;
            let one = measure("one normal tab").await;
            browser.open(&other, true);
            loaded(&browser).await;
            let two = measure("a second normal tab, of another site").await;
            browser.open_in(Some(PERSONAL), &base, true);
            loaded(&browser).await;
            let first = measure("the first container tab").await;
            browser.open_in(Some(PERSONAL), &other, true);
            loaded(&browser).await;
            let second = measure("a second tab in that container, of another site").await;
            browser.open_in(Some(WORK), &base, true);
            loaded(&browser).await;
            let third = measure("a tab in a second container").await;
            let mb = |from: u64, to: u64| (to as f64 - from as f64) / 1e6;
            println!(
                "MEASURE a normal tab {:+.1} MB, the first container tab {:+.1} MB, another in it {:+.1} MB, a second container {:+.1} MB",
                mb(one, two), mb(two, first), mb(first, second), mb(second, third)
            );
        });
    }
}
