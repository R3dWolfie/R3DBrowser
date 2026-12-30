//! What sites ask the user for, and what one was allowed or refused for good, as the settings list
//! it. The answers themselves are in `Settings::permissions`.
use crate::logins::origin;
use crate::settings::Settings;
use std::collections::BTreeMap;

/// What a site can be allowed for good: the name in the settings file, and the one people see.
pub const KINDS: &[(&str, &str)] = &[
    ("camera", "Camera"),
    ("microphone", "Microphone"),
    ("location", "Location"),
    ("notifications", "Notifications"),
    (POPUPS, "Pop-ups"),
    (crate::calls::KIND, "Calls"),
    (crate::autoplay::KIND, "Autoplay"),
    (FINGERPRINTING, "Fingerprinting"),
    (crate::dark::KIND, "Dark pages"),
];

/// A site may open windows without a click.
pub const POPUPS: &str = "popups";
/// A site is not kept from recognising this computer.
pub const FINGERPRINTING: &str = "fingerprinting";

/// "Camera allowed · Location blocked"
pub fn describe(site: &BTreeMap<String, bool>) -> String {
    let known = KINDS.iter().filter_map(|(kind, name)| Some((name, site.get(*kind)?)));
    // Dark pages are no wish of the site's to allow or block.
    let word = |name: &str, allow: bool| match (name == "Dark pages", allow) {
        (true, true) => "on",
        (true, false) => "off",
        (false, true) => "allowed",
        (false, false) => "blocked",
    };
    known.map(|(name, allow)| format!("{name} {}", word(name, *allow))).collect::<Vec<_>>().join(" · ")
}

/// The answer a site has for `kind`, if it was given one.
pub fn answer(settings: &Settings, origin: &str, kind: &str) -> Option<bool> {
    settings.permissions.get(origin)?.get(kind).copied()
}

/// Remembers an answer for a site, or with `None` forgets it. A site without answers is not kept.
pub fn set(settings: &mut Settings, origin: &str, kind: &str, answer: Option<bool>) {
    match answer {
        Some(answer) => {
            settings.permissions.entry(origin.into()).or_default().insert(kind.into(), answer);
        }
        None => {
            if let Some(site) = settings.permissions.get_mut(origin) {
                site.remove(kind);
                if site.is_empty() {
                    settings.permissions.remove(origin);
                }
            }
        }
    }
}

// ---- Asking ----

/// Something of the user's that a page wants to use, and may not without a yes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wish {
    CameraAndMicrophone,
    Camera,
    Microphone,
    Screen,
    Location,
    Notifications,
    Clipboard,
    ProtectedMedia,
    Cookies,
}

/// Over every question that a page has.
pub const HEADING: &str = "Permission Request";
pub const REMEMBER: &str = "Remember for this site";

impl Wish {
    /// What a page wants to record. With neither of the two it is the screen.
    pub fn capture(camera: bool, microphone: bool) -> Self {
        match (camera, microphone) {
            (true, true) => Self::CameraAndMicrophone,
            (true, false) => Self::Camera,
            (false, true) => Self::Microphone,
            (false, false) => Self::Screen,
        }
    }

    fn words(self) -> &'static str {
        match self {
            Self::CameraAndMicrophone => "use your camera and microphone",
            Self::Camera => "use your camera",
            Self::Microphone => "use your microphone",
            Self::Screen => "capture your screen",
            Self::Location => "know your location",
            Self::Notifications => "show notifications",
            Self::Clipboard => "read your clipboard",
            Self::ProtectedMedia => "play protected media",
            Self::Cookies => "use its cookies while embedded in another site",
        }
    }

    /// The names of its answers in the settings. None where the user is asked every time.
    fn kinds(self) -> &'static [&'static str] {
        match self {
            Self::CameraAndMicrophone => &["camera", "microphone"],
            Self::Camera => &["camera"],
            Self::Microphone => &["microphone"],
            Self::Location => &["location"],
            Self::Notifications => &["notifications"],
            Self::Screen | Self::Clipboard | Self::ProtectedMedia | Self::Cookies => &[],
        }
    }

    /// Whether remembering the answer is proposed.
    pub fn is_for_good(self) -> bool {
        self == Self::Notifications
    }
}

/// What becomes of a wish.
#[derive(PartialEq, Debug)]
pub enum Outcome {
    /// The user has answered this site before.
    Known(bool),
    /// The user is asked this. The answer can be remembered for the site, if there is one here.
    Ask { question: String, site: Option<String> },
}

/// What becomes of a wish of the page at `uri`. A private window neither uses nor adds to what is remembered.
pub fn consider(settings: &Settings, uri: &str, private: bool, wish: Wish) -> Outcome {
    let origin = origin(uri);
    let name = origin.clone().unwrap_or_else(|| "This page".into());
    let site = origin.filter(|_| !private && !wish.kinds().is_empty());
    match site.as_ref().and_then(|site| remembered(settings, site, wish)) {
        Some(allow) => Outcome::Known(allow),
        None => Outcome::Ask { question: format!("{name} wants to {}.", wish.words()), site },
    }
}

/// The answer the user gave this site earlier: "no" if anything the wish is made of is blocked,
/// "yes" if all of it is allowed, nothing if some of it was never decided.
fn remembered(settings: &Settings, origin: &str, wish: Wish) -> Option<bool> {
    let answers: Vec<Option<bool>> = wish.kinds().iter().map(|kind| answer(settings, origin, kind)).collect();
    if answers.contains(&Some(false)) {
        Some(false)
    } else {
        (!answers.is_empty() && answers.iter().all(|answer| *answer == Some(true))).then_some(true)
    }
}

