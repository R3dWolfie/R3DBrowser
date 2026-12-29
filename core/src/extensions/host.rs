//! What extensions use of the browser around them and of its web engine: no more than they need,
//! so that each version answers with a few lines around what it has.
use super::package::{Package, Staged};
use super::pages::Own;
use super::store::Origin;
use super::{Registry, Runtime};
use crate::settings::Settings;
use anyhow::Result;
use serde_json::Value;
use std::cell::Ref;
use std::path::Path;
use std::rc::Rc;

/// What a version is, and what it calls the system it runs on.
pub struct System {
    pub version: &'static str,
    /// For `runtime.getPlatformInfo`.
    pub os: &'static str,
    /// Whose keys a manifest suggests, before those for any system.
    pub keys: &'static str,
    /// Its WebKit answers a script with a text and nothing else. See `answered` in `shim.js`.
    pub answers_in_text: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Style,
    /// A script that runs before the page's first one.
    Early,
    /// A script that runs once the document is there.
    Late,
}

/// A script or style sheet for the pages that match. The allowed patterns are never empty.
pub struct Script<'a> {
    pub source: &'a str,
    pub kind: Kind,
    /// Also in the frames of a page.
    pub frames: bool,
    /// The world of the extension, or none for the page's own.
    pub world: Option<&'a str>,
    pub allow: &'a [String],
    pub deny: &'a [String],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// In Unix seconds. Without one it goes with the session.
    pub expires: Option<i64>,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: SameSite,
}

impl Cookie {
    /// Whether a request to this address carries it now, for an engine that only lists them all.
    pub fn goes_to(&self, url: &url::Url) -> bool {
        let (host, path) = (url.host_str().unwrap_or_default(), url.path());
        let on_host = match self.domain.strip_prefix('.') {
            Some(domain) => host == domain || host.ends_with(&self.domain),
            None => host == self.domain,
        };
        let on_path = path.strip_prefix(&self.path).is_some_and(|rest| rest.is_empty() || self.path.ends_with('/') || rest.starts_with('/'));
        on_host && on_path && (!self.secure || url.scheme() == "https") && !self.is_over()
    }

    pub fn is_over(&self) -> bool {
        self.expires.is_some_and(|time| time <= gio::glib::real_time() / 1_000_000)
    }
}

#[test]
fn cookies_go_where_they_belong() {
    let cookie = |domain: &str, path: &str| Cookie {
        name: "a".into(),
        value: "b".into(),
        domain: domain.into(),
        path: path.into(),
        expires: None,
        http_only: false,
        secure: false,
        same_site: SameSite::Lax,
    };
    let goes = |cookie: &Cookie, uri: &str| cookie.goes_to(&url::Url::parse(uri).unwrap());
    assert!(goes(&cookie("a.test", "/"), "http://a.test:8080/x?y"));
    assert!(!goes(&cookie("a.test", "/"), "http://b.a.test/"), "only for its host");
    for uri in ["https://a.test/", "https://b.a.test/x"] {
        assert!(goes(&cookie(".a.test", "/"), uri), "{uri}");
    }
    assert!(!goes(&cookie(".a.test", "/"), "https://aa.test/"));
    for (uri, is) in [("http://a.test/x", true), ("http://a.test/x/y", true), ("http://a.test/xy", false), ("http://a.test/", false)] {
        assert_eq!(goes(&cookie("a.test", "/x"), uri), is, "{uri}");
    }
    let secure = Cookie { secure: true, ..cookie("a.test", "/") };
    assert!(goes(&secure, "https://a.test/") && !goes(&secure, "http://a.test/"));
    assert!(!goes(&Cookie { expires: Some(1), ..cookie("a.test", "/") }, "http://a.test/"), "it is over");
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SameSite {
    None,
    Lax,
    Strict,
}

/// The way back to a script that waits for an answer.
pub trait Reply: 'static {
    fn finish(self, result: Result<Value>);
}

/// A tab in a window that is not private.
pub trait Tab<H: Host>: 'static {
    fn id(&self) -> u32;
    fn uri(&self) -> String;
    fn title(&self) -> String;
    /// None while it sleeps or has nothing loaded.
    fn page(&self) -> Option<H::Page>;
    /// The extension whose own page it shows, if it does.
    fn extension(&self) -> Option<String>;
    /// An assistant drives it: extensions do not see it.
    fn controlled(&self) -> bool {
        false
    }
    fn pinned(&self) -> bool;
    /// Holds something the user typed.
    fn edited(&self) -> bool;
}

