//! Everything the user can change, kept in settings.json, and the theme made from it.
use crate::theme::{self, Theme};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Startup {
    RestoreTabs,
    Homepage,
    NewTab,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Scheme {
    Dark,
    Light,
    System,
}

/// What a page may start playing by itself.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Autoplay {
    Allow,
    /// Only what makes no sound.
    BlockAudio,
    BlockAll,
}

/// What happens with a page that plays only in browsers with a licence for its protection.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Elsewhere {
    /// Offer to open it in another browser.
    Ask,
    Always,
    Never,
}

/// Which sites find WebRTC, for calls.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Calls {
    /// Those known for calls and those the user allows, with "calls" in `permissions`.
    CallSites,
    Everywhere,
    Off,
}

/// How much is done against sites that recognise the computer by how it draws and sounds.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum Fingerprinting {
    /// Noise in what pages read back, and a common screen size.
    Standard,
    Off,
}

/// When light pages are shown dark.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub enum DarkPages {
    Off,
    /// While the browser itself is dark.
    WithDarkTheme,
    Always,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub startup: Startup,
    /// Empty for the built-in new tab page.
    pub homepage: String,
    pub new_tab_is_homepage: bool,
    pub home_button: bool,
    /// Search address; `%s` stands for the query.
    pub search: String,
    pub scheme: Scheme,
    /// Sites can differ, with "dark" in `permissions`.
    pub dark_pages: DarkPages,
    /// The one number the whole R3D palette is built from, as on the R3D website.
    pub accent_hue: u16,
    /// The name of the theme in use, one of `themes` or of those that come along. Empty for none.
    pub theme: String,
    /// The user's own, by name.
    pub themes: Vec<Theme>,
    pub vertical_tabs: bool,
    /// Width of the tab sidebar, and whether it shows only icons.
    pub sidebar_width: i32,
    pub sidebar_collapsed: bool,
    /// Default page zoom; 1.0 is 100%.
    pub zoom: f64,
    pub block_ads: bool,
    /// Minutes until background tabs are unloaded; 0 keeps them loaded.
    pub sleep_minutes: u32,
    /// Days until a tab that was not used is closed into the archive; 0 never archives.
    pub archive_days: u32,
    pub offer_passwords: bool,
    /// Fill in a site's only saved login as its page opens, without being asked.
    pub fill_logins: bool,
    /// Offer saved cards and addresses in forms, and to save new ones.
    pub fill_cards: bool,
    pub fill_addresses: bool,
    pub agent_control: bool,
    pub agent_search: bool,
    /// Shortcuts that differ from the defaults, by action name.
    pub keys: BTreeMap<String, Vec<String>>,
    pub extension_grants: BTreeMap<String, BTreeSet<String>>,
    pub new_tab_extension: Option<String>,
    /// Search engines that extensions brought along, by extension: name and address.
    pub extension_search: BTreeMap<String, (String, String)>,
    /// The extension whose search engine is in use, and the address used before it.
    pub search_before: Option<(String, String)>,
    /// Extensions the user lets into private windows.
    pub private_extensions: BTreeSet<String>,
    pub disabled_extensions: BTreeSet<String>,
    pub auto_update: bool,
    /// Empty for the system's Downloads folder.
    pub download_dir: String,
    pub ask_where_to_save: bool,
    /// Sites whose tabs are never unloaded, by host. Subdomains are included.
    pub never_sleep: BTreeSet<String>,
    pub compact: bool,
    /// For pages, in pixels. A page never shows text smaller than the minimum; 0 for no minimum.
    pub font_size: u32,
    pub min_font_size: u32,
    /// Text in reader view, in percent of its usual size.
    pub reader_text_size: u32,
    /// Built-in filter lists that are switched off, and lists the user added, by address.
    pub disabled_lists: BTreeSet<String>,
    pub custom_lists: Vec<String>,
    pub https_only: bool,
    pub block_third_party_cookies: bool,
    /// Answer cookie pop-ups with "reject".
    pub reject_cookies: bool,
    /// Check the spelling of what is typed on pages, in the languages the system is set to.
    pub spell_check: bool,
    /// Netflix and the like.
    pub elsewhere: Elsewhere,
    /// Windows did not ask about it up to 0.4 and wrote down "Off" all the same: under a name of its own that is no answer.
    #[cfg_attr(windows, serde(rename = "web_calls"))]
    pub calls: Calls,
    /// Sites can differ, with "autoplay" in `permissions`.
    pub autoplay: Autoplay,
    /// Sites can go without, with "fingerprinting" in `permissions`. Private windows never do.
    pub fingerprinting: Fingerprinting,
    /// What each site may do without asking: origin, then "camera", "microphone", "location",
    /// "notifications", "autoplay", "fingerprinting" or "dark".
    pub permissions: BTreeMap<String, BTreeMap<String, bool>>,
    /// Origins where saving a password is never offered.
    pub never_save: BTreeSet<String>,
    /// Offer to translate pages written in another language than `translate_into`.
    pub offer_translation: bool,
    /// The language pages are translated into, as a code such as "en"; empty for the system's.
    pub translate_into: String,
    /// Languages whose pages are translated as they open, by code.
    pub always_translate: BTreeSet<String>,
    /// Sites where translation is never offered, by host.
    pub never_translate: BTreeSet<String>,
    /// The new tab page has made its first offers (import, vertical tabs, default browser) and
    /// the user has put them away.
    pub welcomed: bool,
    /// The R3D account this computer syncs with; empty while signed out. Its secrets are in the
    /// keyring, or on Windows locked in a file of their own, not here.
    pub sync_email: String,
    /// A random name for this computer's list of open tabs, made at the first sign-in.
    pub sync_device: String,
    /// The server's number for this computer's session, as told at sign-in: which of the
    /// account's devices this one is. No secret.
    pub sync_session: String,
    /// What this computer is called on the account's other devices; empty for "R3DBrowser on"
    /// and the computer's name.
    pub device_name: String,
    /// Kagi summarizes a page as its key moments, not as a paragraph.
    pub summary_key_moments: bool,
    /// What is not synced, by collection: "bookmarks", "history", "logins", "cards", "addresses", "tabs".
    pub sync_off: BTreeSet<String>,
    /// Shapes drawn over a page with the right mouse button held run commands.
    pub mouse_gestures: bool,
    /// The size of the window used last, and whether it filled the screen.
    pub window_size: (i32, i32),
    pub maximized: bool,
    /// Crash reports go without asking. Until then the browser asks after a crash.
    pub send_crash_reports: bool,
    /// It was asked once, on its own, whether to send them.
    pub asked_about_reports: bool,
    /// How wide the picture-in-picture window was last, and the corner of the screen it was
    /// left in, from the top left clockwise. Only KDE says where it is.
    pub pip_width: i32,
    pub pip_corner: u8,
    /// A video playing with sound goes on in the picture-in-picture window when its tab is left.
    pub pip_auto: bool,
}

