//! WebKit's C interface (`WebKit2.dll`), and `View`: one page in a child window.
//!
//! The declarations follow the headers of the WebKit build named in `windows/webkit-build.txt`.
//! That interface changes without notice, so check them again when the build changes.
use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_longlong, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::rc::Rc;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyWindow, MSG, MoveWindow, SW_HIDE, SW_SHOWNA, ShowWindow};

/// Any WebKit object. They are all reference counted; "Create" and "Copy" hand over a reference.
pub type Ref = *const c_void;
type Info = *const c_void;

macro_rules! api {
    ($($name:ident($($arg:ty),*) $(-> $result:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $result)?,)* }
        impl Api {
            /// Fails with the name of the first function this build of WebKit does not have.
            unsafe fn find(library: &Library) -> Result<Self, String> {
                Ok(Self { $($name: *unsafe { library.get(concat!(stringify!($name), "\0").as_bytes()) }
                    .map_err(|_| format!("WebKit2.dll has no {}", stringify!($name)))?,)* })
            }
        }
    };
}

api! {
    WKRelease(Ref);
    WKRetain(Ref) -> Ref;
    WKStringCreateWithUTF8CString(*const c_char) -> Ref;
    WKStringGetMaximumUTF8CStringSize(Ref) -> usize;
    WKStringGetUTF8CString(Ref, *mut c_char, usize) -> usize;
    WKURLCreateWithUTF8CString(*const c_char) -> Ref;
    WKURLCopyString(Ref) -> Ref;
    WKErrorGetErrorCode(Ref) -> c_int;
    WKErrorCopyLocalizedDescription(Ref) -> Ref;
    WKErrorCopyFailingURL(Ref) -> Ref;
    WKWebsiteDataStoreConfigurationCreate() -> Ref;
    WKWebsiteDataStoreConfigurationSetNetworkCacheDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetIndexedDBDatabaseDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetLocalStorageDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetCacheStorageDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetGeneralStorageDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetResourceLoadStatisticsDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetServiceWorkerRegistrationDirectory(Ref, Ref);
    WKWebsiteDataStoreConfigurationSetCookieStorageFile(Ref, Ref);
    WKWebsiteDataStoreCreateWithConfiguration(Ref) -> Ref;
    WKWebsiteDataStoreEnableDefaultNetworkProxySettings(Ref);
    WKContextConfigurationCreate() -> Ref;
    WKContextCreateWithConfiguration(Ref) -> Ref;
    WKPreferencesCreate() -> Ref;
    WKPreferencesSetMediaCapabilitiesEnabled(Ref, bool);
    WKPreferencesSetDeveloperExtrasEnabled(Ref, bool);
    WKPreferencesSetJavaScriptCanOpenWindowsAutomatically(Ref, bool);
    WKPageConfigurationCreate() -> Ref;
    WKPageConfigurationSetWebsiteDataStore(Ref, Ref);
    WKPageConfigurationSetContext(Ref, Ref);
    WKPageConfigurationSetPreferences(Ref, Ref);
    WKViewCreate(RECT, Ref, HWND) -> Ref;
    WKViewGetWindow(Ref) -> HWND;
    WKViewGetPage(Ref) -> Ref;
    WKViewSetIsInWindow(Ref, bool);
    WKPageSetPageNavigationClient(Ref, *const NavigationClient);
    WKPageSetPageUIClient(Ref, *const UiClient);
    WKPageSetPageStateClient(Ref, *const StateClient);
    WKPageSetCustomBackingScaleFactor(Ref, f64);
    WKPageForceRepaint(Ref, *const c_void, extern "C" fn(Ref, *const c_void));
    WKPageLoadURL(Ref, Ref);
    WKPageStopLoading(Ref);
    WKPageReload(Ref);
    WKPageReloadFromOrigin(Ref);
    WKPageGoBack(Ref);
    WKPageGoForward(Ref);
    WKPageCanGoBack(Ref) -> bool;
    WKPageCanGoForward(Ref) -> bool;
    WKPageCopyTitle(Ref) -> Ref;
    WKPageCopyActiveURL(Ref) -> Ref;
    WKPageCopyCommittedURL(Ref) -> Ref;
    WKPageGetEstimatedProgress(Ref) -> f64;
    WKPageGetPageZoomFactor(Ref) -> f64;
    WKPageSetPageZoomFactor(Ref, f64);
    WKPageFindString(Ref, Ref, u32, u32);
    WKPageHideFindUI(Ref);
    WKPageGetInspector(Ref) -> Ref;
    WKInspectorShow(Ref);
    WKNavigationResponseCanShowMIMEType(Ref) -> bool;
    WKNavigationActionShouldPerformDownload(Ref) -> bool;
    WKNavigationResponseCopyResponse(Ref) -> Ref;
    WKURLResponseIsAttachment(Ref) -> bool;
    WKNavigationResponseCopyFrameInfo(Ref) -> Ref;
    WKFrameInfoGetIsMainFrame(Ref) -> bool;
    WKFramePolicyListenerUse(Ref);
    WKFramePolicyListenerDownload(Ref);
    WKDownloadSetClient(Ref, *const DownloadClient);
    WKAuthenticationChallengeGetDecisionListener(Ref) -> Ref;
    WKAuthenticationDecisionListenerCancel(Ref);
    WKSecurityOriginCopyToString(Ref) -> Ref;
    WKPageRunJavaScriptAlertResultListenerCall(Ref);
    WKPageRunJavaScriptConfirmResultListenerCall(Ref, bool);
    WKPageRunJavaScriptPromptResultListenerCall(Ref, Ref);
}

