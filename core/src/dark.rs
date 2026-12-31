//! Dark pages: which light pages are shown dark, and the script and style that do it. The script
//! looks at a page once its own styles are in, and only a light one gets darkened. WebKit already
//! tells pages that the browser is dark, and those with a dark look of their own use it.
use crate::logins::origin;
use crate::settings::{DarkPages, Settings};
use serde_json::{Map, Value};

/// The name of a site's own answer in `Settings::permissions`.
pub const KIND: &str = "dark";
pub const CHOICES: &[(&str, DarkPages)] = &[("Off", DarkPages::Off), ("With a dark theme", DarkPages::WithDarkTheme), ("Always", DarkPages::Always)];

/// For pages that `dark.js` has marked, and no others. `card`: whether a graphics card draws them.
pub fn style(card: bool) -> &'static str {
    const PROCESSOR: &str = include_str!("../../src/dark.css");
    const CARD: &str = concat!(include_str!("../../src/dark.css"), include_str!("../../src/dark-card.css"));
    if card { CARD } else { PROCESSOR }
}

/// Whether the name of a graphics card, or of its driver, is of one that draws by itself: not of
/// a screen that a virtual machine makes up, nor of what a system uses until it has a driver.
pub fn draws(card: &str) -> bool {
    let card = card.to_lowercase();
    let made_up = ["basic display", "basic render", "remote display", "vmware", "vmwgfx", "virtualbox", "vbox", "qxl", "virtio", "red hat", "hyper-v", "hyperv", "parallels", "bochs", "cirrus", "vgem", "vkms", "simple-framebuffer", "simpledrm"];
    !card.trim().is_empty() && !made_up.iter().any(|name| card.contains(name))
}

/// What the setting says for every site: dark pages or not.
fn everywhere(settings: &Settings, dark_theme: bool) -> bool {
    match settings.dark_pages {
        DarkPages::Off => false,
        DarkPages::WithDarkTheme => dark_theme,
        DarkPages::Always => true,
    }
}

/// Whether a light page at `uri` is to be darkened: the site's own answer, or else the setting.
/// Only pages of the web and files; a private window does not use what is remembered for sites.
pub fn wanted(settings: &Settings, uri: &str, dark_theme: bool, private: bool) -> bool {
    if !["http://", "https://", "file://"].iter().any(|scheme| uri.starts_with(scheme)) {
        return false;
    }
    let origin = origin(uri).filter(|_| !private);
    let site = origin.and_then(|origin| settings.permissions.get(&origin)?.get(KIND).copied());
    site.unwrap_or_else(|| everywhere(settings, dark_theme))
}

/// Remembers whether the site at `uri` gets dark pages. An answer that says what the setting says
/// already is not kept.
pub fn set_site(settings: &mut Settings, uri: &str, on: bool, dark_theme: bool) {
    let Some(origin) = origin(uri) else { return };
    if on == everywhere(settings, dark_theme) {
        if let Some(site) = settings.permissions.get_mut(&origin) {
            site.remove(KIND);
            if site.is_empty() {
                settings.permissions.remove(&origin);
            }
        }
    } else {
        settings.permissions.entry(origin).or_default().insert(KIND.into(), on);
    }
}

/// `dark.js`, in a block of its own so that it can be run again in a page that has it.
pub fn source() -> String {
    format!("{{ {} }}", include_str!("../../src/dark.js"))
}