pub const SEARCH_ENGINES: &[(&str, &str)] = &[
    ("DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    ("Google", "https://www.google.com/search?q=%s"),
    ("Kagi", "https://kagi.com/search?q=%s"),
    ("Brave Search", "https://search.brave.com/search?q=%s"),
    ("Startpage", "https://www.startpage.com/do/search?q=%s"),
    ("Bing", "https://www.bing.com/search?q=%s"),
];

pub const ACCENTS: &[(&str, u16)] =
    &[("Cherry", 22), ("Amber", 55), ("Gold", 95), ("Green", 145), ("Cyan", 200), ("Blue", 250), ("Violet", 300), ("Pink", 350)];

impl Default for Settings {
    fn default() -> Self {
        Self {
            startup: Startup::RestoreTabs,
            homepage: String::new(),
            new_tab_is_homepage: false,
            home_button: true,
            search: SEARCH_ENGINES[0].1.into(),
            scheme: Scheme::Dark,
            dark_pages: DarkPages::WithDarkTheme,
            accent_hue: ACCENTS[0].1,
            theme: String::new(),
            themes: Vec::new(),
            vertical_tabs: false,
            sidebar_width: 240,
            sidebar_collapsed: false,
            zoom: 1.0,
            block_ads: true,
            sleep_minutes: 1,
            archive_days: 7,
            offer_passwords: true,
            fill_logins: true,
            fill_cards: true,
            fill_addresses: true,
            agent_control: false,
            agent_search: false,
            keys: BTreeMap::new(),
            extension_grants: BTreeMap::new(),
            new_tab_extension: None,
            extension_search: BTreeMap::new(),
            search_before: None,
            private_extensions: BTreeSet::new(),
            disabled_extensions: BTreeSet::new(),
            auto_update: true,
            download_dir: String::new(),
            ask_where_to_save: false,
            never_sleep: BTreeSet::new(),
            compact: false,
            font_size: 16,
            min_font_size: 0,
            reader_text_size: 100,
            disabled_lists: BTreeSet::new(),
            custom_lists: Vec::new(),
            https_only: false,
            block_third_party_cookies: true,
            reject_cookies: true,
            spell_check: true,
            elsewhere: Elsewhere::Ask,
            // WebKitGTK 2.54 finds no way to the servers most calls go through (docs/CALLS.md). Our own WebKit does.
            calls: if cfg!(windows) { Calls::CallSites } else { Calls::Off },
            autoplay: Autoplay::BlockAudio,
            fingerprinting: Fingerprinting::Standard,
            permissions: BTreeMap::new(),
            never_save: BTreeSet::new(),
            offer_translation: true,
            translate_into: String::new(),
            always_translate: BTreeSet::new(),
            never_translate: BTreeSet::new(),
            welcomed: false,
            sync_email: String::new(),
            sync_device: String::new(),
            sync_session: String::new(),
            device_name: String::new(),
            summary_key_moments: false,
            sync_off: BTreeSet::new(),
            mouse_gestures: true,
            window_size: (1200, 800),
            maximized: false,
            send_crash_reports: false,
            asked_about_reports: false,
            pip_width: 400,
            pip_corner: 2,
            pip_auto: true,
        }
    }
}

/// A search address must be a web address with `%s` where the words go.
pub fn valid_search(address: &str) -> bool {
    let rest = address.strip_prefix("https://").or(address.strip_prefix("http://"));
    let host = rest.and_then(|r| r.split(['/', '?', '#']).next()).unwrap_or_default();
    address.contains("%s") && !host.is_empty() && !host.contains("%s") && !address.contains(char::is_whitespace)
}

impl Settings {
    /// Every search engine there is to choose from: the built-in ones and those of extensions.
    pub fn engines(&self) -> Vec<(String, String)> {
        let mut all: Vec<_> = SEARCH_ENGINES.iter().map(|e| (e.0.to_string(), e.1.to_string())).collect();
        for engine in self.extension_search.values() {
            if !all.iter().any(|known| known.1 == engine.1) {
                all.push(engine.clone());
            }
        }
        all
    }

    /// Whether tabs of this host stay loaded however long they are left alone.
    pub fn never_sleeps(&self, host: &str) -> bool {
        self.never_sleep.iter().any(|site| host == site || host.strip_suffix(site.as_str()).is_some_and(|h| h.ends_with('.')))
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let new = path.with_extension("new");
        std::fs::write(&new, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(new, path) // So a crash midway cannot lose the old settings.
    }

    /// The theme in use.
    pub fn theme(&self) -> Theme {
        self.themes.iter().find(|theme| theme.name == self.theme).cloned().or_else(|| theme::ready(&self.theme)).unwrap_or_default()
    }

    /// The stylesheet of all windows. `pictures` is the profile's folder for the themes' pictures.
    pub fn css(&self, dark: bool, pictures: &Path) -> String {
        let theme = self.theme();
        // A name, not a path: settings.json may have come from elsewhere.
        let file = Path::new(&theme.picture).file_name().map(|name| pictures.join(name)).filter(|file| file.is_file());
        let picture = file.and_then(|file| glib::filename_to_uri(file, None).ok());
        let own = if theme::check_css(&theme.css).is_ok() { theme.css.as_str() } else { "" };
        format!("{}{}{}{own}\n", theme.palette(dark, self.accent_hue), include_str!("style.css"), theme.shape(picture.as_deref()))
    }

    /// The colours alone, for what is styled apart from the windows: reader view.
    pub fn palette(&self, dark: bool) -> String {
        self.theme().palette(dark, self.accent_hue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_missing_fields_keep_the_rest() {
        let dir = crate::testing::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::write(&path, r#"{"homepage": "https://a.test/", "from_the_future": 1}"#).unwrap();
        let mut settings = Settings::load(&path);
        assert_eq!((settings.homepage.as_str(), settings.block_ads), ("https://a.test/", true));
        settings.keys.insert("new-tab".into(), vec!["<Ctrl>n".into()]);
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
    }

    #[test]
    fn a_theme_is_found_by_its_name() {
        let pictures = Path::new("/nowhere");
        let mut settings = Settings::default();
        assert!(settings.css(true, pictures).contains("--ink-0: oklch(0.07 0.010 22);"));
        settings.theme = "Nord".into();
        assert!(settings.css(true, pictures).contains("--ink-0: #2e3440;") && settings.css(false, pictures).contains("--ink-0: #eceff4;"));
        // The user's own comes before one that is named alike, and its rules after all others.
        settings.themes = vec![Theme { name: "Nord".into(), css: "tab { opacity: 0.5; }".into(), ..Theme::default() }];
        let css = settings.css(true, pictures);
        assert!(css.contains("--ink-0: oklch(0.07 0.010 22);") && css.trim_end().ends_with("tab { opacity: 0.5; }"));
        settings.themes[0].css = "tab { background: url('https://a.test/x.png'); }".into();
        assert!(!settings.css(true, pictures).contains("a.test"));
        settings.theme = "Gone".into();
        assert_eq!(settings.theme(), Theme::default());
    }

    #[test]
    fn search_addresses_and_sleep_exceptions() {
        assert!(SEARCH_ENGINES.iter().all(|(_, address)| valid_search(address)));
        for bad in ["", "example.com/?q=%s", "https://example.com/", "https://%s/", "ftp://a.test/%s", "https://a.test/?q=%s x"] {
            assert!(!valid_search(bad), "{bad}");
        }
        let settings = Settings { never_sleep: BTreeSet::from(["mail.test".to_string()]), ..Settings::default() };
        assert!(settings.never_sleeps("mail.test") && settings.never_sleeps("eu.mail.test"));
        assert!(!settings.never_sleeps("notmail.test") && !settings.never_sleeps("test") && !settings.never_sleeps(""));
    }
}