static API: OnceLock<Api> = OnceLock::new();

/// Loads WebKit from its own folder, where its other libraries and page processes are too.
pub fn load(folder: &Path) -> Result<(), String> {
    let dll = folder.join("WebKit2.dll");
    // SAFETY: the folder is the one installed with this program.
    let library = unsafe { Library::load_with_flags(&dll, LOAD_WITH_ALTERED_SEARCH_PATH) }
        .map_err(|why| format!("{} could not be loaded: {why}", dll.display()))?;
    // SAFETY: the signatures in `api!` are those of this build's headers.
    let api = unsafe { Api::find(&library) }?;
    std::mem::forget(library); // WebKit's threads cannot be stopped, so it is never unloaded.
    API.set(api).map_err(|_| "WebKit is already loaded".into())
}

fn api() -> &'static Api {
    API.get().expect("webkit::load comes first")
}

/// Calls WebKit. Everything here runs on the main thread, as WebKit demands.
macro_rules! wk {
    ($name:ident($($arg:expr),* $(,)?)) => {
        // SAFETY: every `Ref` passed is alive, held by an `Owned` or lent for a callback.
        unsafe { (api().$name)($($arg),*) }
    };
}

/// A reference this program has to give back.
struct Owned(Ref);

impl Owned {
    /// For closures: one that says `.0` would copy the pointer and leave the reference behind.
    fn get(&self) -> Ref {
        self.0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            wk!(WKRelease(self.0));
        }
    }
}

fn c_text(text: &str) -> CString {
    CString::new(text.replace('\0', "")).expect("no zero bytes are left")
}

fn string(text: &str) -> Owned {
    Owned(wk!(WKStringCreateWithUTF8CString(c_text(text).as_ptr())))
}

fn text_of(string: Ref) -> String {
    if string.is_null() {
        return String::new();
    }
    let mut bytes = vec![0u8; wk!(WKStringGetMaximumUTF8CStringSize(string))];
    let length = wk!(WKStringGetUTF8CString(string, bytes.as_mut_ptr().cast(), bytes.len()));
    bytes.truncate(length.saturating_sub(1)); // The count includes the final zero.
    String::from_utf8_lossy(&bytes).into_owned()
}

fn url_text(url: Ref) -> String {
    if url.is_null() { String::new() } else { text_of(Owned(wk!(WKURLCopyString(url))).0) }
}

/// A slot of a client structure this program leaves empty.
type Unused = *const c_void;

