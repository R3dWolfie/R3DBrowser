//! WebView signals are observations. Only the content filter engine blocks requests.
use super::*;
use webkit6::LoadEvent;

fn timestamp() -> f64 {
    glib::real_time() as f64 / 1000.
}

impl Runtime {
    pub(super) fn observe(self: &Rc<Self>, app: &Rc<App>, view: &WebView, id: u32) -> Vec<glib::SignalHandlerId> {
        let mut signals = vec![];
        if self.has("webNavigation") {
            let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
            let previous = RefCell::new(view.uri().unwrap_or_default());
            signals.push(view.connect_uri_notify(move |view| {
                let Some(uri) = view.uri() else { return };
                let old = previous.replace(uri.clone());
                if view.is_loading() || old == uri || old.is_empty() {
                    return;
                }
                let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) else {
                    return;
                };
                if !rt.allows(&uri) || tabs::find(&app, id).is_none() {
                    return;
                }
                let name = if old.split('#').next() == uri.split('#').next() {
                    "webNavigation.onReferenceFragmentUpdated"
                } else {
                    "webNavigation.onHistoryStateUpdated"
                };
                rt.navigation(&app, id, name, &uri);
                if rt.interested("tabs.onUpdated")
                    && let Some((w, t)) = tabs::find(&app, id)
                {
                    rt.event(&app, "tabs.onUpdated", json!([id,{"url":uri.as_str()},rt.tab_info(&w,&t)]));
                }
            }));
            let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
            signals.push(view.connect_load_failed(move |_, _, uri, _| {
                if let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) {
                    rt.navigation(&app, id, "webNavigation.onErrorOccurred", uri);
                }
                false
            }));
        }
        if self.has("webRequest") {
            let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
            signals.push(view.connect_resource_load_started(move |view, resource, request| {
                if let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) {
                    rt.observe_request(&app, view, id, resource, request);
                }
            }));
        }
        signals
    }

    fn observe_request(
        self: &Rc<Self>,
        app: &Rc<App>,
        view: &WebView,
        id: u32,
        resource: &webkit6::WebResource,
        request: &webkit6::URIRequest,
    ) {
        let Some(uri) = request.uri() else { return };
        let main = view.main_resource().as_ref() == Some(resource);
        if !self.enabled.get()
            || !self.listens_for_requests()
            || !self.allows(&uri)
            || (!main && !self.allows(&view.uri().unwrap_or_default()))
            || tabs::find(app, id).is_none()
        {
            return;
        }
        let dest = request.http_headers().and_then(|h| h.one("Sec-Fetch-Dest"));
        let kind = if main {
            "main_frame"
        } else {
            match dest.as_deref() {
                Some("image") => "image",
                Some("script") => "script",
                Some("font") => "font",
                Some("style") => "stylesheet",
                Some("iframe" | "frame") => "sub_frame",
                Some("audio" | "video") => "media",
                Some("empty") => "xmlhttprequest",
                _ => "other",
            }
        };
        let details = json!({"url":uri.as_str(),"tabId":id,"frameId":0,"parentFrameId":-1,
                    "method":request.http_method().as_deref(),"type":kind,"requestId":glib::uuid_string_random().as_str(),
                    "timeStamp":timestamp()});
        self.tab_event(app, "webRequest.onBeforeRequest", json!([details]));
        if self.interested("webRequest.onBeforeSendHeaders") || self.interested("webRequest.onSendHeaders") {
            let mut request_info = details.clone();
            let mut headers = vec![];
            if let Some(list) = request.http_headers() {
                list.foreach(|k, v| {
                    let key = k.to_ascii_lowercase();
                    if matches!(key.as_str(), "accept" | "content-type" | "sec-fetch-dest" | "sec-fetch-mode") {
                        headers.push(json!({"name":k,"value":v}));
                    }
                });
            }
            request_info["requestHeaders"] = Value::Array(headers);
            for event in ["webRequest.onBeforeSendHeaders", "webRequest.onSendHeaders"] {
                if self.interested(event) {
                    self.event(app, event, json!([request_info]));
                }
            }
        }
        let (weak, owner) = (Rc::downgrade(self), Rc::downgrade(app));
        let details = Rc::new(details);
        let send = move |resource: &webkit6::WebResource, name| {
            let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) else { return };
            if !rt.enabled.get() || !rt.interested(name) || tabs::find(&app, id).is_none() {
                return;
            }
            let mut info = (*details).clone();
            if let Some(response) = resource.response() {
                let Some(url) = response.uri() else { return };
                if !rt.allows(&url) {
                    return;
                }
                info["url"] = json!(url.as_str());
                info["statusCode"] = json!(response.status_code());
                if matches!(name, "webRequest.onHeadersReceived" | "webRequest.onResponseStarted") {
                    let mut headers = vec![];
                    if let Some(list) = response.http_headers() {
                        list.foreach(|k, v| {
                            let key = k.to_ascii_lowercase();
                            if matches!(
                                key.as_str(),
                                "content-type" | "content-length" | "cache-control" | "content-disposition"
                            ) {
                                headers.push(json!({"name":k,"value":v}));
                            }
                        });
                    }
                    info["responseHeaders"] = Value::Array(headers);
                }
            }
            info["timeStamp"] = json!(timestamp());
            rt.event(&app, name, json!([info]));
        };
        let headers = send.clone();
        resource.connect_response_notify(move |r| {
            headers(r, "webRequest.onHeadersReceived");
            headers(r, "webRequest.onResponseStarted");
        });
        let failure = send.clone();
        let failed = Rc::new(Cell::new(false));
        let flag = failed.clone();
        resource.connect_failed(move |r, _| {
            flag.set(true);
            failure(r, "webRequest.onErrorOccurred");
        });
        resource.connect_finished(move |r| {
            if !failed.get() {
                send(r, "webRequest.onCompleted")
            }
        });
    }

    pub(super) fn navigation_load(self: &Rc<Self>, app: &Rc<App>, view: &WebView, id: u32, event: LoadEvent) {
        if !self.has("webNavigation") {
            return;
        }
        let name = match event {
            LoadEvent::Started => "webNavigation.onBeforeNavigate",
            LoadEvent::Committed => "webNavigation.onCommitted",
            LoadEvent::Finished => "webNavigation.onCompleted",
            _ => return,
        };
        self.navigation(app, id, name, &view.uri().unwrap_or_default());
    }

    pub(super) fn navigation(self: &Rc<Self>, app: &Rc<App>, id: u32, name: &'static str, uri: &str) {
        if self.interested(name) && self.allows(uri) && tabs::find(app, id).is_some() {
            self.event(
                app,
                name,
                json!([{"url":uri,"tabId":id,"frameId":0,"parentFrameId":-1,"timeStamp":timestamp()}]),
            );
        }
    }
}
