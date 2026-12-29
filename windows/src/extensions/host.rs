//! What extensions ask of this version of the browser.
use super::*;
use crate::net;
use crate::settings::Settings;
use crate::settings_window;
use crate::webkit::RuleList;
use crate::webkit::extension::Piece;
use adw::prelude::*;
use anyhow::anyhow;
use futures_channel::oneshot;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::extensions::package::{Package, Staged};
use r3dbrowser_core::extensions::store::Origin;
use r3dbrowser_core::extensions::{Cookie, Host, Script, System, api};
use r3dbrowser_widgets::extensions::{Place, dialogs};
use std::cell::Ref as Borrowed;
use std::path::Path;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;

/// How WebKit names the file of a rule list, before the list's own name.
const PREFIX: &str = "ContentRuleList-";
/// As long as the checksum at the end of that is.
const CHECKSUM: usize = 64;

impl shared::Tab<Shared> for Tab {
    fn id(&self) -> u32 {
        self.id
    }

    fn uri(&self) -> String {
        Tab::uri(self)
    }

    fn title(&self) -> String {
        self.page().title().into()
    }

    fn page(&self) -> Option<Rc<View>> {
        // Extensions run nothing in a tab that an AI agent drives, and get no message from it.
        self.view().filter(|_| !self.accounts.agent.controlled())
    }

    fn extension(&self) -> Option<String> {
        Tab::extension(self)
    }

    fn pinned(&self) -> bool {
        self.page().is_pinned()
    }

    fn edited(&self) -> bool {
        self.edited.get()
    }
}

impl shared::Window<Shared> for Browser {
    fn id(&self) -> u32 {
        self.id
    }

    fn shape(&self) -> (bool, i32, i32, &'static str) {
        let window = self.window();
        let state = if window.is_fullscreen() {
            "fullscreen"
        } else if window.is_maximized() {
            "maximized"
        } else {
            "normal"
        };
        // SAFETY: a plain call. GTK takes a window for one that is not used while its page is.
        let focused = unsafe { GetActiveWindow() } == self.hwnd();
        (focused, window.width(), window.height(), state)
    }

    fn set_state(&self, state: &str) {
        let window = self.window();
        match state {
            "minimized" => window.minimize(),
            "maximized" => window.maximize(),
            "fullscreen" => window.fullscreen(),
            _ => {
                window.unfullscreen();
                window.unmaximize();
                window.unminimize();
            }
        }
    }

    fn present(self: &Rc<Self>) {
        Browser::present(self);
    }

    fn tabs(&self) -> Vec<Rc<Tab>> {
        self.all.borrow().clone()
    }

    fn listed(&self) -> Vec<Rc<Tab>> {
        self.all_pages()
    }

    fn position(&self, tab: &Tab) -> i32 {
        self.view_of(tab).page_position(tab.page())
    }

    fn current(&self) -> Option<Rc<Tab>> {
        Browser::current(self)
    }

    fn add_tab(self: &Rc<Self>, uri: &str, title: &str) -> Rc<Tab> {
        let tab = Browser::add_tab(self, uri, None);
        if !title.is_empty() {
            tab.page().set_title(title);
        }
        tab
    }

    fn replace_tab(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str, owner: Option<String>) {
        tab.replace(uri, owner);
        if Browser::current(self).is_some_and(|front| Rc::ptr_eq(&front, tab)) && self.window().is_mapped() {
            tab.wake();
        }
        self.tab_changed(tab);
    }

    fn show_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        Browser::show_tab(self, tab);
    }

    fn close_tab(self: &Rc<Self>, tab: &Rc<Tab>) {
        self.close_page(tab.page());
    }

    fn pin_tab(self: &Rc<Self>, tab: &Rc<Tab>, pinned: bool) {
        self.view_of(tab).set_page_pinned(tab.page(), pinned);
    }

    fn open(self: &Rc<Self>, uri: &str) {
        Browser::open(self, uri, true);
    }
}

impl Shared {
    fn rules_folder(&self) -> PathBuf {
        self.data.join("extension-rules")
    }

    fn rules(&self) -> Result<&Rules> {
        let engine = self.engine_now()?;
        let rules = self.extensions.rules.get_or_init(|| {
            let folder = self.rules_folder();
            let _ = std::fs::create_dir_all(&folder);
            engine.rules(&folder)
        });
        rules.as_ref().context("This WebKit cannot filter what pages load")
    }