#[repr(C)]
struct NavigationClient {
    version: c_int,
    info: Info,
    decide_action: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    decide_response: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    decide_plugin: Unused,
    did_start: extern "C" fn(Ref, Ref, Ref, Info),
    did_redirect: Unused,
    did_fail_provisional: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    did_commit: Unused,
    did_finish: Unused,
    did_fail: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    did_fail_in_subframe: Unused,
    did_finish_document: Unused,
    did_same_document: Unused,
    rendering_progress: Unused,
    can_authenticate: Unused,
    did_receive_challenge: extern "C" fn(Ref, Ref, Info),
    did_crash: extern "C" fn(Ref, Info),
    copy_crypto_key: Unused,
    gestures: [Unused; 4],
    did_terminate: Unused,
    content_rule_list: Unused,
    copy_signed_key: Unused,
    action_became_download: extern "C" fn(Ref, Ref, Ref, Info),
    response_became_download: extern "C" fn(Ref, Ref, Ref, Info),
    menu_created_download: extern "C" fn(Ref, Ref, Info),
}

#[repr(C)]
struct UiClient {
    version: c_int,
    info: Info,
    create_new_page_v0: Unused,
    show_page: Unused,
    close: extern "C" fn(Ref, Info),
    v0_before_key: [Unused; 9],
    did_not_handle_key: extern "C" fn(Ref, *const MSG, Info),
    v0_after_key: [Unused; 25],
    v1_to_v5: [Unused; 19],
    create_new_page: extern "C" fn(Ref, Ref, Ref, Ref, Info) -> Ref,
    run_alert: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Info),
    run_confirm: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Info),
    run_prompt: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Ref, Info),
    v6_to_v13: [Unused; 11],
}

/// Pairs of "will change" and "did change".
#[repr(C)]
struct StateClient {
    version: c_int,
    info: Info,
    changes: [Option<extern "C" fn(Info)>; 20],
    did_swap_processes: Unused,
}

#[repr(C)]
struct DownloadClient {
    version: c_int,
    info: Info,
    will_redirect: Unused,
    did_receive_challenge: Unused,
    decide_destination: extern "C" fn(Ref, Ref, Ref, Info) -> Ref,
    did_write: extern "C" fn(Ref, c_longlong, c_longlong, c_longlong, Info),
    did_finish: extern "C" fn(Ref, Info),
    did_fail: extern "C" fn(Ref, Ref, Ref, Info),
}

/// A question a page asks with a dialog.
pub enum Question {
    Alert(String),
    Confirm(String),
    /// With the answer to start from.
    Prompt(String, String),
}

pub type Answer = Box<dyn FnOnce(Option<String>)>;

/// What a page tells the tab that shows it.
pub trait Events {
    /// The title, address, progress, or what Back and Forward can do has changed.
    fn changed(&self);
    fn started(&self);
    /// The page at the address did not load.
    fn failed(&self, uri: &str, code: i32, why: &str);
    fn crashed(&self);
    /// The page wants a window of its own: build it with `View::for_page`.
    fn new_page(&self, configuration: Ref) -> Option<Rc<View>>;
    fn close(&self);
    /// A key press neither the page nor WebKit used.
    fn key(&self, message: &MSG);
    /// `answer` has to be called in the end; `None` stands for Cancel.
    fn ask(&self, site: &str, question: Question, answer: Answer);
    fn download_path(&self, suggested: &str) -> Option<PathBuf>;
    fn download_done(&self, path: Option<&Path>, why: &str);
}

thread_local! {
    // WebKit can call back after a tab is gone. It is given a number and not a pointer, so that
    // a late call finds nothing instead of freed memory.
    static TABS: RefCell<HashMap<usize, Rc<dyn Events>>> = RefCell::default();
    static NEXT: Cell<usize> = const { Cell::new(1) };
    static DOWNLOADS: RefCell<HashMap<Ref, PathBuf>> = RefCell::default();
}

fn tab(info: Info) -> Option<Rc<dyn Events>> {
    TABS.with_borrow(|tabs| tabs.get(&info.addr()).cloned())
}

