//! What extensions ask of this version of the browser.
use super::*;
use crate::settings::Settings;
use r3dbrowser_core::extensions::package::{Package, Staged};
use r3dbrowser_core::extensions::store::Origin;
use r3dbrowser_core::extensions::{Cookie, Kind, SameSite, Script, System, api};
use r3dbrowser_widgets::extensions::{Place, dialogs};
use std::cell::Ref;
use std::path::Path;

impl shared::Tab<App> for Tab {
    fn id(&self) -> u32 {
        self.id
    }

    fn uri(&self) -> String {
        Tab::uri(self)
    }

    fn title(&self) -> String {
        self.page.title().into()
    }

    fn page(&self) -> Option<WebView> {
        self.view.borrow().clone()
    }

    fn extension(&self) -> Option<String> {
        self.extension.borrow().clone()
    }

    fn controlled(&self) -> bool {
        Tab::controlled(self)
    }

    fn pinned(&self) -> bool {
        self.page.is_pinned()
    }

    fn edited(&self) -> bool {
        self.edited.get()
    }
}

impl shared::Window<App> for Browser {
    fn id(&self) -> u32 {
        gtk::prelude::ApplicationWindowExt::id(&self.window)
    }

    fn shape(&self) -> (bool, i32, i32, &'static str) {
        let w = &self.window;
        let state = if w.is_fullscreen() {
            "fullscreen"
        } else if w.is_maximized() {
            "maximized"
        } else {
            "normal"
        };
        (w.is_active(), w.width(), w.height(), state)
    }

    fn set_state(&self, state: &str) {
        match state {
            "minimized" => self.window.minimize(),
            "maximized" => self.window.maximize(),
            "fullscreen" => self.window.fullscreen(),
            _ => {
                self.window.unfullscreen();
                self.window.unmaximize();
                self.window.unminimize();
            }
        }
    }

    fn present(self: &Rc<Self>) {
        self.window.present();
    }

    fn tabs(&self) -> Vec<Rc<Tab>> {
        self.tabs.borrow().clone()
    }

    fn listed(&self) -> Vec<Rc<Tab>> {
        let (pages, tabs) = (self.tab_view(), self.tabs.borrow().clone());
        (0..pages.n_pages()).filter_map(|i| tabs.iter().find(|t| t.page == pages.nth_page(i)).cloned()).collect()
    }

    fn position(&self, tab: &Tab) -> i32 {
        self.view_of(tab).page_position(&tab.page)
    }

    fn current(&self) -> Option<Rc<Tab>> {
        Browser::current(self)
    }

    fn add_tab(self: &Rc<Self>, uri: &str, title: &str) -> Rc<Tab> {
        Browser::add_tab(self, uri, title, None)
    }

    fn replace_tab(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str, owner: Option<String>) {
        Browser::replace_tab(self, tab, uri, owner);
    }

    fn show_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        Browser::show_tab(self, tab);
    }

    fn close_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        self.close(tab);
    }

    fn pin_tab(self: &Rc<Self>, tab: &Rc<Tab>, pinned: bool) {
        self.view_of(tab).set_page_pinned(&tab.page, pinned);
    }

    fn open(self: &Rc<Self>, uri: &str) {
        Browser::open(self, uri, true);
    }
}

fn from_soup(mut cookie: soup::Cookie) -> Cookie {
    let text = |text: Option<glib::GString>| text.map(String::from).unwrap_or_default();
    Cookie {
        name: text(cookie.name()),
        value: text(cookie.value()),
        domain: text(cookie.domain()),
        path: text(cookie.path()),
        expires: cookie.expires().map(|t| t.to_unix()),
        http_only: cookie.is_http_only(),
        secure: cookie.is_secure(),
        same_site: match cookie.same_site_policy() {
            soup::SameSitePolicy::Strict => SameSite::Strict,
            soup::SameSitePolicy::Lax => SameSite::Lax,
            _ => SameSite::None,
        },
    }
}

