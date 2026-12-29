//! Kagi's Universal Summarizer: the address that summarizes a page, and which pages Kagi can
//! reach to read. No GTK widgets here.
//!
//! The summarizer is a page of kagi.com that takes the address to summarize in its own: no
//! extension and none of Kagi's paid interfaces. It answers people signed in to Kagi and sends
//! everybody else to its sign-in page first.
use std::net::{Ipv4Addr, Ipv6Addr};
use url::{Host, Url};

const SUMMARIZER: &str = "https://kagi.com/summarizer/";

/// Where the summarizer is. Tests point it at a page of their own; a released build never
/// listens to that.
fn summarizer() -> String {
    if cfg!(debug_assertions)
        && let Ok(stand_in) = std::env::var("R3DBROWSER_SUMMARIZER")
    {
        return stand_in;
    }
    SUMMARIZER.into()
}

/// Names that only mean something inside a home or an office.
const INNER: &[&str] = &["localhost", "local", "localdomain", "internal", "intranet", "lan", "home", "corp", "arpa", "test", "invalid", "onion"];

fn public_v4(address: Ipv4Addr) -> bool {
    let shared = address.octets()[0] == 100 && address.octets()[1] & 0xc0 == 64; // 100.64.0.0/10, a carrier's own
    !(address.is_private() || address.is_loopback() || address.is_link_local() || address.is_unspecified() || address.is_broadcast() || address.is_multicast() || shared)
}

fn public_v6(address: Ipv6Addr) -> bool {
    if let Some(inner) = address.to_ipv4_mapped() {
        return public_v4(inner);
    }
    let first = address.segments()[0];
    // fc00::/7 is for use inside a site, fe80::/10 for one link.
    !(address.is_loopback() || address.is_unspecified() || address.is_multicast() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80)
}

/// Whether Kagi's servers could fetch this page: a web address on a host that the whole
/// internet knows. Not this computer, an address or name of the local network, a file, or one
/// of the browser's own pages. Nor an address with a password in it, which is not Kagi's to see.
pub fn public(address: &str) -> bool {
    let Ok(url) = Url::parse(address) else { return false };
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            let last = name.rsplit('.').next().unwrap_or_default();
            // A summary of a summary is no use.
            let itself = name == "kagi.com" && url.path().starts_with("/summarizer");
            name.contains('.') && !INNER.contains(&last) && !itself
        }
        Some(Host::Ipv4(address)) => public_v4(address),
        Some(Host::Ipv6(address)) => public_v6(address),
        None => false,
    }
}

/// The address of Kagi's summary of a page: a few paragraphs, or its key moments as a list.
/// None for a page Kagi cannot reach.
pub fn address(page: &str, key_moments: bool) -> Option<String> {
    if !public(page) {
        return None;
    }
    let kind = if key_moments { "takeaway" } else { "summary" };
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("url", page).append_pair("summary", kind).finish();
    Some(format!("{}?{query}", summarizer()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_the_whole_internet_can_reach_are_summarized() {
        for page in [
            "https://example.org/a?b=c#d",
            "http://news.example.co.uk/",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://93.184.216.34/",
            "https://[2606:2800:220:1:248:1893:25c8:1946]/",
            "https://kagi.com/search?q=wolves",
            "https://EXAMPLE.org./",
        ] {
            assert!(public(page), "{page}");
        }
        for page in [
            "",
            "about:blank",
            "file:///home/wolf/notes.html",
            "r3d://settings",
            "webkit-extension://abc/page.html",
            "data:text/html,hello",
            "ftp://example.org/",
            "http://localhost:8080/",
            "http://app.localhost/",
            "http://printer/",
            "http://nas.local/",
            "http://router.lan/",
            "http://wiki.internal/",
            "http://127.0.0.1:3000/",
            "http://10.1.2.3/",
            "http://172.16.0.9/",
            "http://192.168.1.1/",
            "http://169.254.10.10/",
            "http://100.64.0.1/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[fd12:3456::1]/",
            "http://[fe80::1]/",
            "http://[::ffff:192.168.1.1]/",
            "https://wolf:secret@example.org/",
            "https://kagi.com/summarizer/?url=https%3A%2F%2Fexample.org%2F",
        ] {
            assert!(!public(page), "{page}");
            assert_eq!(address(page, false), None, "{page}");
        }
    }

    #[test]
    fn the_address_carries_the_page_whole() {
        assert_eq!(
            address("https://example.org/a b?x=1&y=2#part", false).as_deref(),
            Some("https://kagi.com/summarizer/?url=https%3A%2F%2Fexample.org%2Fa+b%3Fx%3D1%26y%3D2%23part&summary=summary")
        );
        let moments = address("https://www.youtube.com/watch?v=dQw4w9WgXcQ", true).unwrap();
        assert_eq!(moments, "https://kagi.com/summarizer/?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DdQw4w9WgXcQ&summary=takeaway");
        // What Kagi reads back out is the page's address, to the letter.
        let url = Url::parse(&moments).unwrap();
        let read: Vec<_> = url.query_pairs().collect();
        assert_eq!(read[0].1, "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    }
}
