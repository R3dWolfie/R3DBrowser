//! What all windows of the browser have in common: settings, history, passwords and the engine. And
//! the windows themselves, and what is remembered of their tabs.
use crate::blocker::Blocker;
use crate::browser::Browser;
use crate::dialogs;
use crate::downloads::Item;
use crate::history::Places;
use crate::icons::Icons;
use crate::passwords::Vault;
use crate::settings::Settings;
use crate::store::Store;
use crate::tab::Tab;
use crate::webkit::Engine;
use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct Shared {
    pub settings: RefCell<Settings>,
    /// History and bookmarks, in the same file and tables as on Linux.
    pub store: Store,
    pub places: Rc<Places>,
    pub vault: OnceCell<Vault>,
    /// The containers, and what else accounts.rs keeps for the whole browser.
    pub accounts: crate::accounts::OfBrowser,
    /// Empty while no account is signed in.
    pub sync: crate::sync::Sync,
    pub engine: OnceCell<Engine>,
    pub extensions: crate::extensions::State,
    /// Starts with WebKit. Absent with a WebKit that cannot block, as its own build for Windows.
    pub blocker: OnceCell<Rc<Blocker>>,
    /// The script of fingerprint.rs. Made once, so that a site reads the same all session.
    pub protection: OnceCell<String>,
    /// What pages were last told: that the browser is dark, and the script that darkens light ones.
    pub dark: RefCell<Option<(bool, Option<String>)>>,
    /// Crashes are being looked for, or asked about: not again until that is over.
    pub crashes: Cell<bool>,
    /// The printer and paper chosen last.
    pub print_settings: RefCell<Option<gtk::PrintSettings>>,
    pub css: gtk::CssProvider,
    pub logo: gdk::Texture,
    pub data: PathBuf,
    /// The open windows, the one used last at the end.
    pub windows: RefCell<Vec<Rc<Browser>>>,
    pub icons: Rc<Icons>,
    pub downloads: RefCell<Vec<Rc<Item>>>,
    /// Tabs on their way from one window to another.
    pub moving: RefCell<Vec<Rc<Tab>>>,
    saving: Cell<bool>,
    /// The whole browser is closing: what is saved of its tabs stays as it is.
    ending: Cell<bool>,
}

/// A tab as it is kept between starts.
pub struct Kept {
    pub uri: String,
    pub title: String,
    pub pinned: bool,
    /// The number of its container, if it is in one.
    pub container: Option<u32>,
}

/// A window as it is kept: its tabs, and which one was in front.
pub type KeptWindow = (Vec<Kept>, i32);

