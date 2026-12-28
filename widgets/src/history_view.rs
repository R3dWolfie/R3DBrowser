//! The history window: every page visited, newest first and by day, to search, reopen or forget.
use crate::urlbar::Host;
use r3dbrowser_core::history;
use r3dbrowser_core::store::Visit;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Rows read at a time; more follow on scrolling to the end.
const PAGE: usize = 150;

/// The window that shows it, beyond what the address bar needs of one.
pub trait Window: Host {
    /// What a dialog is laid over. Without one it is a window of its own.
    fn below(&self) -> Option<gtk::Widget>;
    /// Opens a page in a tab behind the one in front.
    fn open_behind(self: &Rc<Self>, url: &str);
    fn say(self: &Rc<Self>, text: &str);
}

struct View<W: Window> {
    browser: Rc<W>,
    dialog: adw::Dialog,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    /// One for each row of the list, in order.
    visits: RefCell<Vec<Visit>>,
    /// There may be more to read.
    more: Cell<bool>,
    loading: Cell<bool>,
    /// The row the context menu is for.
    menu_row: Cell<usize>,
}

pub fn show<W: Window>(browser: &Rc<W>) {
    let search = gtk::SearchEntry::builder().placeholder_text("Search history").hexpand(true).build();
    let list = gtk::ListBox::builder().css_classes(["history"]).build();
    let empty = adw::StatusPage::builder().icon_name("document-open-recent-symbolic").title("No History").build();
    empty.set_description(Some("Pages you visit are listed here."));
    list.set_placeholder(Some(&empty));
    let scroll = gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
    let clear = gtk::Button::builder().label("Clear…").tooltip_text("Clear recent history").build();
    let header = adw::HeaderBar::builder().title_widget(&adw::Clamp::builder().maximum_size(420).child(&search).build()).build();
    header.pack_end(&clear);
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder().title("History").content_width(780).content_height(680).child(&toolbar).build();

    let view = Rc::new(View {
        browser: browser.clone(),
        dialog,
        search,
        list,
        visits: RefCell::default(),
        more: Cell::new(true),
        loading: Cell::default(),
        menu_row: Cell::default(),
    });
    view.list.set_header_func(clone!(
        #[weak]
        view,
        move |row, before| {
            let visits = view.visits.borrow();
            let of = |row: &gtk::ListBoxRow| visits.get(row.index() as usize).and_then(|v| day(v.last));
            let heading = of(row).filter(|day| before.and_then(of).as_ref() != Some(day));
            let heading = heading.map(|text| gtk::Label::builder().label(text).xalign(0.0).css_classes(["day"]).build());
            row.set_header(heading.as_ref());
        }
    ));
    view.search.connect_search_changed(clone!(
        #[weak]
        view,
        move |_| view.load(true)
    ));
    scroll.connect_edge_reached(clone!(
        #[weak]
        view,
        move |_, edge| {
            if edge == gtk::PositionType::Bottom {
                view.load(false);
            }
        }
    ));
    view.list.connect_row_activated(clone!(
        #[weak]
        view,
        move |_, row| {
            if let Some(url) = view.url(row.index() as usize) {
                view.browser.navigate(&url);
                view.dialog.close();
            }
        }
    ));
    clear.connect_clicked(clone!(
        #[weak]
        view,
        move |_| {
            let again = view.clone();
            self::clear(&view.browser, move || again.load(true));
        }
    ));

    let actions = gio::SimpleActionGroup::new();
    let add = |name: &str, run: fn(&Rc<View<W>>, usize)| {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(clone!(
            #[weak]
            view,
            move |_, _| run(&view, view.menu_row.get())
        ));
        actions.add_action(&action);
    };
    add("open", |view, at| {
        if let Some(url) = view.url(at) {
            view.browser.open_behind(&url);
        }
    });
    add("delete", |view, at| view.delete(at));
    add("forget", |view, at| {
        if let Some(url) = view.url(at) {
            let _ = view.browser.store().delete_site(history::site(&url));
            view.browser.places().reload();
            view.load(true);
        }
    });
    view.list.insert_action_group("row", Some(&actions));
    let menu = gio::Menu::new();
    menu.append(Some("Open in New Tab"), Some("row.open"));
    menu.append(Some("Delete"), Some("row.delete"));
    menu.append(Some("Forget About This Site"), Some("row.forget"));
    let menu = gtk::PopoverMenu::builder().menu_model(&menu).has_arrow(false).halign(gtk::Align::Start).build();
    menu.set_parent(&view.list);
    let right_click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    right_click.connect_pressed(clone!(
        #[weak]
        view,
        #[weak]
        menu,
        move |_, _, x, y| {
            let Some(row) = view.list.row_at_y(y as i32) else { return };
            view.menu_row.set(row.index() as usize);
            view.list.select_row(Some(&row));
            menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            menu.popup();
        }
    ));
    view.list.add_controller(right_click);
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(clone!(
        #[weak]
        view,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            let row = view.list.selected_row().filter(|_| key == gdk::Key::Delete);
            let Some(row) = row else { return glib::Propagation::Proceed };
            let at = row.index();
            view.delete(at as usize);
            let next = view.list.row_at_index(at).or(view.list.row_at_index(at - 1));
            if let Some(next) = next {
                view.list.select_row(Some(&next));
                next.grab_focus();
            }
            glib::Propagation::Stop
        }
    ));
    view.list.add_controller(keys);

    view.load(true);
    view.dialog.present(browser.below().as_ref());
    // The window keeps the view alive until it closes.
    let keep = RefCell::new(Some(view.clone()));
    view.dialog.connect_closed(move |_| {
        menu.unparent();
        keep.take();
    });
}

