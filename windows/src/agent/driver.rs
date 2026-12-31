//! The page of a controlled tab as WebKit for Windows has it. What the tools do with it is in
//! core/src/agent/page.rs, the same as on Linux.
use crate::browser::Browser;
use crate::covers;
use crate::tab::Tab;
use crate::webkit::extension::{self, Stage};
use crate::webkit::{Answer, Cancel, Events, FilesWanted, Frame, Going, Progress, Question, Ref, SignIn, SiteRules, Unverified, View};
use anyhow::{Context, Result};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::agent::{self as shared, Control};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;

/// Asks the script that keeps the console for its lines (console.js). In the world of the driver,
/// which hears what that one answers into the document.
const CONSOLE: &str = r#"let lines = "[]";
const hear = event => { if (typeof event.detail === "string") lines = event.detail; };
document.addEventListener("r3d-console-lines", hear);
document.dispatchEvent(new Event("r3d-console"));
document.removeEventListener("r3d-console-lines", hear);
return lines;"#;

/// A dialog of a page's script that waits for the agent.
pub struct Asked {
    question: Question,
    answer: RefCell<Option<Answer>>,
}

impl Asked {
    pub fn new(question: Question, answer: Answer) -> Self {
        Self { question, answer: RefCell::new(Some(answer)) }
    }

    fn close(&self, with: Option<String>) {
        if let Some(answer) = self.answer.take() {
            answer(with);
        }
    }
}

impl shared::Dialog for Asked {
    fn message(&self) -> String {
        match &self.question {
            Question::Alert(message) | Question::Confirm(message) | Question::Prompt(message, _) => message.clone(),
        }
    }

    fn answer(&self, accept: bool, text: &str) {
        self.close(match self.question {
            Question::Prompt(..) => accept.then(|| text.to_string()),
            _ => accept.then(String::new),
        });
    }

    fn dismiss(&self) {
        self.close(None);
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.close(None); // WebKit waits for an answer as long as the page is there.
    }
}

/// A load that WebKit was asked for is cancelled when another takes its place.
const CANCELLED: i32 = -999;
/// How long a page that was asked for may take to begin, and a step in the history to show
/// whether it loads a page or only moves within the one that is there.
const TO_BEGIN: Duration = Duration::from_secs(25);
const TO_STEP: Duration = Duration::from_millis(500);

/// One connection's hold on one tab.
pub struct Grant {
    pub control: Rc<Control<Asked>>,
    /// The agent asked the page to go somewhere, and the page has not said yet that it does:
    /// WebKit tells of a load only once it has begun. Counted, so that each wait ends by itself.
    expecting: Cell<u32>,
}

impl Grant {
    pub fn new(owner: u32) -> Self {
        Self { control: Rc::new(Control::new(owner, shared::next_id())), expecting: Cell::default() }
    }

    fn expects(&self) -> bool {
        self.expecting.get() != 0
    }

    /// The page has said what it does, or nothing is to be expected of it any more.
    fn settled(&self) {
        self.expecting.set(0);
    }

    /// Something was asked of the page that it begins within `limit`, or not at all.
    fn expect(self: &Rc<Self>, limit: Duration) {
        thread_local!(static NEXT: Cell<u32> = const { Cell::new(1) });
        let number = NEXT.replace(NEXT.get().wrapping_add(1).max(1));
        self.expecting.set(number);
        let grant = Rc::downgrade(self);
        glib::timeout_add_local_once(limit, move || {
            if let Some(grant) = grant.upgrade().filter(|grant| grant.expecting.get() == number) {
                grant.settled();
                grant.control.changed();
            }
        });
    }
}

/// What WebKit tells of a controlled page: the tab hears it as of any page, but for what an agent
/// must not set off, and the agent's control hears how the page comes along.
///
/// Every method of `Events` is passed on here, also those with an answer of their own: one that
/// is added to it has to be added here too, or a controlled tab does not have it.
pub struct Watch {
    pub tab: Weak<Tab>,
    pub grant: Rc<Grant>,
    /// The tab's own link to its page.
    pub inner: Rc<dyn Events>,
}

impl Events for Watch {
    fn changed(&self) {
        self.inner.changed();
        self.grant.control.changed();
    }

    fn started(&self) {
        self.inner.started();
        self.grant.settled();
        // What the page before still waited for is not waited for any longer.
        self.grant.control.attached();
        self.grant.control.load_started();
    }

    fn answered(&self, uri: &str) {
        self.inner.answered(uri);
    }

