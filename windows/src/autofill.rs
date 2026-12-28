//! Filling in logins: by themselves as a page opens, from a list under the field, and the offer to
//! keep one. The scripts are those of the Linux version (src/page.js and src/fill.js), in a world
//! the page cannot reach. A password stays here until the user picks it; the only exception is the
//! one login of a site, which may be filled in unasked.
//!
//! What floats over the page here is a window of its own, as WebKit's covers everything else.
use crate::browser::Browser;
use crate::password_window;
use crate::passwords::{self, Entry, Login, fills_unasked, generate, site};
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib, pango};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP};

/// A list takes no clicks before it has been on screen this long: a page could otherwise bring it
/// up right under a click that was meant for something else.
const GUARD: Duration = Duration::from_millis(500);
/// The page gets the keyboard back after a pick, and says that its field has the focus. That opens no list.
const QUIET: Duration = Duration::from_millis(700);

/// What a tab remembers for filling in its forms.
#[derive(Default)]
pub struct State {
    list: RefCell<Option<Rc<List>>>,
    /// What the field holds, which the list is filtered by.
    filter: RefCell<String>,
    /// The login filled in last: the one to use when the password is asked for on a second page.
    picked: RefCell<Option<Entry>>,
    /// Typed into the page and not sent yet.
    typed: RefCell<Option<Login>>,
    /// When something was picked last.
    chosen: Cell<Option<Instant>>,
    /// The offer to keep a login. It waits for an answer.
    offer: RefCell<Option<gtk::Popover>>,
    /// Goes up with every list opened or closed.
    request: Cell<u32>,
}

#[derive(Clone)]
enum Pick {
    Login(Entry),
    New(String),
    Manage,
}

struct Item {
    title: String,
    subtitle: String,
    pick: Pick,
}

struct List {
    popover: gtk::Popover,
    rows: gtk::ListBox,
    items: Vec<Item>,
    /// The items in the list now, by their place in `items`.
    shown: RefCell<Vec<usize>>,
    /// The document the list was made for.
    origin: String,
    since: Cell<Instant>,
    /// The field lost the focus while the pointer was in the list, as it does from a click there.
    left: Cell<bool>,
    pointer: gtk::EventControllerMotion,
}

/// Takes a popover off the page. Not all at once: this may run inside one of its own signals.
fn put_away(popover: &gtk::Popover) {
    popover.popdown();
    let popover = popover.clone();
    glib::idle_add_local_once(move || popover.unparent());
}

impl List {
    fn show(&self, filter: &str) {
        let wanted = filter.trim().to_lowercase();
        // What is in the field already may be one of these: that is no reason to hide the others.
        let all = wanted.is_empty() || (self.shown.borrow().is_empty() && self.items.iter().any(|i| i.title.to_lowercase() == wanted));
        let fits = |item: &Item| all || !matches!(item.pick, Pick::Login(_)) || item.title.to_lowercase().contains(&wanted);
        let shown: Vec<usize> = (0..self.items.len()).filter(|i| fits(&self.items[*i])).collect();
        if shown != *self.shown.borrow() {
            self.rows.remove_all();
            for i in &shown {
                self.rows.append(&row(&self.items[*i]));
            }
            self.shown.replace(shown);
        }
        if self.shown.borrow().iter().all(|i| matches!(self.items[*i].pick, Pick::Manage)) {
            self.popover.popdown();
        } else if !self.popover.is_visible() {
            self.since.set(Instant::now());
            self.popover.popup();
        }
    }

    fn step(&self, by: i32) {
        let count = self.shown.borrow().len() as i32;
        let next = match self.rows.selected_row().map(|row| row.index()) {
            None if by > 0 => 0,
            None => count - 1,
            Some(now) => (now + by).rem_euclid(count),
        };
        self.rows.select_row(self.rows.row_at_index(next).as_ref());
    }
}

