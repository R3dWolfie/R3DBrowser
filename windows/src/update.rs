//! Updates on Windows. A release's installer is downloaded in the background and, once its
//! signature matches the key compiled in, runs without a window after the browser was closed:
//! Windows lets nobody replace a program while it runs. Only a copy that our installer put
//! where it is updates itself.
//!
//! The installer's side is in installer/r3dbrowser.iss. It waits until this program and WebKit's
//! have ended, holds the file `updating` open beside the program while it works, and is started
//! again by Windows at the next login should it not get to its end.
use crate::net;
use anyhow::{Context, Result, anyhow};
use minisign_verify::{PublicKey, Signature};
use r3dbrowser_core::update::{PUBLIC_KEY, RELEASES, Version, public_key, show, signed_version, version};
use std::io::Read;
use std::path::{Path, PathBuf};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};

/// The installer's name in a release.
const ASSET: &str = "R3DBrowser-windows-x86_64-setup.exe";
/// Several times the size of any release, so a wrong or hostile server cannot fill the disk.
const MAX_INSTALLER: usize = 512 << 20;
const MAX_SIGNATURE: usize = 64 << 10;
/// An installer that did not get this program replaced after so many tries is given up.
const TRIES: u32 = 3;

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Nothing newer has been released.
    Current,
    /// The installer of a newer version is here, and is genuine.
    Ready(Version),
    /// A newer version is out, but could not be installed here.
    Failed(Version),
}

pub struct Updater {
    /// Address of the releases, without a slash at the end.
    pub releases: String,
    pub key: PublicKey,
    pub current: Version,
    /// Where installers wait: `update` in the profile.
    pub folder: PathBuf,
}

/// The folder this program is in.
fn home() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(PathBuf::from)
}

impl Updater {
    /// `None` for a build without a key, or a copy that our installer did not put here.
    pub fn new(data: &Path) -> Option<Self> {
        home().filter(|home| home.join("unins000.exe").exists())?;
        Some(Self {
            // The override is for testing against a local server. It cannot get anything
            // installed that the compiled-in key did not sign.
            releases: std::env::var("R3DBROWSER_RELEASES").unwrap_or_else(|_| RELEASES.into()),
            key: public_key(PUBLIC_KEY)?,
            current: version(env!("CARGO_PKG_VERSION"))?,
            folder: data.join("update"),
        })
    }

    fn installer(&self, version: Version) -> PathBuf {
        self.folder.join(format!("R3DBrowser-{}-setup.exe", show(version)))
    }

    fn signature(&self) -> PathBuf {
        self.folder.join("signature.minisig")
    }

    fn tries(&self) -> PathBuf {
        self.folder.join("tries")
    }

