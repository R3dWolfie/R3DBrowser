//! The command palette: one field that finds every command, every open tab and the pages of the
//! settings. It is built when it opens and dropped when it closes.
use crate::actions::{ACTIONS, Action};
use crate::browser::Browser;
use crate::{history, menu, preferences};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// How many results are listed. More than fit on screen; typing narrows them down.
const LISTED: usize = 40;

// ---- Matching ----

/// Where words begin in `text`.
fn word_starts(text: &[char]) -> impl Iterator<Item = usize> + '_ {
    (0..text.len()).filter(|&i| text[i].is_alphanumeric() && (i == 0 || !text[i - 1].is_alphanumeric()))
}

/// The letters of `word` in order in `text`: how far it is from the first to the last. With
/// `initials`, only letters that begin words count.
fn in_order(word: &[char], text: &[char], initials: bool) -> Option<usize> {
    let starts: Vec<usize> = if initials { word_starts(text).collect() } else { (0..text.len()).collect() };
    let mut places = starts.into_iter();
    let mut first = None;
    let mut last = 0;
    for letter in word {
        last = places.find(|&i| text[i] == *letter)?;
        first.get_or_insert(last);
    }
    Some(last + 1 - first?)
}

/// How well one typed word fits a text, both in lower case; nothing if it does not.
fn word_score(word: &[char], text: &[char]) -> Option<u32> {
    let at = |i: usize| text[i..].starts_with(word);
    if at(0) {
        Some(100)
    } else if word_starts(text).any(at) {
        Some(80)
    } else if (0..text.len()).any(at) {
        Some(60)
    } else if word.len() > 1 && in_order(word, text, true).is_some() {
        Some(50) // "nt" for New Tab
    } else {
        // Letters left out, as in "bkmrk". Far apart they are a coincidence.
        in_order(word, text, false).filter(|span| word.len() > 2 && *span <= word.len() * 2).map(|_| 20)
    }
}

/// How well what was typed fits a text: higher is better, nothing if a word of it does not fit.
/// A text that begins with it comes first, then one with a word that begins with it.
pub fn score(query: &str, text: &str) -> Option<u32> {
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let mut total = 0;
    for word in query.to_lowercase().split_whitespace() {
        total += word_score(&word.chars().collect::<Vec<_>>(), &text)?;
    }
    Some(total)
}

/// The positions of the texts that fit, best first; equally good ones stay in order, shorter
/// first. A text is a title and a detail, such as an address, which counts for a little less.
pub fn rank<'a>(query: &str, texts: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..texts.count()).collect();
    }
    let mut found: Vec<(u32, usize, usize)> = texts
        .enumerate()
        .filter_map(|(at, (title, detail))| {
            let by_detail = score(query, detail).filter(|_| !detail.is_empty()).map(|s| s.saturating_sub(10));
            Some((score(query, title).max(by_detail)?, title.chars().count(), at))
        })
        .collect();
    found.sort_by_key(|(score, length, _)| (std::cmp::Reverse(*score), *length));
    found.into_iter().map(|f| f.2).collect()
}

// ---- The palette ----

