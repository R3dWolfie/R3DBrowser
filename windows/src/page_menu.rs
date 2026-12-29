//! The menu of a right click in a page: WebKit's own, with its "new window" entries replaced by
//! ones that open tabs, and the commands it lacks. As on Linux (src/browser/context.rs).
use crate::browser::Browser;
use crate::tab::Tab;
use crate::webkit::extension::{Entry, Hit, Line, tag};
use adw::prelude::*;
use gtk::glib;
use r3dbrowser_core::page_menu::{After, Command, entries_after, first_entries, link_entries};
use r3dbrowser_core::sync::devices::Device;
use std::rc::Rc;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

/// The numbers of extensions' entries are below this, and ours from here on.
const OURS: usize = 4000;

/// What an entry of ours does here: what the two versions share, and what WebKit's menu on Linux
/// has of its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Chosen {
    Shared(Command),
    CopyAddress(String),
    /// One of WebKit's commands for text.
    Edit(&'static str),
    Emoji,
}

/// WebKit's entries that open a window of their own, or do what a plain click does. Searching the
/// web would go to Google.
const DROPPED: &[u32] =
    &[tag::OPEN_LINK, tag::OPEN_LINK_HERE, tag::OPEN_LINK_IN_WINDOW, tag::OPEN_IMAGE_IN_WINDOW, tag::OPEN_MEDIA_IN_WINDOW, tag::OPEN_FRAME_IN_WINDOW, tag::SEARCH_WEB];

/// What there is to know for the menu besides the click.
struct Around {
    private: bool,
    engine: String,
    devices: Vec<Device>,
}

/// The whole menu, and what the entries of ours do, by their number less `OURS`.
fn arrange(hit: &Hit, webkit: &[Entry], around: &Around) -> (Vec<Line>, Vec<Chosen>) {
    let mut chosen = vec![];
    let mut item = |title: &str, enabled: bool, what: Chosen| {
        chosen.push(what);
        Line::Item { title: title.into(), enabled, checked: None, number: OURS + chosen.len() - 1 }
    };
    let mut lines = vec![];
    for (label, command) in first_entries(hit.link.as_deref(), hit.image.as_deref(), hit.media.as_deref(), around.private) {
        lines.push(item(label, true, Chosen::Shared(command)));
    }
    if let Some(link) = &hit.link {
        let (to, beside) = link_entries(link, hit.label.as_deref().unwrap_or_default().trim(), &around.devices);
        if !to.is_empty() {
            let mut devices = vec![];
            for (label, command) in to {
                // The code comes last, apart from the devices.
                if matches!(command, Command::Qr(_)) {
                    devices.push(Line::Separator);
                }
                devices.push(item(&label, true, Chosen::Shared(command)));
            }
            lines.push(Line::Submenu("Send Link to Device".into(), devices));
        }
        for (label, command) in beside {
            lines.push(item(label, true, Chosen::Shared(command)));
        }
    }
    if !lines.is_empty() {
        lines.push(Line::Separator);
    }
    // WebKit offers fonts where text can have looks, and only there.
    let rich = webkit.iter().any(|entry| entry.tag == tag::FONTS);
    let cuts = webkit.iter().any(|entry| entry.tag == tag::CUT && entry.enabled);
    for (at, entry) in webkit.iter().enumerate().filter(|(_, entry)| !DROPPED.contains(&entry.tag)) {
        // No separator first or after another: dropping entries can leave such.
        if entry.separator && matches!(lines.last(), None | Some(Line::Separator)) {
            continue;
        }
        lines.push(Line::Webkit(at));
        let after = match entry.tag {
            tag::FULL_SCREEN => Some(After::VideoFullscreen),
            tag::COPY if hit.selection => Some(After::CopySelection),
            tag::RELOAD => Some(After::Reload),
            _ => None,
        };
        for (label, command) in after.into_iter().flat_map(|after| entries_after(after, &around.engine, hit.media.as_deref())) {
            lines.push(item(&label, true, Chosen::Shared(command)));
        }
        // What WebKit has here on Linux and not on Windows.
        match (entry.tag, &hit.image) {
            (tag::DOWNLOAD_IMAGE, Some(image)) if !webkit.iter().any(|entry| entry.tag == tag::COPY_IMAGE) => {
                lines.push(item("Copy Image Address", true, Chosen::CopyAddress(image.clone())));
            }
            (tag::COPY_IMAGE, Some(image)) => lines.push(item("Copy Image Address", true, Chosen::CopyAddress(image.clone()))),
            (tag::PASTE, _) => {
                if rich {
                    lines.push(item("Paste as Plain Text", true, Chosen::Edit("PasteAsPlainText")));
                }
                lines.push(item("Delete", cuts, Chosen::Edit("Delete")));
                lines.push(Line::Separator);
                lines.push(item("Select All", true, Chosen::Edit("SelectAll")));
                lines.push(item("Insert Emoji", true, Chosen::Emoji));
            }
            _ => {}
        }
    }
    if matches!(lines.last(), Some(Line::Separator)) {
        lines.pop();
    }
    (lines, chosen)
}

