//! WebKit's C interface (`WebKit2.dll`), and `View`: one page in a child window.
//!
//! The declarations follow the headers of the WebKit build named in `windows/webkit-build.txt`.
//! That interface changes without notice, so check them again when the build changes.
use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, c_char, c_int, c_longlong, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use r3dbrowser_core::consent;
use r3dbrowser_core::settings::Autoplay;
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::UpdateWindow;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GWL_STYLE, GetQueueStatus, GetWindowLongPtrW, KillTimer, MSG, MoveWindow, QS_INPUT, SW_HIDE, SW_SHOWNA, SetTimer, ShowWindow, WS_VISIBLE,
};

/// Any WebKit object. They are all reference counted; "Create" and "Copy" hand over a reference.
pub type Ref = *const c_void;
type Info = *const c_void;

macro_rules! api {
    (struct $api:ident; $($name:ident($($arg:ty),*) $(-> $result:ty)?;)*) => {
        #[allow(non_snake_case, dead_code)] // Some are for tests only.
        pub struct $api { $($name: unsafe extern "C" fn($($arg),*) $(-> $result)?,)* }
        impl $api {
            /// Fails with the name of the first function this build of WebKit does not have.
            unsafe fn find(library: &Library) -> Result<Self, String> {
                Ok(Self { $($name: *unsafe { library.get(concat!(stringify!($name), "\0").as_bytes()) }
                    .map_err(|_| format!("WebKit2.dll has no {}", stringify!($name)))?,)* })
            }
        }
    };
}

api! {
    struct Api;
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
    WKWebsiteDataStoreCreateNonPersistentDataStore() -> Ref;
    WKWebsiteDataStoreEnableDefaultNetworkProxySettings(Ref);
    WKWebsiteDataStoreGetHTTPCookieStore(Ref) -> Ref;
    WKHTTPCookieStoreGetCookies(Ref, Ref, *mut c_void, extern "C" fn(*const extension::RawCookie, usize, *mut c_void));
    WKHTTPCookieStoreSetCookie(Ref, *const extension::RawCookie, *mut c_void, extern "C" fn(*mut c_void));
    WKHTTPCookieStoreDeleteCookie(Ref, *const extension::RawCookie, *mut c_void, extern "C" fn(*mut c_void));
    WKHTTPCookieStoreSetHTTPCookieAcceptPolicy(Ref, u32, *mut c_void, extern "C" fn(*mut c_void));
    WKHTTPCookieStoreDeleteAllCookies(Ref, *mut c_void, extern "C" fn(*mut c_void));
    WKPageConfigurationGetWebsiteDataStore(Ref) -> Ref;
    WKWebsiteDataStoreRemoveLocalStorage(Ref, *mut c_void, extern "C" fn(*mut c_void));
    WKWebsiteDataStoreRemoveAllIndexedDatabases(Ref, *mut c_void, extern "C" fn(*mut c_void));
    WKWebsiteDataStoreRemoveAllServiceWorkerRegistrations(Ref, *mut c_void, extern "C" fn(*mut c_void));
    WKWebsiteDataStoreRemoveAllFetchCaches(Ref, *mut c_void, extern "C" fn(*mut c_void));
    WKWebsiteDataStoreRemoveNetworkCache(Ref, *mut c_void, extern "C" fn(*mut c_void));
    WKWebsiteDataStoreRemoveDataModifiedSince(Ref, bool, bool, f64, *mut c_void, extern "C" fn(*mut c_void));
    WKWebsiteDataStoreRemoveMemoryCaches(Ref, *mut c_void, extern "C" fn(*mut c_void));
    WKPageSandboxSetAppContainer(Ref) -> bool;
    WKPageSandboxCountLeftOut() -> u32;
    WKPageGetProcessIdentifier(Ref) -> u32;
    WKContextConfigurationCreate() -> Ref;
    WKContextCreateWithConfiguration(Ref) -> Ref;
    WKContextRegisterURLSchemeAsSecure(Ref, Ref);
    WKContextRegisterURLSchemeAsCORSEnabled(Ref, Ref);
    WKPreferencesCreate() -> Ref;
    WKPreferencesCreateCopy(Ref) -> Ref;
    WKPreferencesSetMediaCapabilitiesEnabled(Ref, bool);
    WKPreferencesSetDeveloperExtrasEnabled(Ref, bool);
    WKPreferencesSetJavaScriptCanOpenWindowsAutomatically(Ref, bool);
    WKPreferencesSetFullScreenEnabled(Ref, bool);
    WKPreferencesSetJavaScriptMarkupEnabled(Ref, bool);
    WKPreferencesSetAsynchronousSpellCheckingEnabled(Ref, bool);
    WKPreferencesSetDefaultFontSize(Ref, u32);
    WKPreferencesSetMinimumFontSize(Ref, u32);
    WKTextCheckerSetSpellCheckingLanguages(Ref);
    WKPageConfigurationCreate() -> Ref;
    WKPageConfigurationSetWebsiteDataStore(Ref, Ref);
    WKPageConfigurationSetContext(Ref, Ref);
    WKPageConfigurationSetPreferences(Ref, Ref);
    WKPageSetPreferences(Ref, Ref);
    WKPageConfigurationSetUserContentController(Ref, Ref);
    WKPageConfigurationSetURLSchemeHandler(Ref, Ref, extern "C" fn(Ref, Ref, Ref, Ref, Info), Info);
    WKPageConfigurationSetCORSDisablingPatterns(Ref, Ref);
    WKPageConfigurationSetOverrideContentSecurityPolicy(Ref, Ref);
    WKURLSchemeTaskFinish(Ref, c_int, Ref, Ref, *const u8, usize);
    WKURLSchemeTaskFail(Ref);
    WKUserContentControllerCreate() -> Ref;
    WKUserContentControllerAddUserScript(Ref, Ref);
    WKUserContentControllerRemoveUserScript(Ref, Ref);
    WKUserContentControllerAddStyleSheet(Ref, Ref);
    WKUserContentControllerRemoveStyleSheet(Ref, Ref);
    WKPageSetUseDarkAppearance(Ref, bool);
    WKUserContentControllerAddUserContentFilter(Ref, Ref);
    WKUserContentControllerRemoveAllUserContentFilters(Ref);
    WKUserContentExtensionStoreCreate(Ref) -> Ref;
    WKUserContentExtensionStoreCompile(Ref, Ref, Ref, *const c_void, extern "C" fn(Ref, u32, *const c_void));
    WKUserContentExtensionStoreLookup(Ref, Ref, *const c_void, extern "C" fn(Ref, u32, *const c_void));
    WKUserScriptCreateWithSource(Ref, c_int, bool) -> Ref;
    WKUserScriptCreateWithSourceInWorld(Ref, c_int, bool, Ref) -> Ref;
    WKUserScriptCreateForPages(Ref, c_int, bool, Ref, Ref, Ref) -> Ref;
    WKUserStyleSheetCreateForPages(Ref, bool, bool, Ref, Ref, Ref) -> Ref;
    WKUserContentControllerAddScriptMessageHandler(Ref, Ref, extern "C" fn(Ref, Ref, Info), Info);
    WKUserContentControllerAddScriptMessageHandlerInWorld(Ref, Ref, Ref, extern "C" fn(Ref, Ref, Info), Info);
    WKUserContentControllerRemoveScriptMessageHandlerInWorld(Ref, Ref, Ref);
    WKPageCallAsyncJavaScriptInWorld(Ref, Ref, Ref, Ref, *mut c_void, extern "C" fn(Ref, Ref, *mut c_void));
    WKPageCallAsyncJavaScriptWithoutUserGesture(Ref, Ref, Ref, Ref, *mut c_void, extern "C" fn(Ref, Ref, *mut c_void));
    WKPageEvaluateJavaScriptInWorld(Ref, Ref, Ref, *mut c_void, extern "C" fn(Ref, Ref, *mut c_void));
    WKPageCallAsyncJavaScript(Ref, Ref, Ref, Ref, *mut c_void, extern "C" fn(Ref, Ref, *mut c_void));
    WKOpenPanelResultListenerChooseFiles(Ref, Ref, Ref);
    WKPageTakeSnapshot(Ref, *mut c_void, extern "C" fn(*const u8, u32, u32, u32, *mut c_void));
    WKPageGetContentsAsMHTMLData(Ref, *mut c_void, extern "C" fn(Ref, Ref, *mut c_void));
    WKScriptMessageGetBody(Ref) -> Ref;
    WKScriptMessageGetFrameInfo(Ref) -> Ref;
    WKFrameInfoGetPage(Ref) -> Ref;
    WKFrameInfoCopySecurityOrigin(Ref) -> Ref;
    WKGetTypeID(Ref) -> u32;
    WKStringGetTypeID() -> u32;
    WKBooleanGetTypeID() -> u32;
    WKBooleanGetValue(Ref) -> bool;
    WKDoubleGetTypeID() -> u32;
    WKDoubleGetValue(Ref) -> f64;
    WKArrayGetTypeID() -> u32;
    WKArrayGetSize(Ref) -> usize;
    WKArrayGetItemAtIndex(Ref, usize) -> Ref;
    WKMutableArrayCreate() -> Ref;
    WKArrayAppendItem(Ref, Ref);
    WKDictionaryGetTypeID() -> u32;
    WKDictionaryCopyKeys(Ref) -> Ref;
    WKDictionaryGetItemForKey(Ref, Ref) -> Ref;
    WKMutableDictionaryCreate() -> Ref;
    WKDictionarySetItem(Ref, Ref, Ref) -> bool;
    WKViewCreate(RECT, Ref, HWND) -> Ref;
    WKViewGetWindow(Ref) -> HWND;
    WKViewGetPage(Ref) -> Ref;
    WKViewSetIsInWindow(Ref, bool);
    WKViewSetParentWindow(Ref, HWND);
    WKViewSetDragCallback(Ref, extern "C" fn(Ref, bool, *const c_void), *const c_void);
    WKPageSetPageNavigationClient(Ref, *const NavigationClient);
    WKPageSetPageUIClient(Ref, *const UiClient);
    WKPageSetPageStateClient(Ref, *const StateClient);
    WKPageSetFullScreenClientForTesting(Ref, *const FullScreenClient);
    WKCompletionListenerComplete(Ref, Ref);
    WKPageRequestExitFullScreen(Ref);
    WKPageSetCustomUserAgent(Ref, Ref);
    WKPageSetCustomBackingScaleFactor(Ref, f64);
    WKPageForceRepaint(Ref, *const c_void, extern "C" fn(Ref, *const c_void));
    WKPageLoadURL(Ref, Ref);
    WKPageLoadHTMLString(Ref, Ref, Ref);
    WKPageLoadURLRequest(Ref, Ref);
    WKPageObserveResourceLoads(Ref, Option<extern "C" fn(*const extension::RawLoad, Info)>, Info);
    WKPageSetPageContextMenuClient(Ref, *const extension::ContextMenuClient);
    WKContextMenuItemCreateAsAction(u32, Ref, bool) -> Ref;
    WKContextMenuItemCreateAsCheckableAction(u32, Ref, bool, bool) -> Ref;
    WKContextMenuItemCreateAsSubmenu(Ref, bool, Ref) -> Ref;
    WKContextMenuItemSeparatorItem() -> Ref;
    WKContextMenuItemGetTag(Ref) -> u32;
    WKContextMenuItemGetEnabled(Ref) -> bool;
    WKContextMenuItemGetType(Ref) -> u32;
    WKHitTestResultCopyAbsoluteLinkURL(Ref) -> Ref;
    WKHitTestResultCopyAbsoluteImageURL(Ref) -> Ref;
    WKHitTestResultCopyAbsoluteMediaURL(Ref) -> Ref;
    WKHitTestResultIsContentEditable(Ref) -> bool;
    WKHitTestResultCopyLinkLabel(Ref) -> Ref;
    WKHitTestResultCopyLinkTitle(Ref) -> Ref;
    WKPageExecuteCommand(Ref, Ref);
    WKPageSetPageFindClient(Ref, *const FindClient);
    WKPageRunBeforeUnloadConfirmPanelResultListenerCall(Ref, bool);
    WKNavigationActionGetNavigationType(Ref) -> u32;
    WKNavigationActionGetMouseButton(Ref) -> i32;
    WKNavigationActionGetModifiers(Ref) -> u32;
    WKPreferencesSetBoolValueForKeyForTesting(Ref, bool, Ref);
    WKCredentialCreate(Ref, Ref, u32) -> Ref;
    WKAuthenticationChallengeGetPreviousFailureCount(Ref) -> c_int;
    WKAuthenticationDecisionListenerUseCredential(Ref, Ref);
    WKProtectionSpaceCopyRealm(Ref) -> Ref;
    WKProtectionSpaceGetPort(Ref) -> c_int;
    WKProtectionSpaceGetIsProxy(Ref) -> bool;
    WKProtectionSpaceGetReceivesCredentialSecurely(Ref) -> bool;
    WKOpenPanelParametersGetAllowsMultipleFiles(Ref) -> bool;
    WKOpenPanelParametersGetAllowsDirectories(Ref) -> bool;
    WKOpenPanelParametersCopyAcceptedMIMETypes(Ref) -> Ref;
    WKOpenPanelParametersCopyAcceptedFileExtensions(Ref) -> Ref;
    WKOpenPanelResultListenerCancel(Ref);
    WKViewSetPickerCallback(Ref, extern "C" fn(Ref, Ref, *const c_void), *const c_void);
    WKViewAnswerPicker(Ref, Ref);
    WKPageStopLoading(Ref);
    WKPageTerminate(Ref);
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
    WKPageIsPlayingAudio(Ref) -> bool;
    WKPageGetMediaState(Ref) -> u32;
    WKPageSetMuted(Ref, u32);
    WKPageCopySessionState(Ref, *const c_void, *const c_void) -> Ref;
    WKPageRestoreFromSessionState(Ref, Ref);
    WKPageGetMainFrame(Ref) -> Ref;
    WKPageComputePagesForPrinting(Ref, Ref, PrintInfo, extern "C" fn(*const Rect, u32, f64, Ref, *mut c_void), *mut c_void);
    WKPageDrawPrintedPage(Ref, Ref, PrintInfo, u32, u32, u32, extern "C" fn(*const u8, u32, *mut c_void), *mut c_void);
    WKPageEndPrinting(Ref);
    WKPageGetInspector(Ref) -> Ref;
    WKInspectorShow(Ref);
    WKInspectorIsVisible(Ref) -> bool;
    WKInspectorClose(Ref);
    WKNavigationResponseCanShowMIMEType(Ref) -> bool;
    WKNavigationActionShouldPerformDownload(Ref) -> bool;
    WKNavigationActionCopyRequest(Ref) -> Ref;
    WKNavigationActionCopyTargetFrameInfo(Ref) -> Ref;
    WKNavigationActionHasUnconsumedUserGesture(Ref) -> bool;
    WKNavigationActionIsRedirect(Ref) -> bool;
    WKURLRequestCreateWithWKURL(Ref) -> Ref;
    WKURLRequestCopyURL(Ref) -> Ref;
    WKURLRequestCopyHTTPMethod(Ref) -> Ref;
    WKURLRequestCopyHTTPHeaderField(Ref, Ref) -> Ref;
    WKURLRequestCopySettingHTTPHeaderField(Ref, Ref, Ref) -> Ref;
    WKWebsitePoliciesCreate() -> Ref;
    WKWebsitePoliciesSetAutoplayPolicy(Ref, u32);
    WKWebsitePoliciesSetContentBlockersEnabled(Ref, bool);
    WKNavigationResponseCopyResponse(Ref) -> Ref;
    WKURLResponseCopyURL(Ref) -> Ref;
    WKURLResponseIsAttachment(Ref) -> bool;
    WKURLResponseGetExpectedContentLength(Ref) -> c_longlong;
    WKNavigationResponseCopyFrameInfo(Ref) -> Ref;
    WKFrameInfoGetIsMainFrame(Ref) -> bool;
    WKFramePolicyListenerUse(Ref);
    WKFramePolicyListenerIgnore(Ref);
    WKFramePolicyListenerUseWithPolicies(Ref, Ref);
    WKFramePolicyListenerDownload(Ref);
    WKDownloadSetClient(Ref, *const DownloadClient);
    WKDownloadCopyRequest(Ref) -> Ref;
    WKDownloadCancel(Ref, *const c_void, extern "C" fn(Ref, *const c_void));
    WKAuthenticationChallengeGetDecisionListener(Ref) -> Ref;
    WKAuthenticationChallengeGetProtectionSpace(Ref) -> Ref;
    WKProtectionSpaceGetAuthenticationScheme(Ref) -> u32;
    WKProtectionSpaceCopyHost(Ref) -> Ref;
    WKProtectionSpaceCopyCertificateChain(Ref) -> Ref;
    WKProtectionSpaceGetCertificateVerificationError(Ref) -> c_int;
    WKDataGetBytes(Ref) -> *const u8;
    WKDataGetSize(Ref) -> usize;
    WKAuthenticationDecisionListenerCancel(Ref);
    WKSecurityOriginCopyToString(Ref) -> Ref;
    WKPageRunJavaScriptAlertResultListenerCall(Ref);
    WKPageRunJavaScriptConfirmResultListenerCall(Ref, bool);
    WKPageRunJavaScriptPromptResultListenerCall(Ref, Ref);
    WKContextGetGeolocationManager(Ref) -> Ref;
    WKGeolocationManagerSetProvider(Ref, *const c_void);
    WKGeolocationManagerProviderDidChangePosition(Ref, Ref);
    WKGeolocationManagerProviderDidFailToDeterminePosition(Ref);
    WKGeolocationPositionCreate_b(f64, f64, f64, f64, bool, f64, bool, f64, bool, f64, bool, f64) -> Ref;
    WKGeolocationPermissionRequestAllow(Ref);
    WKGeolocationPermissionRequestDeny(Ref);
    WKContextGetNotificationManager(Ref) -> Ref;
    WKNotificationManagerGetSharedServiceWorkerNotificationManager() -> Ref;
    WKNotificationManagerSetProvider(Ref, *const c_void);
    WKNotificationManagerProviderDidShowNotification(Ref, u64);
    WKNotificationManagerProviderDidClickNotification(Ref, u64);
    WKNotificationManagerProviderDidCloseNotifications(Ref, Ref);
    WKNotificationGetID(Ref) -> u64;
    WKNotificationGetSecurityOrigin(Ref) -> Ref;
    WKNotificationCopyTitle(Ref) -> Ref;
    WKNotificationCopyBody(Ref) -> Ref;
    WKNotificationCopyTag(Ref) -> Ref;
    WKNotificationPermissionRequestAllow(Ref);
    WKNotificationPermissionRequestDeny(Ref);
    WKUInt64Create(u64) -> Ref;
    WKUInt64GetValue(Ref) -> u64;
    WKUserMediaPermissionRequestAllow(Ref, Ref, Ref);
    WKUserMediaPermissionRequestDeny(Ref, u32);
    WKUserMediaPermissionRequestRequiresCameraCapture(Ref) -> bool;
    WKUserMediaPermissionRequestRequiresMicrophoneCapture(Ref) -> bool;
    WKUserMediaPermissionRequestRequiresDisplayCapture(Ref) -> bool;
    WKUserMediaPermissionRequestAudioDeviceUIDs(Ref) -> Ref;
    WKUserMediaPermissionRequestVideoDeviceUIDs(Ref) -> Ref;
    WKPageRequestStorageAccessConfirmResultListenerCall(Ref, bool);
    WKQueryPermissionResultCallbackCompleteWithPrompt(Ref);
    WKPageTryClose(Ref) -> bool;
}

