//! Containers: tabs that keep their own cookies and site data, so that one site can be signed in to
//! with several accounts. The list and its part of the settings are those of the Linux version
//! (core/src/containers.rs, widgets/src/containers.rs); here is what a window does with them:
//! opening a tab in one, moving a tab to another, and what shows which container a tab is in.
//!
//! A container's data is in `containers/<number>` of the profile. A private window has none.
use crate::browser::Browser;
use crate::settings_window;
use crate::shared::Shared;
use crate::tab::Tab;
use crate::webkit::{Events, View};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::containers::{COLORS, Container, List};
use r3dbrowser_widgets::containers::{Host, image, paintable};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

/// How long after a container is deleted its folder is removed once more, in seconds: WebKit
/// may still have had a file of it open the first time.
const AFTER_LAST_WRITE: u32 = 3;

/// What a window needs to show containers. Nothing is made, and nothing here does any work, until
/// one of its tabs is in a container.
#[derive(Default)]
pub struct Marks {
    used: Cell<bool>,
    /// The lines on the tabs of the tab bar are about to be set again.
    queued: Cell<bool>,
    chip: RefCell<Option<Chip>>,
    /// The part of the main menu that lists the containers, once the menu was opened.
    menu: RefCell<Option<gio::Menu>>,
}

/// The container's name at the end of the address bar.
struct Chip {
    root: gtk::Box,
    image: gtk::Image,
    label: gtk::Label,
    entry: gtk::Widget,
    /// What it shows, and whether the bookmark star is next to it.
    shown: RefCell<(Option<Container>, bool)>,
}

/// The classes of the Linux version's style for a colour to choose: one per colour, each setting
/// `--group`. The settings show the colours of containers with them.
pub fn css() -> String {
    let swatch = |(i, (_, [r, g, b])): (usize, &(&str, [u8; 3]))| format!(".group-{i} {{ --group: rgb({r} {g} {b}); }}\n");
    r3dbrowser_core::containers::css() + &COLORS.iter().enumerate().map(swatch).collect::<String>()
}

/// Every widget under `root`, itself included.
pub fn all_under(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = vec![root.clone()];
    let mut at = 0;
    while at < found.len() {
        let children: Vec<_> = std::iter::successors(found[at].first_child(), |child| child.next_sibling()).collect();
        found.extend(children);
        at += 1;
    }
    found
}

fn remove_folder(folder: &Path) -> bool {
    !folder.exists() || std::fs::remove_dir_all(folder).is_ok()
}

impl Shared {
    pub fn containers(&self) -> &List {
        self.accounts.containers.get_or_init(|| {
            let list = List::load(&self.data, &self.data);
            list.remove_strays(); // Of a container whose folder could not be removed when it was deleted.
            list
        })
    }

    /// How many tabs are open in a container.
    fn container_tabs(&self, id: u32) -> usize {
        self.windows.borrow().iter().map(|window| window.all.borrow().iter().filter(|tab| tab.accounts.container.get() == Some(id)).count()).sum()
    }

    /// A container was renamed or recoloured.
    fn containers_changed(&self) {
        for window in self.windows.borrow().clone() {
            window.containers_changed();
        }
    }

    /// Closes a container's tabs and removes it with all its data.
    pub async fn delete_container(self: &Rc<Self>, id: u32) -> bool {
        for window in self.windows.borrow().clone() {
            window.close_container(id);
        }
        if let Err(why) = self.containers().remove(id) {
            self.windows.borrow().last().inspect(|window| window.notify(&format!("Could not save the containers: {why}"), None));
        }
        // Its pages go a moment after their tabs, and WebKit lets go of the files with the last of them.
        glib::timeout_future(std::time::Duration::from_millis(300)).await;
        if let Some(engine) = self.engine.get() {
            engine.forget_container(id);
        }
        let folder = self.containers().dirs(id).0;
        let again = folder.clone();
        let gone = gio::spawn_blocking(move || remove_folder(&folder)).await.unwrap_or(false);
        // At the latest, what is left goes at the next start: see `containers`.
        glib::timeout_add_seconds_local_once(AFTER_LAST_WRITE, move || drop(gio::spawn_blocking(move || remove_folder(&again))));
        gone
    }
}