extern "C" fn changed(info: Info) {
    if let Some(tab) = tab(info) {
        tab.changed();
    }
}

extern "C" fn did_start(_: Ref, _: Ref, _: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.started();
    }
}

extern "C" fn did_fail(_: Ref, _: Ref, error: Ref, _: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        let uri = url_text(Owned(wk!(WKErrorCopyFailingURL(error))).0);
        let why = text_of(Owned(wk!(WKErrorCopyLocalizedDescription(error))).0);
        tab.failed(&uri, wk!(WKErrorGetErrorCode(error)), &why);
    }
}

extern "C" fn did_crash(_: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.crashed();
    }
}

extern "C" fn decide_action(_: Ref, action: Ref, listener: Ref, _: Ref, _: Info) {
    decide(listener, wk!(WKNavigationActionShouldPerformDownload(action))); // A link with "download".
}

extern "C" fn decide_response(_: Ref, response: Ref, listener: Ref, _: Ref, _: Info) {
    let frame = Owned(wk!(WKNavigationResponseCopyFrameInfo(response)));
    let details = Owned(wk!(WKNavigationResponseCopyResponse(response)));
    let unknown_type = wk!(WKFrameInfoGetIsMainFrame(frame.0)) && !wk!(WKNavigationResponseCanShowMIMEType(response));
    decide(listener, unknown_type || wk!(WKURLResponseIsAttachment(details.0)));
}

fn decide(listener: Ref, download: bool) {
    if download { wk!(WKFramePolicyListenerDownload(listener)) } else { wk!(WKFramePolicyListenerUse(listener)) }
}

/// Sign-in prompts and untrusted certificates both arrive here. Until there is an interface for
/// them both are refused; accepting a certificate silently would undo HTTPS.
extern "C" fn did_receive_challenge(_: Ref, challenge: Ref, _: Info) {
    let listener = wk!(WKAuthenticationChallengeGetDecisionListener(challenge));
    wk!(WKAuthenticationDecisionListenerCancel(listener));
}

extern "C" fn became_download(_: Ref, _: Ref, download: Ref, info: Info) {
    start_download(download, info);
}

extern "C" fn menu_download(_: Ref, download: Ref, info: Info) {
    start_download(download, info);
}

fn start_download(download: Ref, info: Info) {
    let client = DownloadClient {
        version: 0,
        info,
        will_redirect: null(),
        did_receive_challenge: null(),
        decide_destination,
        did_write,
        did_finish: download_finished,
        did_fail: download_failed,
    };
    wk!(WKDownloadSetClient(download, &client));
}

extern "C" fn decide_destination(download: Ref, _: Ref, suggested: Ref, info: Info) -> Ref {
    let Some(path) = tab(info).and_then(|tab| tab.download_path(&text_of(suggested))) else { return null() };
    let name = string(&path.to_string_lossy());
    DOWNLOADS.with_borrow_mut(|all| all.insert(download, path));
    wk!(WKRetain(name.0)) // WebKit takes over this reference.
}

extern "C" fn did_write(_: Ref, _: c_longlong, _: c_longlong, _: c_longlong, _: Info) {}

extern "C" fn download_finished(download: Ref, info: Info) {
    let path = DOWNLOADS.with_borrow_mut(|all| all.remove(&download));
    if let Some(tab) = tab(info) {
        tab.download_done(path.as_deref(), "");
    }
}

extern "C" fn download_failed(download: Ref, error: Ref, _: Ref, info: Info) {
    DOWNLOADS.with_borrow_mut(|all| all.remove(&download));
    if let Some(tab) = tab(info) {
        tab.download_done(None, &text_of(Owned(wk!(WKErrorCopyLocalizedDescription(error))).0));
    }
}

extern "C" fn close(_: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.close();
    }
}

extern "C" fn did_not_handle_key(_: Ref, message: *const MSG, info: Info) {
    // SAFETY: WebKit passes the message it was given, or nothing for keys a script made up.
    if let (Some(tab), Some(message)) = (tab(info), unsafe { message.as_ref() }) {
        tab.key(message);
    }
}

