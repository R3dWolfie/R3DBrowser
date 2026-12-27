//! Cookie pop-ups get "reject" for an answer, by DuckDuckGo's autoconsent: `src/autoconsent`,
//! version 19.3.0 of the npm package `@duckduckgo/autoconsent`, unchanged, under the MPL 2.0.
//!
//! Running, autoconsent takes a page 10 MB and more with its rules, so it runs only once a page
//! shows a pop-up. Until then `consent.js` watches for one, in every frame, in a script world of
//! its own, and then asks here for the rules for that frame's address.
//!
//! Autoconsent is only ever told to opt out.
use crate::browser::{Tab, host};
use gtk::glib::{self, clone};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::LazyLock;
use webkit6::prelude::*;
use webkit6::{UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, javascriptcore as jsc};

/// Isolated script world, so pages cannot reach autoconsent or its way to the browser.
const WORLD: &str = "r3dbrowser-consent";
const HANDLER: &str = "consent";
const AUTOCONSENT: &str = include_str!("autoconsent/autoconsent.playwright.js");
/// The pop-ups of the platforms that autoconsent knows by code and not by a rule, as its
/// lib/cmps find them: OneTrust, Cookiebot, consentmanager, Evidon, Klaro, UniConsent, TikTok
/// and TrustArc.
const BUILT_IN: [&str; 8] = [
    "#onetrust-banner-sdk,#onetrust-pc-sdk",
    "#CybotCookiebotDialog",
    "#cmpbox,#cmpbox2",
    "#_evidon_banner,#_evidon-barrier-wrapper",
    ".klaro > .cookie-notice,.klaro > .cookie-modal",
    ".unic .unic-box,.unic .unic-bar,.unic .unic-modal",
    "tiktok-cookie-banner",
    "#truste-consent-track,#truste-consent-content,#trustarc-banner-overlay",
];
/// The addresses of the frames Sourcepoint shows its messages in, as lib/cmps/sourcepoint-frame.ts
/// knows them. The other frames with a pop-up have a rule with their address.
const SOURCEPOINT: &str = r"^https?://ccpa-(notice|pm)\.sp-prod\.net/|^https?://[^/]+/(privacy-manager/|ccpa_pm/|us_pm/)?index\.html\?(.*&)?(message_id|requestUUID|consentUUID)=";
/// A rule for any site whose pop-up was seen on this many of the 10,000 most visited sites is
/// looked for by name while a page is watched. Other pop-ups are known by where they stand and
/// what they say.
const COMMON: u32 = 10;

thread_local!(static SCRIPT: OnceCell<UserScript> = const { OnceCell::new() });

