//! Everything up to activation runs on a worker. Only regular files ever enter the staging directory.
use anyhow::{Context, Result, bail, ensure};
use gio::glib;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use url::Url;

const MB: u64 = 1024 * 1024;
pub const ARCHIVE: u64 = 64 * MB;
const TOTAL: u64 = 128 * MB;
const FILE: u64 = 32 * MB;
const COUNT: usize = 10_000;

/// An extension to test with.
#[cfg(test)]
pub const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/extensions/probe");

pub struct Package {
    pub id: String,
    pub name: String,
    pub manifest: Value,
    pub messages: Value,
    pub hosts: Vec<String>,
    pub scripts: Vec<Scripts>,
    pub dir: PathBuf,
    pub rules: Option<Vec<u8>>,
    pub headers: Vec<super::rules::Header>,
    pub warnings: Vec<String>,
}

pub struct Scripts {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub main: bool,
    pub frames: bool,
    pub at: String,
    pub js: Vec<String>,
    pub css: Vec<String>,
    pub globs: Option<(Value, Value)>,
}

pub fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str)
}

pub fn safe(path: &str) -> bool {
    path.len() <= 1024
        && !path.contains(['\\', ':', '\0'])
        && path.split('/').count() <= 64
        && path.split('/').all(|part| !matches!(part, "" | "." | "..") && (!cfg!(windows) || plain_on_windows(part)))
}

/// Whether a file of this name is the one it says on Windows: a dot or space at the end is dropped
/// there, and some names are those of devices, whatever comes after a dot.
fn plain_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|port| stem.strip_prefix(port).is_some_and(|number| matches!(number, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")));
    !name.ends_with(['.', ' ']) && !device
}

fn regular(path: &Path) -> Result<File> {
    ensure!(path.symlink_metadata()?.is_file(), "Expected a regular file");
    Ok(File::open(path)?)
}

pub fn bytes(dir: &Path, path: &str) -> Result<Vec<u8>> {
    ensure!(safe(path), "Invalid extension path");
    let file = dir.join(path);
    let (found, root) = (file.canonicalize()?, dir.canonicalize()?);
    ensure!(found.starts_with(&root), "Path outside extension");
    // Windows finds a file by other names too: in capitals, or shortened. What is public is
    // decided by name, so there is only the one.
    #[cfg(windows)]
    ensure!(found.strip_prefix(&root)?.to_str().is_some_and(|name| name.replace('\\', "/") == path), "No such file in the extension");
    let mut bytes = vec![];
    regular(&file)?.take(FILE + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= FILE, "Extension file too large");
    Ok(bytes)
}

// Manifest references are URL paths. Archive entries still have to pass safe() verbatim.
pub fn relative(path: &str) -> &str {
    path.trim_start_matches('/').trim_start_matches("./")
}

pub fn text(dir: &Path, path: &str) -> Result<String> {
    let source = String::from_utf8(bytes(dir, relative(path))?)?;
    ensure!(!source.contains('\0'), "Invalid text in {path}");
    Ok(source)
}

/// Text of the manifest in the user's language, where it stands for a translated message.
fn localized(messages: &Value, text: &str) -> String {
    let key = text.strip_prefix("__MSG_").and_then(|s| s.strip_suffix("__"));
    key.and_then(|key| messages[key.to_lowercase()]["message"].as_str()).unwrap_or(text).to_owned()
}

fn json(dir: &Path, path: &str) -> Result<Value> {
    let data = text(dir, path)?;
    ensure!(data.len() <= 2_000_000, "Manifest or locale too large");
    let value: Value = serde_json::from_str(data.trim_start_matches('\u{feff}'))?;
    ensure!(!value.to_string().contains("\\u0000"), "Invalid manifest or locale");
    Ok(value)
}

struct CopyLimit {
    remaining: u64,
    count: usize,
}

impl CopyLimit {
    fn entry(&mut self, root: &Path, name: &str) -> Result<PathBuf> {
        self.count += 1;
        ensure!(self.count <= COUNT && safe(name), "Too many files or invalid archive path");
        Ok(root.join(name))
    }

    fn copy(&mut self, from: impl Read, to: &Path) -> Result<()> {
        let limit = FILE.min(self.remaining);
        fs::create_dir_all(to.parent().unwrap())?;
        let n = std::io::copy(&mut from.take(limit + 1), &mut File::create_new(to)?)?;
        ensure!(n <= limit, "Extension too large");
        self.remaining -= n;
        Ok(())
    }

    fn folder(&mut self, source: &Path, dest: &Path, dir: &Path) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            // As an archive names it, on Windows too.
            let name = path.strip_prefix(source)?.to_str().context("Invalid file name")?.replace(std::path::MAIN_SEPARATOR, "/");
            let to = self.entry(dest, &name)?;
            if path.symlink_metadata()?.is_dir() {
                self.folder(source, dest, &path)?;
            } else {
                self.copy(regular(&path)?, &to)?;
            }
        }
        Ok(())
    }

    fn archive(&mut self, data: &[u8], dest: &Path) -> Result<()> {
        ensure!(data.len() as u64 <= ARCHIVE, "Archive too large");
        let payload = if data.starts_with(b"Cr24") {
            let word = |i| -> Result<usize> {
                Ok(u32::from_le_bytes(data.get(i..i + 4).context("Short CRX header")?.try_into()?) as usize)
            };
            let offset = match word(4)? {
                2 => 16usize.checked_add(word(8)?).and_then(|n| n.checked_add(word(12).ok()?)),
                3 => 12usize.checked_add(word(8)?),
                _ => bail!("Unsupported CRX version"),
            };
            data.get(offset.context("Invalid CRX")?..).context("Invalid CRX header")?
        } else {
            data
        };
        // Reject oversized central directories before the ZIP reader allocates its file table.
        // ZIP64 is unnecessary at these limits.
        let tail = &payload[payload.len().saturating_sub(65557)..];
        let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06").context("Missing ZIP directory")?;
        let record = tail.get(end..end + 22).context("Short ZIP directory")?;
        ensure!(
            u16::from_le_bytes([record[10], record[11]]) as usize <= COUNT
                && !(end >= 20 && &tail[end - 20..end - 16] == b"PK\x06\x07"),
            "Too many files or ZIP64 archive"
        );
        let mut zip = zip::ZipArchive::new(Cursor::new(payload))?;
        ensure!(zip.len() <= COUNT && !zip.has_overlapping_entries()?, "Invalid or oversized archive");
        for i in 0..zip.len() {
            let file = zip.by_index(i)?;
            let name = file.name()?;
            let to = self.entry(dest, name.strip_suffix('/').unwrap_or(&name))?;
            ensure!(!file.is_symlink(), "Links are not allowed");
            if !file.is_dir() {
                ensure!(file.size() <= FILE.min(self.remaining), "Extension too large");
                self.copy(file, &to)?;
            }
        }
        Ok(())
    }
}

