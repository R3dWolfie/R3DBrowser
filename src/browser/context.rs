//! The menu of a right click in a page: WebKit's own, with its "new window" entries replaced by
//! ones that open tabs, and the commands it lacks.
use super::{Browser, Tab, WORLD, search_uri};
use crate::sync::devices::{Device, sendable};
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{ContextMenu, ContextMenuAction as Stock, ContextMenuItem, HitTestResult};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Command {
    /// In the background, as a middle click does.
    NewTab(String),
    NewWindow(String),
    PrivateWindow(String),
    SearchSelection,
    SavePage,
    Print,
    Screenshot,
    /// With the address of the video that was clicked.
    PictureInPicture(Option<String>),
    /// A link, to the device with this number, with the link's text for a title.
    Send { device: String, link: String, title: String },
    Qr(String),
    Summarize(String),
}

/// WebKit's entries that open a window of their own, or do what a plain click does.
const DROPPED: &[Stock] = &[
    Stock::OpenLink,
    Stock::OpenLinkInNewWindow,
    Stock::OpenImageInNewWindow,
    Stock::OpenVideoInNewWindow,
    Stock::OpenAudioInNewWindow,
    Stock::OpenFrameInNewWindow,
];

/// The entries to put first, for what was clicked.
pub(super) fn first_entries(link: Option<&str>, image: Option<&str>, media: Option<&str>, private: bool) -> Vec<(&'static str, Command)> {
    let mut entries = Vec::new();
    if let Some(link) = link {
        entries.push(("Open Link in New Tab", Command::NewTab(link.into())));
        entries.push((if private { "Open Link in New Private Window" } else { "Open Link in New Window" }, Command::NewWindow(link.into())));
        if !private {
            entries.push(("Open Link in Private Window", Command::PrivateWindow(link.into())));
        }
    }
    if let Some(image) = image {
        entries.push(("Open Image in New Tab", Command::NewTab(image.into())));
    }
    if let Some(media) = media {
        entries.push(("Open Media in New Tab", Command::NewTab(media.into())));
    }
    entries
}

