//! Small windows in the corner of a page that wait for an answer and stay until they get one:
//! the offer to save a password, and the note that a pop-up was blocked.
use super::{Browser, Tab};
use crate::passwords::{self, Login};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{glib, pango};
use std::rc::Rc;

impl Tab {
    /// Shows a panel with this heading and text over the page's top right corner, in place of
    /// an earlier one of its kind. Each button closes it, then runs its action.
    pub(super) fn show_panel(self: &Rc<Self>, kind: &'static str, heading: &str, text: &str, buttons: Vec<(&str, Box<dyn Fn()>)>) {
        self.close_panel(kind);
        let panel = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).name(kind).css_classes(["page-panel"]).build();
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
        let text = gtk::Label::builder().label(text).xalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).max_width_chars(38).build();
        panel.append(&text);
        let row = gtk::Box::builder().spacing(8).margin_top(8).homogeneous(true).build();
        for (i, (label, action)) in buttons.into_iter().enumerate() {
            let button = gtk::Button::builder().label(label).build();
            if i == 0 {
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
        self.panels.append(&panel);
    }

    pub(super) fn panel(&self, kind: &str) -> Option<gtk::Widget> {
        std::iter::successors(self.panels.first_child(), |c| c.next_sibling()).find(|c| c.widget_name() == kind)
    }

    pub(super) fn close_panel(&self, kind: &str) {
        if let Some(panel) = self.panel(kind) {
            self.panels.remove(&panel);
        }
    }
}

impl Browser {
    /// Offers to keep a login that was just sent, unless it is known already or unwanted.
    pub(super) async fn offer_to_save(self: Rc<Self>, tab: Rc<Tab>, login: Login) {
        let unwanted = {
            let settings = self.app.settings.borrow();
            !settings.offer_passwords || settings.never_save.contains(&login.origin)
        };
        if self.private || unwanted || tab.controlled() {
            return;
        }
        let known = passwords::find(&login.origin).await.unwrap_or_default();
        if known.iter().any(|k| k.username == login.username && k.password == login.password) {
            return;
        }
        let update = known.iter().any(|k| k.username == login.username);
        // The whole origin: "http://" and an unusual port are part of where the password goes.
        let text = match login.username.as_str() {
            "" => format!("For {}", login.origin),
            name => format!("For {name} on {}", login.origin),
        };
        let origin = login.origin.clone();
        let save: Box<dyn Fn()> = Box::new(clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                let login = Login { origin: login.origin.clone(), username: login.username.clone(), password: login.password.clone() };
                glib::spawn_future_local(async move {
                    if let Err(e) = passwords::save(&login).await {
                        this.toast(&format!("{e:#}"));
                    }
                });
            }
        ));
        let never: Box<dyn Fn()> = Box::new(clone!(
            #[weak(rename_to = this)]
            self,
            move || {
                this.app.change(|s| {
                    s.never_save.insert(origin.clone());
                })
            }
        ));
        let (heading, yes) = if update { ("Update Password?", "Update") } else { ("Save Password?", "Save") };
        tab.show_panel("password", heading, &text, vec![(yes, save), ("Not Now", Box::new(|| {})), ("Never for This Site", never)]);
    }
}

impl Browser {
    /// Whether the site in this tab may open windows without the user asking for one.
    pub(super) fn allows_popups(&self, tab: &Tab) -> bool {
        let settings = self.app.settings.borrow();
        !self.private && settings.permissions.get(&*tab.committed.borrow()).and_then(|site| site.get("popups")) == Some(&true)
    }

