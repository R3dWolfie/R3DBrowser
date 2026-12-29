//! What extensions need of WebKit's C interface, most of it from our patch `0024`: scripts and
//! style sheets for the pages that match, messages with an answer, pages of a scheme of the
//! browser's own, single cookies, what a page asks for, and lines in a page's menu.
use super::*;
use r3dbrowser_core::extensions::pages::{Own, Resource};
use r3dbrowser_core::extensions::{Cookie, Kind, SameSite, Script, menus, navigation, store};

pub use r3dbrowser_core::extensions::pages::SCHEME;

/// Texts for WebKit, which takes no list of Rust's.
fn array<T: AsRef<str>>(texts: &[T]) -> Owned {
    let array = Owned(wk!(WKMutableArrayCreate()));
    texts.iter().for_each(|text| wk!(WKArrayAppendItem(array.0, string(text.as_ref()).0)));
    array
}

/// Text that WebKit lends for a call. Empty for none.
fn lent(text: *const c_char) -> String {
    // SAFETY: zero-terminated and there as long as the call, as `WKExtensionSupport.h` says.
    if text.is_null() { String::new() } else { unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy().into_owned() }
}

// ---- Scripts and style sheets ----

/// A script or style sheet that pages are given.
#[derive(Clone)]
pub struct Piece {
    object: Rc<Owned>,
    is_sheet: bool,
}

impl Piece {
    fn new(object: Ref, is_sheet: bool) -> Self {
        Self { object: Rc::new(Owned(object)), is_sheet }
    }

    /// One of the browser's own, for every page.
    pub(super) fn script(source: &str, time: c_int, main_frame_only: bool, world: Option<&str>) -> Self {
        let source = string(source);
        Self::new(match world {
            Some(world) => wk!(WKUserScriptCreateWithSourceInWorld(source.0, time, main_frame_only, string(world).0)),
            None => wk!(WKUserScriptCreateWithSource(source.0, time, main_frame_only)),
        }, false)
    }

    /// A style sheet of the browser's own, which a page's rules cannot undo.
    pub(super) fn sheet(source: &str) -> Self {
        let (pages, none) = (array(&["http://*/*", "https://*/*", "file:///*"]), array::<&str>(&[]));
        Self::new(wk!(WKUserStyleSheetCreateForPages(string(source).0, false, false, string("").0, pages.0, none.0)), true)
    }

    /// The same for one site, and there not for what its pages embed.
    pub(super) fn sheet_for(source: &str, host: &str) -> Self {
        let (pages, none) = (array(&[format!("http://{host}/*"), format!("https://{host}/*")]), array::<&str>(&[]));
        Self::new(wk!(WKUserStyleSheetCreateForPages(string(source).0, false, true, string("").0, pages.0, none.0)), true)
    }

    /// One of an extension's.
    pub fn of(script: &Script) -> Self {
        let (source, world) = (string(script.source), string(script.world.unwrap_or_default()));
        let (allow, deny) = (array(script.allow), array(script.deny));
        let time = match script.kind {
            Kind::Style => return Self::new(wk!(WKUserStyleSheetCreateForPages(source.0, true, !script.frames, world.0, allow.0, deny.0)), true),
            Kind::Early => AT_DOCUMENT_START,
            Kind::Late => AT_DOCUMENT_END,
        };
        Self::new(wk!(WKUserScriptCreateForPages(source.0, time, !script.frames, world.0, allow.0, deny.0)), false)
    }

    pub(super) fn add(&self, content: Ref) {
        if self.is_sheet {
            wk!(WKUserContentControllerAddStyleSheet(content, self.object.0));
        } else {
            wk!(WKUserContentControllerAddUserScript(content, self.object.0));
        }
    }

    pub(super) fn remove(&self, content: Ref) {
        if self.is_sheet {
            wk!(WKUserContentControllerRemoveStyleSheet(content, self.object.0));
        } else {
            wk!(WKUserContentControllerRemoveUserScript(content, self.object.0));
        }
    }
}

// ---- Messages ----

/// The way back to a script that waits. WebKit has to be told in every case, or the script would
/// wait for good.
pub struct Reply(Option<Owned>);

