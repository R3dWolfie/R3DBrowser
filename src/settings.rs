//! Everything the user can change, kept in settings.json, and the theme made from it.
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
    /// The one number the whole R3D palette is built from, as on the R3D website.
    pub accent_hue: u16,
    pub vertical_tabs: bool,
    /// Width of the tab sidebar, and whether it shows only icons.
    pub sidebar_width: i32,
    pub sidebar_collapsed: bool,
    /// Default page zoom; 1.0 is 100%.
    pub zoom: f64,
    pub block_ads: bool,
    /// Minutes until background tabs are unloaded; 0 keeps them loaded.
    pub sleep_minutes: u32,
    pub offer_passwords: bool,
    /// Shortcuts that differ from the defaults, by action name.
    pub keys: BTreeMap<String, Vec<String>>,
    pub disabled_extensions: BTreeSet<String>,
    pub auto_update: bool,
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
            accent_hue: ACCENTS[0].1,
            vertical_tabs: false,
            sidebar_width: 240,
            sidebar_collapsed: false,
            zoom: 1.0,
            block_ads: true,
            sleep_minutes: 1,
            offer_passwords: true,
            keys: BTreeMap::new(),
            disabled_extensions: BTreeSet::new(),
            auto_update: true,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let new = path.with_extension("new");
        std::fs::write(&new, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(new, path) // So a crash midway cannot lose the old settings.
    }

    /// The palette as CSS variables: R3D-Renderer-Website's dark inks, R3DPrints' light ones.
    pub fn css(&self, dark: bool) -> String {
        let hue = self.accent_hue;
        let colors: &[(&str, &str, &str)] = &[
            ("red-400", "0.66 0.185", "0.50 0.200"),
            ("red-500", "0.58 0.190", "0.52 0.205"),
            ("ink-0", "0.07 0.010", "0.98 0.005"),
            ("ink-50", "0.10 0.012", "0.96 0.006"),
            ("ink-100", "0.13 0.013", "0.93 0.007"),
            ("ink-200", "0.17 0.014", "0.88 0.008"),
            ("ink-300", "0.24 0.013", "0.82 0.010"),
            ("ink-500", "0.64 0.008", "0.48 0.010"),
            ("ink-800", "0.88 0.004", "0.20 0.010"),
        ];
        let vars: String = colors
            .iter()
            .map(|(name, d, l)| format!("--{name}: oklch({} {hue});\n", if dark { d } else { l }))
            .collect();
        format!(":root {{\n{vars}}}\n{}", include_str!("style.css"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_missing_fields_keep_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(Settings::load(&path), Settings::default());
        std::fs::write(&path, r#"{"homepage": "https://a.test/", "from_the_future": 1}"#).unwrap();
        let mut settings = Settings::load(&path);
        assert_eq!((settings.homepage.as_str(), settings.block_ads), ("https://a.test/", true));
        settings.keys.insert("new-tab".into(), vec!["<Ctrl>n".into()]);
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
    }
}
