//! Translating pages with Kagi Translate. The translation itself is the work of Kagi's own
//! extension, which the browser adds when it is first wanted. Here, as on Linux: noticing that
//! the page in front is in another language, the offer in its corner, and starting the extension.
use crate::address::host;
use crate::browser::Browser;
use crate::shared::Shared;
use crate::tab::Tab;
use gtk::glib::{self, clone};
use r3dbrowser_core::extensions::store::{self, Place};
use r3dbrowser_core::extensions::{Host, Known, known};
use r3dbrowser_core::translate::{self, name};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Kagi Translate in Mozilla's store: its ID there, and the name in its address.
const KAGI: &str = "{bd6be57d-91d7-41d2-b61d-3ba20f7942e5}";
const KAGI_PAGE: &str = "kagi-translate";
const SIGN_IN: &str = "https://kagi.com/signin";
/// What the panel in the page's corner is called.
pub const PANEL: &str = "translate";

/// What the page says its language is, and up to 1500 letters of its text. Only elements that
/// hold prose are read, and no layout is asked for.
const SAMPLE: &str = "let text = '';
    for (const e of document.querySelectorAll('p,h1,h2,h3,li,blockquote,dd')) {
        text += e.textContent + '\\n';
        if (text.length > 1500) break;
    }
    return JSON.stringify([document.documentElement.lang || '', text.slice(0, 1500)]);";

/// What a tab knows about translating its page.
#[derive(Default)]
pub struct State {
    /// The address of the page whose language was last looked at, so that coming back to a tab
    /// does not ask the page again.
    seen: RefCell<String>,
    /// The address of a page the user wants translated, which could not start yet: the
    /// extension was being added, or Kagi wanted a sign-in first. It starts when the tab is in
    /// front again with that page.
    waiting: RefCell<String>,
    /// Kagi's sign-in was opened for the page that waits.
    sent_to_sign_in: Cell<bool>,
    /// The site whose pages the user had translated in this tab, or put the offer away on.
    /// The first are translated as they open, the second are left alone.
    site: RefCell<(String, bool)>,
}

/// A window this wide has room for a page and its summary side by side.
const WIDE_ENOUGH: i32 = 1000;

impl Browser {
    /// Another page has arrived in a tab: what was known about the one before is gone.
    pub fn translation_arrived(&self, tab: &Tab) {
        tab.close_panel(PANEL); // It was about the page that is gone.
        tab.translate.seen.take();
    }

    /// Looks at the language of the page in front, once per page, and translates it or offers to.
    pub fn consider_translation(self: &Rc<Self>, tab: &Rc<Tab>) {
        let state = &tab.translate;
        let Some(view) = tab.view().filter(|view| !view.is_loading()) else { return };
        let uri = view.shown();
        let front = self.current().is_some_and(|current| Rc::ptr_eq(&current, tab));
        // Extensions stay out of private windows.
        if !front || self.private || tab.failed() || tab.extension().is_some() || !uri.starts_with("http") {
            return;
        }
        let waiting = state.waiting.take();
        if waiting == uri {
            state.seen.replace(uri);
            let (this, tab) = (self.clone(), tab.clone());
            glib::spawn_future_local(async move {
                // Back from Kagi's sign-in without an account: it is not sent there again.
                if !tab.translate.sent_to_sign_in.take() || signed_in(&this).await {
                    this.translate(tab, false).await;
                }
            });
            return;
        }
        let (target, never) = {
            let settings = self.settings.borrow();
            if !settings.offer_translation && settings.always_translate.is_empty() {
                return;
            }
            (translate::target(&settings.translate_into), settings.never_translate.contains(&host(&uri)))
        };
        if never || state.seen.replace(uri.clone()) == uri {
            return;
        }
        let (this, tab, asked) = (Rc::downgrade(self), Rc::downgrade(tab), view.clone());
        view.call(SAMPLE, &[], move |answer| {
            let (Some(this), Some(tab)) = (this.upgrade(), tab.upgrade()) else { return };
            let Some((declared, sample)) = answer.and_then(|answer| serde_json::from_str::<(String, String)>(&answer).ok()) else { return };
            // The answer is about the page that was asked, which may be gone by now.
            if asked.shown() != uri || tab.view().as_ref() != Some(&asked) {
                return;
            }
            let Some(language) = translate::page_language(&declared, &sample, target).filter(|language| *language != target) else { return };
            // Later: this is called from inside WebKit, and a window may be about to open.
            glib::idle_add_local_once(move || this.found_language(&tab, language, &host(&uri)));
        });
    }