/// A window that is not private.
pub trait Window<H: Host>: 'static {
    fn id(&self) -> u32;
    /// Whether it is focused, its width and height, and its state as `windows.WindowState` has it.
    fn shape(&self) -> (bool, i32, i32, &'static str);
    fn set_state(&self, state: &str);
    fn present(self: &Rc<Self>);
    /// All its tabs.
    fn tabs(&self) -> Vec<Rc<H::Tab>>;
    /// Those in its tab bar now, in their order.
    fn listed(&self) -> Vec<Rc<H::Tab>>;
    fn position(&self, tab: &H::Tab) -> i32;
    fn current(&self) -> Option<Rc<H::Tab>>;
    /// A tab that loads its address once it is looked at.
    fn add_tab(self: &Rc<Self>, uri: &str, title: &str) -> Rc<H::Tab>;
    /// Has a tab show another address, in a page of its own for `owner` or an ordinary one.
    fn replace_tab(self: &Rc<Self>, tab: &Rc<H::Tab>, uri: &str, owner: Option<String>);
    fn show_tab(self: &Rc<Self>, tab: &Rc<H::Tab>);
    fn close_tab(self: &Rc<Self>, tab: &Rc<H::Tab>);
    fn pin_tab(self: &Rc<Self>, tab: &Rc<H::Tab>, pinned: bool);
    /// Opens an address in a new tab in front.
    fn open(self: &Rc<Self>, uri: &str);
}