    fn tried(&self) -> u32 {
        std::fs::read_to_string(self.tries()).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0)
    }

    /// Asks for the newest release, and downloads its installer if it is not here yet. Waits for
    /// the network: not for the main thread.
    pub fn check(&self) -> Result<Outcome> {
        // The signature is small and names its version, so it is fetched first. What it says
        // cannot be trusted yet; the worst a forged one can do is cause a download.
        let url = format!("{}/latest/download/{ASSET}.minisig", self.releases);
        let text = String::from_utf8(net::get(&url, MAX_SIGNATURE)?)?;
        let new = signed_version(&Signature::decode(&text).map_err(|e| anyhow!("{url}: {e}"))?, ASSET)?;
        if new <= self.current {
            return Ok(Outcome::Current);
        }
        if self.waiting().is_some_and(|waiting| waiting >= new) {
            return Ok(if self.tried() < TRIES { Outcome::Ready(new) } else { Outcome::Failed(new) });
        }
        // What is there is older, or not whole.
        let _ = std::fs::remove_dir_all(&self.folder);
        std::fs::create_dir_all(&self.folder)?;
        std::fs::write(self.signature(), &text)?;
        let part = self.folder.join("download");
        net::download(&format!("{}/download/v{}/{ASSET}", self.releases, show(new)), &part, MAX_INSTALLER)?;
        if let Err(why) = self.genuine(&part) {
            let _ = std::fs::remove_dir_all(&self.folder);
            return Err(why);
        }
        std::fs::rename(&part, self.installer(new))?;
        Ok(Outcome::Ready(new))
    }

    /// The version whose installer waits here, if it is newer than this program and genuine.
    fn waiting(&self) -> Option<Version> {
        let signature = Signature::decode(&std::fs::read_to_string(self.signature()).ok()?).ok()?;
        let version = signed_version(&signature, ASSET).ok().filter(|version| *version > self.current)?;
        self.genuine(&self.installer(version)).is_ok().then_some(version)
    }

    /// Whether a file is what the signature here was made for. Read in pieces: it is large.
    fn genuine(&self, file: &Path) -> Result<()> {
        let wrong = |e: minisign_verify::Error| anyhow!("{}: {e}", file.display());
        let signature = Signature::decode(&std::fs::read_to_string(self.signature())?).map_err(wrong)?;
        let mut check = self.key.verify_stream(&signature).map_err(wrong)?;
        let mut content = std::fs::File::open(file).with_context(|| file.display().to_string())?;
        let mut piece = vec![0; 1 << 16];
        loop {
            match content.read(&mut piece)? {
                0 => return check.finalize().map_err(wrong),
                length => check.update(&piece[..length]),
            }
        }
    }

    /// Takes away what is left of an update that worked, or that nobody needs any more.
    pub fn tidy(&self) {
        if self.folder.exists() && self.waiting().is_none() {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    /// Starts the installer that waits here, for the copy in `home`. Called as the last thing
    /// before this program ends. With `open` it opens the browser again.
    pub fn install(&self, home: &Path, open: bool) -> Result<bool> {
        // SAFETY: asks for a number. While Windows shuts down it would end the installer halfway.
        if unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0 || self.tried() >= TRIES {
            return Ok(false);
        }
        let Some(version) = self.waiting() else { return Ok(false) };
        std::fs::write(self.tries(), (self.tried() + 1).to_string())?;
        let again = self.folder.join("open");
        let _ = std::fs::remove_file(&again);
        if open {
            std::fs::write(&again, "")?;
        }
        let installer = self.installer(version);
        std::process::Command::new(&installer)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CURRENTUSER", "/UPDATE=1"])
            .arg(format!("/DIR={}", home.display()))
            .arg(format!("/OPENFILE={}", again.display()))
            .spawn()
            .with_context(|| installer.display().to_string())?;
        Ok(true)
    }
}

/// Runs the installer that waits, if there is one, as this program ends.
pub fn install(data: &Path, open: bool) {
    if let (Some(updater), Some(home)) = (Updater::new(data), home())
        && let Err(why) = updater.install(&home, open)
    {
        eprintln!("could not start the update: {why:#}");
    }
}

/// Whether the installer is at work on the program in `home` right now. It then opens the
/// browser when it is done, and this program has to get out of its way.
pub fn at_work(home: &Path, data: &Path) -> bool {
    let updating = home.join("updating");
    // The installer holds the file open. One that was left behind can be removed.
    if !updating.exists() || std::fs::remove_file(&updating).is_ok() {
        return false;
    }
    std::fs::write(data.join("update").join("open"), "").is_ok()
}

/// `at_work` for this program.
pub fn is_installing(data: &Path) -> bool {
    home().is_some_and(|home| at_work(&home, data))
}

/// As people read it.
pub fn name(version: Version) -> String {
    format!("R3DBrowser {}", show(version))
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::{KeyAlgorithm, KeyPair};
    use std::io::Write;
    use std::time::{Duration, Instant};

    struct Release {
        keys: KeyPair,
        data: tempfile::TempDir,
    }

    impl Release {
        fn new() -> Self {
            Self { keys: KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap(), data: tempfile::tempdir().unwrap() }
        }

        /// Serves an installer as version `version`, signed by `signer`, and counts its downloads.
        fn serve(&self, version: &str, installer: Vec<u8>, signer: &Release) -> (String, std::sync::Arc<std::sync::atomic::AtomicU32>) {
            let comment = format!("version:{version} file:{ASSET}");
            let signature = minisign::sign(None, &signer.keys.sk, &installer[..], Some(&comment), None).unwrap().into_string().into_bytes();
            let (small, large) = (format!("/latest/download/{ASSET}.minisig"), format!("/download/v{version}/{ASSET}"));
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", listener.local_addr().unwrap());
            let downloads = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
            let counted = downloads.clone();
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let mut request = [0; 2048];
                    let length = stream.read(&mut request).unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..length]).into_owned();
                    let path = request.split(' ').nth(1).unwrap_or_default();
                    let body: &[u8] = if path == small {
                        &signature
                    } else if path == large {
                        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        &installer
                    } else {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        continue;
                    };
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
                }
            });
            (address, downloads)
        }

        fn updater(&self, releases: String, current: Version) -> Updater {
            let key = public_key(&self.keys.pk.to_box().unwrap().to_string()).unwrap();
            Updater { releases, key, current, folder: self.data.path().join("update") }
        }
    }

    #[test]
    fn a_newer_release_is_downloaded_once_and_only_if_it_is_ours() {
        let (release, stranger) = (Release::new(), Release::new());
        let (site, downloads) = release.serve("1.2.0", b"the installer".to_vec(), &release);
        let updater = release.updater(site.clone(), (1, 1, 9));
        assert_eq!(updater.check().unwrap(), Outcome::Ready((1, 2, 0)));
        assert_eq!(std::fs::read(updater.installer((1, 2, 0))).unwrap(), b"the installer");
        assert_eq!(updater.check().unwrap(), Outcome::Ready((1, 2, 0)));
        assert_eq!(downloads.load(std::sync::atomic::Ordering::Relaxed), 1, "it is here already");
        updater.tidy();
        assert_eq!(updater.waiting(), Some((1, 2, 0)), "what still waits is kept");

        // Given up after a few tries, and not downloaded again every day.
        std::fs::write(updater.tries(), TRIES.to_string()).unwrap();
        assert_eq!(updater.check().unwrap(), Outcome::Failed((1, 2, 0)));
        assert!(!updater.install(Path::new("C:\\nowhere"), false).unwrap());
        assert_eq!(downloads.load(std::sync::atomic::Ordering::Relaxed), 1);

        // Changed on the disk since: not run, and fetched anew.
        std::fs::write(updater.installer((1, 2, 0)), b"something else").unwrap();
        assert_eq!(updater.waiting(), None);
        assert!(!updater.install(Path::new("C:\\nowhere"), false).unwrap());
        assert_eq!(updater.check().unwrap(), Outcome::Ready((1, 2, 0)));

        // Once this is that version, nothing is left behind.
        let updated = release.updater(site, (1, 2, 0));
        assert_eq!(updated.check().unwrap(), Outcome::Current);
        updated.tidy();
        assert!(!updated.folder.exists());

        let (site, _) = release.serve("9.0.0", b"a stranger's".to_vec(), &stranger);
        let updater = release.updater(site, (1, 0, 0));
        assert!(updater.check().is_err());
        assert!(!updater.folder.exists(), "nothing of it stays");
    }

    #[test]
    fn a_file_left_by_an_installer_does_not_keep_the_browser_from_starting() {
        let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir(data.path().join("update")).unwrap();
        assert!(!at_work(home.path(), data.path()));
        std::fs::write(home.path().join("updating"), "").unwrap();
        assert!(!at_work(home.path(), data.path()), "left behind");
        assert!(!home.path().join("updating").exists());
        // Held open, as the installer does.
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).open(home.path().join("updating")).unwrap();
        assert!(at_work(home.path(), data.path()));
        assert!(data.path().join("update").join("open").exists(), "the installer is asked to open the browser");
        drop(held);
        assert!(!at_work(home.path(), data.path()));
    }

    /// The whole way with the real installer: an installed copy is damaged, "updated", and opened.
    /// $R3DBROWSER_SETUP is the installer, which also has put a copy in $R3DBROWSER_HOME.
    /// usage: cargo test -- --ignored an_installed_copy_is_updated
    #[test]
    #[ignore]
    fn an_installed_copy_is_updated() {
        let path = |name: &str| PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("${name}")));
        let (setup, home) = (path("R3DBROWSER_SETUP"), path("R3DBROWSER_HOME"));
        let release = Release::new();
        let (site, _) = release.serve("99.0.0", std::fs::read(setup).unwrap(), &release);
        let updater = release.updater(site, (0, 0, 1));
        let start = Instant::now();
        assert_eq!(updater.check().unwrap(), Outcome::Ready((99, 0, 0)));
        println!("downloaded and checked after {:?}", start.elapsed());

        // The program of another version, a library that is no longer needed, and one of WebKit's
        // processes that takes a while to end.
        let program = home.join("R3DBrowser.exe");
        let size = std::fs::metadata(&program).unwrap().len();
        std::fs::write(&program, "an older version").unwrap();
        std::fs::write(home.join("no-longer-needed.dll"), "").unwrap();
        let busy = std::fs::File::open(home.join("webkit").join("WebKit2.dll")).unwrap();
        // SAFETY: no other thread of this test looks at it. The browser that is opened keeps to this folder.
        unsafe { std::env::set_var("R3DBROWSER_DATA", release.data.path()) };
        let start = Instant::now();
        assert!(updater.install(&home, true).unwrap());
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(std::fs::metadata(&program).unwrap().len(), 16, "it waits until nobody uses the files");
        assert!(at_work(&home, release.data.path()), "a browser started now leaves again");
        drop(busy);
        let opened = || {
            let listed = std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq R3DBrowser.exe", "/FO", "CSV", "/NH"]).output().unwrap();
            String::from_utf8_lossy(&listed.stdout).contains("R3DBrowser.exe")
        };
        while !opened() {
            assert!(start.elapsed() < Duration::from_secs(120), "the browser was not opened. In {}: {:?}", home.display(), std::fs::read_dir(&home).unwrap().map(|f| f.unwrap().file_name()).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(200));
        }
        println!("installed and opened after {:?}, of which 4 s were waiting for a process to end", start.elapsed());
        std::thread::sleep(Duration::from_secs(6));
        assert!(opened(), "it is still open");
        assert_eq!(std::fs::metadata(&program).unwrap().len(), size, "the program is the new one");
        assert!(!home.join("no-longer-needed.dll").exists() && !home.join("updating").exists());
        let once = std::process::Command::new("reg").args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce", "/v", "R3DBrowserUpdate"]).output().unwrap();
        assert!(!once.status.success(), "Windows would run it again at the next login");
        let _ = std::process::Command::new("taskkill").args(["/IM", "R3DBrowser.exe", "/T", "/F"]).output();
        std::thread::sleep(Duration::from_secs(2));
        println!("an_installed_copy_is_updated passed");
    }
}
