//! Sites installed as apps: what a site's manifest says, and the launcher entry and icon an app
//! consists of. The entry is all there is: an app whose entry is gone is not installed. No GTK
//! widgets here; `browser/webapp.rs` has the window, `apps_page.rs` the list in the settings.
use serde_json::Value;
use sha2::Digest;
use std::path::{Path, PathBuf};
use url::Url;

/// Every app's id begins with this. An id names the desktop entry, the icon, and the window to
/// the desktop, which is how a window finds its entry's icon and name in the taskbar.
pub const PREFIX: &str = "com.r3dwolfie.r3dbrowser.app.";
/// The key of a desktop entry that holds the page an app opens with.
const URL_KEY: &str = "X-R3DBrowser-URL";
/// Icon sizes that the icon theme every desktop falls back to has a folder for.
pub const ICON_SIZES: &[u32] = &[512, 256, 192, 128, 96, 64, 48];
/// A site's own icon of at least this size is good enough for a launcher.
const LARGE_ICON: u32 = 192;
const LONGEST_NAME: usize = 80;

#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    /// The page the app opens with.
    pub url: String,
    /// The PNG its launcher shows, if it has one.
    pub icon: Option<PathBuf>,
}

/// The id of the app that opens with this page: the same page is the same app.
pub fn id_of(url: &str) -> String {
    let hash = sha2::Sha256::digest(url.as_bytes());
    let hex: String = hash.iter().take(6).map(|byte| format!("{byte:02x}")).collect();
    // A letter first: some desktops read an id as a D-Bus name, where no part may begin with a digit.
    format!("{PREFIX}w{hex}")
}

