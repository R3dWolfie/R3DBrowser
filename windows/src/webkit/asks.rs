//! What pages ask the user for, as WebKit hands it on: the camera and the microphone, where this
//! computer is, and notices. And the other ends of the last two, which WebKit has none of on
//! Windows: who finds the place, and who shows the notices, says each by a function given here.
use super::*;
use r3dbrowser_core::permissions::{InUse, Wish};

// ---- The questions ----

/// A screen or a window, by its number in Windows: that of its `HMONITOR` or its `HWND`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Display {
    pub number: u64,
    pub window: bool,
}

#[derive(PartialEq)]
enum Said {
    No,
    Yes,
    /// Yes to this one.
    Share(Display),
}

/// A page wants something that it may only have if the user says so. Dropped without an answer, it
/// may not.
pub struct Asked {
    pub wish: Wish,
    answer: Option<Box<dyn FnOnce(Said)>>,
}

impl Asked {
    pub fn answer(self, allow: bool) {
        self.say(if allow { Said::Yes } else { Said::No });
    }

    /// For a page that wants to record the screen.
    pub fn share(self, display: Display) {
        self.say(Said::Share(display));
    }

    fn say(mut self, what: Said) {
        if let Some(answer) = self.answer.take() {
            answer(what);
        }
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            answer(Said::No);
        }
    }
}

fn hand_on(info: Info, wish: Wish, answer: impl FnOnce(bool) + 'static) {
    hand_on_choice(info, wish, move |said| answer(said == Said::Yes));
}

fn hand_on_choice(info: Info, wish: Wish, answer: impl FnOnce(Said) + 'static) {
    let asked = Asked { wish, answer: Some(Box::new(answer)) };
    if let Some(tab) = tab(info) {
        tab.asks(asked);
    }
}

pub(super) extern "C" fn location(_: Ref, _: Ref, _: Ref, request: Ref, info: Info) {
    let request = Owned::also(request);
    hand_on(info, Wish::Location, move |allow| {
        if allow { wk!(WKGeolocationPermissionRequestAllow(request.get())) } else { wk!(WKGeolocationPermissionRequestDeny(request.get())) }
    });
}

pub(super) extern "C" fn notifications(_: Ref, _: Ref, request: Ref, info: Info) {
    let request = Owned::also(request);
    hand_on(info, Wish::Notifications, move |allow| {
        if allow { wk!(WKNotificationPermissionRequestAllow(request.get())) } else { wk!(WKNotificationPermissionRequestDeny(request.get())) }
    });
}

/// Never called by a WebKit that was built without cameras and microphones.
pub(super) extern "C" fn capture(_: Ref, _: Ref, _: Ref, _: Ref, request: Ref, info: Info) {
    const DENIED: u32 = 5; // kWKPermissionDenied
    let screen = wk!(WKUserMediaPermissionRequestRequiresDisplayCapture(request));
    let camera = !screen && wk!(WKUserMediaPermissionRequestRequiresCameraCapture(request));
    let microphone = !screen && wk!(WKUserMediaPermissionRequestRequiresMicrophoneCapture(request));
    let request = Owned::also(request);
    if screen {
        return hand_on_choice(info, Wish::Screen, move |said| match said {
            Said::Share(display) => wk!(WKUserMediaPermissionRequestAllowDisplay(request.get(), display.number, display.window)),
            _ => wk!(WKUserMediaPermissionRequestDeny(request.get(), DENIED)),
        });
    }
    hand_on(info, Wish::capture(camera, microphone), move |allow| {
        if !allow {
            return wk!(WKUserMediaPermissionRequestDeny(request.get(), DENIED));
        }
        // The devices that fit best are the first ones, as on Linux.
        let first = |list: Owned| {
            let any = wk!(WKArrayGetSize(list.0)) > 0;
            if any { Owned::also(wk!(WKArrayGetItemAtIndex(list.0, 0))) } else { string("") }
        };
        let audio = first(Owned(wk!(WKUserMediaPermissionRequestAudioDeviceUIDs(request.get()))));
        let video = first(Owned(wk!(WKUserMediaPermissionRequestVideoDeviceUIDs(request.get()))));
        wk!(WKUserMediaPermissionRequestAllow(request.get(), audio.0, video.0));
    });
}