    /// Says that a page wanted to open a window by itself, and lets the user open it after all.
    pub(super) fn popup_blocked(self: &Rc<Self>, tab: &Rc<Tab>, uri: Option<String>) {
        let origin = tab.committed.borrow().clone();
        let site = crate::passwords::site(&origin);
        let text = match &uri {
            Some(uri) => format!("{site} wanted to open {}", crate::history::shown(uri).0),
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
                    let new = this.add_tab(uri, uri, Some(&tab.page));
                    this.tab_view().set_selected_page(&new.page);
                }
            }
        );
        let mut buttons: Vec<(&str, Box<dyn Fn()>)> = Vec::new();
        if uri.is_some() {
            buttons.push(("Open It", Box::new(open.clone())));
        }
        if !self.private && origin.starts_with("http") {
            let app = self.app.clone();
            buttons.push(("Always Allow Here", Box::new(move || {
                app.change(|s| {
                    s.permissions.entry(origin.clone()).or_default().insert("popups".into(), true);
                });
                open();
            })));
        }
        tab.show_panel("popup", "Pop-up Blocked", &text, buttons);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, button, page, pause, serve, until};
    use serde_json::json;
    use webkit6::prelude::*;

    async fn stored(origin: &str, password: &str) {
        for _ in 0..100 {
            if passwords::find(origin).await.is_ok_and(|l| l.len() == 1 && l[0].password == password) {
                return;
            }
            pause(50).await;
        }
        panic!("the password {password} was not stored");
    }

    /// Runs with libsecret's file backend, as scripts/headless.sh sets it up.
    #[gtk::test]
    #[ignore]
    fn saving_a_password_is_offered_in_a_panel_that_waits() {
        assert_eq!(std::env::var("SECRET_BACKEND").as_deref(), Ok("file"), "refusing to touch a real keyring");
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|_, message| page(message, "<!doctype html><title>Login</title><form><input name=u><input type=password name=p></form>"));
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.navigate(&format!("{base}/login"));
            let tab = browser.current().unwrap();
            let view = tab.view().unwrap();
            let loaded = |title: &str| view.title().is_some_and(|t| t == title) && !view.is_loading();
            until("the login page", || loaded("Login")).await;
            let typed = |password: &str| json!({ "type": "login-typed", "username": "me", "password": password });
            let label = |tab: &Tab, text: &str| {
                let panel = tab.panel("password");
                let mut stack: Vec<gtk::Widget> = panel.into_iter().collect();
                while let Some(widget) = stack.pop() {
                    if widget.downcast_ref::<gtk::Label>().is_some_and(|l| l.label() == text) {
                        return true;
                    }
                    stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                }
                false
            };

            // Typed here, sent, and the tab moved on to another site: the offer names the first.
            browser.page_message(&tab, typed("one"));
            assert!(tab.panel("password").is_none(), "offered before the form was sent");
            view.load_uri(&format!("{other}/welcome"));
            until("the next page", || view.uri().is_some_and(|u| u.ends_with("/welcome")) && !view.is_loading()).await;
            browser.page_message(&tab, json!({ "type": "login-sent" }));
            until("the offer", || tab.panel("password").is_some()).await;
            assert!(label(&tab, "Save Password?") && label(&tab, &format!("For me on {base}")), "the origin is shown in full");
            pause(300).await;
            button(&tab.cover, "Save").unwrap().emit_clicked();
            assert!(tab.panel("password").is_none());
            stored(&base, "one").await;
            assert!(passwords::find(&other).await.unwrap().is_empty(), "saved for the site the tab went to");

            // The same login again is not offered; a changed password is an update.
            browser.page_message(&tab, typed("one"));
            assert!(tab.typed_login.borrow().as_ref().is_some_and(|l| l.origin == other), "the origin is the view's own");
            tab.typed_login.take();
            view.load_uri(&format!("{base}/login"));
            until("the login page again", || view.uri().is_some_and(|u| u.ends_with("/login")) && !view.is_loading()).await;
            for (password, offered) in [("one", false), ("two", true)] {
                browser.page_message(&tab, typed(password));
                browser.page_message(&tab, json!({ "type": "login-sent" }));
                pause(500).await;
                assert_eq!(tab.panel("password").is_some(), offered, "{password}");
            }
            assert!(label(&tab, "Update Password?"));
            button(&tab.cover, "Update").unwrap().emit_clicked();
            stored(&base, "two").await;

            // "Never" is remembered, and "Not now" only closes.
            browser.page_message(&tab, typed("three"));
            browser.page_message(&tab, json!({ "type": "login-sent" }));
            until("the third offer", || tab.panel("password").is_some()).await;
            button(&tab.cover, "Not Now").unwrap().emit_clicked();
            assert!(tab.panel("password").is_none() && app.settings.borrow().never_save.is_empty());
            browser.page_message(&tab, typed("three"));
            browser.page_message(&tab, json!({ "type": "login-sent" }));
            until("the fourth offer", || tab.panel("password").is_some()).await;
            button(&tab.cover, "Never for This Site").unwrap().emit_clicked();
            assert!(app.settings.borrow().never_save.contains(&base));
            browser.page_message(&tab, typed("four"));
            browser.page_message(&tab, json!({ "type": "login-sent" }));
            pause(500).await;
            assert!(tab.panel("password").is_none());
            assert_eq!(passwords::find(&base).await.unwrap()[0].password, "two");
        });
    }

    #[gtk::test]
    #[ignore]
    fn popups_are_blocked_aloud_and_zoom_and_find_work_per_site() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, requests) = serve(|path, message| {
            let script = if path == "/opener" { "<script>window.open('/pop')</script>" } else { "" };
            page(message, &format!("<!doctype html><title>Page {}</title>needle and needle{script}", &path[1..]));
        });
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let hits = |path: &str| requests.borrow().iter().filter(|r| *r == path).count();
            let go = async |address: String, title: &str| {
                browser.navigate(&address);
                let view = browser.current_view().unwrap();
                until(title, || view.title().is_some_and(|t| t == title) && !view.is_loading()).await;
                view
            };

            // A window nobody asked for is not opened, and the tab says so until it is answered.
            let view = go(format!("{base}/opener"), "Page opener").await;
            let tab = browser.current().unwrap();
            until("the note about the pop-up", || tab.panel("popup").is_some()).await;
            pause(300).await;
            assert_eq!((browser.pages().len(), hits("/pop")), (1, 0));
            button(&tab.cover, "Open It").unwrap().emit_clicked();
            until("the pop-up, now wanted", || hits("/pop") == 1).await;
            assert_eq!(browser.pages().len(), 2);
            browser.close_tab();
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &tab));
            view.reload();
            until("the second note", || tab.panel("popup").is_some()).await;
            button(&tab.cover, "Always Allow Here").unwrap().emit_clicked();
            assert_eq!(app.settings.borrow().permissions[&base]["popups"], true);
            until("the pop-up", || hits("/pop") == 2).await;
            browser.close_tab();
            view.reload();
            until("the pop-up, opened by the page", || hits("/pop") == 3).await;
            assert!(tab.panel("popup").is_none());
            browser.close_tab();

            // Zoom is remembered for the site, not for the tab.
            let view = go(format!("{base}/one"), "Page one").await;
            browser.zoom(Some(1.1));
            browser.zoom(Some(1.1));
            assert!((app.store.zoom("127.0.0.1").unwrap() - 1.21).abs() < 0.001);
            go(format!("{other}/two"), "Page two").await;
            assert_eq!(view.zoom_level(), 1.0);
            go(format!("{base}/three"), "Page three").await;
            assert!((view.zoom_level() - 1.21).abs() < 0.001);
            browser.zoom(None);
            assert_eq!(app.store.zoom("127.0.0.1"), None);

            // The find bar counts.
            browser.show_find();
            browser.ui.find_entry.set_text("needle");
            until("the matches to be counted", || browser.ui.find_count.text() == "2 matches").await;
            browser.ui.find_entry.set_text("haystack");
            until("no match", || browser.ui.find_count.text() == "No matches").await;
            assert!(browser.ui.find_entry.has_css_class("error"));
            browser.ui.find_entry.set_text("");
            until("the count to go", || browser.ui.find_count.text() == "").await;
        });
    }
}