    /// The page in front is in `language`, which is not the user's.
    fn found_language(self: &Rc<Self>, tab: &Rc<Tab>, language: &'static str, site: &str) {
        let (always, offer) = {
            let settings = self.settings.borrow();
            (settings.always_translate.contains(language), settings.offer_translation)
        };
        let here = tab.translate.site.borrow().clone();
        let wanted_here = here.0 == site && here.1;
        if always || wanted_here {
            let (this, tab) = (self.clone(), tab.clone());
            glib::spawn_future_local(async move {
                // Where it cannot start by itself, for want of the extension or a sign-in, it is offered.
                if !this.clone().translate(tab.clone(), true).await && offer {
                    this.offer_translation(&tab, language);
                }
            });
        } else if offer && here.0 != site {
            self.offer_translation(tab, language);
        }
    }

    fn offer_translation(self: &Rc<Self>, tab: &Rc<Tab>, language: &'static str) {
        let start: Box<dyn Fn()> = Box::new(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            move || {
                glib::spawn_future_local(async move {
                    this.translate(tab, false).await;
                });
            }
        ));
        let always: Box<dyn Fn()> = Box::new(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            move || {
                this.settings.borrow_mut().always_translate.insert(language.into());
                this.save_settings();
                glib::spawn_future_local(async move {
                    this.translate(tab, false).await;
                });
            }
        ));
        let never: Box<dyn Fn()> = Box::new(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            move || {
                this.settings.borrow_mut().never_translate.insert(host(&tab.uri()));
                this.save_settings();
            }
        ));
        let into = translate::target(&self.settings.borrow().translate_into);
        let text = format!("This page is in {}. Kagi Translate can put it into {}.", name(language), name(into));
        let always_label = format!("Always Translate {}", name(language));
        tab.show_panel(PANEL, "Translate This Page?", &text, vec![("Translate", start), (&always_label, always), ("Never for This Site", never)]);
        // Put away with its close button, the offer stays away on this site until the tab closes.
        tab.translate.site.replace((host(&tab.uri()), false));
    }

    /// Translates the page of the tab in front, whatever its language: the Translate Page command.
    pub fn translate_page(self: &Rc<Self>) {
        let Some(tab) = self.current() else { return };
        if self.private {
            return self.notify("Kagi Translate stays out of private windows, as all extensions do", None);
        }
        if tab.view().is_none() || !tab.uri().starts_with("http") {
            return self.notify("The tab in front has no web page", None);
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            this.translate(tab, false).await;
        });
    }

    /// Has Kagi's extension translate the tab's page, and says whether it was started. `unasked`
    /// is a translation the browser starts by itself, which never opens a dialog or another tab.
    async fn translate(self: Rc<Self>, tab: Rc<Tab>, unasked: bool) -> bool {
        let app: &Rc<Shared> = &self;
        let uri = tab.uri();
        tab.close_panel(PANEL);
        let runtime = match known(&**app, KAGI) {
            Known::Running(runtime) => runtime,
            Known::Off | Known::Missing if unasked => return false,
            Known::Off => {
                self.notify("Kagi Translate is switched off in Settings, under Extensions", None);
                return false;
            }
            Known::Missing => {
                // Its pages are loaded again once it is added, and this tab is one of them.
                tab.translate.waiting.replace(uri);
                match store::add(app, &None, &Place::Mozilla(KAGI_PAGE.into())).await {
                    Ok(true) => {
                        // A page that is kept as it is, for what was typed into it, loads nothing.
                        glib::timeout_future(std::time::Duration::from_millis(1500)).await;
                        self.consider_translation(&tab);
                    }
                    Ok(false) => drop(tab.translate.waiting.take()),
                    Err(why) => {
                        tab.translate.waiting.take();
                        self.notify(&format!("Could not add Kagi Translate: {why:#}"), None);
                    }
                }
                return false;
            }
        };
        // Kagi translates for people with an account, of which the free kind is enough.
        if !signed_in(&self).await {
            if !unasked {
                tab.translate.waiting.replace(uri);
                tab.translate.sent_to_sign_in.set(true);
                let new = self.add_tab(SIGN_IN, Some(tab.page()));
                self.tabs.set_selected_page(new.page());
                self.notify("Sign in to Kagi, then come back to the tab to translate", None);
            }
            return false;
        }
        if tab.uri() != uri {
            return false;
        }
        if !self.current().is_some_and(|current| Rc::ptr_eq(&current, &tab)) {
            // The extension translates the tab in front. This one waits its turn.
            tab.translate.waiting.replace(uri);
            return false;
        }
        // The extension has a language of its own to translate into; the one chosen in the
        // browser's settings takes its place.
        let chosen = translate::code(&self.settings.borrow().translate_into);
        if let Some(language) = chosen
            && let Err(why) = runtime.set_local(app, json!({ "kagi_translate_default_target_language": language })).await
        {
            eprintln!("R3DBrowser: Kagi Translate was not told the language: {why:#}");
        }
        let started = runtime.command(app, "translate_page");
        if started {
            tab.translate.site.replace((host(&uri), true));
        } else {
            self.notify("This version of Kagi Translate cannot be started from here", None);
        }
        started
    }
}