impl Shared {
    pub fn open(data: &Path) -> Rc<Self> {
        let file = data.join("browser.db");
        let opened = Store::open(&file).and_then(|store| Ok((store, Places::new(&file)?)));
        let (store, places) = opened.unwrap_or_else(|why| {
            dialogs::fatal(&format!("{}: {why:#}", file.display()));
            std::process::exit(1)
        });
        let css = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        Rc::new(Self {
            settings: RefCell::new(Settings::load(&data.join("settings.json"))),
            store,
            places,
            vault: OnceCell::new(),
            accounts: Default::default(),
            sync: Default::default(),
            engine: OnceCell::new(),
            extensions: Default::default(),
            blocker: OnceCell::new(),
            protection: OnceCell::new(),
            dark: RefCell::default(),
            crashes: Cell::default(),
            print_settings: RefCell::default(),
            css,
            logo: gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!("../../data/logo.png"))).expect("the logo is a PNG"),
            data: data.into(),
            windows: RefCell::default(),
            icons: Rc::new(Icons::new(data.join("icons"))),
            downloads: RefCell::default(),
            moving: RefCell::default(),
            saving: Cell::default(),
            ending: Cell::default(),
        })
    }

    /// The window used last, for links from other programs: never a private one.
    pub fn front(&self) -> Option<Rc<Browser>> {
        self.windows.borrow().iter().rev().find(|window| window.normal()).cloned()
    }

    /// The other windows, for a setting changed in `this` one.
    pub fn others(&self, this: &Browser) -> Vec<Rc<Browser>> {
        self.windows.borrow().iter().filter(|window| !std::ptr::eq(&***window, this)).cloned().collect()
    }

    /// Notes that the user is in this window now. Returns whether they were in another one before.
    pub fn used(&self, window: &Rc<Browser>) -> bool {
        let mut windows = self.windows.borrow_mut();
        let Some(at) = windows.iter().position(|other| Rc::ptr_eq(other, window)) else { return false };
        let new = at + 1 < windows.len();
        let window = windows.remove(at);
        windows.push(window);
        new
    }

    /// Forgets a window that closes, and all that the private ones know once the last of them does.
    pub fn closed(&self, window: &Rc<Browser>) {
        let last = !self.windows.borrow().iter().any(|other| other.normal() && !Rc::ptr_eq(other, window));
        if !window.normal() || !last {
            self.windows.borrow_mut().retain(|other| !Rc::ptr_eq(other, window));
        }
        // With the last ordinary window its tabs are what the next start brings back.
        if !self.ending.get() {
            self.save_tabs();
        }
        self.windows.borrow_mut().retain(|other| !Rc::ptr_eq(other, window));
        if self.windows.borrow().is_empty() {
            self.extensions.end();
        }
        if window.private
            && !self.windows.borrow().iter().any(|other| other.private)
            && let Some(engine) = self.engine.get()
        {
            engine.forget_private();
        }
    }

    /// Closes all windows. The next start opens them again.
    pub fn quit(&self) {
        self.save_tabs();
        self.ending.set(true);
        let windows = self.windows.borrow().clone();
        windows.iter().for_each(|window| window.window().close());
    }

    pub fn save_settings(&self) {
        if let Err(why) = self.settings.borrow().save(&self.data.join("settings.json")) {
            eprintln!("could not save the settings: {why}");
        }
    }

    /// Soon and not at once, as a page that loads changes many things in a row. A crash then
    /// costs at most the last seconds.
    pub fn save_soon(self: &Rc<Self>) {
        if !self.saving.replace(true) {
            let this = Rc::downgrade(self);
            glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || {
                if let Some(this) = this.upgrade().filter(|shared| shared.saving.get() && !shared.ending.get()) {
                    this.save_tabs();
                }
            });
        }
    }

    pub fn save_tabs(&self) {
        self.saving.set(false);
        let windows: Vec<KeptWindow> = self.windows.borrow().iter().filter(|window| window.normal()).map(|window| window.to_keep()).collect();
        if windows.is_empty() {
            return; // Private windows are left. What the last ordinary one had is what the next start opens.
        }
        let (path, new) = (self.data.join("tabs.json"), self.data.join("tabs.new"));
        let saved = std::fs::write(&new, written(&windows)).and_then(|()| std::fs::rename(new, path));
        if let Err(why) = saved {
            eprintln!("could not save the open tabs: {why}");
        }
    }

    pub fn saved_tabs(&self) -> Vec<KeptWindow> {
        std::fs::read_to_string(self.data.join("tabs.json")).map(|text| read(&text)).unwrap_or_default()
    }
}

fn written(windows: &[KeptWindow]) -> String {
    let tab = |tab: &Kept| json!([tab.uri, tab.title, tab.pinned, tab.container]);
    let window = |(tabs, front): &KeptWindow| json!([tabs.iter().map(tab).collect::<Vec<_>>(), front]);
    json!({"windows": windows.iter().map(window).collect::<Vec<_>>()}).to_string()
}

/// Also what version 0.2.0 wrote, which had one window and no pinned tabs.
fn read(text: &str) -> Vec<KeptWindow> {
    let saved: Value = serde_json::from_str(text).unwrap_or_default();
    let windows = saved["windows"].as_array().cloned().unwrap_or_else(|| vec![saved]);
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let tab = |tab: &Value| Kept { uri: text(&tab[0]), title: text(&tab[1]), pinned: tab[2] == true, container: tab[3].as_u64().map(|id| id as u32) };
    let window = |window: &Value| {
        let tabs: Vec<Kept> = window[0].as_array().into_iter().flatten().map(tab).filter(|tab| !tab.uri.is_empty()).collect();
        (tabs, window[1].as_i64().unwrap_or(0) as i32)
    };
    windows.iter().map(window).filter(|(tabs, _)| !tabs.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_kept_and_old_files_understood() {
        let old = read(r#"[[["https://a.test/","A"],["https://b.test/","B"]],1]"#);
        assert_eq!((old.len(), old[0].1, old[0].0[1].title.as_str(), old[0].0[1].pinned), (1, 1, "B", false));
        let kept = |uri: &str, pinned| Kept { uri: uri.into(), title: "T".into(), pinned, container: pinned.then_some(3) };
        let two = read(&written(&[(vec![kept("https://a.test/", true)], 0), (vec![kept("https://b.test/", false), kept("https://c.test/", false)], 1)]));
        assert_eq!(two.iter().map(|(tabs, front)| (tabs.len(), *front)).collect::<Vec<_>>(), [(1, 0), (2, 1)]);
        assert!(two[0].0[0].pinned && !two[1].0[0].pinned);
        assert_eq!((two[0].0[0].container, two[1].0[0].container, old[0].0[0].container), (Some(3), None, None));
        for broken in ["", "{}", "null", "[]", "[[],0]", r#"{"windows":[]}"#, r#"{"windows":[[[],0]]}"#, "[[[1,2]],\"x\"]"] {
            assert!(read(broken).is_empty(), "{broken}");
        }
    }
}
