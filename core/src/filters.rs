//! Filter lists as WebKit's content blockers take them: the half of ad blocking that needs no
//! WebKit. Each shell downloads the lists its own way, compiles what `convert` returns into its
//! WebKit's store, and keeps beside them what `Kept` holds.
use crate::settings::Settings;
use adblock::content_blocking::{CbAction, CbResourceType, CbRule, CbTrigger, CbType};
use adblock::lists::{FilterSet, ParseOptions, RuleTypes};
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The lists the user can switch off: name, what it does, address.
pub const LISTS: &[(&str, &str, &str)] = &[
    ("EasyList", "Ads", "https://easylist.to/easylist/easylist.txt"),
    ("EasyPrivacy", "Trackers", "https://easylist.to/easylist/easyprivacy.txt"),
    ("uBlock filters", "Ads that slip through, pop-ups, cookie tricks", "https://ublockorigin.github.io/uAssets/filters/filters.min.txt"),
    ("uBlock privacy", "More trackers", "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt"),
];
/// Loads `http://` addresses over HTTPS before anything is sent. Local names, bare IP addresses
/// and addresses with a port are left alone: those are routers, printers and work in progress.
pub const HTTPS_ONLY: &str = r#"[
    {"trigger": {"url-filter": "^http://[^/:]+\\.[a-z][a-z0-9-]*/"}, "action": {"type": "make-https"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.local/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.localhost/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.lan/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.internal/"}, "action": {"type": "ignore-previous-rules"}},
    {"trigger": {"url-filter": "^http://[^/:]+\\.home\\.arpa/"}, "action": {"type": "ignore-previous-rules"}}
]"#;
/// Fixes for pages the lists above break. Used whenever one of them is.
const UNBREAK: &str = "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt";
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);
/// The most a list may weigh: several times the size of the largest in use.
pub const MAX_LIST: usize = 32 << 20;

/// Which lists to use, by address.
#[derive(Default, PartialEq)]
pub struct Lists {
    pub builtin: Vec<String>,
    /// Added by the user. One that cannot be used is left out; the rest still work.
    pub custom: Vec<String>,
}

impl Lists {
    pub fn of(settings: &Settings) -> Self {
        let on = LISTS.iter().map(|l| l.2).filter(|url| !settings.disabled_lists.contains(*url));
        Self { builtin: on.map(Into::into).collect(), custom: settings.custom_lists.clone() }
    }

    fn is_empty(&self) -> bool {
        self.builtin.is_empty() && self.custom.is_empty()
    }

    fn names(&self) -> String {
        self.builtin.iter().chain(&self.custom).map(|url| format!("{url}\n")).collect()
    }

    /// Downloads the lists with `fetch` and hands their texts to `install`. If a built-in list
    /// fails, nothing is installed. A list the user added that fails is left out: those are
    /// returned, each with the reason.
    pub async fn update(
        &self,
        fetch: impl AsyncFn(&str) -> Result<Vec<u8>>,
        install: impl AsyncFn(Vec<String>) -> Result<()>,
    ) -> Result<Vec<(String, String)>> {
        let fetch = async |url: &str| -> Result<String> {
            let text = String::from_utf8_lossy(&fetch(url).await?).into_owned();
            ensure!(!text.trim_start().starts_with('<'), "this is a web page, not a filter list");
            Ok(text)
        };
        let mut texts = Vec::new();
        let unbreak = (!self.builtin.is_empty()).then_some(UNBREAK.to_string());
        for url in self.builtin.iter().chain(&unbreak) {
            texts.push(fetch(url).await.with_context(|| url.clone())?);
        }
        let mut failed = Vec::new();
        let builtin = texts.len();
        for url in &self.custom {
            match fetch(url).await {
                Ok(text) => texts.push(text),
                Err(e) => failed.push((url.clone(), format!("{e:#}"))),
            }
        }
        if let Err(e) = install(texts.clone()).await {
            // One of the user's lists may be too large or malformed: go on without them.
            if texts.len() == builtin {
                return Err(e);
            }
            texts.truncate(builtin);
            install(texts).await?;
            failed = self.custom.iter().map(|url| (url.clone(), format!("{e:#}"))).collect();
        }
        Ok(failed)
    }
}

/// What a shell keeps in the folder of its compiled filters, to know them at the next start.
#[derive(Clone)]
pub struct Kept {
    /// Names of the installed filters; its modification time is the last update.
    stamp: PathBuf,
    /// The addresses of the lists the installed filters were made from.
    chosen: PathBuf,
}