static API: OnceLock<Api> = OnceLock::new();

/// What only a newer build of WebKit has. The browser starts without any of it.
struct Newer {
    /// `WKWebsiteDataStoreAcceptCertificateForHost`, of our patch `0045`.
    accept_certificate: Option<unsafe extern "C" fn(Ref, Ref, *const u8, usize)>,
    /// `WKPageStopMediaCapture`, of our patch `0060`.
    stop_capture: Option<unsafe extern "C" fn(Ref)>,
    /// `WKPageDrawPrintedPagesToPDF`, of our patch `0067`.
    draw_pdf: Option<DrawPdf>,
}

/// Page, frame, the part of a sheet that is printed on, the margins around it from the top clockwise, the
/// ranges of pages and how many there are, and who gets the file.
type DrawPdf = unsafe extern "C" fn(Ref, Ref, PrintInfo, f32, f32, f32, f32, *const u32, usize, extern "C" fn(*const u8, usize, *mut c_void), *mut c_void);

static NEWER: OnceLock<Newer> = OnceLock::new();

fn newer() -> &'static Newer {
    NEWER.get().expect("WebKit is loaded first")
}

/// Loads WebKit from its own folder, where its other libraries and page processes are too.
pub fn load(folder: &Path) -> Result<(), String> {
    let dll = folder.join("WebKit2.dll");
    // SAFETY: the folder is the one installed with this program.
    let library = unsafe { Library::load_with_flags(&dll, LOAD_WITH_ALTERED_SEARCH_PATH) }
        .map_err(|why| format!("{} could not be loaded: {why}", dll.display()))?;
    // SAFETY: the signatures in `api!` are those of this build's headers.
    let api = unsafe { Api::find(&library) }?;
    // SAFETY: the signature is that of `WKExtensionSupport.h`, where the function is there at all.
    let accept_certificate = unsafe { library.get(b"WKWebsiteDataStoreAcceptCertificateForHost\0") }.ok().map(|found| *found);
    // SAFETY: likewise, and `WKPagePrivate.h`.
    let stop_capture = unsafe { library.get(b"WKPageStopMediaCapture\0") }.ok().map(|found| *found);
    // SAFETY: the same.
    let draw_pdf = unsafe { library.get(b"WKPageDrawPrintedPagesToPDF\0") }.ok().map(|found| *found);
    let _ = NEWER.set(Newer { accept_certificate, stop_capture, draw_pdf });
    std::mem::forget(library); // WebKit's threads cannot be stopped, so it is never unloaded.
    API.set(api).map_err(|_| String::from("WebKit is already loaded"))?;
    // Without it pages are shown all the same, as they were before there was one.
    if let Err(why) = shut_in(folder) {
        eprintln!("Pages run without a sandbox. {why}");
    }
    Ok(())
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

// The path is for the example, which takes this file from here.
#[path = "webkit/extension.rs"]
pub mod extension;
#[path = "webkit/plain.rs"]
pub mod plain;
#[path = "webkit/sandbox.rs"]
mod sandbox;
#[path = "webkit/agent.rs"]
mod agent;
#[path = "webkit/certificates.rs"]
mod certificates;
#[path = "webkit/containers.rs"]
mod containers;
#[path = "webkit/asks.rs"]
pub mod asks;

/// Has pages run in a container. What they load is WebKit, and GStreamer with its plugins.
fn shut_in(folder: &Path) -> Result<(), String> {
    let plugins = std::env::var_os("GST_PLUGIN_SYSTEM_PATH_1_0").map(PathBuf::from);
    let around = plugins.as_deref().and_then(|plugins| plugins.ancestors().nth(2));
    let container = sandbox::prepare(&around.into_iter().chain([folder]).collect::<Vec<_>>())?;
    if !wk!(WKPageSandboxSetAppContainer(string(&container.id).0)) {
        return Err(format!("WebKit does not know {}", container.id));
    }
    // SAFETY: Windows keeps the environment behind a lock of its own.
    unsafe { std::env::set_var("GST_REGISTRY_1_0", container.folder.join("gstreamer-plugins.bin")) };
    Ok(())
}

/// A reference this program has to give back.
struct Owned(Ref);

impl Owned {
    /// One more to something that is only lent.
    fn also(lent: Ref) -> Self {
        Self(wk!(WKRetain(lent)))
    }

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
    did_commit: extern "C" fn(Ref, Ref, Ref, Info),
    did_finish: extern "C" fn(Ref, Ref, Ref, Info),
    did_fail: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    did_fail_in_subframe: Unused,
    did_finish_document: Unused,
    did_same_document: extern "C" fn(Ref, Ref, u32, Ref, Info),
    rendering_progress: Unused,
    can_authenticate: Unused,
    did_receive_challenge: extern "C" fn(Ref, Ref, Info),
    did_crash: extern "C" fn(Ref, Info),
    copy_crypto_key: Unused,
    gestures: [Unused; 4],
    did_terminate: extern "C" fn(Ref, u32, Info),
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
    did_not_handle_wheel: extern "C" fn(Ref, *const MSG, Info),
    v0_after_wheel: [Unused; 8],
    window_frame: extern "C" fn(Ref, Info) -> Rect,
    v0_after_frame: [Unused; 5],
    choose_files: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    asks_location: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    v0_after_location: [Unused; 4],
    print_frame: extern "C" fn(Ref, Ref, Info),
    v0_after_print: [Unused; 3],
    v1_before_over: [Unused; 2],
    mouse_over: extern "C" fn(Ref, Ref, u32, Ref, Info),
    asks_notifications: extern "C" fn(Ref, Ref, Ref, Info),
    v1_after_notifications: [Unused; 8],
    playing_audio_changed: extern "C" fn(Ref, Info),
    asks_capture: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Info),
    v5_after_capture: [Unused; 5],
    create_new_page: extern "C" fn(Ref, Ref, Ref, Ref, Info) -> Ref,
    run_alert: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Info),
    run_confirm: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Info),
    run_prompt: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Ref, Info),
    v6_after_prompt: Unused,
    before_unload: extern "C" fn(Ref, Ref, Ref, Ref, Info),
    v7_to_v11: [Unused; 7],
    asks_cookies: extern "C" fn(Ref, Ref, Ref, Ref, Ref, Info),
    v13_to_v17: [Unused; 4],
    asks_state: extern "C" fn(Ref, Ref, Ref),
}

/// `WKPageFindClientV0`.
#[repr(C)]
struct FindClient {
    version: c_int,
    info: Info,
    found: extern "C" fn(Ref, Ref, u32, Info),
    not_found: extern "C" fn(Ref, Ref, Info),
    counted: extern "C" fn(Ref, Ref, u32, Info),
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
    did_receive_challenge: extern "C" fn(Ref, Ref, Info),
    decide_destination: extern "C" fn(Ref, Ref, Ref, Info) -> Ref,
    did_write: extern "C" fn(Ref, c_longlong, c_longlong, c_longlong, Info),
    did_finish: extern "C" fn(Ref, Info),
    did_fail: extern "C" fn(Ref, Ref, Ref, Info),
}

/// `WKRect`: left, top, width and height.
#[repr(C)]
struct Rect([f64; 4]);

/// The part of a sheet of paper that is printed on, in points.
#[repr(C)]
#[derive(Clone, Copy)]
struct PrintInfo {
    scale: f32,
    width: f32,
    height: f32,
}

impl PrintInfo {
    fn of((width, height): (f64, f64)) -> Self {
        Self { scale: 1.0, width: width as f32, height: height as f32 }
    }
}