impl Reply {
    /// The answer is a text: there is no other that could also say what went wrong.
    pub fn finish(mut self, answer: &str) {
        if let Some(listener) = self.0.take() {
            wk!(WKCompletionListenerComplete(listener.0, string(answer).0));
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(listener) = self.0.take() {
            wk!(WKCompletionListenerComplete(listener.0, null()));
        }
    }
}

/// Something a script posted.
pub struct Message {
    /// The page it is in, by `View::id`.
    pub page: usize,
    pub text: String,
    pub reply: Reply,
}

type Heard = Rc<dyn Fn(Message)>;
type Serve = Rc<dyn Fn(Asked)>;

thread_local! {
    static HANDLERS: RefCell<HashMap<usize, Heard>> = RefCell::default();
    /// What is done with a message from the script on the stores' pages.
    static STORE: RefCell<Option<Heard>> = RefCell::default();
    static FILES: RefCell<Option<Serve>> = RefCell::default();
}

fn deliver(message: Ref, reply: Ref, heard: Option<Heard>) {
    let reply = Reply(Some(Owned::also(reply)));
    let (body, frame) = (wk!(WKScriptMessageGetBody(message)), wk!(WKScriptMessageGetFrameInfo(message)));
    if body.is_null() || wk!(WKGetTypeID(body)) != wk!(WKStringGetTypeID()) {
        return;
    }
    let page = PAGES.with_borrow(|pages| pages.get(&wk!(WKFrameInfoGetPage(frame))).copied());
    if let (Some(heard), Some(page)) = (heard, page) {
        heard(Message { page, text: text_of(body), reply });
    }
}

extern "C" fn heard(message: Ref, reply: Ref, info: Info) {
    deliver(message, reply, HANDLERS.with_borrow(|all| all.get(&info.addr()).cloned()));
}

extern "C" fn store_heard(message: Ref, reply: Ref, _: Info) {
    deliver(message, reply, STORE.with_borrow(Clone::clone));
}

/// Hears what scripts post under a name, for as long as it is there.
pub struct Handler {
    content: Owned,
    name: String,
    /// Which world they are in. Without one it is the page's own.
    world: Option<String>,
    id: usize,
    /// It hears the pages of containers too.
    everywhere: Option<Weak<Contents>>,
}

/// Has what scripts post under a name go to the handler with this number.
pub(super) fn listen(content: Ref, name: &str, world: Option<&str>, number: usize) {
    let info: Info = std::ptr::without_provenance(number);
    match world {
        Some(world) => wk!(WKUserContentControllerAddScriptMessageHandlerInWorld(content, string(name).0, string(world).0, heard, info)),
        None => wk!(WKUserContentControllerAddScriptMessageHandler(content, string(name).0, heard, info)),
    }
}

impl Handler {
    fn new(content: Ref, name: &str, world: Option<&str>, act: impl Fn(Message) + 'static) -> Self {
        let id = NEXT.replace(NEXT.get() + 1);
        HANDLERS.with_borrow_mut(|all| all.insert(id, Rc::new(act)));
        listen(content, name, world, id);
        Self { content: Owned::also(content), name: name.into(), world: world.map(Into::into), id, everywhere: None }
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        let world = string(self.world.as_deref().unwrap_or_default());
        wk!(WKUserContentControllerRemoveScriptMessageHandlerInWorld(self.content.0, string(&self.name).0, world.0));
        if let Some(contents) = self.everywhere.as_ref().and_then(Weak::upgrade) {
            contents.heard.borrow_mut().retain(|(number, _)| *number != self.id);
            contents.containers.borrow().values().for_each(|(content, _)| wk!(WKUserContentControllerRemoveScriptMessageHandlerInWorld(content.0, string(&self.name).0, world.0)));
        }
        let act = HANDLERS.with_borrow_mut(|all| all.remove(&self.id));
        drop(act); // After the borrow, for what it holds on to.
    }
}

pub(super) fn add_store_button(content: Ref, button: &Piece) {
    button.add(content);
    let name = string(store::WORLD);
    wk!(WKUserContentControllerAddScriptMessageHandlerInWorld(content, name.0, name.0, store_heard, null()));
}

/// What is done when that script asks for something.
pub fn on_store_message(act: impl Fn(Message) + 'static) {
    STORE.with_borrow_mut(|heard| *heard = Some(Rc::new(act)));
}

// ---- Files of extensions ----

/// A page asks for a file at an address of `SCHEME`.
pub struct Asked {
    /// The page, by `View::id`.
    pub page: usize,
    pub uri: String,
    /// Who asks in it. Empty for the page itself.
    pub origin: String,
    pub task: Task,
}

/// What WebKit waits for. Dropped without an answer, the file counts as not there.
pub struct Task(Option<Owned>);

impl Task {
    pub fn finish(mut self, file: &Resource) {
        let Some(task) = self.0.take() else { return };
        let headers = Owned(wk!(WKMutableDictionaryCreate()));
        for (name, value) in &file.headers {
            wk!(WKDictionarySetItem(headers.0, string(name).0, string(value).0));
        }
        // WebKit wants the type alone here, and takes how the text is written from the header.
        let kind = file.mime.split(';').next().unwrap_or_default();
        wk!(WKURLSchemeTaskFinish(task.0, 200, string(kind).0, headers.0, file.bytes.as_ptr(), file.bytes.len()));
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            wk!(WKURLSchemeTaskFail(task.0));
        }
    }
}

