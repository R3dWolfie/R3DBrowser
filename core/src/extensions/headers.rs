//! Headers that extensions set on the pages that open, such as one that signs in. WebKit's filters
//! cannot change requests, so loads that start here carry them from the beginning, and a page that
//! asked for another one without them is asked for again.
//!
//! A redirect keeps a request's headers, also to another site. Each one is checked before it is
//! followed, or a site could be sent what was meant for another.
//!
//! Which headers go where is decided here. How a request gets them is each version's own.
use super::*;

pub type Headers = Vec<(String, String)>;

fn each<H: Host>(app: &H, private: bool, mut visit: impl FnMut(&Runtime<H>, &rules::Header)) {
    for rt in app.extensions().running() {
        if private && !(rt.works_in_private() && app.settings().private_extensions.contains(&rt.id)) {
            continue;
        }
        for header in rt.headers.iter().chain(&*rt.dynamic.headers.borrow()) {
            visit(&rt, header);
        }
    }
}

/// Whether any extension sets headers in this kind of window.
pub fn any<H: Host>(app: &H, private: bool) -> bool {
    let mut any = false;
    each(app, private, |_, _| any = true);
    any
}

/// The headers for a page at `uri`.
pub fn wanted<H: Host>(app: &H, private: bool, uri: &str) -> Headers {
    let mut found = Headers::new();
    each(app, private, |rt, header| {
        if rt.allows(uri) && header.address.is_match(uri) && !found.iter().any(|(name, _)| *name == header.name) {
            found.push((header.name.clone(), header.value.clone()));
        }
    });
    found
}

/// Which of the headers that extensions set a request has. `sent` finds one of its headers.
pub fn present<H: Host>(app: &H, private: bool, sent: impl Fn(&str) -> Option<String>) -> Headers {
    let mut found = Headers::new();
    each(app, private, |_, header| {
        if !found.iter().any(|(name, _)| *name == header.name)
            && let Some(value) = sent(&header.name)
        {
            found.push((header.name.clone(), value));
        }
    });
    found
}
