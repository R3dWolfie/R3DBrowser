//! Translating pages with Kagi Translate. The translation itself is the work of Kagi's own
//! extension, which the browser adds when it is first wanted. Here: noticing that the page in
//! front is in another language, the offer in its corner, and starting the extension.
use super::{Browser, Tab, WORLD, host};
use crate::extensions::{self, Known};
use crate::preferences::{self, Prefs, Removable};
use crate::translate::{self, languages, name};
use adw::prelude::*;
use gtk::glib::{self, clone};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webkit6::LoadEvent;
use webkit6::prelude::*;

/// Kagi Translate in Mozilla's store: its ID there, and the name in its address.
const KAGI: &str = "{bd6be57d-91d7-41d2-b61d-3ba20f7942e5}";
const KAGI_PAGE: &str = "kagi-translate";
const SIGN_IN: &str = "https://kagi.com/signin";
/// What the panel in the page's corner is called.
const PANEL: &str = "translate";

/// What the page says its language is, and up to 1500 letters of its text. Only elements that
/// hold prose are read, and no layout is asked for.
const SAMPLE: &str = "(() => {
    let text = '';
    for (const e of document.querySelectorAll('p,h1,h2,h3,li,blockquote,dd')) {
        text += e.textContent + '\\n';
        if (text.length > 1500) break;
    }
    return JSON.stringify([document.documentElement.lang || '', text.slice(0, 1500)]);
})()";

/// What a tab knows about translating its page.
#[derive(Default)]
pub(super) struct State {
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

impl Browser {
    /// Follows a tab's page as it loads. Only the tab in front is ever looked at.
    pub(super) fn translation_load_changed(self: &Rc<Self>, tab: &Rc<Tab>, event: LoadEvent) {
        match event {
            LoadEvent::Committed => {
                tab.close_panel(PANEL); // It was about the page that is gone.
                tab.translate.seen.take();
            }
            LoadEvent::Finished => self.consider_translation(tab),
            _ => {}
        }
    }

    /// Looks at the language of the page in front, once per page, and translates it or offers to.
    pub(super) fn consider_translation(self: &Rc<Self>, tab: &Rc<Tab>) {
        let state = &tab.translate;
        let view = tab.view.borrow().clone();
        let Some(view) = view.filter(|v| !v.is_loading()) else { return };
        let uri = view.uri().unwrap_or_default().to_string();
        let front = self.current().is_some_and(|current| Rc::ptr_eq(&current, tab));
        // Extensions stay out of private windows and of tabs an agent drives.
        if !front || self.private || tab.controlled() || tab.extension.borrow().is_some() || !uri.starts_with("http") {
            return;
        }
        let waiting = state.waiting.take();
        if waiting == uri {
            state.seen.replace(uri);
            let (this, tab) = (self.clone(), tab.clone());
            glib::spawn_future_local(async move {
                // Back from Kagi's sign-in without an account: it is not sent there again.
                if !tab.translate.sent_to_sign_in.take() || signed_in(&this.app).await {
                    this.translate(tab, false).await;
                }
            });
            return;
        }
        let (target, never) = {
            let settings = self.app.settings.borrow();
            if !settings.offer_translation && settings.always_translate.is_empty() {
                return;
            }
            (translate::target(&settings.translate_into), settings.never_translate.contains(&host(&uri)))
        };
        if never || state.seen.replace(uri.clone()) == uri {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            async move {
                let Ok(answer) = view.evaluate_javascript_future(SAMPLE, Some(WORLD), None).await else { return };
                let Ok((declared, sample)) = serde_json::from_str::<(String, String)>(answer.to_str().as_str()) else { return };
                // The answer is about the page that was asked, which may be gone by now.
                if view.uri().as_deref() != Some(uri.as_str()) || tab.view.borrow().as_ref() != Some(&view) {
                    return;
                }
                let Some(language) = translate::page_language(&declared, &sample, target).filter(|l| *l != target) else { return };
                this.found_language(&tab, language, &host(&uri));
            }
        ));
    }