extern "C" fn file_asked(page: Ref, task: Ref, request: Ref, origin: Ref, _: Info) {
    let task = Task(Some(Owned::also(task)));
    let page = PAGES.with_borrow(|pages| pages.get(&page).copied());
    let uri = url_text(Owned(wk!(WKURLRequestCopyURL(request))).0);
    if let (Some(page), Some(serve)) = (page, FILES.with_borrow(Clone::clone)) {
        serve(Asked { page, uri, origin: text_of(origin), task });
    }
}

pub(super) fn serve_files(configuration: &Owned) {
    wk!(WKPageConfigurationSetURLSchemeHandler(configuration.0, string(SCHEME).0, file_asked, null()));
}

/// What is done when a page asks for a file of an extension.
pub fn on_file_asked(act: impl Fn(Asked) + 'static) {
    FILES.with_borrow_mut(|serve| *serve = Some(Rc::new(act)));
}

// ---- What ordinary pages have of an extension, and its own pages ----

/// The cookies and storage of an extension's own pages, for one run of it.
pub struct OwnStore(Owned);

impl Engine {
    /// Has the script run that shows a button on the pages of the extension stores, which are at
    /// `sites`. In private windows too: adding an extension is no part of what they forget.
    pub fn show_store_button(&self, sites: &[String]) {
        let button = Piece::of(&Script { source: store::SCRIPT, kind: Kind::Early, frames: false, world: Some(store::WORLD), allow: sites, deny: &[] });
        self.contents.each(|content, _| add_store_button(content, &button));
        self.contents.store_button.replace(Some(button));
    }

    pub fn add_pieces(&self, pieces: &[Piece]) {
        pieces.iter().for_each(|piece| piece.add(self.contents.ordinary.0));
        self.contents.containers.borrow().values().for_each(|(content, _)| pieces.iter().for_each(|piece| piece.add(content.0)));
        self.contents.given.borrow_mut().extend(pieces.iter().cloned());
    }

    pub fn remove_pieces(&self, pieces: &[Piece]) {
        pieces.iter().for_each(|piece| piece.remove(self.contents.ordinary.0));
        self.contents.containers.borrow().values().for_each(|(content, _)| pieces.iter().for_each(|piece| piece.remove(content.0)));
        self.contents.given.borrow_mut().retain(|given| !pieces.iter().any(|piece| Rc::ptr_eq(&piece.object, &given.object)));
    }

    /// Hears what scripts in this world post in ordinary pages. The name is that of the world.
    pub fn hear(&self, world: &str, act: impl Fn(Message) + 'static) -> Handler {
        let mut handler = Handler::new(self.contents.ordinary.0, world, Some(world), act);
        self.contents.containers.borrow().values().for_each(|(content, _)| listen(content.0, world, Some(world), handler.id));
        self.contents.heard.borrow_mut().push((handler.id, world.into()));
        handler.everywhere = Some(Rc::downgrade(&self.contents));
        handler
    }

    pub fn own_store(&self) -> OwnStore {
        OwnStore(Self::passing_store())
    }

