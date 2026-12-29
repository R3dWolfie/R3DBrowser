//! Pages that an AI agent drives. They keep the cookies and site data of the ordinary tabs, or of
//! their tab's container, as the user's sign-ins are what an agent is let in for, but nothing else
//! of them: their page processes are of a pool of their own, which no ordinary or private page is
//! ever in, and what is added to their pages is a list of its own, without anything of an extension.
use super::*;
use r3dbrowser_core::agent::{GUARD, WORLD as DRIVER};

/// Hands on what the page logs. See the script itself for what a page can do to it.
const CONSOLE: &str = include_str!("../agent/console.js");

/// The pool of processes, and what is added to their pages (which `Contents` keeps). Made when a
/// tab is first given to an agent.
#[derive(Default)]
pub(super) struct Agents(RefCell<Option<(Owned, Ref)>>);

impl Contents {
    /// What a controlled page is given: the browser's own scripts and the ad blocker's lists, as a
    /// private page, and before them the guard of password fields and the console's log.
    fn add_agent(&self) -> Ref {
        let content = Self::new_controller();
        extension::Piece::script(GUARD, AT_DOCUMENT_START, false, Some(DRIVER)).add(content.0);
        extension::Piece::script(CONSOLE, AT_DOCUMENT_START, true, None).add(content.0);
        self.ours.borrow().iter().for_each(|piece| piece.add(content.0));
        let page = content.0;
        self.agent.replace(Some(content));
        self.apply_lists();
        page
    }
}

impl Engine {
    /// What a controlled page is made with, for the cookies and site data in `store`.
    fn agent(&self, store: Ref) -> Owned {
        let mut made = self.agents.0.borrow_mut();
        let (context, content) = made.get_or_insert_with(|| {
            let context = Owned(wk!(WKContextConfigurationCreate()));
            (Owned(wk!(WKContextCreateWithConfiguration(context.0))), self.contents.add_agent())
        });
        Self::configure(&Owned::also(store), context, &self.preferences, *content)
    }

    /// Whether any page was made for an agent in this run.
    #[cfg(test)]
    pub fn drives_pages(&self) -> bool {
        self.agents.0.borrow().is_some()
    }
}

impl View {
    /// A page for a tab that an agent controls. With a container's number and folder, it keeps
    /// what sites store where that container's other tabs do.
    pub fn for_agent(engine: &Engine, container: Option<(u32, &Path)>, parent: HWND, events: Rc<dyn Events>) -> Rc<Self> {
        let store = match container {
            Some((id, data)) => wk!(WKPageConfigurationGetWebsiteDataStore(engine.container(id, data))),
            None => engine.store.0,
        };
        let view = Self::for_page(engine.agent(store).0, parent, events);
        match container {
            Some((id, _)) => engine.tell_container_about_cookies(id),
            None => engine.tell_about_cookies(false),
        }
        view
    }

    /// A load was asked for. WebKit says so itself only once the page has begun to answer.
    pub fn expect_load(&self) {
        self.loading.set(true);
    }

    /// The process its page is in.
    #[cfg(test)]
    pub fn process(&self) -> u32 {
        wk!(WKPageGetProcessIdentifier(self.page))
    }
}
