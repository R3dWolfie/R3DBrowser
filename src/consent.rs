//! Cookie pop-ups get "reject" for an answer, by DuckDuckGo's autoconsent: `src/autoconsent`,
//! version 19.3.0 of the npm package `@duckduckgo/autoconsent`, unchanged, under the MPL 2.0.
//!
//! Autoconsent runs in every frame, in a script world of its own. Half of its rules are for any
//! site: those come with a top frame's page. It asks here for two things:
//! - whether to start, and the rules for this frame's address.
//! - to run a line of its own code in the page's world, where a consent platform's functions are.
//!
//! It is only ever told to opt out.
use crate::browser::{Tab, host};
use gtk::glib::{self, clone};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::LazyLock;
use webkit6::prelude::*;
use webkit6::{UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, javascriptcore as jsc};

/// Isolated script world, so pages cannot reach autoconsent or its way to the browser.
const WORLD: &str = "r3dbrowser-consent";
const HANDLER: &str = "consent";
const SCRIPT: &str = concat!(include_str!("consent.js"), include_str!("autoconsent/autoconsent.playwright.js"));
/// Rules for any site whose pop-up is hidden from the moment a page starts, so that it never
/// shows. Hiding every rule's costs a page 9 MB; the other pop-ups show until they are answered.
/// The platforms autoconsent knows without rules (OneTrust, Cookiebot and more) are hidden too.
const HIDDEN_EARLY: [&str; 28] = [
    "Complianz banner", "Complianz categories", "Complianz opt-out", "Complianz optin", "Moove", "Sirdata", "Termly", "TrustArc-newcm",
    "axeptio", "borlabs", "civic-cookie-control", "consentmanager-ncmp", "cookie-law-info", "cookie-script", "cookiefirst.com",
    "cookiehub", "cookieyes", "didomi", "fides", "funding-choices", "google.com", "iubenda", "ketch", "osano", "quantcast", "shopify",
    "sourcepoint-top", "tarteaucitron.js",
];

thread_local!(static SCRIPTS: OnceCell<[UserScript; 2]> = const { OnceCell::new() });

/// Puts autoconsent into the pages that `content` belongs to, or takes it out again.
pub fn inject(content: &UserContentManager, on: bool) {
    SCRIPTS.with(|scripts| {
        scripts.get().into_iter().flatten().for_each(|script| content.remove_script(script));
        if on {
            // At the start, so that a pop-up can be hidden before it shows.
            let script = |source: &str, frames| UserScript::for_world(source, frames, UserScriptInjectionTime::Start, WORLD, &["http://*/*", "https://*/*"], &[]);
            let scripts = scripts.get_or_init(|| {
                let rules = Value::String(RULES.for_any_site()).to_string();
                // Every frame: some platforms show their pop-up in one of their own.
                [script(SCRIPT, UserContentInjectedFrames::AllFrames), script(&format!("window.autoconsentRules = {rules};"), UserContentInjectedFrames::TopFrame)]
            });
            scripts.iter().for_each(|script| content.add_script(script));
        }
    });
}

/// Answers what autoconsent asks from the pages of `tab`.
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
                let Ok(message) = serde_json::from_str::<Value>(&message.to_str()) else { return false };
                let answer = move |answer: Value| jsc::Value::new_string(&context, Some(&answer.to_string()));
                match message["type"].as_str() {
                    Some("init") => {
                        // The shield in the toolbar is the way out for a site that this breaks.
                        let on = this.app.settings.borrow().reject_cookies && !this.ads_allowed(&host(&view.uri().unwrap_or_default()));
                        let rules = on.then(|| RULES.for_address(message["url"].as_str().unwrap_or_default(), message["main"] == true));
                        reply.return_value(&answer(init(rules)));
                    }
                    Some("eval") => {
                        // The code is autoconsent's own, and runs with no more rights than the page has.
                        let code = format!("return {};", message["code"].as_str().unwrap_or("false"));
                        let reply = reply.clone();
                        glib::spawn_future_local(async move {
                            let result = view.call_async_javascript_function_future(&code, None, None, None).await;
                            let result = result.is_ok_and(|value| value.to_boolean());
                            reply.return_value(&answer(json!({"type": "evalResp", "id": message["id"], "result": result})));
                        });
                    }
                    _ => return false,
                }
                true
            }
        ),
    );
}