/// Named "for testing" in WebKit, but the only way to hear of full screen. On Windows it takes our
/// own build, with `0005-full-screen-on-windows.patch`: any other answers every page with no.
#[repr(C)]
struct FullScreenClient {
    version: c_int,
    info: Info,
    will_enter: extern "C" fn(Ref, Ref, Info),
    began_enter: extern "C" fn(Ref, Rect, Rect, Info),
    exit: extern "C" fn(Ref, Info),
    began_exit: Unused,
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
    /// The title, address, progress, sound, or what Back and Forward can do has changed.
    fn changed(&self);
    fn started(&self);
    /// The answer for the page at this address is there, and nothing of it is shown yet. Not for pages that come
    /// whole from the tab's history.
    fn answered(&self, _uri: &str) {}
    /// A page has begun to arrive and takes the place of the one before.
    fn arrived(&self);
    /// The page is there with all it asked for.
    fn finished(&self) {}
    /// It went to another address without loading.
    fn moved(&self) {}
    /// The connection broke after the page had begun to arrive. What came stays on screen.
    fn broke_off(&self) {}
    /// The page at the address did not load.
    fn failed(&self, uri: &str, code: i32, why: &str);
    /// A site showed a certificate that was not accepted. What was asked of it fails after this.
    fn unverified(&self, _found: Unverified) {}
    /// Whether the page, or a frame of it, may go to an address, which may also turn out a download.
    fn may_go(&self, _to: &Going) -> bool {
        true
    }
    /// What the page asks for, while `View::observe` has it told.
    fn loads(&self, _load: extension::Load) {}
    /// The menu that is opened on the page, from the one WebKit made. `None` leaves it as it is.
    fn menu(&self, _hit: &extension::Hit, _webkit: &[extension::Entry]) -> Option<Vec<extension::Line>> {
        None
    }
    /// One of those was chosen, by its number.
    fn menu_chosen(&self, _number: usize) {}
    /// Whether the menu that is about to open on the page is to be ended as it begins.
    fn turns_down_menu(&self, _hit: &extension::Hit) -> bool {
        false
    }
    fn crashed(&self);
    /// Its process was ended by the browser itself, as the task manager does.
    fn ended(&self) {
        self.crashed();
    }
    /// The mouse is over a link now, or no longer over one.
    fn over_link(&self, _link: Option<&str>) {}
    /// Two fingers moved sideways on a touchpad: back, or forward.
    fn swiped(&self, _forward: bool) {}
    /// So many times is the text in the page that `View::find` looks for.
    fn found(&self, _count: u32) {}
    /// The page would lose something that was typed. `answer` says whether it is left all the same.
    fn may_leave(&self, answer: Box<dyn FnOnce(bool)>) {
        answer(true);
    }
    /// A site, or a proxy, wants a name and a password. Without an answer it gets none.
    fn sign_in(&self, _to: SignIn) {}
    /// The page wants something that the user has to allow.
    fn asks(&self, _asked: asks::Asked) {}
    /// A field for files was clicked.
    fn choose_files(&self, _wanted: FilesWanted, answer: Box<dyn FnOnce(Vec<PathBuf>)>) {
        answer(vec![]);
    }
    /// What a field is filled in with is to be shown, or no longer. `View::answer_picker` answers.
    fn picker(&self, _request: &str) {}
    /// The page wants a window of its own: build it with `View::for_page`.
    fn new_page(&self, configuration: Ref, opening: &Opening) -> Option<Rc<View>>;
    fn close(&self);
    /// Our own script says something, in a page of `origin`. No script of the page can.
    fn message(&self, _origin: &str, _text: &str) {}
    /// The watch for cookie pop-ups has seen one. The answer says what to do about it.
    fn cookie_popup(&self, _message: &str) -> Option<String> {
        None
    }
    /// What holds for the page at this address.
    fn rules(&self, _uri: &str) -> SiteRules {
        SiteRules { autoplay: Autoplay::BlockAudio, blocks_ads: true }
    }
    /// The page wants this frame of it printed.
    fn print(&self, _frame: Frame) {}
    /// Whether whatever is loaded here is to become a file, not a page.
    fn gets_files(&self) -> bool {
        false
    }
    /// A download that began here ended before there was a file.
    fn not_gotten(&self, _why: &str) {}
    /// A key press neither the page nor WebKit used.
    fn key(&self, message: &MSG);
    /// `answer` has to be called in the end; `None` stands for Cancel.
    fn ask(&self, site: &str, question: Question, answer: Answer);
    /// The size of the browser's window, in the page's pixels.
    fn window_size(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
    /// The page wants to fill the screen, and goes on once `ready` is called, which has to be.
    fn enter_full_screen(&self, ready: Box<dyn FnOnce()>);
    /// It no longer does. This can come more than once, and for a page that never did.
    fn left_full_screen(&self);
    /// A download starts, of `size` bytes or, if that is not above 0, of nobody knows how many: where
    /// its file goes, and who hears of it from then on.
    fn download(&self, from: &str, suggested: &str, size: i64, cancel: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)>;
}

/// By their names in `UnifiedWebPreferences.yaml`: what WebKitGTK has on there and the Windows port off.
/// Left out are those that need code which is built for neither, or for Linux alone, as scrolling on a thread of its
/// own does. Whole folders for a site (`0064`) and canvases in workers (`0065`) are on in WebKit itself.
const ON: [&str; 28] = [
    "EventHandlerDrivenSmoothKeyboardScrollingEnabled", // Space and the arrow keys glide, as the wheel does.
    "TabsToLinks",                                      // The Tab key goes to links too.
    "ShouldPrintBackgrounds",
    "ShouldRespectImageOrientation", // Or photographs taken with a telephone lie on their side.
    "OverscrollBehaviorEnabled",
    "HiddenPageDOMTimerThrottlingEnabled",
    "HiddenPageCSSAnimationSuspensionEnabled",
    "InputTypeDateEnabled",
    "InputTypeDateTimeLocalEnabled",
    "InputTypeTimeEnabled",
    "InputTypeMonthEnabled",
    "InputTypeWeekEnabled",
    "DateTimeInputsEditableComponentsEnabled",
    "InputTypeColorEnabled",
    "DataListElementEnabled",
    "FileSystemEnabled",
    "FileSystemWritableStreamEnabled",
    "AccessHandleEnabled",
    "StorageAPIEnabled",
    "StorageAPIEstimateEnabled",
    "NavigationAPIEnabled",
    "NavigationAPIPrecommitHandlerEnabled",
    "AsyncClipboardRichContentEnabled",
    "CanvasColorSpaceEnabled",
    "CoreMathMLEnabled",
    "CSSFontVariantEmojiEnabled",
    "CSSTextTransformMathAutoEnabled",
    "MediaDevicesEnabled", // Cameras and microphones, if this WebKit was built with them.
];

/// The same the other way round. The screen is captured through a service of Linux desktops: here a page
/// would ask the user for it and then get nothing.
const OFF: [&str; 2] = ["ScreenCaptureEnabled", CALLS];

/// WebRTC, which only the pages get that may make calls: see calls.rs.
const CALLS: &str = "PeerConnectionEnabled";

/// An address a page is about to go to.
pub struct Going<'a> {
    pub uri: &'a str,
    /// The page itself goes there, not a frame in it.
    pub whole_page: bool,
    /// The server sent the page there.
    pub redirect: bool,
    /// The user clicked or pressed something for it.
    pub clicked: bool,
    /// It is a link that was clicked, with a button of the mouse and with keys held.
    pub click: Option<Click>,
    request: Ref,
}

/// Where a link opens, by how it was clicked. As everywhere: the middle button or Ctrl for a tab behind
/// this one, with Shift to go there, and Shift alone for a window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Click {
    Here,
    Behind,
    InFront,
    Window,
}

impl Click {
    fn of(button: i32, held: u32) -> Self {
        const MIDDLE: i32 = 1; // kWKEventMouseButtonMiddleButton
        const SHIFT: u32 = 1 << 0; // kWKEventModifiersShiftKey, -ControlKey
        const CONTROL: u32 = 1 << 1;
        match (button == MIDDLE || held & CONTROL != 0, held & SHIFT != 0) {
            (true, true) => Self::InFront,
            (true, false) => Self::Behind,
            (false, true) => Self::Window,
            (false, false) => Self::Here,
        }
    }
}

/// A name and a password that a site wants. Dropped without an answer, the site gets none, and shows
/// what it has for that.
pub struct SignIn {
    pub host: String,
    pub port: i32,
    /// What the site calls the part that is locked.
    pub realm: String,
    /// It is not the site that asks but the way to it.
    pub proxy: bool,
    /// Nobody on the way can read them.
    pub secure: bool,
    /// How many were wrong before.
    pub failures: i32,
    listener: Option<Owned>,
}

impl SignIn {
    pub fn answer(mut self, user: &str, password: &str) {
        const FOR_SESSION: u32 = 1; // kWKCredentialPersistenceForSession
        let credential = Owned(wk!(WKCredentialCreate(string(user).0, string(password).0, FOR_SESSION)));
        if let Some(listener) = self.listener.take() {
            wk!(WKAuthenticationDecisionListenerUseCredential(listener.0, credential.0));
        }
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            wk!(WKAuthenticationDecisionListenerUseCredential(listener.0, null()));
        }
    }
}

/// What a page takes into a field for files.
pub struct FilesWanted {
    pub several: bool,
    /// Whole folders, with everything in them, and no single files.
    pub folders: bool,
    /// Such as "image/*" and "application/pdf".
    pub types: Vec<String>,
    /// Such as "docx", without a dot.
    pub extensions: Vec<String>,
}

impl Going<'_> {
    pub fn method(&self) -> String {
        text_of(Owned(wk!(WKURLRequestCopyHTTPMethod(self.request))).0)
    }

    /// A header of the request, if it has it.
    pub fn header(&self, name: &str) -> Option<String> {
        Some(text_of(Owned(wk!(WKURLRequestCopyHTTPHeaderField(self.request, string(name).0))).0)).filter(|value| !value.is_empty())
    }
}

pub struct SiteRules {
    /// Whether it may start video and sound by itself.
    pub autoplay: Autoplay,
    pub blocks_ads: bool,
}

/// What a download tells, also after its tab is closed.
pub trait Progress {
    /// So many bytes more.
    fn received(&self, more: i64);
    /// `why` it failed, if it did.
    fn ended(&self, why: Option<&str>);
}

/// The way to end a download early.
pub struct Cancel(Owned);

impl Cancel {
    pub fn now(&self) {
        extern "C" fn done(_: Ref, _: *const c_void) {}
        wk!(WKDownloadCancel(self.0.0, null(), done));
    }
}

/// While something of a page is dragged, Windows runs a message loop of its own, and GLib's stands still: the tabs
/// would neither move nor take what is dropped on them. A timer of Windows's keeps it going, as GTK has it while a
/// window is resized.
extern "C" fn dragged(_: Ref, begins: bool, _: *const c_void) {
    thread_local!(static TIMER: Cell<usize> = const { Cell::new(0) });
    // SAFETY: a timer of this thread without a window, stopped by the number it got.
    unsafe {
        KillTimer(std::ptr::null_mut(), TIMER.take());
        if begins {
            TIMER.set(SetTimer(std::ptr::null_mut(), 0, 10, Some(go_on)));
        }
    }
}

unsafe extern "system" fn go_on(_: HWND, _: u32, _: usize, _: u32) {
    let context = gtk::glib::MainContext::default();
    // The mouse and the keys are the drag's, and GLib would take what waits there.
    for _ in 0..20 {
        // SAFETY: only looks at what kinds of messages wait for this thread.
        if unsafe { GetQueueStatus(QS_INPUT) } >> 16 != 0 || !context.pending() {
            break;
        }
        context.iteration(false);
    }
}

thread_local! {
    // WebKit can call back after a tab is gone. It is given a number and not a pointer, so that
    // a late call finds nothing instead of freed memory.
    static TABS: RefCell<HashMap<usize, Rc<dyn Events>>> = RefCell::default();
    /// Which of them a page of WebKit's belongs to.
    static PAGES: RefCell<HashMap<Ref, usize>> = RefCell::default();
    static VIEWS: RefCell<HashMap<usize, Weak<View>>> = RefCell::default();
    static NEXT: Cell<usize> = const { Cell::new(1) };
    static DOWNLOADS: RefCell<HashMap<Ref, Rc<dyn Progress>>> = RefCell::default();
    /// The page and the link the mouse was over last.
    static OVER: RefCell<(usize, Option<String>)> = RefCell::default();
}

fn tab(info: Info) -> Option<Rc<dyn Events>> {
    TABS.with_borrow(|tabs| tabs.get(&info.addr()).cloned())
}

extern "C" fn changed(info: Info) {
    if let Some(tab) = tab(info) {
        tab.changed();
    }
}

extern "C" fn print_frame(_: Ref, frame: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.print(Frame(Owned(wk!(WKRetain(frame)))));
    }
}

/// How high each sheet is for a width of one.
type LaidOut = Box<dyn FnOnce(Vec<f64>)>;

extern "C" fn laid_out(sheets: *const Rect, count: u32, _: f64, _: Ref, done: *mut c_void) {
    // SAFETY: the pointer `View::lay_out` made, which WebKit hands back exactly once, and as many
    // rectangles as it says.
    let (done, sheets) = unsafe { (Box::from_raw(done.cast::<LaidOut>()), if sheets.is_null() { &[] } else { std::slice::from_raw_parts(sheets, count as usize) }) };
    done(sheets.iter().map(|Rect([_, _, width, height])| height / width.max(1.0)).collect());
}

/// Rows of four bytes for each pixel, blue first, and how long a row is.
type Image = Option<(Vec<u8>, u32)>;

extern "C" fn sheet_drawn(pixels: *const u8, stride: u32, done: *mut c_void) {
    // SAFETY: the pointer `View::draw_sheet` made, which WebKit hands back exactly once. The pixels
    // are as many rows as it asked for.
    let (rows, done) = *unsafe { Box::from_raw(done.cast::<(u32, Box<dyn FnOnce(Image)>)>()) };
    let image = (!pixels.is_null()).then(|| unsafe { std::slice::from_raw_parts(pixels, stride as usize * rows as usize) }.to_vec());
    done(image.map(|image| (image, stride)));
}

/// Holds on to a world for as long as this program runs. WebKit gives up one that nobody holds, and does so
/// right after a script has run there: what the script set a timer for then never comes.
fn keep_world(name: &str) {
    thread_local!(static KEPT: RefCell<HashSet<String>> = RefCell::default());
    if KEPT.with_borrow_mut(|kept| !kept.contains(name) && kept.insert(name.into())) {
        // A script holds its world. This one is never given to a page.
        std::mem::forget(Owned(wk!(WKUserScriptCreateWithSourceInWorld(string("").0, AT_DOCUMENT_START, true, string(name).0))));
    }
}

/// The bytes of a PDF, if it was made.
type Pdf = Box<dyn FnOnce(Option<Vec<u8>>)>;

extern "C" fn pdf_drawn(bytes: *const u8, length: usize, done: *mut c_void) {
    // SAFETY: the pointer `View::pdf` made, which WebKit hands back exactly once, and as many bytes as it says.
    let done = *unsafe { Box::from_raw(done.cast::<Pdf>()) };
    done((!bytes.is_null() && length > 0).then(|| unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec()));
}

/// Sound, or what the page uses of the camera and the like.
extern "C" fn playing_audio_changed(_: Ref, info: Info) {
    changed(info);
    asks::look_again(info);
}

/// Notes whether the page is loading, before anyone is told of it.
fn set_loading(info: Info, loading: bool) {
    if let Some(view) = View::by_id(info.addr()) {
        view.loading.set(loading);
    }
}

extern "C" fn did_start(_: Ref, _: Ref, _: Ref, info: Info) {
    set_loading(info, true);
    if let Some(tab) = tab(info) {
        tab.started();
    }
}

extern "C" fn did_commit(_: Ref, _: Ref, _: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.arrived();
    }
}

extern "C" fn did_finish(_: Ref, _: Ref, _: Ref, info: Info) {
    set_loading(info, false);
    if let Some(tab) = tab(info) {
        tab.finished();
    }
}

extern "C" fn did_same_document(_: Ref, _: Ref, _: u32, _: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.moved();
    }
}

