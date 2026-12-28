//! Cookie pop-ups get "reject" for an answer, by DuckDuckGo's autoconsent: `src/autoconsent`,
//! version 19.3.0 of the npm package `@duckduckgo/autoconsent`, unchanged, under the MPL 2.0.
//!
//! Running, autoconsent takes a page 10 MB and more with its rules, so it runs only once a page
//! shows a pop-up. Until then `src/consent.js` watches for one, in every frame, in a script world of
//! its own, and then asks the browser for the rules for that frame's address.
//!
//! Autoconsent is only ever told to opt out.
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// Isolated script world, so pages cannot reach autoconsent or its way to the browser.
pub const WORLD: &str = "r3dbrowser-consent";
/// The name the watch posts its messages to.
pub const HANDLER: &str = "consent";
const AUTOCONSENT: &str = include_str!("../../src/autoconsent/autoconsent.playwright.js");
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

/// The watch for pop-ups, for the start of every http and https page and frame, in `WORLD`.
pub fn script() -> String {
    // Autoconsent comes along as a function that is not run: to a page that is its text
    // and no more, and code brought in later would be at the mercy of the page's rules
    // about making code from text.
    let (known, frames) = (json!(RULES.known()), json!(RULES.frames()));
    format!("{{ const KNOWN = {known}, FRAMES = {frames};\nfunction autoconsent() {{ {AUTOCONSENT}\n}}\n{} }}", include_str!("../../src/consent.js"))
}

/// The answer to a message of the watch, which has seen a pop-up. Empty if `on` is not true for
/// what the user wants on this site.
pub fn answer(message: &str, on: bool) -> Option<String> {
    let message = serde_json::from_str::<Value>(message).ok()?;
    let rules = on.then(|| RULES.for_address(message["url"].as_str().unwrap_or_default(), message["main"] == true));
    Some(rules.map_or(json!({}), |rules| json!({"config": config(), "rules": rules})).to_string())
}

/// What autoconsent is told as it starts.
pub fn config() -> Value {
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

pub static RULES: LazyLock<Rules> =
    LazyLock::new(|| Rules::new(include_str!("../../src/autoconsent/compact-rules.json"), include_str!("../../src/autoconsent/coverage.json")));

/// Autoconsent's rules as they come, sorted: those for any site, then those for frames, then
/// those for single sites. Their texts are in one list that is sorted alike, and a rule names a
/// text by its place there. Little is copied out of the file.
pub struct Rules {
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
    pub fn known(&self) -> Vec<String> {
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
    pub fn for_address(&self, url: &str, main: bool) -> Box<RawValue> {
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
        let all: Value = serde_json::from_str(include_str!("../../src/autoconsent/compact-rules.json")).unwrap();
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
}
