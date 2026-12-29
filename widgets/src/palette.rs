//! The command palette: one field that finds every command, every open tab and the pages of the
//! settings. It is built when it opens and dropped when it closes. What there is to find, and what
//! finding it does, is for the browser around it to say.
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use std::cell::RefCell;
use std::rc::Rc;

/// How many results are listed. More than fit on screen; typing narrows them down.
pub const LISTED: usize = 40;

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

pub struct Item {
    pub icon: Option<gio::Icon>,
    /// The icon is a symbol, to be drawn in the colour of the text.
    pub symbol: bool,
    pub title: String,
    /// Shown dimmed after the title, and searched too: a tab's address.
    pub detail: String,
    /// At the end of the line: a shortcut, or what kind of thing this is.
    pub hint: String,
}

pub struct Palette {
    /// Tells the window it is open over from the others.
    owner: usize,
    pub popover: gtk::Popover,
    pub entry: gtk::Entry,
    pub list: gtk::ListBox,
    pub items: Vec<Item>,
    /// Which item each row of the list shows. After the last comes the search in the settings,
    /// where there is one.
    pub rows: RefCell<Vec<usize>>,
    searches_settings: bool,
    /// Does what an item stands for, by its place in `items`, or searches the settings for the text.
    chosen: Box<dyn Fn(Option<usize>, &str)>,
}

thread_local! {
    /// The palette, while it is open.
    static OPEN: RefCell<Option<Rc<Palette>>> = RefCell::default();
}

pub fn current() -> Option<Rc<Palette>> {
    OPEN.with(|open| open.borrow().clone())
}

/// Closes the palette if it is open. Returns whether it was open over this window.
pub fn close(owner: usize) -> bool {
    let Some(open) = current() else { return false };
    open.popover.popdown();
    open.owner == owner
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

/// Opens the palette over the content of a window. `chosen` hears which item was picked, by its
/// place in `items`; with `searches_settings` there is a last row that hands it the text instead.
pub fn open(parent: &gtk::Widget, owner: usize, items: Vec<Item>, searches_settings: bool, chosen: impl Fn(Option<usize>, &str) + 'static) -> Rc<Palette> {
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
    popover.set_parent(parent);
    // Under the toolbar, in the middle.
    popover.set_pointing_to(Some(&gdk::Rectangle::new(parent.width() / 2, 56, 1, 1)));
    let palette = Rc::new(Palette { owner, popover, entry, list, items, rows: RefCell::default(), searches_settings, chosen: Box::new(chosen) });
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
    palette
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
            if item.symbol {
                icon.add_css_class("symbol");
            }
            self.list.append(&row(&icon, &item.title, &item.detail, &item.hint));
        }
        // The settings window knows its own rows, so the words are handed to its search.
        if self.searches_settings && !query.is_empty() {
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

    pub fn step(&self, by: i32) {
        let count = self.rows.borrow().len() as i32 + i32::from(self.searches_settings && !self.entry.text().trim().is_empty());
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
    pub fn run(&self) {
        let Some(at) = self.list.selected_row().map(|row| row.index() as usize) else { return };
        let query = self.entry.text().trim().to_string();
        let item = self.rows.borrow().get(at).copied();
        self.popover.popdown();
        if item.is_some() || self.searches_settings {
            (self.chosen)(item, &query);
        }
    }

    /// What each row found says at its end, such as "Tab in Work".
    pub fn hints(&self) -> Vec<String> {
        self.rows.borrow().iter().map(|at| self.items[*at].hint.clone()).collect()
    }

    pub fn titles(&self) -> Vec<String> {
        self.rows.borrow().iter().map(|at| self.items[*at].title.clone()).collect()
    }
}

/// A shortcut as a menu shows it, such as "Ctrl+T".
pub fn shortcut_label(accelerator: &str) -> Option<String> {
    let (key, modifiers) = gtk::accelerator_parse(accelerator)?;
    Some(gtk::accelerator_get_label(key, modifiers).into())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