pub enum Source {
    Path(PathBuf),
    Download(Vec<u8>),
}

pub struct Staged {
    pub package: Package,
    temp: TempDir,
}

impl Staged {
    pub fn prepare(data: &Path, source: Source) -> Result<Self> {
        let root = data.join("extensions");
        fs::create_dir_all(&root)?;
        let temp = tempfile::tempdir_in(&root)?;
        let mut limits = CopyLimit { remaining: TOTAL, count: 0 };
        match source {
            Source::Path(path) if path.symlink_metadata()?.is_dir() => {
                ensure!(!temp.path().canonicalize()?.starts_with(path.canonicalize()?), "Choose an extension folder");
                limits.folder(&path, temp.path(), &path)?;
            }
            Source::Path(path) => {
                let mut data = Vec::new();
                regular(&path)?.take(ARCHIVE + 1).read_to_end(&mut data)?;
                limits.archive(&data, temp.path())?;
            }
            Source::Download(data) => limits.archive(&data, temp.path())?,
        }
        let mut package = Package::read(temp.path())?;
        package.dir = root.join(&package.id);
        Ok(Self { package, temp })
    }

    pub fn install(self) -> Result<Package> {
        let dest = &self.package.dir;
        let backup = tempfile::tempdir_in(dest.parent().unwrap())?;
        let old = backup.path().join("old");
        if dest.exists() {
            fs::rename(dest, &old)?;
        }
        if let Err(error) = fs::rename(self.temp.path(), dest) {
            if old.exists() && fs::rename(&old, dest).is_err() {
                let _ = backup.keep();
            }
            return Err(error.into());
        }
        Ok(self.package)
    }
}

