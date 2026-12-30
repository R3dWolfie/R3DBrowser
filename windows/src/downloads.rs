//! Getting files. The list of them and its button are shared (widgets/src/downloads.rs).
use crate::browser::Browser;
use crate::webkit::{Answer, Cancel, Events, Opening, Progress, Question, Ref, View};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::address;
pub use r3dbrowser_widgets::downloads::Downloads;
use r3dbrowser_widgets::downloads::{Host, Item, State};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;

pub type Button = r3dbrowser_widgets::downloads::Button<Browser>;

/// A download that runs.
struct Getting {
    item: Rc<Item>,
    downloads: Rc<Downloads>,
    /// Where it is written.
    path: PathBuf,
    /// Where the user wants it, if they were asked and said so. It moves there once it is whole.
    place: RefCell<Option<PathBuf>>,
    /// The user is being asked where it should go.
    asking: Cell<bool>,
    /// Where it came from. Empty if that is nobody's business, as in a private window.
    from: String,
    browser: Weak<Browser>,
}

impl Getting {
    /// It is whole and its place is known: it moves there, and the user hears of it.
    fn arrived(&self) {
        let moved = self.place.take().map_or(Ok(()), |place| {
            move_file(&self.path, &place)?;
            self.item.path.replace(place.to_string_lossy().into());
            Ok::<_, std::io::Error>(())
        });
        let file = PathBuf::from(&*self.item.path.borrow());
        from_the_internet(&file, &self.from);
        self.downloads.ended(&self.item, State::Done);
        if let Some(browser) = self.browser.upgrade() {
            let name = self.item.name();
            match moved {
                Ok(()) => browser.notify(&format!("Downloaded {name}"), Some(&file)),
                // It stays where it was written.
                Err(why) => browser.notify(&format!("Downloaded {name}, which could not be moved: {why}"), Some(&file)),
            }
        }
    }

    /// The user said where it should go, or with `None` that it should not be kept at all.
    fn placed(&self, place: Option<PathBuf>) {
        self.asking.set(false);
        match place {
            Some(place) => {
                self.place.replace(Some(place).filter(|place| *place != self.path));
                if *self.item.state.borrow() == State::Done {
                    self.arrived();
                }
            }
            None if self.item.active() => self.item.cancel(),
            None => {
                self.downloads.ended(&self.item, State::Cancelled);
                remove(&self.path);
            }
        }
    }
}

impl Progress for Getting {
    fn received(&self, more: i64) {
        self.item.received.set(self.item.received.get().saturating_add_signed(more));
    }

    fn ended(&self, why: Option<&str>) {
        if !self.item.active() {
            return remove(&self.path); // Cancelled. Half a file is of no use.
        }
        match why {
            None => {
                self.item.state.replace(State::Done);
                // While the user is still asked where it should go, it waits for the answer.
                if !self.asking.get() {
                    self.arrived();
                }
            }
            Some(why) => {
                remove(&self.path);
                failed(&self.browser, &self.downloads, &self.item, why);
            }
        }
    }
}

fn failed(browser: &Weak<Browser>, downloads: &Downloads, item: &Item, why: &str) {
    downloads.ended(item, State::Failed(why.into()));
    if let Some(browser) = browser.upgrade() {
        browser.notify(&format!("Download failed: {why}"), None);
    }
}

/// Removes what there is of a file. WebKit may still be writing to it, so this comes back once.
fn remove(path: &Path) {
    if std::fs::remove_file(path).is_err() && path.exists() {
        let path = path.to_path_buf();
        glib::timeout_add_local_once(Duration::from_secs(2), move || drop(std::fs::remove_file(path)));
    }
}

/// Moves a file, to another disk too, in place of what is there: the dialog has asked already.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to).or_else(|_| std::fs::copy(from, to).and_then(|_| std::fs::remove_file(from)))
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

/// A page that nobody sees, which gets one file: WebKit has no other way to ask for one by its
/// address.
struct Fetch {
    browser: Weak<Browser>,
    downloads: Rc<Downloads>,
    item: Rc<Item>,
    view: OnceCell<Rc<View>>,
}

thread_local! {
    /// Those that wait for their site to answer.
    static FETCHING: RefCell<Vec<Rc<Fetch>>> = const { RefCell::new(vec![]) };
}

impl Fetch {
    /// It has done what it was for.
    fn done(&self) {
        let this: *const Self = self;
        // Later: WebKit is still calling.
        glib::idle_add_local_once(move || {
            let gone = FETCHING.with_borrow_mut(|all| all.extract_if(.., |fetch| std::ptr::eq(Rc::as_ptr(fetch), this)).collect::<Vec<_>>());
            drop(gone);
        });
    }

    fn fail(&self, why: &str) {
        if self.item.active() {
            failed(&self.browser, &self.downloads, &self.item, why);
        }
        self.done();
    }
}

/// What WebKit tells of that page.
struct Asked(Weak<Fetch>);

impl Events for Asked {
    fn changed(&self) {}
    fn started(&self) {}
    fn arrived(&self) {}

    fn failed(&self, _: &str, code: i32, why: &str) {
        // Turned into a download, which is what it is for.
        if ![-999, 102].contains(&code) {
            self.not_gotten(why);
        }
    }

    fn crashed(&self) {
        self.not_gotten("the page that asked for it crashed");
    }

    fn gets_files(&self) -> bool {
        true
    }

    fn not_gotten(&self, why: &str) {
        // Once the file comes, what happens to the page that asked for it is of no matter.
        if let Some(fetch) = self.0.upgrade().filter(|fetch| fetch.item.path.borrow().is_empty()) {
            fetch.fail(why);
        }
    }

    fn new_page(&self, _: Ref, _: &Opening) -> Option<Rc<View>> {
        None
    }