extern "C" fn did_fail(_: Ref, _: Ref, error: Ref, _: Ref, info: Info) {
    set_loading(info, false);
    if let Some(tab) = tab(info) {
        let uri = url_text(Owned(wk!(WKErrorCopyFailingURL(error))).0);
        let why = text_of(Owned(wk!(WKErrorCopyLocalizedDescription(error))).0);
        tab.failed(&uri, wk!(WKErrorGetErrorCode(error)), &why);
    }
}

/// After the page has begun to arrive.
extern "C" fn did_break_off(_: Ref, _: Ref, _: Ref, _: Ref, info: Info) {
    set_loading(info, false);
    if let Some(tab) = tab(info) {
        tab.broke_off();
    }
}

extern "C" fn did_terminate(page: Ref, reason: u32, info: Info) {
    const BY_US: u32 = 2; // kWKProcessTerminationReasonRequestedByClient
    if reason != BY_US {
        return did_crash(page, info);
    }
    set_loading(info, false);
    if let Some(tab) = tab(info) {
        tab.ended();
    }
}

extern "C" fn mouse_over(_: Ref, hit: Ref, _: u32, _: Ref, info: Info) {
    let link = Some(url_text(Owned(wk!(WKHitTestResultCopyAbsoluteLinkURL(hit))).0)).filter(|link| !link.is_empty());
    let changed = OVER.with_borrow_mut(|over| {
        let changed = *over != (info.addr(), link.clone());
        *over = (info.addr(), link.clone());
        changed
    });
    if changed && let Some(tab) = tab(info) {
        tab.over_link(link.as_deref());
    }
}

extern "C" fn matches(_: Ref, _: Ref, count: u32, info: Info) {
    if let Some(tab) = tab(info) {
        tab.found(count);
    }
}

extern "C" fn no_match(_: Ref, _: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.found(0);
    }
}

extern "C" fn before_unload(_: Ref, _: Ref, _: Ref, listener: Ref, info: Info) {
    let listener = Owned::also(listener);
    let answer = Box::new(move |leave: bool| wk!(WKPageRunBeforeUnloadConfirmPanelResultListenerCall(listener.get(), leave)));
    match tab(info) {
        Some(tab) => tab.may_leave(answer),
        None => answer(true),
    }
}

#[cfg_attr(test, allow(dead_code))]
extern "C" fn choose_files(_: Ref, _: Ref, parameters: Ref, listener: Ref, info: Info) {
    let texts = |list: Ref| {
        let list = Owned(list);
        let count = if list.0.is_null() { 0 } else { wk!(WKArrayGetSize(list.0)) };
        (0..count).map(|at| text_of(wk!(WKArrayGetItemAtIndex(list.0, at)))).collect::<Vec<_>>()
    };
    let wanted = FilesWanted {
        several: wk!(WKOpenPanelParametersGetAllowsMultipleFiles(parameters)),
        folders: wk!(WKOpenPanelParametersGetAllowsDirectories(parameters)),
        types: texts(wk!(WKOpenPanelParametersCopyAcceptedMIMETypes(parameters))),
        extensions: texts(wk!(WKOpenPanelParametersCopyAcceptedFileExtensions(parameters))).into_iter().map(|end| end.trim_start_matches('.').to_string()).collect(),
    };
    let listener = Owned::also(listener);
    let answer = Box::new(move |paths: Vec<PathBuf>| {
        if paths.is_empty() {
            return wk!(WKOpenPanelResultListenerCancel(listener.get()));
        }
        let (files, types) = (Owned(wk!(WKMutableArrayCreate())), Owned(wk!(WKMutableArrayCreate())));
        for path in paths {
            let address = gtk::prelude::FileExt::uri(&gtk::gio::File::for_path(path));
            let file = Owned(wk!(WKURLCreateWithUTF8CString(c_text(&address).as_ptr())));
            wk!(WKArrayAppendItem(files.0, file.0));
        }
        wk!(WKOpenPanelResultListenerChooseFiles(listener.get(), files.0, types.0));
    });
    match tab(info) {
        Some(tab) => tab.choose_files(wanted, answer),
        None => answer(vec![]),
    }
}

extern "C" fn picker(_: Ref, request: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.picker(&text_of(request));
    }
}

extern "C" fn did_crash(_: Ref, info: Info) {
    set_loading(info, false);
    if let Some(tab) = tab(info) {
        tab.crashed();
    }
}

extern "C" fn decide_action(_: Ref, action: Ref, listener: Ref, _: Ref, info: Info) {
    let request = Owned(wk!(WKNavigationActionCopyRequest(action)));
    let uri = url_text(Owned(wk!(WKURLRequestCopyURL(request.0))).0);
    let frame = Owned(wk!(WKNavigationActionCopyTargetFrameInfo(action))); // None for a new window.
    let to = Going {
        uri: &uri,
        whole_page: !frame.0.is_null() && wk!(WKFrameInfoGetIsMainFrame(frame.0)),
        redirect: wk!(WKNavigationActionIsRedirect(action)),
        clicked: wk!(WKNavigationActionHasUnconsumedUserGesture(action)),
        // kWKFrameNavigationTypeLinkClicked
        click: (wk!(WKNavigationActionGetNavigationType(action)) == 0).then(|| Click::of(wk!(WKNavigationActionGetMouseButton(action)), wk!(WKNavigationActionGetModifiers(action)))),
        request: request.0,
    };
    if tab(info).is_some_and(|tab| !tab.may_go(&to)) {
        return wk!(WKFramePolicyListenerIgnore(listener));
    }
    if wk!(WKNavigationActionShouldPerformDownload(action)) || tab(info).is_some_and(|tab| tab.gets_files()) {
        return wk!(WKFramePolicyListenerDownload(listener)); // A link with "download".
    }
    let rules = tab(info).map(|tab| tab.rules(&uri)).unwrap_or(SiteRules { autoplay: Autoplay::BlockAudio, blocks_ads: true });
    // kWKWebsiteAutoplayPolicyAllow, -AllowWithoutSound and -Deny.
    let autoplay = match rules.autoplay {
        Autoplay::Allow => 1,
        Autoplay::BlockAudio => 2,
        Autoplay::BlockAll => 3,
    };
    let policies = Owned(wk!(WKWebsitePoliciesCreate()));
    wk!(WKWebsitePoliciesSetAutoplayPolicy(policies.0, autoplay));
    wk!(WKWebsitePoliciesSetContentBlockersEnabled(policies.0, rules.blocks_ads));
    wk!(WKFramePolicyListenerUseWithPolicies(listener, policies.0));
}

extern "C" fn decide_response(_: Ref, response: Ref, listener: Ref, _: Ref, info: Info) {
    let frame = Owned(wk!(WKNavigationResponseCopyFrameInfo(response)));
    let details = Owned(wk!(WKNavigationResponseCopyResponse(response)));
    let whole_page = wk!(WKFrameInfoGetIsMainFrame(frame.0));
    let unknown_type = whole_page && !wk!(WKNavigationResponseCanShowMIMEType(response));
    let download = unknown_type || wk!(WKURLResponseIsAttachment(details.0));
    if whole_page && !download && let Some(tab) = tab(info) {
        tab.answered(&url_text(Owned(wk!(WKURLResponseCopyURL(details.0))).0));
    }
    decide(listener, download);
}

fn decide(listener: Ref, download: bool) {
    if download { wk!(WKFramePolicyListenerDownload(listener)) } else { wk!(WKFramePolicyListenerUse(listener)) }
}

/// A certificate that was not accepted.
pub struct Unverified {
    /// The site that showed it.
    pub host: String,
    /// The certificate and those it came with, each as PEM.
    pub chain: Vec<String>,
    /// What OpenSSL found wrong with it: one of its `X509_V_ERR` numbers.
    pub fault: i32,
}

/// Sign-in prompts and untrusted certificates both arrive here. The tab is asked about the first. The
/// second are refused: WebKit would go on by trying again without looking at the certificate at all,
/// whoever shows which one then. The tab hears what was wrong, to say so.
extern "C" fn did_receive_challenge(_: Ref, challenge: Ref, info: Info) {
    const SERVER_TRUST: u32 = 8; // kWKProtectionSpaceAuthenticationSchemeServerTrustEvaluationRequested
    const WITH_PASSWORD: [u32; 5] = [1, 2, 3, 5, 6]; // -Default, -HTTPBasic, -HTTPDigest, -NTLM and -Negotiate.
    let space = wk!(WKAuthenticationChallengeGetProtectionSpace(challenge));
    if !space.is_null() && WITH_PASSWORD.contains(&wk!(WKProtectionSpaceGetAuthenticationScheme(space))) && let Some(tab) = tab(info) {
        return tab.sign_in(SignIn {
            host: text_of(Owned(wk!(WKProtectionSpaceCopyHost(space))).0),
            port: wk!(WKProtectionSpaceGetPort(space)),
            realm: text_of(Owned(wk!(WKProtectionSpaceCopyRealm(space))).0),
            proxy: wk!(WKProtectionSpaceGetIsProxy(space)),
            secure: wk!(WKProtectionSpaceGetReceivesCredentialSecurely(space)),
            failures: wk!(WKAuthenticationChallengeGetPreviousFailureCount(challenge)),
            listener: Some(Owned::also(wk!(WKAuthenticationChallengeGetDecisionListener(challenge)))),
        });
    }
    if !space.is_null() && wk!(WKProtectionSpaceGetAuthenticationScheme(space)) == SERVER_TRUST && let Some(tab) = tab(info) {
        let chain = Owned(wk!(WKProtectionSpaceCopyCertificateChain(space)));
        let pem = |at: usize| {
            let data = wk!(WKArrayGetItemAtIndex(chain.0, at));
            let (bytes, size) = (wk!(WKDataGetBytes(data)), wk!(WKDataGetSize(data)));
            // SAFETY: as many bytes as WebKit says, which the list keeps alive.
            if bytes.is_null() { String::new() } else { String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(bytes, size) }).into_owned() }
        };
        let chain = if chain.0.is_null() { vec![] } else { (0..wk!(WKArrayGetSize(chain.0))).map(pem).collect() };
        let host = text_of(Owned(wk!(WKProtectionSpaceCopyHost(space))).0);
        tab.unverified(Unverified { host, chain, fault: wk!(WKProtectionSpaceGetCertificateVerificationError(space)) });
    }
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
        did_receive_challenge,
        decide_destination,
        did_write,
        did_finish: download_finished,
        did_fail: download_failed,
    };
    wk!(WKDownloadSetClient(download, &client));
}

extern "C" fn decide_destination(download: Ref, response: Ref, suggested: Ref, info: Info) -> Ref {
    let request = Owned(wk!(WKDownloadCopyRequest(download)));
    let from = if request.0.is_null() { String::new() } else { url_text(Owned(wk!(WKURLRequestCopyURL(request.0))).0) };
    let size = if response.is_null() { 0 } else { wk!(WKURLResponseGetExpectedContentLength(response)) };
    let started = tab(info).and_then(|tab| tab.download(&from, &text_of(suggested), size, Cancel(Owned(wk!(WKRetain(download))))));
    let Some((path, progress)) = started else { return null() };
    let name = string(&path.to_string_lossy());
    DOWNLOADS.with_borrow_mut(|all| all.insert(download, progress));
    wk!(WKRetain(name.0)) // WebKit takes over this reference.
}

/// The sums that come after `more` are always 0 on Windows.
extern "C" fn did_write(download: Ref, more: c_longlong, _: c_longlong, _: c_longlong, _: Info) {
    if let Some(progress) = DOWNLOADS.with_borrow(|all| all.get(&download).cloned()) {
        progress.received(more);
    }
}

fn download_ended(download: Ref, why: Option<&str>) {
    let progress = DOWNLOADS.with_borrow_mut(|all| all.remove(&download));
    if let Some(progress) = progress {
        progress.ended(why);
    }
}

extern "C" fn download_finished(download: Ref, _: Info) {
    download_ended(download, None);
}

extern "C" fn download_failed(download: Ref, error: Ref, _: Ref, info: Info) {
    let why = text_of(Owned(wk!(WKErrorCopyLocalizedDescription(error))).0);
    if !DOWNLOADS.with_borrow(|all| all.contains_key(&download))
        && let Some(tab) = tab(info)
    {
        tab.not_gotten(&why);
    }
    download_ended(download, Some(&why));
}

extern "C" fn close(_: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.close();
    }
}

/// Two fingers that move sideways on a touchpad, as far as the page has no use for it.
struct Swipe {
    last: std::time::Instant,
    /// How far, in the units of a wheel. To the right is more than zero.
    way: i32,
    /// It has led somewhere already, and has to end before the next one.
    done: bool,
}

impl Swipe {
    /// One more part of it. Says where to go: forward with `true`, back with `false`.
    fn moves(&mut self, way: i32, now: std::time::Instant) -> Option<bool> {
        const FAR: i32 = 360;
        const PAUSE: std::time::Duration = std::time::Duration::from_millis(250);
        if now.duration_since(self.last) > PAUSE || (self.way != 0 && self.way.signum() != way.signum()) {
            (self.way, self.done) = (0, false);
        }
        self.last = now;
        self.way += way;
        if self.done || self.way.abs() < FAR {
            return None;
        }
        self.done = true;
        Some(self.way > 0)
    }
}

extern "C" fn did_not_handle_wheel(_: Ref, message: *const MSG, info: Info) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{WHEEL_DELTA, WM_MOUSEHWHEEL};
    thread_local!(static SWIPE: RefCell<Option<Swipe>> = const { RefCell::new(None) });
    // SAFETY: WebKit passes the message it was given, or nothing for what a script made up.
    let Some(message) = (unsafe { message.as_ref() }) else { return };
    let way = i32::from((message.wParam >> 16) as i16);
    if message.message != WM_MOUSEHWHEEL || way == 0 {
        return SWIPE.set(None); // Up or down: a page that is at its end.
    }
    // A wheel that can be tilted sends whole notches, and means to scroll.
    if way % WHEEL_DELTA as i32 == 0 {
        return;
    }
    let now = std::time::Instant::now();
    let goes = SWIPE.with_borrow_mut(|swipe| swipe.get_or_insert(Swipe { last: now, way: 0, done: false }).moves(way, now));
    if let (Some(forward), Some(tab)) = (goes, tab(info)) {
        tab.swiped(forward);
    }
}