impl Kept {
    pub fn new(dir: &Path) -> Self {
        Self { stamp: dir.join("updated"), chosen: dir.join("lists") }
    }

    pub fn installed(&self) -> Vec<String> {
        let names = std::fs::read_to_string(&self.stamp).unwrap_or_default();
        names.lines().map(Into::into).collect()
    }

    pub fn set_installed(&self, names: &[String]) -> std::io::Result<()> {
        std::fs::write(&self.stamp, names.join("\n"))
    }

    /// Notes which lists the installed filters were made from.
    pub fn set_chosen(&self, lists: &Lists) -> std::io::Result<()> {
        std::fs::write(&self.chosen, lists.names())
    }

    /// When the filters were last updated.
    pub fn updated(&self) -> Option<SystemTime> {
        std::fs::metadata(&self.stamp).and_then(|m| m.modified()).ok()
    }

    /// `none` says that no filter of an earlier run could be read.
    pub fn is_stale(&self, lists: &Lists, none: bool) -> bool {
        let age = self.updated().and_then(|t| t.elapsed().ok());
        let changed = std::fs::read_to_string(&self.chosen).ok().is_some_and(|names| names != lists.names());
        (none && !lists.is_empty()) || age.is_none_or(|a| a > MAX_AGE) || changed
    }

    fn hiding_path(&self) -> PathBuf {
        self.stamp.with_file_name("hiding.json")
    }

    /// Reads a file of a megabyte: not for the main thread.
    pub fn hiding(&self) -> SiteHiding {
        serde_json::from_slice(&std::fs::read(self.hiding_path()).unwrap_or_default()).unwrap_or_default()
    }

    pub fn set_hiding(&self, hiding: &SiteHiding) -> Result<()> {
        Ok(std::fs::write(self.hiding_path(), serde_json::to_vec(hiding)?)?)
    }
}

/// The stylesheet that hides a site's own ads. Often empty.
pub fn hiding_css(hiding: &SiteHiding, host: &str) -> String {
    let parents = std::iter::successors(Some(host), |h| h.split_once('.').map(|(_, parent)| parent));
    // One rule per selector: an invalid selector would void a whole list of them.
    let selectors = parents.filter_map(|domain| hiding.get(domain)).flatten();
    selectors.map(|s| format!("{s}{{display:none!important}}\n")).collect()
}

/// Part of every compiled filter's name. Change it when `convert` changes, so that filters made by
/// an older version are replaced at the next start.
pub const VERSION: &str = "v5";
/// WebKit rejects lists with more than 150,000 rules.
const MAX_RULES: usize = 150_000;

/// Selectors to hide, by site. Subdomains are included.
pub type SiteHiding = HashMap<String, Vec<String>>;

/// Returns the lists to compile, by name, and the hiding rules of particular sites.
pub fn convert(lists: Vec<String>) -> Result<(Vec<(String, String)>, SiteHiding)> {
    // Exceptions only affect rules in the same compiled list, so each chunk needs all of them.
    let (exceptions, rules): (Vec<CbRule>, Vec<CbRule>) =
        to_rules(&lists, RuleTypes::NetworkOnly).into_iter().partition(|r| r.action.typ == CbType::IgnorePreviousRules);
    ensure!(exceptions.len() < MAX_RULES / 2, "too many exceptions in the filter lists");
    let mut out = Vec::new();
    for (i, chunk) in rules.chunks(MAX_RULES - exceptions.len()).enumerate() {
        let all: Vec<&CbRule> = chunk.iter().chain(&exceptions).collect();
        out.push((format!("{VERSION}-network-{i}"), serde_json::to_string(&all)?));
    }
    let (everywhere, by_site) = hiding_rules(&lists);
    ensure!(everywhere.len() <= MAX_RULES, "too many element hiding rules in the filter lists");
    if !everywhere.is_empty() {
        out.push((format!("{VERSION}-hiding"), serde_json::to_string(&everywhere)?));
    }
    Ok((out, by_site))
}

fn to_rules(lists: &[String], rule_types: RuleTypes) -> Vec<CbRule> {
    let mut set = FilterSet::new(true);
    for text in lists {
        set.add_filter_list(text.clone(), ParseOptions { rule_types, ..Default::default() });
    }
    set.into_content_blocking().expect("the set was created in debug mode").0
}