/// The menu for a click on the page of a tab.
pub fn menu(browser: &Rc<Browser>, tab: &Tab, hit: &Hit, webkit: &[Entry]) -> Vec<Line> {
    let around = Around { private: browser.private, engine: r3dbrowser_widgets::urlbar::engine(&browser.settings.borrow()), devices: browser.send_targets() };
    let (mut lines, chosen) = arrange(hit, webkit, &around);
    tab.page_menu.replace(chosen);
    let more = crate::extensions::menu(browser, tab, hit);
    if !more.is_empty() {
        lines.push(Line::Separator);
        lines.extend(more);
    }
    lines
}

/// One of the entries that are not WebKit's was chosen.
pub fn chosen(browser: &Rc<Browser>, tab: &Rc<Tab>, number: usize) {
    let Some(ours) = number.checked_sub(OURS) else { return crate::extensions::menu_chosen(browser, tab, number) };
    let Some(chosen) = tab.page_menu.borrow().get(ours).cloned() else { return };
    let (browser, tab) = (browser.clone(), tab.clone());
    // Later: a window made while WebKit is still calling freezes the program.
    glib::idle_add_local_once(move || browser.run_menu_command(&tab, chosen));
}

/// Has the menus that Windows draws, as a page's is, be dark or light like the browser. Windows gives
/// the function for it a number and no name; Explorer uses it, and so do other browsers.
pub fn dress(dark: bool) {
    const SET_PREFERRED_APP_MODE: usize = 135;
    const FLUSH_MENU_THEMES: usize = 136;
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    // SAFETY: the functions are looked up, and called as every version of Windows since 1903 has
    // them. In the one before, the first takes a yes or no, which these numbers are too.
    unsafe {
        let library = LoadLibraryExW(windows_sys::core::w!("uxtheme.dll"), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if library.is_null() {
            return;
        }
        let find = |number: usize| GetProcAddress(library, number as *const u8);
        if let (Some(set), Some(flush)) = (find(SET_PREFERRED_APP_MODE), find(FLUSH_MENU_THEMES)) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            set(if dark { FORCE_DARK } else { FORCE_LIGHT });
            flush();
        }
    }
}

impl Browser {
    /// Opens a link of this tab's page in a tab behind it, as a middle click does.
    fn open_link_behind(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str) {
        if self.is_app() {
            // An app has no tabs: the link opens in the browser.
            return self.open_in_browser(uri);
        }
        self.add_tab(uri, Some(tab.page())).wake();
    }