extern "C" fn did_not_handle_key(_: Ref, message: *const MSG, info: Info) {
    // SAFETY: WebKit passes the message it was given, or nothing for keys a script made up.
    if let (Some(tab), Some(message)) = (tab(info), unsafe { message.as_ref() }) {
        tab.key(message);
    }
}

/// A window that a page wants opened.
pub struct Opening<'a> {
    /// What it is to show, as far as that is known.
    pub uri: &'a str,
    /// The user asked for it, with a click or a key. Without that the page opens it by itself.
    pub asked: bool,
}

extern "C" fn create_new_page(_: Ref, configuration: Ref, action: Ref, _: Ref, info: Info) -> Ref {
    let request = Owned(wk!(WKNavigationActionCopyRequest(action)));
    let uri = if request.0.is_null() { String::new() } else { url_text(Owned(wk!(WKURLRequestCopyURL(request.0))).0) };
    let opening = Opening { uri: &uri, asked: wk!(WKNavigationActionHasUnconsumedUserGesture(action)) };
    match tab(info).and_then(|tab| tab.new_page(configuration, &opening)) {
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

/// The browser's window as pages see it, in their pixels. Without an answer it has no size, which
/// sites take for a sign of a robot. Where it is on the screen is not for them.
extern "C" fn window_frame(_: Ref, info: Info) -> Rect {
    let (width, height) = tab(info).map(|tab| tab.window_size()).unwrap_or_default();
    Rect([0.0, 0.0, width, height])
}

extern "C" fn enter_full_screen(_: Ref, listener: Ref, info: Info) {
    let listener = Owned(wk!(WKRetain(listener)));
    let ready = Box::new(move || wk!(WKCompletionListenerComplete(listener.get(), null())));
    match tab(info) {
        Some(tab) => tab.enter_full_screen(ready),
        None => ready(),
    }
}

/// Only there because WebKit takes it back when nobody listens.
extern "C" fn began_enter_full_screen(_: Ref, _: Rect, _: Rect, _: Info) {}

extern "C" fn left_full_screen(_: Ref, info: Info) {
    if let Some(tab) = tab(info) {
        tab.left_full_screen();
    }
}

/// When a script of ours runs: before anything of the page does, or once all of it is there.
const AT_DOCUMENT_START: c_int = 0; // kWKInjectAtDocumentStart
const AT_DOCUMENT_END: c_int = 1;

/// The world our scripts for forms run in, and the name they reach the browser by there. A page
/// can neither see nor call what is in it. (0016-scripts-in-a-world-of-their-own.patch)
const WORLD: &str = "r3dbrowser";

extern "C" fn posted(message: Ref, reply: Ref, _: Info) {
    let (body, frame) = (wk!(WKScriptMessageGetBody(message)), wk!(WKScriptMessageGetFrameInfo(message)));
    if !body.is_null() && wk!(WKGetTypeID(body)) == wk!(WKStringGetTypeID()) && wk!(WKFrameInfoGetIsMainFrame(frame)) {
        let page = wk!(WKFrameInfoGetPage(frame));
        let id = PAGES.with_borrow(|pages| pages.get(&page).copied());
        let origin = Owned(wk!(WKFrameInfoCopySecurityOrigin(frame)));
        let origin = text_of(Owned(wk!(WKSecurityOriginCopyToString(origin.0))).0);
        if let Some(tab) = id.and_then(|id| TABS.with_borrow(|tabs| tabs.get(&id).cloned())) {
            tab.message(&origin, &text_of(body));
        }
    }
    wk!(WKCompletionListenerComplete(reply, null()));
}

/// The watch for cookie pop-ups asks, from any frame, what to do about the one it has seen.
extern "C" fn popup_seen(message: Ref, reply: Ref, _: Info) {
    let (body, frame) = (wk!(WKScriptMessageGetBody(message)), wk!(WKScriptMessageGetFrameInfo(message)));
    let mut answer = None;
    if !body.is_null() && wk!(WKGetTypeID(body)) == wk!(WKStringGetTypeID()) {
        let page = wk!(WKFrameInfoGetPage(frame));
        let id = PAGES.with_borrow(|pages| pages.get(&page).copied());
        let tab = id.and_then(|id| TABS.with_borrow(|tabs| tabs.get(&id).cloned()));
        answer = tab.and_then(|tab| tab.cookie_popup(&text_of(body)));
    }
    let answer = answer.map(|answer| string(&answer));
    wk!(WKCompletionListenerComplete(reply, answer.as_ref().map_or(null(), |answer| answer.0)));
}

type Called = Box<dyn FnOnce(Option<Value>)>;

extern "C" fn called(result: Ref, _: Ref, done: *mut c_void) {
    // SAFETY: the pointer `View::call` made, which WebKit hands back exactly once.
    let done = unsafe { Box::from_raw(done.cast::<Called>()) };
    done((!result.is_null()).then(|| value_of(result)));
}

type Ran = Box<dyn FnOnce(Result<Value, String>)>;

extern "C" fn ran(result: Ref, error: Ref, done: *mut c_void) {
    // SAFETY: the pointer `View::run_in` made, which WebKit hands back exactly once.
    let done = unsafe { Box::from_raw(done.cast::<Ran>()) };
    done(match (result.is_null(), error.is_null()) {
        (false, _) => Ok(value_of(result)),
        (true, false) => Err(text_of(error)),
        (true, true) => Ok(Value::Null),
    });
}

/// What can be seen of a page: rows from the top, four bytes for each pixel, blue first.
pub struct Picture {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub row: usize,
}

type Taken = Box<dyn FnOnce(Option<Picture>)>;

extern "C" fn taken(pixels: *const u8, width: u32, height: u32, row: u32, done: *mut c_void) {
    // SAFETY: the pointer `View::picture` made, handed back once, and as many rows as WebKit says,
    // which are there as long as this call.
    let (done, pixels) = unsafe {
        let pixels = (!pixels.is_null()).then(|| std::slice::from_raw_parts(pixels, row as usize * height as usize).to_vec());
        (Box::from_raw(done.cast::<Taken>()), pixels)
    };
    done(pixels.map(|pixels| Picture { pixels, width, height, row: row as usize }));
}

type Archived = Box<dyn FnOnce(Vec<u8>)>;

extern "C" fn archived(data: Ref, _: Ref, done: *mut c_void) {
    let (bytes, size) = if data.is_null() { (null(), 0) } else { (wk!(WKDataGetBytes(data)), wk!(WKDataGetSize(data))) };
    // SAFETY: the pointer `View::archive` made, handed back once, and as many bytes as WebKit says.
    let (done, bytes) = unsafe { (Box::from_raw(done.cast::<Archived>()), if bytes.is_null() { vec![] } else { std::slice::from_raw_parts(bytes, size).to_vec() }) };
    done(bytes);
}

/// What a script returned. WebKit leaves out what is null or undefined in a list or an object.
fn value_of(object: Ref) -> Value {
    let kind = wk!(WKGetTypeID(object));
    let items = |list: Ref| (0..wk!(WKArrayGetSize(list))).map(move |at| wk!(WKArrayGetItemAtIndex(list, at)));
    if kind == wk!(WKStringGetTypeID()) {
        json!(text_of(object))
    } else if kind == wk!(WKBooleanGetTypeID()) {
        json!(wk!(WKBooleanGetValue(object)))
    } else if kind == wk!(WKDoubleGetTypeID()) {
        // JSON tells whole numbers from others, and JavaScript does not.
        let number = wk!(WKDoubleGetValue(object));
        if number.fract() == 0.0 && number.abs() < 9e15 { json!(number as i64) } else { json!(number) }
    } else if kind == wk!(WKArrayGetTypeID()) {
        items(object).map(value_of).collect()
    } else if kind == wk!(WKDictionaryGetTypeID()) {
        let keys = Owned(wk!(WKDictionaryCopyKeys(object)));
        let entries = items(keys.0).map(|key| (text_of(key), value_of(wk!(WKDictionaryGetItemForKey(object, key)))));
        Value::Object(entries.collect())
    } else {
        Value::Null
    }
}

/// What our scripts are to do in every page.
pub struct Scripts<'a> {
    /// The script of fingerprint.rs, if sites are to be kept from recognising this computer.
    pub protection: Option<std::borrow::Cow<'a, str>>,
    /// The same with a key of its own, for private pages.
    pub private_protection: Option<std::borrow::Cow<'a, str>>,
    /// The same for the pages of a container, by its number: a site is not to tell that the person
    /// signed in there is the one of the other tabs.
    pub container_protection: Rc<dyn Fn(u32) -> Option<String>>,
    /// The same as `dark`, for private pages: what is remembered for sites does not hold there.
    pub private_dark: Option<String>,
    /// Take YouTube's ads out of what its player is given: they come from where its videos do.
    pub block_ads: bool,
    pub reject_cookies: bool,
    /// Darkens light pages, if any are to be.
    pub dark: Option<String>,
    /// Takes WebRTC away from pages that may not make calls, for ordinary pages and for private ones.
    pub calls: (Option<String>, Option<String>),
    /// Passkeys for pages: the script for the page's own world, and the one between it and the browser.
    pub passkeys: Option<(&'a str, &'a str)>,
}

/// What is added to every page: scripts, style sheets, and rules for what it may load. Ordinary
/// tabs have one of these, and private ones another that never has anything of an extension.
struct Contents {
    ordinary: Owned,
    private: RefCell<Option<Owned>>,
    /// The same for the tabs an agent drives, which also never have anything of an extension. See agent.rs.
    agent: RefCell<Option<Owned>>,
    /// The browser's own scripts and style sheets, for both.
    ours: RefCell<Vec<extension::Piece>>,
    /// What keeps sites from recognising this computer, and what darkens them: for ordinary pages,
    /// and for private ones, which are somebody else as far as a site can tell.
    seeds: RefCell<(Vec<extension::Piece>, Vec<extension::Piece>)>,
    /// What the pages of each container have that was used in this run, and the pieces of that kind
    /// among it. All else is as for ordinary pages.
    containers: RefCell<HashMap<u32, (Owned, Vec<extension::Piece>)>>,
    container_seeds: RefCell<Option<Rc<dyn Fn(u32) -> Vec<extension::Piece>>>>,
    /// What extensions gave to ordinary pages, and the names they listen for with the world of each:
    /// for a container that is used later.
    given: RefCell<Vec<extension::Piece>>,
    heard: RefCell<Vec<(usize, String)>>,
    /// What hides the ads that a site serves itself, by site: for those visited in this run.
    hiding: RefCell<HashMap<String, (String, extension::Piece)>>,
    /// What shows a button on the pages of the extension stores, for both.
    store_button: RefCell<Option<extension::Piece>>,
    /// The rule lists of the ad blocker, for both, and those of extensions.
    lists: RefCell<Vec<RuleList>>,
    extensions: RefCell<Vec<RuleList>>,
}

impl Contents {
    /// What a page is given at first: the ways its scripts of ours reach the browser.
    fn new_controller() -> Owned {
        let content = Owned(wk!(WKUserContentControllerCreate()));
        for (name, world, heard) in [(WORLD, WORLD, posted as extern "C" fn(Ref, Ref, Info)), (consent::HANDLER, consent::WORLD, popup_seen)] {
            wk!(WKUserContentControllerAddScriptMessageHandlerInWorld(content.0, string(name).0, string(world).0, heard, null()));
        }
        content
    }

    /// Calls `act` with what the ordinary pages have, and with what the private ones do, if there are any.
    fn each(&self, act: impl Fn(Ref, bool)) {
        act(self.ordinary.0, false);
        self.containers.borrow().values().for_each(|(content, _)| act(content.0, false));
        if let Some(private) = &*self.private.borrow() {
            act(private.0, true);
        }
        if let Some(agent) = &*self.agent.borrow() {
            act(agent.0, true);
        }
    }

    fn set_ours(&self, pieces: Vec<extension::Piece>) {
        let before = self.ours.replace(pieces);
        let now = self.ours.borrow();
        self.each(|content, _| {
            before.iter().for_each(|piece| piece.remove(content));
            now.iter().for_each(|piece| piece.add(content));
        });
    }

    /// Hides on a site what these rules name, or nothing any more. For the pages that are open too.
    fn hide_on(&self, host: &str, css: &str) {
        if self.hiding.borrow().get(host).map_or("", |hidden| hidden.0.as_str()) == css {
            return;
        }
        if let Some((_, piece)) = self.hiding.borrow_mut().remove(host) {
            self.each(|content, _| piece.remove(content));
        }
        if !css.is_empty() {
            let piece = extension::Piece::sheet_for(css, host);
            self.each(|content, _| piece.add(content));
            self.hiding.borrow_mut().insert(host.into(), (css.into(), piece));
        }
    }

    /// What a page of a new kind gets that all have.
    fn add_shared(&self, content: Ref) {
        self.ours.borrow().iter().for_each(|piece| piece.add(content));
        self.hiding.borrow().values().for_each(|(_, piece)| piece.add(content));
    }

    fn set_seeds(&self, ordinary: Vec<extension::Piece>, private: Vec<extension::Piece>) {
        let before = self.seeds.replace((ordinary, private));
        let now = self.seeds.borrow();
        let swap = |content: Ref, before: &[extension::Piece], now: &[extension::Piece]| {
            before.iter().for_each(|piece| piece.remove(content));
            now.iter().for_each(|piece| piece.add(content));
        };
        swap(self.ordinary.0, &before.0, &now.0);
        if let Some(agent) = &*self.agent.borrow() {
            swap(agent.0, &before.0, &now.0);
        }
        if let Some(private) = &*self.private.borrow() {
            swap(private.0, &before.1, &now.1);
        }
    }

    fn set_container_seeds(&self, seeds: Rc<dyn Fn(u32) -> Vec<extension::Piece>>) {
        for (id, (content, pieces)) in self.containers.borrow_mut().iter_mut() {
            pieces.iter().for_each(|piece| piece.remove(content.0));
            *pieces = seeds(*id);
            pieces.iter().for_each(|piece| piece.add(content.0));
        }
        self.container_seeds.replace(Some(seeds));
    }

    /// What the pages of a container are given.
    fn container(&self, id: u32) -> Ref {
        if let Some((content, _)) = self.containers.borrow().get(&id) {
            return content.0;
        }
        let content = Self::new_controller();
        if let Some(button) = &*self.store_button.borrow() {
            extension::add_store_button(content.0, button);
        }
        self.add_shared(content.0);
        self.given.borrow().iter().for_each(|piece| piece.add(content.0));
        self.heard.borrow().iter().for_each(|(number, world)| extension::listen(content.0, world, Some(world), *number));
        let seeds = self.container_seeds.borrow().as_ref().map(|seeds| seeds(id)).unwrap_or_default();
        seeds.iter().for_each(|piece| piece.add(content.0));
        let page = content.0;
        self.containers.borrow_mut().insert(id, (content, seeds));
        self.apply_lists();
        page
    }

    /// Puts the rule lists to work as they are now, in the pages that are open too.
    fn apply_lists(&self) {
        let (lists, extensions) = (self.lists.borrow(), self.extensions.borrow());
        self.each(|content, private| {
            wk!(WKUserContentControllerRemoveAllUserContentFilters(content));
            let extensions = extensions.iter().filter(|_| !private);
            lists.iter().chain(extensions).for_each(|list| wk!(WKUserContentControllerAddUserContentFilter(content, list.0.0)));
        });
    }

    fn add_private(&self) -> Ref {
        let content = Self::new_controller();
        if let Some(button) = &*self.store_button.borrow() {
            extension::add_store_button(content.0, button);
        }
        self.add_shared(content.0);
        self.seeds.borrow().1.iter().for_each(|piece| piece.add(content.0));
        let page = content.0;
        self.private.replace(Some(content));
        self.apply_lists();
        page
    }
}

/// What all pages share: cookies, caches and the pool of page processes.
pub struct Engine {
    configuration: Owned,
    /// The cookies and site data of ordinary tabs.
    store: Owned,
    context: Owned,
    preferences: Owned,
    /// The same with WebRTC, for pages that may make calls.
    call_preferences: Owned,
    /// The same with cookies and site data that are only ever in memory: for each private window that
    /// is open, by its number.
    private: RefCell<HashMap<u32, Owned>>,
    /// The same with cookies and site data of their own, for the tabs of containers.
    containers: containers::Stores,
    /// What the tabs load with that an agent drives.
    agents: agent::Agents,
    /// The certificates taken for those of hosts in ordinary tabs and containers, in DER.
    accepted: RefCell<HashMap<String, Vec<u8>>>,
    /// A page that another one opens gets the same as that one.
    contents: Rc<Contents>,
    /// Cookies of other sites than the one a page is of are refused.
    own_cookies_only: Cell<bool>,
}

/// WebKit has done what it was asked, which nothing here waits for.
extern "C" fn done(_: *mut c_void) {}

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
        asks::serve(context.0);
        let scheme = string(extension::SCHEME);
        wk!(WKContextRegisterURLSchemeAsSecure(context.0, scheme.0));
        wk!(WKContextRegisterURLSchemeAsCORSEnabled(context.0, scheme.0));
        let preferences = Owned(wk!(WKPreferencesCreate()));
        wk!(WKPreferencesSetMediaCapabilitiesEnabled(preferences.0, false)); // As WebKit's own sample does.
        wk!(WKPreferencesSetDeveloperExtrasEnabled(preferences.0, true));
        // What WebKitGTK switches on and the Windows port does not, though the code is there.
        for feature in ON {
            wk!(WKPreferencesSetBoolValueForKeyForTesting(preferences.0, true, string(feature).0));
        }
        for feature in OFF {
            wk!(WKPreferencesSetBoolValueForKeyForTesting(preferences.0, false, string(feature).0));
        }
        // Every window a page wants comes to `Events::new_page`, which holds back those nobody asked
        // for and says so. Off, WebKit would drop them without a word.
        wk!(WKPreferencesSetJavaScriptCanOpenWindowsAutomatically(preferences.0, true));
        wk!(WKPreferencesSetFullScreenEnabled(preferences.0, true));
        wk!(WKPreferencesSetAsynchronousSpellCheckingEnabled(preferences.0, true)); // Typing does not wait for it.

        let call_preferences = Owned(wk!(WKPreferencesCreateCopy(preferences.0)));
        wk!(WKPreferencesSetBoolValueForKeyForTesting(call_preferences.0, true, string(CALLS).0));

        let content = Contents::new_controller();
        let configuration = Self::configure(&store, &context, &preferences, content.0);
        // Private pages do not have it: extensions are not there for them.
        extension::serve_files(&configuration);
        let contents = Contents {
            ordinary: content,
            private: RefCell::default(),
            agent: RefCell::default(),
            ours: RefCell::default(),
            seeds: RefCell::default(),
            hiding: RefCell::default(),
            containers: RefCell::default(),
            container_seeds: RefCell::default(),
            given: RefCell::default(),
            heard: RefCell::default(),
            store_button: RefCell::default(),
            lists: RefCell::default(),
            extensions: RefCell::default(),
        };
        Self { configuration, store, context, preferences, call_preferences, private: RefCell::default(), containers: Default::default(), agents: Default::default(), accepted: RefCell::default(), contents: Rc::new(contents), own_cookies_only: Cell::new(true) }
    }

    fn configure(store: &Owned, context: &Owned, preferences: &Owned, content: Ref) -> Owned {
        let configuration = Owned(wk!(WKPageConfigurationCreate()));
        wk!(WKPageConfigurationSetWebsiteDataStore(configuration.0, store.0));
        wk!(WKPageConfigurationSetContext(configuration.0, context.0));
        wk!(WKPageConfigurationSetPreferences(configuration.0, preferences.0));
        wk!(WKPageConfigurationSetUserContentController(configuration.0, content));
        configuration
    }

    /// Cookies and site data that are only ever in memory.
    fn passing_store() -> Owned {
        let store = Owned(wk!(WKWebsiteDataStoreCreateNonPersistentDataStore()));
        wk!(WKWebsiteDataStoreEnableDefaultNetworkProxySettings(store.0));
        store
    }

    fn configuration(&self, private: Option<u32>) -> Ref {
        let Some(window) = private else { return self.configuration.0 };
        self.private.borrow_mut().entry(window).or_insert_with(|| {
            let content = self.contents.private.borrow().as_ref().map(|content| content.0);
            let content = content.unwrap_or_else(|| self.contents.add_private());
            Self::configure(&Self::passing_store(), &self.context, &self.preferences, content)
        }).0
    }

    /// Switches one of WebKit's own switches, by its name, for pages that are opened from then on.
    #[cfg(test)]
    pub fn pretend(&self, feature: &str, on: bool) {
        for preferences in [&self.preferences, &self.call_preferences] {
            wk!(WKPreferencesSetBoolValueForKeyForTesting(preferences.0, on, string(feature).0));
        }
    }

    /// Whether the documents that are made in `view` from now on find WebRTC. Those that are there keep what they have.
    pub fn allow_calls(&self, view: &View, on: bool) {
        if view.calls.replace(on) != on {
            wk!(WKPageSetPreferences(view.page, if on { self.call_preferences.0 } else { self.preferences.0 }));
        }
    }

    /// The size of text on pages that choose none, in pixels, and the smallest any page may show:
    /// 0 for no limit. Pages that are open follow.
    pub fn set_font_sizes(&self, size: u32, smallest: u32) {
        for preferences in [&self.preferences, &self.call_preferences] {
            wk!(WKPreferencesSetDefaultFontSize(preferences.0, size));
            wk!(WKPreferencesSetMinimumFontSize(preferences.0, smallest));
        }
    }

    /// Whether cookies of other sites than the one a page is of are refused: those follow people
    /// across the web.
    pub fn refuse_cookies_of_others(&self, refuse: bool) {
        self.own_cookies_only.set(refuse);
        self.tell_about_cookies(None);
        let private: Vec<Ref> = self.private.borrow().values().map(|configuration| wk!(WKPageConfigurationGetWebsiteDataStore(configuration.0))).collect();
        private.into_iter().for_each(|store| self.tell_store_about_cookies(store));
        self.tell_containers_about_cookies();
    }

    /// The same for one store of cookies.
    fn tell_store_about_cookies(&self, store: Ref) {
        const ALWAYS: u32 = 0;
        const ONLY_FROM_MAIN_DOCUMENT_DOMAIN: u32 = 2;
        let policy = if self.own_cookies_only.get() { ONLY_FROM_MAIN_DOCUMENT_DOMAIN } else { ALWAYS };
        let cookies = wk!(WKWebsiteDataStoreGetHTTPCookieStore(store));
        wk!(WKHTTPCookieStoreSetHTTPCookieAcceptPolicy(cookies, policy, std::ptr::null_mut(), done));
    }

    /// Tells the part of WebKit that keeps the cookies which ones to take. It forgets what it was
    /// told before it knew of the pages' store, so this is said again with every new page.
    fn tell_about_cookies(&self, private: Option<u32>) {
        if let Some(store) = self.data_store(private) {
            self.tell_store_about_cookies(store);
        }
    }

    /// Where the cookies and site data of ordinary pages are, or of a private window's if it has any.
    fn data_store(&self, private: Option<u32>) -> Option<Ref> {
        let Some(window) = private else { return Some(self.store.0) };
        self.private.borrow().get(&window).map(|configuration| wk!(WKPageConfigurationGetWebsiteDataStore(configuration.0)))
    }

    /// Forgets every cookie, and what sites keep in the browser beside them.
    pub fn clear_site_data(&self) {
        self.clear_site_data_of(self.store.0);
    }

    /// The same for the cookies and site data of a container (`container_store`).
    pub fn clear_site_data_of(&self, store: Ref) {
        let cookies = wk!(WKWebsiteDataStoreGetHTTPCookieStore(store));
        wk!(WKHTTPCookieStoreDeleteAllCookies(cookies, std::ptr::null_mut(), done));
        wk!(WKWebsiteDataStoreRemoveLocalStorage(store, std::ptr::null_mut(), done));
        wk!(WKWebsiteDataStoreRemoveAllIndexedDatabases(store, std::ptr::null_mut(), done));
        wk!(WKWebsiteDataStoreRemoveAllServiceWorkerRegistrations(store, std::ptr::null_mut(), done));
        wk!(WKWebsiteDataStoreRemoveAllFetchCaches(store, std::ptr::null_mut(), done));
    }

    /// Forgets the files kept so that pages load faster the next time.
    pub fn clear_cache(&self) {
        self.clear_cache_of(self.store.0);
    }

    pub fn clear_cache_of(&self, store: Ref) {
        wk!(WKWebsiteDataStoreRemoveNetworkCache(store, std::ptr::null_mut(), done));
        wk!(WKWebsiteDataStoreRemoveMemoryCaches(store, std::ptr::null_mut(), done));
    }

    /// Checks what is typed in these languages, like "en-US,de-DE", or not at all.
    pub fn check_spelling(&self, languages: Option<&str>) {
        wk!(WKTextCheckerSetSpellCheckingLanguages(string(languages.unwrap_or_default()).0));
    }

    /// Forgets the cookies and site data of private windows. For when the last one has closed.
    pub fn forget_private(&self, window: u32) {
        let gone = self.private.borrow_mut().remove(&window);
        if self.private.borrow().is_empty() {
            self.contents.private.take();
        }
        drop(gone);
    }

    /// Gives the documents that are made from now on our scripts. Not a page that is there already.
    pub fn set_scripts(&self, scripts: Scripts) {
        use extension::Piece;
        let mut ours = vec![
            // A script added this way runs on every site, so it looks itself where it is.
            Piece::script(include_str!("youtube.js"), AT_DOCUMENT_START, true, None),
            Piece::script(include_str!("icon.js"), AT_DOCUMENT_END, true, Some(WORLD)),
            // What plays, for Windows' media keys: see desktop.rs.
            Piece::script(include_str!("media-bridge.js"), AT_DOCUMENT_START, true, Some(WORLD)),
            Piece::script(include_str!("media-page.js"), AT_DOCUMENT_START, true, None),
            // Finds login forms, in the page itself and not in what it embeds.
            Piece::script(include_str!("../../src/page.js"), AT_DOCUMENT_END, true, Some(WORLD)),
            // One notch of the wheel is one video in feeds such as YouTube Shorts.
            Piece::script(include_str!("../../src/feed.js"), AT_DOCUMENT_END, true, Some(WORLD)),
            // Shows a video alone while it is in its small window. It finds only what pip.js has marked.
            Piece::sheet(include_str!("../../src/pip.css")),
        ];
        if let Some((page, bridge)) = scripts.passkeys {
            // Before the page's first script, in the top document only. See passkeys.rs.
            ours.push(Piece::script(bridge, AT_DOCUMENT_START, true, Some(WORLD)));
            ours.push(Piece::script(page, AT_DOCUMENT_START, true, None));
        }
        if scripts.block_ads {
            let source = include_str!("../../src/youtube.js");
            let source = format!("if (/(^|\\.)youtube(-nocookie)?\\.com$/.test(location.hostname)) {{\n{source}\n}}");
            ours.push(Piece::script(&source, AT_DOCUMENT_START, false, None));
        }
        if scripts.reject_cookies {
            // Every frame: some platforms show their pop-up in one of their own.
            let source = format!("if (/^https?:$/.test(location.protocol)) {}", consent::script());
            ours.push(Piece::script(&source, AT_DOCUMENT_START, false, Some(consent::WORLD)));
        }
        // Every frame, and before the page's first script: it is looked at before it is drawn.
        let seeds = |script: Option<std::borrow::Cow<str>>, dark: &Option<String>, calls: &Option<String>| {
            let own = [script, calls.as_deref().map(Into::into)].into_iter().flatten().map(|script| Piece::script(&script, AT_DOCUMENT_START, false, None));
            let dark = dark.as_ref().map(|dark| Piece::script(dark, AT_DOCUMENT_START, false, Some(WORLD)));
            own.chain(dark).collect::<Vec<_>>()
        };
        self.contents.set_seeds(seeds(scripts.protection, &scripts.dark, &scripts.calls.0), seeds(scripts.private_protection, &scripts.private_dark, &scripts.calls.1));
        let (of_container, container_dark, container_calls) = (scripts.container_protection, scripts.dark.clone(), scripts.calls.0);
        self.contents.set_container_seeds(Rc::new(move |id| seeds(of_container(id).map(Into::into), &container_dark, &container_calls)));
        if scripts.dark.is_some() || scripts.private_dark.is_some() {
            ours.push(Piece::sheet(r3dbrowser_core::dark::STYLE));
        }
        self.contents.set_ours(ours);
    }

    /// Hides on a site the ads that it serves itself, by these rules; with none it shows them.
    pub fn hide_on(&self, host: &str, css: &str) {
        self.contents.hide_on(host, css);
    }

    /// Forgets what sites have kept since then, in seconds since 1970, or the files kept so that
    /// pages load faster. Cookies stay.
    pub fn clear_since(&self, store: Option<Ref>, site_data: bool, cache: bool, since: i64) {
        wk!(WKWebsiteDataStoreRemoveDataModifiedSince(store.unwrap_or(self.store.0), site_data, cache, since as f64, std::ptr::null_mut(), done));
    }

    /// The rule lists compiled into `folder`, to put to work in every page. Nothing with a build
    /// of WebKit that has content rule lists switched off, as WebKit's own for Windows has.
    pub fn rules(&self, folder: &Path) -> Option<Rules> {
        let store = Owned(wk!(WKUserContentExtensionStoreCreate(string(&folder.to_string_lossy()).0)));
        (!store.0.is_null()).then(|| Rules { store, contents: self.contents.clone() })
    }
}