/// Whether this is the id of an app, and safe to make a file name of.
pub fn valid_id(id: &str) -> bool {
    id.strip_prefix(PREFIX).is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

/// The part of a host that one owner registered: `example.co.uk` of `mail.example.co.uk`. A
/// host that is no public name, such as `localhost` or an address in numbers, is its own site.
fn site(url: &str) -> Option<String> {
    let url = Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    match url.host()? {
        url::Host::Domain(host) => Some(psl::domain_str(host).unwrap_or(host).to_lowercase()),
        address => Some(address.to_string()),
    }
}

/// Whether a page belongs to the site of an app, so that it opens in the app's window.
pub fn same_site(app_url: &str, page: &str) -> bool {
    site(app_url).is_some_and(|ours| site(page).is_some_and(|theirs| ours == theirs))
}

// ---- The manifest ----

/// What a site says about itself as an app.
#[derive(Debug, Default, PartialEq)]
pub struct Manifest {
    pub name: Option<String>,
    /// The page to open with, if the manifest names one on the site it came from.
    pub start_url: Option<String>,
    /// Addresses of icons with their sizes in pixels, the best one first. Zero for an icon that
    /// has no size, such as a drawing.
    pub icons: Vec<(String, u32)>,
    pub categories: Vec<String>,
}

/// The side of the largest square a `sizes` value names: 512 for "192x192 512x512".
pub fn icon_size(sizes: &str) -> u32 {
    let side = |size: &str| {
        let (width, height) = size.split_once(['x', 'X'])?;
        Some(width.parse::<u32>().ok()?.min(height.parse().ok()?))
    };
    sizes.split_whitespace().filter_map(side).max().unwrap_or(0)
}

/// Reads a web app manifest fetched from `manifest_url` for the page at `page`. Nothing in it
/// is trusted further than a name, a page of the same site and addresses of pictures.
pub fn parse_manifest(text: &str, manifest_url: &str, page: &str) -> Manifest {
    let Ok(json) = serde_json::from_str::<Value>(text) else { return Manifest::default() };
    let Ok(base) = Url::parse(manifest_url) else { return Manifest::default() };
    let text_of = |key: &str| json[key].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    let web = |url: Url| matches!(url.scheme(), "http" | "https").then(|| url.to_string());
    let start_url = json["start_url"].as_str().and_then(|start| base.join(start).ok()).and_then(web);
    let mut icons: Vec<(String, u32, bool)> = Vec::new();
    for icon in json["icons"].as_array().into_iter().flatten() {
        let Some(url) = icon["src"].as_str().and_then(|src| base.join(src).ok()).and_then(web) else { continue };
        // A maskable icon fills its square to the edge, for a launcher that cuts it to shape.
        // Linux launchers show icons whole, so such an icon is the second choice.
        let purpose = icon["purpose"].as_str().unwrap_or("any");
        if purpose.split_whitespace().all(|p| p == "monochrome") {
            continue;
        }
        let whole = purpose.split_whitespace().any(|p| p == "any");
        icons.push((url, icon_size(icon["sizes"].as_str().unwrap_or_default()), whole));
    }
    icons.sort_by_key(|(_, size, whole)| (std::cmp::Reverse(*whole), std::cmp::Reverse(*size)));
    Manifest {
        name: text_of("name").or_else(|| text_of("short_name")),
        start_url: start_url.filter(|start| same_site(page, start)),
        icons: icons.into_iter().map(|(url, size, _)| (url, size)).collect(),
        categories: json["categories"].as_array().into_iter().flatten().filter_map(|c| c.as_str()).map(str::to_lowercase).collect(),
    }
}

/// The addresses to try for an app's icon, best first: the manifest's largest of at least 192
/// pixels, then the page's touch icons, then whatever else either has. `touch` and `plain` are
/// the page's `apple-touch-icon` and `icon` links, as address and `sizes`.
pub fn icon_candidates(manifest: &Manifest, touch: &[(String, String)], plain: &[(String, String)]) -> Vec<String> {
    let by_size = |links: &[(String, String)]| {
        let mut links: Vec<_> = links.iter().map(|(url, sizes)| (url.clone(), icon_size(sizes))).collect();
        links.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        links.into_iter().map(|(url, _)| url).collect::<Vec<_>>()
    };
    let (large, small): (Vec<_>, Vec<_>) = manifest.icons.iter().cloned().partition(|(_, size)| *size >= LARGE_ICON);
    let mut all: Vec<String> = large.into_iter().map(|(url, _)| url).collect();
    all.extend(by_size(touch));
    all.extend(small.into_iter().map(|(url, _)| url));
    all.extend(by_size(plain));
    let mut seen = std::collections::HashSet::new();
    all.retain(|url| seen.insert(url.clone()));
    all
}

/// Where an app goes in a launcher's menu, from the categories its manifest names.
pub fn categories(manifest: &[String]) -> String {
    const KNOWN: &[(&str, &str)] = &[
        ("games", "Game;"),
        ("music", "AudioVideo;Audio;Music;"),
        ("entertainment", "AudioVideo;"),
        ("education", "Education;"),
        ("productivity", "Office;"),
        ("business", "Office;"),
        ("finance", "Office;Finance;"),
        ("news", "Network;News;"),
        ("social", "Network;InstantMessaging;"),
        ("photo", "Graphics;Photography;"),
        ("utilities", "Utility;"),
        ("navigation", "Utility;Maps;"),
        ("weather", "Utility;"),
    ];
    let known = manifest.iter().find_map(|category| KNOWN.iter().find(|(name, _)| name == category));
    known.map_or("Network;WebBrowser;", |(_, menu)| menu).to_string()
}

/// A name as a launcher can show it: one line, not too long. `None` if nothing is left.
pub fn tidy_name(name: &str) -> Option<String> {
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

// ---- The launcher entry ----

/// The program a launcher entry starts, for the copy that runs from `exe`. One in `~/.local` or
/// under `/usr` stays where it is when it is updated. One in a Nix or Guix store moves with
/// every version, so there the entry names the program and leaves the place to `PATH`.
pub fn launcher(exe: &Path) -> PathBuf {
    if exe.starts_with("/nix/store") || exe.starts_with("/gnu/store") {
        return "R3DBrowser".into();
    }
    exe.into()
}

/// A value as a desktop entry holds it.
fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "")
}

fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (c, if c == '\\' { chars.next() } else { None }) {
            (_, Some('n')) => out.push('\n'),
            (_, Some(escaped)) => out.push(escaped),
            ('\\', None) => {}
            (plain, None) => out.push(plain),
        }
    }
    out
}

/// `None` if the program's path cannot be written into a desktop entry at all.
pub fn desktop_entry(exec: &Path, app: &Installed, categories: &str) -> Option<String> {
    let exec = exec.to_str().filter(|p| !p.contains(['\n', '\r']))?;
    let icon = app.icon.as_ref().and_then(|icon| icon.to_str()).map(|icon| format!("Icon={}\n", escape(icon))).unwrap_or_default();
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={}\n\
         Exec={} --app {}\n\
         {icon}\
         Terminal=false\n\
         Categories={categories}\n\
         StartupNotify=true\n\
         StartupWMClass={}\n\
         {URL_KEY}={}\n",
        escape(&app.name),
        crate::default_browser::quote_exec(exec),
        app.id,
        app.id,
        escape(&app.url),
    ))
}

fn entry_path(data_home: &Path, id: &str) -> PathBuf {
    data_home.join("applications").join(format!("{id}.desktop"))
}

fn icon_path(data_home: &Path, id: &str, size: u32) -> PathBuf {
    data_home.join(format!("icons/hicolor/{size}x{size}/apps/{id}.png"))
}

/// Writes an app's icon and launcher entry into the user's data folder. `icon` is a square PNG
/// and its side, which must be one of `ICON_SIZES`. Installing the same page again replaces it.
pub fn install(data_home: &Path, exec: &Path, name: &str, url: &str, icon: Option<(&[u8], u32)>, categories: &str) -> Result<Installed, String> {
    let name = tidy_name(name).ok_or("the app needs a name")?;
    let url = Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https")).ok_or("only web pages can be installed")?.to_string();
    let id = id_of(&url);
    remove_icons(data_home, &id);
    let write = |path: &Path, content: &[u8]| {
        let folder = path.parent().ok_or_else(|| std::io::Error::other("no folder"))?;
        std::fs::create_dir_all(folder).and_then(|()| std::fs::write(path, content))
    };
    let mut app = Installed { id, name, url, icon: None };
    if let Some((png, size)) = icon.filter(|(_, size)| ICON_SIZES.contains(size)) {
        let path = icon_path(data_home, &app.id, size);
        write(&path, png).map_err(|e| format!("could not write the icon: {e}"))?;
        app.icon = Some(path);
    }
    let entry = desktop_entry(exec, &app, categories).ok_or("the path of the program has characters a desktop entry cannot hold")?;
    write(&entry_path(data_home, &app.id), entry.as_bytes()).map_err(|e| format!("could not write the launcher entry: {e}"))?;
    menu_changed(data_home);
    Ok(app)
}

fn remove_icons(data_home: &Path, id: &str) {
    for size in ICON_SIZES {
        let _ = std::fs::remove_file(icon_path(data_home, id, *size));
    }
}

/// Takes an app's launcher entry and icon away again.
pub fn uninstall(data_home: &Path, id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("that is not an app".into());
    }
    remove_icons(data_home, id);
    match std::fs::remove_file(entry_path(data_home, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("could not remove the launcher entry: {e}")),
        _ => {}
    }
    menu_changed(data_home);
    Ok(())
}

/// Desktops watch the folder and notice by themselves; where this tool exists, launchers that
/// read its list notice sooner. Short, and only when an app comes or goes.
fn menu_changed(data_home: &Path) {
    let _ = std::process::Command::new("update-desktop-database").arg(data_home.join("applications")).output();
}

