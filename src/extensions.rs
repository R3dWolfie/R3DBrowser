//! Extensions as this version runs them, in WebKitGTK. What they do is in `core/src/extensions/`,
//! their page in the settings and their buttons are in `widgets/src/extensions/`.
//!
//! Every tab has a content manager of its own, which each running extension is bound to.
pub(crate) mod headers;
mod host;
#[cfg(test)]
mod compat;
#[cfg(test)]
pub(crate) mod store;
#[cfg(test)]
mod tests;

use crate::{
    app::App,
    browser::{Browser, Tab},
};
use adw::prelude::*;
use anyhow::{Context, Result};
use gtk::{gio, glib};
use r3dbrowser_core::extensions as shared;
pub use r3dbrowser_core::extensions::load;
use r3dbrowser_core::extensions::navigation::{Load, Request, Response};
use r3dbrowser_core::extensions::pages::{Own, SCHEME};
use r3dbrowser_core::extensions::{Host, Reply as _, store as stores};
use serde_json::Value;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use webkit6::{
    LoadEvent, UserContentFilter, UserContentInjectedFrames as Frames, UserContentManager, UserScript,
    UserScriptInjectionTime as Time, UserStyleLevel, UserStyleSheet, WebView, javascriptcore as jsc, prelude::*,
};

pub type Registry = shared::Registry<App>;
pub type Runtime = shared::Runtime<App>;
pub(crate) type Known = shared::Known<App>;

/// What an extension is connected to: the page of a tab, or one of its own.
pub struct Binding {
    view: glib::WeakRef<WebView>,
    handler: glib::SignalHandlerId,
    signals: Vec<glib::SignalHandlerId>,
    tab: Option<u32>,
}

#[derive(Default)]
pub struct Links {
    bindings: RefCell<Vec<Binding>>,
    /// The cookies and storage of the extension's own pages.
    session: OnceCell<webkit6::NetworkSession>,
}

#[derive(Clone)]
pub enum Piece {
    Script(UserScript),
    Style(UserStyleSheet),
}

impl Piece {
    fn add(&self, manager: &UserContentManager) {
        match self {
            Self::Script(script) => manager.add_script(script),
            Self::Style(style) => manager.add_style_sheet(style),
        }
    }

    fn remove(&self, manager: &UserContentManager) {
        match self {
            Self::Script(script) => manager.remove_script(script),
            Self::Style(style) => manager.remove_style_sheet(style),
        }
    }
}

pub struct Reply(webkit6::ScriptMessageReply, jsc::Context);

impl shared::Reply for Reply {
    fn finish(self, result: Result<Value>) {
        match result {
            Ok(value) => self.0.return_value(&jsc::Value::from_json(&self.1, &value.to_string())),
            Err(e) => self.0.return_error_message(&e.to_string().replace('\0', "")),
        }
    }
}

/// The windows extensions know of.
fn normal(app: &App) -> Vec<Rc<Browser>> {
    app.windows.borrow().iter().filter(|b| !b.private).cloned().collect()
}

// ---- Connecting an extension to pages ----

fn bind(app: &Rc<App>, rt: &Rc<Runtime>, view: &WebView, tab: Option<u32>) {
    let manager = view.user_content_manager().unwrap();
    if tab.is_some() {
        rt.pieces().iter().for_each(|piece| piece.add(&manager));
    }
    let world = tab.map(|_| rt.world.as_str());
    if !manager.register_script_message_handler_with_reply(&rt.world, world) {
        return;
    }
    let (weak, owner, source) = (Rc::downgrade(rt), Rc::downgrade(app), view.downgrade());
    let handler = manager.connect_script_message_with_reply_received(Some(&rt.world), move |_, value, reply| {
        let (Some(rt), Some(app), Some(view), Some(ctx)) =
            (weak.upgrade(), owner.upgrade(), source.upgrade(), value.context())
        else {
            reply.return_error_message("Context closed");
            return true;
        };
        rt.receive(&app, &view, tab, &value.to_str(), Reply(reply.clone(), ctx));
        true
    });
    let signals = tab.map(|id| observe(app, rt, view, id)).unwrap_or_default();
    let mut bindings = rt.links.bindings.borrow_mut();
    bindings.retain(|b| b.view.upgrade().is_some());
    bindings.push(Binding { view: view.downgrade(), handler, signals, tab });
}

