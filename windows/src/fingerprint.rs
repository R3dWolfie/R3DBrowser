//! Fingerprinting protection: the script of the Linux version (src/fingerprint.js), which puts a
//! little noise into what a page reads back from a canvas, WebGL and audio, the same all session
//! on one site and another on the next.
//!
//! On Linux each tab has a script of its own, with the seed of the site it shows. Here all pages
//! share their scripts, so every document works its seed out: from a key that is made at each
//! start of the browser and the host the tab shows, before any script of the page runs. Nothing
//! the page can reach holds the key, and a seed does not give it away. Two hosts of one site
//! (`www.` and `login.`) get seeds of their own, which on Linux share one.
//!
//! WebKit's current main branch, which this version is built from, puts noise into canvases by
//! itself. It leaves alone what is read from WebGL, the screen and the number of processors.
use crate::settings::Settings;
use r3dbrowser_core::permissions::FINGERPRINTING;
use std::hash::{BuildHasher, Hasher, RandomState};

/// HalfSipHash-2-4, a keyed hash made for short texts and 32-bit numbers, written for a page.
const SEED: &str = r#"(text, k0, k1) => {
  let v0 = k0, v1 = k1, v2 = 0x6c796765 ^ k0, v3 = 0x74656462 ^ k1;
  const turn = (x, by) => (x << by) | (x >>> (32 - by));
  const mix = (rounds) => {
    while (rounds--) {
      v0 = (v0 + v1) | 0; v1 = turn(v1, 5) ^ v0; v0 = turn(v0, 16); v2 = (v2 + v3) | 0; v3 = turn(v3, 8) ^ v2;
      v0 = (v0 + v3) | 0; v3 = turn(v3, 7) ^ v0; v2 = (v2 + v1) | 0; v1 = turn(v1, 13) ^ v2; v2 = turn(v2, 16);
    }
  };
  let word = 0;
  for (let i = 0; i < text.length; i++) {
    word |= (text.charCodeAt(i) & 255) << (8 * (i & 3));
    if ((i & 3) === 3) { v3 ^= word; mix(2); v0 ^= word; word = 0; }
  }
  word |= text.length << 24;
  v3 ^= word; mix(2); v0 ^= word; v2 ^= 255; mix(4);
  return v1 ^ v3;
}"#;

/// The script for every document, with a key of its own each time it is asked for: once for each
/// start of the browser.
pub fn script() -> String {
    // The standard library's hash tables get their keys from the system's random numbers.
    let key = RandomState::new().build_hasher().finish();
    let (low, high) = (key as u32, (key >> 32) as u32);
    let protect = include_str!("../../src/fingerprint.js");
    format!(
        r#"(() => {{
  let host = "";
  try {{
    const all = location.ancestorOrigins, top = all && all.length ? all[all.length - 1] : origin;
    if (top.includes("://")) host = new URL(top).hostname;
  }} catch {{}}
  // Never zero, which the script takes for "none".
  ({protect})(host, ({SEED})(host, {low}, {high}) | 1);
}})()"#
    )
}

/// The sites that go without protection because the user said so, for a site that it breaks.
pub fn exempt(settings: &Settings) -> Vec<String> {
    settings.permissions.iter().filter(|(_, answers)| answers.get(FINGERPRINTING) == Some(&true)).map(|(origin, _)| origin.clone()).collect()
}

/// `script`, but for the pages of these sites and what they embed: there it does nothing. All
/// pages share their scripts here, so each document looks which site the tab shows.
pub fn except(script: &str, exempt: &[String]) -> String {
    let exempt = serde_json::to_string(exempt).unwrap_or_else(|_| "[]".into());
    format!(
        r#"(() => {{
  let top = "";
  try {{
    const all = location.ancestorOrigins;
    top = all && all.length ? all[all.length - 1] : origin;
  }} catch {{}}
  if ({exempt}.includes(top)) return;
  {script}
}})()"#
    )
}

/// Remembers whether the site at `uri` goes without protection.
pub fn set_site(settings: &mut Settings, uri: &str, off: bool) {
    if let Some(origin) = r3dbrowser_core::logins::origin(uri) {
        r3dbrowser_core::permissions::set(settings, &origin, FINGERPRINTING, off.then_some(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_are_exempt_by_name() {
        let mut settings = Settings::default();
        set_site(&mut settings, "https://maps.test/place?x=1", true);
        set_site(&mut settings, "https://other.test/", true);
        set_site(&mut settings, "https://other.test/again", false);
        assert_eq!(exempt(&settings), ["https://maps.test"]);
        let script = except("protect()", &exempt(&settings));
        assert!(script.contains(r#"["https://maps.test"].includes(top)) return;"#) && script.contains("protect()"));
        assert!(settings.permissions.get("https://other.test").is_none());
    }
}