/// A compiled rule list. WebKit maps its file into memory and shares it with every page process.
pub struct RuleList(Owned);

impl Clone for RuleList {
    fn clone(&self) -> Self {
        Self(Owned::also(self.0.0))
    }
}

/// Content rule lists, the engine of the ad blocker: what pages may not load or show, compiled by
/// WebKit into a format of its own, one file a list.
pub struct Rules {
    store: Owned,
    contents: Rc<Contents>,
}

type Found = Box<dyn FnOnce(Option<RuleList>)>;

extern "C" fn found(list: Ref, _: u32, done: *const c_void) {
    // SAFETY: the pointer `Rules::asked` made, which WebKit hands back exactly once.
    let done = unsafe { Box::from_raw(done.cast_mut().cast::<Found>()) };
    done((!list.is_null()).then(|| RuleList(Owned(list)))); // The reference is handed over.
}

impl Rules {
    fn asked(done: impl FnOnce(Option<RuleList>) + 'static) -> *const c_void {
        Box::into_raw(Box::new(Box::new(done) as Found)).cast()
    }

    /// Compiles rules, written as JSON, on a thread of WebKit's: seconds for a long list. A name
    /// that is taken is not for use again: Windows lets no file be replaced while it is mapped.
    pub fn compile(&self, name: &str, json: String, done: impl FnOnce(Option<RuleList>) + 'static) {
        // Without `string`, which copies. JSON has no zero bytes; if this does, nothing compiles.
        let json = CString::new(json).unwrap_or_default();
        let json = Owned(wk!(WKStringCreateWithUTF8CString(json.as_ptr())));
        wk!(WKUserContentExtensionStoreCompile(self.store.0, string(name).0, json.0, Self::asked(done), found));
    }

