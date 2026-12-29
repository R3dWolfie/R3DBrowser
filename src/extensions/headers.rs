//! Gives the pages that open the headers extensions want there. Which those are is decided in
//! `core/src/extensions/headers.rs`, whose top says why it is done like this.
use super::*;
use r3dbrowser_core::extensions::headers::{Headers, any, present, wanted};
use webkit6::{NavigationPolicyDecision, PolicyDecision, PolicyDecisionType, ResponsePolicyDecision, URIRequest};

thread_local! {
    /// Pages being opened without the headers an extension wants there, by tab: the address
    /// asked for, and the one a redirect led to.
    static OPENING: RefCell<HashMap<u32, (String, String)>> = RefCell::default();
}

/// Which of the headers that extensions set `request` has.
fn sent(browser: &Browser, request: &URIRequest) -> Headers {
    let Some(headers) = request.http_headers() else { return Headers::new() };
    present(&*browser.app, browser.private, |name| headers.one(name).map(Into::into))
}

/// Opens `uri` in `view` with the headers extensions want there.
pub fn load(browser: &Browser, view: &WebView, uri: &str) {
    let headers = wanted(&*browser.app, browser.private, uri);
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
    let any = any(&*browser.app, browser.private);
    let Some(view) = tab.view.borrow().clone().filter(|_| any && !tab.controlled()) else { return false };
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
        let sent = sent(browser, &request);
        let wanted = wanted(&*browser.app, browser.private, &uri);
        if action.is_redirect() {
            if !sent.is_empty() && sent != wanted {
                return again(&uri);
            }
            OPENING.with_borrow_mut(|opening| {
                if let Some((_, now)) = opening.get_mut(&tab.id) {
                    *now = uri;
                }
            });
        } else if sent.is_empty() && request.http_method().is_none_or(|m| m == "GET") && !wanted.is_empty() {
            // It may be for a frame, which WebKit only tells once the answer is there.
            OPENING.with_borrow_mut(|opening| opening.insert(tab.id, (uri.clone(), uri)));
        }
    } else if kind == PolicyDecisionType::Response
        && let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>()
        && response.is_main_frame_main_resource()
        && let Some((first, now)) = OPENING.with_borrow_mut(|opening| opening.remove(&tab.id))
        && response.request().is_some_and(|r| r.uri().as_deref() == Some(&now) && sent(browser, &r).is_empty())
    {
        return again(&first);
    }
    false
}