fn to_soup(cookie: &Cookie) -> Result<soup::Cookie> {
    let mut made = soup::Cookie::new(&cookie.name, &cookie.value, &cookie.domain, &cookie.path, -1);
    made.set_secure(cookie.secure);
    made.set_http_only(cookie.http_only);
    made.set_same_site_policy(match cookie.same_site {
        SameSite::None => soup::SameSitePolicy::None,
        SameSite::Lax => soup::SameSitePolicy::Lax,
        SameSite::Strict => soup::SameSitePolicy::Strict,
    });
    if let Some(time) = cookie.expires {
        made.set_expires(&glib::DateTime::from_unix_utc(time)?);
    }
    Ok(made)
}

fn rules(app: &App) -> webkit6::UserContentFilterStore {
    webkit6::UserContentFilterStore::new(app.data_dir.join("extension-rules").to_str().unwrap())
}

/// The value of a script, or null for what JSON does not have.
fn value(result: Result<jsc::Value, glib::Error>) -> Result<Value> {
    match result {
        Ok(value) => Ok(value.to_json(0).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()),
        Err(e) if e.matches(webkit6::JavascriptError::InvalidResult) => Ok(Value::Null),
        Err(e) => Err(e.into()),
    }
}

/// The content managers of the tabs an extension is at work in.
fn managers(rt: &Runtime) -> Vec<UserContentManager> {
    let bindings = rt.links.bindings.borrow();
    let views = bindings.iter().filter(|b| b.tab.is_some()).filter_map(|b| b.view.upgrade());
    views.filter_map(|view| view.user_content_manager()).collect()
}

impl App {
    fn over(self: &Rc<Self>) -> Place {
        Some(self.front().window.clone().upcast())
    }
}

impl Host for App {
    type Window = Browser;
    type Tab = Tab;
    type Page = WebView;
    type WeakPage = glib::WeakRef<WebView>;
    type Reply = Reply;
    type Piece = Piece;
    type Filter = UserContentFilter;
    type Links = Links;
    type Place = Place;
    type Room = ();

    const SYSTEM: System = System { version: env!("CARGO_PKG_VERSION"), os: "linux", keys: "linux", answers_in_text: false };

    fn extensions(&self) -> &Registry {
        &self.extensions
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn settings(&self) -> Ref<'_, Settings> {
        self.settings.borrow()
    }

    fn change(&self, edit: impl FnOnce(&mut Settings)) {
        App::change(self, edit);
    }

    fn windows(&self) -> Vec<Rc<Browser>> {
        normal(self)
    }

    fn front(self: &Rc<Self>) -> Option<Rc<Browser>> {
        Some(App::front(self))
    }

    fn starting(&self) -> bool {
        !self.ready.get()
    }

    fn updates(&self) -> bool {
        !crate::browser::agent::headless()
    }

    fn spared(&self) {
        App::spared(self, crate::app::SPARE_TAB);
    }

    fn notify(self: &Rc<Self>, key: &str, title: &str, text: Option<&str>, token: &str) -> Result<()> {
        anyhow::ensure!(self.gtk.application_id().is_some(), "Notifications unavailable");
        let notification = gio::Notification::new(title);
        notification.set_body(text);
        if self.gtk.lookup_action("extension-notification").is_none() {
            let action = gio::SimpleAction::new("extension-notification", Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, arg| {
                if let (Some(app), Some(token)) = (weak.upgrade(), arg.and_then(|s| s.str())) {
                    api::notice_clicked(&app, token);
                }
            });
            self.gtk.add_action(&action);
        }
        notification.set_default_action_and_target_value("app.extension-notification", Some(&token.to_variant()));
        self.gtk.send_notification(Some(key), &notification);
        Ok(())
    }

    fn withdraw(&self, key: &str) {
        self.gtk.withdraw_notification(key);
    }

    async fn fetch(url: &str, max: usize) -> Result<Vec<u8>> {
        crate::update::fetch(&soup::Session::builder().timeout(45).build(), url, max).await
    }

    fn color(css: &str) -> Option<[u8; 4]> {
        r3dbrowser_widgets::extensions::color(css)
    }

    #[cfg(test)]
    fn mozilla() -> String {
        store::TEST_STORE.with_borrow(Clone::clone).unwrap_or_else(|| "https://addons.mozilla.org".into())
    }

