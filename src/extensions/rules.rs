//! Convert only conditions we can preserve. Dropping a condition would block unrelated requests.
use super::package::{bytes, strings};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::path::Path;

fn filter(pattern: &str) -> Option<String> {
    if !pattern.is_ascii() || pattern.is_empty() || pattern.len() > 1024 {
        return None;
    }
    let mut regex = String::new();
    let mut text = pattern;
    if let Some(rest) = text.strip_prefix("||") {
        regex.push_str("^https?://([^/?#@]*\\.)?");
        text = rest;
    } else if let Some(rest) = text.strip_prefix('|') {
        regex.push('^');
        text = rest;
    }
    for c in text.trim_end_matches('|').chars() {
        match c {
            '*' => regex.push_str(".*"),
            '^' => regex.push_str("[^a-zA-Z0-9_.%-]"),
            '|' => return None,
            '.' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '$' | '\\' => {
                regex.push('\\');
                regex.push(c);
            }
            _ => regex.push(c),
        }
    }
    if text.ends_with('|') {
        regex.push('$');
    }
    Some(regex)
}

pub(super) fn convert(rule: &Value) -> Option<Value> {
    let condition = rule["condition"].as_object()?;
    if condition.get("isUrlFilterCaseSensitive").is_some_and(|v| !v.is_boolean())
        || rule["action"]["type"] != "block"
        || condition.keys().any(|key| {
            !matches!(key.as_str(), "urlFilter" | "resourceTypes" | "isUrlFilterCaseSensitive" | "domainType")
        })
    {
        return None;
    }
    let mut trigger = json!({"url-filter":filter(condition.get("urlFilter")?.as_str()?)?,
        "url-filter-is-case-sensitive":rule["condition"]["isUrlFilterCaseSensitive"] == true});
    if let Some(types) = condition.get("resourceTypes") {
        let types = strings(types)
            .map(|kind| match kind {
                "image" | "script" | "font" | "media" | "stylesheet" => Some(kind),
                "xmlhttprequest" => Some("fetch"),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        if types.is_empty() || types.len() != condition["resourceTypes"].as_array()?.len() {
            return None;
        }
        trigger["resource-type"] = json!(types);
    }
    if let Some(kind) = condition.get("domainType") {
        trigger["load-type"] = match kind.as_str()? {
            "firstParty" => json!(["first-party"]),
            "thirdParty" => json!(["third-party"]),
            _ => return None,
        };
    }
    Some(json!({"trigger":trigger,"action":{"type":"block"}}))
}

pub fn compile(dir: &Path, manifest: &Value, warnings: &mut Vec<String>) -> Result<Option<Vec<u8>>> {
    let lists = &manifest["declarative_net_request"]["rule_resources"];
    if lists.is_null() {
        return Ok(None);
    }
    if !strings(&manifest["permissions"]).any(|p| p == "declarativeNetRequest") {
        warnings.push("Needs network rules with site permissions, which are unavailable.".into());
        return Ok(None);
    }
    let mut rules = vec![];
    let mut skipped = false;
    let mut budget = 32 * 1024 * 1024usize;
    for list in lists.as_array().into_iter().flatten().filter(|v| v["enabled"] == true) {
        let data = bytes(dir, list["path"].as_str().unwrap_or("").trim_start_matches('/'))?;
        ensure!(data.len() <= budget, "Network rules too large");
        budget -= data.len();
        for rule in serde_json::from_slice::<Vec<Value>>(&data)? {
            if matches!(rule["action"]["type"].as_str(), Some("allow" | "allowAllRequests")) {
                warnings.push("Needs exceptions to network rules. The rules have been left off.".into());
                return Ok(None);
            }
            if let Some(converted) = convert(&rule) {
                rules.push(converted);
                ensure!(rules.len() <= 150_000, "Too many network rules");
            } else {
                skipped = true
            }
        }
    }
    if skipped {
        warnings.push("Some network rules cannot be applied. Only simple blocking rules work.".into())
    }
    Ok(if rules.is_empty() { None } else { Some(serde_json::to_vec(&rules)?) })
}

#[test]
fn never_broaden_network_conditions() {
    let mut rule = json!({"action":{"type":"block"},"condition":{"urlFilter":"||ad.test^","resourceTypes":["script"]}});
    let converted = convert(&rule).unwrap();
    assert_eq!(converted["trigger"]["resource-type"], json!(["script"]));
    assert!(converted["trigger"]["url-filter"].as_str().unwrap().contains("ad\\.test"));
    rule["condition"]["initiatorDomains"] = json!(["site.test"]);
    assert!(convert(&rule).is_none());
    rule["action"]["type"] = json!("redirect");
    assert!(convert(&rule).is_none());
}

// Compile only unconditional cancel listeners and preserve every filter. Match
// patterns include paths and ports, unlike the host permissions checked outside.
pub(super) fn cancel(filter: &Value, hosts: &[String]) -> Option<Vec<Value>> {
    use super::package::{Package, patterns};
    if !filter.as_object()?.keys().all(|k| matches!(k.as_str(), "urls" | "types")) {
        return None;
    }
    let mut types = vec![];
    if let Some(kinds) = filter.get("types") {
        for kind in kinds.as_array()? {
            types.push(match kind.as_str()? {
                "script" | "image" | "media" | "font" | "stylesheet" => kind.as_str()?,
                "xmlhttprequest" => "fetch",
                _ => return None,
            });
        }
        if types.is_empty() || types.len() > 6 {
            return None;
        }
    }
    fn pattern(p: &str) -> Option<String> {
        let (scheme, rest) = p.split_once("://")?;
        let (host, path) = rest.split_once('/')?;
        if host.len() > 253 || !path.is_ascii() || path.len() > 1024 || path.contains(['#', '|']) {
            return None;
        }
        let domain = if host == "*" {
            "[^/:@?#]+".into()
        } else if let Some(h) = host.strip_prefix("*.") {
            format!("([^/:@?#]+\\.)?{}", h.replace('.', r"\."))
        } else {
            host.replace('.', r"\.")
        };
        let path = path.split('*').map(|piece| regex::escape(piece).replace("\\-", "-")).collect::<Vec<_>>().join(".*");
        Some(format!("^{scheme}://{domain}(:[0-9]+)?/{path}$"))
    }
    let mut rules = vec![];
    let top = hosts
        .iter()
        .flat_map(|h| patterns(h))
        .map(|p| {
            let (scheme, rest) = p.split_once("://")?;
            pattern(&format!("{scheme}://{}/*", rest.split('/').next()?))
        })
        .collect::<Option<Vec<_>>>()?;
    let restrict_top = !Package::covers(hosts, "<all_urls>");
    let urls = filter.get("urls")?.as_array()?;
    if urls.len() > 256 || (restrict_top && top.len() * urls.len() > 4096) {
        return None;
    }
    for url in urls {
        let url = url.as_str()?;
        if !Package::covers(hosts, url) {
            return None;
        }
        for p in patterns(url) {
            let mut trigger = json!({"url-filter":pattern(&p)?,"url-filter-is-case-sensitive":true});
            if restrict_top {
                trigger["if-top-url"] = json!(top);
            }
            if !types.is_empty() {
                trigger["resource-type"] = json!(types);
            }
            rules.push(json!({"trigger":trigger,"action":{"type":"block"}}));
        }
    }
    (!rules.is_empty()).then_some(rules)
}

#[test]
fn cancel_rules_keep_scope() {
    let hosts = vec!["https://*.example.org/*".to_string()];
    let filter = json!({"urls":["https://cdn.example.org/a/*"],"types":["script"]});
    let rules = cancel(&filter, &hosts).unwrap();
    assert!(rules[0]["trigger"]["if-top-url"].is_array());
    assert_eq!(rules[0]["trigger"]["resource-type"], json!(["script"]));
    assert!(cancel(&json!({"urls":["<all_urls>"]}), &hosts).is_none());
    assert!(cancel(&json!({"urls":["https://cdn.example.org/*"],"tabId":12}), &hosts).is_none());
    assert!(cancel(&json!({"urls":["https://cdn.example.org/*"],"types":["sub_frame"]}), &hosts).is_none());
}