    /// Finds a list an earlier run compiled, without reading more of it than its first bytes.
    pub fn lookup(&self, name: &str, done: impl FnOnce(Option<RuleList>) + 'static) {
        wk!(WKUserContentExtensionStoreLookup(self.store.0, string(name).0, Self::asked(done), found));
    }

    /// Puts these lists and no others of the browser's to work, in the pages that are open too.
    pub fn set<'a>(&self, lists: impl IntoIterator<Item = &'a RuleList>) {
        self.contents.lists.replace(lists.into_iter().cloned().collect());
        self.contents.apply_lists();
    }

    /// The same for those of extensions, which are not for private pages.
    pub fn set_for_extensions(&self, lists: Vec<RuleList>) {
        self.contents.extensions.replace(lists);
        self.contents.apply_lists();
    }
}

/// What sites are told the browser is: the same as on Linux but for the system. WebKit's own words for
/// Windows name no browser, and Windows 8, which it takes any for whose program does not say that it
/// knows newer ones.
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/60.5 Safari/605.1.15";

/// A frame of a page, or the page itself.
pub struct Frame(Owned);

/// Where a page was: the addresses before and after it, and how far it was scrolled.
pub struct Session(Owned);

/// One page, drawn in a child window of `parent`.
pub struct View {
    view: Owned,
    page: Ref,
    id: usize,
    /// A page is on its way or still arriving.
    loading: Cell<bool>,
    /// It has the preferences with WebRTC.
    calls: Cell<bool>,
}

impl View {
    pub fn new(engine: &Engine, private: Option<u32>, parent: HWND, events: Rc<dyn Events>) -> Rc<Self> {
        let view = Self::for_page(engine.configuration(private), parent, events);
        engine.tell_about_cookies(private);
        view
    }

    pub fn for_page(configuration: Ref, parent: HWND, events: Rc<dyn Events>) -> Rc<Self> {
        let id = NEXT.replace(NEXT.get() + 1);
        TABS.with_borrow_mut(|tabs| tabs.insert(id, events));
        let info: Info = std::ptr::without_provenance(id);
        let view = Owned(wk!(WKViewCreate(RECT::default(), configuration, parent)));
        let page = wk!(WKViewGetPage(view.0));
        PAGES.with_borrow_mut(|pages| pages.insert(page, id));
        wk!(WKPageSetCustomUserAgent(page, string(USER_AGENT).0));
        let navigation = NavigationClient {
            version: 3,
            info,
            decide_action,
            decide_response,
            decide_plugin: null(),
            did_start,
            did_redirect: null(),
            did_fail_provisional: did_fail,
            did_commit,
            did_finish,
            did_fail: did_break_off,
            did_fail_in_subframe: null(),
            did_finish_document: null(),
            did_same_document,
            rendering_progress: null(),
            can_authenticate: null(),
            did_receive_challenge,
            did_crash,
            copy_crypto_key: null(),
            gestures: [null(); 4],
            did_terminate,
            content_rule_list: null(),
            copy_signed_key: null(),
            action_became_download: became_download,
            response_became_download: became_download,
            menu_created_download: menu_download,
        };
        wk!(WKPageSetPageNavigationClient(page, &navigation));
        let ui = UiClient {
            version: 18,
            info,
            create_new_page_v0: null(),
            show_page: null(),
            close,
            v0_before_key: [null(); 9],
            did_not_handle_key,
            did_not_handle_wheel,
            v0_after_wheel: [null(); 8],
            window_frame,
            v0_after_frame: [null(); 5],
            #[cfg(not(test))]
            choose_files,
            #[cfg(test)]
            choose_files: chosen::choose,
            asks_location: asks::location,
            v0_after_location: [null(); 4],
            print_frame,
            v0_after_print: [null(); 3],
            v1_before_over: [null(); 2],
            mouse_over,
            asks_notifications: asks::notifications,
            v1_after_notifications: [null(); 8],
            playing_audio_changed,
            asks_capture: asks::capture,
            v5_after_capture: [null(); 5],
            create_new_page,
            run_alert,
            run_confirm,
            run_prompt,
            v6_after_prompt: null(),
            before_unload,
            v7_to_v11: [null(); 7],
            asks_cookies: asks::cookies,
            v13_to_v17: [null(); 4],
            asks_state: asks::state,
        };
        wk!(WKPageSetPageUIClient(page, &ui));
        wk!(WKPageSetPageFindClient(page, &FindClient { version: 0, info, found: matches, not_found: no_match, counted: matches }));
        let mut changes = [None; 20];
        for did in [1, 3, 5, 9, 11, 13] {
            changes[did] = Some(changed as extern "C" fn(Info)); // Loading, title, address, progress, back, forward.
        }
        wk!(WKPageSetPageStateClient(page, &StateClient { version: 0, info, changes, did_swap_processes: null() }));
        let full_screen = FullScreenClient {
            version: 0,
            info,
            will_enter: enter_full_screen,
            began_enter: began_enter_full_screen,
            exit: left_full_screen,
            began_exit: null(),
        };
        wk!(WKPageSetFullScreenClientForTesting(page, &full_screen));
        wk!(WKViewSetIsInWindow(view.0, true));
        wk!(WKViewSetDragCallback(view.0, dragged, null()));
        wk!(WKViewSetPickerCallback(view.0, picker, info));
        let this = Rc::new(Self { view, page, id, loading: Cell::default(), calls: Cell::default() });
        VIEWS.with_borrow_mut(|views| views.insert(id, Rc::downgrade(&this)));
        this
    }

    /// From the start of a page to its end, without the moment `progress` lags behind.
    pub fn is_loading(&self) -> bool {
        self.loading.get()
    }

    /// The page with this `id`, if it is still there.
    pub fn by_id(id: usize) -> Option<Rc<Self>> {
        VIEWS.with_borrow(|views| views.get(&id)?.upgrade())
    }

    /// Tells this page from all others there were.
    pub fn id(&self) -> usize {
        self.id
    }

    pub fn window(&self) -> HWND {
        wk!(WKViewGetWindow(self.view.0))
    }

    /// Puts it into another window of this program.
    pub fn move_to(&self, parent: HWND) {
        wk!(WKViewSetParentWindow(self.view.0, parent));
    }

    /// How many real pixels the page's own unit is, by the size of text that is set for the screen.
    pub fn pixels_per_unit(&self) -> f64 {
        // SAFETY: the window lives as long as the view.
        f64::from(unsafe { GetDpiForWindow(self.window()) }.max(96)) / 96.0
    }

    /// In real pixels, from the corner of the parent window.
    pub fn place(&self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: the window lives as long as the view.
        unsafe {
            MoveWindow(self.window(), x, y, width, height, 1);
            UpdateWindow(self.window()); // Until it has painted, one sees through what is new of it.
        }
    }

    /// Whether it was shown last, and not hidden. The window it is in may be hidden for all that.
    pub fn is_shown(&self) -> bool {
        // SAFETY: as in `place`.
        unsafe { GetWindowLongPtrW(self.window(), GWL_STYLE) as u32 & WS_VISIBLE != 0 }
    }

    pub fn set_visible(&self, visible: bool) {
        // SAFETY: as in `place`.
        unsafe {
            ShowWindow(self.window(), if visible { SW_SHOWNA } else { SW_HIDE });
            UpdateWindow(self.window()); // As in `place`, and before WebKit draws the page again.
        }
        if visible {
            self.redraw(); // Or a page that was hidden stays black.
        }
    }

    /// Whether the mouse reaches the page, also with something that is dragged.
    pub fn set_reachable(&self, reachable: bool) {
        // SAFETY: as in `place`.
        unsafe { EnableWindow(self.window(), i32::from(reachable)) };
    }

    /// Whether the page is told that the browser is dark.
    pub fn set_dark(&self, dark: bool) {
        wk!(WKPageSetUseDarkAppearance(self.page, dark));
    }

    pub fn redraw(&self) {
        extern "C" fn done(_: Ref, _: *const c_void) {}
        wk!(WKPageForceRepaint(self.page, null(), done));
    }

    /// Has WebKit do one of its commands for text, as "SelectAll", where the cursor is.
    pub fn edit(&self, command: &str) {
        wk!(WKPageExecuteCommand(self.page, string(command).0));
    }

    /// Runs the body of a function in the page, in the world of our own scripts, with these texts as
    /// its arguments. `done` gets the text it returns, or `None` if it failed or returned something else.
    pub fn call(&self, body: &str, arguments: &[(&str, &str)], done: impl FnOnce(Option<String>) + 'static) {
        self.call_in(Some(WORLD), body, arguments, done);
    }

    /// The same in any world, or in the page's own.
    pub fn call_in(&self, world: Option<&str>, body: &str, arguments: &[(&str, &str)], done: impl FnOnce(Option<String>) + 'static) {
        let named = Owned(wk!(WKMutableDictionaryCreate()));
        for (name, value) in arguments {
            wk!(WKDictionarySetItem(named.0, string(name).0, string(value).0));
        }
        let done = move |value: Option<Value>| done(value.and_then(|value| value.as_str().map(str::to_string)));
        let done = Box::into_raw(Box::new(Box::new(done) as Called)).cast();
        world.into_iter().for_each(keep_world);
        match world {
            Some(world) => wk!(WKPageCallAsyncJavaScriptInWorld(self.page, string(body).0, named.0, string(world).0, done, called)),
            None => wk!(WKPageCallAsyncJavaScriptWithoutUserGesture(self.page, string(body).0, named.0, null(), done, called)),
        }
    }

    /// Runs a script in a world, or in the page's own as if the page had it. What it declares stays
    /// there for the next one. Gives the value of its last statement, or why it failed.
    pub fn run_in(&self, world: Option<&str>, script: &str, done: impl FnOnce(Result<Value, String>) + 'static) {
        world.into_iter().for_each(keep_world);
        let done = Box::into_raw(Box::new(Box::new(done) as Ran)).cast();
        wk!(WKPageEvaluateJavaScriptInWorld(self.page, string(script).0, string(world.unwrap_or_default()).0, done, ran));
    }

    pub fn picture(&self, done: impl FnOnce(Option<Picture>) + 'static) {
        let done = Box::into_raw(Box::new(Box::new(done) as Taken)).cast();
        wk!(WKPageTakeSnapshot(self.page, done, taken));
    }

    /// The page with all it shows, as one MHTML file. A WebKit built without that never answers.
    pub fn archive(&self, done: impl FnOnce(Vec<u8>) + 'static) {
        let done = Box::into_raw(Box::new(Box::new(done) as Archived)).cast();
        wk!(WKPageGetContentsAsMHTMLData(self.page, done, archived));
    }

    /// Tells the page that it no longer fills the screen.
    pub fn leave_full_screen(&self) {
        wk!(WKPageRequestExitFullScreen(self.page));
    }

    /// WebKit draws badly at fractional scales on Windows, so its own sample browser rounds too.
    pub fn set_scale(&self, scale: f64) {
        wk!(WKPageSetCustomBackingScaleFactor(self.page, scale.round().max(1.0)));
    }

    pub fn load(&self, uri: &str) {
        let url = Owned(wk!(WKURLCreateWithUTF8CString(c_text(uri).as_ptr())));
        wk!(WKPageLoadURL(self.page, url.0));
    }

    /// Asks for the page with these headers too.
    pub fn load_with(&self, uri: &str, headers: &[(String, String)]) {
        if headers.is_empty() {
            return self.load(uri);
        }
        let url = Owned(wk!(WKURLCreateWithUTF8CString(c_text(uri).as_ptr())));
        let mut request = Owned(wk!(WKURLRequestCreateWithWKURL(url.0)));
        for (name, value) in headers {
            request = Owned(wk!(WKURLRequestCopySettingHTTPHeaderField(request.0, string(name).0, string(value).0)));
        }
        wk!(WKPageLoadURLRequest(self.page, request.0));
    }

    /// What to `restore` in another view to have this page again.
    pub fn session(&self) -> Session {
        // By default WebKit writes it down for Safari, which on Windows leaves nothing. The lowest bit
        // of the pointer for the filter, of which there is none here, asks for the thing itself.
        Session(Owned(wk!(WKPageCopySessionState(self.page, std::ptr::without_provenance(1), null()))))
    }