// WebKit interprets an empty allow list as unrestricted. Reject unsupported schemes here
// and skip the entire declaration if no valid patterns remain.
pub fn patterns(pattern: &str) -> Vec<String> {
    let pattern = if pattern == "<all_urls>" { "*://*/*" } else { pattern };
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return vec![];
    };
    let Some((host, _)) = rest.split_once('/') else {
        return vec![];
    };
    let domain = host.strip_prefix("*.").unwrap_or(host);
    if pattern.contains(['\0', '\\'])
        || pattern.chars().any(char::is_whitespace)
        || (host != "*"
            && !domain
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')))
    {
        return vec![];
    }
    match scheme {
        "*" => vec![format!("http://{rest}"), format!("https://{rest}")],
        "http" | "https" => vec![pattern.to_string()],
        _ => vec![],
    }
}

fn glob(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return text == pattern;
    };
    let Some(mut text) = text.strip_prefix(start) else {
        return false;
    };
    let mut parts = rest.split('*');
    let end = parts.next_back().unwrap();
    for part in parts {
        let Some((_, tail)) = text.split_once(part) else {
            return false;
        };
        text = tail;
    }
    text.ends_with(end)
}

pub fn matches(pattern: &str, uri: &str, path: bool) -> bool {
    let Ok(url) = Url::parse(uri) else { return false };
    let Some(host) = url.host_str() else { return false };
    patterns(pattern).iter().any(|pattern| {
        let (scheme, rest) = pattern.split_once("://").unwrap();
        let (domain, tail) = rest.split_once('/').unwrap();
        let domain = domain.to_lowercase();
        scheme == url.scheme()
            && (domain == "*"
                || domain == host
                || domain.strip_prefix("*.").is_some_and(|d| host == d || host.ends_with(&format!(".{d}"))))
            && (!path || glob(&format!("/{tail}"), &url[url::Position::BeforePath..url::Position::AfterQuery]))
    })
}

