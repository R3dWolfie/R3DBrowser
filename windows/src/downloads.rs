//! What was downloaded since the start, in a list behind a button of the toolbar.
use crate::browser::Browser;
use crate::webkit::{Cancel, Progress};
use gtk::glib::clone;
use gtk::prelude::*;
use gtk::{gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

#[derive(Clone, PartialEq)]
pub enum State {
    Loading,
    Done,
    Failed(String),
    Cancelled,
}

pub struct Item {
    pub path: PathBuf,
    /// Where it came from. Empty if that is nobody's business, as in a private window.
    from: String,
    received: Cell<i64>,
    /// As the server says; 0 or less if it does not.
    total: Cell<i64>,
    pub state: RefCell<State>,
    cancel: Cancel,
    browser: Weak<Browser>,
}

impl Item {
    fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into()
    }

    fn says(&self) -> String {
        let (received, total) = (self.received.get().max(0) as u64, self.total.get());
        match &*self.state.borrow() {
            State::Loading if total > 0 => format!("{} of {}", glib::format_size(received), glib::format_size(total as u64)),
            State::Loading => glib::format_size(received).into(),
            State::Done => glib::format_size(received).into(),
            State::Failed(why) => format!("Failed: {why}"),
            State::Cancelled => "Cancelled".into(),
        }
    }
}

impl Progress for Item {
    fn received(&self, received: i64, total: i64) {
        self.received.set(received);
        self.total.set(total);
    }

    fn ended(&self, why: Option<&str>) {
        if *self.state.borrow() == State::Cancelled {
            return;
        }
        self.state.replace(why.map_or(State::Done, |why| State::Failed(why.into())));
        if why.is_none() {
            from_the_internet(&self.path, &self.from);
        }
        if let Some(browser) = self.browser.upgrade() {
            match why {
                None => browser.notify(&format!("Downloaded {}", self.name()), Some(&self.path)),
                Some(why) => browser.notify(&format!("Download failed: {why}"), None),
            }
        }
    }
}

/// Marks a file as coming from the internet, as every browser does: Windows then warns before it
/// starts a program that nobody signed, and Office opens a document without its macros.
fn from_the_internet(path: &Path, from: &str) {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let from = if from.is_empty() { String::new() } else { format!("HostUrl={from}\r\n") };
    if let Err(why) = std::fs::write(stream, format!("[ZoneTransfer]\r\nZoneId=3\r\n{from}")) {
        eprintln!("could not mark a download as coming from the internet: {why}"); // A disk that is not NTFS has no place for it.
    }
}

impl Browser {
    /// Notes a download that starts, and shows the button for the list.
    pub fn download(self: &Rc<Self>, path: PathBuf, from: String, cancel: Cancel) -> Rc<Item> {
        let from = if self.private { String::new() } else { from };
        let item = Rc::new(Item {
            path,
            from,
            received: Cell::default(),
            total: Cell::default(),
            state: RefCell::new(State::Loading),
            cancel,
            browser: Rc::downgrade(self),
        });
        self.downloads.borrow_mut().push(item.clone());
        for window in self.windows.borrow().iter() {
            window.downloads_button.set_visible(true);
        }
        item
    }