    /// Makes a page of an extension's own and has it load. It shares only the pool of processes with
    /// the browser's pages. Its scripts post under `name`.
    pub fn own_page(&self, own: &Own, store: &OwnStore, name: &str, parent: HWND, events: Rc<dyn Events>, act: impl Fn(Message) + 'static) -> (Rc<View>, Handler) {
        let content = Owned(wk!(WKUserContentControllerCreate()));
        Piece::script(&own.shim, AT_DOCUMENT_START, true, None).add(content.0);
        let handler = Handler::new(content.0, name, None, act);
        let configuration = Self::configure(&store.0, &self.context, &self.preferences, content.0);
        serve_files(&configuration);
        wk!(WKPageConfigurationSetOverrideContentSecurityPolicy(configuration.0, string(&own.csp).0));
        if !own.reach.is_empty() {
            wk!(WKPageConfigurationSetCORSDisablingPatterns(configuration.0, array(&own.reach).0));
        }
        let view = View::for_page(configuration.0, parent, events);
        view.load(&own.uri);
        (view, handler)
    }
}

// ---- Cookies ----

/// `WKCookie`.
#[repr(C)]
pub struct RawCookie {
    name: *const c_char,
    value: *const c_char,
    domain: *const c_char,
    path: *const c_char,
    /// In milliseconds since 1970, or 0 for the end of the session.
    expires: f64,
    is_http_only: bool,
    is_secure: bool,
    same_site: c_int,
}

type Cookies = Box<dyn FnOnce(Vec<Cookie>)>;
type Done = Box<dyn FnOnce()>;

extern "C" fn cookies_found(found: *const RawCookie, count: usize, done: *mut c_void) {
    // SAFETY: the pointer `Engine::cookies` made, which WebKit hands back exactly once, and as many
    // cookies as it says.
    let (done, found) = unsafe { (Box::from_raw(done.cast::<Cookies>()), if found.is_null() { &[] } else { std::slice::from_raw_parts(found, count) }) };
    done(found.iter().map(|cookie| Cookie {
        name: lent(cookie.name),
        value: lent(cookie.value),
        domain: lent(cookie.domain),
        path: lent(cookie.path),
        expires: (cookie.expires > 0.0).then_some((cookie.expires / 1000.0) as i64),
        http_only: cookie.is_http_only,
        secure: cookie.is_secure,
        same_site: match cookie.same_site {
            1 => SameSite::Lax,
            2 => SameSite::Strict,
            _ => SameSite::None,
        },
    }).collect());
}

extern "C" fn cookie_done(done: *mut c_void) {
    // SAFETY: the pointer `with_cookie` made, which WebKit hands back exactly once.
    let done = unsafe { Box::from_raw(done.cast::<Done>()) };
    done();
}

/// Calls `act` with a cookie as WebKit has it, and with what WebKit is to call once it is done.
fn with_cookie(cookie: &Cookie, done: impl FnOnce() + 'static, act: impl FnOnce(&RawCookie, *mut c_void)) {
    let texts = [&cookie.name, &cookie.value, &cookie.domain, &cookie.path].map(|text| c_text(text));
    let raw = RawCookie {
        name: texts[0].as_ptr(),
        value: texts[1].as_ptr(),
        domain: texts[2].as_ptr(),
        path: texts[3].as_ptr(),
        expires: cookie.expires.map_or(0.0, |seconds| (seconds as f64 * 1000.0).max(1.0)), // 0 would keep it.
        is_http_only: cookie.http_only,
        is_secure: cookie.secure,
        same_site: match cookie.same_site {
            SameSite::None => 0,
            SameSite::Lax => 1,
            SameSite::Strict => 2,
        },
    };
    act(&raw, Box::into_raw(Box::new(Box::new(done) as Done)).cast());
}

/// Those of ordinary pages.
impl Engine {
    fn cookie_store(&self) -> Ref {
        wk!(WKWebsiteDataStoreGetHTTPCookieStore(self.store.0))
    }

    /// All there are, those that are over too. WebKit could be asked for those of one address, but its
    /// part that uses curl, as on Windows, answers that with none.
    pub fn cookies(&self, done: impl FnOnce(Vec<Cookie>) + 'static) {
        let done = Box::into_raw(Box::new(Box::new(done) as Cookies)).cast();
        wk!(WKHTTPCookieStoreGetCookies(self.cookie_store(), string("").0, done, cookies_found));
    }

    pub fn set_cookie(&self, cookie: &Cookie, done: impl FnOnce() + 'static) {
        with_cookie(cookie, done, |raw, done| wk!(WKHTTPCookieStoreSetCookie(self.cookie_store(), raw, done, cookie_done)));
    }