/// Element hiding. The adblock crate turns the exception `a.com#@#body` into "hide body everywhere
/// but on a.com", which blanks the rest of the web, so exceptions are resolved here instead.
fn hiding_rules(lists: &[String]) -> (Vec<CbRule>, SiteHiding) {
    let mut excepted: HashMap<&str, Vec<&str>> = HashMap::new();
    let (mut no_generic, mut no_hiding) = (Vec::new(), Vec::new());
    let mut plain = Vec::new();
    for line in lists.iter().flat_map(|l| l.lines()) {
        if let Some((domains, selector)) = line.split_once("#@#") {
            excepted.entry(selector.trim()).or_default().extend(domains.split(',').map(str::trim));
        } else if let Some((pattern, options)) = line.strip_prefix("@@").and_then(|l| l.rsplit_once('$')) {
            let has = |names: [&str; 2]| options.split(',').any(|o| names.contains(&o));
            let sites = sites_of(pattern, options);
            if has(["elemhide", "ehide"]) {
                no_hiding.extend(sites);
            } else if has(["generichide", "ghide"]) {
                no_generic.extend(sites);
            }
        } else {
            plain.push(line);
        }
    }

    let with_subdomains = |d: &str| format!("*{}", d.trim_start_matches('*'));
    let (mut generic, mut by_site) = (Vec::new(), SiteHiding::new());
    let mut links = Vec::new();
    for mut rule in to_rules(&[plain.join("\n")], RuleTypes::CosmeticOnly) {
        let except = rule.action.selector.as_deref().and_then(|s| excepted.get(s)).map_or(&[][..], |d| d);
        // An exception for all sites, or one WebKit cannot express ("google.*"): better to show an
        // ad than to break a page.
        if except.iter().any(|d| d.is_empty() || d.contains('*') || d.starts_with('~')) {
            continue;
        }
        if let Some(domains) = &rule.trigger.if_domain {
            for domain in domains.iter().filter(|d| !except.contains(&d.as_str())) {
                let selector = rule.action.selector.clone().unwrap_or_default();
                // These end up in a stylesheet. With braces a list could add rules of its own there.
                if selector.contains(['{', '}']) {
                    continue;
                }
                by_site.entry(domain.clone()).or_default().push(selector);
            }
        } else {
            let mut domains = rule.trigger.unless_domain.take().unwrap_or_default();
            domains.extend(except.iter().map(|d| d.to_string()));
            domains.iter_mut().for_each(|d| *d = with_subdomains(d));
            rule.trigger.unless_domain = Some(domains).filter(|d| !d.is_empty());
            // WebKit makes one style sheet of those for every site, once. The others it looks up at
            // every request, hundreds of them for each picture, if they are not for pages only.
            if rule.trigger.unless_domain.is_some() {
                rule.trigger.resource_type = Some([CbResourceType::Document].into());
            }
            let link = rule.action.selector.as_deref().and_then(link_to);
            match link.filter(|_| rule.trigger.unless_domain.is_none()) {
                Some(link) => links.push(link.to_string()),
                None => generic.push(rule),
            }
        }
    }
    // Some 300 kinds of addresses. As a rule each, WebKit tries them on every link one by one, and
    // those that do not say "a" on everything there is: 3% of Speedometer.
    if !links.is_empty() {
        generic.push(CbRule {
            action: CbAction { typ: CbType::CssDisplayNone, selector: Some(format!("a:is({})", links.join(", "))) },
            trigger: CbTrigger { url_filter: ".*".into(), ..Default::default() },
        });
    }
    by_site.retain(|domain, _| !no_hiding.contains(domain));
    no_generic.extend(no_hiding);
    if !no_generic.is_empty() {
        // Must come last: it cancels everything before it on these sites. And for every request: at
        // each that it does not cancel, WebKit adds the style sheet for every site to the page.
        generic.push(CbRule {
            action: CbAction { typ: CbType::IgnorePreviousRules, selector: None },
            trigger: CbTrigger {
                url_filter: ".*".into(),
                if_domain: Some(no_generic.iter().map(|d| with_subdomains(d)).collect()),
                ..Default::default()
            },
        });
    }
    (generic, by_site)
}

