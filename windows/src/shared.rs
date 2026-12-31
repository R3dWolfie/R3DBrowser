//! What all windows of the browser have in common: settings, history, passwords and the engine. And
//! the windows themselves, and what is remembered of their tabs.
use crate::blocker::Blocker;
use crate::browser::Browser;
use crate::dialogs;
use crate::downloads::Downloads;
use crate::history::Places;
use crate::icons::Icons;
use crate::passwords::Vault;
use crate::settings::Settings;
use crate::store::Store;
use crate::tab::Tab;
use crate::webkit::Engine;
use gtk::prelude::*;
use gtk::{gdk, glib};
use r3dbrowser_core::groups::Group;
use r3dbrowser_core::tidy::Clock;
use r3dbrowser_core::workspaces::{HOME, Workspaces};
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
    /// The scripts that pages were last given to take WebRTC away from them, for ordinary pages and for private ones.
    pub calls: RefCell<(Option<String>, Option<String>)>,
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
    pub downloads: Rc<Downloads>,
    /// Tabs on their way from one window to another.
    pub moving: RefCell<Vec<Rc<Tab>>>,
    /// The certificates the user took for those of sites although nobody vouches for them.
    pub certificates: crate::errors::Accepted,
    /// The workspaces there are, in the same file as on Linux.
    pub workspaces: Workspaces,
    /// The time that tabs age by, for the archive.
    pub clock: Cell<Clock>,
    /// Since when the browser has run without a break: since it started, or the computer woke.
    pub awake_since: Cell<std::time::Instant>,
    saving: Cell<bool>,
    /// The whole browser is closing: what is saved of its tabs stays as it is.
    ending: Cell<bool>,
}

/// A tab as it is kept between starts.
#[derive(Default)]
pub struct Kept {
    pub uri: String,
    pub title: String,
    pub pinned: bool,
    pub group: Option<u32>,
    pub workspace: u32,
    /// When it was last in front, on the archive's clock.
    pub used: Option<u64>,
    /// It is the tab in front of a workspace that is not on screen.
    pub front: bool,
    /// The split view it is in, and for the left tab of one its share of the width.
    pub split: Option<(u64, Option<f64>)>,
    /// The number of its container, if it is in one.
    pub container: Option<u32>,
}

/// A window as it is kept: its tabs of all workspaces, which one was in front of the workspace
/// on screen, and the groups its tabs are in.
#[derive(Default)]
pub struct KeptWindow {
    pub tabs: Vec<Kept>,
    pub front: i32,
    pub groups: Vec<Group>,
    pub workspace: u32,
}