/// Keeps the answer to a wish for a site.
pub fn remember(settings: &mut Settings, origin: &str, wish: Wish, allow: bool) {
    wish.kinds().iter().for_each(|kind| set(settings, origin, kind, Some(allow)));
}

// ---- What is in use ----

/// What a page listens to, watches or shows to someone right now.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct InUse {
    pub camera: bool,
    pub microphone: bool,
    pub screen: bool,
}

impl InUse {
    /// The icon on the tab. There is room for one: being seen counts for more than being heard.
    pub fn icon(self) -> Option<&'static str> {
        match self {
            Self { camera: true, .. } => Some("camera-web-symbolic"),
            Self { screen: true, .. } => Some("screen-shared-symbolic"),
            Self { microphone: true, .. } => Some("audio-input-microphone-symbolic"),
            _ => None,
        }
    }

    /// "Uses your camera and microphone". Empty if nothing is in use.
    pub fn words(self) -> String {
        let devices = match (self.camera, self.microphone) {
            (true, true) => "Uses your camera and microphone",
            (true, false) => "Uses your camera",
            (false, true) => "Uses your microphone",
            (false, false) => return if self.screen { "Captures your screen".into() } else { String::new() },
        };
        if self.screen { format!("{devices}, and captures your screen") } else { devices.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_use_has_an_icon_and_words() {
        let of = |camera, microphone, screen| {
            let one = InUse { camera, microphone, screen };
            (one.icon().unwrap_or_default(), one.words())
        };
        assert_eq!(of(false, false, false), ("", String::new()));
        assert_eq!(of(true, false, false), ("camera-web-symbolic", "Uses your camera".into()));
        assert_eq!(of(false, true, false), ("audio-input-microphone-symbolic", "Uses your microphone".into()));
        assert_eq!(of(true, true, false), ("camera-web-symbolic", "Uses your camera and microphone".into()));
        assert_eq!(of(false, false, true), ("screen-shared-symbolic", "Captures your screen".into()));
        assert_eq!(of(false, true, true), ("screen-shared-symbolic", "Uses your microphone, and captures your screen".into()));
    }

    #[test]
    fn a_wish_is_known_or_asked_about() {
        let mut settings = Settings::default();
        remember(&mut settings, "https://meet.test", Wish::Camera, true);
        remember(&mut settings, "https://meet.test", Wish::Location, false);
        let known = |wish| match consider(&settings, "https://meet.test/room?a=1", false, wish) {
            Outcome::Known(allow) => Some(allow),
            Outcome::Ask { .. } => None,
        };
        assert_eq!(known(Wish::Camera), Some(true));
        assert_eq!(known(Wish::Location), Some(false));
        assert_eq!(known(Wish::Microphone), None);
        assert_eq!(known(Wish::CameraAndMicrophone), None, "the microphone was never allowed");
        for every_time in [Wish::Screen, Wish::Clipboard, Wish::ProtectedMedia, Wish::Cookies] {
            let Outcome::Ask { site, .. } = consider(&settings, "https://meet.test/", false, every_time) else { panic!("{every_time:?}") };
            assert_eq!(site, None, "{every_time:?} is asked for every time");
        }
        let ask = |uri, private, wish| consider(&settings, uri, private, wish);
        let question = |text: &str, site: Option<&str>| Outcome::Ask { question: text.into(), site: site.map(Into::into) };
        assert_eq!(ask("https://other.test/a", false, Wish::Camera), question("https://other.test wants to use your camera.", Some("https://other.test")));
        assert_eq!(ask("http://meet.test/", false, Wish::Camera), question("http://meet.test wants to use your camera.", Some("http://meet.test")), "another origin");
        assert_eq!(ask("https://meet.test/", true, Wish::Camera), question("https://meet.test wants to use your camera.", None), "a private window");
        assert_eq!(ask("about:blank", false, Wish::Notifications), question("This page wants to show notifications.", None));
        assert_eq!(describe(&settings.permissions["https://meet.test"]), "Camera allowed · Location blocked");
        // Refused together, each is refused alone.
        remember(&mut settings, "https://meet.test", Wish::capture(true, true), false);
        assert_eq!(consider(&settings, "https://meet.test/", false, Wish::Microphone), Outcome::Known(false));
        assert_eq!([Wish::capture(true, false), Wish::capture(false, true), Wish::capture(false, false)], [Wish::Camera, Wish::Microphone, Wish::Screen]);
    }

    #[test]
    fn answers_are_kept_listed_and_forgotten() {
        let mut settings = Settings::default();
        set(&mut settings, "https://meet.test", "camera", Some(true));
        set(&mut settings, "https://meet.test", "location", Some(false));
        set(&mut settings, "https://meet.test", "dark", Some(false));
        assert_eq!(describe(&settings.permissions["https://meet.test"]), "Camera allowed · Location blocked · Dark pages off");
        assert_eq!(answer(&settings, "https://meet.test", "camera"), Some(true));
        assert_eq!(answer(&settings, "https://meet.test", POPUPS), None);
        assert_eq!(answer(&settings, "http://meet.test", "camera"), None, "another origin");
        for kind in ["camera", "location", "dark", "never given"] {
            set(&mut settings, "https://meet.test", kind, None);
        }
        assert!(settings.permissions.is_empty());
    }
}
