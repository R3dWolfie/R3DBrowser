//! Headers that extensions set on the pages that open, such as one that signs in. WebKit's filters
//! cannot change requests, so loads that start here carry them from the beginning, and a page that
//! asked for another one without them is asked for again.
//!
//! A redirect keeps a request's headers, also to another site. Each one is checked before it is
//! followed, or a site could be sent what was meant for another.
use super::*;
use webkit6::{NavigationPolicyDecision, PolicyDecision, PolicyDecisionType, ResponsePolicyDecision, URIRequest};

type Headers = Vec<(String, String)>;

fn each(browser: &Browser, mut visit: impl FnMut(&Runtime, &rules::Header)) {
    for rt in browser.app.extensions.running() {
        if browser.private && !(rt.works_in_private() && browser.app.settings.borrow().private_extensions.contains(&rt.id)) {
            continue;
        }
        for header in rt.headers.iter().chain(&*rt.dynamic.headers.borrow()) {
            visit(&rt, header);
        }
    }
}

/// The headers for a page at `uri`.
fn wanted(browser: &Browser, uri: &str) -> Headers {
    let mut found = Headers::new();
    each(browser, |rt, header| {
        if rt.allows(uri) && header.address.is_match(uri) && !found.iter().any(|(name, _)| *name == header.name) {
            found.push((header.name.clone(), header.value.clone()));
        }
    });
    found
}

/// Which of the headers that extensions set `request` has.
fn present(browser: &Browser, request: &URIRequest) -> Headers {
    let mut found = Headers::new();
    let Some(sent) = request.http_headers() else { return found };
    each(browser, |_, header| {
        if let Some(value) = sent.one(&header.name)
            && !found.iter().any(|(name, _)| *name == header.name)
        {
            found.push((header.name.clone(), value.into()));
        }
    });
    found
}

/// Opens `uri` in `view` with the headers extensions want there.
pub fn load(browser: &Browser, view: &WebView, uri: &str) {
    let headers = wanted(browser, uri);
    if headers.is_empty() {
        return view.load_uri(uri);
    }
    let request = URIRequest::new(uri);
    if let Some(sent) = request.http_headers() {
        headers.iter().for_each(|(name, value)| sent.replace(name, value));
    }
    view.load_request(&request);
}

/// Returns whether the decision was made here, by loading the page again with other headers.
pub fn decide(browser: &Browser, tab: &Tab, decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
    let mut any = false;
    each(browser, |_, _| any = true);
    let Some(view) = tab.view.borrow().clone().filter(|_| any && !tab.controlled()) else { return false };
    let opening = &browser.app.extensions.opening;
    let again = |uri: &str| {
        decision.ignore();
        load(browser, &view, uri);
        true
    };
    if kind == PolicyDecisionType::NavigationAction {
        let action = decision.downcast_ref::<NavigationPolicyDecision>().and_then(|d| d.navigation_action());
        let Some(action) = action else { return false };
        let Some(request) = action.request() else { return false };
        let uri = request.uri().unwrap_or_default().to_string();
        let sent = present(browser, &request);
        if action.is_redirect() {
            if !sent.is_empty() && sent != wanted(browser, &uri) {
                return again(&uri);
            }
            if let Some((_, now)) = opening.borrow_mut().get_mut(&tab.id) {
                *now = uri;
            }
        } else if sent.is_empty() && request.http_method().is_none_or(|m| m == "GET") && !wanted(browser, &uri).is_empty() {
            // It may be for a frame, which WebKit only tells once the answer is there.
            opening.borrow_mut().insert(tab.id, (uri.clone(), uri));
        }
    } else if kind == PolicyDecisionType::Response
        && let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>()
        && response.is_main_frame_main_resource()
        && let Some((first, now)) = opening.borrow_mut().remove(&tab.id)
        && response.request().is_some_and(|r| r.uri().as_deref() == Some(&now) && present(browser, &r).is_empty())
    {
        return again(&first);
    }
    false
}
