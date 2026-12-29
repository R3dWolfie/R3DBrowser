//! What people type in the address bar, and names for downloads.
use std::path::{Path, PathBuf};

pub fn host(uri: &str) -> String {
    let uri = glib::Uri::parse(uri, glib::UriFlags::NONE).ok();
    uri.filter(|u| u.scheme().starts_with("http")).and_then(|u| u.host()).unwrap_or_default().to_lowercase()
}

/// Turns address bar text into something to load: an address if it looks like one, else a search.
pub fn to_uri(text: &str, search: &str) -> Option<String> {
    address(text).or_else(|| (!text.trim().is_empty()).then(|| search_uri(text, search)))
}

/// The address to search for `text` with the engine whose template is `search`.
pub fn search_uri(text: &str, search: &str) -> String {
    search.replace("%s", &glib::Uri::escape_string(text.trim(), None, false))
}

/// The address `text` stands for, if it looks like one rather than like words to search for.
pub fn address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    if ["http://", "https://", "file://", "about:"].iter().any(|s| lower.starts_with(s)) {
        return Some(text.into());
    }
    let authority = lower.split(['/', '?', '#']).next().unwrap_or_default();
    let name = authority.rsplit_once(':').map_or(authority, |(name, port)| {
        if port.parse::<u16>().is_ok() { name } else { authority }
    });
    let is_ip = name.parse::<std::net::Ipv4Addr>().is_ok() || name.starts_with('[');
    if text.contains(char::is_whitespace) {
        return None;
    }
    if name == "localhost" || is_ip {
        return Some(format!("http://{text}"));
    }
    let top = name.rsplit('.').next().unwrap_or_default();
    let is_domain = name.contains('.')
        && !name.starts_with('.')
        && top.len() > 1
        && top.chars().all(|c| c.is_alphabetic() || c == '-' || top.starts_with("xn--"))
        && !name.contains([':', '@', '(']);
    is_domain.then(|| format!("https://{text}"))
}

/// The last component of a file name a site suggested, without the characters that can make it
/// read as something else: control characters, and the invisible ones that reorder text, with
/// which "exe.pdf" hides in front of a real ".exe".
pub fn safe_name(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control() || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    let name: String = name.chars().filter(|c| !hidden(*c)).collect();
    let name = Path::new(name.trim()).file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name.is_empty() { "download".into() } else { name.into() }
}

/// A path in `folder` that does not exist yet, named after the safe form of `name`.
pub fn free_path(folder: &Path, name: &str) -> PathBuf {
    let name = safe_name(name);
    let name = name.as_str();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    (0..)
        .map(|i| folder.join(if i == 0 { name.into() } else { format!("{stem} ({i}){extension}") }))
        .find(|p| !p.exists())
        .expect("infinite iterator")
}

/// The host in what someone typed: `https://Mail.Example.com/inbox` or `mail.example.com`.
pub fn host_of(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let rest = text.split_once("://").map_or(text.as_str(), |(_, rest)| rest);
    let host = rest.split(['/', '?', '#', ':']).next().unwrap_or_default();
    let valid = host.contains('.') || host == "localhost";
    let valid = valid && host.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '-'));
    valid.then(|| host.to_string())
}

/// A homepage as typed: empty for the new tab page, or an address, with `https://` if it has none.
pub fn homepage_address(text: &str) -> Option<String> {
    let text = text.trim();
    let lower = text.to_lowercase();
    if text.is_empty() || ["http://", "https://", "file://", "about:"].iter().any(|s| lower.starts_with(s)) {
        return (!text.contains(char::is_whitespace)).then(|| text.to_string());
    }
    host_of(text).map(|_| format!("https://{text}"))
}

/// Whether a cookie for `domain` (as cookies write it: `.example.com`) belongs to one of the hosts.
pub fn cookie_of(domain: &str, hosts: &std::collections::BTreeSet<String>) -> bool {
    let domain = domain.trim_start_matches('.');
    hosts.iter().any(|host| host == domain || host.strip_suffix(domain).is_some_and(|h| h.ends_with('.')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SEARCH_ENGINES;

    #[test]
    fn address_bar() {
        for (text, uri) in [
            ("example.com", "https://example.com"),
            ("example.com:8443/a?b=c d", "https://duckduckgo.com/?q=example.com%3A8443%2Fa%3Fb%3Dc%20d"),
            ("example.com:8443/a", "https://example.com:8443/a"),
            ("localhost:3000", "http://localhost:3000"),
            ("127.0.0.1/x", "http://127.0.0.1/x"),
            ("HTTPS://Example.com", "HTTPS://Example.com"),
            ("rust lang", "https://duckduckgo.com/?q=rust%20lang"),
            ("3.14", "https://duckduckgo.com/?q=3.14"),
            ("me@example.com", "https://duckduckgo.com/?q=me%40example.com"),
            ("javascript:alert(1)", "https://duckduckgo.com/?q=javascript%3Aalert%281%29"),
        ] {
            assert_eq!(to_uri(text, SEARCH_ENGINES[0].1).as_deref(), Some(uri), "{text}");
        }
        assert_eq!(to_uri("  ", ""), None);
    }

    #[test]
    fn downloads_stay_in_their_folder_and_never_overwrite() {
        let dir = crate::testing::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        assert_eq!(free_path(dir.path(), "a.txt"), dir.path().join("a (1).txt"));
        assert_eq!(free_path(dir.path(), "../../.bashrc"), dir.path().join(".bashrc"));
        assert_eq!(free_path(dir.path(), ".."), dir.path().join("download"));
        // "invoice\u{202e}fdp.exe" would be shown as "invoiceexe.pdf".
        assert_eq!(safe_name("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_name("a\u{2066}b\u{2069}\u{200f}\n\t.txt\u{0}"), "ab.txt");
        assert_eq!(safe_name("\u{202e}\u{200b}"), "download");
        assert_eq!(safe_name("Größe 日本.pdf"), "Größe 日本.pdf");
    }

    #[test]
    fn typed_sites_and_homepages() {
        for (typed, host) in [
            ("mail.example.com", Some("mail.example.com")),
            (" https://Mail.Example.com:8443/inbox?x=1 ", Some("mail.example.com")),
            ("localhost:3000", Some("localhost")),
            ("exam ple.com", None),
            ("example", None),
            (".example.com", None),
            ("", None),
        ] {
            assert_eq!(host_of(typed).as_deref(), host, "{typed}");
        }
        for (typed, address) in [
            ("", Some("")),
            ("example.com/start", Some("https://example.com/start")),
            ("http://localhost:3000/", Some("http://localhost:3000/")),
            ("about:blank", Some("about:blank")),
            ("two words", None),
            ("https://a.test/two words", None),
        ] {
            assert_eq!(homepage_address(typed).as_deref(), address, "{typed}");
        }
    }
}