/// Tells an extension what happens in the page of an ordinary tab.
fn observe(app: &Rc<App>, rt: &Rc<Runtime>, view: &WebView, id: u32) -> Vec<glib::SignalHandlerId> {
    let mut signals = vec![];
    /// Runs the body with the extension and the browser, while there still are both.
    macro_rules! on {
        (|$rt:ident, $app:ident $(, $arg:pat_param)*| $body:expr) => { on!({}, |$rt, $app $(, $arg)*| $body) };
        ($default:expr, |$rt:ident, $app:ident $(, $arg:pat_param)*| $body:expr) => {{
            let (weak, owner) = (Rc::downgrade(rt), Rc::downgrade(app));
            move |$($arg),*| {
                let (Some($rt), Some($app)) = (weak.upgrade(), owner.upgrade()) else { return $default };
                $body
            }
        }};
    }
    if rt.has("webNavigation") {
        let previous = RefCell::new(view.uri().unwrap_or_default());
        signals.push(view.connect_uri_notify(on!(|rt, app, view| {
            let Some(uri) = view.uri() else { return };
            let old = previous.replace(uri.clone());
            if view.is_loading() || old == uri || old.is_empty() {
                return;
            }
            rt.moved(&app, id, &old, &uri);
        })));
        signals.push(view.connect_load_failed(on!(false, |rt, app, _, _, uri, _| {
            rt.load_failed(&app, id, uri);
            false
        })));
    }
    if rt.has("webRequest") {
        signals.push(view.connect_resource_load_started(on!(|rt, app, view, resource, request| {
            observe_request(&app, &rt, view, id, resource, request)
        })));
    }
    signals.push(view.connect_load_changed(on!(|rt, app, view, event| {
        let load = match event {
            LoadEvent::Started => Load::Started,
            LoadEvent::Committed => Load::Committed,
            LoadEvent::Finished => Load::Finished,
            _ => return,
        };
        rt.loaded(&app, view, id, load);
    })));
    if rt.has("contextMenus") || rt.has("menus") {
        signals.push(view.connect_context_menu(on!(false, |rt, app, view, menu, hit| {
            let Some((_, tab)) = shared::tabs::find(&*app, id) else { return false };
            if rt.has_menu(&tab) && tab.view.borrow().as_ref() == Some(view) {
                let hit = shared::menus::Hit {
                    link: hit.link_uri().map(Into::into),
                    label: hit.link_label().or(hit.link_title()).map(Into::into),
                    image: hit.image_uri().map(Into::into),
                    media: hit.media_uri().map(Into::into),
                    editable: hit.context_is_editable(),
                    selection: hit.context_is_selection(),
                };
                append_items(&app, &rt, id, menu, rt.menu(&tab, Some(&hit)));
            }
            false
        })));
    }
    signals
}

fn append_items(app: &Rc<App>, rt: &Rc<Runtime>, tab: u32, menu: &webkit6::ContextMenu, entries: Vec<shared::menus::Entry>) {
    use shared::menus::Entry;
    for entry in entries {
        match entry {
            Entry::Separator => menu.append(&webkit6::ContextMenuItem::new_separator()),
            Entry::Submenu(title, entries) => {
                let sub = webkit6::ContextMenu::new();
                append_items(app, rt, tab, &sub, entries);
                menu.append(&webkit6::ContextMenuItem::with_submenu(&title, &sub));
            }
            Entry::Item { title, enabled, checked, info } => {
                let name = format!("item-{}", glib::uuid_string_random());
                let action = match checked {
                    Some(on) => gio::SimpleAction::new_stateful(&name, None, &on.to_variant()),
                    None => gio::SimpleAction::new(&name, None),
                };
                action.set_enabled(enabled);
                let (weak, owner) = (Rc::downgrade(rt), Rc::downgrade(app));
                action.connect_activate(move |_, _| {
                    if let (Some(rt), Some(app)) = (weak.upgrade(), owner.upgrade()) {
                        rt.click_menu(&app, tab, info.clone());
                    }
                });
                menu.append(&webkit6::ContextMenuItem::from_gaction(&action, &title, None));
            }
        }
    }
}