/// What autoconsent is told as it starts; without rules, to do nothing.
fn init(rules: Option<Box<RawValue>>) -> Value {
    let config = json!({
        "enabled": rules.is_some(),
        "autoAction": "optOut",
        "enablePrehide": true,
        // Rules that only hide a notice which sets nothing and offers no choice.
        "enableCosmeticRules": true,
        // Pop-ups that no rule knows: only a button that says no is pressed.
        "heuristicMode": "reject",
    });
    json!({"type": "initResp", "config": config, "rules": rules})
}

static RULES: LazyLock<Rules> = LazyLock::new(|| Rules::new(include_str!("autoconsent/compact-rules.json")));

/// Autoconsent's rules as they come, sorted: those for any site, then those for frames, then
/// those for single sites. Their texts are in one list that is sorted alike, and a rule names a
/// text by its place there. Nothing is copied out of the file but the addresses.
struct Rules {
    strings: Vec<&'static RawValue>,
    rules: Vec<Rule>,
    index: Index,
}

struct Rule {
    json: &'static RawValue,
    /// Two digits, for the top frame and for others: 1 runs there, 0 does not, 2 does not say.
    context: u8,
    /// A regular expression that the frame's address must match; empty for any address.
    pattern: String,
    /// One of these is in every address the pattern matches. Empty if none was found.
    literals: Vec<String>,
}

#[derive(Deserialize)]
struct File {
    #[serde(borrow)]
    s: Vec<&'static RawValue>,
    #[serde(borrow)]
    r: Vec<&'static RawValue>,
    index: Index,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    generic_rule_range: (usize, usize),
    frame_rule_range: (usize, usize),
    specific_rule_range: (usize, usize),
    generic_string_end: usize,
}

/// A rule: after its address and context come the texts to hide early, then four lists of steps.
type Parts = (IgnoredAny, IgnoredAny, IgnoredAny, String, u8, Vec<usize>, Value, Value, Value, Value, IgnoredAny);