extern "C" fn create_new_page(_: Ref, configuration: Ref, _: Ref, _: Ref, info: Info) -> Ref {
    match tab(info).and_then(|tab| tab.new_page(configuration)) {
        Some(view) => wk!(WKRetain(view.page)),
        None => null(),
    }
}

fn ask(info: Info, origin: Ref, question: Question, answer: Answer) {
    let site = text_of(Owned(wk!(WKSecurityOriginCopyToString(origin))).0);
    match tab(info) {
        Some(tab) => tab.ask(&site, question, answer),
        None => answer(None),
    }
}

extern "C" fn run_alert(_: Ref, message: Ref, _: Ref, origin: Ref, listener: Ref, info: Info) {
    let listener = Owned(wk!(WKRetain(listener)));
    let answer = Box::new(move |_| wk!(WKPageRunJavaScriptAlertResultListenerCall(listener.get())));
    ask(info, origin, Question::Alert(text_of(message)), answer);
}

extern "C" fn run_confirm(_: Ref, message: Ref, _: Ref, origin: Ref, listener: Ref, info: Info) {
    let listener = Owned(wk!(WKRetain(listener)));
    let answer = Box::new(move |yes: Option<String>| wk!(WKPageRunJavaScriptConfirmResultListenerCall(listener.get(), yes.is_some())));
    ask(info, origin, Question::Confirm(text_of(message)), answer);
}

extern "C" fn run_prompt(_: Ref, message: Ref, default: Ref, _: Ref, origin: Ref, listener: Ref, info: Info) {
    let listener = Owned(wk!(WKRetain(listener)));
    let answer = Box::new(move |text: Option<String>| {
        let text = text.map(|text| string(&text));
        wk!(WKPageRunJavaScriptPromptResultListenerCall(listener.get(), text.as_ref().map_or(null(), |t| t.0)));
    });
    ask(info, origin, Question::Prompt(text_of(message), text_of(default)), answer);
}

/// What all pages share: cookies, caches and the pool of page processes.
pub struct Engine {
    configuration: Owned,
}

impl Engine {
    /// Cookies and site data are kept in `data`.
    pub fn new(data: &Path) -> Self {
        let store = Owned(wk!(WKWebsiteDataStoreConfigurationCreate()));
        let place = |name: &str| string(&data.join(name).to_string_lossy());
        wk!(WKWebsiteDataStoreConfigurationSetNetworkCacheDirectory(store.0, place("cache").0));
        wk!(WKWebsiteDataStoreConfigurationSetCacheStorageDirectory(store.0, place("cache-storage").0));
        wk!(WKWebsiteDataStoreConfigurationSetIndexedDBDatabaseDirectory(store.0, place("indexed-db").0));
        wk!(WKWebsiteDataStoreConfigurationSetLocalStorageDirectory(store.0, place("local-storage").0));
        wk!(WKWebsiteDataStoreConfigurationSetGeneralStorageDirectory(store.0, place("storage").0));
        wk!(WKWebsiteDataStoreConfigurationSetResourceLoadStatisticsDirectory(store.0, place("statistics").0));
        wk!(WKWebsiteDataStoreConfigurationSetServiceWorkerRegistrationDirectory(store.0, place("service-workers").0));
        wk!(WKWebsiteDataStoreConfigurationSetCookieStorageFile(store.0, place("cookies.db").0));
        let store = Owned(wk!(WKWebsiteDataStoreCreateWithConfiguration(store.0)));
        wk!(WKWebsiteDataStoreEnableDefaultNetworkProxySettings(store.0));

        let context = Owned(wk!(WKContextConfigurationCreate()));
        let context = Owned(wk!(WKContextCreateWithConfiguration(context.0)));
        let preferences = Owned(wk!(WKPreferencesCreate()));
        wk!(WKPreferencesSetMediaCapabilitiesEnabled(preferences.0, false)); // As WebKit's own sample does.
        wk!(WKPreferencesSetDeveloperExtrasEnabled(preferences.0, true));
        wk!(WKPreferencesSetJavaScriptCanOpenWindowsAutomatically(preferences.0, false)); // No pop-ups without a click.

        let configuration = Owned(wk!(WKPageConfigurationCreate()));
        wk!(WKPageConfigurationSetWebsiteDataStore(configuration.0, store.0));
        wk!(WKPageConfigurationSetContext(configuration.0, context.0));
        wk!(WKPageConfigurationSetPreferences(configuration.0, preferences.0));
        Self { configuration }
    }
}

