//! What a site was allowed or refused for good, as the settings list it. The answers themselves
//! are in `Settings::permissions`.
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
pub fn answer(settings: &crate::settings::Settings, origin: &str, kind: &str) -> Option<bool> {
    settings.permissions.get(origin)?.get(kind).copied()
}

/// Remembers an answer for a site, or with `None` forgets it. A site without answers is not kept.
pub fn set(settings: &mut crate::settings::Settings, origin: &str, kind: &str, answer: Option<bool>) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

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