    /// The cookies of a container, by its store (`container_store`).
    pub fn cookies_of(&self, store: Ref, done: impl FnOnce(Vec<Cookie>) + 'static) {
        let done = Box::into_raw(Box::new(Box::new(done) as Cookies)).cast();
        let cookies = wk!(WKWebsiteDataStoreGetHTTPCookieStore(store));
        wk!(WKHTTPCookieStoreGetCookies(cookies, string("").0, done, cookies_found));
    }

    pub fn delete_cookie_of(&self, store: Ref, cookie: &Cookie, done: impl FnOnce() + 'static) {
        let cookies = wk!(WKWebsiteDataStoreGetHTTPCookieStore(store));
        with_cookie(cookie, done, |raw, done| wk!(WKHTTPCookieStoreDeleteCookie(cookies, raw, done, cookie_done)));
    }

    pub fn delete_cookie(&self, cookie: &Cookie, done: impl FnOnce() + 'static) {
        with_cookie(cookie, done, |raw, done| wk!(WKHTTPCookieStoreDeleteCookie(self.cookie_store(), raw, done, cookie_done)));
    }
}

// ---- What a page asks for ----

/// `WKResourceLoad`.
#[repr(C)]
pub struct RawLoad {
    event: c_int,
    identifier: u64,
    kind: c_int,
    is_in_main_frame: bool,
    time: f64,
    url: *const c_char,
    method: *const c_char,
    redirect: *const c_char,
    status: c_int,
    headers: Ref,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stage {
    Sent,
    Answered,
    Finished,
    Failed,
}

/// One step of something a page asks for.
pub struct Load {
    pub stage: Stage,
    pub request: navigation::Request,
    /// Of the answer, if there is one.
    pub response: Option<navigation::Response>,
}

/// How `webRequest` calls a `WebKit::ResourceLoadInfo::Type`.
fn kind_of(kind: c_int, in_main_frame: bool) -> &'static str {
    match kind {
        3 if in_main_frame => "main_frame",
        3 => "sub_frame",
        4 | 13 => "xmlhttprequest", // Fetch and XMLHTTPRequest.
        5 => "font",
        6 => "image",
        7 => "media",
        11 => "script",
        12 => "stylesheet",
        _ => "other",
    }
}

extern "C" fn page_loads(load: *const RawLoad, info: Info) {
    // SAFETY: there as long as the call.
    let load = unsafe { &*load };
    let stage = match load.event {
        0 => Stage::Sent,
        2 => Stage::Answered,
        3 => Stage::Finished,
        4 => Stage::Failed,
        _ => return, // A redirect, after which it goes on.
    };
    let Some(tab) = tab(info) else { return };
    let url = lent(load.url);
    let response = (load.status != 0).then(|| {
        let headers = if load.headers.is_null() { Value::Null } else { value_of(load.headers) };
        let headers = headers.as_object().into_iter().flatten().filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())));
        navigation::Response { url: url.clone(), status: load.status as u32, headers: headers.collect() }
    });
    let method = Some(lent(load.method)).filter(|method| !method.is_empty());
    let request = navigation::Request { id: load.identifier.to_string(), url, method, kind: kind_of(load.kind, load.is_in_main_frame), headers: vec![] };
    tab.loads(Load { stage, request, response });
}

// ---- The menu of a page ----

/// `WKPageContextMenuClientV2`.
#[repr(C)]
pub struct ContextMenuClient {
    version: c_int,
    info: Info,
    v0_get_menu: Unused,
    item_selected: extern "C" fn(Ref, Ref, Info),
    dismissed: Unused,
    get_menu: extern "C" fn(Ref, Ref, *mut Ref, Ref, Ref, Info),
}

/// What a page has under the mouse where its menu is opened.
pub type Hit = menus::Hit;

/// WebKit's numbers for the entries that the menu is arranged by (`WKContextMenuItemTypes.h`).
pub mod tag {
    pub const OPEN_LINK_IN_WINDOW: u32 = 1;
    pub const OPEN_IMAGE_IN_WINDOW: u32 = 4;
    pub const DOWNLOAD_IMAGE: u32 = 5;
    pub const COPY_IMAGE: u32 = 6;
    pub const OPEN_FRAME_IN_WINDOW: u32 = 7;
    pub const COPY: u32 = 8;
    pub const RELOAD: u32 = 12;
    pub const CUT: u32 = 13;
    pub const PASTE: u32 = 14;
    pub const SEARCH_WEB: u32 = 21;
    pub const OPEN_LINK: u32 = 33;
    pub const FONTS: u32 = 40;
    pub const OPEN_MEDIA_IN_WINDOW: u32 = 75;
    pub const FULL_SCREEN: u32 = 80;
    pub const OPEN_LINK_HERE: u32 = 90;
}

