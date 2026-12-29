//! What tabs load and where they go. Extensions only hear of it: the content filter engine is
//! what blocks requests.
use super::*;

/// How far the page of a tab is.
#[derive(Clone, Copy, PartialEq)]
pub enum Load {
    Started,
    /// It takes the place of the one before.
    Committed,
    Finished,
}

/// Something a page asks for.
pub struct Request {
    /// The same in all that is told of one request.
    pub id: String,
    pub url: String,
    pub method: Option<String>,
    /// As `webRequest.ResourceType` has it.
    pub kind: &'static str,
    pub headers: Vec<(String, String)>,
}

pub struct Response {
    pub url: String,
    pub status: u32,
    pub headers: Vec<(String, String)>,
}

fn timestamp() -> f64 {
    glib::real_time() as f64 / 1000.
}

/// Those of the headers that say nothing of who the user is.
fn harmless(headers: &[(String, String)], names: &[&str]) -> Value {
    headers.iter().filter(|(name, _)| names.contains(&&*name.to_ascii_lowercase())).map(|(name, value)| json!({"name":name,"value":value})).collect()
}

fn details(tab: u32, request: &Request) -> Value {
    json!({"url":request.url,"tabId":tab,"frameId":0,"parentFrameId":-1,
        "method":request.method,"type":request.kind,"requestId":request.id,"timeStamp":timestamp()})
}

impl<H: Host> Runtime<H> {
    /// The page of an ordinary tab got this far.
    pub fn loaded(self: &Rc<Self>, app: &Rc<H>, page: &H::Page, tab: u32, load: Load) {
        let name = match load {
            Load::Started => "webNavigation.onBeforeNavigate",
            Load::Committed => "webNavigation.onCommitted",
            Load::Finished => "webNavigation.onCompleted",
        };
        if self.has("webNavigation") {
            self.navigation(app, tab, name, &H::address(page));
        }
        if load == Load::Committed {
            self.bus.prune(page);
            if self.grant.borrow().as_ref().is_some_and(|(t, _)| *t == tab) {
                self.grant.take();
            }
            return;
        }
        self.tell_status(app, tab, if load == Load::Finished { "complete" } else { "loading" });
    }

    /// The page of a tab began to load, or is done with it: also when it was stopped, or failed.
    pub fn tell_status(self: &Rc<Self>, app: &Rc<H>, tab: u32, status: &str) {
        if !self.interested("tabs.onUpdated") {
            return;
        }
        if let Some((window, shown)) = tabs::find(&**app, tab) {
            let mut info = self.tab_info(&window, &shown);
            // WebKit for Windows still calls a page loading in the moment it says that it is not.
            info["status"] = json!(status);
            let mut change = json!({"status":info["status"]});
            if let Some(url) = info.get("url") {
                change["url"] = url.clone();
            }
            self.tab_event(app, "tabs.onUpdated", json!([tab, change, info]));
        }
    }

    /// The page of a tab changed its address without loading.
    pub fn moved(self: &Rc<Self>, app: &Rc<H>, tab: u32, old: &str, uri: &str) {
        if !self.has("webNavigation") || !self.allows(uri) || tabs::find(&**app, tab).is_none() {
            return;
        }
        let name = if old.split('#').next() == uri.split('#').next() {
            "webNavigation.onReferenceFragmentUpdated"
        } else {
            "webNavigation.onHistoryStateUpdated"
        };
        self.navigation(app, tab, name, uri);
        if self.interested("tabs.onUpdated")
            && let Some((window, shown)) = tabs::find(&**app, tab)
        {
            self.event(app, "tabs.onUpdated", json!([tab,{"url":uri},self.tab_info(&window,&shown)]));
        }
    }

    /// The page at this address did not load.
    pub fn load_failed(self: &Rc<Self>, app: &Rc<H>, tab: u32, uri: &str) {
        if self.has("webNavigation") {
            self.navigation(app, tab, "webNavigation.onErrorOccurred", uri);
        }
    }

    pub(super) fn navigation(self: &Rc<Self>, app: &Rc<H>, id: u32, name: &'static str, uri: &str) {
        if self.interested(name) && self.allows(uri) && tabs::find(&**app, id).is_some() {
            self.event(
                app,
                name,
                json!([{"url":uri,"tabId":id,"frameId":0,"parentFrameId":-1,"timeStamp":timestamp()}]),
            );
        }
    }

    /// Whether the extension hears of what this page asks for.
    pub fn follows(&self, app: &H, page: &H::Page, tab: u32, request: &Request) -> bool {
        self.enabled.get()
            && self.has("webRequest")
            && self.listens_for_requests()
            && self.allows(&request.url)
            && (request.kind == "main_frame" || self.allows(&H::address(page)))
            && tabs::find(app, tab).is_some()
    }

    /// A page asks for something. Only for what the extension `follows`.
    pub fn request_sent(self: &Rc<Self>, app: &Rc<H>, tab: u32, request: &Request) {
        let details = details(tab, request);
        self.tab_event(app, "webRequest.onBeforeRequest", json!([details]));
        if self.interested("webRequest.onBeforeSendHeaders") || self.interested("webRequest.onSendHeaders") {
            let mut info = details;
            info["requestHeaders"] = harmless(&request.headers, &["accept", "content-type", "sec-fetch-dest", "sec-fetch-mode"]);
            for event in ["webRequest.onBeforeSendHeaders", "webRequest.onSendHeaders"] {
                if self.interested(event) {
                    self.event(app, event, json!([info]));
                }
            }
        }
    }

    /// The head of the answer is there.
    pub fn request_answered(self: &Rc<Self>, app: &Rc<H>, tab: u32, request: &Request, response: &Response) {
        for event in ["webRequest.onHeadersReceived", "webRequest.onResponseStarted"] {
            self.request_event(app, tab, request, Some(response), event);
        }
    }

    /// It is over. Without a response nothing ever came.
    pub fn request_over(self: &Rc<Self>, app: &Rc<H>, tab: u32, request: &Request, response: Option<&Response>, failed: bool) {
        let event = if failed { "webRequest.onErrorOccurred" } else { "webRequest.onCompleted" };
        self.request_event(app, tab, request, response, event);
    }

    fn request_event(self: &Rc<Self>, app: &Rc<H>, tab: u32, request: &Request, response: Option<&Response>, name: &'static str) {
        if !self.enabled.get() || !self.interested(name) || tabs::find(&**app, tab).is_none() {
            return;
        }
        let mut info = details(tab, request);
        if let Some(response) = response {
            if !self.allows(&response.url) {
                return;
            }
            info["url"] = json!(response.url);
            info["statusCode"] = json!(response.status);
            if matches!(name, "webRequest.onHeadersReceived" | "webRequest.onResponseStarted") {
                let names = ["content-type", "content-length", "cache-control", "content-disposition"];
                info["responseHeaders"] = harmless(&response.headers, &names);
            }
        }
        self.event(app, name, json!([info]));
    }
}
