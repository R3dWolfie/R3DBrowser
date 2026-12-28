//! Cookie pop-ups get "reject" for an answer: `r3dbrowser_core::consent` has the rules and says how.
use crate::browser::{Tab, host};
use gtk::glib::{self, clone};
use r3dbrowser_core::consent::{HANDLER, WORLD, answer, script};
use std::cell::OnceCell;
use std::rc::Rc;
use webkit6::prelude::*;
use webkit6::{UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, javascriptcore as jsc};

thread_local!(static SCRIPT: OnceCell<UserScript> = const { OnceCell::new() });

/// Puts the watch for pop-ups into the pages that `content` belongs to, or takes it out again.
pub fn inject(content: &UserContentManager, on: bool) {
    SCRIPT.with(|made| {
        if let Some(script) = made.get() {
            content.remove_script(script);
        }
        if on {
            content.add_script(made.get_or_init(|| {
                // Every frame: some platforms show their pop-up in one of their own.
                let (frames, time) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
                UserScript::for_world(&script(), frames, time, WORLD, &["http://*/*", "https://*/*"], &[])
            }));
        }
    });
}

/// Gives the pages of `tab` the rules for a frame when its watch has seen a pop-up there.
pub fn connect(tab: &Rc<Tab>, content: &UserContentManager) {
    content.register_script_message_handler_with_reply(HANDLER, Some(WORLD));
    content.connect_script_message_with_reply_received(
        Some(HANDLER),
        clone!(
            #[weak]
            tab,
            #[upgrade_or]
            false,
            move |_, message, reply| {
                let (Some(this), Some(view), Some(context)) = (tab.owner(), tab.view(), message.context()) else { return false };
                // The shield in the toolbar is the way out for a site that this breaks.
                let on = this.app.settings.borrow().reject_cookies && !this.ads_allowed(&host(&view.uri().unwrap_or_default()));
                let Some(answer) = answer(&message.to_str(), on) else { return false };
                reply.return_value(&jsc::Value::new_string(&context, Some(&answer)));
                true
            }
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::Browser;
    use crate::testing::{app, js, page, pause, serve, until};
    use r3dbrowser_core::consent::{RULES, config};
    use serde_json::json;

    /// OneTrust's banner as sites carry it, without its script, put in a moment after the page
    /// has arrived, or as many milliseconds after as the address says. The buttons say what was
    /// pressed.
    const ONETRUST: &str = r#"<!doctype html><title>News</title><h1>News</h1>
        <template><div id="onetrust-consent-sdk"><div id="onetrust-banner-sdk" class="otFlat bottom" role="region" aria-label="Cookie banner"
            style="position:fixed; bottom:0; left:0; right:0; padding:20px; background:#fff; border-top:1px solid #888">
          <div id="onetrust-policy"><h2 id="onetrust-policy-title">We value your privacy</h2>
            <div id="onetrust-policy-text">We use cookies to enhance your browsing experience and analyse our traffic.</div></div>
          <div id="onetrust-button-group-parent"><div id="onetrust-button-group">
            <button id="onetrust-pc-btn-handler" onclick="pressed.push('settings')">Cookies Settings</button>
            <button id="onetrust-reject-all-handler" onclick="pressed.push('reject'); seen = getComputedStyle(banner()).opacity; banner().remove()">Reject All</button>
            <button id="onetrust-accept-btn-handler" onclick="pressed.push('accept'); banner().remove()">Accept All Cookies</button>
          </div></div></div></div></template>
        <script>var pressed = [], seen = '', banner = () => document.getElementById('onetrust-banner-sdk');
          setTimeout(() => document.body.append(document.querySelector('template').content), +location.search.slice(1) || 300)</script>"#;

    /// A notice a site made itself, which no rule knows.
    const HOMEMADE: &str = r#"<!doctype html><title>Shop</title><h1>Shop</h1>
        <div style="position:fixed; bottom:0; left:0; right:0; padding:20px; background:#eee">
          <p>This website uses cookies to personalise content and ads and to analyse our traffic. Do you accept cookies?</p>
          <button onclick="pressed.push('accept')">Accept all</button> <button onclick="pressed.push('reject')">Reject all</button></div>
        <script>var pressed = []</script>"#;

    /// A platform that shows its message in a frame of its own: Sourcepoint.
    const MESSAGE: &str = r#"<!doctype html><title>Message</title><p>We and our partners store and access information on your device.</p>
        <button class="sp_choice_type_12" onclick="pressed.push('options')">Options</button>
        <button class="sp_choice_type_13" onclick="pressed.push('reject')">Reject all</button>
        <button class="sp_choice_type_11" onclick="pressed.push('accept')">Accept</button>
        <script>var pressed = []</script>"#;

    /// A platform that is told through its functions in the page's world: Klaro.
    const KLARO: &str = r#"<!doctype html><title>Blog</title><h1>Blog</h1>
        <div class="klaro"><div class="cookie-notice" style="position:fixed; bottom:0; padding:20px">We use cookies.
          <button class="cm-btn-success" onclick="pressed.push('accept')">That's ok</button></div></div>
        <script>var pressed = [], manager = {changeAll: on => pressed.push('all ' + on + ' ' + navigator.userActivation.isActive),
            saveAndApplyConsents: () => { pressed.push('saved'); document.querySelector('.klaro').remove() }};
          var klaro = {show() {}, getManager: () => manager}</script>"#;

    /// A page that speaks of cookies and has had its answer: the pop-up is there, but put away.
    const ANSWERED: &str = r#"<!doctype html><title>Recipes</title><h1>Cookies</h1><p>Our best cookie recipes.</p>
        <div style="position:sticky; top:0">Recipes · Baking · About</div>
        <div id="onetrust-consent-sdk"><div id="onetrust-banner-sdk" style="display:none; position:fixed">We use cookies.
          <button id="onetrust-reject-all-handler" onclick="pressed.push('reject')">Reject All</button></div></div>
        <footer><a href="/cookies">Cookie policy</a></footer>
        <script>var pressed = []; setInterval(() => document.body.append(document.createElement('i')), 200)</script>"#;

    #[gtk::test]
    #[ignore]
    fn cookie_popups_are_rejected() {
        let data = tempfile::tempdir().unwrap();
        // Klaro again, on a page that lets only its own script run.
        let strict = KLARO.replace("<script>", "<script nonce=\"once\">");
        let (_server, base, _) = serve(move |path, message| {
            if path == "/strict" {
                message.response_headers().unwrap().append("Content-Security-Policy", "default-src 'self'; script-src 'nonce-once'");
            }
            page(message, match path {
                "/onetrust" => ONETRUST,
                "/homemade" => HOMEMADE,
                "/klaro" => KLARO,
                "/strict" => &strict,
                "/answered" => ANSWERED,
                "/index.html" => MESSAGE,
                "/framed" => r#"<!doctype html><title>Framed</title><iframe src="/index.html?message_id=1" style="width:100%; height:400px"></iframe>"#,
                _ => "",
            })
        });
        glib::MainContext::default().block_on(async {
            let app = app(data.path()).await;
            let browser = app.front();
            let load = async |browser: &Rc<Browser>, path: &str| {
                browser.navigate(&format!("{base}{path}"));
                let view = browser.current_view().unwrap();
                until("the page", || !view.is_loading() && view.uri().is_some_and(|uri| uri.ends_with(path))).await;
                view
            };
            // What was pressed, once something was; after three seconds, nothing.
            let pressed = async |view: &webkit6::WebView, frame: &str| {
                let script = format!("{frame}.pressed.join()");
                for _ in 0..60 {
                    if !js(view, &script).await.is_empty() {
                        break;
                    }
                    pause(50).await;
                }
                js(view, &script).await
            };
            // Whether autoconsent is in the page, as seen from its own world.
            let autoconsent = async |view: &webkit6::WebView| {
                let there = view.evaluate_javascript_future("typeof window.autoconsentReceiveMessage", Some(WORLD), None).await.unwrap();
                there.to_str() == "function"
            };

            // A platform autoconsent knows: its banner is refused, and hidden while that is done.
            let view = load(&browser, "/onetrust").await;
            assert!(!autoconsent(&view).await, "autoconsent came before there was a pop-up");
            assert_eq!(pressed(&view, "window").await, "reject");
            assert_eq!(js(&view, "seen").await, "0", "the banner showed while it was dealt with");
            assert!(autoconsent(&view).await);
            // WebKit reads the selectors it is watched with as one list.
            js(&view, &format!("document.querySelectorAll({}).length", json!(RULES.known().join(",")))).await;
            let reach = "typeof window.webkit?.messageHandlers?.consent + typeof window.autoconsentReceiveMessage + typeof window.autoconsentSendMessage + typeof window.KNOWN";
            assert_eq!(js(&view, reach).await, "undefinedundefinedundefinedundefined", "pages can reach autoconsent");

            // A page without a pop-up never gets autoconsent: not one that speaks of cookies and
            // keeps changing, nor one whose pop-up was answered before and is put away.
            let view = load(&browser, "/answered").await;
            assert_eq!(pressed(&view, "window").await, "");
            assert!(!autoconsent(&view).await, "autoconsent came to a page without a pop-up");

            // A pop-up that comes three seconds late is refused too.
            let view = load(&browser, "/onetrust?3000").await;
            pause(2500).await;
            assert!(!autoconsent(&view).await && js(&view, "pressed.join()").await.is_empty());
            assert_eq!(pressed(&view, "window").await, "reject");

            // In a frame too, and on a page of the site's own making, also one that lets no
            // code be made from text.
            let view = load(&browser, "/framed").await;
            assert_eq!(pressed(&view, "frames[0]").await, "reject");
            assert!(!autoconsent(&view).await, "autoconsent came to the frame around the pop-up's");
            let view = load(&browser, "/homemade").await;
            assert_eq!(pressed(&view, "window").await, "reject");

            // Code that autoconsent wants run in the page's world is run there, and not as if
            // the user had clicked.
            let view = load(&browser, "/klaro").await;
            assert_eq!(pressed(&view, "window").await, "all false false,saved");

            // Not even when a script of the browser's own, which does count as a click, comes right
            // behind the rules, as the look for an article can. A view without a tab, so that the
            // answer to the watch is given here, with such a script after it.
            let content = UserContentManager::new();
            inject(&content, true);
            content.register_script_message_handler_with_reply(HANDLER, Some(WORLD));
            let view = webkit6::WebView::builder()
                .web_context(&app.context)
                .network_session(&app.session)
                .user_content_manager(&content)
                .settings(&app.web_settings)
                .build();
            content.connect_script_message_with_reply_received(
                Some(HANDLER),
                clone!(
                    #[weak]
                    view,
                    #[upgrade_or]
                    false,
                    move |_, message, reply| {
                        let Some(context) = message.context() else { return false };
                        let answer = json!({"config": config(), "rules": RULES.for_address("http://127.0.0.1/", true)});
                        reply.return_value(&jsc::Value::new_string(&context, Some(&answer.to_string())));
                        view.evaluate_javascript("0", None, None, gtk::gio::Cancellable::NONE, |_| {});
                        true
                    }
                ),
            );
            let window = gtk::Window::builder().child(&view).default_width(800).default_height(600).build();
            window.present();
            view.load_uri(&format!("{base}/klaro"));
            until("the page without a tab", || !view.is_loading() && view.uri().is_some_and(|uri| uri.ends_with("/klaro"))).await;
            assert_eq!(pressed(&view, "window").await, "all false false,saved", "autoconsent ran as if the user had clicked");
            window.destroy();

            // Not on a site where the shield is off, and not with the setting off.
            browser.toggle_blocking();
            let view = load(&browser, "/onetrust").await;
            assert_eq!(pressed(&view, "window").await, "");
            browser.toggle_blocking();
            let view = load(&browser, "/onetrust").await;
            assert_eq!(pressed(&view, "window").await, "reject");
            app.change(|s| s.reject_cookies = false);
            app.reapply_filters();
            let view = load(&browser, "/onetrust").await;
            assert_eq!(pressed(&view, "window").await, "");
            app.change(|s| s.reject_cookies = true);
            app.reapply_filters();

            let view = load(&browser, "/strict").await;
            assert_eq!(pressed(&view, "window").await, "all false false,saved");
            // A private window does the same.
            let private = app.open_window(true);
            private.open(&format!("{base}/onetrust"), true);
            until("the private page", || private.current_view().is_some_and(|v| !v.is_loading() && v.uri().is_some())).await;
            assert_eq!(pressed(&private.current_view().unwrap(), "window").await, "reject");
        });
    }

    /// A page that draws its list anew for every item added to it, as jQuery's TodoMVC does in
    /// Speedometer, and can show a notice of its own making.
    const BUSY: &str = r#"<!doctype html><title>Busy</title><ul id="list"></ul>
        <script>var pressed = [];
          function work() {
            const list = document.getElementById('list'), start = performance.now();
            for (let n = 1; n <= 700; n++) {
              list.textContent = '';
              for (let i = 0; i < n; i++) list.appendChild(document.createElement('li')).textContent = 'Item ' + i;
            }
            return performance.now() - start;
          }
          function notice() {
            const box = document.body.appendChild(document.createElement('div'));
            box.style = 'position:fixed; bottom:0; left:0; right:0; padding:20px; background:#eee';
            box.innerHTML = '<p>This website uses cookies. Do you accept cookies?</p><button>Accept all</button> <button>Reject all</button>';
            box.lastChild.onclick = () => pressed.push('reject');
          }</script>"#;

    /// Watching for a pop-up must not slow down a page that changes a great deal, and must still
    /// see a pop-up that comes while it does.
    #[gtk::test]
    #[ignore]
    fn a_busy_page_is_not_held_up_by_the_watch() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|_, message| page(message, BUSY));
        glib::MainContext::default().block_on(async {
            let app = app(data.path()).await;
            let browser = app.front();
            // How long the same work takes each time, in ms, on a page that has come to rest.
            let times = async |path: &str| {
                browser.navigate(&format!("{base}{path}"));
                let view = browser.current_view().unwrap();
                until("the page", || !view.is_loading() && view.uri().is_some_and(|uri| uri.ends_with(path))).await;
                pause(1500).await;
                let mut times: Vec<f64> = Vec::new();
                for _ in 0..6 {
                    times.push(js(&view, "work()").await.parse().unwrap());
                }
                (view, times)
            };
            // In turns: GitHub's machines are faster at one moment than at the next, and the page
            // that comes second has a web process that is warm already.
            let (mut watched, mut alone): (Vec<f64>, Vec<f64>) = (Vec::new(), Vec::new());
            for turn in 0..4 {
                app.change(|s| s.reject_cookies = true);
                app.reapply_filters();
                let (view, times_watched) = times("/watched").await;
                watched.extend(times_watched);
                if turn == 0 {
                    // A notice that comes in the middle of it all is still refused.
                    js(&view, "work(); notice(); work()").await;
                    for _ in 0..60 {
                        if js(&view, "pressed.join()").await == "reject" {
                            break;
                        }
                        pause(50).await;
                    }
                    assert_eq!(js(&view, "pressed.join()").await, "reject");
                }
                app.change(|s| s.reject_cookies = false);
                app.reapply_filters();
                alone.extend(times("/alone").await.1);
            }
            // In all, not the quickest: a watch that holds a page up makes some of its runs much
            // slower, and leaves the quickest as they are. One that did took 1.26 to 1.37 times as
            // long; without it, 18 runs on GitHub's machines gave anything from 0.97 to 1.17.
            let total = |times: &[f64]| times.iter().sum::<f64>();
            println!("BENCH a busy page: {:.0} ms watched, {:.0} ms alone, in all", total(&watched), total(&alone));
            assert!(total(&watched) < total(&alone) * 1.25, "the watch held the page up, in ms: {watched:.0?}, without it {alone:.0?}");
        });
    }

    /// DuckDuckGo's own page for trying autoconsent on a pop-up that no rule knows.
    #[gtk::test]
    #[ignore]
    fn the_pop_up_of_a_real_page_is_rejected() {
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let browser = app(data.path()).await.front();
            browser.navigate("https://privacy-test-pages.site/features/autoconsent/heuristic.html");
            let view = browser.current_view().unwrap();
            until("the page", || !view.is_loading()).await;
            for _ in 0..100 {
                if js(&view, "window.results?.results.join()").await == "button_clicked" {
                    return;
                }
                pause(100).await;
            }
            panic!("nothing was pressed: {}", js(&view, "document.body.innerText").await);
        });
    }
}