fn header_list(headers: Option<soup::MessageHeaders>) -> Vec<(String, String)> {
    let mut list = vec![];
    if let Some(headers) = headers {
        headers.foreach(|name, value| list.push((name.into(), value.into())));
    }
    list
}

fn observe_request(
    app: &Rc<App>,
    rt: &Rc<Runtime>,
    view: &WebView,
    id: u32,
    resource: &webkit6::WebResource,
    request: &webkit6::URIRequest,
) {
    let Some(uri) = request.uri() else { return };
    let dest = request.http_headers().and_then(|h| h.one("Sec-Fetch-Dest"));
    let kind = if view.main_resource().as_ref() == Some(resource) {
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
    let request = Rc::new(Request {
        id: glib::uuid_string_random().into(),
        url: uri.into(),
        method: request.http_method().map(Into::into),
        kind,
        headers: header_list(request.http_headers()),
    });
    if !rt.follows(app, view, id, &request) {
        return;
    }
    rt.request_sent(app, id, &request);
    // None for one without an address, of which nothing is told.
    let answer = |resource: &webkit6::WebResource| match resource.response() {
        Some(response) => {
            let headers = header_list(response.http_headers());
            response.uri().map(|url| Some(Response { url: url.into(), status: response.status_code(), headers }))
        }
        None => Some(None),
    };
    let over = {
        let (weak, owner, request) = (Rc::downgrade(rt), Rc::downgrade(app), request.clone());
        Rc::new(move |resource: &webkit6::WebResource, failed| {
            if let (Some(rt), Some(app), Some(response)) = (weak.upgrade(), owner.upgrade(), answer(resource)) {
                rt.request_over(&app, id, &request, response.as_ref(), failed);
            }
        })
    };
    let (weak, owner) = (Rc::downgrade(rt), Rc::downgrade(app));
    resource.connect_response_notify(move |resource| {
        if let (Some(rt), Some(app), Some(Some(response))) = (weak.upgrade(), owner.upgrade(), answer(resource)) {
            rt.request_answered(&app, id, &request, &response);
        }
    });
    let failed = Rc::new(Cell::new(false));
    resource.connect_failed(glib::clone!(
        #[strong]
        failed,
        #[strong]
        over,
        move |resource, _| {
            failed.set(true);
            over(resource, true);
        }
    ));
    resource.connect_finished(move |resource| {
        if !failed.get() {
            over(resource, false);
        }
    });
}

/// Serves the files of extensions at their addresses.
pub fn register(app: &Rc<App>) {
    if let Some(security) = app.context.security_manager() {
        security.register_uri_scheme_as_secure(SCHEME);
        security.register_uri_scheme_as_cors_enabled(SCHEME);
    }
    let weak = Rc::downgrade(app);
    app.context.register_uri_scheme(SCHEME, move |request| {
        let request = request.clone();
        let app = weak.upgrade();
        glib::spawn_future_local(async move {
            if let Some(app) = app
                && serve(&app, &request).await.is_ok()
            {
                return;
            }
            request.finish_error(&mut glib::Error::new(gio::IOErrorEnum::PermissionDenied, "Resource unavailable"));
        });
    });
}

async fn serve(app: &Rc<App>, request: &webkit6::URISchemeRequest) -> Result<()> {
    let uri = request.uri().context("Missing URI")?;
    let view = request.web_view().context("No view")?;
    let origin = request.http_headers().and_then(|headers| headers.one("Origin"));
    let found = shared::pages::resource(app, &view, &uri, origin.as_deref()).await?;
    let len = found.bytes.len() as i64;
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(found.bytes));
    let response = webkit6::URISchemeResponse::new(&stream, len);
    response.set_status(200, None);
    response.set_content_type(found.mime);
    let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    found.headers.iter().for_each(|(name, value)| headers.append(name, value));
    response.set_http_headers(headers);
    request.finish_with_response(&response);
    Ok(())
}