/// The part about the address, of a selector that is about nothing but where a link goes.
fn link_to(selector: &str) -> Option<&str> {
    let address = selector.strip_prefix('a').unwrap_or(selector);
    let value = address.strip_prefix("[href")?.strip_suffix(']')?;
    let value = value.strip_prefix(['^', '*', '$']).unwrap_or(value).strip_prefix("=\"")?;
    // To the end, and nothing after it: another part, or an "i" for any case, stays as it is.
    let value = value.strip_suffix('"')?;
    (!value.is_empty() && !value.contains(['"', '\\', '\n'])).then_some(address)
}

/// The whole sites an exception covers: `||a.com^` or `$domain=a.com|b.com`.
fn sites_of(pattern: &str, options: &str) -> Vec<String> {
    let valid = |d: &&str| {
        !d.is_empty() && d.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
    };
    if let Some(domains) = options.split(',').find_map(|o| o.strip_prefix("domain=").or(o.strip_prefix("from="))) {
        return domains.split('|').filter(valid).map(Into::into).collect();
    }
    let site = pattern.strip_prefix("||").map(|p| p.trim_end_matches('^'));
    site.iter().filter(|d| valid(d)).map(|d| d.to_string()).collect()
}

/// Whether a filter list can be at this address.
pub fn valid_list(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or(url.strip_prefix("http://")).unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    crate::address::host_of(host).is_some() && !path.is_empty() && !url.contains(char::is_whitespace)
}

