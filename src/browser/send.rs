//! Sending a tab or a link to another of the account's devices, and a page's address as a QR
//! code for a phone to read. `core/src/sync/devices.rs` does the sending; here are the commands, the
//! entries of the menus and the two small popovers. Nothing exists until one of them is used.
use super::{Browser, Tab};
use crate::sync::devices::{self, Device};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use std::rc::Rc;

/// How wide the code is drawn, about, and the white margin a reader needs, in squares.
impl Browser {
    /// The account's other devices, for a menu. None in a private window, which sends nothing.
    pub(crate) fn send_targets(&self) -> Vec<Device> {
        if self.private { vec![] } else { devices::others(&self.app) }
    }

    pub(super) fn connect_send(self: &Rc<Self>) {
        let send = gio::SimpleAction::new("send-tab", Some(glib::VariantTy::STRING));
        send.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, device| {
                let Some(device) = device.and_then(|d| d.get::<String>()) else { return };
                let tabs = this.targets().iter().map(|tab| (tab.uri(), tab.page.title().to_string())).collect();
                this.send_to(&device, tabs);
            }
        ));
        self.window.add_action(&send);
        let code = gio::SimpleAction::new("tab-qr", None);
        code.connect_activate(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _| {
                if let Some(tab) = this.target() {
                    this.qr_code(&tab.uri());
                }
            }
        ));
        self.window.add_action(&code);
    }

    /// Sends pages, by address and title, to another device, and says how it went.
    pub(crate) fn send_to(self: &Rc<Self>, device: &str, tabs: Vec<(String, String)>) {
        if self.private {
            return self.toast("Private windows send no tabs");
        }
        let name = self.app.sync.devices.borrow().iter().find(|d| d.id == device).map_or("the device".to_string(), |d| d.label().to_string());
        let tabs: Vec<_> = tabs.into_iter().filter(|(url, _)| devices::sendable(url)).take(devices::MOST_SENT).collect();
        if tabs.is_empty() {
            return self.toast("Only web pages can be sent");
        }
        let (this, device) = (self.clone(), device.to_string());
        glib::spawn_future_local(async move {
            match devices::send(&this.app, &device, &tabs).await {
                Ok(1) => this.toast(&format!("Sent to {name}")),
                Ok(sent) => this.toast(&format!("Sent {sent} tabs to {name}")),
                Err(e) => this.toast(&crate::sync::account::explain(&e)),
            }
        });
    }

    /// The entries of the tabs' menu for sending them on: `tabs` are the one clicked, or the
    /// selected ones.
    pub(super) fn send_menu(&self, tabs: &[&Tab]) -> gio::Menu {
        let section = gio::Menu::new();
        let pages = tabs.iter().filter(|tab| devices::sendable(&tab.uri())).count();
        if pages == 0 {
            return section;
        }
        let devices = self.send_targets();
        if devices.is_empty() {
            // A code is of one page.
            if let [_] = tabs {
                section.append(Some("QR Code for This Page"), Some("win.tab-qr"));
            }
            return section;
        }
        let to = gio::Menu::new();
        for device in &devices {
            // An underscore would mark a key to press.
            let item = gio::MenuItem::new(Some(&device.label().replace('_', "__")), None);
            item.set_action_and_target_value(Some("win.send-tab"), Some(&device.id.to_variant()));
            to.append_item(&item);
        }
        if let [_] = tabs {
            let code = gio::Menu::new();
            code.append(Some("QR Code for This Page"), Some("win.tab-qr"));
            to.append_section(None, &code);
        }
        let label = if pages == 1 { "Send Tab to Device".to_string() } else { format!("Send {pages} Tabs to Device") };
        section.append_submenu(Some(&label), &to);
        section
    }

    /// A tab another device sent. It sleeps until it is looked at, and belongs to no group or
    /// container of the tab in front.
    pub(crate) fn add_sent_tab(&self, url: &str, title: &str) {
        self.add_tab(url, title, None);
        self.app.save_session_soon();
    }

    /// A popover under the toolbar, in the middle of the window. It is gone when it closes.
    fn popover(&self, class: &str, child: &impl IsA<gtk::Widget>) -> Option<gtk::Popover> {
        let parent = self.window.content()?;
        let popover = gtk::Popover::builder().child(child).has_arrow(false).css_classes([class]).build();
        popover.set_parent(&parent);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(parent.width() / 2, 56, 1, 1)));
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        Some(popover)
    }

    /// Shows the page in front as a QR code: the QR Code for This Page command.
    pub fn show_qr_code(self: &Rc<Self>) {
        if let Some(tab) = self.current() {
            self.qr_code(&tab.uri());
        }
    }

    /// Shows an address as a QR code, made here: nothing is asked of anyone, and no account is
    /// needed.
    pub(crate) fn qr_code(self: &Rc<Self>, address: &str) {
        if !devices::sendable(address) {
            return self.toast("Only web pages have a QR code");
        }
        let Some(content) = r3dbrowser_widgets::qr::content(address, self.window.scale_factor().max(1) as usize) else {
            return self.toast("This address is too long for a QR code");
        };
        if let Some(popover) = self.popover("qr-code", &content) {
            popover.popup();
        }
    }

    /// Lists the account's other devices, to send the tab in front to one: the Send Tab to
    /// Device command.
    pub fn choose_device(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        if self.private {
            return self.toast("Private windows send no tabs");
        }
        if !devices::sendable(&tab.uri()) {
            return self.toast("Only web pages can be sent");
        }
        if !crate::sync::signed_in(&self.app) {
            return self.toast("Sign in to sync in Settings to send tabs to your other computers");
        }
        let devices = self.send_targets();
        if devices.is_empty() {
            return self.toast("No other device is signed in to your account");
        }
        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["menu-page"]).build();
        list.append(&gtk::Label::builder().label("Send Tab to Device").xalign(0.0).css_classes(["menu-caption"]).build());
        let Some(popover) = self.popover("main-menu", &list) else { return };
        for device in devices {
            let label = gtk::Label::builder().label(device.label()).xalign(0.0).ellipsize(pango::EllipsizeMode::End).max_width_chars(36).build();
            let button = gtk::Button::builder().child(&label).css_classes(["flat", "menu-item"]).build();
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                #[weak]
                popover,
                move |_| {
                    popover.popdown();
                    this.send_to(&device.id, vec![(tab.uri(), tab.page.title().into())]);
                }
            ));
            list.append(&button);
        }
        popover.popup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Scheme;
    use crate::testing::{self, page, pause, serve, shot, until};
    use webkit6::prelude::*;

    /// Every label of a menu, those of its submenus included.
    fn labels(menu: &gio::MenuModel) -> Vec<String> {
        let mut out = vec![];
        for i in 0..menu.n_items() {
            out.extend(menu.item_attribute_value(i, "label", None).and_then(|l| l.get::<String>()));
            for link in ["section", "submenu"] {
                out.extend(menu.item_link(i, link).into_iter().flat_map(|inner| labels(&inner)));
            }
        }
        out
    }

    fn tab_menu(browser: &Browser, tab: &Tab) -> Vec<String> {
        browser.fill_tab_menu(tab);
        labels(browser.tab_view().menu_model().unwrap().upcast_ref())
    }

    /// The main menu's entries, on every page of it. The menu is left open.
    fn main_menu(browser: &Browser) -> Vec<String> {
        browser.ui.menu.popup();
        crate::menu::entries(&browser.ui.menu).into_iter().map(|entry| entry.0).collect()
    }

    fn qr_popover(browser: &Browser) -> Option<gtk::Popover> {
        let content = browser.window.content()?;
        let children = std::iter::successors(content.first_child(), |c| c.next_sibling());
        children.filter_map(|c| c.downcast::<gtk::Popover>().ok()).find(|p| p.has_css_class("qr-code"))
    }

    fn device(id: &str, name: &str, current: bool) -> Device {
        Device { id: id.into(), name: name.into(), seen: 0, current }
    }

    /// `scripts/headless.sh 120 cargo test -- --ignored --exact browser::send::tests::menus_offer_the_devices_and_a_qr_code`
    #[gtk::test]
    #[ignore]
    fn menus_offer_the_devices_and_a_qr_code() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| match path {
            "/links" => page(message, "<title>Links</title><a href='https://example.org/linked' style='display:block;height:100vh'>A link worth sending</a>"),
            _ => page(message, &format!("<title>Page {path}</title><h1>A page worth sending</h1>")),
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.open(&format!("{base}/one"), true);
            browser.open(&format!("{base}/two"), true);
            let tabs = browser.pages();
            let (blank, one, two) = (&tabs[0], &tabs[1], &tabs[2]);
            until("the page to load", || two.page.title() == "Page /two").await;

            // Nobody to send to: a page still has its QR code. A blank tab has neither.
            let menu = tab_menu(&browser, two);
            assert!(menu.contains(&"QR Code for This Page".to_string()) && !menu.iter().any(|l| l.starts_with("Send")), "{menu:?}");
            assert!(!tab_menu(&browser, blank).iter().any(|l| l.starts_with("Send") || l.starts_with("QR")));
            let menu = main_menu(&browser);
            assert!(menu.contains(&"QR Code for This Page".to_string()) && !menu.contains(&"Send Tab to Device".to_string()), "{menu:?}");
            browser.ui.menu.popdown();

            // With other devices on the account, they are listed, and the code goes with them.
            app.sync.devices.replace(vec![device("a", "Den", true), device("b", "Second Laptop", false), device("c", "", false)]);
            let menu = tab_menu(&browser, two);
            let at = menu.iter().position(|l| l == "Send Tab to Device").expect("no way to send the tab");
            assert_eq!(menu[at + 1..at + 3], ["Second Laptop", "QR Code for This Page"], "{menu:?}");
            assert!(!menu.contains(&"Den".to_string()), "a device does not send to itself");
            // Nor to one that has given itself no name: only a device with the sync key can.
            assert!(!menu.contains(&"Unnamed device".to_string()), "{menu:?}");
            // Several selected tabs go together; a code is of one page.
            browser.pick(&one.page, false, true);
            let menu = tab_menu(&browser, one);
            assert!(menu.contains(&"Send 2 Tabs to Device".to_string()) && !menu.iter().any(|l| l.starts_with("QR")), "{menu:?}");
            browser.clear_selection();
            let menu = main_menu(&browser);
            for label in ["Send Tab to Device", "Second Laptop", "QR Code for This Page"] {
                assert!(menu.contains(&label.to_string()), "no {label}: {menu:?}");
            }
            assert_eq!(menu.iter().filter(|l| *l == "QR Code for This Page").count(), 1, "the code is with the devices: {menu:?}");
            for (scheme, look) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                browser.ui.menu.popup();
                shot(&format!("send-menu-{look}")).await;
                let pages = browser.ui.menu.popover().and_then(|p| p.child()).and_downcast::<gtk::Stack>().unwrap();
                pages.set_visible_child_name("send");
                shot(&format!("send-devices-{look}")).await;
                browser.ui.menu.popdown();
                pause(300).await;
                browser.show_tab_menu(&two.page, &browser.ui.tab_bar, 700.0, 20.0);
                shot(&format!("send-tab-menu-{look}")).await;
                let sidebar = browser.sidebar().unwrap().root.clone();
                let menus = std::iter::successors(sidebar.first_child(), |c| c.next_sibling()).filter_map(|c| c.downcast::<gtk::PopoverMenu>().ok());
                menus.for_each(|menu| menu.popdown());
                pause(300).await;
            }

            // A link's menu has the devices in a submenu of its own, with the code, and the summary.
            browser.open(&format!("{base}/links"), true);
            let links = browser.current().unwrap();
            until("the links to load", || links.page.title() == "Links").await;
            let view = links.view.borrow().clone().unwrap();
            let seen: Rc<std::cell::RefCell<Vec<(usize, u32)>>> = Rc::default();
            view.connect_context_menu({
                let seen = seen.clone();
                move |_, menu, _| {
                    // How many entries are the browser's own, and how many each submenu holds.
                    let ours = menu.items().iter().filter(|item| item.gaction().is_some_and(|a| a.name() == "page-menu")).count();
                    seen.borrow_mut().extend(menu.items().iter().filter_map(|item| item.submenu()).map(|submenu| (ours, submenu.n_items())));
                    false
                }
            });
            let input = testing::Input::new();
            for (scheme, look) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                pause(300).await;
                input.click(view.upcast_ref(), 3, &[]);
                until("the link's menu", || !seen.borrow().is_empty()).await;
                shot(&format!("send-link-menu-{look}")).await;
                // Three ways to open the link and the summary, beside the submenu, which holds
                // the device, a line and the code.
                assert_eq!(seen.take(), [(4, 3)]);
                input.key("Escape", &[]);
                pause(300).await;
            }
            browser.close_tab();

            // A private window sends nothing, and still makes a code.
            let private = app.open_window(true);
            private.open(&format!("{base}/private"), true);
            let tab = private.current().unwrap();
            until("the private page to load", || tab.page.title() == "Page /private").await;
            assert!(private.send_targets().is_empty());
            let menu = tab_menu(&private, &tab);
            assert!(menu.contains(&"QR Code for This Page".to_string()) && !menu.iter().any(|l| l.starts_with("Send")), "{menu:?}");
            let menu = main_menu(&private);
            assert!(!menu.contains(&"Send Tab to Device".to_string()) && !menu.contains(&"Second Laptop".to_string()), "{menu:?}");
            private.window.close();
            pause(300).await;

            // The code: made here, and gone when it closes.
            assert!(qr_popover(&browser).is_none(), "nothing of it exists before it is asked for");
            for (scheme, look) in [(Scheme::Dark, "dark"), (Scheme::Light, "light")] {
                app.change(|s| s.scheme = scheme);
                gio::prelude::ActionGroupExt::activate_action(&browser.window, "qr-code", None);
                until("the QR code", || qr_popover(&browser).is_some_and(|p| p.is_mapped())).await;
                let popover = qr_popover(&browser).unwrap();
                let picture = popover.child().and_then(|c| c.first_child()).and_then(|c| c.next_sibling()).and_downcast::<gtk::Picture>().unwrap();
                let code = picture.paintable().unwrap();
                assert!(code.intrinsic_width() >= 200 && code.intrinsic_width() == code.intrinsic_height());
                shot(&format!("qr-{look}")).await;
                popover.popdown();
                until("the QR code to go", || qr_popover(&browser).is_none()).await;
            }
            // Not for a tab without a page.
            browser.tab_view().set_selected_page(&blank.page);
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "qr-code", None);
            pause(300).await;
            assert!(qr_popover(&browser).is_none());
        });
    }
}