/// An entry of the menu WebKit made.
pub struct Entry {
    pub tag: u32,
    pub enabled: bool,
    pub separator: bool,
}

/// A line of a menu.
pub enum Line {
    /// WebKit's own, by its place in the menu WebKit made.
    Webkit(usize),
    Separator,
    Submenu(String, Vec<Line>),
    /// `number` comes back when it is chosen.
    Item { title: String, enabled: bool, checked: Option<bool>, number: usize },
}

/// Below this are the numbers of WebKit's own.
const FIRST_NUMBER: u32 = 10000; // kWKContextMenuItemBaseApplicationTag

/// Windows underlines the letter after an `&` in a menu.
fn title(text: &str) -> Owned {
    string(&text.replace('&', "&&"))
}

/// `webkit` is the menu that WebKit made.
fn append(menu: &Owned, lines: Vec<Line>, webkit: Ref) {
    for line in lines {
        let item = match line {
            Line::Webkit(at) => Owned::also(wk!(WKArrayGetItemAtIndex(webkit, at))),
            Line::Separator => Owned::also(wk!(WKContextMenuItemSeparatorItem())),
            Line::Submenu(text, lines) => {
                let items = Owned(wk!(WKMutableArrayCreate()));
                append(&items, lines, webkit);
                Owned(wk!(WKContextMenuItemCreateAsSubmenu(title(&text).0, true, items.0)))
            }
            Line::Item { title: text, enabled, checked, number } => {
                let tag = FIRST_NUMBER + number as u32;
                Owned(match checked {
                    Some(checked) => wk!(WKContextMenuItemCreateAsCheckableAction(tag, title(&text).0, enabled, checked)),
                    None => wk!(WKContextMenuItemCreateAsAction(tag, title(&text).0, enabled)),
                })
            }
        };
        wk!(WKArrayAppendItem(menu.0, item.0));
    }
}

thread_local! {
    /// The menu that WebKit shows next is not wanted.
    static TURNED_DOWN: Cell<bool> = const { Cell::new(false) };
}

/// Whether the menu that begins now was turned down by `Events::turns_down_menu`. WebKit has no way
/// to be told so: it shows whatever it is handed, so the menu has to be ended as it begins.
pub fn menu_turned_down() -> bool {
    TURNED_DOWN.take()
}

extern "C" fn get_menu(_: Ref, proposed: Ref, new: *mut Ref, hit: Ref, _: Ref, info: Info) {
    const SEPARATOR: u32 = 2; // kWKContextMenuItemTypeSeparator
    let entry = |at| {
        let item = wk!(WKArrayGetItemAtIndex(proposed, at));
        Entry { tag: wk!(WKContextMenuItemGetTag(item)), enabled: wk!(WKContextMenuItemGetEnabled(item)), separator: wk!(WKContextMenuItemGetType(item)) == SEPARATOR }
    };
    let webkit: Vec<Entry> = (0..wk!(WKArrayGetSize(proposed))).map(entry).collect();
    let address = |url: Ref| Some(url_text(Owned(url).0)).filter(|url| !url.is_empty());
    let text = |text: Ref| Some(text_of(Owned(text).0)).filter(|text| !text.trim().is_empty());
    let hit = Hit {
        link: address(wk!(WKHitTestResultCopyAbsoluteLinkURL(hit))),
        label: text(wk!(WKHitTestResultCopyLinkLabel(hit))).or_else(|| text(wk!(WKHitTestResultCopyLinkTitle(hit)))),
        image: address(wk!(WKHitTestResultCopyAbsoluteImageURL(hit))),
        media: address(wk!(WKHitTestResultCopyAbsoluteMediaURL(hit))),
        editable: wk!(WKHitTestResultIsContentEditable(hit)),
        // The C interface does not say. WebKit offers to copy only what is selected.
        selection: webkit.iter().any(|entry| entry.tag == tag::COPY && entry.enabled),
    };
    TURNED_DOWN.set(tab(info).is_some_and(|tab| tab.turns_down_menu(&hit)));
    let all = || (0..webkit.len()).map(Line::Webkit).collect();
    let lines = tab(info).and_then(|tab| tab.menu(&hit, &webkit)).unwrap_or_else(all);
    let menu = Owned(wk!(WKMutableArrayCreate()));
    append(&menu, lines, proposed);
    let menu = wk!(WKRetain(menu.0));
    // SAFETY: a place for one reference, which WebKit gives back.
    unsafe { *new = menu };
}