    fn arrived(&self) {
        self.inner.arrived();
        self.grant.control.changed();
    }

    fn finished(&self) {
        self.inner.finished();
        self.grant.control.changed();
    }

    fn moved(&self) {
        self.inner.moved();
        self.grant.settled();
        self.grant.control.changed();
    }

    fn failed(&self, uri: &str, code: i32, why: &str) {
        // What ends as another page is asked for is the page before, not the one that was asked for.
        if code == CANCELLED && self.grant.expects() {
            self.grant.control.changed();
        } else {
            self.grant.settled();
            self.grant.control.load_failed();
        }
        self.inner.failed(uri, code, why);
    }

    fn unverified(&self, found: Unverified) {
        self.inner.unverified(found);
    }

    /// Only to the web, and into frames that are empty: never to a file, an extension's page or
    /// one of the browser's own.
    fn may_go(&self, to: &Going) -> bool {
        let may = shared::may_go(to.uri) && self.inner.may_go(to);
        if !may && to.whole_page {
            // WebKit says nothing more of a page it was not let go to.
            self.grant.settled();
            self.grant.control.load_failed();
        }
        may
    }

    fn loads(&self, load: extension::Load) {
        match load.stage {
            Stage::Sent => self.grant.control.resource_started(),
            Stage::Finished | Stage::Failed => self.grant.control.resource_finished(),
            Stage::Answered => {}
        }
        self.inner.loads(load);
    }

    fn menu(&self, hit: &extension::Hit, webkit: &[extension::Entry]) -> Option<Vec<extension::Line>> {
        self.inner.menu(hit, webkit)
    }

    fn menu_chosen(&self, number: usize) {
        self.inner.menu_chosen(number);
    }

    /// The page's own menu, without a gesture to wait for.
    fn turns_down_menu(&self, _: &extension::Hit) -> bool {
        false
    }

    fn crashed(&self) {
        self.grant.settled();
        self.grant.control.load_failed();
        self.inner.crashed();
    }

    /// No window that a controlled page opens: it would be a tab that nobody shared.
    fn new_page(&self, _: Ref, _: &crate::webkit::Opening) -> Option<Rc<View>> {
        None
    }

    fn close(&self) {
        self.inner.close();
    }

    fn message(&self, origin: &str, text: &str) {
        self.inner.message(origin, text);
    }

    fn cookie_popup(&self, message: &str) -> Option<String> {
        self.inner.cookie_popup(message)
    }

    fn rules(&self, uri: &str) -> SiteRules {
        self.inner.rules(uri)
    }

    fn print(&self, frame: Frame) {
        self.inner.print(frame);
    }

    fn key(&self, message: &MSG) {
        self.inner.key(message);
    }

    /// The agent answers what the page asks, with `handle_dialog`. No window is shown.
    fn ask(&self, _: &str, question: Question, answer: Answer) {
        self.grant.control.asked(Asked::new(question, answer));
    }

    fn window_size(&self) -> (f64, f64) {
        self.inner.window_size()
    }

    /// The bars stay: they say that the tab is controlled, and how to stop it.
    fn enter_full_screen(&self, ready: Box<dyn FnOnce()>) {
        let tab = self.tab.clone();
        // Later, as the tab does it: WebKit takes no for an answer only afterwards.
        glib::idle_add_local_once(move || {
            ready();
            if let Some(view) = tab.upgrade().and_then(|tab| tab.view()) {
                view.leave_full_screen();
            }
        });
    }

    fn left_full_screen(&self) {
        self.inner.left_full_screen();
    }

    fn broke_off(&self) {
        self.inner.broke_off();
    }

    fn ended(&self) {
        self.grant.settled();
        self.grant.control.load_failed();
        self.inner.ended();
    }

    fn over_link(&self, link: Option<&str>) {
        self.inner.over_link(link);
    }

    fn swiped(&self, forward: bool) {
        self.inner.swiped(forward);
    }

    fn found(&self, count: u32) {
        self.inner.found(count);
    }

    /// The agent answers this as it does any other question of the page.
    fn may_leave(&self, answer: Box<dyn FnOnce(bool)>) {
        let question = Question::Confirm("Leave this page? What was typed there may be lost.".into());
        self.grant.control.asked(Asked::new(question, Box::new(move |leave| answer(leave.is_some()))));
    }

    // What only the user can answer, or fill in: with nobody there it is refused.

    fn asks(&self, asked: crate::webkit::asks::Asked) {
        if !super::headless() {
            self.inner.asks(asked);
        }
    }