    /// Deletes the compiled rules of extensions that are gone, which Windows may not have let go of
    /// before.
    pub(super) async fn forget_old_rules(&self) {
        let installed: Vec<String> = self.extensions.registry.installed.borrow().keys().cloned().collect();
        sweep(self.rules_folder(), move |list| !installed.iter().any(|id| list.starts_with(id.as_str()))).await;
    }
}

/// Deletes the compiled lists with a name that `goes`. What a page still uses stays until later.
async fn sweep(folder: PathBuf, goes: impl Fn(&str) -> bool + Send + 'static) {
    let swept = gio::spawn_blocking(move || {
        for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if file.file_name().to_string_lossy().strip_prefix(PREFIX).is_some_and(&goes) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    });
    let _ = swept.await;
}

/// Whether `list` is a list of this name, whatever the rules in it.
fn is_of(list: &str, name: &str) -> bool {
    list.strip_prefix(name).and_then(|rest| rest.strip_prefix('-')).is_some_and(|sum| sum.len() == CHECKSUM)
}

/// Runs a script and gives what it returns, or what went wrong, as the C interface cannot.
fn wrapped(body: &str) -> String {
    format!(
        "try {{
            const value = await (async () => {{\n{body}\n}})();
            let text;
            try {{ text = JSON.stringify({{value}}) }} catch (_) {{}}
            return text ?? '{{}}';
        }} catch (e) {{ return JSON.stringify({{error: String(e)}}) }}"
    )
}

async fn answer(page: &View, body: &str, texts: &[(&str, &str)], world: Option<&str>) -> Result<Value> {
    let (sender, receiver) = oneshot::channel();
    page.call_in(world, &wrapped(body), texts, move |text| drop(sender.send(text)));
    let text = receiver.await.ok().flatten().context("The page is gone, or did not take the script")?;
    let mut answer: Value = serde_json::from_str(&text)?;
    match answer["error"].as_str() {
        Some(why) => Err(anyhow!("{why}")),
        None => Ok(answer["value"].take()),
    }
}

impl Host for Shared {
    type Window = Browser;
    type Tab = Tab;
    type Page = Rc<View>;
    type WeakPage = Weak<View>;
    type Reply = Reply;
    type Piece = Piece;
    type Filter = RuleList;
    type Links = Links;
    type Place = Place;
    type Room = Room;

    const SYSTEM: System = System { version: env!("CARGO_PKG_VERSION"), os: "win", keys: "windows", answers_in_text: true };

    fn extensions(&self) -> &Registry<Shared> {
        &self.extensions.registry
    }

    fn data_dir(&self) -> &Path {
        &self.data
    }