// ---- What the browser's windows call ----

pub fn toolbar(browser: &Rc<Browser>) {
    if !browser.private {
        r3dbrowser_widgets::extensions::toolbar::toolbar(&browser.app, browser);
    }
}

pub fn attach(browser: &Browser, tab: &Tab, view: &WebView) {
    if tab.controlled() {
        return;
    }
    attach_store(browser, tab, view);
    if browser.private {
        return;
    }
    for rt in browser.app.extensions.running() {
        bind(&browser.app, &rt, view, Some(tab.id));
    }
}

/// Called before anything opens in a tab. Returns whether it is dealt with here.
pub fn decide(
    browser: &Rc<Browser>,
    tab: &Tab,
    decision: &webkit6::PolicyDecision,
    kind: webkit6::PolicyDecisionType,
) -> bool {
    let action = decision.downcast_ref::<webkit6::NavigationPolicyDecision>().and_then(|d| d.navigation_action());
    if kind == webkit6::PolicyDecisionType::NavigationAction
        && let Some(action) = action
        && action.is_user_gesture()
        && !tab.controlled()
        && !tab.provisional.get()
        && action.request().and_then(|r| r.uri()).is_some_and(|uri| {
            stores::clicked(&browser.app, || Some(browser.window.clone().upcast()), &tab.uri(), &uri)
        })
    {
        decision.ignore();
        return true;
    }
    headers::decide(browser, tab, decision, kind)
}

pub fn filters(browser: &Browser, manager: &UserContentManager) {
    if !browser.private {
        browser.app.extensions.filters().iter().for_each(|filter| manager.add_filter(filter));
    }
}

pub fn window_event(browser: &Browser, name: &'static str) {
    if !browser.private {
        shared::window_event(&browser.app, browser, name);
    }
}

pub fn created(browser: &Browser, tab: &Tab) {
    if !browser.private {
        shared::created(&browser.app, browser, tab);
    }
}

pub fn closed(browser: &Browser, tab: &Tab) {
    if !browser.private {
        shared::closed(&browser.app, browser, tab);
    }
}

pub fn activated(browser: &Rc<Browser>, tab: &Tab) {
    if !browser.private {
        shared::activated(&browser.app, browser, tab);
    }
}

pub(crate) fn open_new_tab(browser: &Rc<Browser>, select: bool) -> bool {
    !browser.private && shared::pages::open_new_tab(&browser.app, browser, select)
}

pub(crate) fn tab_page(browser: &Rc<Browser>, tab: &Rc<Tab>, uri: &str) -> Option<WebView> {
    if browser.private { None } else { shared::pages::tab_page(&browser.app, tab, uri) }
}

pub(crate) fn known(app: &App, guid: &str) -> Known {
    shared::known(app, guid)
}

/// Gets the extension at this place in a store and puts it to the user. Returns whether it was added.
pub(crate) async fn add(browser: &Browser, place: &stores::Place) -> Result<bool> {
    stores::add(&browser.app, &Some(browser.window.clone().upcast()), place).await
}

// ---- The store pages ----

/// Gives a tab the script that shows the button, which runs on the stores' pages only.
fn attach_store(browser: &Browser, tab: &Tab, view: &WebView) {
    const WORLD: &str = stores::WORLD;
    let Some(manager) = view.user_content_manager() else { return };
    let allow = stores::sites::<App>();
    let allow: Vec<_> = allow.iter().map(String::as_str).collect();
    manager.add_script(&UserScript::for_world(stores::SCRIPT, Frames::TopFrame, Time::Start, WORLD, &allow, &[]));
    if !manager.register_script_message_handler_with_reply(WORLD, Some(WORLD)) {
        return;
    }
    let (app, id, source) = (Rc::downgrade(&browser.app), tab.id, view.downgrade());
    manager.connect_script_message_with_reply_received(Some(WORLD), move |_, value, reply| {
        let (asked, reply) = (value.to_str().to_string(), reply.clone());
        let (Some(app), Some(view), Some(context)) = (app.upgrade(), source.upgrade(), value.context()) else {
            reply.return_error_message("Closed");
            return true;
        };
        // The address of the document shown, not of one on its way.
        let here = (here(&app, id, &view), view.uri().and_then(|uri| stores::place::<App>(&uri)));
        let (Some(window), Some(place)) = here else {
            reply.return_error_message("Not an extension's page");
            return true;
        };
        glib::spawn_future_local(async move {
            let state = stores::asked(&app, &Some(window), &place, &asked).await;
            Reply(reply, context).finish(Ok(state));
        });
        true
    });
}