/// The settings window, for the part of it that lists the containers.
pub struct InSettings {
    browser: Rc<Browser>,
    /// Weak: the window holds the group that holds this.
    window: glib::WeakRef<adw::Window>,
}

impl Host for InSettings {
    fn containers(&self) -> &List {
        self.browser.containers()
    }

    fn toast(&self, text: &str) {
        settings_window::toast(text);
    }

    fn window(&self) -> gtk::Widget {
        // Asked for by a button in it, so it is there.
        self.window.upgrade().map_or_else(|| self.browser.window().clone().upcast(), |window| window.upcast())
    }

    fn containers_changed(&self) {
        self.browser.containers_changed_everywhere();
    }

    fn container_tabs(&self, id: u32) -> usize {
        self.browser.container_tabs(id)
    }

    async fn delete_container(self: &Rc<Self>, id: u32) {
        let shared: Rc<Shared> = Rc::clone(&self.browser);
        shared.delete_container(id).await;
    }
}

/// The Containers part of the settings window.
pub fn settings_group(browser: &Rc<Browser>, window: &adw::Window) -> adw::PreferencesGroup {
    let host = Rc::new(InSettings { browser: browser.clone(), window: window.downgrade() });
    let group = r3dbrowser_widgets::containers::settings_group(&host);
    // The group itself holds it only weakly, for a settings window that is the host: here it would
    // be gone at once, and every button of the group with it.
    group.connect_destroy(move |_| {
        let _ = &host;
    });
    group
}

impl Browser {
    fn containers_changed_everywhere(&self) {
        let shared: &Shared = self;
        shared.containers_changed();
    }

    /// A page for a tab: with the cookies of its container, of the private window, or of everyone else.
    pub fn view_for(self: &Rc<Self>, tab: &Tab, events: Rc<dyn Events>) -> Rc<View> {
        let container = tab.accounts.container.get().filter(|id| !self.private && self.containers().get(*id).is_some());
        if container.is_none() && tab.accounts.container.take().is_some() {
            self.mark_soon(); // Its container is gone.
        }
        let folder = container.map(|id| (id, self.containers().dirs(id).0)).filter(|(_, folder)| match std::fs::create_dir_all(folder) {
            Ok(()) => true,
            Err(why) => {
                self.notify(&format!("Could not create the container's folder: {why}"), None);
                false
            }
        });
        match folder {
            Some((id, folder)) => View::in_container(self.engine(), id, &folder, self.hwnd(), events),
            None => View::new(self.engine(), self.private, self.hwnd(), events),
        }
    }

    /// Puts a tab that has no page yet in a container, or in none.
    pub fn set_container(self: &Rc<Self>, tab: &Tab, container: Option<u32>) {
        let container = container.filter(|id| !self.private && self.containers().get(*id).is_some());
        if tab.accounts.container.replace(container) != container {
            let marks = &self.accounts.containers;
            marks.used.set(marks.used.get() || container.is_some());
            self.mark_soon();
            self.mark_row(tab);
            self.show_container();
            self.save_soon();
        }
    }

    pub fn new_container_tab(self: &Rc<Self>, container: u32) {
        if self.containers().get(container).is_none() {
            return; // Deleted while the menu that offered it was open.
        }
        let tab = self.add_tab("", None);
        self.set_container(&tab, Some(container));
        self.tabs.set_selected_page(tab.page());
    }

    /// Loads a tab's page again in another container, or in none. Its history comes along; what
    /// the page held does not, as that belongs to where it was signed in.
    pub fn move_to_container(self: &Rc<Self>, tab: &Rc<Tab>, container: Option<u32>) {
        if tab.accounts.container.get() == container || tab.extension().is_some() {
            return;
        }
        tab.sleep();
        self.set_container(tab, container);
        if self.current().is_some_and(|front| Rc::ptr_eq(&front, tab)) {
            tab.wake();
        }
    }