/// "5 minutes ago"
pub fn ago(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_and_hiding_rules_are_separate() {
        let lists = vec!["||ads.test^\n@@||ads.test/ok.js\n".to_string(), "###banner\n".to_string()];
        let (out, by_site) = convert(lists).unwrap();
        assert!(by_site.is_empty());
        assert_eq!(out.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), ["v5-network-0", "v5-hiding"]);
        assert!(out[0].1.contains("ignore-previous-rules") && !out[0].1.contains("css-display-none"));
        assert!(out[1].1.contains("#banner") && !out[1].1.contains("ignore-previous-rules"));
    }

    #[test]
    fn links_are_hidden_by_one_rule() {
        assert_eq!(link_to(r#"a[href^="https://ads.test/"]"#), Some(r#"[href^="https://ads.test/"]"#));
        assert_eq!(link_to(r#"[href*="/jump?r="]"#), Some(r#"[href*="/jump?r="]"#));
        assert_eq!(link_to(r#"a[href="https://ads.test/"]"#), Some(r#"[href="https://ads.test/"]"#));
        for other in [r#"a[href^="//ads.test/" i]"#, r#"a[href^="x"][target]"#, r#"[href="x"] > img"#, r#"div[href="x"]"#, r#"a[href^="x"] b[id="y"]"#, r#"a[href="a\"]"#, "a[href]", "a", ".href", r#"a[href=""]"#] {
            assert_eq!(link_to(other), None, "{other}");
        }
        let list = r###"
##a[href^="https://ads.test/"]
##[href^="https://more.test/"]
##a[href^="https://excepted.test/"]
good.test#@#a[href^="https://excepted.test/"]
##a[href^="https://never.test/"]
#@#a[href^="https://never.test/"]
##.banner
one.test##a[href^="https://here.test/"]
"###;
        let (rules, by_site) = hiding_rules(&[list.to_string()]);
        let selectors: Vec<_> = rules.iter().map(|r| (r.action.selector.as_deref().unwrap(), r.trigger.unless_domain.is_some())).collect();
        assert!(selectors.contains(&(r#"a:is([href^="https://ads.test/"], [href^="https://more.test/"])"#, false)), "{selectors:?}");
        // One that does not hold everywhere keeps a rule of its own, which says where.
        assert!(selectors.contains(&(r#"a[href^="https://excepted.test/"]"#, true)), "{selectors:?}");
        assert!(selectors.contains(&(".banner", false)) && selectors.len() == 3, "{selectors:?}");
        assert_eq!(by_site["one.test"], [r#"a[href^="https://here.test/"]"#]);
    }

    #[test]
    fn exceptions_never_hide_anything() {
        let list = "a.test#@#body\n##.plain\n##.ad\na.test,b.test#@#.ad\nb.test,c.test##.promo\nb.test#@#.promo\n\
                    ##.gone\n#@#.gone\n##.entity\ngoogle.*#@#.entity\nd.test##.x\nd.test#@#.x\n\
                    @@||quiet.test^$generichide\n@@||off.test^$elemhide\n@@*$ghide,domain=e.test|f.test\n";
        let (rules, by_site) = hiding_rules(&[list.into()]);
        let shown: Vec<_> = rules
            .iter()
            .map(|r| {
                let list = |d: &Option<Vec<String>>| d.clone().unwrap_or_default().join(" ");
                let what = r.action.selector.as_deref().unwrap_or("IGNORE");
                let at = if r.trigger.resource_type.is_some() { "pages" } else { "every request" };
                format!("{what} if[{}] unless[{}] {at}", list(&r.trigger.if_domain), list(&r.trigger.unless_domain))
            })
            .collect();
        assert_eq!(shown, [
            ".plain if[] unless[] every request",
            ".ad if[] unless[*a.test *b.test] pages",
            "IGNORE if[*quiet.test *e.test *f.test *off.test] unless[] every request",
        ]);
        assert_eq!(by_site, HashMap::from([("c.test".to_string(), vec![".promo".to_string()])]));

        let hostile = "a.test##.x{} input[value^=a]{background:url(//evil.test/a)} .y\na.test##.fine\n";
        assert_eq!(hiding_rules(&[hostile.into()]).1, HashMap::from([("a.test".to_string(), vec![".fine".to_string()])]));
    }

    #[test]
    fn hiding_css_covers_subdomains() {
        let hiding = HashMap::from([("a.test".to_string(), vec![".ad".to_string()]), ("b.a.test".to_string(), vec!["#x".to_string()])]);
        assert_eq!(hiding_css(&hiding, "b.a.test"), "#x{display:none!important}\n.ad{display:none!important}\n");
        assert_eq!(hiding_css(&hiding, "nota.test"), "");
    }

    /// Runs a future that never has to wait.
    fn now<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        match future.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
            std::task::Poll::Ready(value) => value,
            std::task::Poll::Pending => panic!("nothing here waits"),
        }
    }

    #[test]
    fn a_failing_list_of_the_user_is_left_out() {
        let lists = Lists { builtin: vec!["https://a.test/list".into()], custom: vec!["https://b.test/page".into(), "https://c.test/big".into()] };
        let fetch = async |url: &str| -> Result<Vec<u8>> {
            ensure!(!url.contains("gone"), "HTTP 404");
            Ok(if url.contains("page") { " <html>".into() } else { format!("||{url}^").into_bytes() })
        };
        let installed = std::cell::RefCell::new(Vec::new());
        let install = async |texts: Vec<String>| -> Result<()> {
            ensure!(!texts.iter().any(|text| text.contains("big")), "too many rules");
            installed.replace(texts);
            Ok(())
        };
        let failed = now(lists.update(fetch, install)).unwrap();
        // The built-in list and the fixes that go with it; the user's lists are both named.
        assert_eq!(*installed.borrow(), ["||https://a.test/list^".to_string(), format!("||{UNBREAK}^")]);
        assert_eq!(failed.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["https://b.test/page", "https://c.test/big"]);
        assert_eq!(failed[1].1, "too many rules");

        let gone = Lists { builtin: vec!["https://a.test/gone".into()], custom: Vec::new() };
        installed.take();
        assert!(now(gone.update(fetch, install)).is_err());
        assert!(installed.borrow().is_empty(), "nothing is installed when a built-in list fails");
    }

    #[test]
    fn filters_are_stale_when_old_missing_or_made_from_other_lists() {
        let dir = crate::testing::tempdir().unwrap();
        let kept = Kept::new(dir.path());
        let lists = Lists { builtin: vec!["https://a.test/list".into()], custom: Vec::new() };
        assert!(kept.is_stale(&lists, false), "never updated");
        kept.set_installed(&["v3-network-0".into(), "v3-hiding".into()]).unwrap();
        kept.set_chosen(&lists).unwrap();
        assert_eq!(kept.installed(), ["v3-network-0", "v3-hiding"]);
        assert!(!kept.is_stale(&lists, false));
        assert!(kept.is_stale(&lists, true), "the filters could not be read");
        assert!(kept.is_stale(&Lists::default(), false), "other lists were chosen");
        kept.set_chosen(&Lists::default()).unwrap();
        assert!(!kept.is_stale(&Lists::default(), true), "no lists make no filters");
        kept.set_hiding(&HashMap::from([("a.test".to_string(), vec![".ad".to_string()])])).unwrap();
        assert_eq!(kept.hiding()["a.test"], [".ad"]);
    }
}