fn row(item: &Item) -> gtk::ListBoxRow {
    let icon = if matches!(item.pick, Pick::Manage) { "preferences-system-symbolic" } else { "dialog-password-symbolic" };
    let line = gtk::Box::builder().spacing(10).margin_top(5).margin_bottom(5).build();
    line.append(&gtk::Image::builder().icon_name(icon).css_classes(["symbol"]).build());
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
    let label = |text: &str, classes: &[&str]| gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes(classes.to_vec()).build();
    text.append(&label(&item.title, &[]));
    if !item.subtitle.is_empty() {
        text.append(&label(&item.subtitle, &["caption", "hint"]));
    }
    line.append(&text);
    let row = gtk::ListBoxRow::builder().child(&line).can_focus(false).build();
    if matches!(item.pick, Pick::Manage) {
        row.add_css_class("section");
    }
    row
}

impl State {
    /// The tab came to the front, or went behind another one.
    pub fn in_front(&self, front: bool) {
        let offer = self.offer.borrow().clone();
        if let Some(offer) = offer {
            if front { offer.popup() } else { offer.popdown() }
        }
    }

    fn end_offer(&self) {
        let offer = self.offer.take(); // Ends the borrow: closing runs handlers.
        if let Some(offer) = offer {
            put_away(&offer);
        }
    }
}

impl Drop for State {
    /// The tab is closed. What hangs on it has to go first.
    fn drop(&mut self) {
        let list = self.list.take().map(|list| list.popover.clone());
        for popover in list.into_iter().chain(self.offer.take()) {
            popover.unparent();
        }
    }
}

impl Tab {
    pub fn close_list(&self) {
        self.forms.request.update(|n| n.wrapping_add(1));
        let list = self.forms.list.take();
        if let Some(list) = list {
            put_away(&list.popover);
        }
    }
}

impl Browser {
    /// Something `page.js` says about the forms in a page of `origin`.
    pub fn form_message(self: &Rc<Self>, tab: &Rc<Tab>, origin: &str, message: &str) {
        let Ok(message) = serde_json::from_str::<Value>(message) else { return };
        if message["type"] == "edited" {
            return tab.edited.set(true);
        }
        if message["type"] == "icons" {
            let addresses = message["addresses"].as_array().into_iter().flatten().filter_map(|address| address.as_str().map(String::from)).collect();
            return self.find_icon(tab, message["page"].as_str().unwrap_or_default().into(), addresses);
        }
        let Some(origin) = passwords::origin(origin) else { return };
        let text = |key: &str| message[key].as_str().unwrap_or_default().to_string();
        let state = &tab.forms;
        match message["type"].as_str() {
            Some("login-form") if message["fill"] == true => self.fill_login(tab, &origin, &message),
            Some("login-typed") => drop(state.typed.replace(Some(Login { origin, username: text("username"), password: text("password") }))),
            Some("login-sent") => {
                if let Some(login) = state.typed.take() {
                    self.offer_to_save(tab, login);
                }
            }
            Some("field") => {
                tab.close_list();
                state.filter.replace(text("value"));
                if state.chosen.get().is_none_or(|when| when.elapsed() > QUIET) {
                    self.open_list(tab, origin, &message);
                }
            }
            Some("field-text") => {
                state.filter.replace(text("value"));
                let list = state.list.borrow().clone();
                // A password being typed is nobody else's choice, and nothing to look for.
                let secret = list.as_ref().is_some_and(|l| l.items.iter().any(|i| matches!(i.pick, Pick::New(_))));
                let typing = text("value").is_empty() && message["empty"] == false;
                match list {
                    Some(_) if secret || typing => tab.close_list(),
                    Some(list) => list.show(&text("value")),
                    None => {}
                }
            }
            Some("field-gone") if message["blur"] == true => {
                // A click on the list takes the keyboard from the page, and the page says so
                // before the pointer is known to be in the list.
                let request = state.request.get();
                glib::timeout_add_local_once(Duration::from_millis(120), clone!(
                    #[weak]
                    tab,
                    move || {
                        let list = tab.forms.list.borrow().clone();
                        match list.filter(|l| l.pointer.contains_pointer()) {
                            _ if tab.forms.request.get() != request => {}
                            Some(list) => list.left.set(true),
                            None => tab.close_list(),
                        }
                    }
                ));
            }
            Some("field-gone") => tab.close_list(),
            _ => {}
        }
    }

