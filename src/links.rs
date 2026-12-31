//! Links lose what only tells a site where a visitor came from: `r3dbrowser_core::links` says what that is.
use crate::settings::Settings;
use crate::browser::WORLD;
use r3dbrowser_core::links::script;
pub use r3dbrowser_core::links::{ABOUT, TITLE, clean};
use std::cell::OnceCell;
use webkit6::{UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime};

thread_local!(static SCRIPT: OnceCell<UserScript> = const { OnceCell::new() });

/// Gives the pages that `content` belongs to the script that does it as a link is used, or takes it from them again.
pub fn inject(content: &UserContentManager, settings: &Settings) {
    SCRIPT.with(|made| {
        if let Some(script) = made.get() {
            content.remove_script(script);
        }
        if let Some(source) = script(settings) {
            content.add_script(made.get_or_init(|| {
                let (frames, time) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
                UserScript::for_world(&source, frames, time, WORLD, &["http://*/*", "https://*/*"], &[])
            }));
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::testing::{self, Input, js, page, pause, serve, until};
    use gtk::prelude::*;
    use webkit6::prelude::*;

    #[gtk::test]
    #[ignore]
    fn links_lose_what_follows_a_visitor() {
        let cases: Vec<(String, String)> = serde_json::from_str(include_str!("links-test.json")).unwrap();
        let data = tempfile::tempdir().unwrap();
        // The second page puts what it wants to know back in as its link is clicked, as some do.
        const PAGE: &str = "<!doctype html><title>links</title><style>a[id] { position: fixed; inset: 0 }</style>LINK<script>
            const tried = (address, type, more) => { const a = Object.assign(document.createElement('a'), { href: address, textContent: 'x' }); document.body.append(a);
                a.addEventListener('click', (event) => event.preventDefault()); a.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, composed: true, ...more })); return a.href; };
            </script>";
        let (_server, base, _) = serve(|path, message| page(message, &match path {
            "/next" => "<!doctype html><title>next</title>".into(),
            "/link" => PAGE.replace("LINK", "<a id=link href='/next?utm_source=here&id=1'>next</a>"),
            "/stubborn" => PAGE.replace("LINK", "<a id=link href='/next?id=2' onclick=\"this.href += '&fbclid=me'\">next</a>"),
            _ => PAGE.replace("LINK", ""),
        }));
        gtk::glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let load = async |uri: &str, title: &str| {
                browser.navigate(uri);
                let view = browser.current_view().unwrap();
                until("the page", || !view.is_loading() && view.title().is_some_and(|t| t == title)).await;
                view
            };
            let view = load(&format!("{base}/?utm_source=typed"), "links").await;
            assert_eq!(view.uri().unwrap(), format!("{base}/"), "an address that was typed or pasted");
            let input = Input::new();
            view.grab_focus();
            assert_eq!(js(&view, "tried('https://news.test/a?gclid=1', 'click')").await, "https://news.test/a?gclid=1", "nobody has pressed anything");
            input.key("Return", &[]);
            pause(200).await;
            // The script does what the browser does.
            for (address, wanted) in &cases {
                let ask = format!("tried({}, 'click')", serde_json::to_string(address).unwrap());
                assert_eq!(&js(&view, &ask).await, wanted);
            }
            let tried = |how: &str| format!("tried('https://news.test/a?gclid=1', {how})");
            for how in ["'auxclick', {button: 1}", "'contextmenu', {button: 2}", "'dragstart'"] {
                assert_eq!(js(&view, &tried(how)).await, "https://news.test/a", "{how}");
            }
            for (from, to, key) in [("/link", "/next?id=1", false), ("/stubborn", "/next?id=2", false), ("/link", "/next?id=1", true)] {
                let view = load(&format!("{base}{from}"), "links").await;
                pause(300).await;
                if key {
                    js(&view, "link.focus()").await;
                    view.grab_focus();
                    input.key("Return", &[]);
                } else {
                    input.click(view.upcast_ref(), 1, &[]);
                }
                until("the next page", || view.title().is_some_and(|t| t == "next")).await;
                assert_eq!(view.uri().unwrap(), format!("{base}{to}"), "{from}, by key: {key}");
            }
            // Switched off, for the pages that are open too once they are loaded again.
            app.change(|s| s.clean_links = false);
            app.reapply_filters();
            let view = load(&format!("{base}/?utm_source=typed"), "links").await;
            assert_eq!(view.uri().unwrap(), format!("{base}/?utm_source=typed"));
            view.grab_focus();
            input.key("Return", &[]);
            pause(200).await;
            assert_eq!(js(&view, &tried("'click'")).await, "https://news.test/a?gclid=1");
        });
    }
}
