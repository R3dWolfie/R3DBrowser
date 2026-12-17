//! Search engines that extensions bring along. One is only used if the user said so when adding
//! the extension, and goes away with it.
use super::package::Package;
use crate::settings::{SEARCH_ENGINES, Settings, valid_search};

/// The name and address of the search engine a package declares.
pub fn provider(p: &Package) -> Option<(String, String)> {
    let declared = &p.manifest["chrome_settings_overrides"]["search_provider"];
    let name = p.localized(declared["name"].as_str()?);
    let address = declared["search_url"].as_str()?;
    // Searches are sent as plain links, so one that has to be posted cannot work.
    if declared["search_url_post_params"].as_str().is_some_and(|s| !s.is_empty()) || address.contains("%s") {
        return None;
    }
    let address = address.replace("{searchTerms}", "%s").replace("{inputEncoding}", "UTF-8");
    let fits = address.starts_with("https://") && valid_search(&address) && !address.contains(['{', '}']);
    (fits && !name.trim().is_empty() && name.len() <= 100).then_some((name, address))
}

/// Adds an extension's search engine to the ones to choose from, and switches to it if asked to.
pub fn add(settings: &mut Settings, id: &str, engine: (String, String), switch: bool) {
    if switch && settings.search != engine.1 {
        settings.search_before = Some((id.into(), std::mem::replace(&mut settings.search, engine.1.clone())));
    }
    settings.extension_search.insert(id.into(), engine);
}

/// Takes an extension's search engine away. If it is in use, the one before it comes back.
pub fn remove(settings: &mut Settings, id: &str) {
    let Some((_, address)) = settings.extension_search.remove(id) else { return };
    let before = settings.search_before.take_if(|(owner, _)| owner == id).map(|(_, address)| address);
    if settings.search == address && !settings.engines().iter().any(|e| e.1 == address) {
        settings.search = before.unwrap_or_else(|| SEARCH_ENGINES[0].1.into());
    } else if let Some(before) = before.filter(|_| settings.search == address) {
        settings.search = before;
    } else if let Some((_, other)) = &mut settings.search_before
        && *other == address
    {
        *other = SEARCH_ENGINES[0].1.into();
    }
}

#[test]
fn an_extensions_search_engine_comes_and_goes() {
    let dir = tempfile::tempdir().unwrap();
    let read = |provider: serde_json::Value| {
        let manifest = serde_json::json!({"manifest_version": 3, "name": "S", "version": "1",
            "chrome_settings_overrides": {"search_provider": provider}});
        std::fs::write(dir.path().join("manifest.json"), manifest.to_string()).unwrap();
        super::search::provider(&Package::read(dir.path()).unwrap())
    };
    let engine = read(serde_json::json!({"name": "Find", "search_url": "https://find.test/?q={searchTerms}"})).unwrap();
    assert_eq!(engine, ("Find".into(), "https://find.test/?q=%s".into()));
    for bad in [
        serde_json::json!({"name": "Find", "search_url": "http://find.test/?q={searchTerms}"}),
        serde_json::json!({"name": "Find", "search_url": "https://find.test/"}),
        serde_json::json!({"name": "Find", "search_url": "https://find.test/?q={searchTerms}&x={other}"}),
        serde_json::json!({"name": "Find", "search_url": "https://{searchTerms}/"}),
        serde_json::json!({"name": "Find", "search_url": "https://find.test/?q={searchTerms}", "search_url_post_params": "a"}),
        serde_json::json!({}),
    ] {
        assert_eq!(read(bad.clone()), None, "{bad}");
    }

    let original = Settings::default();
    let mut settings = original.clone();
    add(&mut settings, "x", engine.clone(), false);
    assert_eq!(settings.search, original.search);
    assert!(settings.engines().contains(&engine));
    remove(&mut settings, "x");
    assert_eq!(settings, original);

    add(&mut settings, "x", engine.clone(), true);
    add(&mut settings, "x", engine.clone(), true); // An update does not forget what was there before.
    assert_eq!(settings.search, engine.1);
    remove(&mut settings, "x");
    assert_eq!(settings, original);

    // One of the built-in engines: it goes back too, though the engine itself stays.
    let kagi = SEARCH_ENGINES.iter().find(|e| e.0 == "Kagi").unwrap();
    add(&mut settings, "x", (kagi.0.into(), kagi.1.into()), true);
    assert_eq!(settings.engines().len(), SEARCH_ENGINES.len());
    remove(&mut settings, "x");
    assert_eq!(settings, original);

    // What the user chose afterwards stays.
    add(&mut settings, "x", engine, true);
    settings.search = SEARCH_ENGINES[4].1.into();
    remove(&mut settings, "x");
    assert_eq!(settings.search, SEARCH_ENGINES[4].1);
}