fn read(path: &Path) -> Option<Installed> {
    let id = path.file_name()?.to_str()?.strip_suffix(".desktop").filter(|id| valid_id(id))?.to_string();
    let text = std::fs::read_to_string(path).ok()?;
    let value = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).map(unescape);
    let url = value(URL_KEY).filter(|url| site(url).is_some())?;
    let icon = value("Icon").map(PathBuf::from).filter(|icon| icon.is_absolute());
    Some(Installed { id, name: value("Name").filter(|name| !name.is_empty())?, url, icon })
}

/// The app with this id, if its launcher entry is still there.
pub fn find(data_home: &Path, id: &str) -> Option<Installed> {
    read(&entry_path(data_home, id)).filter(|_| valid_id(id))
}

/// Every installed app, by name. An entry deleted by hand is an app uninstalled.
pub fn list(data_home: &Path) -> Vec<Installed> {
    let entries = std::fs::read_dir(data_home.join("applications")).into_iter().flatten().flatten();
    let mut apps: Vec<Installed> = entries.filter_map(|entry| read(&entry.path())).collect();
    apps.sort_by_key(|app| (app.name.to_lowercase(), app.id.clone()));
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
        "name": " Mail  Box ", "short_name": "Mail", "start_url": "/inbox?source=pwa", "categories": ["Productivity", "social"],
        "icons": [
            {"src": "icons/48.png", "sizes": "48x48"},
            {"src": "/icons/mask.png", "sizes": "1024x1024", "purpose": "maskable"},
            {"src": "icons/192.png", "sizes": "192x192", "type": "image/png"},
            {"src": "https://cdn.example.net/512.png", "sizes": "192x192 512x512", "purpose": "any maskable"},
            {"src": "mono.png", "sizes": "512x512", "purpose": "monochrome"},
            {"src": "javascript:alert(1)", "sizes": "999x999"},
            {"src": "drawing.svg", "sizes": "any"}
        ]}"#;

    #[test]
    fn an_app_is_named_after_its_first_page() {
        let id = id_of("https://mail.example.com/inbox");
        assert_eq!(id, id_of("https://mail.example.com/inbox"));
        assert_ne!(id, id_of("https://mail.example.com/"));
        assert!(valid_id(&id) && id.starts_with("com.r3dwolfie.r3dbrowser.app.w") && id.len() == PREFIX.len() + 13, "{id}");
        for bad in ["", PREFIX, "com.r3dwolfie.r3dbrowser", "com.r3dwolfie.r3dbrowser.app.../../x", "com.r3dwolfie.r3dbrowser.app.A", "x.app.w12"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn pages_of_the_same_site_stay_in_the_app() {
        let app = "https://mail.example.co.uk/inbox";
        assert!(same_site(app, "https://mail.example.co.uk/settings"));
        assert!(same_site(app, "https://accounts.example.co.uk/login"));
        assert!(same_site(app, "http://EXAMPLE.co.uk/"));
        assert!(!same_site(app, "https://example.com/"));
        assert!(!same_site(app, "https://other.co.uk/"), "a public suffix is nobody's site");
        assert!(!same_site(app, "https://example.co.uk.evil.test/"));
        assert!(!same_site(app, "about:blank") && !same_site(app, "file:///etc/passwd") && !same_site(app, ""));
        // Names that are not public: each host is its own site.
        assert!(same_site("http://127.0.0.1:8000/", "http://127.0.0.1:9000/x"));
        assert!(!same_site("http://127.0.0.1:8000/", "http://127.0.0.2:8000/"));
        assert!(same_site("http://localhost/", "http://localhost:3000/"));
        assert!(!same_site("http://localhost/", "http://127.0.0.1/"));
    }

    #[test]
    fn a_manifest_gives_name_start_page_icons_and_categories() {
        let page = "https://mail.example.com/inbox/42";
        let manifest = parse_manifest(MANIFEST, "https://mail.example.com/app/manifest.json", page);
        assert_eq!(manifest.name.as_deref(), Some("Mail  Box"));
        assert_eq!(manifest.start_url.as_deref(), Some("https://mail.example.com/inbox?source=pwa"));
        assert_eq!(manifest.categories, ["productivity", "social"]);
        // Whole icons before maskable ones, larger before smaller, and nothing that is no web address.
        assert_eq!(
            manifest.icons,
            [
                ("https://cdn.example.net/512.png".to_string(), 512),
                ("https://mail.example.com/app/icons/192.png".to_string(), 192),
                ("https://mail.example.com/app/icons/48.png".to_string(), 48),
                ("https://mail.example.com/app/drawing.svg".to_string(), 0),
                ("https://mail.example.com/icons/mask.png".to_string(), 1024),
            ]
        );
        let touch = [("https://mail.example.com/touch-120.png".to_string(), "120x120".to_string()), ("https://mail.example.com/touch-180.png".to_string(), "180x180".to_string())];
        let plain = [("https://mail.example.com/favicon.ico".to_string(), String::new())];
        let candidates = icon_candidates(&manifest, &touch, &plain);
        assert_eq!(candidates[0], "https://cdn.example.net/512.png");
        assert_eq!(candidates[2], "https://mail.example.com/icons/mask.png", "a large maskable icon beats a small whole one");
        assert_eq!(candidates[3], "https://mail.example.com/touch-180.png");
        assert_eq!(candidates.last().unwrap(), "https://mail.example.com/favicon.ico");
        assert_eq!(candidates.len(), 8);

        // Only a short name; a start page on another site is not taken.
        let other = parse_manifest(r#"{"short_name": "Shop", "start_url": "https://evil.test/"}"#, "https://shop.example/m.json", "https://shop.example/");
        assert_eq!((other.name.as_deref(), other.start_url), (Some("Shop"), None));
        // Without a manifest worth the name there is nothing, and the page's own title and icons serve.
        assert_eq!(parse_manifest("<html>", "https://a.test/m", "https://a.test/"), Manifest::default());
        assert_eq!(parse_manifest(r#"{"name": 5, "icons": "x", "start_url": []}"#, "https://a.test/m", "https://a.test/"), Manifest::default());
        assert_eq!(icon_candidates(&Manifest::default(), &touch, &plain)[0], "https://mail.example.com/touch-180.png");
    }

    #[test]
    fn sizes_names_and_categories_are_read_carefully() {
        assert_eq!(icon_size("192x192 512x512"), 512);
        assert_eq!(icon_size("64X48"), 48);
        assert_eq!(icon_size("any"), 0);
        assert_eq!(icon_size(""), 0);
        assert_eq!(tidy_name("  My\n App\t "), Some("My App".into()));
        assert_eq!(tidy_name(" \n "), None);
        assert_eq!(tidy_name(&"x".repeat(500)).unwrap().len(), LONGEST_NAME);
        assert_eq!(categories(&["games".into()]), "Game;");
        assert_eq!(categories(&["lifestyle".into(), "finance".into()]), "Office;Finance;");
        assert_eq!(categories(&[]), "Network;WebBrowser;");
    }

    #[test]
    fn the_launcher_path_outlives_updates() {
        // A copy in ~/.local replaces itself in place; a package under /usr is replaced in place.
        assert_eq!(launcher(Path::new("/home/me/.local/bin/R3DBrowser")), Path::new("/home/me/.local/bin/R3DBrowser"));
        assert_eq!(launcher(Path::new("/usr/bin/R3DBrowser")), Path::new("/usr/bin/R3DBrowser"));
        // A store path is one version's.
        assert_eq!(launcher(Path::new("/nix/store/abc-r3dbrowser-0.2.0/bin/R3DBrowser")), Path::new("R3DBrowser"));
        assert_eq!(launcher(Path::new("/gnu/store/abc-r3dbrowser-0.2.0/bin/R3DBrowser")), Path::new("R3DBrowser"));
    }

    #[test]
    fn installing_writes_an_entry_and_an_icon_and_uninstalling_removes_both() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert!(list(home).is_empty());
        let exec = Path::new("/home/a b/.local/bin/R3DBrowser");
        let app = install(home, exec, " Mail\nBox ", "https://mail.example.com/inbox", Some((b"png", 256)), "Office;").unwrap();
        assert_eq!(app.id, id_of("https://mail.example.com/inbox"));
        assert_eq!(app.name, "Mail Box");
        let entry = std::fs::read_to_string(home.join(format!("applications/{}.desktop", app.id))).unwrap();
        let line = |key: &str| entry.lines().find_map(|l| l.strip_prefix(key)).unwrap_or_else(|| panic!("no {key} in\n{entry}")).to_string();
        assert_eq!(entry.lines().next(), Some("[Desktop Entry]"));
        assert_eq!(line("Name="), "Mail Box");
        assert_eq!(line("Exec="), format!(r#""/home/a b/.local/bin/R3DBrowser" --app {}"#, app.id));
        assert_eq!(line("StartupWMClass="), app.id);
        assert_eq!(line("Categories="), "Office;");
        let icon = home.join(format!("icons/hicolor/256x256/apps/{}.png", app.id));
        assert_eq!(line("Icon="), icon.to_str().unwrap());
        assert_eq!(std::fs::read(&icon).unwrap(), b"png");
        assert!(entry.lines().all(|l| !l.starts_with(' ')), "no line may be indented:\n{entry}");

        assert_eq!(find(home, &app.id), Some(app.clone()));
        assert_eq!(list(home).as_slice(), std::slice::from_ref(&app));
        // The same page again is the same app, renamed, with its old icon gone.
        let again = install(home, exec, "Post", "https://mail.example.com/inbox", Some((b"new", 512)), "Office;").unwrap();
        assert_eq!((again.id.as_str(), again.name.as_str()), (app.id.as_str(), "Post"));
        assert!(!icon.exists());
        // Another app without an icon, and names that try to add lines to the entry.
        let plain = install(home, Path::new("/usr/bin/R3DBrowser"), "A\\n\nExec=evil", "http://localhost:3000/", None, "Network;WebBrowser;").unwrap();
        let entry = std::fs::read_to_string(home.join(format!("applications/{}.desktop", plain.id))).unwrap();
        assert_eq!(entry.lines().filter(|l| l.starts_with("Exec=")).count(), 1);
        assert!(!entry.contains("Icon="));
        assert_eq!(find(home, &plain.id).unwrap().name, "A\\n Exec=evil");
        assert_eq!(list(home).iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["A\\n Exec=evil", "Post"]);

        // Other programs' entries are not apps, whatever they claim.
        std::fs::write(home.join("applications/org.other.desktop"), format!("[Desktop Entry]\nName=Other\n{URL_KEY}=https://a.test/\n")).unwrap();
        std::fs::write(home.join(format!("applications/{PREFIX}wbad.desktop")), "[Desktop Entry]\nName=No address\n").unwrap();
        assert_eq!(list(home).len(), 2);
        assert_eq!(find(home, "org.other"), None);

        // An entry deleted by hand is an app uninstalled.
        std::fs::remove_file(home.join(format!("applications/{}.desktop", plain.id))).unwrap();
        assert_eq!(list(home).as_slice(), std::slice::from_ref(&again));
        uninstall(home, &again.id).unwrap();
        assert!(list(home).is_empty());
        assert!(!home.join(format!("icons/hicolor/512x512/apps/{}.png", again.id)).exists());
        assert!(uninstall(home, "../../etc/passwd").is_err());
        uninstall(home, &again.id).unwrap();

        assert!(install(home, exec, "", "https://a.test/", None, "").is_err());
        assert!(install(home, exec, "Files", "file:///etc/passwd", None, "").is_err());
        assert!(install(home, Path::new("/two\nlines"), "X", "https://a.test/", None, "").is_err());
    }
}