enum What {
    Command(&'static Action),
    Tab(Weak<Browser>, glib::WeakRef<adw::TabPage>),
    /// A page of the settings, by name.
    Settings(&'static str),
    Workspace(u32),
    /// A tab in the archive, by its number there.
    Archived(i64),
}

struct Item {
    icon: Option<gio::Icon>,
    title: String,
    /// Shown dimmed after the title, and searched too: a tab's address.
    detail: String,
    /// At the end of the line: a shortcut, or what kind of thing this is.
    hint: String,
    what: What,
}

pub struct Palette {
    browser: Weak<Browser>,
    popover: gtk::Popover,
    entry: gtk::Entry,
    list: gtk::ListBox,
    items: Vec<Item>,
    /// Which item each row of the list shows. After the last comes the search in the settings.
    rows: RefCell<Vec<usize>>,
}

thread_local! {
    /// The palette, while it is open.
    static OPEN: RefCell<Option<Rc<Palette>>> = RefCell::default();
}

pub fn current() -> Option<Rc<Palette>> {
    OPEN.with(|open| open.borrow().clone())
}

/// Everything there is to find, in the order shown before anything is typed.
fn items(browser: &Rc<Browser>) -> Vec<Item> {
    let themed = |name: &str| Some(gio::ThemedIcon::new(name).upcast::<gio::Icon>());
    let mut items = Vec::new();
    for action in ACTIONS.iter().filter(|a| a.name != "command-palette") {
        let keys = browser.app.keys(action.name);
        let hint = keys.first().and_then(|k| menu::shortcut_label(k)).unwrap_or_default();
        items.push(Item { icon: themed("system-run-symbolic"), title: action.label.into(), detail: String::new(), hint, what: What::Command(action) });
    }
    let workspaces = browser.app.workspaces.all();
    let windows = browser.app.windows.borrow().clone();
    // This window's tabs first, and of those the ones of the workspace on screen.
    let (here, others): (Vec<_>, Vec<_>) = windows.iter().partition(|w| Rc::ptr_eq(w, browser));
    for window in here.into_iter().chain(others) {
        let (shown, hidden): (Vec<_>, Vec<_>) = window.all_pages().into_iter().partition(|t| t.workspace() == window.workspace());
        for tab in shown.into_iter().chain(hidden) {
            let page = tab.page();
            let what = What::Tab(Rc::downgrade(window), page.downgrade());
            let detail = history::shown(&tab.uri()).0;
            let icon = page.icon().or_else(|| themed("tab-new-symbolic"));
            // A tab of another workspace says which; choosing it goes there.
            let elsewhere = workspaces.iter().find(|w| w.id == tab.workspace() && w.id != window.workspace());
            let hint = match elsewhere {
                _ if window.private => "Private tab".to_string(),
                Some(workspace) => format!("Tab in {}", workspace.label()),
                None => "Tab".to_string(),
            };
            items.push(Item { icon, title: page.title().into(), detail, hint, what });
        }
    }
    if !browser.private {
        for workspace in workspaces.iter().filter(|w| workspaces.len() > 1 && w.id != browser.workspace()) {
            let title = format!("Switch to {}", workspace.label());
            items.push(Item { icon: themed("view-paged-symbolic"), title, detail: String::new(), hint: "Workspace".into(), what: What::Workspace(workspace.id) });
        }
        // Read once, as the palette opens. A private window is shown nothing of what was open before.
        for tab in browser.app.store.archived().unwrap_or_default() {
            let detail = history::shown(&tab.url).0;
            let title = if tab.title.is_empty() { detail.clone() } else { tab.title };
            let icon = themed("document-open-recent-symbolic");
            items.push(Item { icon, title, detail, hint: "Archived tab".into(), what: What::Archived(tab.id) });
        }
    }
    // Pages that are commands too, such as Passwords, are in the list already.
    for (name, title, icon) in preferences::PAGES.iter().filter(|p| ACTIONS.iter().all(|a| a.name != p.0)) {
        items.push(Item { icon: themed(icon), title: title.to_string(), detail: String::new(), hint: "Settings".into(), what: What::Settings(*name) });
    }
    items
}

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes([class]).build()
}

fn row(icon: &gtk::Image, title: &str, detail: &str, hint: &str) -> gtk::ListBoxRow {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    icon.set_pixel_size(16);
    line.append(icon);
    line.append(&label(title, "name"));
    if !detail.is_empty() && detail != title {
        line.append(&label("·", "dot"));
        line.append(&label(detail, "address"));
    }
    let hint = label(hint, "hint");
    hint.set_hexpand(true);
    hint.set_xalign(1.0);
    hint.set_ellipsize(pango::EllipsizeMode::None);
    line.append(&hint);
    gtk::ListBoxRow::builder().child(&line).build()
}

/// Opens the palette over a window, or closes it if it is open there.
pub fn open(browser: &Rc<Browser>) {
    if let Some(open) = current() {
        open.popover.popdown();
        if open.browser.upgrade().is_some_and(|b| Rc::ptr_eq(&b, browser)) {
            return;
        }
    }
    let Some(parent) = browser.window.content() else { return };
    let entry = gtk::Entry::builder().placeholder_text("Search commands, tabs and settings").primary_icon_name("system-search-symbolic").build();
    let list = gtk::ListBox::builder().css_classes(["suggestions"]).build();
    let scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height((parent.height() - 180).clamp(120, 440))
        .build();
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).width_request((parent.width() - 40).clamp(280, 600)).build();
    content.append(&entry);
    content.append(&scroll);
    let popover = gtk::Popover::builder().child(&content).has_arrow(false).css_classes(["palette"]).build();
    popover.set_parent(&parent);
    // Under the toolbar, in the middle.
    popover.set_pointing_to(Some(&gdk::Rectangle::new(parent.width() / 2, 56, 1, 1)));
    let palette = Rc::new(Palette { browser: Rc::downgrade(browser), popover, entry, list, items: items(browser), rows: RefCell::default() });
    palette.fill();