    fn run_menu_command(self: &Rc<Self>, tab: &Rc<Tab>, chosen: Chosen) {
        let command = match chosen {
            Chosen::Shared(command) => command,
            Chosen::CopyAddress(address) => return self.window().clipboard().set_text(&address),
            Chosen::Edit(command) => {
                if let Some(view) = tab.front_view() {
                    view.edit(command);
                }
                return;
            }
            Chosen::Emoji => return crate::keys::open_emoji(),
        };
        match command {
            Command::NewTab(uri) => self.open_link_behind(tab, &uri),
            Command::NewWindow(_) | Command::PrivateWindow(_) => {
                let private = self.private || matches!(command, Command::PrivateWindow(_));
                let (Command::NewWindow(uri) | Command::PrivateWindow(uri)) = command else { return };
                let window = self.open_window(private);
                window.open_in(tab.accounts.container.get(), &uri, true);
                window.present();
            }
            Command::SearchSelection => {
                let Some(view) = tab.front_view() else { return };
                let (this, tab) = (self.clone(), tab.clone());
                view.call("return window.getSelection().toString()", &[], move |text| {
                    let text = text.unwrap_or_default();
                    let text = text.trim();
                    if text.is_empty() {
                        return;
                    }
                    let uri = r3dbrowser_core::address::search_uri(&text.chars().take(300).collect::<String>(), &this.settings.borrow().search);
                    glib::idle_add_local_once(move || {
                        if this.is_app() {
                            return this.open_in_browser(&uri);
                        }
                        let new = this.add_tab(&uri, Some(tab.page()));
                        this.select(&new);
                    });
                });
            }
            Command::SavePage => self.save_page(),
            Command::Print => gtk::gio::prelude::ActionGroupExt::activate_action(self.window(), "print", None),
            Command::Screenshot => self.screenshot(),
            Command::PictureInPicture(media) => self.toggle_pip_of(tab, media),
            Command::Send { device, link, title } => self.send_to(&device, vec![(link, title)]),
            Command::Qr(link) => self.qr_code(&link),
            Command::Summarize(link) => self.summarize(tab, &link),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEPARATOR: Entry = Entry { tag: 0, enabled: true, separator: true };

    fn entries(tags: &[u32]) -> Vec<Entry> {
        tags.iter().map(|&tag| if tag == 0 { SEPARATOR } else { Entry { tag, enabled: true, separator: false } }).collect()
    }

    /// What a menu says: WebKit's entries by their number, ours by their text.
    fn says(lines: &[Line], webkit: &[Entry]) -> Vec<String> {
        lines
            .iter()
            .map(|line| match line {
                Line::Separator => "-".to_string(),
                Line::Webkit(at) if webkit[*at].separator => "-".into(),
                Line::Webkit(at) => format!("#{}", webkit[*at].tag),
                Line::Submenu(title, lines) => format!("{title}: {}", says(lines, webkit).join(", ")),
                Line::Item { title, .. } => title.clone(),
            })
            .collect()
    }

    fn shown(hit: &Hit, tags: &[u32], private: bool, devices: &[&str]) -> Vec<String> {
        let devices = devices.iter().map(|name| Device { id: name.to_string(), name: name.to_string(), seen: 0, current: false }).collect();
        let webkit = entries(tags);
        let (lines, chosen) = arrange(hit, &webkit, &Around { private, engine: "Kagi".into(), devices });
        let mut numbers = vec![];
        fn collect(lines: &[Line], numbers: &mut Vec<usize>) {
            for line in lines {
                match line {
                    Line::Item { number, .. } => numbers.push(*number),
                    Line::Submenu(_, lines) => collect(lines, numbers),
                    _ => {}
                }
            }
        }
        collect(&lines, &mut numbers);
        numbers.sort();
        assert_eq!(numbers, (OURS..OURS + chosen.len()).collect::<Vec<_>>(), "every entry of ours has a command of its own");
        says(&lines, &webkit)
    }

    #[test]
    fn the_menu_is_webkits_with_ours() {
        let link = Hit { link: Some("https://a.example/".into()), ..Hit::default() };
        let of_link = [tag::OPEN_LINK, tag::OPEN_LINK_IN_WINDOW, 2, 3, 0, 57];
        assert_eq!(
            shown(&link, &of_link, false, &["Laptop"]),
            ["Open Link in New Tab", "Open Link in New Window", "Open Link in Private Window", "Send Link to Device: Laptop, -, QR Code for Link", "Summarize Link with Kagi", "-", "#2", "#3", "-", "#57"]
        );
        assert_eq!(shown(&link, &of_link, true, &[])[..4], ["Open Link in New Tab", "Open Link in New Private Window", "QR Code for Link", "Summarize Link with Kagi"]);

        let picture = Hit { image: Some("https://a.test/i.png".into()), ..Hit::default() };
        assert_eq!(shown(&picture, &[tag::OPEN_IMAGE_IN_WINDOW, tag::DOWNLOAD_IMAGE, tag::COPY_IMAGE], false, &[]), ["Open Image in New Tab", "-", "#5", "#6", "Copy Image Address"]);
        // One that did not load can not be copied, but its address can.
        assert_eq!(shown(&picture, &[tag::DOWNLOAD_IMAGE], false, &[]), ["Open Image in New Tab", "-", "#5", "Copy Image Address"]);

        // No Google, and no separator where it was.
        let selection = Hit { selection: true, ..Hit::default() };
        assert_eq!(shown(&selection, &[tag::SEARCH_WEB, 0, tag::COPY, 0, 57], false, &[]), ["#8", "Search Kagi for Selection", "-", "#57"]);

        assert_eq!(shown(&Hit::default(), &[9, tag::RELOAD, 0, 57], false, &[]), ["#9", "#12", "Save Page As…", "Print…", "Screenshot of Whole Page", "-", "#57"]);

        let field = Hit { editable: true, ..Hit::default() };
        assert_eq!(shown(&field, &[tag::CUT, tag::COPY, tag::PASTE, 0, 57], false, &[]), ["#13", "#8", "#14", "Delete", "-", "Select All", "Insert Emoji", "-", "#57"]);
        assert!(shown(&field, &[tag::CUT, tag::COPY, tag::PASTE, tag::FONTS], false, &[]).contains(&"Paste as Plain Text".to_string()));

        let film = Hit { media: Some("https://a.test/v.webm".into()), ..Hit::default() };
        assert_eq!(shown(&film, &[81, tag::FULL_SCREEN, 0, 77, tag::OPEN_MEDIA_IN_WINDOW, 76], false, &[]), ["Open Media in New Tab", "-", "#81", "#80", "Picture-in-Picture", "-", "#77", "#76"]);
    }
}