    /// Runs `fill.js`, which refuses if the page is not of `origin` any more. `done` gets what it
    /// says, if it filled something in.
    fn fill(&self, tab: &Tab, origin: &str, what: &str, data: &Value, done: impl FnOnce(Value) + 'static) {
        if let Some(view) = tab.view() {
            let arguments = [("url", origin), ("what", what), ("data", &data.to_string())];
            view.call(include_str!("../../src/fill.js"), &arguments, move |said| {
                if let Some(said) = said.and_then(|said| serde_json::from_str(&said).ok()) {
                    done(said);
                }
            });
        }
    }

    /// Fills in the site's only login, or the one that the sign-in began with. `form` is what
    /// `page.js` says about the login form it found.
    fn fill_login(&self, tab: &Tab, origin: &str, form: &Value) {
        if !self.settings.borrow().fill_logins || !fills_unasked(origin) {
            return;
        }
        let Ok(vault) = self.vault() else { return };
        let mut entries = vault.at(origin).unwrap_or_default();
        // Where only a password is asked for, whose it is was settled on the page before.
        let picked = tab.forms.picked.borrow().clone().filter(|_| form["user"] == false);
        match form["name"].as_str() {
            Some(name) if !name.is_empty() => entries.retain(|e| e.username == name),
            _ => {
                if let Some(picked) = picked.filter(|p| entries.contains(p)) {
                    entries = vec![picked];
                }
            }
        }
        let [entry] = &entries[..] else { return };
        if let Ok(Some(password)) = vault.secret(entry) {
            self.fill(tab, origin, "login-auto", &json!({ "username": entry.username, "password": password }), |_| {});
        }
    }

    /// What can be filled into a field, with the way to all passwords at the end; or nothing.
    fn items(&self, field: &Value, origin: &str) -> Vec<Item> {
        let mut items = Vec::new();
        match field["group"].as_str() {
            Some("login") if field["secret"] == false || field["empty"] == true => {
                for entry in self.vault().and_then(|vault| vault.at(origin)).unwrap_or_default() {
                    items.push(Item {
                        title: if entry.username.is_empty() { "No username".into() } else { entry.username.clone() },
                        subtitle: format!("{}  ••••••••", site(origin)),
                        pick: Pick::Login(entry),
                    });
                }
            }
            // Only where keeping it will be offered: a password nobody knows would lock the user out.
            // Nor where it cannot be a long one.
            Some("new-password") if self.offers_for(origin) && field["empty"] == true && !(0..12).contains(&field["most"].as_i64().unwrap_or(-1)) => {
                let password = generate(field["most"].as_u64().unwrap_or(20).min(20) as usize);
                items.push(Item { title: "Use a Strong Password".into(), subtitle: password.clone(), pick: Pick::New(password) });
            }
            _ => {}
        }
        if !items.is_empty() {
            items.push(Item { title: "Manage Passwords".into(), subtitle: String::new(), pick: Pick::Manage });
        }
        items
    }

    fn offers_for(&self, origin: &str) -> bool {
        let settings = self.settings.borrow();
        settings.offer_passwords && !settings.never_save.contains(origin) && !self.private
    }