impl Shared {
    pub fn open(data: &Path) -> Rc<Self> {
        crate::texts::watch();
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
            calls: RefCell::default(),
            crashes: Cell::default(),
            print_settings: RefCell::default(),
            css,
            logo: gdk::Texture::from_bytes(&glib::Bytes::from_static(include_bytes!("../../data/logo.png"))).expect("the logo is a PNG"),
            data: data.into(),
            windows: RefCell::default(),
            icons: Rc::new(Icons::new(data.join("icons"))),
            downloads: Downloads::load(&data.join("downloads.json")),
            moving: RefCell::default(),
            certificates: Default::default(),
            workspaces: Workspaces::load(data),
            clock: Cell::default(),
            awake_since: Cell::new(std::time::Instant::now()),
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
        self.downloads.window_closed(window);
        self.windows.borrow_mut().retain(|other| !Rc::ptr_eq(other, window));
        if self.windows.borrow().is_empty() {
            self.extensions.end();
        }
        if window.private {
            if let Some(engine) = self.engine.get() {
                engine.forget_private(window.id);
            }
            if !self.windows.borrow().iter().any(|other| other.private) {
                self.certificates.forget_private();
            }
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
            if let Some(window) = self.front() {
                window.notify(&format!("Could not save the settings: {why}"), None);
            }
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
        let saved = std::fs::write(&new, written(&windows, self.clock.get())).and_then(|()| std::fs::rename(new, path));
        if let Err(why) = saved {
            eprintln!("could not save the open tabs: {why}");
        }
    }

    /// The windows as they were, and with them the clock of the archive.
    pub fn saved_tabs(&self) -> Vec<KeptWindow> {
        let (windows, clock) = std::fs::read_to_string(self.data.join("tabs.json")).map(|text| read(&text)).unwrap_or_default();
        self.clock.set(clock);
        windows
    }
}

/// What is kept of a tab beyond its address, title and pin: only what it has.
fn more(tab: &Kept) -> Value {
    let mut more = serde_json::Map::new();
    let mut note = |name: &str, value: Option<Value>| value.into_iter().for_each(|value| drop(more.insert(name.into(), value)));
    note("group", tab.group.map(|group| json!(group)));
    note("workspace", (tab.workspace != HOME).then(|| json!(tab.workspace)));
    note("used", tab.used.map(|used| json!(used)));
    note("front", tab.front.then(|| json!(true)));
    note("split", tab.split.map(|(pair, _)| json!(pair)));
    note("split_share", tab.split.and_then(|(_, share)| share).map(|share| json!(share)));
    note("container", tab.container.map(|container| json!(container)));
    Value::Object(more)
}

/// A tab is its address, title and pin, as since 0.3.0, and then what `more` holds. A window is
/// its tabs and the one in front, and then its groups and workspace. Older versions read the
/// first parts and leave the rest.
fn written(windows: &[KeptWindow], clock: Clock) -> String {
    let tab = |tab: &Kept| match more(tab) {
        Value::Object(more) if more.is_empty() => json!([tab.uri, tab.title, tab.pinned]),
        more => json!([tab.uri, tab.title, tab.pinned, more]),
    };
    let window = |window: &KeptWindow| {
        let tabs: Vec<_> = window.tabs.iter().map(tab).collect();
        if window.groups.is_empty() && window.workspace == HOME {
            return json!([tabs, window.front]);
        }
        json!([tabs, window.front, { "groups": window.groups, "workspace": window.workspace }])
    };
    json!({"windows": windows.iter().map(window).collect::<Vec<_>>(), "clock": clock}).to_string()
}

/// Also what version 0.2.0 wrote, which had one window and no pinned tabs, and what 0.3.0 did,
/// which knew no groups, workspaces or split views.
fn read(text: &str) -> (Vec<KeptWindow>, Clock) {
    let saved: Value = serde_json::from_str(text).unwrap_or_default();
    let clock = serde_json::from_value(saved["clock"].clone()).unwrap_or_default();
    let windows = saved["windows"].as_array().cloned().unwrap_or_else(|| vec![saved]);
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let number = |value: &Value| value.as_u64().and_then(|number| u32::try_from(number).ok());
    let tab = |tab: &Value| {
        let more = &tab[3];
        Kept {
            uri: text(&tab[0]),
            title: text(&tab[1]),
            pinned: tab[2] == true,
            group: number(&more["group"]),
            workspace: number(&more["workspace"]).unwrap_or(HOME),
            used: more["used"].as_u64(),
            front: more["front"] == true,
            container: number(&more["container"]),
            split: more["split"].as_u64().map(|pair| (pair, more["split_share"].as_f64())),
        }
    };
    let window = |window: &Value| {
        let tabs: Vec<Kept> = window[0].as_array().into_iter().flatten().map(tab).filter(|tab| !tab.uri.is_empty()).collect();
        let groups = serde_json::from_value(window[2]["groups"].clone()).unwrap_or_default();
        KeptWindow { tabs, front: window[1].as_i64().unwrap_or(0) as i32, groups, workspace: number(&window[2]["workspace"]).unwrap_or(HOME) }
    };
    (windows.iter().map(window).filter(|window| !window.tabs.is_empty()).collect(), clock)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(uri: &str, pinned: bool) -> Kept {
        Kept { uri: uri.into(), title: "T".into(), pinned, workspace: HOME, ..Kept::default() }
    }

    #[test]
    fn windows_are_kept_and_old_files_understood() {
        let old = read(r#"[[["https://a.test/","A"],["https://b.test/","B"]],1]"#).0;
        assert_eq!((old.len(), old[0].front, old[0].tabs[1].title.as_str(), old[0].tabs[1].pinned), (1, 1, "B", false));
        assert_eq!((old[0].workspace, old[0].tabs[0].workspace, old[0].tabs[0].group), (HOME, HOME, None));
        let windows = [
            KeptWindow { tabs: vec![kept("https://a.test/", true)], workspace: HOME, ..KeptWindow::default() },
            KeptWindow { tabs: vec![kept("https://b.test/", false), kept("https://c.test/", false)], front: 1, workspace: HOME, ..KeptWindow::default() },
        ];
        let text = written(&windows, Clock::default());
        // What 0.3.0 wrote, and reads: nothing more for tabs that have nothing more.
        assert!(text.contains(r#"[[["https://a.test/","T",true]],0]"#), "{text}");
        let two = read(&text).0;
        assert_eq!(two.iter().map(|window| (window.tabs.len(), window.front)).collect::<Vec<_>>(), [(1, 0), (2, 1)]);
        assert!(two[0].tabs[0].pinned && !two[1].tabs[0].pinned);
        for broken in ["", "{}", "null", "[]", "[[],0]", r#"{"windows":[]}"#, r#"{"windows":[[[],0]]}"#, "[[[1,2]],\"x\"]"] {
            assert!(read(broken).0.is_empty(), "{broken}");
        }
    }

    #[test]
    fn groups_workspaces_and_split_views_are_kept() {
        let group = Group { id: 3, name: "Work".into(), color: 2, collapsed: true };
        let tabs = vec![
            Kept { group: Some(3), used: Some(40), split: Some((0, Some(0.3))), ..kept("https://a.test/", false) },
            Kept { group: Some(3), split: Some((0, None)), ..kept("https://b.test/", false) },
            Kept { workspace: 4, front: true, container: Some(3), ..kept("https://c.test/", false) },
        ];
        let window = KeptWindow { tabs, front: 1, groups: vec![group.clone()], workspace: HOME };
        let (windows, clock) = read(&written(&[window], Clock { wall: 7, age: 50 }));
        assert_eq!(clock, Clock { wall: 7, age: 50 });
        let (window, tabs) = (&windows[0], &windows[0].tabs);
        assert_eq!((window.front, window.workspace, &window.groups), (1, HOME, &vec![group]));
        assert_eq!((tabs[0].group, tabs[0].used, tabs[0].split), (Some(3), Some(40), Some((0, Some(0.3)))));
        assert_eq!((tabs[1].split, tabs[1].used, tabs[1].front), (Some((0, None)), None, false));
        assert_eq!((tabs[2].workspace, tabs[2].front, tabs[2].group, tabs[2].container, tabs[1].container), (4, true, None, Some(3), None));
        // A window that is in another workspace says so, and what cannot be right is left out.
        let other = KeptWindow { tabs: vec![kept("https://d.test/", false)], workspace: 4, ..KeptWindow::default() };
        assert_eq!(read(&written(&[other], Clock::default())).0[0].workspace, 4);
        let odd = read(r#"{"windows":[[[["https://a.test/","A",false,{"group":-1,"workspace":"x","used":"y"}]],0,{"groups":7}]],"clock":3}"#);
        assert_eq!((odd.0[0].tabs[0].group, odd.0[0].tabs[0].workspace, odd.0[0].groups.len(), odd.1), (None, HOME, 0, Clock::default()));
    }
}
