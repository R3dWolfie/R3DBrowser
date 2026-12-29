//! The menu of a right click in a page: WebKit's own, with its "new window" entries replaced by
//! ones that open tabs, and the commands it lacks.
use super::{Browser, Tab, WORLD, search_uri};
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gio, glib};
use r3dbrowser_core::page_menu::{After, Command, entries_after, first_entries, link_entries};
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{ContextMenu, ContextMenuAction as Stock, ContextMenuItem, HitTestResult};

/// WebKit's entries that open a window of their own, or do what a plain click does.
const DROPPED: &[Stock] = &[
    Stock::OpenLink,
    Stock::OpenLinkInNewWindow,
    Stock::OpenImageInNewWindow,
    Stock::OpenVideoInNewWindow,
    Stock::OpenAudioInNewWindow,
    Stock::OpenFrameInNewWindow,
];

/// The entry of WebKit's that ours follow, if they follow this one.
fn place(stock: Stock, selection: bool) -> Option<After> {
    match stock {
        Stock::EnterVideoFullscreen => Some(After::VideoFullscreen),
        Stock::Copy if selection => Some(After::CopySelection),
        Stock::Reload => Some(After::Reload),
        _ => None,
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
            let after = place(item.stock_action(), hit.context_is_selection()).map(|place| entries_after(place, &engine, media.as_deref()));
            for (label, command) in after.into_iter().flatten() {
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
    fn ours_follow_the_right_entries() {
        assert_eq!(place(Stock::Copy, true), Some(After::CopySelection));
        assert_eq!(place(Stock::Copy, false), None, "Copy in a text field without a selection");
        assert_eq!(place(Stock::Reload, false), Some(After::Reload));
        assert!(DROPPED.contains(&Stock::OpenLinkInNewWindow) && !DROPPED.contains(&Stock::DownloadLinkToDisk));
    }
}
