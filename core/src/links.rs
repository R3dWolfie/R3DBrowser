//! Links without the parts that only tell a site where a visitor came from, such as `utm_source` and `fbclid`.
//! Those that can be left out without a page missing them: the names that Firefox, Brave and ClearURLs know, but for
//! the ones that some site needs for something.
use crate::address::host;
use crate::settings::Settings;
use serde_json::json;

/// The switch in the settings.
pub const TITLE: &str = "Take tracking parts out of links";
pub const ABOUT: &str = "What a link says about where you came from, such as utm_source or fbclid, is left out when you open or copy it";

/// Everywhere. With a star at its end, all names that begin like it.
const NAMES: &[&str] = &[
    "utm_*", "fbclid", "gclid", "gclsrc", "gbraid", "wbraid", "dclid", "srsltid", "msclkid", "yclid", "ysclid", "twclid", "ttclid", "rdt_cid", "epik",
    "igshid", "li_fat_id", "mc_cid", "mc_eid", "mkt_tok", "_hsenc", "_hsmi", "__hssc", "__hstc", "__hsfp", "hsctatracking", "vero_id", "vero_conv",
    "oly_anon_id", "oly_enc_id", "ml_subscriber", "ml_subscriber_hash", "rb_clickid", "s_cid", "wickedid", "_openstat", "_branch_match_id", "__s",
];

/// Only on these sites and those below them, as others use such names for other things.
const ON_SITES: &[(&str, &[&str])] = &[
    ("youtube.com", &["si", "pp", "feature"]),
    ("youtu.be", &["si"]),
    ("spotify.com", &["si"]),
    ("instagram.com", &["igsh"]),
    ("facebook.com", &["mibextid", "__tn__", "__cft__*"]),
    ("tiktok.com", &["_t", "_r"]),
    ("reddit.com", &["share_id"]),
    ("linkedin.com", &["trk", "trackingid", "lipi"]),
];

/// An address with one of these in it is left alone: a way out of a newsletter needs to know whose it is, and what is
/// signed holds only as a whole.
const LEFT_ALONE: &[&str] = &["unsubscribe", "signature"];

/// `uri` as it is to be opened: without what follows a visitor, unless that is switched off.
pub fn clean(settings: &Settings, uri: &str) -> String {
    if settings.clean_links { cleaned(uri) } else { uri.into() }
}

fn cleaned(uri: &str) -> String {
    let (page, part) = uri.split_once('#').map_or((uri, None), |(page, part)| (page, Some(part)));
    let Some((page, query)) = page.split_once('?').filter(|_| !LEFT_ALONE.iter().any(|word| uri.to_lowercase().contains(word))) else { return uri.into() };
    let host = host(uri);
    if host.is_empty() {
        return uri.into();
    }
    let here = ON_SITES.iter().filter(|(site, _)| host.strip_suffix(site).is_some_and(|before| before.is_empty() || before.ends_with('.'))).flat_map(|(_, names)| *names);
    let names: Vec<&str> = NAMES.iter().chain(here).copied().collect();
    let follows = |piece: &&str| {
        let name = piece.split('=').next().unwrap_or_default().to_lowercase();
        names.iter().any(|one| one.strip_suffix('*').map_or(name == *one, |start| name.starts_with(start)))
    };
    let kept: Vec<&str> = query.split('&').filter(|piece| !follows(piece)).collect();
    if kept.len() == query.split('&').count() {
        return uri.into();
    }
    let query = if kept.is_empty() { String::new() } else { format!("?{}", kept.join("&")) };
    format!("{page}{query}{}", part.map(|part| format!("#{part}")).unwrap_or_default())
}

/// The same for the links in a page, as they are used. Nothing if it is switched off.
pub fn script(settings: &Settings) -> Option<String> {
    let lists = json!({ "names": NAMES, "sites": ON_SITES, "leftAlone": LEFT_ALONE });
    settings.clean_links.then(|| format!("{{ const LISTS = {lists};\n{} }}", include_str!("../../src/links.js")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pairs of an address and what is left of it, which the script gets too: see `src/links.rs`.
    #[test]
    fn what_follows_a_visitor_is_left_out() {
        let cases: Vec<(String, String)> = serde_json::from_str(include_str!("../../src/links-test.json")).unwrap();
        for (address, wanted) in cases {
            assert_eq!(cleaned(&address), wanted);
            assert_eq!(cleaned(&wanted), wanted, "nothing more goes the second time");
        }
        let all = "https://news.test/a?utm_source=x";
        assert_eq!(clean(&Settings::default(), all), "https://news.test/a", "it is on");
        let off = Settings { clean_links: false, ..Settings::default() };
        assert_eq!((clean(&off, all).as_str(), script(&off)), (all, None));
    }
}