    fn toolbar(window: &Rc<Browser>) {
        super::toolbar(window);
    }

    fn popup(self: &Rc<Self>, window: &Rc<Browser>, rt: &Rc<Runtime>, path: &str) -> Result<()> {
        super::popup(self, window, rt, path)
    }

    fn show_options(self: &Rc<Self>, rt: &Rc<Runtime>, place: Option<&Place>) -> Result<()> {
        let over = place.cloned().flatten().unwrap_or_else(|| self.front().window.clone().upcast());
        super::show_options(self, rt, &over)
    }

    async fn ask_access(self: &Rc<Self>, place: Option<&Place>, name: &str, lines: &[String]) -> bool {
        dialogs::ask_access(place.unwrap_or(&self.over()), name, lines).await
    }

    async fn offer(self: &Rc<Self>, place: &Place, staged: Staged, origin: Option<Origin>) -> Result<bool> {
        dialogs::offer(self, place, staged, origin).await
    }

    async fn ask_more(place: &Place, new: &Package, more: &[String]) -> bool {
        dialogs::ask_more(place, new, more).await
    }

    async fn ask_remove(self: &Rc<Self>, place: &Place, package: &Package) {
        dialogs::ask_remove(self, place, package).await;
    }

    async fn say_not_added(place: &Place, why: &str) {
        dialogs::say_not_added(place, why).await;
    }

    fn anywhere(self: &Rc<Self>) -> Place {
        self.over()
    }

    fn weak(page: &WebView) -> glib::WeakRef<WebView> {
        page.downgrade()
    }

    fn page(weak: &glib::WeakRef<WebView>) -> Option<WebView> {
        weak.upgrade()
    }

    fn address(page: &WebView) -> String {
        page.uri().unwrap_or_default().into()
    }

    fn is_loading(page: &WebView) -> bool {
        page.is_loading()
    }

    fn is_in_use(page: &WebView) -> bool {
        let off = webkit6::MediaCaptureState::None;
        page.is_playing_audio() || page.camera_capture_state() != off || page.microphone_capture_state() != off
    }

    fn load(page: &WebView, uri: &str) {
        page.load_uri(uri);
    }

    fn reload(page: &WebView) {
        page.reload();
    }

    fn stop(page: &WebView) {
        page.stop_loading();
    }

    async fn run(page: &WebView, source: &str, world: Option<&str>) -> Result<Value> {
        value(page.evaluate_javascript_future(source, world, None).await)
    }

    async fn call(page: &WebView, body: &str, world: Option<&str>) -> Result<Value> {
        value(page.call_async_javascript_function_future(body, None, world, None).await)
    }

    async fn picture(page: &WebView) -> Result<Vec<u8>> {
        let image = page.snapshot_future(webkit6::SnapshotRegion::Visible, webkit6::SnapshotOptions::empty()).await?;
        gio::spawn_blocking(move || image.save_to_png_bytes().to_vec()).await.map_err(|_| anyhow::anyhow!("Snapshot failed"))
    }

    fn in_tab(_tab: &Rc<Tab>) {}

    fn own_page(self: &Rc<Self>, rt: &Rc<Runtime>, own: Own, _room: ()) -> Result<WebView> {
        Ok(super::own_page(self, rt, own))
    }

    fn piece(script: &Script) -> Piece {
        let allow: Vec<_> = script.allow.iter().map(String::as_str).collect();
        let deny: Vec<_> = script.deny.iter().map(String::as_str).collect();
        let frames = if script.frames { Frames::AllFrames } else { Frames::TopFrame };
        let time = match script.kind {
            Kind::Style => {
                let level = UserStyleLevel::Author;
                return Piece::Style(match script.world {
                    Some(world) => UserStyleSheet::for_world(script.source, frames, level, world, &allow, &deny),
                    None => UserStyleSheet::new(script.source, frames, level, &allow, &deny),
                });
            }
            Kind::Early => Time::Start,
            Kind::Late => Time::End,
        };
        Piece::Script(match script.world {
            Some(world) => UserScript::for_world(script.source, frames, time, world, &allow, &deny),
            None => UserScript::new(script.source, frames, time, &allow, &deny),
        })
    }