impl Rules {
    fn new(file: &'static str) -> Self {
        let file: File = serde_json::from_str(file).expect("the bundled rules are valid");
        let rule = |json: &'static RawValue| {
            let (_, _, _, pattern, context, ..): Parts = serde_json::from_str(json.get()).expect("a rule in the known format");
            Rule { json, context, literals: literals(&pattern), pattern }
        };
        Self { strings: file.s, rules: file.r.into_iter().map(rule).collect(), index: file.index }
    }

    /// The rules that are for any site with their texts, in the format they came in. Few keep
    /// what they hide early.
    fn for_any_site(&self) -> String {
        let (from, to) = self.index.generic_rule_range;
        let rule = |rule: &Rule| {
            let mut parts: Vec<&RawValue> = serde_json::from_str(rule.json.get()).expect("read before");
            let name: &str = serde_json::from_str(parts[1].get()).unwrap_or_default();
            let nothing = RawValue::from_string("[]".into()).expect("a list");
            if !HIDDEN_EARLY.contains(&name) {
                parts[5] = &nothing;
            }
            serde_json::to_string(&parts).expect("a list")
        };
        let rules: Vec<String> = self.rules[from..to].iter().map(rule).collect();
        let strings: Vec<&str> = self.strings[..self.index.generic_string_end].iter().map(|text| text.get()).collect();
        format!(r#"{{"v":1,"s":[{}],"r":[{}]}}"#, strings.join(","), rules.join(","))
    }

    /// The rules for the address of one frame, and the texts they name, each with its place.
    /// With `for_any_site` in a top frame, this is `filterCompactRules` of autoconsent's
    /// lib/encoding.ts.
    fn for_address(&self, url: &str, main: bool) -> Box<RawValue> {
        let runs = |rule: &&Rule| {
            let here = if main { rule.context != 1 } else { ![20, 22, 10, 12].contains(&rule.context) };
            here && (rule.pattern.is_empty() || {
                // Compiling a thousand patterns for every page would take too long, and keeping
                // them compiled too much memory.
                let possible = rule.literals.is_empty() || rule.literals.iter().any(|l| url.contains(l.as_str()));
                possible && regex::Regex::new(&rule.pattern).is_ok_and(|pattern| pattern.is_match(url))
            })
        };
        let (from, to) = if main { self.index.specific_rule_range } else { self.index.frame_rule_range };
        let chosen: Vec<&Rule> = self.rules[from..to].iter().filter(runs).collect();
        let mut used = BTreeSet::new();
        for rule in &chosen {
            let (.., hidden, detect, popup, opt_out, test, _): Parts = serde_json::from_str(rule.json.get()).expect("read before");
            used.extend(hidden);
            [detect, popup, opt_out, test].iter().for_each(|steps| texts_of(steps, &mut used));
        }
        let strings: Vec<String> = used.iter().filter_map(|&place| Some(format!("[{place},{}]", self.strings.get(place)?.get()))).collect();
        let rules: Vec<&str> = chosen.iter().map(|rule| rule.json.get()).collect();
        RawValue::from_string(format!(r#"{{"s":[{}],"r":[{}]}}"#, strings.join(","), rules.join(","))).expect("put together as JSON")
    }
}

/// The places of the texts that a rule's steps name, also the steps inside other steps.
fn texts_of(steps: &Value, used: &mut BTreeSet<usize>) {
    match steps {
        Value::Array(steps) => steps.iter().for_each(|step| texts_of(step, used)),
        Value::Object(step) => {
            for (key, value) in step {
                match value.as_u64() {
                    Some(text) if ["e", "v", "c", "k", "w", "wv", "h", "cc"].contains(&key.as_str()) => drop(used.insert(text as usize)),
                    _ => texts_of(value, used),
                }
            }
        }
        _ => {}
    }
}

/// Plain texts of which an address must contain one to match `pattern`. Nothing if none of
/// three characters was found: then only the pattern itself can tell.
fn literals(pattern: &str) -> Vec<String> {
    let found = alternatives(&mut pattern.chars().peekable());
    if shortest(&found) < 3 { vec![] } else { found }
}

fn shortest(texts: &[String]) -> usize {
    texts.iter().map(String::len).min().unwrap_or(0)
}

/// The same for the alternatives up to the closing bracket: the best text of each, or the texts
/// of a group inside it that must be there. What may be missing or stands in a class is left out.
fn alternatives(chars: &mut std::iter::Peekable<std::str::Chars>) -> Vec<String> {
    let (mut all, mut known) = (vec![], true);
    // The best texts of this alternative, and the text being read.
    let (mut best, mut piece) = (vec![], String::new());
    loop {
        let c = chars.next();
        let literal = match c {
            Some('\\') => chars.next().filter(|c| !c.is_alphanumeric()),
            Some(c) => Some(c).filter(|c| c.is_alphanumeric() || "/:-_%=&~@,;#! ".contains(*c)),
            None => None,
        };
        let optional = matches!(chars.peek(), Some('?' | '*' | '{'));
        if let Some(c) = literal.filter(|_| !optional) {
            piece.push(c);
            continue;
        }
        // The start of every address says nothing.
        if piece.len() > shortest(&best) && !"https://".contains(piece.as_str()) {
            best = vec![std::mem::take(&mut piece)];
        }
        piece.clear();
        match c {
            Some('(') => {
                // `(?:` is a group like any other; what `(?=`, `(?!` and `(?<` hold is not in the address.
                let plain = chars.next_if_eq(&'?').is_none() || chars.next_if_eq(&':').is_some();
                let group = alternatives(chars);
                if plain && !matches!(chars.peek(), Some('?' | '*' | '{')) && shortest(&group) > shortest(&best) {
                    best = group;
                }
            }
            Some('[') => {
                while let Some(c) = chars.next().filter(|c| *c != ']') {
                    if c == '\\' {
                        chars.next();
                    }
                }
            }
            // How often: not part of the address.
            Some('{') => drop(chars.find(|c| *c == '}')),
            Some('|') | Some(')') | None => {
                known &= !best.is_empty();
                all.append(&mut best);
                if c != Some('|') {
                    return if known { all } else { vec![] };
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::Browser;
    use crate::testing::{app, js, page, pause, serve, until};

    fn names(rules: &str) -> Vec<String> {
        let rules: Value = serde_json::from_str(rules).unwrap();
        rules["r"].as_array().unwrap().iter().map(|rule| rule[1].as_str().unwrap().to_string()).collect()
    }

    fn for_address(url: &str, main: bool) -> Vec<String> {
        names(RULES.for_address(url, main).get())
    }

    #[test]
    fn a_frame_gets_the_rules_for_its_address() {
        assert!(for_address("https://example.com/", true).is_empty());
        assert_eq!(for_address("https://www.bmedonline.es/tienda", true), ["bmedonline.es"]);
        assert!(for_address("https://www.notbmedonline.es/tienda", true).is_empty());
        // A rule for a site's frame is not for its top frame, and one for any frame is for every frame.
        assert!(for_address("https://www.dropbox.com/", true).is_empty());
        assert_eq!(for_address("https://www.dropbox.com/", false), ["consentmanager-ncmp", "dropbox"]);
        assert_eq!(for_address("https://consent.example.com/frame.html", false), ["consentmanager-ncmp"]);
        assert!(RULES.for_address("https://consent.example.com/frame.html", false).get().len() < 5000);
    }

    /// The texts a rule names come with it, each at its place in the whole file.
    #[test]
    fn rules_keep_their_texts() {
        let all: Value = serde_json::from_str(include_str!("autoconsent/compact-rules.json")).unwrap();
        assert_eq!(all["v"], 1, "a new format: read lib/encoding.ts again");
        for (url, main) in [("https://www.bmedonline.es/", true), ("https://www.dropbox.com/", false)] {
            let rules: Value = serde_json::from_str(RULES.for_address(url, main).get()).unwrap();
            let mut used = BTreeSet::new();
            for rule in rules["r"].as_array().unwrap() {
                used.extend(rule[5].as_array().unwrap().iter().map(|text| text.as_u64().unwrap() as usize));
                (6..10).for_each(|part| texts_of(&rule[part], &mut used));
            }
            let sent: Vec<(usize, String)> = serde_json::from_value(rules["s"].clone()).unwrap();
            assert!(!used.is_empty());
            assert_eq!(sent.iter().map(|text| text.0).collect::<BTreeSet<usize>>(), used);
            assert!(sent.iter().all(|(place, text)| all["s"][place] == *text && !text.is_empty()));
        }
    }

    #[test]
    fn rules_for_any_site_come_whole() {
        let all: Value = serde_json::from_str(include_str!("autoconsent/compact-rules.json")).unwrap();
        let any: Value = serde_json::from_str(&RULES.for_any_site()).unwrap();
        let (rules, texts) = (any["r"].as_array().unwrap(), any["s"].as_array().unwrap());
        assert_eq!(rules.len(), all["index"]["genericRuleRange"][1]);
        assert_eq!(texts[..], all["s"].as_array().unwrap()[..texts.len()]);
        // Nothing of a rule is changed but what it hides early, and every text it names is there.
        let mut used = BTreeSet::new();
        for (rule, whole) in rules.iter().zip(all["r"].as_array().unwrap()) {
            assert!((0..11).all(|part| part == 5 || rule[part] == whole[part]) && rule.as_array().unwrap().len() == 11);
            let hidden = HIDDEN_EARLY.contains(&rule[1].as_str().unwrap());
            assert_eq!(rule[5], if hidden { whole[5].clone() } else { json!([]) });
            (6..10).for_each(|part| texts_of(&rule[part], &mut used));
        }
        assert!(used.last().unwrap() < &texts.len());
        let hidden = rules.iter().filter(|rule| !rule[5].as_array().unwrap().is_empty()).count();
        assert_eq!(hidden, HIDDEN_EARLY.len(), "a rule that was to hide its pop-up early is gone, or hides nothing");
    }

    #[test]
    fn what_an_address_must_contain() {
        assert_eq!(literals(r"^https?://(www\.)?combell\.com/"), ["combell.com/"]);
        assert_eq!(literals(r"^https://connect\.buyee\.jp/[^/]+/cookie_widget/"), ["https://connect.buyee.jp/"]);
        assert_eq!(literals(r"^https?://(www\.)?one\.test/|^https?://(www\.)?other\.test/"), ["one.test/", "other.test/"]);
        // What may be missing, and how often something comes.
        assert_eq!(literals(r"shops?\.example\d+\.test"), [".example"]);
        assert_eq!(literals(r"ab*cde{2,3}fg+hijk"), ["hijk"]);
        assert_eq!(literals(r"\[abc\]def\\ghi"), [r"[abc]def\ghi"]);
        // A group that must be there, with all its alternatives.
        assert_eq!(literals(r"^https?://(\w+\.)?(arena\.net|guildwars2?\.com)/"), ["arena.net", "guildwars"]);
        assert_eq!(literals(r"^https://(?:www\.)?(?:one|two)(?!three)\.example/"), [".example/"]);
        assert_eq!(literals(r"^https?://(www\.)?(paf\.(se|fi)|pafbet\.lv|speedybet\.(com|es))/"), ["paf.", "pafbet.lv", "speedybet."]);
        // Too little to go by: the start of every address, or an alternative of two letters.
        assert!(literals(r"^https?://(www\.)?(a|b)\.(com|de)/").is_empty());
        assert!(literals(r"one\.test|(a|b)\.x").is_empty());
        assert!(literals(r"(one\.test)?|two\.test").is_empty());
    }

    /// Almost every pattern is one that the `regex` crate reads, and has a text to look for first.
    #[test]
    fn the_patterns_can_be_read() {
        let patterns: Vec<&Rule> = RULES.rules.iter().filter(|rule| !rule.pattern.is_empty()).collect();
        let unread = patterns.iter().filter(|rule| regex::Regex::new(&rule.pattern).is_err()).count();
        let slow = patterns.iter().filter(|rule| rule.literals.is_empty()).count();
        assert!(patterns.len() > 1000 && unread <= 2 && slow < patterns.len() / 20, "{} patterns, {unread} unread, {slow} slow", patterns.len());
    }

    /// OneTrust's banner as sites carry it, without its script, put in a moment after the page
    /// has arrived. The buttons say what was pressed.
    const ONETRUST: &str = r#"<!doctype html><title>News</title><h1>News</h1>
        <template><div id="onetrust-consent-sdk"><div id="onetrust-banner-sdk" class="otFlat bottom" role="region" aria-label="Cookie banner"
            style="position:fixed; bottom:0; left:0; right:0; padding:20px; background:#fff; border-top:1px solid #888">
          <div id="onetrust-policy"><h2 id="onetrust-policy-title">We value your privacy</h2>
            <div id="onetrust-policy-text">We use cookies to enhance your browsing experience and analyse our traffic.</div></div>
          <div id="onetrust-button-group-parent"><div id="onetrust-button-group">
            <button id="onetrust-pc-btn-handler" onclick="pressed.push('settings')">Cookies Settings</button>
            <button id="onetrust-reject-all-handler" onclick="pressed.push('reject'); banner().remove()">Reject All</button>
            <button id="onetrust-accept-btn-handler" onclick="pressed.push('accept'); banner().remove()">Accept All Cookies</button>
          </div></div></div></div></template>
        <script>var pressed = [], seen = '', banner = () => document.getElementById('onetrust-banner-sdk');
          setTimeout(() => { document.body.append(document.querySelector('template').content); seen = getComputedStyle(banner()).opacity }, 300)</script>"#;

    /// A notice a site made itself, which no rule knows.
    const HOMEMADE: &str = r#"<!doctype html><title>Shop</title><h1>Shop</h1>
        <div style="position:fixed; bottom:0; left:0; right:0; padding:20px; background:#eee">
          <p>This website uses cookies to personalise content and ads and to analyse our traffic. Do you accept cookies?</p>
          <button onclick="pressed.push('accept')">Accept all</button> <button onclick="pressed.push('reject')">Reject all</button></div>
        <script>var pressed = []</script>"#;

    /// A platform that shows its message in a frame of its own: Sourcepoint.
    const SOURCEPOINT: &str = r#"<!doctype html><title>Message</title><p>We and our partners store and access information on your device.</p>
        <button class="sp_choice_type_12" onclick="pressed.push('options')">Options</button>
        <button class="sp_choice_type_13" onclick="pressed.push('reject')">Reject all</button>
        <button class="sp_choice_type_11" onclick="pressed.push('accept')">Accept</button>
        <script>var pressed = []</script>"#;

    /// A platform that is told through its functions in the page's world: Klaro.
    const KLARO: &str = r#"<!doctype html><title>Blog</title><h1>Blog</h1>
        <div class="klaro"><div class="cookie-notice" style="position:fixed; bottom:0; padding:20px">We use cookies.
          <button class="cm-btn-success" onclick="pressed.push('accept')">That's ok</button></div></div>
        <script>var pressed = [], manager = {changeAll: on => pressed.push('all ' + on),
            saveAndApplyConsents: () => { pressed.push('saved'); document.querySelector('.klaro').remove() }};
          var klaro = {show() {}, getManager: () => manager}</script>"#;

    #[gtk::test]
    #[ignore]
    fn cookie_popups_are_rejected() {
        let data = tempfile::tempdir().unwrap();
        let (_server, base, _) = serve(|path, message| {
            page(message, match path {
                "/onetrust" => ONETRUST,
                "/homemade" => HOMEMADE,
                "/klaro" => KLARO,
                "/index.html" => SOURCEPOINT,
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

            // A platform autoconsent knows: its banner is hidden before it shows, then refused.
            let view = load(&browser, "/onetrust").await;
            assert_eq!(pressed(&view, "window").await, "reject");
            assert_eq!(js(&view, "seen").await, "0", "the banner showed before it was dealt with");
            let reach = "typeof window.webkit?.messageHandlers?.consent + typeof window.autoconsentReceiveMessage + typeof window.autoconsentSendMessage + typeof window.autoconsentRules";
            assert_eq!(js(&view, reach).await, "undefinedundefinedundefinedundefined", "pages can reach autoconsent");

            // In a frame too, and on a page of the site's own making.
            let view = load(&browser, "/framed").await;
            assert_eq!(pressed(&view, "frames[0]").await, "reject");
            let view = load(&browser, "/homemade").await;
            assert_eq!(pressed(&view, "window").await, "reject");

            // Code that autoconsent wants run in the page's world is run there.
            let view = load(&browser, "/klaro").await;
            assert_eq!(pressed(&view, "window").await, "all false,saved");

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

            // A private window does the same.
            let private = app.open_window(true);
            private.open(&format!("{base}/onetrust"), true);
            until("the private page", || private.current_view().is_some_and(|v| !v.is_loading() && v.uri().is_some())).await;
            assert_eq!(pressed(&private.current_view().unwrap(), "window").await, "reject");
        });
    }

    /// DuckDuckGo's own page for trying autoconsent, with a pop-up made for it.
    #[gtk::test]
    #[ignore]
    fn the_pop_up_of_a_real_page_is_rejected() {
        let data = tempfile::tempdir().unwrap();
        glib::MainContext::default().block_on(async {
            let browser = app(data.path()).await.front();
            browser.navigate("https://privacy-test-pages.site/features/autoconsent/");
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