/// Whether the browser holds Kagi's session cookie. Only its presence is looked at.
async fn signed_in(browser: &Browser) -> bool {
    let app: &Rc<Shared> = browser;
    let cookies = Host::cookies(&**app, None).await.unwrap_or_default();
    cookies.iter().any(|cookie| cookie.name == "kagi_session" && cookie.domain.trim_start_matches('.').ends_with("kagi.com"))
}

/// Kagi's summary of the page in front, in the tab after it. Narrow windows on Linux show it so
/// too; there is no split view here yet for the wide ones.
impl Browser {
    /// Whether the page in front is one Kagi can summarize.
    pub fn can_summarize(&self) -> bool {
        self.current().is_some_and(|tab| r3dbrowser_core::summarize::public(&tab.uri()))
    }

    /// Summarizes the page in front: the Summarize with Kagi command.
    pub fn summarize_page(self: &Rc<Self>) {
        if let Some(tab) = self.current() {
            self.summarize(&tab, &tab.uri());
        }
    }

    /// Opens Kagi's summary of `page` next to `tab`: beside it in a split view, so the page
    /// stays readable, or in the next tab when the window is narrow or the tab is in a split
    /// view already. It uses the cookies of the window it is in: a private window's own, where
    /// Kagi asks to sign in first.
    pub fn summarize(self: &Rc<Self>, tab: &Rc<Tab>, page: &str) {
        let key_moments = self.settings.borrow().summary_key_moments;
        let Some(address) = r3dbrowser_core::summarize::address(page, key_moments) else {
            return self.notify("Kagi can only summarize public web pages", None);
        };
        let summary = self.add_tab(&address, Some(tab.page()));
        summary.page().set_title("Kagi Summary");
        if self.in_front(tab) && self.split_side(tab).is_none() && !self.is_app() && gtk::prelude::WidgetExt::width(self.window()) >= WIDE_ENOUGH {
            self.split(tab, &summary);
        } else {
            self.select(&summary);
        }
    }
}
