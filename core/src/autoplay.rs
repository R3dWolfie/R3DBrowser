//! Whether a page may start video and sound by itself: the setting, and what was chosen for a site.
use crate::logins::origin;
use crate::settings::{Autoplay, Settings};

/// The name of a site's own answer in `Settings::permissions`.
pub const KIND: &str = "autoplay";

/// What holds for a page at `uri`: the site's own answer, or else the setting. A private window
/// does not use what is remembered for sites.
pub fn policy(settings: &Settings, uri: &str, private: bool) -> Autoplay {
    let origin = origin(uri).filter(|_| !private);
    let site = origin.and_then(|origin| settings.permissions.get(&origin)?.get(KIND).copied());
    match site {
        Some(true) => Autoplay::Allow,
        // Blocked for this site while the setting allows everything: as the default does.
        Some(false) if settings.autoplay == Autoplay::Allow => Autoplay::BlockAudio,
        _ => settings.autoplay,
    }
}

/// Remembers whether the site at `uri` may play by itself. An answer that says what the setting
/// says already is not kept.
pub fn set_site(settings: &mut Settings, uri: &str, allow: bool) {
    let Some(origin) = origin(uri) else { return };
    if allow == (settings.autoplay == Autoplay::Allow) {
        if let Some(site) = settings.permissions.get_mut(&origin) {
            site.remove(KIND);
            if site.is_empty() {
                settings.permissions.remove(&origin);
            }
        }
    } else {
        settings.permissions.entry(origin).or_default().insert(KIND.into(), allow);
    }
}
