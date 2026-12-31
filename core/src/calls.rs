//! Which sites find WebRTC, which calls in web pages are made with. A page that has it can learn the
//! addresses of this computer without asking: the one its provider gave it, also behind some VPNs,
//! and those in the networks at home and at work. So it is there for the sites that make calls and
//! not for the others.
use crate::address;
use crate::logins::origin;
use crate::settings::{Calls, Settings};
use serde_json::{Map, Value, json};

/// The name of a site's own answer in `Settings::permissions`.
pub const KIND: &str = "calls";
pub const CHOICES: &[(&str, Calls)] = &[("Off completely", Calls::Off), ("Only on call sites", Calls::CallSites), ("Everywhere", Calls::Everywhere)];

/// What one visits to talk to someone.
const CALL_SITES: &[&str] = &[
    "meet.google.com",
    "discord.com",
    "ptb.discord.com",
    "canary.discord.com",
    "teams.microsoft.com",
    "teams.live.com",
    "teams.cloud.microsoft",
    "web.whatsapp.com",
    "web.telegram.org",
    "app.zoom.us",
    "app.slack.com",
    "app.element.io",
    "call.element.io",
    "meet.jit.si",
    "8x8.vc",
    "whereby.com",
    "web.webex.com",
    "app.wire.com",
    "voice.r3dwolfie.com",
];

/// Whether a page at `uri` finds WebRTC: the site's own answer, or else a site that is known for
/// calls or may use the camera or microphone already. A private window does not use what is
/// remembered for sites.
pub fn allowed(settings: &Settings, uri: &str, private: bool) -> bool {
    match settings.calls {
        Calls::Off => false,
        Calls::Everywhere => true,
        Calls::CallSites => {
            let site = origin(uri).filter(|_| !private).and_then(|origin| settings.permissions.get(&origin));
            let answer = |kind: &str| site.and_then(|site| site.get(kind).copied());
            // Discord's page for signing in elsewhere makes no calls, and the way back from it must
            // not be loaded twice.
            let signs_in = uri.contains("oauth2");
            answer(KIND).filter(|_| !signs_in).unwrap_or_else(|| {
                let known = uri.starts_with("https://") && CALL_SITES.contains(&address::host(uri).as_str());
                !signs_in && (known || answer("camera") == Some(true) || answer("microphone") == Some(true))
            })
        }
    }
}

/// Remembers whether the site at `uri` may make calls. An answer that says what holds without it
/// is not kept.
pub fn set_site(settings: &mut Settings, uri: &str, on: bool) {
    let Some(origin) = origin(uri) else { return };
    if let Some(site) = settings.permissions.get_mut(&origin) {
        site.remove(KIND);
        if site.is_empty() {
            settings.permissions.remove(&origin);
        }
    }
    if allowed(settings, uri, false) != on {
        settings.permissions.entry(origin).or_default().insert(KIND.into(), on);
    }
}

/// For the start of every document and frame, in the page's own world: takes WebRTC away unless the
/// site the tab shows may make calls. The document looks that up itself, so it holds whatever was open in
/// the tab before. A lock behind WebKit's own switch, as WebKit runs no script in an empty frame a page
/// has just made. Nothing if all sites get the same.
pub fn script(settings: &Settings, private: bool) -> Option<String> {
    if settings.calls != Calls::CallSites {
        return None;
    }
    let answer = |origin: &String| Some((origin.clone(), Value::Bool(allowed(settings, origin, false))));
    let answers: Map<String, Value> = settings.permissions.keys().filter(|_| !private).filter_map(answer).collect();
    let (answers, sites) = (Value::Object(answers), json!(CALL_SITES));
    // A frame without an address of its own, and a window opened without one, are asked for whose they are.
    Some(format!(
        "(() => {{
  const above = location.ancestorOrigins, top = above.length ? above[above.length - 1] : self.origin;
  if ({answers}[top] ?? {sites}.some((site) => top === \"https://\" + site)) return;
  for (const name of Object.getOwnPropertyNames(window)) if (/^(webkit)?RTC/.test(name)) delete window[name];
}})()"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_for_the_sites_that_make_them() {
        assert_eq!(allowed(&Settings::default(), "https://discord.com/", false), cfg!(windows), "only where they connect");
        let mut settings = Settings { calls: Calls::CallSites, ..Settings::default() };
        let (call, news) = ("https://discord.com/channels/1/2", "https://news.test/today");
        assert!(allowed(&settings, call, false) && allowed(&settings, call, true));
        for other in [news, "https://discord.com/oauth2/authorize?client_id=1", "https://discord.com/login?redirect_to=%2Foauth2%2Fauthorize", "https://discord.com.evil.test/", "https://evil.test/discord.com", "about:blank", "file:///home/me/a.html", ""] {
            assert!(!allowed(&settings, other, false), "{other}");
        }
        // Switched on for one site, and off again without leaving anything behind.
        set_site(&mut settings, news, true);
        assert!(allowed(&settings, news, false) && !allowed(&settings, news, true), "a private window uses nothing remembered");
        set_site(&mut settings, news, false);
        assert!(settings.permissions.is_empty());
        set_site(&mut settings, call, false);
        assert!(!allowed(&settings, call, false) && allowed(&settings, "https://meet.google.com/x", false));
        set_site(&mut settings, call, true);
        assert!(settings.permissions.is_empty());
        // Who may use the microphone wants to talk.
        settings.permissions.entry("https://news.test".into()).or_default().insert("microphone".into(), true);
        assert!(allowed(&settings, news, false));
        set_site(&mut settings, news, false);
        assert!(!allowed(&settings, news, false) && settings.permissions["https://news.test"]["microphone"]);

        let script = |settings: &Settings, private| script(settings, private).unwrap_or_default();
        assert!(script(&settings, false).contains(r#"{"https://news.test":false}[top]"#) && script(&settings, true).contains("{}[top]"));
        assert!(script(&settings, false).contains(r#""discord.com""#));

        settings.calls = Calls::Off;
        assert!(script(&settings, false).is_empty());
        assert!(!allowed(&settings, call, false) && !allowed(&settings, news, false));
        settings.calls = Calls::Everywhere;
        assert!(allowed(&settings, "https://any.test/", true));
    }
}