    /// Closes the tabs of a container that is being deleted.
    fn close_container(self: &Rc<Self>, container: u32) {
        let (theirs, others): (Vec<_>, Vec<_>) = self.all.borrow().iter().cloned().partition(|tab| tab.accounts.container.get() == Some(container));
        if theirs.is_empty() {
            return;
        }
        if others.is_empty() {
            self.open("", true); // The window stays.
        }
        for tab in theirs {
            tab.sleep(); // Its page goes now, not when the tab has finished closing.
            self.close_page(tab.page());
        }
    }

    /// A container was renamed or recoloured.
    fn containers_changed(self: &Rc<Self>) {
        if self.accounts.containers.used.get() {
            self.mark_soon();
            self.show_container();
            let tabs = self.all.borrow().clone();
            tabs.iter().for_each(|tab| self.mark_row(tab));
        }
    }

    // ---- What shows a tab's container ----

    /// Sets the lines on the tabs of the tab bar in a moment.
    pub fn mark_soon(self: &Rc<Self>) {
        let marks = &self.accounts.containers;
        if !marks.used.get() || marks.queued.replace(true) {
            return;
        }
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = this)]
            self,
            move || this.mark_tabs()
        ));
    }

    /// The tab bar has a widget for each tab. libadwaita has no call for them, but each has a `page`.
    fn mark_tabs(&self) {
        self.accounts.containers.queued.set(false);
        let page_of = |widget: &gtk::Widget| -> Option<adw::TabPage> {
            let named = widget.css_name() == "tab" && widget.find_property("page").is_some();
            named.then(|| widget.property_value("page").get().ok().flatten()).flatten()
        };
        for widget in all_under(self.tab_bar()) {
            let Some(tab) = page_of(&widget).and_then(|page| self.tab_of(&page)) else { continue };
            let class = self.container_of(&tab).map(|container| container.class());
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

    /// The container of a tab, for tests and for what lists tabs.
    pub fn container_of(&self, tab: &Tab) -> Option<Container> {
        tab.accounts.container.get().and_then(|id| self.containers().get(id))
    }

    /// Shows the container of the tab in front in the address bar.
    fn show_container(&self) {
        let Some(tab) = self.current() else { return };
        let marks = &self.accounts.containers;
        if tab.accounts.container.get().is_none() && marks.chip.borrow().is_none() {
            return;
        }
        let state = (self.container_of(&tab), !tab.uri().is_empty());
        if marks.chip.borrow().is_none() {
            let Some(chip) = self.make_chip() else { return };
            marks.chip.replace(Some(chip));
        }
        let chip = marks.chip.borrow();
        let Some(chip) = chip.as_ref() else { return };
        if *chip.shown.borrow() == state {
            return;
        }
        let text = std::iter::successors(chip.entry.first_child(), |c| c.next_sibling()).find(|c| c.is::<gtk::Text>());
        for class in chip.root.css_classes().iter().filter(|c| c.starts_with("container-") && *c != "container-chip") {
            chip.root.remove_css_class(class);
        }
        chip.root.set_visible(state.0.is_some());
        let mut room = 0;
        if let Some(container) = &state.0 {
            chip.image.set_paintable(Some(&paintable(container)));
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
    fn make_chip(&self) -> Option<Chip> {
        let header = all_under(self.window().upcast_ref()).into_iter().find_map(|widget| widget.downcast::<adw::HeaderBar>().ok())?;
        let entry = header.title_widget()?;
        let image = gtk::Image::builder().pixel_size(14).build();
        let label = gtk::Label::new(None);
        let root = gtk::Box::builder().spacing(5).halign(gtk::Align::End).valign(gtk::Align::Center).can_target(false).css_classes(["container-chip"]).build();
        root.append(&image);
        root.append(&label);
        let layer = gtk::Overlay::builder().hexpand(true).build();
        header.set_title_widget(gtk::Widget::NONE);
        layer.set_child(Some(&entry));
        layer.add_overlay(&root);
        header.set_title_widget(Some(&layer));
        Some(Chip { root, image, label, entry, shown: RefCell::new((None, false)) })
    }

    /// For tests: what the address bar says of the tab in front.
    #[cfg(test)]
    pub fn container_shown(&self) -> Option<String> {
        let chip = self.accounts.containers.chip.borrow();
        chip.as_ref().filter(|chip| chip.root.is_visible()).map(|chip| chip.label.text().into())
    }

    // ---- Menus ----

    /// What the whole browser keeps for accounts.rs. `accounts` alone is this window's.
    pub fn accounts_of_all(&self) -> &crate::accounts::OfBrowser {
        let shared: &Shared = self;
        &shared.accounts
    }

    /// The first private window of a row opens: sites are to read something else there than in the
    /// ordinary ones, and than in the private windows before.
    fn renew_private_seeds(&self) {
        let others = self.windows.borrow().iter().filter(|window| window.private && window.id != self.id).count();
        if self.private && others == 0 {
            self.accounts_of_all().private_seeds.take();
            if let Some(engine) = self.engine.get() {
                engine.set_scripts(self.scripts());
            }
        }
    }

    pub fn connect_containers(self: &Rc<Self>) {
        self.renew_private_seeds();
        self.connect_group_menu();
        self.tabs.connect_selected_page_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.show_container()
        ));
        // The tab bar makes a new widget for a tab that arrives, is pinned or changes places.
        self.tabs.connect_page_attached(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, page, _| {
                // One that comes from another window may be the first here to be in a container.
                if this.tab_of(page).is_some_and(|tab| tab.accounts.container.get().is_some()) {
                    this.accounts.containers.used.set(true);
                }
                this.mark_soon();
            }
        ));
        self.tabs.connect_page_detached(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _, _| this.mark_soon()
        ));
        self.tabs.connect_page_reordered(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _, _| this.mark_soon()
        ));
        self.tabs.connect_n_pinned_pages_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.mark_soon()
        ));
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
            self.window().add_action(&action);
        };
        action("new-container-tab", |this, id| this.new_container_tab(id));
        // Zero stands for no container.
        action("reopen-in-container", |this, id| {
            if let Some(tab) = this.target() {
                this.move_to_container(&tab, Some(id).filter(|id| *id != 0));
            }
        });
        let manage = gio::SimpleAction::new("manage-containers", None);
        manage.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _| settings_window::open(&this, "privacy")
        ));
        self.window().add_action(&manage);

        // The menu of a tab, after the browser has filled it.
        self.tabs.connect_setup_menu(clone!(
            #[weak(rename_to = this)]
            self,
            move |tabs, page| {
                let menu = tabs.menu_model().and_downcast::<gio::Menu>();
                if let (Some(menu), Some(tab)) = (menu, page.and_then(|page| this.tab_of(page))) {
                    this.add_container_menu(&tab, &menu);
                }
            }
        ));
        // The main menu, which is made when it is first opened.
        let menus = all_under(self.window().upcast_ref()).into_iter().filter_map(|widget| widget.downcast::<gtk::MenuButton>().ok());
        if let Some(button) = menus.into_iter().find(|button| button.is_primary()) {
            button.connect_active_notify(clone!(
                #[weak(rename_to = this)]
                self,
                move |button| {
                    if button.is_active() {
                        this.list_containers(button);
                        this.list_groups(button);
                    }
                }
            ));
        }
        // Right-click on the button for a new tab lists the containers.
        let buttons = all_under(self.tab_bar()).into_iter().filter(|widget| widget.has_css_class("new-tab-button"));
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
        }
    }

    /// "New Container Tab" in the main menu, with the containers as they are now.
    fn list_containers(&self, button: &gtk::MenuButton) {
        let Some(model) = button.menu_model().and_downcast::<gio::Menu>() else { return };
        let marks = &self.accounts.containers;
        if marks.menu.borrow().is_none() {
            let (section, list) = (gio::Menu::new(), gio::Menu::new());
            section.append_submenu(Some("New Container Tab"), &list);
            model.insert_section(1, None, &section);
            marks.menu.replace(Some(list));
        }
        let list = marks.menu.borrow();
        let Some(list) = list.as_ref() else { return };
        list.remove_all();
        let entries = gio::Menu::new();
        for container in self.containers().all() {
            // An underscore would underline the letter after it.
            let item = gio::MenuItem::new(Some(&container.label().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.new-container-tab"), Some(&container.id.to_variant()));
            entries.append_item(&item);
        }
        list.append_section(None, &entries);
        let manage = gio::Menu::new();
        manage.append(Some("Manage Containers…"), Some("win.manage-containers"));
        list.append_section(None, &manage);
    }

    /// The containers to open a tab in, under the button for a new tab. Made for this one use.
    fn show_new_tab_menu(self: &Rc<Self>, button: &gtk::Widget) {
        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["menu-page", "container-menu"]).build();
        let popover = gtk::Popover::builder().child(&page).css_classes(["main-menu"]).build();
        page.append(&gtk::Label::builder().label("New container tab").xalign(0.0).css_classes(["menu-caption"]).build());
        let entry = |picture: &gtk::Image, label: &str| {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.append(picture);
            line.append(&gtk::Label::builder().label(label).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build());
            gtk::Button::builder().child(&line).css_classes(["flat", "menu-item"]).build()
        };
        for container in self.containers().all() {
            let button = entry(&image(&container, 16), container.label());
            button.set_tooltip_text(Some(&format!("New tab in {}", container.label())));
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                popover,
                move |_| {
                    popover.popdown();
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
            #[weak]
            popover,
            move |_| {
                popover.popdown();
                settings_window::open(&this, "privacy");
            }
        ));
        page.append(&manage);
        popover.set_parent(button);
        popover.connect_closed(|popover| {
            // After the chosen entry has run.
            glib::idle_add_local_once(clone!(
                #[strong]
                popover,
                move || popover.unparent()
            ));
        });
        popover.popup();
    }

    /// "Reopen in Container" for the tab menu.
    pub fn add_container_menu(&self, tab: &Tab, menu: &gio::Menu) {
        if self.private || tab.extension().is_some() {
            return;
        }
        let list = gio::Menu::new();
        let add = |label: &str, id: u32| {
            let item = gio::MenuItem::new(Some(&label.replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.reopen-in-container"), Some(&id.to_variant()));
            list.append_item(&item);
        };
        let now = tab.accounts.container.get();
        for container in self.containers().all().iter().filter(|container| Some(container.id) != now) {
            add(container.label(), container.id);
        }
        if now.is_some() {
            add("No Container", 0);
        }
        let section = gio::Menu::new();
        section.append_submenu(Some("Reopen in Container"), &list);
        // Before the section that closes tabs, which is the last.
        menu.insert_section((menu.n_items() - 1).max(0), None, &section);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts_tests::{passed, pause, serve, start, title, until};

    const PERSONAL: u32 = 1;
    const WORK: u32 = 2;

    /// A page that says which cookies it was sent and leaves one named after its path.
    fn serve_cookies() -> String {
        serve(|path, request| {
            let sent = request.lines().find_map(|line| line.strip_prefix("Cookie: ")).unwrap_or("none").to_string();
            let name = path.trim_matches('/').replace(['.', '?'], "");
            let cookie = if name == "faviconico" { String::new() } else { format!("Set-Cookie: {name}=1; Max-Age=9999\r\n") };
            (cookie, format!("<!doctype html><title>Cookies {sent}</title>"))
        })
    }

    fn texts(under: &gtk::Widget) -> Vec<String> {
        all_under(under).iter().filter_map(|widget| widget.downcast_ref::<gtk::Label>().map(|label| label.label().into())).collect()
    }

    /// usage: cargo test -- --ignored --nocapture containers_keep_their_cookies_apart
    #[test]
    #[ignore]
    fn containers_keep_their_cookies_apart() {
        let (data, _app, browser) = start();
        let site = serve_cookies();
        glib::MainContext::default().block_on(async {
            let new_tab_in = |container: u32| WidgetExt::activate_action(browser.window(), "win.new-container-tab", Some(&container.to_variant())).unwrap();
            let load = |path: &str| browser.current().unwrap().load(&format!("{site}/{path}"));
            browser.open(&format!("{site}/plain"), true);
            until("a first visit", || title(&browser) == "Cookies none").await;
            assert!(browser.container_shown().is_none() && browser.engine().containers_used() == 0, "nothing of containers is made before one is used");
            assert!(!data.path().join("containers").exists());

            new_tab_in(PERSONAL);
            until("a tab in a container opens", || browser.tabs.n_pages() == 3 && browser.current().is_some_and(|tab| tab.is_blank())).await;
            until("the address bar names the container", || browser.container_shown().as_deref() == Some("Personal")).await;
            load("personal");
            until("it knows no cookie of the ordinary tabs", || title(&browser) == "Cookies none").await;
            new_tab_in(PERSONAL);
            until("a second tab in it", || browser.tabs.n_pages() == 4).await;
            load("again");
            until("which has the cookie of the first", || title(&browser) == "Cookies personal=1").await;
            new_tab_in(WORK);
            until("a tab in another container", || browser.tabs.n_pages() == 5).await;
            load("work");
            until("which knows neither", || title(&browser) == "Cookies none").await;
            until("and is named as its own", || browser.container_shown().as_deref() == Some("Work")).await;
            browser.open(&format!("{site}/third"), true);
            until("an ordinary tab has only the ordinary cookie", || title(&browser) == "Cookies plain=1").await;
            assert!(browser.container_shown().is_none(), "an ordinary tab is named as in a container");
            assert_eq!(browser.engine().containers_used(), 2);
            assert!(data.path().join("containers").join("1").is_dir() && data.path().join("containers").join("2").is_dir());

            // The tab in front, loaded again in a container: it is signed in as that one is.
            let moved = browser.current().unwrap();
            WidgetExt::activate_action(browser.window(), "win.reopen-in-container", Some(&PERSONAL.to_variant())).unwrap();
            until("the tab is loaded again in the container", || title(&browser).contains("personal=1") && title(&browser).contains("again=1")).await;
            assert!(!title(&browser).contains("plain=1") && Rc::ptr_eq(&moved, &browser.current().unwrap()), "{}", title(&browser));
            assert_eq!(browser.container_of(&moved).map(|container| container.id), Some(PERSONAL));

            // What is kept of the tabs says where each belongs, and they come back there.
            browser.save_tabs();
            let kept: Vec<Option<u32>> = browser.saved_tabs()[0].tabs.iter().map(|tab| tab.container).collect();
            assert_eq!(kept, [None, Some(PERSONAL), Some(PERSONAL), Some(WORK), Some(PERSONAL)]);

            // The settings list them, and a private window has none.
            settings_window::open(&browser, "privacy");
            let settings = || gtk::Window::list_toplevels().into_iter().find(|window| window.downcast_ref::<gtk::Window>().is_some_and(|w| w.title().as_deref() == Some("Settings")));
            until("the settings list the containers", || settings().is_some_and(|window| ["Containers", "Personal", "Work", "Banking", "Shopping"].iter().all(|wanted| texts(&window).iter().any(|text| text == wanted)))).await;
            settings().and_downcast::<gtk::Window>().unwrap().close();
            let private = browser.open_window(true);
            assert!(private.window().lookup_action("new-container-tab").is_none(), "a private window has containers");
            private.window().close();
            until("the private window is closed", || browser.windows.borrow().len() == 1).await;
            drop(private);

            // Deleting one closes its tabs, and its data goes.
            let shared: Rc<Shared> = Rc::clone(&browser);
            let gone = shared.delete_container(WORK).await;
            println!("the folder of the deleted container {}", if gone { "is gone" } else { "is still there, until the next start" });
            assert!(browser.containers().get(WORK).is_none() && browser.engine().containers_used() == 1);
            until("its tab is closed", || browser.tabs.n_pages() == 5 && browser.container_tabs(WORK) == 0).await;
            pause(4000).await;
            println!("after a moment its folder {}", if data.path().join("containers").join("2").exists() { "is still there" } else { "is gone" });
            new_tab_in(WORK);
            pause(500).await;
            assert_eq!(browser.tabs.n_pages(), 5, "a deleted container still opens tabs");
        });
        passed("containers_keep_their_cookies_apart");
    }
}