    fn open_list(self: &Rc<Self>, tab: &Rc<Tab>, origin: String, field: &Value) {
        let items = self.items(field, &origin);
        let over = &tab.stack;
        if items.is_empty() || !over.is_mapped() {
            return;
        }
        // From the page's pixels to ours: zoom, and whatever else lies between the two.
        let number = |key: &str| field[key].as_f64().unwrap_or_default();
        let scale = f64::from(over.width()) / number("view").max(1.0) * number("scale").max(0.01);
        let place = |key: &str| (number(key) * scale) as i32;
        let place = gdk::Rectangle::new(place("left"), place("top"), place("width").max(1), place("height").max(1));
        let Some(place) = place.intersect(&gdk::Rectangle::new(0, 0, over.width(), over.height())) else { return };

        let rows = gtk::ListBox::builder().css_classes(["suggestions"]).can_focus(false).selection_mode(gtk::SelectionMode::Browse).build();
        rows.set_size_request(place.width().clamp(260, 420), -1);
        let popover = gtk::Popover::builder()
            .child(&rows)
            .autohide(false)
            .has_arrow(false)
            .can_focus(false)
            .position(gtk::PositionType::Bottom)
            .halign(gtk::Align::Start)
            .pointing_to(&place)
            .css_classes(["suggestions"])
            .build();
        popover.set_parent(over);
        let list = Rc::new(List {
            popover,
            rows,
            items,
            shown: RefCell::default(),
            origin,
            since: Cell::new(Instant::now()),
            left: Cell::default(),
            pointer: gtk::EventControllerMotion::new(),
        });
        list.popover.add_controller(list.pointer.clone());
        list.pointer.connect_leave(clone!(
            #[weak]
            list,
            #[weak]
            tab,
            move |_| {
                if list.left.get() {
                    tab.close_list();
                }
            }
        ));
        list.rows.connect_row_activated(clone!(
            #[weak]
            list,
            #[weak]
            tab,
            #[weak(rename_to = this)]
            self,
            move |_, row| this.choose(&tab, &list, row.index())
        ));
        tab.forms.list.replace(Some(list.clone()));
        let filter = tab.forms.filter.borrow().clone();
        list.show(&filter);
    }

    /// A key pressed in the page while its list is open. Returns whether the list took it.
    pub fn list_key(self: &Rc<Self>, tab: &Rc<Tab>, key: u16) -> bool {
        let list = tab.forms.list.borrow().clone();
        let Some(list) = list.filter(|list| list.popover.is_visible()) else { return false };
        match key {
            VK_DOWN => list.step(1),
            VK_UP => list.step(-1),
            VK_ESCAPE => tab.close_list(),
            VK_RETURN => match list.rows.selected_row() {
                Some(row) => self.choose(tab, &list, row.index()),
                None => return false,
            },
            _ => return false,
        }
        true
    }

    fn choose(self: &Rc<Self>, tab: &Rc<Tab>, list: &List, row: i32) {
        if list.since.get().elapsed() < GUARD {
            return;
        }
        let Some(pick) = list.shown.borrow().get(row as usize).map(|i| list.items[*i].pick.clone()) else { return };
        let origin = list.origin.clone();
        tab.forms.chosen.set(Some(Instant::now()));
        tab.close_list();
        let tab = tab.clone();
        match pick {
            Pick::Manage => return password_window::open(self),
            Pick::Login(entry) => match self.vault().and_then(|vault| vault.secret(&entry)) {
                Ok(Some(password)) => {
                    let data = json!({ "username": entry.username, "password": password });
                    self.fill(&tab.clone(), &origin, "login", &data, move |_| drop(tab.forms.picked.replace(Some(entry))));
                }
                Ok(None) => self.notify("Windows does not open this password for you. Was the password of your Windows account reset?", None),
                Err(why) => self.notify(&format!("Could not read the passwords: {why:#}"), None),
            },
            Pick::New(password) => {
                let data = json!({ "password": password });
                self.fill(&tab.clone(), &origin.clone(), "new-password", &data, move |said| {
                    let username = said["username"].as_str().unwrap_or_default().to_string();
                    tab.forms.typed.replace(Some(Login { origin, username, password }));
                });
            }
        }
        self.focus_page();
    }