type LinkEntries = (Vec<(String, Command)>, Vec<(&'static str, Command)>);

/// What a link's menu offers for passing it on: the devices to send it to, which get a submenu
/// of their own with the QR code, and the entries next to that. Nothing for what is no web page,
/// and no summary of a page Kagi could not reach.
pub(super) fn link_entries(link: &str, title: &str, devices: &[Device]) -> LinkEntries {
    if !sendable(link) {
        return (vec![], vec![]);
    }
    let send = |device: &Device| (device.label().to_string(), Command::Send { device: device.id.clone(), link: link.into(), title: title.into() });
    let mut to: Vec<_> = devices.iter().map(send).collect();
    let mut beside = vec![];
    // Without a device to send to, the code stands by itself.
    if to.is_empty() {
        beside.push(("QR Code for Link", Command::Qr(link.into())));
    } else {
        to.push(("QR Code for Link".into(), Command::Qr(link.into())));
    }
    if crate::summarize::public(link) {
        beside.push(("Summarize Link with Kagi", Command::Summarize(link.into())));
    }
    (to, beside)
}

/// The entries that follow one of WebKit's own.
pub(super) fn entries_after(stock: Stock, selection: bool, search_engine: &str, media: Option<&str>) -> Vec<(String, Command)> {
    match stock {
        // WebKit offers this for a video and not for sound alone.
        Stock::EnterVideoFullscreen => vec![("Picture-in-Picture".into(), Command::PictureInPicture(media.map(Into::into)))],
        Stock::Copy if selection => vec![(format!("Search {search_engine} for Selection"), Command::SearchSelection)],
        Stock::Reload => vec![("Save Page As…".into(), Command::SavePage), ("Print…".into(), Command::Print), ("Screenshot of Whole Page".into(), Command::Screenshot)],
        _ => vec![],
    }
}

impl Browser {
    /// Rearranges the menu WebKit made. Extensions add their entries after this.
    pub(super) fn fill_context_menu(self: &Rc<Self>, tab: &Rc<Tab>, menu: &ContextMenu, hit: &HitTestResult) {
        let entry = |label: &str, command: Command| {
            let action = gio::SimpleAction::new("page-menu", None);
            action.connect_activate(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move |_, _| this.run_menu_command(&tab, &command)
            ));
            ContextMenuItem::from_gaction(&action, label, None)
        };
        let (link, image, media) = (hit.link_uri(), hit.image_uri(), hit.media_uri());
        let engine = crate::urlbar::engine(&self.app.settings.borrow());
        let old = menu.items();
        menu.remove_all();
        let first = first_entries(link.as_deref(), image.as_deref(), media.as_deref(), self.private);
        for (label, command) in &first {
            menu.append(&entry(label, command.clone()));
        }
        if let Some(link) = &link {
            let title = hit.link_label().or(hit.link_title()).unwrap_or_default();
            let (to, beside) = link_entries(link, title.trim(), &self.send_targets());
            if !to.is_empty() {
                let devices = ContextMenu::new();
                for (label, command) in to {
                    // The code comes last, apart from the devices.
                    if matches!(command, Command::Qr(_)) {
                        devices.append(&ContextMenuItem::new_separator());
                    }
                    devices.append(&entry(&label, command));
                }
                menu.append(&ContextMenuItem::with_submenu("Send Link to Device", &devices));
            }
            for (label, command) in beside {
                menu.append(&entry(label, command));
            }
        }
        if !first.is_empty() {
            menu.append(&ContextMenuItem::new_separator());
        }
        for item in old.iter().filter(|item| !DROPPED.contains(&item.stock_action())) {
            // No separator first or after another: dropping entries can leave such.
            if item.is_separator() && menu.last().is_none_or(|last| last.is_separator()) {
                continue;
            }
            menu.append(item);
            for (label, command) in entries_after(item.stock_action(), hit.context_is_selection(), &engine, media.as_deref()) {
                menu.append(&entry(&label, command));
            }
        }
    }

    /// Opens a link of this tab's page in a tab behind it, as a middle click does.
    pub(super) fn open_link_behind(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str) {
        if self.is_app() {
            // An app has no tabs: the link opens in the browser.
            return self.open_in_browser(uri);
        }
        let new = self.add_tab(uri, uri, Some(&tab.page));
        self.wake(&new);
    }

    fn run_menu_command(self: &Rc<Self>, tab: &Rc<Tab>, command: &Command) {
        match command {
            Command::NewTab(uri) => self.open_link_behind(tab, uri),
            Command::NewWindow(uri) | Command::PrivateWindow(uri) => {
                let private = self.private || matches!(command, Command::PrivateWindow(_));
                let window = self.app.open_window(private);
                window.open_in(tab.container.get(), uri, true);
                window.window.present();
            }
            Command::SearchSelection => {
                let Some(view) = tab.view() else { return };
                let this = self.clone();
                let tab = tab.clone();
                glib::spawn_future_local(async move {
                    let script = "window.getSelection().toString()";
                    let Ok(text) = view.evaluate_javascript_future(script, Some(WORLD), None).await else { return };
                    let text = text.to_str();
                    let text = text.trim();
                    if !text.is_empty() {
                        let uri = search_uri(&text.chars().take(300).collect::<String>(), &this.app.settings.borrow().search);
                        if this.is_app() {
                            return this.open_in_browser(&uri);
                        }
                        let new = this.add_tab(&uri, text, Some(&tab.page));
                        this.select(&new);
                    }
                });
            }
            Command::SavePage => self.save_page(),
            Command::Print => self.print(),
            Command::Screenshot => self.screenshot(),
            Command::PictureInPicture(media) => self.toggle_pip_of(tab, media.clone()),
            Command::Send { device, link, title } => self.send_to(device, vec![(link.clone(), title.clone())]),
            Command::Qr(link) => self.qr_code(link),
            Command::Summarize(link) => self.summarize(tab, link),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_images_and_selections_get_their_entries() {
        let labels = |entries: Vec<(&'static str, Command)>| entries.into_iter().map(|e| e.0).collect::<Vec<_>>();
        assert_eq!(
            labels(first_entries(Some("https://a.test/"), None, None, false)),
            ["Open Link in New Tab", "Open Link in New Window", "Open Link in Private Window"]
        );
        // A private window opens nothing in a normal one.
        let private = first_entries(Some("https://a.test/"), Some("https://a.test/i.png"), None, true);
        assert_eq!(private[1], ("Open Link in New Private Window", Command::NewWindow("https://a.test/".into())));
        assert_eq!(labels(private), ["Open Link in New Tab", "Open Link in New Private Window", "Open Image in New Tab"]);
        assert!(first_entries(None, None, None, false).is_empty());

        assert_eq!(entries_after(Stock::Copy, true, "Kagi", None)[0].0, "Search Kagi for Selection");
        assert!(entries_after(Stock::Copy, false, "Kagi", None).is_empty(), "Copy in a text field without a selection");
        assert_eq!(entries_after(Stock::Reload, false, "", None)[0].1, Command::SavePage);
        let video = entries_after(Stock::EnterVideoFullscreen, false, "", Some("https://a.test/v.webm"));
        assert_eq!(video, [("Picture-in-Picture".to_string(), Command::PictureInPicture(Some("https://a.test/v.webm".into())))]);
        assert!(DROPPED.contains(&Stock::OpenLinkInNewWindow) && !DROPPED.contains(&Stock::DownloadLinkToDisk));
    }

    #[test]
    fn a_link_can_be_sent_on_shown_as_a_code_and_summarized() {
        let device = |id: &str, name: &str| Device { id: id.into(), name: name.into(), seen: 0, current: false };
        let labels = |entries: &[(&'static str, Command)]| entries.iter().map(|e| e.0).collect::<Vec<_>>();
        // No account, or a private window: the code and the summary, and no submenu.
        let (to, beside) = link_entries("https://a.example/page", "A Page", &[]);
        assert!(to.is_empty());
        assert_eq!(labels(&beside), ["QR Code for Link", "Summarize Link with Kagi"]);
        // With other devices, each is listed, an unnamed one too, and the code goes with them.
        let (to, beside) = link_entries("https://a.example/page", "A Page", &[device("1", "Laptop"), device("2", "")]);
        assert_eq!(to.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["Laptop", "Unnamed device", "QR Code for Link"]);
        assert_eq!(to[0].1, Command::Send { device: "1".into(), link: "https://a.example/page".into(), title: "A Page".into() });
        assert_eq!(beside, [("Summarize Link with Kagi", Command::Summarize("https://a.example/page".into()))]);
        // A page on this computer or the local network can be sent to one's own devices, and
        // is not Kagi's to fetch.
        let (to, beside) = link_entries("http://192.168.1.1/admin", "", &[device("1", "Laptop")]);
        assert_eq!((to.len(), beside.len()), (2, 0));
        assert_eq!(labels(&link_entries("http://localhost:3000/", "", &[]).1), ["QR Code for Link"]);
        // What is no web page gets none of it.
        for link in ["javascript:void(0)", "mailto:wolf@example.com", "file:///etc/hosts"] {
            assert_eq!(link_entries(link, "", &[device("1", "Laptop")]), (vec![], vec![]), "{link}");
        }
    }
}