/// `dark.js` for a browser whose pages all share their scripts, as on Windows: each document looks
/// up what holds for the site its tab shows. Nothing if no site wants dark pages.
pub fn shared_script(settings: &Settings, dark_theme: bool) -> Option<String> {
    let everywhere = everywhere(settings, dark_theme);
    let answer = |(site, answers): (&String, &std::collections::BTreeMap<String, bool>)| Some((site.clone(), Value::Bool(*answers.get(KIND)?)));
    let sites: Map<String, Value> = settings.permissions.iter().filter_map(answer).collect();
    if !everywhere && !sites.values().any(|on| *on == true) {
        return None;
    }
    let (sites, source) = (Value::Object(sites), source());
    Some(format!(
        "if (/^(https?|file):$/.test(location.protocol)) {{
  const above = location.ancestorOrigins, site = above.length ? above[above.length - 1] : location.origin;
  if ({sites}[site] ?? {everywhere}) {source}
}}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_up_card_does_not_draw() {
        for real in ["amdgpu", "nvidia", "i915", "NVIDIA GeForce RTX 3060 Ti 32.0.15.6094", "Intel(R) UHD Graphics 31.0.101.2111", "AMD Radeon RX 7900 XTX"] {
            assert!(draws(real), "{real}");
        }
        for not in ["", " ", "Microsoft Basic Display Adapter 10.0.26100.1", "Red Hat QXL controller", "virtio-pci", "VMware SVGA 3D", "Microsoft Remote Display Adapter"] {
            assert!(!draws(not), "{not}");
        }
        assert!(style(true).starts_with(style(false)) && style(true).len() > style(false).len());
    }

    #[test]
    fn the_setting_the_theme_and_the_site_decide() {
        let mut settings = Settings::default();
        let (site, other) = ("https://news.test/today", "https://other.test/");
        assert!(wanted(&settings, site, true, false), "with a dark theme is the default");
        assert!(!wanted(&settings, site, false, false));
        // Only pages of the web and files: nothing of the browser's own.
        for own in ["", "about:blank", "webkit-extension://id/page.html", "data:text/html,x", "view-source:https://news.test/"] {
            assert!(!wanted(&settings, own, true, false), "{own}");
        }
        assert!(wanted(&settings, "file:///home/me/notes.html", true, false));

        // Off for one site, which leaves nothing behind when it is switched on again.
        set_site(&mut settings, site, false, true);
        assert!(!settings.permissions["https://news.test"][KIND]);
        assert!(!wanted(&settings, site, true, false) && wanted(&settings, other, true, false));
        assert!(wanted(&settings, site, true, true), "a private window uses nothing remembered");
        settings.permissions.get_mut("https://news.test").unwrap().insert("camera".into(), true);
        set_site(&mut settings, site, true, true);
        assert_eq!(settings.permissions["https://news.test"].keys().collect::<Vec<_>>(), ["camera"]);
        settings.permissions.clear();
        set_site(&mut settings, site, true, true);
        assert!(settings.permissions.is_empty());

        // On for one site while the browser is light, or the setting is off.
        set_site(&mut settings, site, true, false);
        assert!(wanted(&settings, site, false, false) && !wanted(&settings, other, false, false));
        settings.dark_pages = DarkPages::Off;
        assert!(wanted(&settings, site, true, false) && !wanted(&settings, other, true, false));
        settings.dark_pages = DarkPages::Always;
        assert!(wanted(&settings, other, false, false));
        set_site(&mut settings, site, true, false);
        assert!(settings.permissions.is_empty(), "what the setting says already is not kept");
        set_site(&mut settings, "about:blank", false, false);
        assert!(settings.permissions.is_empty());
    }

    #[test]
    fn a_shared_script_knows_the_sites() {
        let mut settings = Settings::default();
        assert_eq!(shared_script(&settings, false), None, "nothing runs in a light browser");
        assert!(shared_script(&settings, true).unwrap().contains("({}[site] ?? true)"));
        set_site(&mut settings, "https://news.test/today", false, true);
        assert!(shared_script(&settings, true).unwrap().contains(r#"({"https://news.test":false}[site] ?? true)"#));
        assert_eq!(shared_script(&settings, false), None);
        settings.permissions.clear();
        set_site(&mut settings, "https://news.test/today", true, false);
        assert!(shared_script(&settings, false).unwrap().contains(r#"({"https://news.test":true}[site] ?? false)"#));
    }
}