    palette.entry.connect_changed(clone!(
        #[weak]
        palette,
        move |_| palette.fill()
    ));
    palette.entry.connect_activate(clone!(
        #[weak]
        palette,
        move |_| palette.run()
    ));
    palette.list.connect_row_activated(clone!(
        #[weak]
        palette,
        move |list, row| {
            list.select_row(Some(row));
            palette.run();
        }
    ));
    // The arrows move through the list while the text stays where it is typed.
    let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
    keys.connect_key_pressed(clone!(
        #[weak]
        palette,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            let by = match key {
                gdk::Key::Down | gdk::Key::KP_Down => 1,
                gdk::Key::Up | gdk::Key::KP_Up => -1,
                gdk::Key::Page_Down => 8,
                gdk::Key::Page_Up => -8,
                _ => return glib::Propagation::Proceed,
            };
            palette.step(by);
            glib::Propagation::Stop
        }
    ));
    palette.entry.add_controller(keys);
    palette.popover.connect_closed(|popover| {
        OPEN.with(|open| open.take());
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    OPEN.with(|open| open.replace(Some(palette.clone())));
    palette.popover.popup();
    palette.entry.grab_focus();
}

impl Palette {
    /// Lists what fits the text typed.
    fn fill(&self) {
        let query = self.entry.text();
        let query = query.trim();
        let mut found = rank(query, self.items.iter().map(|i| (i.title.as_str(), i.detail.as_str())));
        found.truncate(LISTED);
        self.list.remove_all();
        for item in found.iter().map(|at| &self.items[*at]) {
            let icon = item.icon.as_ref().map_or_else(gtk::Image::new, |icon| gtk::Image::from_gicon(icon));
            if matches!(item.what, What::Command(_) | What::Settings(_) | What::Workspace(_) | What::Archived(_)) {
                icon.add_css_class("symbol");
            }
            self.list.append(&row(&icon, &item.title, &item.detail, &item.hint));
        }
        // The settings window knows its own rows, so the words are handed to its search.
        if !query.is_empty() {
            let icon = gtk::Image::builder().icon_name("preferences-system-symbolic").css_classes(["symbol"]).build();
            self.list.append(&row(&icon, &format!("Search settings for “{query}”"), "", "Settings"));
        }
        self.rows.replace(found);
        self.list.select_row(self.list.row_at_index(0).as_ref());
        // A popover grows by itself, but has to be told to shrink.
        if self.popover.is_mapped() {
            self.popover.present();
        }
    }

    fn step(&self, by: i32) {
        let count = self.rows.borrow().len() as i32 + i32::from(!self.entry.text().trim().is_empty());
        let at = self.list.selected_row().map_or(0, |row| row.index() + by).clamp(0, (count - 1).max(0));
        let Some(row) = self.list.row_at_index(at) else { return };
        self.list.select_row(Some(&row));
        // Keeps the row in sight without taking the keyboard from the text.
        if let Some(scroll) = self.list.parent().and_then(|p| p.parent()).and_downcast::<gtk::ScrolledWindow>()
            && let Some(bounds) = row.compute_bounds(&self.list)
        {
            let adjustment = scroll.vadjustment();
            adjustment.clamp_page(bounds.y() as f64, (bounds.y() + bounds.height()) as f64);
        }
    }

    /// Does what the selected row stands for, after closing.
    fn run(&self) {
        let Some(browser) = self.browser.upgrade() else { return };
        let Some(at) = self.list.selected_row().map(|row| row.index() as usize) else { return };
        let query = self.entry.text().trim().to_string();
        let what = self.rows.borrow().get(at).map(|item| &self.items[*item].what);
        self.popover.popdown();
        match what {
            Some(What::Command(action)) => gio::prelude::ActionGroupExt::activate_action(&browser.window, action.name, None),
            Some(What::Tab(window, page)) => {
                if let (Some(window), Some(page)) = (window.upgrade(), page.upgrade()) {
                    window.show_page(&page);
                    window.window.present();
                }
            }
            Some(What::Workspace(id)) => browser.show_workspace(*id),
            Some(What::Archived(id)) => browser.app.reopen_archived(&browser, *id),
            Some(What::Settings(page)) => {
                preferences::open(&browser, page);
            }
            None => preferences::open(&browser, "general").find(&query),
        }
    }

    /// What each row found says at its end, such as "Tab in Work".
    #[cfg(test)]
    fn hints(&self) -> Vec<String> {
        self.rows.borrow().iter().map(|at| self.items[*at].hint.clone()).collect()
    }

    #[cfg(test)]
    pub fn titles(&self) -> Vec<String> {
        self.rows.borrow().iter().map(|at| self.items[*at].title.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, page, pause, serve, until};
    use webkit6::prelude::*;

    fn found(query: &str, texts: &[(&'static str, &'static str)]) -> Vec<&'static str> {
        rank(query, texts.iter().copied()).into_iter().map(|at| texts[at].0).collect()
    }

    #[test]
    fn what_is_typed_finds_and_ranks() {
        const COMMANDS: &[(&str, &str)] = &[
            ("Reopen Closed Tab", ""),
            ("New Tab", ""),
            ("New Window", ""),
            ("New Private Window", ""),
            ("Put Tab to Sleep", ""),
            ("Task Manager", ""),
            ("Bookmarks", ""),
            ("Bookmark This Page", ""),
            ("Zoom In", ""),
        ];
        // Nothing typed: everything, as it comes.
        assert_eq!(found("", COMMANDS).len(), COMMANDS.len());
        assert_eq!(found("  ", COMMANDS)[0], "Reopen Closed Tab");
        // What begins with the text, then a word that begins with it, then anywhere.
        assert_eq!(found("ta", COMMANDS), ["Task Manager", "New Tab", "Put Tab to Sleep", "Reopen Closed Tab"]);
        assert_eq!(found("new", COMMANDS), ["New Tab", "New Window", "New Private Window"]);
        assert_eq!(found("ark", COMMANDS), ["Bookmarks", "Bookmark This Page"]);
        // Several words, in any order and case.
        assert_eq!(found("WINDOW new", COMMANDS), ["New Window", "New Private Window"]);
        assert_eq!(found("priv win", COMMANDS), ["New Private Window"]);
        // First letters, and letters left out.
        assert_eq!(found("npw", COMMANDS), ["New Private Window"]);
        assert_eq!(found("nt", COMMANDS)[0], "New Tab");
        assert_eq!(found("bkmrk", COMMANDS), ["Bookmarks", "Bookmark This Page"]);
        assert_eq!(found("zoom out", COMMANDS), [] as [&str; 0]);
        assert_eq!(found("xq", COMMANDS), [] as [&str; 0]);
        // Letters scattered through a long text are no match.
        assert_eq!(score("tab", "strict layout rubber"), None);

        // A tab is found by its address too, after the ones found by name.
        const TABS: &[(&str, &str)] = &[("Inbox", "mail.example/rust"), ("Rust Book", "doc.rust-lang.org/book"), ("Tïtle Ünicode", "example.org")];
        assert_eq!(found("rust", TABS), ["Rust Book", "Inbox"]);
        assert_eq!(found("mail", TABS), ["Inbox"]);
        assert_eq!(found("ünic", TABS), ["Tïtle Ünicode"]);
        assert!(score("new", "New Tab") > score("new", "Renew"));
    }

    #[gtk::test]
    #[ignore]
    fn the_palette_runs_commands_and_finds_tabs_and_settings() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| page(message, &format!("<!doctype html><title>Page {}</title>", &path[1..])));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            for name in ["apple", "pear"] {
                browser.open(&format!("{base}/{name}"), true);
                let view = browser.current_view().unwrap();
                until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == format!("Page {name}"))).await;
            }
            let other = app.open_window(false);
            other.window.present();
            other.open(&format!("{base}/plum"), true);
            until("the other window's page", || other.pages()[0].page().title() == "Page plum").await;
            browser.window.present();

            let palette = async |text: &str| {
                gio::prelude::ActionGroupExt::activate_action(&browser.window, "command-palette", None);
                let palette = current().expect("Command Palette opens it");
                until("the palette", || palette.popover.is_mapped()).await;
                palette.entry.set_text(text);
                palette
            };
            let closed = async |palette: Rc<Palette>| {
                let weak = Rc::downgrade(&palette);
                drop(palette);
                until("the palette to be dropped", || weak.upgrade().is_none()).await;
            };

            // A command, by its first letters.
            let open = palette("vert").await;
            assert_eq!(open.titles(), ["Vertical Tabs"]);
            assert!(open.entry.focus_child().is_some(), "typing goes into the field");
            testing::shot("palette").await;
            if std::env::var("SHOTS").is_ok() {
                open.entry.set_text("tab");
                app.change(|s| s.scheme = crate::settings::Scheme::Light);
                testing::shot("palette-light").await;
                app.change(|s| s.scheme = crate::settings::Scheme::Dark);
                open.entry.set_text("vert");
            }
            open.entry.emit_activate();
            assert!(app.settings.borrow().vertical_tabs);
            assert!(current().is_none());
            closed(open).await;

            // Everything is there before typing, with shortcuts, and the arrows move.
            let open = palette("").await;
            assert_eq!(open.rows.borrow().len(), LISTED);
            assert_eq!(open.titles()[..2], ["New Tab", "New Window"]);
            assert!(!open.items.iter().any(|i| i.title == "Command Palette"));
            assert!(open.items.iter().any(|i| i.title == "New Tab" && i.hint == "Ctrl+T"));
            open.step(1);
            open.step(1);
            open.step(-1);
            assert_eq!(open.list.selected_row().unwrap().index(), 1);
            testing::shot("palette-all").await;
            // Again closes it.
            gio::prelude::ActionGroupExt::activate_action(&browser.window, "command-palette", None);
            closed(open).await;

            // A tab of this window, and one of another.
            let open = palette("apple").await;
            assert_eq!(open.titles(), ["Page apple"]);
            open.entry.emit_activate();
            assert_eq!(browser.current().unwrap().page().title(), "Page apple");
            closed(open).await;
            let open = palette("plum").await;
            open.list.row_at_index(0).unwrap().activate();
            until("the other window", || other.window.is_active()).await;
            closed(open).await;
            browser.window.present();
            pause(300).await;

            // A page of the settings, and words for the search of the settings.
            let open = palette("appear").await;
            assert_eq!(open.titles(), ["Appearance"]);
            open.entry.emit_activate();
            closed(open).await;
            let prefs = preferences::current().expect("the settings window");
            assert_eq!(prefs.page().as_deref(), Some("appearance"));
            prefs.window.close();
            pause(300).await;
            let open = palette("autoplay").await;
            assert_eq!(open.titles(), [] as [&str; 0]);
            open.entry.emit_activate();
            closed(open).await;
            let prefs = preferences::current().expect("the settings window");
            until("the settings found", || prefs.page().as_deref() == Some("privacy")).await;
            prefs.window.close();
        });
    }

    #[gtk::test]
    #[ignore]
    fn the_palette_goes_to_other_workspaces_and_into_the_archive() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| page(message, &format!("<!doctype html><title>Page {}</title>", &path[1..])));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            browser.open(&format!("{base}/apple"), true);
            let view = browser.current_view().unwrap();
            until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == "Page apple")).await;
            let apple = browser.current().unwrap();
            let work = app.workspaces.add("Work").unwrap().id;
            app.workspaces_changed();
            browser.show_workspace(work);
            browser.open(&format!("{base}/pear"), true);
            let view = browser.current_view().unwrap();
            until("a page", || !view.is_loading() && view.title().is_some_and(|t| t == "Page pear")).await;
            app.store.archive(&format!("{base}/quince"), "Page quince", Some(3), crate::workspaces::HOME, history::now(), 500).unwrap();

            let palette = async |text: &str| {
                gio::prelude::ActionGroupExt::activate_action(&browser.window, "command-palette", None);
                let palette = current().expect("Command Palette opens it");
                until("the palette", || palette.popover.is_mapped()).await;
                palette.entry.set_text(text);
                palette
            };
            let closed = async |palette: Rc<Palette>| {
                let weak = Rc::downgrade(&palette);
                drop(palette);
                until("the palette to be dropped", || weak.upgrade().is_none()).await;
            };

            // A tab of another workspace is found, says where it is, and choosing it goes there.
            let open = palette("page").await;
            assert_eq!(open.titles()[..3], ["Page pear", "Page apple", "Page quince"]);
            assert_eq!(open.hints()[..3], ["Tab", "Tab in Home", "Archived tab"]);
            testing::shot("palette-workspaces").await;
            open.entry.set_text("apple");
            open.entry.emit_activate();
            assert_eq!(browser.workspace(), crate::workspaces::HOME);
            assert!(Rc::ptr_eq(&browser.current().unwrap(), &apple));
            closed(open).await;

            // A workspace by its name, and the commands.
            let open = palette("switch work").await;
            assert_eq!((open.titles(), open.hints()), (vec!["Switch to Work".to_string()], vec!["Workspace".to_string()]));
            open.entry.emit_activate();
            assert_eq!(browser.workspace(), work);
            closed(open).await;
            let open = palette("workspace").await;
            let found = open.titles();
            for command in ["New Workspace", "Next Workspace", "Previous Workspace", "Edit Workspace"] {
                assert!(found.iter().any(|title| title == command), "{command} is not among {found:?}");
            }
            open.popover.popdown();
            closed(open).await;
            for command in ["Tab Overview", "Close Duplicate Tabs", "Archived Tabs"] {
                let open = palette(command).await;
                assert_eq!(open.titles().first().map(String::as_str), Some(command));
                open.popover.popdown();
                closed(open).await;
            }

            // An archived tab opens again where it was: in its workspace and its container.
            let open = palette("quince").await;
            assert_eq!(open.hints(), ["Archived tab"]);
            open.entry.emit_activate();
            assert_eq!(browser.workspace(), crate::workspaces::HOME);
            let front = browser.current().unwrap();
            assert_eq!((front.uri(), front.container()), (format!("{base}/quince"), Some(3)));
            assert!(app.store.archived().unwrap().is_empty());
            closed(open).await;

            // A private window is shown neither the archive nor the workspaces.
            app.store.archive(&format!("{base}/quince"), "Page quince", None, work, history::now(), 500).unwrap();
            let private = app.open_window(true);
            private.window.present();
            private.open("", true);
            pause(300).await;
            gio::prelude::ActionGroupExt::activate_action(&private.window, "command-palette", None);
            let open = current().unwrap();
            assert!(!open.items.iter().any(|i| i.hint == "Archived tab" || i.hint == "Workspace"));
            open.popover.popdown();
        });
    }
}
