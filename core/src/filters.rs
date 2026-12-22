//! Filter lists as WebKit's content blockers take them: the half of ad blocking that needs no
//! WebKit. Each shell compiles and installs what `convert` returns.
use adblock::content_blocking::{CbAction, CbRule, CbTrigger, CbType};
use adblock::lists::{FilterSet, ParseOptions, RuleTypes};
use anyhow::{Result, ensure};
use std::collections::HashMap;

/// Part of every compiled filter's name. Change it when `convert` changes, so that filters made by
/// an older version are replaced at the next start.
pub const VERSION: &str = "v3";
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
            generic.push(rule);
        }
    }
    by_site.retain(|domain, _| !no_hiding.contains(domain));
    no_generic.extend(no_hiding);
    if !no_generic.is_empty() {
        // Must come last: it cancels everything before it on these sites.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_and_hiding_rules_are_separate() {
        let lists = vec!["||ads.test^\n@@||ads.test/ok.js\n".to_string(), "###banner\n".to_string()];
        let (out, by_site) = convert(lists).unwrap();
        assert!(by_site.is_empty());
        assert_eq!(out.iter().map(|o| o.0.as_str()).collect::<Vec<_>>(), ["v3-network-0", "v3-hiding"]);
        assert!(out[0].1.contains("ignore-previous-rules") && !out[0].1.contains("css-display-none"));
        assert!(out[1].1.contains("#banner") && !out[1].1.contains("ignore-previous-rules"));
    }

    #[test]
    fn exceptions_never_hide_anything() {
        let list = "a.test#@#body\n##.ad\na.test,b.test#@#.ad\nb.test,c.test##.promo\nb.test#@#.promo\n\
                    ##.gone\n#@#.gone\n##.entity\ngoogle.*#@#.entity\nd.test##.x\nd.test#@#.x\n\
                    @@||quiet.test^$generichide\n@@||off.test^$elemhide\n@@*$ghide,domain=e.test|f.test\n";
        let (rules, by_site) = hiding_rules(&[list.into()]);
        let shown: Vec<_> = rules
            .iter()
            .map(|r| {
                let list = |d: &Option<Vec<String>>| d.clone().unwrap_or_default().join(" ");
                let what = r.action.selector.as_deref().unwrap_or("IGNORE");
                format!("{what} if[{}] unless[{}]", list(&r.trigger.if_domain), list(&r.trigger.unless_domain))
            })
            .collect();
        assert_eq!(shown, [
            ".ad if[] unless[*a.test *b.test]",
            "IGNORE if[*quiet.test *e.test *f.test *off.test] unless[]",
        ]);
        assert_eq!(by_site, HashMap::from([("c.test".to_string(), vec![".promo".to_string()])]));

        let hostile = "a.test##.x{} input[value^=a]{background:url(//evil.test/a)} .y\na.test##.fine\n";
        assert_eq!(hiding_rules(&[hostile.into()]).1, HashMap::from([("a.test".to_string(), vec![".fine".to_string()])]));
    }
}