impl Package {
    pub fn read(dir: &Path) -> Result<Self> {
        let m = json(dir, "manifest.json").context("Cannot read manifest.json")?;
        ensure!(matches!(m["manifest_version"].as_u64(), Some(2 | 3)), "Expected manifest version 2 or 3");
        let raw = m["name"].as_str().context("Missing extension name")?;
        ensure!(
            !raw.trim().is_empty() && m["version"].as_str().is_some_and(|s| !s.is_empty()),
            "Missing name or version"
        );
        let key = [&m["browser_specific_settings"]["gecko"]["id"], &m["applications"]["gecko"]["id"], &m["key"]]
            .into_iter()
            .find_map(|v| v.as_str().filter(|s| !s.is_empty()));
        // Many unrelated packages use the literal __MSG_name__. Resolve it using the
        // default locale for identity, independent of the current desktop language.
        let default = m["default_locale"].as_str().unwrap_or("en");
        let default_name = raw.strip_prefix("__MSG_").and_then(|s| s.strip_suffix("__")).and_then(|tag| {
            json(dir, &format!("_locales/{default}/messages.json"))
                .ok()?
                .as_object()?
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(tag))?
                .1["message"]
                .as_str()
                .map(str::to_owned)
        });
        let identity = key.map(|k| format!("key:{k}")).unwrap_or_else(|| {
            format!("name:{}:{}:{}", default_name.as_deref().unwrap_or(raw), m["author"], m["homepage_url"])
        });
        let id = Sha256::digest(identity)[..16].iter().map(|b| format!("{b:02x}")).collect::<String>();
        let mut messages = serde_json::Map::new();
        let mut languages = vec![m["default_locale"].as_str().unwrap_or("en").to_string()];
        for locale in glib::language_names().iter().rev() {
            let locale = locale.split(['.', '@']).next().unwrap();
            languages.push(locale.split('_').next().unwrap().into());
            languages.push(locale.into());
        }
        for lang in languages {
            if lang.contains('/') {
                continue;
            }
            if let Ok(Value::Object(entries)) = json(dir, &format!("_locales/{lang}/messages.json")) {
                messages.extend(entries.into_iter().map(|(k, v)| (k.to_lowercase(), v)));
            }
        }
        let messages = Value::Object(messages);
        let name = localized(&messages, raw);
        let hosts = strings(&m["host_permissions"])
            .chain(strings(&m["permissions"]))
            .filter(|p| !patterns(p).is_empty())
            .map(str::to_owned)
            .collect();
        if let Some(path) = m["chrome_url_overrides"]["newtab"].as_str() {
            let path = relative(path);
            ensure!(safe(path) && regular(&dir.join(path)).is_ok(), "Invalid new tab page");
        }
        let mut scripts = vec![];
        let mut warnings = vec![];
        if strings(&m["permissions"]).any(|p| p == "webRequestBlocking") {
            warnings.push(match key {
                Some("uBlock0@raymondhill.net")=>"uBlock Origin cannot filter requests here. You don’t need it: R3DBrowser already has an ad blocker built in.",
                Some("jid1-MnnxcxisBPnSXQ@jetpack")=>"Privacy Badger cannot block trackers here. Its decisions need synchronous request handling.",
                Some("{74145f27-f039-47ce-a470-a662b129930a}")=>"ClearURLs cannot remove tracking parameters here. It needs to redirect requests before they are sent.",
                _=>"Only simple block rules work. Scripts cannot decide how to change or redirect each request."
            }.into());
        }
        if !m["background"].is_null() {
            let bg = &m["background"];
            for path in strings(&bg["scripts"]).chain(bg["page"].as_str()).chain(bg["service_worker"].as_str()) {
                let path = relative(path);
                ensure!(safe(path) && regular(&dir.join(path)).is_ok(), "Invalid or missing background file");
            }
        }
        let mut budget = TOTAL;
        let shim_size = (m.to_string().len() + messages.to_string().len() + 12000) as u64;
        for script in m["content_scripts"].as_array().into_iter().flatten() {
            let allow: Vec<_> = strings(&script["matches"]).flat_map(patterns).collect();
            let globs = script.get("include_globs").is_some() || script.get("exclude_globs").is_some();
            if allow.is_empty()
                || (globs
                    && (script.get("css").is_some()
                        || ["include_globs", "exclude_globs"].iter().any(|key| {
                            script
                                .get(key)
                                .is_some_and(|v| v.as_array().is_none_or(|a| a.iter().any(|p| !p.is_string())))
                        })))
                || script
                    .get("exclude_matches")
                    .is_some_and(|e| e.as_array().is_none_or(|arr| arr.iter().any(|p| !p.is_string())))
                || script["world"].as_str().is_some_and(|w| !matches!(w, "MAIN" | "ISOLATED"))
                || strings(&script["exclude_matches"]).any(|s| !s.starts_with("file://") && patterns(s).is_empty())
            {
                warnings.push("Some page scripts need matching rules or a script world that is unavailable.".into());
                continue;
            }
            // The shim contains the manifest and translations once per script declaration.
            if script["js"].is_array() {
                budget = budget.checked_sub(shim_size).context("Too many script declarations")?;
            }
            let mut files = |key: &str| -> Result<Vec<String>> {
                strings(&script[key])
                    .map(|file| {
                        let source = text(dir, file).with_context(|| format!("Cannot load {file}"))?;
                        let source = if key == "js" && script["world"] != "MAIN" {
                            super::modules::link(dir, source)?
                        } else {
                            source
                        };
                        budget = budget.checked_sub(source.len() as u64 + 512).context("Too many page scripts")?;
                        Ok(source)
                    })
                    .collect()
            };
            scripts.push(Scripts {
                allow,
                deny: strings(&script["exclude_matches"]).flat_map(patterns).collect(),
                main: script["world"] == "MAIN",
                frames: script["all_frames"] == true,
                at: script["run_at"].as_str().unwrap_or("document_idle").into(),
                js: files("js")?,
                css: files("css")?,
                globs: globs.then(|| (script["include_globs"].clone(), script["exclude_globs"].clone())),
            });
        }
        warnings.dedup();
        let (rules, headers) = super::rules::compile(dir, &m, &mut warnings)?;
        Ok(Self { id, name, manifest: m, messages, hosts, scripts, dir: dir.into(), rules, headers, warnings })
    }

    pub fn has(&self, key: &str) -> bool {
        strings(&self.manifest["permissions"]).any(|p| p == key)
    }

    pub fn localized(&self, text: &str) -> String {
        localized(&self.messages, text)
    }

    /// Whether it may set rules for requests, on all sites or only on those it has access to.
    pub fn sets_rules(&self) -> bool {
        self.has("declarativeNetRequest") || self.has("declarativeNetRequestWithHostAccess")
    }

    /// Whether it does anything in private windows if the user lets it in: only the headers it
    /// adds to requests work there.
    pub fn works_in_private(&self) -> bool {
        self.sets_rules() && !self.hosts.is_empty() && self.manifest["incognito"] != "not_allowed"
    }

    /// The ID the Chrome Web Store knows this package by, made from the key it was signed with.
    pub fn chrome_id(&self) -> Option<String> {
        let key = glib::base64_decode(self.manifest["key"].as_str()?);
        let digest = Sha256::digest(key);
        Some(digest[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| (b'a' + n) as char).collect())
    }

    // Permission paths do not restrict host access. Both schemes in a wildcard
    // request must be covered, and a single named host cannot grant its subdomains.
    pub fn covers(hosts: &[String], pattern: &str) -> bool {
        let requested = patterns(pattern);
        !requested.is_empty()
            && requested.iter().all(|r| {
                let (scheme, rest) = r.split_once("://").unwrap();
                let host = rest.split('/').next().unwrap();
                hosts.iter().flat_map(|p| patterns(p)).any(|p| {
                    let (protocol, rest) = p.split_once("://").unwrap();
                    let grant = rest.split('/').next().unwrap();
                    protocol == scheme
                        && (grant == "*"
                            || grant == host
                            || grant.strip_prefix("*.").is_some_and(|d| host == d || host.ends_with(&format!(".{d}"))))
                })
            })
    }

    pub fn allows(&self, uri: &str) -> bool {
        self.hosts.iter().any(|p| matches(p, uri, false))
    }

    pub fn new_tab(&self) -> Option<&str> {
        self.manifest["chrome_url_overrides"]["newtab"].as_str().map(relative).filter(|s| safe(s))
    }

    pub fn options(&self) -> Option<&str> {
        self.manifest["options_ui"]["page"].as_str().or(self.manifest["options_page"].as_str())
    }

    pub fn action(&self) -> &Value {
        if self.manifest["action"].is_object() { &self.manifest["action"] } else { &self.manifest["browser_action"] }
    }

    pub fn public(&self, path: &str, uri: &str, origin: Option<&str>) -> bool {
        if !safe(path) || !matches("<all_urls>", uri, false) {
            return false;
        }
        let resources = &self.manifest["web_accessible_resources"];
        let allowed = |p: &str| glob(relative(p), path);
        if self.manifest["manifest_version"] == 2 {
            return strings(resources).any(allowed);
        }
        resources.as_array().into_iter().flatten().any(|rule| {
            strings(&rule["resources"]).any(allowed)
                && strings(&rule["matches"]).any(|p| {
                    matches(p, uri, true)
                        && (matches!(p, "<all_urls>" | "*://*/*") || origin.is_some_and(|o| matches(p, o, true)))
                })
        })
    }
}

