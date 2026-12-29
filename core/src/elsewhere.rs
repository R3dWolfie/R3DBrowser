//! Services whose films and music are copy-protected in a way this browser has no licence for.
//! They play nothing here, so the browser offers to open them in one that has it.

/// The service a page belongs to, by its host. Not for pages of theirs that play nothing, such as
/// their help.
pub fn service(uri: &str) -> Option<&'static str> {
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
    SERVICES.iter().find(|(_, hosts)| hosts.contains(&host)).map(|(name, _)| *name)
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
            assert_eq!(service(uri), name, "{uri}");
        }
    }
}