    /// The button for the toolbar, and its list, which is made anew each time it opens.
    pub fn connect_downloads(self: &Rc<Self>) {
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(420).width_request(380).child(&list).build();
        let folder = gtk::Button::builder().label("Open Downloads Folder").margin_top(6).css_classes(["flat"]).build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&scroll);
        column.append(&folder);
        let popover = gtk::Popover::builder().child(&column).build();
        self.downloads_button.set_popover(Some(&popover));
        self.downloads_button.set_visible(!self.downloads.borrow().is_empty());
        folder.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.downloads_button.popdown();
                gtk::FileLauncher::new(Some(&gio::File::for_path(this.download_dir()))).launch(Some(this.window()), gio::Cancellable::NONE, |_| {});
            }
        ));
        popover.connect_map(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            list,
            move |popover| {
                this.fill_downloads(&list);
                // For as long as it is open, what is still loading moves on.
                glib::timeout_add_local(Duration::from_millis(300), clone!(
                    #[weak]
                    popover,
                    #[weak]
                    list,
                    #[weak]
                    this,
                    #[upgrade_or]
                    glib::ControlFlow::Break,
                    move || {
                        if !popover.is_mapped() {
                            return glib::ControlFlow::Break;
                        }
                        this.renew_downloads(&list);
                        glib::ControlFlow::Continue
                    }
                ));
            }
        ));
        self.downloads_button.connect_active_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.settle_keyboard()
        ));
    }

    fn fill_downloads(self: &Rc<Self>, list: &gtk::ListBox) {
        list.remove_all();
        for item in self.downloads.borrow().iter().rev() {
            list.append(&self.download_row(item));
        }
    }

    /// Rows whose download has moved on say so; one that has come to its end gets other buttons.
    fn renew_downloads(self: &Rc<Self>, list: &gtk::ListBox) {
        let items: Vec<_> = self.downloads.borrow().iter().rev().cloned().collect();
        let changed = items.iter().enumerate().any(|(at, item)| {
            let Some(row) = list.row_at_index(at as i32) else { return true };
            let loading = *item.state.borrow() == State::Loading;
            let bar = named(row.upcast_ref(), "progress").and_downcast::<gtk::ProgressBar>();
            if let Some(bar) = bar.as_ref().filter(|_| loading) {
                advance(bar, item);
            }
            if let Some(says) = named(row.upcast_ref(), "says").and_downcast::<gtk::Label>() {
                says.set_label(&item.says());
            }
            bar.is_some() != loading
        });
        if changed {
            self.fill_downloads(list);
        }
    }

    fn download_row(self: &Rc<Self>, item: &Rc<Item>) -> gtk::ListBoxRow {
        let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).valign(gtk::Align::Center).build();
        words.append(&gtk::Label::builder().label(item.name()).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build());
        let loading = *item.state.borrow() == State::Loading;
        if loading {
            let bar = gtk::ProgressBar::builder().name("progress").build();
            advance(&bar, item);
            words.append(&bar);
        }
        words.append(&gtk::Label::builder().name("says").label(item.says()).xalign(0.0).wrap(true).css_classes(["caption", "dim-label"]).build());
        let line = gtk::Box::builder().spacing(6).margin_top(8).margin_bottom(8).margin_start(12).margin_end(8).build();
        line.append(&words);
        let button = |icon: &str, tip: &str, act: Box<dyn Fn(&Rc<Browser>, &Rc<Item>)>| {
            let button = gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build();
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[strong]
                item,
                move |_| act(&this, &item)
            ));
            line.append(&button);
        };
        if loading {
            button("process-stop-symbolic", "Cancel", Box::new(|_, item| {
                item.state.replace(State::Cancelled);
                item.cancel.now();
            }));
        } else if *item.state.borrow() == State::Done {
            button("document-open-symbolic", "Open", Box::new(|this, item| {
                this.downloads_button.popdown();
                gtk::FileLauncher::new(Some(&gio::File::for_path(&item.path))).launch(Some(this.window()), gio::Cancellable::NONE, |_| {});
            }));
            button("folder-symbolic", "Show in Folder", Box::new(|this, item| {
                this.downloads_button.popdown();
                gtk::FileLauncher::new(Some(&gio::File::for_path(&item.path))).open_containing_folder(Some(this.window()), gio::Cancellable::NONE, |_| {});
            }));
        }
        gtk::ListBoxRow::builder().child(&line).activatable(false).build()
    }
}

fn advance(bar: &gtk::ProgressBar, item: &Item) {
    if item.total.get() > 0 {
        bar.set_fraction((item.received.get() as f64 / item.total.get() as f64).clamp(0.0, 1.0));
    } else {
        bar.pulse();
    }
}

/// The widget of this name in another one.
fn named(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if widget.widget_name() == name {
        return Some(widget.clone());
    }
    std::iter::successors(widget.first_child(), |child| child.next_sibling()).find_map(|child| named(&child, name))
}