pub fn installed(data: &Path) -> Vec<Package> {
    let mut packages = vec![];
    for entry in fs::read_dir(data.join("extensions")).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && entry.file_name().len() == 32
            && let Ok(package) = Package::read(&entry.path())
            && entry.file_name() == package.id.as_str()
        {
            packages.push(package);
        }
    }
    packages
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn archive(name: &str, body: &[u8]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::<u8>::new()));
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(body).unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn install_zip_xpi_crx_and_update() {
        let data = tempfile::tempdir().unwrap();
        let manifest = |version: u32| {
            json!({"name":"Fixture","manifest_version":version,"version":version.to_string(),
            "applications":{"gecko":{"id":"a@example.org"}}})
            .to_string()
        };
        let mut id = String::new();
        for (ext, header) in [
            ("zip", &b""[..]),
            ("xpi", &b""[..]),
            ("crx", &b"Cr24\x02\0\0\0\x01\0\0\0\x01\0\0\0xy"[..]),
            ("crx", &b"Cr24\x03\0\0\0\x02\0\0\0xy"[..]),
        ] {
            let file = data.path().join(format!("hello.{ext}"));
            let version = if id.is_empty() { 2 } else { 3 };
            fs::write(&file, [header, &archive("manifest.json", manifest(version).as_bytes())].concat()).unwrap();
            let package = Staged::prepare(data.path(), Source::Path(file)).unwrap().install().unwrap();
            if !id.is_empty() {
                assert_eq!(package.id, id)
            }
            id = package.id;
            let list = installed(data.path());
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].manifest["manifest_version"], version);
            assert_eq!(list[0].dir, data.path().join("extensions").join(&id));
        }
        assert!(Staged::prepare(data.path(), Source::Download(archive("manifest.json", b"{}"))).is_err());
        assert_eq!(installed(data.path())[0].id, id);
    }

    #[test]
    fn names_that_mean_something_else_on_windows_are_told_apart() {
        for name in ["aux.js", "CON", "nul.tar.gz", "com1", "lpt9.txt", "file.", "file ", ".. ", "..."] {
            assert!(!plain_on_windows(name), "{name}");
        }
        for name in ["auxiliary.js", "console.js", "icon.png", ".hidden", "com.js", "comb.js", "comma.js", "ü ber.html"] {
            assert!(plain_on_windows(name), "{name}");
        }
    }

    #[test]
    fn untrusted_files_stay_inside_their_budget_and_folder() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("source");
        fs::create_dir(&folder).unwrap();
        // Windows lets only administrators make one.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/dev/null", folder.join("link")).unwrap();
            assert!(Staged::prepare(data.path(), Source::Path(folder)).is_err());
        }
        let mut limits = CopyLimit { count: 0, remaining: 16 };
        for path in ["../escape", "/absolute", "..\\file", "a/b/../../x", "C:/x", "./a", "a//b"] {
            assert!(!safe(path));
            assert!(limits.archive(&archive(path, b"hi"), data.path()).is_err(), "{path}");
        }
        assert!(limits.archive(&archive("bomb", &[0; 100_000]), data.path()).is_err());
        assert!(limits.copy(Cursor::new([0; 100]), &data.path().join("lying-header")).is_err());
        assert!(limits.archive(b"Cr24\x03\0\0\0\xff\xff\xff\xff", data.path()).is_err());
        limits.count = COUNT;
        assert!(limits.entry(data.path(), "one-more").is_err());
    }

    #[test]
    fn patterns_and_exclusions_fail_closed() {
        assert_eq!(patterns("<all_urls>"), ["http://*/*", "https://*/*"]);
        assert_eq!(patterns("*://*.example.org/*"), ["http://*.example.org/*", "https://*.example.org/*"]);
        for bad in [
            "https://",
            "file:///*",
            "r3dext://*/*",
            "https://a",
            "https://*.*/x",
            "https://*/a b",
            "*://*example.org/*",
            "garbage",
        ] {
            assert!(patterns(bad).is_empty(), "{bad}");
        }
        let p = "*://*.example.org/path*";
        for uri in ["https://example.org/path", "http://news.example.org:8080/path?q=1"] {
            assert!(matches(p, uri, true));
        }
        for uri in [
            "https://example.org/other",
            "https://notexample.org/path",
            "http://example.org@bad.org/path",
            "file:///path",
            "r3dext://example.org/path",
        ] {
            assert!(!matches(p, uri, true));
        }
        let probe = Package::read(Path::new(FIXTURE)).unwrap();
        assert_eq!(probe.name, "Page Probe");
        assert_eq!(probe.scripts.len(), 1);
        assert_eq!(probe.scripts[0].deny, ["http://127.0.0.1/excluded*"]);
        assert_eq!(probe.scripts[0].js.len(), 2);
        assert!(probe.scripts[0].frames);
        assert!(probe.allows("http://127.0.0.1:4567/"));
        assert!(!probe.allows("https://127.0.0.1/"));
    }

    #[test]
    fn public_resources_are_explicit_and_scoped() {
        let mut p = Package::read(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/extensions/legacy"))).unwrap();
        assert!(p.public("images/photo.jpg", "https://example.org", None));
        assert!(!p.public("images/../manifest.json", "https://example.org", None));
        p.manifest["manifest_version"] = json!(3);
        assert!(!p.public("images/photo.jpg", "https://example.org", None));
        p.manifest["web_accessible_resources"] = json!([{"matches":["https://a.test/*"],"resources":["images/*.png"]}]);
        assert!(p.public("images/a.png", "https://a.test/page", Some("https://a.test")));
        assert!(!p.public("images/a.png", "https://a.test/page", None));
        assert!(!p.public("images/a.png", "https://a.test/page", Some("https://b.test")));
        assert!(!p.public("images/a.png", "https://b.test/page", Some("https://a.test")));
        assert!(!p.public("manifest.json", "https://a.test/page", Some("https://a.test")));
    }
}

#[test]
fn blocking_limits_are_disclosed_before_install() {
    for (key, warning) in [
        ("jid1-MnnxcxisBPnSXQ@jetpack", "cannot block trackers"),
        ("uBlock0@raymondhill.net", "already has an ad blocker"),
        ("{74145f27-f039-47ce-a470-a662b129930a}", "cannot remove tracking parameters"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let m = serde_json::json!({"manifest_version":2,"name":"Probe","version":"1","permissions":["webRequestBlocking"],"applications":{"gecko":{"id":key}}});
        fs::write(dir.path().join("manifest.json"), m.to_string()).unwrap();
        let package = Package::read(dir.path()).unwrap();
        assert!(package.warnings.iter().any(|s| s.contains(warning)));
    }
}