    /// Loads the page of a session, with what came before and after it.
    pub fn restore(&self, session: &Session) {
        wk!(WKPageRestoreFromSessionState(self.page, session.0.0));
    }

    /// What somebody could do from the page's process, and how many pages had no sandbox so far.
    /// Asks the page whether it may be closed. Whether it may at once. If not, it closes later, also when it never answers.
    #[cfg(test)]
    pub fn try_close(&self) -> bool {
        wk!(WKPageTryClose(self.page))
    }

    #[cfg(test)]
    pub fn trespass(&self, file: &Path) -> (Vec<&'static str>, u32) {
        (sandbox::trespass(wk!(WKPageGetProcessIdentifier(self.page)), file), wk!(WKPageSandboxCountLeftOut()))
    }

    pub fn main_frame(&self) -> Frame {
        let frame = wk!(WKPageGetMainFrame(self.page));
        Frame(Owned(wk!(WKRetain(frame))))
    }

    /// Lays a frame out for paper of this width and height, in points, until `end_printing`.
    pub fn lay_out(&self, frame: &Frame, paper: (f64, f64), done: impl FnOnce(Vec<f64>) + 'static) {
        let done = Box::into_raw(Box::new(Box::new(done) as LaidOut)).cast();
        wk!(WKPageComputePagesForPrinting(self.page, frame.0.0, PrintInfo::of(paper), laid_out, done));
    }

    /// Draws a sheet of what was laid out, in this many pixels.
    pub fn draw_sheet(&self, frame: &Frame, paper: (f64, f64), number: u32, (width, height): (u32, u32), done: impl FnOnce(Image) + 'static) {
        let done = Box::into_raw(Box::new((height, Box::new(done) as Box<dyn FnOnce(Image)>))).cast();
        wk!(WKPageDrawPrintedPage(self.page, frame.0.0, PrintInfo::of(paper), number, width, height, sheet_drawn, done));
    }

    /// Puts printed pages into a PDF in which text is text. A sheet is what is printed on, width and
    /// height, and the margins around it, from the top clockwise, in points. Of `ranges` each is the
    /// first page and the last, from 0, and none are all pages. `done` gets nothing if that leaves no
    /// page. As with `lay_out`, the page stays laid out for paper until `end_printing`. Returns
    /// false, and calls nobody, with a WebKit that cannot do it.
    pub fn pdf(&self, frame: &Frame, area: (f64, f64), [top, right, bottom, left]: [f64; 4], ranges: &[(u32, u32)], done: impl FnOnce(Option<Vec<u8>>) + 'static) -> bool {
        let Some(draw) = newer().draw_pdf else { return false };
        let numbers: Vec<u32> = ranges.iter().flat_map(|(first, last)| [*first, *last]).collect();
        let done = Box::into_raw(Box::new(Box::new(done) as Pdf)).cast();
        // SAFETY: page and frame are alive, WebKit copies the numbers before it returns, and `done` is for `pdf_drawn`.
        unsafe { draw(self.page, frame.0.0, PrintInfo::of(area), top as f32, right as f32, bottom as f32, left as f32, numbers.as_ptr(), ranges.len(), pdf_drawn, done) };
        true
    }

    pub fn end_printing(&self) {
        wk!(WKPageEndPrinting(self.page));
    }

    pub fn plays_sound(&self) -> bool {
        wk!(WKPageIsPlayingAudio(self.page))
    }

    /// Whether the page listens, watches, or shows the screen to someone.
    pub fn captures(&self) -> bool {
        self.in_use() != Default::default()
    }

    pub fn set_muted(&self, muted: bool) {
        wk!(WKPageSetMuted(self.page, u32::from(muted))); // kWKMediaAudioMuted
    }

    pub fn stop(&self) {
        wk!(WKPageStopLoading(self.page));
    }

    /// Ends the process of the page at once. Its tab hears of that as of a crash.
    pub fn end(&self) {
        wk!(WKPageTerminate(self.page));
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

    /// Fills in the field that `Events::picker` was asked about. `None` closes what is shown for it.
    pub fn answer_picker(&self, value: Option<&str>) {
        match value {
            Some(value) => wk!(WKViewAnswerPicker(self.view.0, string(value).0)),
            None => wk!(WKViewAnswerPicker(self.view.0, null())),
        }
    }

    pub fn end_find(&self) {
        wk!(WKPageHideFindUI(self.page));
    }

    /// Opens the developer tools, or closes them.
    pub fn inspect(&self) {
        let inspector = wk!(WKPageGetInspector(self.page));
        if wk!(WKInspectorIsVisible(inspector)) {
            wk!(WKInspectorClose(inspector));
        } else {
            wk!(WKInspectorShow(inspector));
        }
    }
}

impl PartialEq for View {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Drop for View {
    fn drop(&mut self) {
        VIEWS.with_borrow_mut(|views| views.remove(&self.id));
        PAGES.with_borrow_mut(|pages| pages.remove(&self.page));
        let events = TABS.with_borrow_mut(|tabs| tabs.remove(&self.id));
        // WebKit leaves its window behind, and the next message to that one would crash. Destroying
        // it also closes the page. SAFETY: the window is gone or still belongs to this view.
        unsafe { DestroyWindow(self.window()) };
        drop(events); // After the borrow: this can drop the tab itself.
    }
}

/// In a test the user chooses this file, whatever the page asks for.
#[cfg(test)]
pub mod chosen {
    use super::*;

    thread_local! {
        static FILE: RefCell<String> = RefCell::default();
        static FOLDERS: Cell<bool> = const { Cell::new(false) };
    }

    /// Whether the page asked for folders the last time.
    pub fn asked_for_folders() -> bool {
        FOLDERS.get()
    }

    pub extern "C" fn choose(_: Ref, _: Ref, parameters: Ref, listener: Ref, _: Info) {
        FOLDERS.set(wk!(WKOpenPanelParametersGetAllowsDirectories(parameters)));
        let file = Owned(wk!(WKURLCreateWithUTF8CString(c_text(&FILE.with_borrow(String::clone)).as_ptr())));
        let (files, types) = (Owned(wk!(WKMutableArrayCreate())), Owned(wk!(WKMutableArrayCreate())));
        wk!(WKArrayAppendItem(files.0, file.0));
        wk!(WKOpenPanelResultListenerChooseFiles(listener, files.0, types.0));
    }

    impl View {
        /// Has the page ask for a file, as if the user had clicked on its field, and gives it one.
        pub fn choose(&self, file: &str) {
            self.choose_by("const field = document.createElement('input'); field.type = 'file'; field.id = 'chosen'; document.body.append(field); field.click();", file);
        }

        /// The same with any script that has the page ask.
        pub fn choose_by(&self, ask: &str, file: &str) {
            FILE.set(file.into());
            let done = Box::into_raw(Box::new(Box::new(|_| {}) as Called)).cast();
            let named = Owned(wk!(WKMutableDictionaryCreate()));
            wk!(WKPageCallAsyncJavaScript(self.page, string(ask).0, named.0, null(), done, called));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::mem::{offset_of, size_of};
    use std::net::TcpListener;
    use std::ptr::null_mut;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, PM_REMOVE, PeekMessageW, TranslateMessage, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    /// The places of the callbacks in WebKit's headers, counted in pointers. Count the `void*` fields
    /// named "unused" too: one left out makes WebKit call the wrong function.
    #[test]
    fn client_structures_match_the_headers() {
        let word = size_of::<usize>();
        // The version and the pointer after it take the first two.
        assert_eq!(offset_of!(UiClient, close), (1 + 3) * word);
        assert_eq!(offset_of!(UiClient, did_not_handle_key), (1 + 13) * word);
        assert_eq!(offset_of!(UiClient, did_not_handle_wheel), (1 + 14) * word);
        assert_eq!(offset_of!(UiClient, window_frame), (1 + 23) * word);
        assert_eq!(offset_of!(UiClient, choose_files), (1 + 29) * word);
        assert_eq!(offset_of!(UiClient, print_frame), (1 + 35) * word);
        assert_eq!(offset_of!(UiClient, playing_audio_changed), (1 + 51) * word);
        assert_eq!(offset_of!(UiClient, create_new_page), (1 + 58) * word);
        assert_eq!(offset_of!(UiClient, run_prompt), (1 + 61) * word);
        assert_eq!((offset_of!(UiClient, mouse_over), offset_of!(UiClient, before_unload)), ((1 + 41) * word, (1 + 63) * word));
        assert_eq!((offset_of!(UiClient, asks_location), offset_of!(UiClient, asks_notifications)), ((1 + 30) * word, (1 + 42) * word));
        assert_eq!((offset_of!(UiClient, asks_capture), offset_of!(UiClient, asks_cookies)), ((1 + 52) * word, (1 + 71) * word));
        assert_eq!(offset_of!(UiClient, asks_state), (1 + 76) * word);
        assert_eq!(size_of::<UiClient>(), (1 + 77) * word); // Version 18 ends with slot 76.
        assert_eq!(offset_of!(NavigationClient, did_receive_challenge), (2 + 14) * word);
        assert_eq!(size_of::<NavigationClient>(), (2 + 27) * word);
        assert_eq!(size_of::<StateClient>(), (2 + 21) * word);
        assert_eq!(size_of::<DownloadClient>(), (2 + 6) * word);
        assert_eq!(offset_of!(FullScreenClient, exit), (2 + 2) * word);
        assert_eq!(size_of::<FullScreenClient>(), (2 + 4) * word);
    }

    /// A site on this machine whose page asks for a script, and the paths that were asked for.
    fn serve() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let path = String::from_utf8_lossy(&request[..length]).split(' ').nth(1).unwrap_or_default().to_string();
                let (kind, body) = match path.as_str() {
                    "/ad.js" => ("text/javascript", "window.ad = true"),
                    _ => ("text/html", "<title>Loading</title><script src='/ad.js'></script><script>document.title = window.ad ? 'With the ad' : 'Without the ad'</script>"),
                };
                seen.lock().unwrap().push(path);
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + body).as_bytes());
            }
        });
        (site, asked)
    }

    /// Lets WebKit work, which it does in messages to this thread, until something is so.
    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(30), "timed out: {what}");
            // SAFETY: the usual message loop.
            unsafe {
                let mut message = std::mem::zeroed();
                while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        println!("ok: {what}"); // The last one printed tells where a crash happened.
    }

    /// Compiles a rule list, reads it back from the store, and sees it keep a script from being
    /// asked for. Opens a window for some seconds.
    /// usage: cargo test -- --ignored content_rules_block_a_request
    #[test]
    fn a_swipe_leads_somewhere_once() {
        let start = std::time::Instant::now();
        let at = |ms: u64| start + std::time::Duration::from_millis(ms);
        let mut swipe = Swipe { last: start, way: 0, done: false };
        let went: Vec<_> = (1..20).filter_map(|part| swipe.moves(-40, at(part * 10))).collect();
        assert_eq!(went, [false], "fingers to the right are back, and once is enough");
        assert_eq!((0..5).filter_map(|part| swipe.moves(100, at(1000 + part * 10))).collect::<Vec<_>>(), [true]);
        assert_eq!((0..5).filter_map(|part| swipe.moves(30, at(2000 + part * 10))).count(), 0, "not far enough");
        assert_eq!((0..9).filter_map(|part| swipe.moves(if part % 2 == 0 { 200 } else { -200 }, at(3000 + part * 10))).count(), 0, "to and fro");
    }

    #[test]
    #[ignore]
    fn content_rules_block_a_request() {
        // Ending while WebKit runs hangs, so a failure stops the process where it stands.
        std::panic::set_hook(Box::new(|why| {
            eprintln!("{why}");
            std::process::abort();
        }));
        let folder = PathBuf::from(std::env::var_os("R3DBROWSER_WEBKIT").expect("dot-source env.ps1 first"));
        load(&folder).unwrap();
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::new(data.path());

        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a window of a class that Windows has ready, with a zero-terminated name.
        let window = unsafe {
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_CLIPCHILDREN;
            CreateWindowExW(0, class.as_ptr(), class.as_ptr(), style, 80, 80, 900, 700, null_mut(), null_mut(), null_mut(), null())
        };
        let size = RECT { left: 0, top: 0, right: 800, bottom: 600 };
        let view = Owned(wk!(WKViewCreate(size, engine.configuration.0, window)));
        let page = wk!(WKViewGetPage(view.0));
        wk!(WKViewSetIsInWindow(view.0, true));
        let (site, asked) = serve();
        let ads = || asked.lock().unwrap().iter().filter(|path| *path == "/ad.js").count();
        let go = |path: &str, title: &str| {
            let url = Owned(wk!(WKURLCreateWithUTF8CString(c_text(&format!("{site}{path}")).as_ptr())));
            wk!(WKPageLoadURL(page, url.0));
            until(&format!("{path} shows \"{title}\""), || text_of(Owned(wk!(WKPageCopyTitle(page))).0) == title);
        };

        go("/before", "With the ad");
        assert_eq!(ads(), 1, "without rules the script is asked for");

        let rules = engine.rules(&data.path().join("rules")).expect("this build of WebKit has content rule lists switched off");
        // A new name every time: Windows does not let a list that is in use be replaced.
        let name = format!("test-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
        let source = r#"[{"trigger":{"url-filter":"/ad\\.js"},"action":{"type":"block"}}]"#;
        // WebKit's answer: nothing yet, or the list if there is one.
        let answer = Rc::new(RefCell::new(None));
        let answered = || {
            let answer = answer.clone();
            move |list| drop(answer.replace(Some(list)))
        };
        rules.compile(&name, source.into(), answered());
        until("the rules are compiled", || answer.borrow().is_some());
        assert!(answer.take().unwrap().is_some(), "compiling failed");
        rules.lookup(&name, answered());
        until("they are found in the store again", || answer.borrow().is_some());
        let found = answer.take().unwrap().expect("the store does not find what it compiled");
        rules.lookup("no-such-list", answered());
        until("a list that is not there is not found", || answer.borrow().is_some());
        assert!(answer.take().unwrap().is_none());
        rules.set(&[found]);

        go("/after", "Without the ad");
        assert_eq!(ads(), 1, "with rules the script is not asked for");
        rules.set(&[]);
        go("/again", "With the ad");
        assert_eq!(ads(), 2, "nor are the rules in the way once they are taken out");
        println!("content_rules_block_a_request passed");
        std::process::exit(0); // WebKit does not let its thread, here the test's own, come to an end.
    }
}