impl<W: Window> View<W> {
    fn url(&self, at: usize) -> Option<String> {
        self.visits.borrow().get(at).map(|v| v.url.clone())
    }

    /// Reads the next rows, or with `afresh` starts over for what is in the search field.
    fn load(self: &Rc<Self>, afresh: bool) {
        if !afresh && (self.loading.get() || !self.more.get()) {
            return;
        }
        self.loading.set(true);
        let filter = self.search.text().to_string();
        let offset = if afresh { 0 } else { self.visits.borrow().len() };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let places = this.browser.places().clone();
            let read = places.read_latest(move |db| history::list(db, &filter, offset, PAGE));
            let visits = read.await;
            this.loading.set(false);
            let Some(visits) = visits else { return }; // A newer search took over.
            if afresh {
                // Row by row: the context menu is a child of the list too, and must stay.
                while let Some(row) = this.list.row_at_index(0) {
                    this.list.remove(&row);
                }
                this.visits.borrow_mut().clear();
            }
            this.more.set(visits.len() == PAGE);
            for visit in visits {
                let row = this.row(&visit);
                this.visits.borrow_mut().push(visit);
                this.list.append(&row);
            }
        });
    }

    fn delete(&self, at: usize) {
        let (Some(url), Some(row)) = (self.url(at), self.list.row_at_index(at as i32)) else { return };
        let _ = self.browser.store().delete_visit(&url);
        self.browser.places().reload();
        self.visits.borrow_mut().remove(at);
        self.list.remove(&row);
        self.list.invalidate_headers();
    }

    fn row(self: &Rc<Self>, visit: &Visit) -> gtk::ListBoxRow {
        let label = |text: &str, class: &str| {
            gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).css_classes([class]).build()
        };
        let address = history::tidy(&visit.url);
        let lines = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
        lines.append(&label(if visit.title.is_empty() { &address } else { &visit.title }, "name"));
        lines.append(&label(&address, "address"));
        let time = glib::DateTime::from_unix_local(visit.last).and_then(|t| t.format("%H:%M")).unwrap_or_default();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&self.browser.icon(&visit.url, 16));
        line.append(&lines);
        line.append(&label(&time, "time"));
        let row = gtk::ListBoxRow::builder().child(&line).build();
        let button = |icon: &str, tip: &str, run: fn(&Rc<View<W>>, usize)| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular", "row-action"])
                .build();
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                row,
                move |_| run(&this, row.index() as usize)
            ));
            line.append(&button);
        };
        button("tab-new-symbolic", "Open in new tab", |this, at| {
            if let Some(url) = this.url(at) {
                this.browser.open_behind(&url);
            }
        });
        button("user-trash-symbolic", "Delete", |this, at| this.delete(at));
        row
    }
}

/// "Today", "Yesterday", or the date.
fn day(time: i64) -> Option<String> {
    let (then, now) = (glib::DateTime::from_unix_local(time).ok()?, glib::DateTime::now_local().ok()?);
    let date = |t: &glib::DateTime| (t.year(), t.day_of_year());
    let yesterday = now.add_days(-1).ok()?;
    Some(if date(&then) == date(&now) {
        "Today".into()
    } else if date(&then) == date(&yesterday) {
        "Yesterday".into()
    } else {
        then.format(if then.year() == now.year() { "%A, %-e %B" } else { "%A, %-e %B %Y" }).ok()?.into()
    })
}

/// Asks how far back to forget, and forgets. `done` runs afterwards.
pub fn clear<W: Window>(browser: &Rc<W>, done: impl Fn() + 'static) {
    const RANGES: [(&str, i64); 5] =
        [("Last hour", 3600), ("Last 24 hours", 86400), ("Last 7 days", 7 * 86400), ("Last 4 weeks", 28 * 86400), ("Everything", 0)];
    let names: Vec<&str> = RANGES.iter().map(|r| r.0).collect();
    let range = adw::ComboRow::builder().title("Time range").model(&gtk::StringList::new(&names)).build();
    let rows = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    rows.append(&range);
    let dialog = adw::AlertDialog::builder()
        .heading("Clear Recent History")
        .body("Forgets the pages you visited and what you searched for. Bookmarks, passwords and cookies are kept.")
        .extra_child(&rows)
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("clear", "Clear")]);
    dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    dialog.connect_response(
        Some("clear"),
        clone!(
            #[weak]
            browser,
            move |_, _| {
                let seconds = RANGES[range.selected() as usize].1;
                let since = if seconds == 0 { 0 } else { history::now() - seconds };
                match browser.store().clear_history(since) {
                    Ok(()) => browser.say("History cleared"),
                    Err(e) => browser.say(&format!("Could not clear the history: {e:#}")),
                }
                browser.places().reload();
                done();
            }
        ),
    );
    dialog.present(browser.below().as_ref());
}