/// The window to ask in, if `view` is what the tab shows.
fn here(app: &App, id: u32, view: &WebView) -> Option<gtk::Widget> {
    let windows = app.windows.borrow().clone();
    windows.iter().find_map(|window| {
        let tabs = window.tabs.borrow();
        let tab = tabs.iter().find(|t| t.id == id)?;
        let shows = !tab.controlled() && !tab.provisional.get() && tab.view.borrow().as_ref() == Some(view);
        shows.then(|| window.window.clone().upcast())
    })
}

// ---- Popups and options ----

fn popup(app: &Rc<App>, browser: &Rc<Browser>, rt: &Rc<Runtime>, path: &str) -> Result<()> {
    let view = rt.page_view(app, path, ())?;
    view.set_size_request(400, 640);
    // Popups say how wide they are only by not fitting.
    view.connect_load_changed(|view, event| {
        if event == LoadEvent::Finished {
            let view = view.clone();
            glib::spawn_future_local(async move {
                let width = view.evaluate_javascript_future("document.documentElement.scrollWidth", None, None).await;
                if let Ok(width) = width.map(|w| w.to_int32())
                    && width > 400
                {
                    view.set_size_request(width.min(800), 640);
                }
            });
        }
    });
    let popover = gtk::Popover::builder().child(&view).build();
    popover.set_parent(&r3dbrowser_widgets::extensions::toolbar::button_of::<App>(browser, &rt.id).context("No toolbar")?);
    r3dbrowser_widgets::extensions::toolbar::unparent_when_closed(&popover);
    popover.popup();
    Ok(())
}

/// Shows the extension's options in the window that `parent` is in.
fn show_options(app: &Rc<App>, rt: &Rc<Runtime>, parent: &gtk::Widget) -> Result<()> {
    let view = rt.page_view(app, rt.options().context("No options page")?, ())?;
    let bar = adw::ToolbarView::builder().content(&view).build();
    bar.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder().title(&rt.name).content_width(760).content_height(600).child(&bar).build();
    dialog.present(Some(parent));
    Ok(())
}

/// A page of the extension's own. No remote scripts, user navigation or network session shared
/// with the browser.
fn own_page(app: &Rc<App>, rt: &Rc<Runtime>, own: Own) -> WebView {
    let manager = UserContentManager::new();
    manager.add_script(&UserScript::new(&own.shim, Frames::TopFrame, Time::Start, &[], &[]));
    let view = WebView::builder()
        .web_context(&app.context)
        .network_session(rt.links.session.get_or_init(webkit6::NetworkSession::new_ephemeral))
        .default_content_security_policy(own.csp)
        .user_content_manager(&manager)
        .build();
    if !own.reach.is_empty() {
        view.set_cors_allowlist(&own.reach.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let id = rt.id.clone();
    view.connect_decide_policy(move |_, decision, kind| {
        if kind == webkit6::PolicyDecisionType::Response {
            return false;
        }
        let allowed = kind == webkit6::PolicyDecisionType::NavigationAction
            && decision
                .downcast_ref::<webkit6::NavigationPolicyDecision>()
                .and_then(|d| d.navigation_action())
                .and_then(|a| a.request())
                .and_then(|r| r.uri())
                .is_some_and(|uri| Own::allows(&id, &uri));
        if !allowed {
            decision.ignore();
        }
        !allowed
    });
    view.connect_permission_request(|_, request| {
        request.deny();
        true
    });
    bind(app, rt, &view, None);
    view.load_uri(&own.uri);
    view
}