/// The browser.
pub trait Host: Sized + 'static {
    type Window: Window<Self>;
    type Tab: Tab<Self>;
    /// A web page, and what remembers one without keeping it.
    type Page: Clone + PartialEq + 'static;
    type WeakPage: 'static;
    type Reply: Reply;
    /// A `Script`, as WebKit has it.
    type Piece: Clone + 'static;
    /// A compiled list of rules for what may load.
    type Filter: Clone + 'static;
    /// What a version keeps for an extension that runs.
    type Links: Default + 'static;
    /// What a dialog is laid over.
    type Place: 'static;
    /// Where one of an extension's own pages is shown. By default that is nowhere, as for the
    /// background page.
    type Room: Default;

    const SYSTEM: System;

    // ---- The browser ----

    fn extensions(&self) -> &Registry<Self>;
    /// The profile.
    fn data_dir(&self) -> &Path;
    fn settings(&self) -> Ref<'_, Settings>;
    /// Changes the settings, and keeps them.
    fn change(&self, edit: impl FnOnce(&mut Settings));
    /// The windows that are open, without the private ones.
    fn windows(&self) -> Vec<Rc<Self::Window>>;
    /// The one of them used last.
    fn front(self: &Rc<Self>) -> Option<Rc<Self::Window>>;
    /// The browser is starting, and this is not an extension that was only now added.
    fn starting(&self) -> bool;
    /// Whether `store::keep_current` starts once the installed extensions have.
    fn updates(&self) -> bool {
        true
    }
    /// The process of a page that is gone may be worth its memory.
    fn spared(&self) {}
    /// Tells the user something in an extension's name. A click on it goes to `api::notice_clicked`.
    fn notify(self: &Rc<Self>, key: &str, title: &str, text: Option<&str>, token: &str) -> Result<()>;
    fn withdraw(&self, key: &str);
    /// Downloads a file of at most `max` bytes.
    fn fetch(url: &str, max: usize) -> impl Future<Output = Result<Vec<u8>>>;
    /// Red, green, blue and alpha of a colour as style sheets write it.
    fn color(css: &str) -> Option<[u8; 4]>;
    /// Mozilla's store.
    fn mozilla() -> String {
        "https://addons.mozilla.org".into()
    }

    // ---- What the user sees ----

    /// Builds the buttons of a window again.
    fn toolbar(window: &Rc<Self::Window>);
    /// Shows a page of the extension under its button, until the user turns to something else.
    fn popup(self: &Rc<Self>, window: &Rc<Self::Window>, rt: &Rc<Runtime<Self>>, path: &str) -> Result<()>;
    /// Shows the extension's options, over the window in front if there is no `place`.
    fn show_options(self: &Rc<Self>, rt: &Rc<Runtime<Self>>, place: Option<&Self::Place>) -> Result<()>;
    /// Asks whether an extension may do more, over the window in front if there is no `place`.
    fn ask_access(self: &Rc<Self>, place: Option<&Self::Place>, name: &str, lines: &[String]) -> impl Future<Output = bool>;
    /// Puts a package to the user, and installs it with `install` and `store::settle` if that is
    /// the answer. Returns whether it was.
    fn offer(self: &Rc<Self>, place: &Self::Place, staged: Staged, origin: Option<Origin>) -> impl Future<Output = Result<bool>>;
    /// Asks about a new version that wants more access than the one installed.
    fn ask_more(place: &Self::Place, new: &Package, more: &[String]) -> impl Future<Output = bool>;
    /// Asks whether to remove an extension, and does if so.
    fn ask_remove(self: &Rc<Self>, place: &Self::Place, package: &Package) -> impl Future<Output = ()>;
    fn say_not_added(place: &Self::Place, why: &str) -> impl Future<Output = ()>;
    /// Where to ask when nobody clicked anything.
    fn anywhere(self: &Rc<Self>) -> Self::Place;

    // ---- Pages ----

    fn weak(page: &Self::Page) -> Self::WeakPage;
    fn page(weak: &Self::WeakPage) -> Option<Self::Page>;
    fn address(page: &Self::Page) -> String;
    fn is_loading(page: &Self::Page) -> bool;
    /// Plays sound, listens or watches.
    fn is_in_use(page: &Self::Page) -> bool;
    fn load(page: &Self::Page, uri: &str);
    fn reload(page: &Self::Page);
    fn stop(page: &Self::Page);
    /// Runs a script in a page itself, not its frames, and returns the value of its last statement,
    /// or null for one that JSON does not have.
    fn run(page: &Self::Page, source: &str, world: Option<&str>) -> impl Future<Output = Result<Value>>;
    /// The same for the body of an async function, and what it returns.
    fn call(page: &Self::Page, body: &str, world: Option<&str>) -> impl Future<Output = Result<Value>>;
    /// What can be seen of a page, as a PNG.
    fn picture(page: &Self::Page) -> impl Future<Output = Result<Vec<u8>>>;
    /// The room for a page that is shown in a tab.
    fn in_tab(tab: &Rc<Self::Tab>) -> Self::Room;
    /// Makes one of the extension's own pages, which only `Runtime::page_view` asks for. It has
    /// cookies and storage only for this run of the extension, and reaches nothing outside it.
    fn own_page(self: &Rc<Self>, rt: &Rc<Runtime<Self>>, own: Own, room: Self::Room) -> Result<Self::Page>;

    // ---- What an extension has in ordinary tabs ----

    fn piece(script: &Script) -> Self::Piece;
    /// Gives these to all tabs the extension is at work in, those opened later included.
    fn add(&self, rt: &Runtime<Self>, pieces: &[Self::Piece]);
    fn remove(&self, rt: &Runtime<Self>, pieces: &[Self::Piece]);
    /// An extension starts: gives the tabs its pieces, and from now on calls `Runtime::receive`,
    /// `loaded` and the like for it.
    fn connect(self: &Rc<Self>, rt: &Rc<Runtime<Self>>);
    /// It ends: takes all that back, and closes its popups.
    fn disconnect(&self, rt: &Runtime<Self>);

    // ---- Rules for what may load ----

    fn compile(&self, name: &str, rules: Vec<u8>) -> impl Future<Output = Result<Self::Filter>>;
    /// Deletes the compiled lists of an extension that is gone.
    fn forget_rules(&self, id: &str) -> impl Future<Output = ()>;
    /// Has the tabs go by `Registry::filters` as they are now.
    fn apply_filters(&self);

    // ---- Cookies of ordinary tabs ----

    /// Those a request to this address would carry, or all.
    fn cookies(&self, uri: Option<&str>) -> impl Future<Output = Result<Vec<Cookie>>>;
    fn set_cookie(&self, cookie: &Cookie) -> impl Future<Output = Result<()>>;
    fn delete_cookie(&self, cookie: &Cookie) -> impl Future<Output = Result<()>>;
    /// Calls `api::cookies_changed` whenever one may have changed, from now on. Asked for once.
    fn watch_cookies(self: &Rc<Self>);

    // ---- For tests of the real extensions ----

    /// The shim with reports of what an extension misses, for its page's `diagnostic` messages.
    fn watched(_shim: &str, _config: &Value) -> Option<String> {
        None
    }
    /// Whether such a message was expected.
    fn report(_page: &Self::Page, _item: &Value) -> bool {
        false
    }
}
