//! Sites installed as apps: what an app is, and what a site's manifest says. What an app consists
//! of on the desktop differs: a launcher entry on Linux (src/apps.rs), a shortcut in the Start
//! menu on Windows (windows/src/apps.rs). No GTK here.
use serde_json::Value;
use sha2::Digest;
use std::path::PathBuf;
use url::Url;

/// Every app's id begins with this. An id names the launcher's entry, the icon, and the window to
/// the desktop, which is how a window finds its entry's icon and name in the taskbar.
pub const PREFIX: &str = "com.r3dwolfie.r3dbrowser.app.";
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
pub fn site(url: &str) -> Option<String> {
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

/// A name as a launcher can show it: one line, not too long. `None` if nothing is left.
pub fn tidy_name(name: &str) -> Option<String> {
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// What the page says about itself. An expression for a script world of our own; every address is
/// checked again.
pub const PAGE_INFO: &str = r#"(() => {
    const links = rel => [...document.querySelectorAll('link[rel][href]')]
        .filter(l => l.rel.toLowerCase().split(/\s+/).includes(rel) && /^https?:/.test(l.href))
        .map(l => [l.href, l.getAttribute('sizes') || '']);
    const name = document.querySelector('meta[name="application-name"]');
    return JSON.stringify({
        manifest: (links('manifest')[0] || [''])[0],
        touch: links('apple-touch-icon').concat(links('apple-touch-icon-precomposed')),
        icons: links('icon'),
        name: name ? name.content : '',
        title: document.title,
    });
})()"#;

// ---- An icon file for Windows ----

/// A picture of an icon: its side in pixels, and its pixels as blue, green, red and alpha, row
/// after row from the top, the colours not multiplied by the alpha.
pub struct Picture<'a> {
    pub side: u32,
    pub pixels: &'a [u8],
}

/// An `.ico` file with these pictures, and `png` as the one of 256 pixels. `None` if a picture
/// does not have the pixels its size says.
pub fn ico(png: &[u8], small: &[Picture]) -> Option<Vec<u8>> {
    let count = small.len() + 1;
    let mut file = vec![0, 0, 1, 0, count as u8, 0];
    let mut images: Vec<Vec<u8>> = vec![png.to_vec()];
    for picture in small {
        let side = picture.side as usize;
        if picture.side == 0 || picture.side >= 256 || picture.pixels.len() != side * side * 4 {
            return None;
        }
        // A bitmap without its file header: twice as high as it is, for the mask after the colours.
        let mut image = Vec::new();
        for (value, bytes) in [(40, 4), (picture.side, 4), (picture.side * 2, 4), (1, 2), (32, 2), (0, 4), (0, 4), (0, 4), (0, 4), (0, 4), (0, 4)] {
            image.extend_from_slice(&u32::to_le_bytes(value)[..bytes]);
        }
        // From the bottom row up.
        for row in picture.pixels.chunks(side * 4).rev() {
            image.extend_from_slice(row);
        }
        // The mask, which the alpha makes needless: all of it shown. Its rows are whole words.
        image.resize(image.len() + side * side.div_ceil(32) * 4, 0);
        images.push(image);
    }
    let mut at = 6 + 16 * count;
    for (i, image) in images.iter().enumerate() {
        let side = if i == 0 { 0 } else { small[i - 1].side as u8 }; // Zero stands for 256.
        file.extend_from_slice(&[side, side, 0, 0, 1, 0, 32, 0]);
        file.extend_from_slice(&(image.len() as u32).to_le_bytes());
        file.extend_from_slice(&(at as u32).to_le_bytes());
        at += image.len();
    }
    images.iter().for_each(|image| file.extend_from_slice(image));
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_file_lists_its_pictures() {
        let (png, small) = (b"\x89PNG and so on".to_vec(), vec![7u8; 48 * 48 * 4]);
        let mut tiny = vec![0u8; 2 * 2 * 4];
        tiny[..4].copy_from_slice(&[1, 2, 3, 4]); // The first pixel of the top row.
        let file = ico(&png, &[Picture { side: 48, pixels: &small }, Picture { side: 2, pixels: &tiny }]).unwrap();
        assert_eq!(&file[..6], [0, 0, 1, 0, 3, 0]);
        let entry = |n: usize| &file[6 + 16 * n..6 + 16 * (n + 1)];
        let number = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().unwrap()) as usize;
        assert_eq!((entry(0)[0], entry(1)[0], entry(2)[0]), (0, 48, 2));
        let (size, at) = (number(&entry(0)[8..12]), number(&entry(0)[12..16]));
        assert_eq!((at, &file[at..at + size]), (6 + 48, &png[..]));
        let (size, at) = (number(&entry(1)[8..12]), number(&entry(1)[12..16]));
        assert_eq!(size, 40 + 48 * 48 * 4 + 48 * 8, "header, colours, and a mask of two words a row");
        assert_eq!((number(&file[at..at + 4]), number(&file[at + 4..at + 8]), number(&file[at + 8..at + 12])), (40, 48, 96));
        let (size, at) = (number(&entry(2)[8..12]), number(&entry(2)[12..16]));
        assert_eq!(at + size, file.len());
        assert_eq!(&file[at + 40 + 8..at + 40 + 12], [1, 2, 3, 4], "the top row is the last");
        assert!(ico(&png, &[Picture { side: 48, pixels: &tiny }]).is_none() && ico(&png, &[Picture { side: 256, pixels: &small }]).is_none());
    }
}
