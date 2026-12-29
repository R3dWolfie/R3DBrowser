//! What an extension may do and what it cannot do here, in words for the user.
use super::package::{self, Package, strings};
use super::permissions::category_name;

/// The sites an extension can reach, through its permissions or its page scripts.
fn sites(p: &Package) -> Vec<String> {
    let mut hosts = p.hosts.clone();
    hosts.extend(p.scripts.iter().flat_map(|script| script.allow.iter().cloned()));
    hosts.sort();
    hosts.dedup();
    hosts
}

fn data(p: &Package) -> &serde_json::Value {
    &p.manifest["browser_specific_settings"]["gecko"]["data_collection_permissions"]
}

fn access_to(hosts: &[String]) -> Option<String> {
    let has = |pattern: &str| hosts.iter().any(|s| s == pattern);
    if has("<all_urls>") || has("*://*/*") || (has("http://*/*") && has("https://*/*")) {
        return Some("Read and change pages on all websites".into());
    }
    // `https://*.example.org/*` -> `example.org`
    let mut names: Vec<_> = hosts
        .iter()
        .filter_map(|h| h.split_once("://")?.1.split('/').next())
        .map(|h| h.strip_prefix("*.").unwrap_or(h))
        .collect();
    names.sort();
    names.dedup();
    match names.len() {
        0 => None,
        1..=4 => Some(format!("Read and change pages on {}", names.join(", "))),
        n => Some(format!("Read and change pages on {}, and {} more sites", names[..3].join(", "), n - 3)),
    }
}

/// What a permission lets an extension do, as a line for a list.
fn ability(permission: &str) -> Option<&'static str> {
    Some(match permission {
        "browserSettings" => "See your homepage",
        "tabs" => "See tab addresses and titles",
        "storage" => "Save data on this device",
        "activeTab" => "Use the current tab when you click it",
        "cookies" => "Read and change cookies on the sites it has access to",
        "notifications" => "Show notifications",
        "alarms" => "Run at set times",
        "scripting" => "Run scripts on the pages it has access to",
        "declarativeNetRequest" => "Block network requests",
        "declarativeNetRequestWithHostAccess" => "Change requests to the sites it has access to",
        "webRequest" => "See requests on the sites it has access to",
        "webNavigation" => "See where you go on the sites it has access to",
        "contextMenus" | "menus" => "Add menu items",
        _ => return None,
    })
}

/// Permissions that change nothing here: not having them costs no feature, or the package's own
/// warnings already say what is missing.
const SILENT: &[&str] = &[
    "unlimitedStorage", "webRequestBlocking", "webRequestFilterResponse", "dns", "publicSuffix", "clipboardWrite",
    "offscreen", "idle", "geolocation", "declarativeNetRequestFeedback", "webRequestAuthProvider", "favicon", "mozillaAddons",
];

fn missing(permission: &str) -> &str {
    match permission {
        "theme" => "recolouring the browser's own windows",
        "downloads" | "downloads.open" => "saving files",
        "bookmarks" => "bookmarks",
        "history" => "browsing history",
        "sessions" => "closed tabs",
        "topSites" => "most visited sites",
        "nativeMessaging" => "programs on this computer",
        "privacy" => "the browser's privacy settings",
        "proxy" => "the browser's connection settings",
        "identity" => "signing in through the browser",
        "management" => "other extensions",
        "sidePanel" => "its side panel",
        "contextualIdentities" => "container tabs",
        "tabGroups" => "tab groups",
        "search" => "searching",
        "clipboardRead" => "reading the clipboard",
        other => other,
    }
}

/// What an extension may do, and what it cannot do here.
pub fn description(p: &Package) -> (Vec<String>, Vec<String>) {
    let mut access: Vec<String> = access_to(&sites(p)).into_iter().collect();
    let mut limits = p.warnings.clone();
    let mut lost = Vec::new();
    for permission in strings(&p.manifest["permissions"]).filter(|s| package::patterns(s).is_empty()) {
        match ability(permission) {
            Some(line) => access.push(line.into()),
            // A whole address that is not a web page's, such as `file:///*`.
            None if SILENT.contains(&permission) || permission.contains("://") => {}
            None => lost.push(missing(permission)),
        }
    }
    for item in strings(&data(p)["required"]).filter(|s| *s != "none") {
        access.push(format!("Collect and send {}", category_name(item)));
    }
    access.dedup();
    if !lost.is_empty() {
        limits.push(format!("Not available here: {}.", lost.join(", ")));
    }
    if p.manifest["background"]["service_worker"].is_string() {
        limits.push("It was made for Chrome, so some features may not work.".into());
    }
    (access, limits)
}

/// What the new version of an extension may do that the old one could not.
pub fn grown(old: &Package, new: &Package) -> Vec<String> {
    let had = sites(old);
    let hosts: Vec<_> = sites(new).into_iter().filter(|h| !Package::covers(&had, h)).collect();
    let mut more: Vec<String> = access_to(&hosts).into_iter().collect();
    let permissions = strings(&new.manifest["permissions"]).filter(|p| !old.has(p));
    more.extend(permissions.filter_map(ability).map(Into::into));
    let collected: Vec<_> = strings(&data(old)["required"]).collect();
    let items = strings(&data(new)["required"]).filter(|s| *s != "none" && !collected.contains(s));
    more.extend(items.map(|item| format!("Collect and send {}", category_name(item))));
    more
}

/// What the user chose along with adding an extension.
#[derive(Default)]
pub struct Choices {
    pub search: bool,
    pub new_tab: bool,
    pub private: bool,
}