/// What a page embeds from another site wants the cookies it has as a site of its own.
pub(super) extern "C" fn cookies(_: Ref, _: Ref, _: Ref, _: Ref, listener: Ref, info: Info) {
    let listener = Owned::also(listener);
    hand_on(info, Wish::Cookies, move |allow| wk!(WKPageRequestStorageAccessConfirmResultListenerCall(listener.get(), allow)));
}

/// `navigator.permissions.query`: the user would be asked. WebKit itself knows better where a page
/// was answered already. The same on Linux, where a page would else hear that nobody knows such a thing.
pub(super) extern "C" fn state(_: Ref, _: Ref, answer: Ref) {
    wk!(WKQueryPermissionResultCallbackCompleteWithPrompt(answer));
}

// ---- What is in use ----

impl View {
    /// What the page listens to, watches or shows to someone right now.
    pub fn in_use(&self) -> InUse {
        let state = wk!(WKPageGetMediaState(self.page));
        // kWKMediaHasActiveAudioCaptureDevice and the like, each with the one for a device that is muted.
        let has = |devices: u32| state & devices != 0;
        InUse { microphone: has(1 << 2 | 1 << 4), camera: has(1 << 3 | 1 << 5), screen: has(1 << 6 | 1 << 7 | 1 << 8 | 1 << 9) }
    }

    /// What ends that at once, unless this WebKit is one from before our patch `0060`. The page hears of
    /// it as of a device that was pulled out, and has to ask again.
    pub fn stops_capture(&self) -> Option<impl Fn() + use<>> {
        let (stop, id) = (newer().stop_capture?, self.id);
        Some(move || {
            if let Some(view) = View::by_id(id) {
                // SAFETY: the page is there as long as its view.
                unsafe { stop(view.page) };
            }
        })
    }
}

/// WebKit goes on saying that a page uses a device until three seconds after it began, so that nobody
/// uses one unseen, and does not say when that is over. So it is asked again.
pub(super) fn look_again(info: Info) {
    if View::by_id(info.addr()).is_some_and(|view| view.captures()) {
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(3500), move || changed(std::ptr::without_provenance(info.addr())));
    }
}

// ---- Where this computer is ----

/// `WKGeolocationProviderV1`.
#[repr(C)]
struct Place {
    version: c_int,
    info: Info,
    start: extern "C" fn(Ref, Info),
    stop: extern "C" fn(Ref, Info),
    set_precise: extern "C" fn(Ref, bool, Info),
}

/// Where this computer was at a time, in seconds since 1970. Lengths are in metres, `heading` in
/// degrees from north, and `speed` in metres a second.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Position {
    pub at: f64,
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    pub heading: Option<f64>,
    pub speed: Option<f64>,
}

/// One for each pool of processes: whether any of its pages watches, and as exactly as possible.
#[derive(Clone, Copy, PartialEq, Default)]
struct Watching {
    on: bool,
    precise: bool,
}

type Watched = Rc<dyn Fn(Option<bool>)>;

thread_local! {
    static WATCHING: RefCell<HashMap<Ref, Watching>> = RefCell::default();
    static WATCHED: RefCell<Option<Watched>> = const { RefCell::new(None) };
}

/// What is done when the first page that may know it wants to know where this computer is, with
/// whether as exactly as possible, when that changes, and with `None` when no page does any more.
pub fn on_watched(act: impl Fn(Option<bool>) + 'static) {
    WATCHED.set(Some(Rc::new(act)));
}

/// Whether any page watches, and as exactly as possible.
pub fn watched() -> Option<bool> {
    WATCHING.with_borrow(|all| all.values().filter(|one| one.on).map(|one| one.precise).reduce(|one, other| one || other))
}