    fn close(&self) {}
    fn key(&self, _: &MSG) {}

    fn ask(&self, site: &str, question: Question, answer: Answer) {
        match self.0.upgrade().and_then(|fetch| fetch.browser.upgrade()) {
            Some(browser) => {
                let site = site.to_string();
                glib::idle_add_local_once(move || crate::dialogs::question(browser.window(), &site, question, answer).present());
            }
            None => answer(None),
        }
    }

    fn enter_full_screen(&self, ready: Box<dyn FnOnce()>) {
        ready();
    }

    fn left_full_screen(&self) {}

    fn download(&self, from: &str, suggested: &str, size: i64, cancel: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)> {
        let fetch = self.0.upgrade()?;
        fetch.done();
        let browser = fetch.browser.upgrade().filter(|_| fetch.item.active())?;
        let path = browser.place_for(suggested)?;
        Some((path.clone(), browser.get(fetch.item.clone(), path, from, size, cancel)))
    }
}

impl Host for Browser {
    fn downloads(&self) -> &Rc<Downloads> {
        &self.downloads
    }

    fn is_private(&self) -> bool {
        self.private
    }

    fn window(&self) -> gtk::Window {
        Browser::window(self).clone().upcast()
    }

    fn folder(&self) -> PathBuf {
        self.download_dir()
    }

    fn fetch(self: &Rc<Self>, uri: &str) {
        let fetch = Rc::new(Fetch { browser: Rc::downgrade(self), downloads: self.downloads.clone(), item: self.downloads.add(self, uri), view: OnceCell::new() });
        let view = View::new(self.engine(), self.private_number(), self.hwnd(), Rc::new(Asked(Rc::downgrade(&fetch))));
        view.load(uri);
        let _ = fetch.view.set(view);
        let (weak, downloads, item) = (Rc::downgrade(&fetch), self.downloads.clone(), fetch.item.clone());
        fetch.item.set_cancel(move || {
            downloads.ended(&item, State::Cancelled);
            if let Some(fetch) = weak.upgrade() {
                fetch.done();
            }
        });
        FETCHING.with_borrow_mut(|all| all.push(fetch));
    }
}

impl Browser {
    /// A free place in the folder for downloads.
    fn place_for(&self, suggested: &str) -> Option<PathBuf> {
        let folder = self.download_dir();
        std::fs::create_dir_all(&folder).ok()?;
        Some(address::free_path(&folder, &crate::tab::windows_name(suggested)))
    }

    /// A page asks for a file: where it is to be written, and who hears how it gets on.
    pub fn download(self: &Rc<Self>, from: &str, suggested: &str, total: i64, cancel: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)> {
        let path = self.place_for(suggested)?;
        let item = self.downloads.add(self, from);
        Some((path.clone(), self.get(item, path, from, total, cancel)))
    }

    /// Follows a download from here on.
    fn get(self: &Rc<Self>, item: Rc<Item>, path: PathBuf, from: &str, total: i64, cancel: Cancel) -> Rc<dyn Progress> {
        item.path.replace(path.to_string_lossy().into());
        item.total.set(total.max(0) as u64);
        let (downloads, cancelled) = (self.downloads.clone(), Rc::downgrade(&item));
        item.set_cancel(move || {
            if let Some(item) = cancelled.upgrade() {
                downloads.ended(&item, State::Cancelled);
            }
            cancel.now();
        });
        self.downloads.changed(true);
        let asking = self.settings.borrow().ask_where_to_save;
        let from = if self.private { String::new() } else { from.to_string() };
        let getting = Rc::new(Getting { item, downloads: self.downloads.clone(), path, place: RefCell::default(), asking: Cell::new(asking), from, browser: Rc::downgrade(self) });
        if asking {
            // Later: a window made while WebKit is still calling freezes the program.
            glib::idle_add_local_once(clone!(
                #[weak(rename_to = this)]
                self,
                #[strong]
                getting,
                move || this.ask_where(&getting)
            ));
        }
        getting
    }

    /// Asks where a download should go. It loads meanwhile, into the folder for downloads, and
    /// moves once it is whole. Closing the dialog cancels it, as on Linux.
    fn ask_where(self: &Rc<Self>, getting: &Rc<Getting>) {
        let folder = getting.path.parent().map(gio::File::for_path);
        let dialog = gtk::FileDialog::builder().title("Save File").initial_name(getting.item.name()).build();
        dialog.set_initial_folder(folder.as_ref());
        let getting = getting.clone();
        dialog.save(Some(Browser::window(self)), gio::Cancellable::NONE, move |chosen| getting.placed(chosen.ok().and_then(|file| file.path())));
    }

    /// Puts the button for the list into the toolbar, at `place`.
    pub fn connect_downloads(self: &Rc<Self>, place: &gtk::Box) {
        let button = Button::new(self);
        place.append(&button.root);
        button.root.connect_active_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |button| {
                if button.is_active() {
                    this.take_keyboard(); // It may open later than it was asked to.
                }
                this.settle_keyboard();
            }
        ));
        let _ = self.downloads_button.set(button);
    }

    /// Opens the list: the Downloads command.
    pub fn show_downloads(&self) {
        if let Some(button) = self.downloads_button.get() {
            button.show();
        }
    }

    pub fn downloads_open(&self) -> bool {
        self.downloads_button.get().is_some_and(|button| button.root.is_active())
    }

    #[cfg(test)]
    pub fn downloads_said(&self) -> Vec<String> {
        self.downloads_button.get().map(|button| button.said()).unwrap_or_default()
    }

    pub fn close_downloads(&self) {
        if let Some(button) = self.downloads_button.get() {
            button.popover.popdown();
        }
    }
}