    fn settings(&self) -> Borrowed<'_, Settings> {
        self.settings.borrow()
    }

    fn change(&self, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.settings.borrow_mut());
        self.save_settings();
    }

    fn windows(&self) -> Vec<Rc<Browser>> {
        self.windows.borrow().iter().filter(|window| !window.private).cloned().collect()
    }

    fn front(self: &Rc<Self>) -> Option<Rc<Browser>> {
        Shared::front(self)
    }

    fn starting(&self) -> bool {
        !self.extensions.ready.get()
    }

    /// `connect` sees to it, as the first extension may come later.
    fn updates(&self) -> bool {
        false
    }

    /// With a notice of Windows, or in the browser's own line should Windows show none.
    fn notify(self: &Rc<Self>, key: &str, title: &str, text: Option<&str>, token: &str) -> Result<()> {
        let (this, clicked) = (Rc::downgrade(self), token.to_string());
        let shown = crate::desktop::notify(&self.data, &format!("extension {key}"), title, text.unwrap_or_default(), move || {
            if let Some(this) = this.upgrade() {
                r3dbrowser_core::extensions::api::notice_clicked::<Self>(&this, &clicked);
            }
        });
        if shown {
            return Ok(());
        }
        let window = Shared::front(self).context("There is no window")?;
        let text = [Some(title), text].into_iter().flatten().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(": ");
        window.note_for_extension(&text.chars().take(300).collect::<String>(), key, token);
        Ok(())
    }

    fn withdraw(&self, key: &str) {
        crate::desktop::withdraw(&format!("extension {key}"));
        self.windows.borrow().iter().for_each(|window| window.withdraw_note(key));
    }

    async fn fetch(url: &str, max: usize) -> Result<Vec<u8>> {
        let url = url.to_string();
        gio::spawn_blocking(move || net::get(&url, max)).await.map_err(|_| anyhow!("the download stopped"))?
    }

    fn color(css: &str) -> Option<[u8; 4]> {
        r3dbrowser_widgets::extensions::color(css)
    }

    #[cfg(test)]
    fn mozilla() -> String {
        tests::STORE.with_borrow(Clone::clone).unwrap_or_else(|| "https://addons.mozilla.org".into())
    }

    fn toolbar(window: &Rc<Browser>) {
        show_buttons(window);
    }

    fn popup(self: &Rc<Self>, window: &Rc<Browser>, rt: &Rc<Runtime>, path: &str) -> Result<()> {
        Popup::open(self, window, rt, path)
    }

    /// In a tab, where a page has all it needs. One that shows them already comes to the front.
    fn show_options(self: &Rc<Self>, rt: &Rc<Runtime>, _: Option<&Place>) -> Result<()> {
        let path = rt.options().context("No options page")?;
        let window = Shared::front(self).context("There is no window")?;
        let shown = window.all.borrow().iter().find(|tab| tab.extension().as_ref() == Some(&rt.id) && !tab.is_blank() && Tab::uri(tab).contains(path.trim_start_matches(['.', '/']))).cloned();
        match shown {
            Some(tab) => window.show_tab(&tab),
            None => drop(rt.open_tab(&window, path, true)),
        }
        Browser::present(&window);
        Ok(())
    }

    async fn ask_access(self: &Rc<Self>, place: Option<&Place>, name: &str, lines: &[String]) -> bool {
        dialogs::ask_access(place.unwrap_or(&None), name, lines).await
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

    /// A window of its own: nothing GTK draws can be seen on top of a page.
    fn anywhere(self: &Rc<Self>) -> Place {
        None
    }

    fn weak(page: &Rc<View>) -> Weak<View> {
        Rc::downgrade(page)
    }

    fn page(weak: &Weak<View>) -> Option<Rc<View>> {
        weak.upgrade()
    }

    fn address(page: &Rc<View>) -> String {
        page.uri()
    }

    fn is_loading(page: &Rc<View>) -> bool {
        page.is_loading()
    }

    fn is_in_use(page: &Rc<View>) -> bool {
        page.plays_sound() || page.captures()
    }

    fn load(page: &Rc<View>, uri: &str) {
        page.load(uri);
    }

    fn reload(page: &Rc<View>) {
        page.reload(false);
    }

    fn stop(page: &Rc<View>) {
        page.stop();
    }

    async fn run(page: &Rc<View>, source: &str, world: Option<&str>) -> Result<Value> {
        let (sender, receiver) = oneshot::channel();
        page.run_in(world, source, move |value| drop(sender.send(value)));
        receiver.await.context("The page is gone")?.map_err(|why| anyhow!("{why}"))
    }

    async fn call(page: &Rc<View>, body: &str, world: Option<&str>) -> Result<Value> {
        answer(page, body, &[], world).await
    }

    async fn picture(page: &Rc<View>) -> Result<Vec<u8>> {
        let (sender, receiver) = oneshot::channel();
        page.picture(move |picture| drop(sender.send(picture)));
        let picture = receiver.await.ok().flatten().context("The page gave no picture")?;
        let pixels = glib::Bytes::from_owned(picture.pixels);
        let texture = gdk::MemoryTexture::new(picture.width as i32, picture.height as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &pixels, picture.row);
        Ok(texture.save_to_png_bytes().to_vec())
    }

    fn in_tab(tab: &Rc<Tab>) -> Room {
        Room::Tab(tab.clone())
    }

    fn own_page(self: &Rc<Self>, rt: &Rc<Runtime>, own: Own, room: Room) -> Result<Rc<View>> {
        super::own_page(self, rt, own, room)
    }

    fn piece(script: &Script) -> Piece {
        Piece::of(script)
    }

    fn add(&self, _: &Runtime, pieces: &[Piece]) {
        if let Some(engine) = self.engine.get() {
            engine.add_pieces(pieces);
        }
    }

    fn remove(&self, _: &Runtime, pieces: &[Piece]) {
        if let Some(engine) = self.engine.get() {
            engine.remove_pieces(pieces);
        }
    }

    fn connect(self: &Rc<Self>, rt: &Rc<Runtime>) {
        if !self.extensions.kept_current.replace(true) {
            store::keep_current(self);
        }
        let Ok(engine) = self.engine_now() else { return };
        let (weak, owner) = (Rc::downgrade(rt), Rc::downgrade(self));
        // Before the scripts that post to it.
        let handler = engine.hear(&rt.world, move |message| match (owner.upgrade(), weak.upgrade()) {
            (Some(app), Some(rt)) => heard(&app, &rt, message),
            _ => shared::Reply::finish(Reply(message.reply), Err(anyhow!("Context closed"))),
        });
        rt.links.ordinary.replace(Some(handler));
        engine.add_pieces(&rt.pieces());
        self.observe_pages();
    }

    fn disconnect(&self, rt: &Runtime) {
        self.remove(rt, &rt.pieces());
        drop(rt.links.ordinary.take());
        let of_it = self.extensions.popup.borrow().as_ref().is_some_and(|popup| popup.extension() == rt.id);
        if of_it {
            self.extensions.close_popup();
        }
        self.observe_pages();
    }

    /// Windows lets no file be replaced while a page has it, so the name says what is in the list.
    /// The same rules are then also found again at the next start.
    async fn compile(&self, name: &str, json: Vec<u8>) -> Result<RuleList> {
        let rules = self.rules()?;
        let sum = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &json).context("No checksum")?;
        let full = format!("{name}-{sum}");
        let (sender, receiver) = oneshot::channel();
        rules.lookup(&full, move |list| drop(sender.send(list)));
        if let Some(list) = receiver.await.ok().flatten() {
            return Ok(list);
        }
        let (sender, receiver) = oneshot::channel();
        rules.compile(&full, String::from_utf8(json)?, move |list| drop(sender.send(list)));
        let list = receiver.await.ok().flatten().context("WebKit could not apply the network rules")?;
        let name = name.to_string();
        sweep(self.rules_folder(), move |list| is_of(list, &name) && *list != full).await;
        Ok(list)
    }

    async fn forget_rules(&self, id: &str) {
        let id = id.to_string();
        sweep(self.rules_folder(), move |list| list.starts_with(&id)).await;
    }

    fn apply_filters(&self) {
        let lists = self.extensions.registry.filters();
        // Without an extension that filters there is nothing to compile them with either.
        if let Some(Some(rules)) = self.extensions.rules.get() {
            rules.set_for_extensions(lists);
        }
    }

    async fn cookies(&self, uri: Option<&str>) -> Result<Vec<Cookie>> {
        let (sender, receiver) = oneshot::channel();
        self.engine_now()?.cookies(move |found| drop(sender.send(found)));
        let all = receiver.await.context("WebKit gave no cookies")?;
        let url = uri.map(url::Url::parse).transpose()?;
        Ok(all.into_iter().filter(|cookie| url.as_ref().map_or(!cookie.is_over(), |url| cookie.goes_to(url))).collect())
    }

    async fn set_cookie(&self, cookie: &Cookie) -> Result<()> {
        let (sender, receiver) = oneshot::channel();
        self.engine_now()?.set_cookie(cookie, move || _ = sender.send(()));
        receiver.await.context("WebKit took no cookie")
    }

    async fn delete_cookie(&self, cookie: &Cookie) -> Result<()> {
        let (sender, receiver) = oneshot::channel();
        self.engine_now()?.delete_cookie(cookie, move || _ = sender.send(()));
        receiver.await.context("WebKit deleted no cookie")
    }

    /// WebKit does not tell of changes where it uses curl, as on Windows, so they are looked for. That
    /// costs something only while an extension listens.
    fn watch_cookies(self: &Rc<Self>) {
        const EVERY: u32 = 3;
        let app = Rc::downgrade(self);
        glib::timeout_add_seconds_local(EVERY, move || match app.upgrade() {
            Some(app) => {
                api::cookies_changed(&app);
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }
}

impl r3dbrowser_widgets::extensions::Host for Shared {
    const MANAGE: (&'static str, &'static str) = ("Manage Extensions", "win.extensions");

    fn bar(window: &Browser) -> gtk::Box {
        window.extension_bar.clone()
    }

    fn toast(&self, text: &str) {
        if !settings_window::toast(text)
            && let Some(window) = Shared::front(self)
        {
            window.notify(text, None);
        }
    }

    fn menu_changed(window: &Rc<Browser>) {
        window.settle_keyboard();
    }
}

#[test]
fn compiled_rules_are_told_apart_by_their_names() {
    let sum = "0".repeat(CHECKSUM);
    assert!(is_of(&format!("abc-{sum}"), "abc") && is_of(&format!("abc-dynamic-{sum}"), "abc-dynamic"));
    for (list, name) in [(format!("abc-dynamic-{sum}"), "abc"), (format!("abcd-{sum}"), "abc"), ("abc-1".into(), "abc"), ("abc".into(), "abc")] {
        assert!(!is_of(&list, name), "{list} {name}");
    }
}
