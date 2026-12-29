//! Netflix and the like: what they show is locked in a way WebKit has no key for, so it plays
//! nothing here. And sites for calls, while those are off. The browser offers to open such a page in
//! another one that is installed. And a page's address as a QR code.
use crate::browser::Browser;
use crate::settings::Elsewhere;
use crate::tab::Tab;
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_core::elsewhere::{Why, service};
use r3dbrowser_core::sync::devices::sendable;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::rc::Rc;
use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

const PANEL: &str = "elsewhere";
/// Browsers that bring the key, by the name of their program, the preferred one first. Chromium
/// itself and those built on WebKit have none. Every Windows has the last one.
const WITH_KEY: [(&str, &str); 5] = [("firefox.exe", "Firefox"), ("chrome.exe", "Google Chrome"), ("brave.exe", "Brave"), ("vivaldi.exe", "Vivaldi"), ("msedge.exe", "Microsoft Edge")];

pub const CHOICES: &[(&str, Elsewhere)] = &[("Ask", Elsewhere::Ask), ("Open there at once", Elsewhere::Always), ("Do nothing", Elsewhere::Never)];

/// Where Windows says a program is, for this user or for all.
fn program(name: &str) -> Option<PathBuf> {
    let key: Vec<u16> = format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{name}").encode_utf16().chain([0]).collect();
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root: HKEY| {
        let (mut path, mut bytes) = ([0u16; 520], 1040u32);
        // SAFETY: the name ends in a zero, the buffer is as long as it says, and nothing is written elsewhere.
        let found = unsafe { RegGetValueW(root, key.as_ptr(), std::ptr::null(), RRF_RT_REG_SZ, null_mut(), path.as_mut_ptr().cast(), &mut bytes) } == 0;
        let path = String::from_utf16_lossy(&path[..(bytes as usize / 2).min(path.len())]);
        let path = PathBuf::from(path.trim_end_matches('\0').trim_matches('"'));
        (found && path.is_file()).then_some(path)
    })
}

/// The browser to offer: where it is, and what it is called.
fn other_browser() -> Option<(PathBuf, &'static str)> {
    WITH_KEY.iter().find_map(|(file, name)| Some((program(file)?, *name)))
}

impl Browser {
    /// A page has arrived in a tab. A private window hands nothing to another program.
    pub fn locked_page_arrived(self: &Rc<Self>, tab: &Rc<Tab>) {
        tab.close_panel(PANEL);
        let uri = tab.uri();
        let choice = self.settings.borrow().elsewhere;
        let found = service(&self.settings.borrow(), &uri);
        let Some((service, why)) = found.filter(|_| choice != Elsewhere::Never && !self.private && tab.extension().is_none()) else { return };
        let Some(other) = other_browser() else { return };
        if choice == Elsewhere::Always {
            if self.open_elsewhere(&other, &uri, service) {
                self.leave_for_elsewhere(tab);
            }
        } else if tab.offered_elsewhere.replace(service) != service {
            self.offer_elsewhere(tab, service, why, other);
        }
    }

    fn offer_elsewhere(self: &Rc<Self>, tab: &Rc<Tab>, service: &'static str, why: Why, other: (PathBuf, &'static str)) {
        let name = other.1;
        let open = |always: bool| -> Box<dyn Fn()> {
            let other = other.clone();
            Box::new(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move || {
                    if always {
                        this.settings.borrow_mut().elsewhere = Elsewhere::Always;
                        this.save_settings();
                    }
                    if this.open_elsewhere(&other, &tab.uri(), service) && always {
                        this.leave_for_elsewhere(&tab);
                    }
                }
            ))
        };
        let text = match why {
            Why::Protected => format!("{service} plays only in browsers with a licence for its copy protection. {name} has one."),
            Why::Calls => format!("Calls in web pages do not work well here yet. {name} can make them."),
        };
        let label = format!("Open in {name}");
        tab.show_panel(PANEL, &format!("Open {service} in {name}?"), &text, vec![(&label, open(false)), ("Always", open(true))]);
    }

    fn open_elsewhere(self: &Rc<Self>, other: &(PathBuf, &'static str), uri: &str, service: &str) -> bool {
        // Only an address of the web is handed over: what else it could be read as is not for another program.
        let opened = if sendable(uri) { std::process::Command::new(&other.0).arg(uri).spawn().map(drop).map_err(|why| why.to_string()) } else { Err("not a web address".into()) };
        match &opened {
            Ok(()) => self.notify(&format!("{service} opened in {}", other.1), None),
            Err(why) => self.notify(&format!("Could not start {}: {why}", other.1), None),
        }
        opened.is_ok()
    }

    /// Back to where the page was opened from, or the tab goes, as it was for this page alone.
    fn leave_for_elsewhere(self: &Rc<Self>, tab: &Rc<Tab>) {
        match tab.view().filter(|view| view.can_go_back()) {
            Some(view) => view.back(),
            None => {
                if self.in_view(tab) && self.tabs.n_pages() == 1 {
                    self.open("", true);
                }
                self.close_page(tab.page());
            }
        }
    }

    /// Shows the page in front as a QR code: the QR Code for This Page command.
    pub fn show_qr_code(self: &Rc<Self>) {
        if let Some(tab) = self.current() {
            self.qr_code(&tab.uri());
        }
    }

    /// Shows an address as a QR code, made here: nothing is asked of anyone, and no account is
    /// needed.
    pub fn qr_code(self: &Rc<Self>, address: &str) {
        if !sendable(address) {
            return self.notify("Only web pages have a QR code", None);
        }
        let Some(content) = r3dbrowser_widgets::qr::content(address, self.window().scale_factor().max(1) as usize) else {
            return self.notify("This address is too long for a QR code", None);
        };
        // A window of its own, under the buttons of the toolbar.
        let popover = gtk::Popover::builder().child(&content).css_classes(["qr-code"]).build();
        popover.set_parent(&self.tools.bar);
        popover.connect_closed(clone!(
            #[weak(rename_to = this)]
            self,
            move |popover| {
                let popover = popover.clone();
                glib::idle_add_local_once(move || popover.unparent());
                this.settle_keyboard();
            }
        ));
        self.take_keyboard();
        popover.popup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_has_a_browser_with_the_key() {
        // Edge is part of Windows, whatever else is installed.
        let (path, name) = other_browser().expect("at least Edge is there");
        println!("{name} is {}", path.display());
        assert!(path.is_file() && WITH_KEY.iter().any(|known| known.1 == name));
        assert_eq!(program("no-such-browser.exe"), None);
    }
}