/// One page, drawn in a child window of `parent`.
pub struct View {
    view: Owned,
    page: Ref,
    id: usize,
}

impl View {
    pub fn new(engine: &Engine, parent: HWND, events: Rc<dyn Events>) -> Rc<Self> {
        Self::for_page(engine.configuration.0, parent, events)
    }

    pub fn for_page(configuration: Ref, parent: HWND, events: Rc<dyn Events>) -> Rc<Self> {
        let id = NEXT.replace(NEXT.get() + 1);
        TABS.with_borrow_mut(|tabs| tabs.insert(id, events));
        let info: Info = std::ptr::without_provenance(id);
        let view = Owned(wk!(WKViewCreate(RECT::default(), configuration, parent)));
        let page = wk!(WKViewGetPage(view.0));
        let navigation = NavigationClient {
            version: 3,
            info,
            decide_action,
            decide_response,
            decide_plugin: null(),
            did_start,
            did_redirect: null(),
            did_fail_provisional: did_fail,
            did_commit: null(),
            did_finish: null(),
            did_fail,
            did_fail_in_subframe: null(),
            did_finish_document: null(),
            did_same_document: null(),
            rendering_progress: null(),
            can_authenticate: null(),
            did_receive_challenge,
            did_crash,
            copy_crypto_key: null(),
            gestures: [null(); 4],
            did_terminate: null(),
            content_rule_list: null(),
            copy_signed_key: null(),
            action_became_download: became_download,
            response_became_download: became_download,
            menu_created_download: menu_download,
        };
        wk!(WKPageSetPageNavigationClient(page, &navigation));
        let ui = UiClient {
            version: 13,
            info,
            create_new_page_v0: null(),
            show_page: null(),
            close,
            v0_before_key: [null(); 9],
            did_not_handle_key,
            v0_after_key: [null(); 25],
            v1_to_v5: [null(); 19],
            create_new_page,
            run_alert,
            run_confirm,
            run_prompt,
            v6_to_v13: [null(); 11],
        };
        wk!(WKPageSetPageUIClient(page, &ui));
        let mut changes = [None; 20];
        for did in [1, 3, 5, 9, 11, 13] {
            changes[did] = Some(changed as extern "C" fn(Info)); // Loading, title, address, progress, back, forward.
        }
        wk!(WKPageSetPageStateClient(page, &StateClient { version: 0, info, changes, did_swap_processes: null() }));
        wk!(WKViewSetIsInWindow(view.0, true));
        Rc::new(Self { view, page, id })
    }

    pub fn window(&self) -> HWND {
        wk!(WKViewGetWindow(self.view.0))
    }

    /// In real pixels, from the corner of the parent window.
    pub fn place(&self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: the window lives as long as the view.
        unsafe { MoveWindow(self.window(), x, y, width, height, 1) };
    }

    pub fn set_visible(&self, visible: bool) {
        // SAFETY: as in `place`.
        unsafe { ShowWindow(self.window(), if visible { SW_SHOWNA } else { SW_HIDE }) };
        if visible {
            extern "C" fn done(_: Ref, _: *const c_void) {}
            wk!(WKPageForceRepaint(self.page, null(), done)); // Or a page that was hidden stays black.
        }
    }

    /// WebKit draws badly at fractional scales on Windows, so its own sample browser rounds too.
    pub fn set_scale(&self, scale: f64) {
        wk!(WKPageSetCustomBackingScaleFactor(self.page, scale.round().max(1.0)));
    }