/// The menu of a page of the browser's own: nothing that opens a window of WebKit's, or loads again
/// what was made here. What is left copies a link, a picture or what is selected.
extern "C" fn get_plain_menu(_: Ref, proposed: Ref, new: *mut Ref, _: Ref, _: Ref, _: Info) {
    const KEPT: [u32; 3] = [3, 6, 8]; // kWKContextMenuItemTagCopyLinkToClipboard, -CopyImageToClipboard and -Copy
    let menu = Owned(wk!(WKMutableArrayCreate()));
    for at in 0..wk!(WKArrayGetSize(proposed)) {
        let item = wk!(WKArrayGetItemAtIndex(proposed, at));
        if KEPT.contains(&wk!(WKContextMenuItemGetTag(item))) {
            wk!(WKArrayAppendItem(menu.0, item));
        }
    }
    let menu = wk!(WKRetain(menu.0));
    // SAFETY: a place for one reference, which WebKit gives back.
    unsafe { *new = menu };
}

extern "C" fn item_selected(_: Ref, item: Ref, info: Info) {
    let number = wk!(WKContextMenuItemGetTag(item)).checked_sub(FIRST_NUMBER);
    if let (Some(tab), Some(number)) = (tab(info), number) {
        tab.menu_chosen(number as usize);
    }
}

impl View {
    /// Whether `Events::loads` hears of all the page asks for. It costs a message for each.
    pub fn observe_loads(&self, on: bool) {
        wk!(WKPageObserveResourceLoads(self.page, on.then_some(page_loads as extern "C" fn(*const RawLoad, Info)), std::ptr::without_provenance(self.id)));
    }

    /// From now on `Events::menu` is asked when a menu is opened on the page.
    pub fn extend_menu(&self) {
        let info = std::ptr::without_provenance(self.id);
        let client = ContextMenuClient { version: 2, info, v0_get_menu: null(), item_selected, dismissed: null(), get_menu };
        wk!(WKPageSetPageContextMenuClient(self.page, &client));
    }

    /// From now on the page's menu only copies.
    pub fn plain_menu(&self) {
        let info = std::ptr::without_provenance(self.id);
        let client = ContextMenuClient { version: 2, info, v0_get_menu: null(), item_selected, dismissed: null(), get_menu: get_plain_menu };
        wk!(WKPageSetPageContextMenuClient(self.page, &client));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// As in `WKExtensionSupport.h` and `WKPageContextMenuClient.h`.
    #[test]
    fn structures_match_the_headers() {
        assert_eq!((offset_of!(RawCookie, expires), offset_of!(RawCookie, is_secure), offset_of!(RawCookie, same_site)), (32, 41, 44));
        assert_eq!(size_of::<RawCookie>(), 48);
        assert_eq!((offset_of!(RawLoad, identifier), offset_of!(RawLoad, kind), offset_of!(RawLoad, is_in_main_frame)), (8, 16, 20));
        assert_eq!((offset_of!(RawLoad, time), offset_of!(RawLoad, url), offset_of!(RawLoad, status), offset_of!(RawLoad, headers)), (24, 32, 56, 64));
        assert_eq!(size_of::<RawLoad>(), 72);
        let word = size_of::<usize>();
        assert_eq!((offset_of!(ContextMenuClient, item_selected), offset_of!(ContextMenuClient, get_menu)), (3 * word, 5 * word));
        assert_eq!(size_of::<ContextMenuClient>(), 6 * word);
    }

    #[test]
    fn what_pages_ask_for_is_named_as_extensions_know_it() {
        assert_eq!([(3, true), (3, false), (4, true), (6, true), (11, false), (12, true), (13, true), (0, true)].map(|(kind, main)| kind_of(kind, main)),
            ["main_frame", "sub_frame", "xmlhttprequest", "image", "script", "stylesheet", "xmlhttprequest", "other"]);
    }
}