    fn sign_in(&self, to: SignIn) {
        if !super::headless() {
            self.inner.sign_in(to);
        }
    }

    fn choose_files(&self, wanted: FilesWanted, answer: Box<dyn FnOnce(Vec<PathBuf>)>) {
        if super::headless() { answer(vec![]) } else { self.inner.choose_files(wanted, answer) }
    }

    fn picker(&self, request: &str) {
        if !super::headless() {
            self.inner.picker(request);
        }
    }

    fn gets_files(&self) -> bool {
        self.inner.gets_files()
    }

    fn not_gotten(&self, why: &str) {
        self.inner.not_gotten(why);
    }

    fn download(&self, from: &str, suggested: &str, size: i64, cancel: Cancel) -> Option<(PathBuf, Rc<dyn Progress>)> {
        self.inner.download(from, suggested, size, cancel)
    }
}

/// The page of a controlled tab, for the tools.
pub struct Driven {
    pub view: Rc<View>,
    pub grant: Rc<Grant>,
    pub browser: Rc<Browser>,
}

impl shared::Page for Driven {
    fn load(&self, uri: &str) {
        self.grant.expect(TO_BEGIN);
        let (view, uri) = (self.view.clone(), uri.to_string());
        // Not before the ad blocker has found its lists, as with any page.
        self.browser.once_pages_may_load(move || view.load(&uri));
    }

    fn can_go_back(&self) -> bool {
        self.view.can_go_back()
    }

    fn go_back(&self) {
        self.view.back();
        self.grant.expect(TO_STEP);
    }

    fn can_go_forward(&self) -> bool {
        self.view.can_go_forward()
    }

    fn go_forward(&self) {
        self.view.forward();
        self.grant.expect(TO_STEP);
    }

    fn reload(&self) {
        self.grant.expect(TO_BEGIN);
        self.view.reload(false);
    }

    fn is_loading(&self) -> bool {
        self.view.is_loading() || self.grant.expects()
    }

    fn uri(&self) -> String {
        self.view.uri()
    }

    async fn console(&self) -> Result<Vec<String>> {
        let (said, heard) = futures_channel::oneshot::channel();
        self.view.call_in(Some(shared::WORLD), CONSOLE, &[], move |lines| drop(said.send(lines)));
        Ok(shared::console_lines(&heard.await.ok().flatten().unwrap_or_default()))
    }

    async fn screenshot(&self, full_page: bool) -> Result<glib::Bytes> {
        if full_page {
            return crate::saving::whole_page(&self.view).await.map_err(|why| anyhow::anyhow!("Could not capture the page: {why}"));
        }
        let picture = covers::picture(&self.view).await.context("The page gave no picture")?;
        let drawn = gio::spawn_blocking(move || {
            let pixels = glib::Bytes::from_owned(picture.pixels);
            let texture = gdk::MemoryTexture::new(picture.width as i32, picture.height as i32, gdk::MemoryFormat::B8g8r8a8Premultiplied, &pixels, picture.row);
            texture.save_to_png_bytes()
        });
        drawn.await.map_err(|_| anyhow::anyhow!("The picture could not be packed"))
    }

    async fn call(&self, world: &str, body: &str, request: String) -> Result<String> {
        let (said, heard) = futures_channel::oneshot::channel();
        self.view.call_in(Some(world), body, &[("request", &request)], move |answer| drop(said.send(answer)));
        heard.await.ok().flatten().context("The script gave no answer")
    }
}

#[cfg(test)]
mod tests {
    /// What is left out here would be missing in a tab that an agent drives, and nobody would be told:
    /// `Events` has an answer of its own for most of it.
    #[test]
    fn everything_a_page_tells_is_passed_on() {
        let methods = |source: &str, start: &str| -> Vec<String> {
            let body = source.split_once(start).expect(start).1.split_once("\n}\n").unwrap().0;
            let named = body.lines().filter_map(|line| line.strip_prefix("    fn "));
            named.map(|line| line.split('(').next().unwrap().to_string()).collect()
        };
        let source = |text: &str| text.replace("\r\n", "\n");
        let told = methods(&source(include_str!("../webkit.rs")), "pub trait Events {");
        let passed = methods(&source(include_str!("driver.rs")), "impl Events for Watch {");
        let missing: Vec<_> = told.iter().filter(|name| !passed.contains(name)).collect();
        assert!(told.len() > 30 && missing.is_empty(), "not passed on: {missing:?}");
    }
}