    fn add(&self, rt: &Runtime, pieces: &[Piece]) {
        managers(rt).iter().for_each(|manager| pieces.iter().for_each(|piece| piece.add(manager)));
    }

    fn remove(&self, rt: &Runtime, pieces: &[Piece]) {
        managers(rt).iter().for_each(|manager| pieces.iter().for_each(|piece| piece.remove(manager)));
    }

    fn connect(self: &Rc<Self>, rt: &Rc<Runtime>) {
        for browser in normal(self) {
            let tabs = browser.tabs.borrow().clone();
            for tab in tabs.iter().filter(|tab| !tab.controlled() && tab.extension.borrow().is_none()) {
                let view = tab.view.borrow().clone();
                if let Some(view) = view {
                    bind(self, rt, &view, Some(tab.id));
                }
            }
        }
    }

    fn disconnect(&self, rt: &Runtime) {
        let pieces = rt.pieces();
        for binding in rt.links.bindings.take() {
            let Some(view) = binding.view.upgrade() else { continue };
            for signal in binding.signals {
                view.disconnect(signal);
            }
            if let Some(manager) = view.user_content_manager() {
                manager.disconnect(binding.handler);
                manager.unregister_script_message_handler(&rt.world, binding.tab.map(|_| rt.world.as_str()));
                pieces.iter().for_each(|piece| piece.remove(&manager));
            }
            if binding.tab.is_none() {
                view.stop_loading();
                if let Some(p) = view.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
                    p.popdown();
                }
                if let Some(dialog) = view.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
                    dialog.close();
                }
            }
        }
    }

    async fn compile(&self, name: &str, json: Vec<u8>) -> Result<UserContentFilter> {
        Ok(rules(self).save_future(name, &glib::Bytes::from_owned(json)).await?)
    }

    async fn forget_rules(&self, id: &str) {
        let store = rules(self);
        for name in [id.to_string(), format!("{id}-dynamic"), format!("{id}-cancel")] {
            let _ = store.remove_future(&name).await;
        }
    }

    fn apply_filters(&self) {
        normal(self).iter().for_each(|window| window.reapply_filters());
    }

    async fn cookies(&self, uri: Option<&str>) -> Result<Vec<Cookie>> {
        let manager = self.session.cookie_manager().context("No cookie manager")?;
        let found = match uri {
            Some(uri) => manager.cookies_future(uri).await?,
            None => manager.all_cookies_future().await?,
        };
        Ok(found.into_iter().map(from_soup).collect())
    }

    async fn set_cookie(&self, cookie: &Cookie) -> Result<()> {
        let manager = self.session.cookie_manager().context("No cookie manager")?;
        Ok(manager.add_cookie_future(&to_soup(cookie)?).await?)
    }

    async fn delete_cookie(&self, cookie: &Cookie) -> Result<()> {
        let manager = self.session.cookie_manager().context("No cookie manager")?;
        Ok(manager.delete_cookie_future(&to_soup(cookie)?).await?)
    }

    fn watch_cookies(self: &Rc<Self>) {
        if let Some(manager) = self.session.cookie_manager() {
            manager.connect_changed(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |_| api::cookies_changed(&app)
            ));
        }
    }

    #[cfg(test)]
    fn watched(shim: &str, config: &Value) -> Option<String> {
        std::env::var_os("R3D_CASE").map(|_| compat::instrument(shim, config.clone()))
    }

    #[cfg(test)]
    fn report(page: &WebView, item: &Value) -> bool {
        let watched = std::env::var_os("R3D_CASE").is_some();
        if watched {
            compat::record(page, item);
        }
        watched
    }
}

impl r3dbrowser_widgets::extensions::Host for App {
    const MANAGE: (&'static str, &'static str) = ("Extensions", "win.extensions");

    fn bar(window: &Browser) -> gtk::Box {
        window.extension_bar.clone()
    }

    fn toast(&self, text: &str) {
        App::toast(self, text);
    }
}