fn watch(manager: Ref, change: impl FnOnce(&mut Watching)) {
    let before = watched();
    WATCHING.with_borrow_mut(|all| change(all.entry(manager).or_default()));
    let now = watched();
    if now != before && let Some(act) = WATCHED.with_borrow(Clone::clone) {
        act(now);
    }
}

extern "C" fn start(manager: Ref, _: Info) {
    watch(manager, |one| one.on = true);
}

extern "C" fn stop(manager: Ref, _: Info) {
    watch(manager, |one| one.on = false);
}

extern "C" fn set_precise(manager: Ref, precise: bool, _: Info) {
    watch(manager, |one| one.precise = precise);
}

/// Tells the pages that watch where this computer is, or with `None` that nobody can say.
pub fn located(position: Option<Position>) {
    let watching: Vec<Ref> = WATCHING.with_borrow(|all| all.iter().filter(|one| one.1.on).map(|one| *one.0).collect());
    for manager in watching {
        let Some(at) = position else {
            wk!(WKGeolocationManagerProviderDidFailToDeterminePosition(manager));
            continue;
        };
        let has = |value: Option<f64>| (value.is_some(), value.unwrap_or_default());
        let ((a, altitude), (b, accuracy), (c, heading), (d, speed)) = (has(at.altitude), has(at.altitude_accuracy), has(at.heading), has(at.speed));
        let position = Owned(wk!(WKGeolocationPositionCreate_b(at.at, at.latitude, at.longitude, at.accuracy, a, altitude, b, accuracy, c, heading, d, speed)));
        wk!(WKGeolocationManagerProviderDidChangePosition(manager, position.0));
    }
}

// ---- Notices ----

/// `WKNotificationProviderV0`.
#[repr(C)]
struct Notices {
    version: c_int,
    info: Info,
    show: extern "C" fn(Ref, Ref, Info),
    cancel: extern "C" fn(Ref, Info),
    /// The page has no use for it any more. It stays where it is, as on Linux.
    did_destroy: Unused,
    add_manager: Unused,
    remove_manager: Unused,
    permissions: Unused,
    clear: extern "C" fn(Ref, Info),
}

/// A notice that a site wants shown.
pub struct Notice {
    pub id: u64,
    /// The page that wants it, or none for a site's worker, which has no page.
    pub page: Option<usize>,
    pub site: String,
    pub title: String,
    pub text: String,
    /// Another one of the site with the same tag takes its place, if it has one.
    pub tag: String,
    manager: Owned,
}

impl Notice {
    /// The page hears that it is there, that the user clicked on it, or that it is gone.
    pub fn shown(&self) {
        wk!(WKNotificationManagerProviderDidShowNotification(self.manager.0, self.id));
    }

    pub fn clicked(&self) {
        wk!(WKNotificationManagerProviderDidClickNotification(self.manager.0, self.id));
    }

    pub fn closed(&self) {
        let gone = Owned(wk!(WKMutableArrayCreate()));
        let id = Owned(wk!(WKUInt64Create(self.id)));
        wk!(WKArrayAppendItem(gone.0, id.0));
        wk!(WKNotificationManagerProviderDidCloseNotifications(self.manager.0, gone.0));
    }
}

/// What to do about notices.
pub enum Wanted {
    Show(Notice),
    /// The page takes the one with this number back, or has gone itself.
    Withdraw(u64),
}

thread_local!(static NOTICED: RefCell<Option<Rc<dyn Fn(Wanted)>>> = const { RefCell::new(None) });

/// What is done with what pages have to say about notices.
pub fn on_notice(act: impl Fn(Wanted) + 'static) {
    NOTICED.set(Some(Rc::new(act)));
}

fn noticed(wanted: Wanted) {
    if let Some(act) = NOTICED.with_borrow(Clone::clone) {
        act(wanted);
    }
}