    /// The page in front is in `language`, which is not the user's.
    fn found_language(self: &Rc<Self>, tab: &Rc<Tab>, language: &'static str, site: &str) {
        let (always, offer) = {
            let settings = self.app.settings.borrow();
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
                this.app.change(|s| {
                    s.always_translate.insert(language.into());
                });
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
                let site = host(&tab.uri());
                this.app.change(|s| {
                    s.never_translate.insert(site);
                });
            }
        ));
        let into = translate::target(&self.app.settings.borrow().translate_into);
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
            return self.toast("Kagi Translate stays out of private windows, as all extensions do");
        }
        if tab.view.borrow().is_none() || !tab.uri().starts_with("http") {
            return self.toast("The tab in front has no web page");
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            this.translate(tab, false).await;
        });
    }

    /// Has Kagi's extension translate the tab's page, and says whether it was started. `unasked`
    /// is a translation the browser starts by itself, which never opens a dialog or another tab.
    async fn translate(self: Rc<Self>, tab: Rc<Tab>, unasked: bool) -> bool {
        let app = &self.app;
        let uri = tab.uri();
        tab.close_panel(PANEL);
        let runtime = match extensions::known(app, KAGI) {
            Known::Running(runtime) => runtime,
            Known::Off | Known::Missing if unasked => return false,
            Known::Off => {
                self.toast("Kagi Translate is switched off in Settings, under Extensions");
                return false;
            }
            Known::Missing => {
                // Its pages are loaded again once it is added, and this tab is one of them.
                tab.translate.waiting.replace(uri);
                let place = extensions::store::Place::Mozilla(KAGI_PAGE.into());
                match extensions::store::add(app, self.window.upcast_ref(), &place).await {
                    Ok(true) => {
                        // A page that is kept as it is, for what was typed into it, loads nothing.
                        glib::timeout_future(std::time::Duration::from_millis(1500)).await;
                        self.consider_translation(&tab);
                    }
                    Ok(false) => drop(tab.translate.waiting.take()),
                    Err(e) => {
                        tab.translate.waiting.take();
                        self.toast(&format!("Could not add Kagi Translate: {e:#}"));
                    }
                }
                return false;
            }
        };
        // Kagi translates for people with an account, of which the free kind is enough.
        if !signed_in(app).await {
            if !unasked {
                tab.translate.waiting.replace(uri);
                tab.translate.sent_to_sign_in.set(true);
                let new = self.add_tab(SIGN_IN, SIGN_IN, Some(&tab.page));
                self.select(&new);
                self.toast("Sign in to Kagi, then come back to the tab to translate");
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
        let chosen = translate::code(&app.settings.borrow().translate_into);
        if let Some(language) = chosen
            && let Err(e) = runtime.set_local(app, json!({ "kagi_translate_default_target_language": language })).await
        {
            eprintln!("R3DBrowser: Kagi Translate was not told the language: {e:#}");
        }
        let started = runtime.command(app, "translate_page");
        if started {
            tab.translate.site.replace((host(&uri), true));
        } else {
            self.toast("This version of Kagi Translate cannot be started from here");
        }
        started
    }
}

/// Whether the browser holds Kagi's session cookie. Only its presence is looked at.
async fn signed_in(app: &crate::app::App) -> bool {
    let Some(cookies) = app.session.cookie_manager() else { return false };
    let found = cookies.cookies_future("https://kagi.com/").await.unwrap_or_default();
    found.into_iter().any(|mut cookie| cookie.name().is_some_and(|name| name == "kagi_session"))
}

// ---- Settings ----

/// The translation settings, for the General page.
pub(crate) fn settings(prefs: &Rc<Prefs>, page: &adw::PreferencesPage) {
    let app = &prefs.app;
    let chosen = app.settings.borrow().translate_into.clone();
    let group = prefs.group(page, "Translation", "With Kagi Translate, which needs a Kagi account. The free kind is enough.");
    let system = format!("System language ({})", name(translate::target("")));
    let mut names = vec![system.as_str()];
    names.extend(languages().map(|l| l.1));
    let at = languages().position(|l| l.0 == chosen).map_or(0, |at| at + 1);
    group.add(&preferences::choice("Translate pages into", "", &names, at, {
        let app = app.clone();
        move |at| {
            let code = at.checked_sub(1).and_then(|at| languages().nth(at)).map_or("", |l| l.0);
            app.change(|s| s.translate_into = code.into());
        }
    }));
    group.add(&preferences::switch(
        app,
        "Offer to translate pages",
        "When the page in front is in another language",
        |s| s.offer_translation,
        |s, on| s.offer_translation = on,
    ));

    let group = prefs.group(page, "Summaries", "Summarize with Kagi shows Kagi's summary of a page beside it. It needs a Kagi subscription.");
    let at = usize::from(app.settings.borrow().summary_key_moments);
    group.add(&preferences::choice("Summarize pages as", "", &["A summary", "Key moments"], at, {
        let app = app.clone();
        move |at| app.change(|s| s.summary_key_moments = at == 1)
    }));

    let group = prefs.group(page, "Languages Always Translated", "Their pages are translated as they open.");
    let mut names = vec!["Choose a language"];
    names.extend(languages().map(|l| l.1));
    let add = preferences::choice("Add a language", "", &names, 0, |_| {});
    group.add(&add);
    let list = Removable::new(
        &group,
        "No languages yet",
        clone!(
            #[weak]
            app,
            #[upgrade_or_default]
            move || {
                let settings = app.settings.borrow();
                let mut items: Vec<_> = settings.always_translate.iter().map(|code| (name(code).to_string(), String::new(), code.clone())).collect();
                items.sort();
                items
            }
        ),
        clone!(
            #[weak]
            app,
            move |code| app.change(|s| {
                s.always_translate.remove(code);
            })
        ),
    );
    add.connect_selected_notify(clone!(
        #[weak]
        app,
        move |add| {
            let Some((code, _)) = (add.selected() as usize).checked_sub(1).and_then(|at| languages().nth(at)) else { return };
            app.change(|s| {
                s.always_translate.insert(code.into());
            });
            list.refresh();
            add.set_selected(0);
        }
    ));

    let group = prefs.group(page, "Sites Never Translated", "No translation is offered on them.");
    let add = adw::EntryRow::builder().title("Add a site, such as lemonde.fr").show_apply_button(true).build();
    group.add(&add);
    let list = Removable::new(
        &group,
        "No sites yet",
        clone!(
            #[weak]
            app,
            #[upgrade_or_default]
            move || app.settings.borrow().never_translate.iter().map(|site| (site.clone(), String::new(), site.clone())).collect()
        ),
        clone!(
            #[weak]
            app,
            move |site| app.change(|s| {
                s.never_translate.remove(site);
            })
        ),
    );
    add.connect_apply(clone!(
        #[weak]
        prefs,
        move |add| match preferences::host_of(&add.text()) {
            Some(site) => {
                prefs.app.change(|s| {
                    s.never_translate.insert(site);
                });
                list.refresh();
                add.set_text("");
            }
            None => prefs.toast("That is not the name of a site"),
        }
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, button, page, pause, serve, until};
    use serde_json::Value;
    use std::io::Write;

    const FRENCH: &str = "<h1>Le corbeau et le renard</h1><p>Maître Corbeau, sur un arbre perché, tenait en son bec un fromage. \
        Maître Renard, par l'odeur alléché, lui tint à peu près ce langage : Et bonjour, Monsieur du Corbeau.</p>\
        <p>Que vous êtes joli ! Que vous me semblez beau ! Sans mentir, si votre ramage se rapporte à votre plumage, \
        vous êtes le phénix des hôtes de ces bois.</p>";
    const ENGLISH: &str = "<h1>The fox and the crow</h1><p>A crow was sitting on a branch of a tree with a piece of cheese in her \
        beak when a fox observed her and set his wits to work to discover some way of getting the cheese.</p>";

    /// Stands in for Kagi's extension: the same ID and command. What it is asked shows in the
    /// title of the page.
    fn stand_in() -> Vec<u8> {
        let manifest = json!({
            "manifest_version": 2, "name": "Kagi Translate", "version": "1.0",
            "browser_specific_settings": {"gecko": {"id": KAGI}},
            "permissions": ["storage", "tabs", "http://127.0.0.1/*", "http://localhost/*"],
            "commands": {"translate_page": {"description": "Translate the entire page"}},
            "background": {"scripts": ["background.js"]},
            "content_scripts": [{"matches": ["http://127.0.0.1/*", "http://localhost/*"], "js": ["content.js"]}],
        });
        let background = "browser.commands.onCommand.addListener(async name => {
            const [tab] = await browser.tabs.query({active: true, currentWindow: true});
            const into = (await browser.storage.local.get('kagi_translate_default_target_language')).kagi_translate_default_target_language;
            await browser.tabs.executeScript(tab.id, {code: `document.title = ${JSON.stringify(name + ' into ' + into)}`});
        });";
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::<u8>::new()));
        for (name, body) in [("manifest.json", manifest.to_string()), ("background.js", background.into()), ("content.js", "1".into())] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// A picture of the display, next to the file `R3D_SCREENSHOT` names.
    async fn shot(name: &str) {
        pause(700).await;
        let path = std::path::PathBuf::from(std::env::var("R3D_SCREENSHOT").unwrap()).with_file_name(format!("translate-{name}.png"));
        let display = std::env::var("DISPLAY").unwrap();
        let args = ["-loglevel", "error", "-y", "-f", "x11grab", "-video_size", "1280x900", "-i", &display, "-frames:v", "1", path.to_str().unwrap()];
        assert!(std::process::Command::new("ffmpeg").args(args).status().unwrap().success());
    }

    fn says(tab: &Tab, text: &str) -> bool {
        let mut stack: Vec<gtk::Widget> = tab.panel(PANEL).into_iter().collect();
        while let Some(widget) = stack.pop() {
            if widget.downcast_ref::<gtk::Label>().is_some_and(|l| l.label().contains(text)) {
                return true;
            }
            stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
        }
        false
    }

    #[gtk::test]
    #[ignore]
    fn a_page_in_another_language_is_offered_for_translation() {
        let data = tempfile::tempdir().unwrap();
        let package = stand_in();
        let (_server, base, requests) = serve(move |path, message| {
            let digest: String = {
                use sha2::Digest;
                sha2::Sha256::digest(&package).iter().map(|b| format!("{b:02x}")).collect()
            };
            let store = crate::extensions::store::TEST_STORE.with_borrow(Clone::clone).unwrap_or_default();
            let json = |value: Value| message.set_response(Some("application/json"), soup::MemoryUse::Copy, value.to_string().as_bytes());
            match path {
                "/api/v5/addons/addon/kagi-translate/" => json(json!({"type": "extension", "guid": KAGI, "slug": KAGI_PAGE, "current_version": {
                    "version": "1.0", "file": {"id": 7, "hash": format!("sha256:{digest}"), "url": format!("{store}/firefox/downloads/file/7/kagi.xpi")}}})),
                "/firefox/downloads/file/7/kagi.xpi" => message.set_response(Some("application/x-xpinstall"), soup::MemoryUse::Copy, &package),
                p if p.starts_with("/en") => page(message, &format!("<!doctype html><html lang=en><meta charset=utf-8><title>English</title>{ENGLISH}")),
                p if p.starts_with("/plain") => page(message, &format!("<!doctype html><meta charset=utf-8><title>Plain</title>{FRENCH}")),
                p if p.starts_with("/mislabelled") => page(message, &format!("<!doctype html><html lang=fr><meta charset=utf-8><title>Mislabelled</title>{ENGLISH}")),
                _ => page(message, &format!("<!doctype html><html lang=fr-FR><meta charset=utf-8><title>French</title>{FRENCH}")),
            }
        });
        crate::extensions::store::TEST_STORE.set(Some(base.clone()));
        let other = base.replace("127.0.0.1", "localhost");
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.change(|s| s.translate_into = "en".into());
            let open = async |address: String, front: bool| {
                browser.open(&address, front);
                let tab = browser.tabs.borrow().last().unwrap().clone();
                if !front {
                    browser.wake(&tab);
                }
                let view = tab.view().unwrap();
                until(&address, || view.uri().is_some_and(|u| u == address) && view.title().is_some() && !view.is_loading()).await;
                (tab, view)
            };
            let titled = async |view: &webkit6::WebView, title: &str| until(title, || view.title().is_some_and(|t| t == title)).await;

            // The reader's own language, whatever the page calls it: nothing is offered.
            for path in ["/en", "/mislabelled"] {
                let (tab, _) = open(format!("{base}{path}"), true).await;
                pause(500).await;
                assert!(tab.panel(PANEL).is_none(), "{path}");
                assert_eq!(*tab.translate.seen.borrow(), format!("{base}{path}"));
            }

            // Another one, announced by the page.
            let (tab, view) = open(format!("{base}/fr"), true).await;
            until("the offer", || tab.panel(PANEL).is_some()).await;
            assert!(says(&tab, "Translate This Page?") && says(&tab, "This page is in French. Kagi Translate can put it into English."));
            for label in ["Translate", "Always Translate French", "Never for This Site"] {
                assert!(button(&tab.cover, label).is_some(), "{label}");
            }
            if std::env::var_os("R3D_SCREENSHOT").is_some() {
                shot("offer-dark").await;
                app.change(|s| s.scheme = crate::settings::Scheme::Light);
                shot("offer-light").await;
                let prefs = preferences::open(&browser, "general");
                prefs.search("translat");
                shot("settings-light").await;
                app.change(|s| s.scheme = crate::settings::Scheme::Dark);
                shot("settings-dark").await;
                prefs.window.close();
            }

            // Put away, it stays away on this site in this tab. The next page takes it along anyway.
            button(&tab.cover, "Close").unwrap().emit_clicked();
            view.load_uri(&format!("{base}/fr/second"));
            until("the second page", || view.uri().is_some_and(|u| u.ends_with("/second")) && !view.is_loading()).await;
            pause(500).await;
            assert!(tab.panel(PANEL).is_none());

            // A tab in the background is left alone until it comes to the front. Its page says
            // nothing about its language, so its text is read.
            let (behind, _) = open(format!("{base}/plain"), false).await;
            pause(500).await;
            assert!(behind.panel(PANEL).is_none() && behind.translate.seen.borrow().is_empty(), "a background tab was looked at");
            browser.select(&behind);
            until("the offer in the tab that came to the front", || behind.panel(PANEL).is_some()).await;
            assert!(says(&behind, "This page is in French"));

            // "Never" is remembered for the site.
            button(&behind.cover, "Never for This Site").unwrap().emit_clicked();
            assert!(app.settings.borrow().never_translate.contains("127.0.0.1") && behind.panel(PANEL).is_none());
            let (tab, _) = open(format!("{base}/fr/never"), true).await;
            pause(500).await;
            assert!(tab.panel(PANEL).is_none() && tab.translate.seen.borrow().is_empty());
            app.change(|s| s.never_translate.clear());

            // Translate: the extension is added from the store with one question, and then does
            // the work, into the language chosen in the settings.
            let cookies = app.session.cookie_manager().unwrap();
            cookies.add_cookie_future(&soup::Cookie::new("kagi_session", "made-up", "kagi.com", "/", -1)).await.unwrap();
            let (tab, view) = open(format!("{base}/fr/wanted"), true).await;
            until("the offer", || tab.panel(PANEL).is_some()).await;
            assert!(matches!(extensions::known(&app, KAGI), Known::Missing));
            button(&tab.cover, "Translate").unwrap().emit_clicked();
            until("the question", || browser.window.visible_dialog().is_some()).await;
            pause(300).await;
            let dialog = browser.window.visible_dialog().and_downcast::<adw::AlertDialog>().unwrap();
            assert_eq!(dialog.heading().unwrap(), "Add Kagi Translate?");
            dialog.set_close_response("install");
            dialog.close();
            titled(&view, "translate_page into en").await;
            assert!(matches!(extensions::known(&app, KAGI), Known::Running(_)));
            assert_eq!(requests.borrow().iter().filter(|r| r.ends_with(".xpi")).count(), 1);

            // The next page of that site in this tab is translated as it opens.
            view.load_uri(&format!("{base}/fr/next"));
            titled(&view, "translate_page into en").await;
            assert!(tab.panel(PANEL).is_none());
            // Elsewhere it is offered, and "Always" covers the language everywhere.
            let (tab, view) = open(format!("{other}/fr/elsewhere"), true).await;
            until("the offer on another site", || tab.panel(PANEL).is_some()).await;
            button(&tab.cover, "Always Translate French").unwrap().emit_clicked();
            titled(&view, "translate_page into en").await;
            assert!(app.settings.borrow().always_translate.contains("fr"));
            let (_, view) = open(format!("{other}/fr/always"), true).await;
            titled(&view, "translate_page into en").await;
            // The command translates a page nothing was offered for.
            let (_, view) = open(format!("{base}/en/command"), true).await;
            browser.translate_page();
            titled(&view, "translate_page into en").await;

            // Signed out, nothing starts by itself and no tab opens: it is offered instead.
            for mut cookie in cookies.cookies_future("https://kagi.com/").await.unwrap() {
                cookies.delete_cookie_future(&mut cookie).await.unwrap();
            }
            let tabs = browser.pages().len();
            let (tab, view) = open(format!("{other}/fr/signed-out"), true).await;
            until("the offer in place of a translation", || tab.panel(PANEL).is_some()).await;
            pause(500).await;
            assert_eq!((browser.pages().len(), view.title().unwrap().as_str()), (tabs + 1, "French"));

            // The settings: the language, and both lists with what the offers put there.
            app.change(|s| {
                s.never_translate.insert("lemonde.fr".into());
            });
            let prefs = preferences::open(&browser, "general");
            prefs.search("translat");
            let rows = || {
                let (mut rows, mut stack) = (Vec::new(), vec![prefs.window.clone().upcast::<gtk::Widget>()]);
                while let Some(widget) = stack.pop() {
                    if let Some(row) = widget.downcast_ref::<adw::PreferencesRow>().filter(|row| row.is_mapped()) {
                        rows.push(row.clone());
                    }
                    stack.extend(std::iter::successors(widget.first_child(), |c| c.next_sibling()));
                }
                rows
            };
            let row = |title: &str| rows().into_iter().find(|row| row.title() == title).unwrap_or_else(|| panic!("no row called {title}"));
            let into = row("Translate pages into").downcast::<adw::ComboRow>().unwrap();
            let german = languages().position(|l| l.0 == "de").unwrap() as u32 + 1;
            assert_eq!(into.selected(), languages().position(|l| l.0 == "en").unwrap() as u32 + 1);
            into.set_selected(german);
            assert_eq!(app.settings.borrow().translate_into, "de");
            into.set_selected(0);
            assert_eq!(app.settings.borrow().translate_into, "");
            row("Add a language").downcast::<adw::ComboRow>().unwrap().set_selected(german);
            assert!(app.settings.borrow().always_translate.contains("de"));
            for title in ["French", "German", "lemonde.fr"] {
                button(&row(title), "Remove").unwrap().emit_clicked();
            }
            assert!(app.settings.borrow().always_translate.is_empty() && app.settings.borrow().never_translate.is_empty());
            prefs.window.close();

            // Switched off, pages are not even asked for their language.
            app.change(|s| s.offer_translation = false);
            let (tab, _) = open(format!("{base}/fr/off"), true).await;
            pause(500).await;
            assert!(tab.panel(PANEL).is_none() && tab.translate.seen.borrow().is_empty());
        });
    }

    /// Adds Kagi's real extension from Mozilla's real store and goes as far as one can without
    /// an account: to Kagi's sign-in. Needs the network, so it only runs when asked to:
    /// `R3D_REAL_KAGI=1 scripts/headless.sh 120 cargo test -- --ignored --exact browser::translate::tests::kagi_translate_itself`.
    #[gtk::test]
    #[ignore]
    fn kagi_translate_itself() {
        if std::env::var_os("R3D_REAL_KAGI").is_none() {
            return;
        }
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|_, message| page(message, &format!("<!doctype html><html lang=fr><meta charset=utf-8><title>French</title>{FRENCH}")));
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            app.change(|s| s.translate_into = "en".into());
            browser.navigate(&format!("{base}/fr"));
            let tab = browser.current().unwrap();
            until("the offer", || tab.panel(PANEL).is_some()).await;
            button(&tab.cover, "Translate").unwrap().emit_clicked();
            for _ in 0..600 {
                if browser.window.visible_dialog().is_some() {
                    break;
                }
                pause(50).await;
            }
            pause(300).await;
            let dialog = browser.window.visible_dialog().and_downcast::<adw::AlertDialog>().expect("the store's answer");
            assert_eq!(dialog.heading().unwrap(), "Add Kagi Translate?");
            if std::env::var_os("R3D_SCREENSHOT").is_some() {
                shot("real-question").await;
            }
            dialog.set_close_response("install");
            dialog.close();
            until("the extension", || matches!(extensions::known(&app, KAGI), Known::Running(_))).await;
            // The extension opens a page of its own. In the tab, the translation that was asked
            // for goes on: to Kagi's sign-in, without an account.
            pause(3000).await;
            browser.select(&tab);
            until("Kagi's sign-in", || browser.open_pages().iter().any(|p| host(&p.0).ends_with("kagi.com"))).await;
            if std::env::var_os("R3D_SCREENSHOT").is_some() {
                pause(4000).await;
                shot("real-sign-in").await;
            }
            // Coming back without having signed in does not lead there again.
            let tabs = browser.pages().len();
            browser.select(&tab);
            pause(1500).await;
            assert_eq!(browser.pages().len(), tabs);
        });
    }
}