/// Puts the watch for pop-ups into the pages that `content` belongs to, or takes it out again.
pub fn inject(content: &UserContentManager, on: bool) {
    SCRIPT.with(|script| {
        if let Some(script) = script.get() {
            content.remove_script(script);
        }
        if on {
            content.add_script(script.get_or_init(|| {
                // Autoconsent comes along as a function that is not run: to a page that is its text
                // and no more, and code brought in later would be at the mercy of the page's rules
                // about making code from text.
                let (known, frames) = (json!(RULES.known()), json!(RULES.frames()));
                let source = format!("{{ const KNOWN = {known}, FRAMES = {frames};\nfunction autoconsent() {{ {AUTOCONSENT}\n}}\n{} }}", include_str!("consent.js"));
                // Every frame: some platforms show their pop-up in one of their own.
                let (frames, time) = (UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start);
                UserScript::for_world(&source, frames, time, WORLD, &["http://*/*", "https://*/*"], &[])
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
                let Ok(message) = serde_json::from_str::<Value>(&message.to_str()) else { return false };
                // The shield in the toolbar is the way out for a site that this breaks.
                let on = this.app.settings.borrow().reject_cookies && !this.ads_allowed(&host(&view.uri().unwrap_or_default()));
                let rules = on.then(|| RULES.for_address(message["url"].as_str().unwrap_or_default(), message["main"] == true));
                let answer = rules.map_or(json!({}), |rules| json!({"config": config(), "rules": rules}));
                reply.return_value(&jsc::Value::new_string(&context, Some(&answer.to_string())));
                true
            }
        ),
    );
}

/// What autoconsent is told as it starts.
fn config() -> Value {
    json!({
        "enabled": true,
        "autoAction": "optOut",
        // The pop-up is hidden while it is answered.
        "enablePrehide": true,
        // Rules that only hide a notice which sets nothing and offers no choice.
        "enableCosmeticRules": true,
        // Pop-ups that no rule knows: only a button that says no is pressed.
        "heuristicMode": "reject",
    })
}

static RULES: LazyLock<Rules> =
    LazyLock::new(|| Rules::new(include_str!("autoconsent/compact-rules.json"), include_str!("autoconsent/coverage.json")));

/// Autoconsent's rules as they come, sorted: those for any site, then those for frames, then
/// those for single sites. Their texts are in one list that is sorted alike, and a rule names a
/// text by its place there. Little is copied out of the file.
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
    /// On how many of the 10,000 most visited sites of a country DuckDuckGo saw its pop-up, by
    /// src/autoconsent/coverage.json.
    sites: u32,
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
}

/// A rule: after its name come its address and context, the texts to hide early, then four
/// lists of steps: is the platform there, does its pop-up show, opting out, and a test.
type Parts = (IgnoredAny, String, IgnoredAny, String, u8, Vec<usize>, Value, Value, Value, Value, IgnoredAny);
#[derive(Deserialize)]
struct Seen {
    sites: u32,
}

impl Rules {
    fn new(file: &'static str, coverage: &str) -> Self {
        let file: File = serde_json::from_str(file).expect("the bundled rules are valid");
        // By rule, then by country.
        let coverage: BTreeMap<String, BTreeMap<String, Seen>> = serde_json::from_str(coverage).expect("the bundled counts are valid");
        let rule = |json: &'static RawValue| {
            let (_, name, _, pattern, context, ..): Parts = serde_json::from_str(json.get()).expect("a rule in the known format");
            let sites = coverage.get(&name).into_iter().flatten().map(|country| country.1.sites).max().unwrap_or(0);
            Rule { json, context, literals: literals(&pattern), pattern, sites }
        };
        Self { strings: file.s, rules: file.r.into_iter().map(rule).collect(), index: file.index }
    }

    fn range(&self, (from, to): (usize, usize)) -> &[Rule] {
        &self.rules[from..to]
    }

    /// Selectors for the pop-ups that are looked for by name: of the platforms autoconsent has
    /// code for, and of the common rules for any site.
    fn known(&self) -> Vec<String> {
        let text = |step: &Value| {
            let place = step.get("v").or(step.get("e")).filter(|_| step.get("negated").is_none())?.as_u64()?;
            let selector = serde_json::from_str::<String>(self.strings.get(place as usize)?.get()).ok()?;
            // One that is cut short is good alone, and spoils a list.
            (!selector.starts_with("xpath/") && closed(&selector)).then_some(selector)
        };
        let selector = |rule: &Rule| {
            let (.., detect, popup, _, _, _): Parts = serde_json::from_str(rule.json.get()).expect("read before");
            // Where its pop-up shows, or else where the platform is.
            text(&popup[0]).or_else(|| text(&detect[0]))
        };
        let common = self.range(self.index.generic_rule_range).iter().filter(|rule| rule.sites >= COMMON);
        BUILT_IN.iter().map(|selector| selector.to_string()).chain(common.filter_map(selector)).collect()
    }

    /// A regular expression for the addresses of frames that have a pop-up of their own.
    fn frames(&self) -> String {
        let rules = self.range(self.index.frame_rule_range).iter().filter(|rule| !rule.pattern.is_empty());
        std::iter::once(SOURCEPOINT).chain(rules.map(|rule| rule.pattern.as_str())).collect::<Vec<_>>().join("|")
    }

    /// The rules for one frame with the texts they name, in the format they came in. This is
    /// `filterCompactRules` of autoconsent's lib/encoding.ts.
    fn for_address(&self, url: &str, main: bool) -> Box<RawValue> {
        let runs = |rule: &&Rule| {
            let here = if main { rule.context != 1 } else { ![20, 22, 10, 12].contains(&rule.context) };
            here && (rule.pattern.is_empty() || {
                // Compiling a thousand patterns would take too long, and keeping them compiled
                // too much memory.
                let possible = rule.literals.is_empty() || rule.literals.iter().any(|l| url.contains(l.as_str()));
                possible && regex::Regex::new(&rule.pattern).is_ok_and(|pattern| pattern.is_match(url))
            })
        };
        let chosen: Vec<&Rule> = match main {
            // A top frame gets every rule that is for any site. Leaving out those that were
            // seen on none of the most visited sites, which is more than half, saved 1 MB.
            true => self.range(self.index.generic_rule_range).iter().chain(self.range(self.index.specific_rule_range).iter().filter(runs)).collect(),
            false => self.range(self.index.frame_rule_range).iter().filter(runs).collect(),
        };
        let mut used = BTreeSet::new();
        for rule in &chosen {
            let (.., hidden, detect, popup, opt_out, test, _): Parts = serde_json::from_str(rule.json.get()).expect("read before");
            used.extend(hidden);
            [detect, popup, opt_out, test].iter().for_each(|steps| texts_of(steps, &mut used));
        }
        // The list keeps its order and has no gaps: a text no rule names is left empty.
        let end = used.last().map_or(0, |last| last + 1).min(self.strings.len());
        let strings: Vec<&str> = (0..end).map(|place| if used.contains(&place) { self.strings[place].get() } else { "\"\"" }).collect();
        let rules: Vec<&str> = chosen.iter().map(|rule| rule.json.get()).collect();
        RawValue::from_string(format!(r#"{{"v":1,"s":[{}],"r":[{}]}}"#, strings.join(","), rules.join(","))).expect("put together as JSON")
    }
}

/// Whether every bracket and quote of a selector is closed again.
fn closed(selector: &str) -> bool {
    let (mut open, mut quote) = (0, None);
    let mut chars = selector.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', _) => drop(chars.next()),
            (_, Some(end)) if c == end => quote = None,
            ('"' | '\'', None) => quote = Some(c),
            ('[' | '(', None) => open += 1,
            (']' | ')', None) => open -= 1,
            _ => {}
        }
    }
    open == 0 && quote.is_none()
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

    fn for_address(url: &str, main: bool) -> Vec<String> {
        let rules: Value = serde_json::from_str(RULES.for_address(url, main).get()).unwrap();
        rules["r"].as_array().unwrap().iter().map(|rule| rule[1].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn a_frame_gets_the_rules_for_its_address() {
        // A top frame: the rules for any site, and those for its own.
        let any = for_address("https://example.com/", true);
        assert_eq!(any.len(), RULES.index.generic_rule_range.1);
        assert!(any.iter().any(|name| name == "didomi") && !any.iter().any(|name| name == "bmedonline.es"));
        let site = for_address("https://www.bmedonline.es/tienda", true);
        assert_eq!((site.len(), site.last().unwrap().as_str()), (any.len() + 1, "bmedonline.es"));
        assert_eq!(for_address("https://www.notbmedonline.es/tienda", true), any);
        // A rule for a site's frame is not for its top frame, and one for any frame is for every frame.
        assert_eq!(for_address("https://www.dropbox.com/", true), any);
        assert_eq!(for_address("https://www.dropbox.com/", false), ["consentmanager-ncmp", "dropbox"]);
        assert_eq!(for_address("https://consent.example.com/frame.html", false), ["consentmanager-ncmp"]);
        assert!(RULES.for_address("https://consent.example.com/frame.html", false).get().len() < 30_000);
    }

    /// Every text a rule names is at its place, and is the text of the whole file.
    #[test]
    fn rules_keep_their_texts() {
        let all: Value = serde_json::from_str(include_str!("autoconsent/compact-rules.json")).unwrap();
        assert_eq!(all["v"], 1, "a new format: read lib/encoding.ts again");
        for (url, main) in [("https://www.bmedonline.es/", true), ("https://www.dropbox.com/", false)] {
            let rules: Value = serde_json::from_str(RULES.for_address(url, main).get()).unwrap();
            let mut used = BTreeSet::new();
            for rule in rules["r"].as_array().unwrap() {
                assert!(all["r"].as_array().unwrap().contains(rule), "a rule was changed");
                used.extend(rule[5].as_array().unwrap().iter().map(|text| text.as_u64().unwrap() as usize));
                (6..10).for_each(|part| texts_of(&rule[part], &mut used));
            }
            assert!(!used.is_empty() && rules["s"].as_array().unwrap().len() == used.last().unwrap() + 1);
            assert!(used.iter().all(|&text| rules["s"][text] == all["s"][text] && rules["s"][text] != ""));
        }
    }

    #[test]
    fn the_watch_knows_the_common_popups() {
        let known = RULES.known();
        for selector in ["#onetrust-banner-sdk,#onetrust-pc-sdk", ".fc-dialog-container", "body > div[id^='sp_message_container_']", "#qc-cmp2-ui,#qc-cmp2-usp"] {
            assert!(known.iter().any(|known| known == selector), "{selector} is not looked for");
        }
        assert!((50..200).contains(&known.len()) && !known.iter().any(|selector| selector.starts_with("xpath")), "{known:?}");
        assert!(closed(r#"a[href^="x]"]:not(.b, [c='"'])"#) && !closed(r#"a[href^="https://example.com/""#) && !closed("a:is(.b"));
        assert!(!known.iter().any(|selector| selector.contains("policies.google.com")), "a selector that is cut short");
        // Frames with a pop-up of their own: Sourcepoint's, and those a rule names.
        assert!(RULES.frames().contains(r"dropbox\.com"));
        let sourcepoint = regex::Regex::new(SOURCEPOINT).unwrap();
        for (address, message) in [
            ("https://cdn.privacy-mgmt.com/index.html?hasCsp=true&message_id=12&consentUUID=x", true),
            ("https://sourcepoint.example.com/privacy-manager/index.html?message_id=12", true),
            ("https://ccpa-notice.sp-prod.net/?message_id=1", true),
            ("https://example.com/index.html", false),
            ("https://example.com/shop/index.html?message_id=1", false),
        ] {
            assert_eq!(sourcepoint.is_match(address), message, "{address}");
        }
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