/// `info` is the manager that this came from.
extern "C" fn show(page: Ref, notice: Ref, info: Info) {
    let page = PAGES.with_borrow(|pages| pages.get(&page).copied());
    let origin = wk!(WKNotificationGetSecurityOrigin(notice));
    noticed(Wanted::Show(Notice {
        id: wk!(WKNotificationGetID(notice)),
        page,
        site: text_of(Owned(wk!(WKSecurityOriginCopyToString(origin))).0),
        title: text_of(Owned(wk!(WKNotificationCopyTitle(notice))).0),
        text: text_of(Owned(wk!(WKNotificationCopyBody(notice))).0),
        tag: text_of(Owned(wk!(WKNotificationCopyTag(notice))).0),
        manager: Owned::also(info),
    }));
}

extern "C" fn cancel(notice: Ref, _: Info) {
    noticed(Wanted::Withdraw(wk!(WKNotificationGetID(notice))));
}

extern "C" fn clear(notices: Ref, _: Info) {
    let count = if notices.is_null() { 0 } else { wk!(WKArrayGetSize(notices)) };
    for at in 0..count {
        let id = wk!(WKArrayGetItemAtIndex(notices, at));
        noticed(Wanted::Withdraw(wk!(WKUInt64GetValue(id))));
    }
}

fn show_notices_of(manager: Ref) {
    let provider = Notices { version: 0, info: manager, show, cancel, did_destroy: null(), add_manager: null(), remove_manager: null(), permissions: null(), clear };
    wk!(WKNotificationManagerSetProvider(manager, &raw const provider as *const c_void));
}

/// Has the pages of a pool of processes come here with these.
pub(super) fn serve(context: Ref) {
    let place = Place { version: 1, info: null(), start, stop, set_precise };
    let manager = wk!(WKContextGetGeolocationManager(context));
    wk!(WKGeolocationManagerSetProvider(manager, &raw const place as *const c_void));
    show_notices_of(wk!(WKContextGetNotificationManager(context)));
    // The workers of sites have one for all pools. Without our patch `0061` they show nothing.
    show_notices_of(wk!(WKNotificationManagerGetSharedServiceWorkerNotificationManager()));
}

#[cfg(test)]
impl Engine {
    /// Has pages find cameras and microphones that WebKit makes up, whatever this computer has.
    pub fn pretend_devices(&self) {
        wk!(WKPreferencesSetBoolValueForKeyForTesting(self.preferences.0, true, string("MockCaptureDevicesEnabled").0));
    }
}

#[cfg(test)]
impl View {
    /// Runs the body of a function in the page's own world, as if the user had clicked for it.
    pub fn run_as_clicked(&self, body: &str) {
        let done = Box::into_raw(Box::new(Box::new(|_| {}) as Called)).cast();
        let named = Owned(wk!(WKMutableDictionaryCreate()));
        wk!(WKPageCallAsyncJavaScript(self.page, string(body).0, named.0, null(), done, called));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn providers_match_the_headers() {
        let word = size_of::<usize>();
        assert_eq!((offset_of!(Place, set_precise), size_of::<Place>()), (4 * word, 5 * word));
        assert_eq!((offset_of!(Notices, show), offset_of!(Notices, clear), size_of::<Notices>()), (2 * word, 8 * word, 9 * word));
    }

    #[test]
    fn the_place_is_looked_for_while_a_page_watches() {
        let heard: Rc<RefCell<Vec<Option<bool>>>> = Rc::default();
        let hears = heard.clone();
        on_watched(move |watched| hears.borrow_mut().push(watched));
        let (one, two): (Ref, Ref) = (std::ptr::without_provenance(1), std::ptr::without_provenance(2));
        set_precise(one, false, null()); // As WebKit does before it starts.
        assert!(heard.borrow().is_empty());
        start(one, null());
        set_precise(two, true, null());
        start(two, null());
        stop(two, null());
        stop(one, null());
        assert_eq!(*heard.borrow(), [Some(false), Some(true), Some(false), None]);
    }
}
