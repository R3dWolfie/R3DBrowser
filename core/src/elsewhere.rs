//! Services this browser does not serve, for which it offers another one: those whose films and music
//! are copy-protected in a way it has no licence for, and those that are there for calls.
use crate::settings::{Calls, Settings};

/// Why a page is better opened in another browser.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Why {
    /// It plays nothing here.
    Protected,
    /// It is for calls, and those are switched off.
    Calls,
}

/// The service a page belongs to, by its host. Not for pages of theirs that play nothing, such as
/// their help, nor for sites that one also uses without calling anyone.
pub fn service(settings: &Settings, uri: &str) -> Option<(&'static str, Why)> {
    const CALLS: &[(&str, &[&str])] = &[
        ("Google Meet", &["meet.google.com"]),
        ("Jitsi Meet", &["meet.jit.si", "8x8.vc"]),
        ("Whereby", &["whereby.com"]),
        ("Zoom", &["app.zoom.us"]),
        ("R3DVoice", &["voice.r3dwolfie.com"]),
    ];
    const SERVICES: &[(&str, &[&str])] = &[
        ("Netflix", &["netflix.com"]),
        ("Disney+", &["disneyplus.com"]),
        ("Prime Video", &["primevideo.com"]),
        ("Spotify", &["open.spotify.com"]),
        ("HBO Max", &["play.hbomax.com", "play.max.com"]),
        ("Hulu", &["hulu.com"]),
        ("Paramount+", &["paramountplus.com"]),
        ("Peacock", &["peacocktv.com"]),
        ("Apple TV", &["tv.apple.com"]),
        ("Crunchyroll", &["crunchyroll.com"]),
        ("DAZN", &["dazn.com"]),
        ("CANAL+", &["canalplus.com"]),
    ];
    let host = crate::address::host(uri);
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let find = |services: &[(&'static str, &[&str])]| services.iter().find(|(_, hosts)| hosts.contains(&host)).map(|(name, _)| *name);
    let calls = || find(CALLS).filter(|_| settings.calls == Calls::Off).map(|name| (name, Why::Calls));
    find(SERVICES).map(|name| (name, Why::Protected)).or_else(calls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_are_known_by_their_host() {
        for (uri, name) in [
            ("https://www.netflix.com/watch/80100172", Some("Netflix")),
            ("https://netflix.com", Some("Netflix")),
            ("https://open.spotify.com/album/x", Some("Spotify")),
            ("https://help.netflix.com/en", None),
            ("https://notnetflix.com/", None),
            ("https://netflix.com.evil.test/", None),
            ("https://news.test/?about=netflix.com", None),
            ("about:blank", None),
            ("", None),
        ] {
            assert_eq!(service(&Settings::default(), uri), name.map(|name| (name, Why::Protected)), "{uri}");
        }
        let meet = "https://meet.google.com/abc-defg-hij";
        assert_eq!(service(&Settings { calls: Calls::Off, ..Settings::default() }, meet), Some(("Google Meet", Why::Calls)));
        assert_eq!(service(&Settings { calls: Calls::CallSites, ..Settings::default() }, meet), None);
    }
}