    pub fn load(&self, uri: &str) {
        let url = Owned(wk!(WKURLCreateWithUTF8CString(c_text(uri).as_ptr())));
        wk!(WKPageLoadURL(self.page, url.0));
    }

    pub fn stop(&self) {
        wk!(WKPageStopLoading(self.page));
    }

    pub fn reload(&self, without_cache: bool) {
        if without_cache { wk!(WKPageReloadFromOrigin(self.page)) } else { wk!(WKPageReload(self.page)) }
    }

    pub fn back(&self) {
        wk!(WKPageGoBack(self.page));
    }

    pub fn forward(&self) {
        wk!(WKPageGoForward(self.page));
    }

    pub fn can_go_back(&self) -> bool {
        wk!(WKPageCanGoBack(self.page))
    }

    pub fn can_go_forward(&self) -> bool {
        wk!(WKPageCanGoForward(self.page))
    }

    pub fn title(&self) -> String {
        text_of(Owned(wk!(WKPageCopyTitle(self.page))).0)
    }

    pub fn uri(&self) -> String {
        url_text(Owned(wk!(WKPageCopyActiveURL(self.page))).0)
    }

    /// From 0 to 1; 1 when nothing is loading.
    /// The address of the page that is shown. Unlike `uri`, never one that is only being tried:
    /// a page that fails to load or turns out to be a download was not visited.
    pub fn shown(&self) -> String {
        url_text(Owned(wk!(WKPageCopyCommittedURL(self.page))).0)
    }

    pub fn progress(&self) -> f64 {
        wk!(WKPageGetEstimatedProgress(self.page))
    }

    pub fn zoom(&self) -> f64 {
        wk!(WKPageGetPageZoomFactor(self.page))
    }

    pub fn set_zoom(&self, zoom: f64) {
        wk!(WKPageSetPageZoomFactor(self.page, zoom));
    }

    /// Finds the next match, or the one before, and highlights all of them.
    pub fn find(&self, text: &str, backwards: bool) {
        const CASE_INSENSITIVE: u32 = 1 << 0;
        const BACKWARDS: u32 = 1 << 3;
        const WRAP: u32 = 1 << 4;
        const HIGHLIGHT: u32 = 1 << 7;
        let options = CASE_INSENSITIVE | WRAP | HIGHLIGHT | if backwards { BACKWARDS } else { 0 };
        wk!(WKPageFindString(self.page, string(text).0, options, 1000));
    }

    pub fn end_find(&self) {
        wk!(WKPageHideFindUI(self.page));
    }

    pub fn inspect(&self) {
        let inspector = wk!(WKPageGetInspector(self.page));
        wk!(WKInspectorShow(inspector));
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let events = TABS.with_borrow_mut(|tabs| tabs.remove(&self.id));
        // WebKit leaves its window behind, and the next message to that one would crash. Destroying
        // it also closes the page. SAFETY: the window is gone or still belongs to this view.
        unsafe { DestroyWindow(self.window()) };
        drop(events); // After the borrow: this can drop the tab itself.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// The places of the callbacks in WebKit's headers, counted in pointers. Count the `void*` fields
    /// named "unused" too: one left out makes WebKit call the wrong function.
    #[test]
    fn client_structures_match_the_headers() {
        let word = size_of::<usize>();
        // The version and the pointer after it take the first two.
        assert_eq!(offset_of!(UiClient, close), (1 + 3) * word);
        assert_eq!(offset_of!(UiClient, did_not_handle_key), (1 + 13) * word);
        assert_eq!(offset_of!(UiClient, create_new_page), (1 + 58) * word);
        assert_eq!(offset_of!(UiClient, run_prompt), (1 + 61) * word);
        assert_eq!(size_of::<UiClient>(), (1 + 73) * word); // Version 13 ends with slot 72.
        assert_eq!(offset_of!(NavigationClient, did_receive_challenge), (2 + 14) * word);
        assert_eq!(size_of::<NavigationClient>(), (2 + 27) * word);
        assert_eq!(size_of::<StateClient>(), (2 + 21) * word);
        assert_eq!(size_of::<DownloadClient>(), (2 + 6) * word);
    }
}