    /// Offers to keep a login that was just sent, unless it is known already or unwanted.
    fn offer_to_save(self: &Rc<Self>, tab: &Rc<Tab>, login: Login) {
        if !self.offers_for(&login.origin) {
            return;
        }
        let known = |vault: &passwords::Vault| {
            let entry = Entry { origin: login.origin.clone(), username: login.username.clone() };
            Ok((vault.secret(&entry)?, vault.at(&login.origin)?.contains(&entry)))
        };
        let Ok((secret, update)) = self.vault().and_then(known) else { return };
        if secret.as_ref() == Some(&login.password) {
            return;
        }
        // The whole origin: "http://" and an unusual port are part of where the password goes.
        let text = match login.username.as_str() {
            "" => format!("For {}", login.origin),
            name => format!("For {name} on {}", login.origin),
        };
        let (heading, yes) = if update { ("Update Password?", "Update") } else { ("Save Password?", "Save") };
        let origin = login.origin.clone();
        let save = move |this: &Rc<Browser>| {
            if let Err(why) = this.vault().and_then(|vault| vault.save(&login)) {
                this.notify(&format!("Could not save the password: {why:#}"), None);
            }
        };
        let never = move |this: &Rc<Browser>| {
            this.settings.borrow_mut().never_save.insert(origin.clone());
            this.save_settings();
        };
        self.show_offer(tab, heading, &text, vec![(yes, Box::new(save)), ("Not Now", Box::new(|_| {})), ("Never Here", Box::new(never))]);
    }

    /// A small window in the page's top right corner that stays until it is answered. Each button
    /// closes it, then runs its action.
    fn show_offer(self: &Rc<Self>, tab: &Rc<Tab>, heading: &str, text: &str, buttons: Vec<(&str, Box<dyn Fn(&Rc<Browser>)>)>) {
        tab.forms.end_offer();
        let panel = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(8).margin_bottom(8).margin_start(8).margin_end(8).build();
        panel.append(&gtk::Label::builder().label(heading).xalign(0.0).css_classes(["heading"]).build());
        panel.append(&gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).max_width_chars(38).build());
        let line = gtk::Box::builder().spacing(8).margin_top(8).homogeneous(true).build();
        for (i, (label, action)) in buttons.into_iter().enumerate() {
            let button = gtk::Button::builder().label(label).build();
            if i == 0 {
                button.add_css_class("suggested-action");
            }
            button.connect_clicked(clone!(
                #[weak]
                tab,
                #[weak(rename_to = this)]
                self,
                move |_| {
                    tab.forms.end_offer();
                    action(&this);
                    this.focus_page();
                }
            ));
            line.append(&button);
        }
        panel.append(&line);
        let over = &tab.stack;
        let popover = gtk::Popover::builder()
            .child(&panel)
            .autohide(false)
            .has_arrow(false)
            .position(gtk::PositionType::Bottom)
            .halign(gtk::Align::End)
            .pointing_to(&gdk::Rectangle::new(over.width() - 8, 0, 1, 1))
            .build();
        popover.set_parent(over);
        tab.forms.offer.replace(Some(popover.clone()));
        if over.is_mapped() {
            popover.popup();
        }
    }

    /// For tests: the offer that is open, as its heading, and a way to press one of its buttons.
    #[cfg(test)]
    pub fn offered(&self, tab: &Tab) -> Option<(String, Vec<gtk::Button>)> {
        let offer = tab.forms.offer.borrow().clone().filter(|offer| offer.is_visible())?;
        let panel = offer.child()?;
        let heading = panel.first_child().and_downcast::<gtk::Label>()?.label().to_string();
        let first = panel.last_child()?.first_child();
        let buttons = std::iter::successors(first, |button| button.next_sibling()).filter_map(|button| button.downcast().ok()).collect();
        Some((heading, buttons))
    }

    /// For tests: what is selected in the open list.
    #[cfg(test)]
    pub fn selected_login(&self, tab: &Tab) -> Option<i32> {
        tab.forms.list.borrow().as_ref().and_then(|list| list.rows.selected_row()).map(|row| row.index())
    }

    /// For tests: the titles in the open list.
    #[cfg(test)]
    pub fn listed(&self, tab: &Tab) -> Vec<String> {
        let list = tab.forms.list.borrow().clone().filter(|list| list.popover.is_visible());
        list.map(|list| list.shown.borrow().iter().map(|i| list.items[*i].title.clone()).collect()).unwrap_or_default()
    }
}
