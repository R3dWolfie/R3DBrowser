//! Self-update from GitHub releases. A release is only installed when its signature, made with a
//! key that is not kept on GitHub's release page, matches the public key compiled in below.
//! Without that key, or when a package manager owns the program, nothing is ever replaced, and
//! a copy from a package does not even check unless asked.
use crate::app::App;
use adw::prelude::*;
use anyhow::{Context, Result, anyhow, ensure};
use gtk::{gio, glib};
use minisign_verify::{PublicKey, Signature};
use soup::prelude::*;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// Made by scripts/make-update-key.sh. While it holds no key, updating is off.
const PUBLIC_KEY: &str = include_str!("../data/update.pub");
const RELEASES: &str = "https://github.com/R3dWolfie/R3DBrowser/releases";
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Several times the size of any release, so a wrong or hostile server cannot fill the memory.
const MAX_DOWNLOAD: usize = 64 << 20;
const MAX_SIGNATURE: usize = 64 << 10;

/// Where the program was started from. Read at the start, because Linux reports a replaced
/// program's path as deleted.
static EXE: OnceLock<PathBuf> = OnceLock::new();
static RESTART: AtomicBool = AtomicBool::new(false);

pub type Version = (u32, u32, u32);

/// `1.2.3`, and nothing else: test builds and release candidates are never installed.
pub fn version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(|p| p.parse().ok().filter(|_| !p.starts_with('+')));
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

fn show((major, minor, patch): Version) -> String {
    format!("{major}.{minor}.{patch}")
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Nothing newer has been released.
    Current,
    /// The program file was replaced; the new version runs from the next start.
    Installed(Version),
    /// A newer release exists and is genuine, but this copy is not ours to replace.
    Available(Version),
}

pub struct Updater {
    /// Address of the releases, without a slash at the end.
    pub releases: String,
    pub key: PublicKey,
    pub current: Version,
    /// The program file to replace.
    pub exe: PathBuf,
    /// Only a program inside this directory, `~/.local`, is replaced.
    pub own: PathBuf,
    /// A release already reported as `Available`, which is not downloaded again.
    pub seen: Option<Version>,
}

impl Updater {
    /// `None` when this build has no key, or does not know its own version or location.
    fn new() -> Option<Self> {
        Some(Self {
            // The override is for testing against a local server. It cannot get anything
            // installed that the compiled-in key did not sign.
            releases: std::env::var("R3DBROWSER_RELEASES").unwrap_or_else(|_| RELEASES.into()),
            key: public_key(PUBLIC_KEY)?,
            current: version(env!("CARGO_PKG_VERSION"))?,
            exe: EXE.get()?.clone(),
            // The real path, like the program's: on some systems /home is itself a link.
            own: std::fs::canonicalize(glib::home_dir().join(".local")).ok()?,
            seen: None,
        })
    }

    pub async fn check(&self) -> Result<Outcome> {
        // No cookies, no identifiers: the request says nothing but "some R3DBrowser asks".
        let session = soup::Session::builder().user_agent("R3DBrowser").timeout(60).build();
        let asset = asset();

        // The signature is small and names its version, so it is fetched first. What it says
        // cannot be trusted yet; the worst a forged one can do is cause a download.
        let url = format!("{}/latest/download/{asset}.minisig", self.releases);
        let signature = String::from_utf8(fetch(&session, &url, MAX_SIGNATURE).await?)?;
        let signature = Signature::decode(&signature).map_err(|e| anyhow!("{url}: {e}"))?;
        let new = signed_version(&signature, &asset)?;
        if new <= self.current || Some(new) == self.seen {
            return Ok(Outcome::Current);
        }

        let url = format!("{}/download/v{}/{asset}", self.releases, show(new));
        let program = fetch(&session, &url, MAX_DOWNLOAD).await?;
        let (key, exe, own) = (self.key.clone(), self.exe.clone(), self.own.clone());
        gio::spawn_blocking(move || {
            // From here on the signature's comment is as genuine as the program.
            key.verify(&program, &signature, false).map_err(|e| anyhow!("{url}: {e}"))?;
            if !replaceable(&exe, &own) {
                return Ok(Outcome::Available(new));
            }
            match replace(&exe, &program, new) {
                Ok(()) => Ok(Outcome::Installed(new)),
                Err(e) if is_read_only(&e) => Ok(Outcome::Available(new)),
                Err(e) => Err(e),
            }
        })
        .await
        .expect("the update thread panicked")
    }
}

/// The name of this computer's program file in a release.
fn asset() -> String {
    format!("R3DBrowser-linux-{}", std::env::consts::ARCH)
}

/// The key from a minisign public key file: its last line that is not a comment.
fn public_key(file: &str) -> Option<PublicKey> {
    let line = file.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.contains(' ') && !l.starts_with('#'))?;
    PublicKey::from_base64(line).ok()
}

/// Releases are signed with the comment `version:1.2.3 file:R3DBrowser-linux-x86_64`. The file
/// name stops a release for another kind of computer from being passed off as ours.
fn signed_version(signature: &Signature, asset: &str) -> Result<Version> {
    let comment = signature.trusted_comment();
    let field = |name: &str| comment.split(' ').find_map(|part| part.strip_prefix(name));
    ensure!(field("file:") == Some(asset), "the signature is for another file: {comment}");
    field("version:").and_then(version).with_context(|| format!("the signature names no version: {comment}"))
}

pub(crate) async fn fetch(session: &soup::Session, url: &str, max: usize) -> Result<Vec<u8>> {
    let message = soup::Message::new("GET", url)?;
    let stream = session.send_future(&message, glib::Priority::LOW).await.context(url.to_string())?;
    ensure!(message.status() == soup::Status::Ok, "{url}: HTTP {:?}", message.status());
    let mut body = Vec::new();
    loop {
        let chunk = stream.read_bytes_future(1 << 16, glib::Priority::LOW).await.context(url.to_string())?;
        if chunk.is_empty() {
            return Ok(body);
        }
        ensure!(body.len() + chunk.len() <= max, "{url}: larger than expected");
        body.extend_from_slice(&chunk);
    }
}

/// Only a program the user installed for themselves is replaced: theirs, inside `~/.local`, and
/// not in a Flatpak. Anywhere else a package manager is in charge.
fn replaceable(exe: &Path, own: &Path) -> bool {
    let owner = |path: &Path| std::fs::metadata(path).map(|m| m.uid()).ok();
    exe.starts_with(own) && !Path::new("/.flatpak-info").exists() && owner(exe) == owner(Path::new("/proc/self"))
}

/// Whether a package manager installed this copy, and so is the one to update it. Such a copy
/// never checks by itself; "Check for Updates" still answers.
pub fn packaged() -> bool {
    Path::new("/.flatpak-info").exists() || EXE.get().is_some_and(|exe| in_package_directory(exe))
}

/// `/usr` belongs to the system's packages, except `/usr/local`, where people install by hand.
/// Nix and Guix keep every package in a store.
fn in_package_directory(exe: &Path) -> bool {
    (exe.starts_with("/usr") && !exe.starts_with("/usr/local")) || exe.starts_with("/nix/store") || exe.starts_with("/gnu/store")
}

fn is_read_only(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind::{PermissionDenied, ReadOnlyFilesystem};
    error.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), PermissionDenied | ReadOnlyFilesystem))
}

/// Puts the new program in place of the old one in one step: at every moment, also after a
/// crash or a power cut, the path holds one complete program.
fn replace(exe: &Path, program: &[u8], new: Version) -> Result<()> {
    let dir = exe.parent().context("the program has no directory")?;
    // In the same directory, because a rename is only atomic within one file system.
    let fresh = dir.join(".R3DBrowser.update");
    let _ = std::fs::remove_file(&fresh);
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(&fresh)?;
        std::io::Write::write_all(&mut file, program)?;
        file.sync_all()?;
        drop(file);
        // A program that cannot start here, say for want of a newer library, must not replace
        // one that can. LD_BIND_NOW makes it look up every library function before it answers.
        let answer = ask_version(&fresh)?;
        let expected = format!("R3DBrowser {}", show(new));
        ensure!(
            answer.status.success() && String::from_utf8_lossy(&answer.stdout).trim() == expected,
            "version {} does not run on this system: {}",
            show(new),
            String::from_utf8_lossy(&answer.stderr).trim()
        );
        std::fs::rename(&fresh, exe)?;
        // Without this, a power cut could still bring the old program back; nothing worse.
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    result
}

fn ask_version(program: &Path) -> std::io::Result<std::process::Output> {
    let mut tries = 0;
    loop {
        match Command::new(program).arg("--version").env("LD_BIND_NOW", "1").output() {
            // A process being started on another thread, as WebKit does all the time, holds for
            // a moment every file that is open here, and Linux runs no file open for writing.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            answer => return answer,
        }
    }
}

// ---- The running browser ----

/// The program that is running, where it was when it started.
pub fn exe() -> Option<&'static Path> {
    EXE.get().map(PathBuf::as_path)
}

/// Call first in `main`.
pub fn remember_exe() {
    if let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) {
        let _ = EXE.set(exe);
    }
}

/// Checks shortly after the start and then once a day, for as long as the setting is on.
pub fn start(app: &Rc<App>) {
    if packaged() {
        return;
    }
    let Some(mut updater) = Updater::new() else { return };
    updater.seen = std::fs::read_to_string(app.data_dir.join("update-seen")).ok().and_then(|v| version(v.trim()));
    let app = Rc::downgrade(app);
    glib::spawn_future_local(async move {
        // Let the tabs of the last session load first.
        glib::timeout_future_seconds(20).await;
        let mut last = None::<SystemTime>;
        loop {
            let Some(app) = app.upgrade() else { return };
            // The clock on the wall, not a timer: a laptop may sleep through most of a day.
            let due = last.is_none_or(|t| t.elapsed().map_or(true, |age| age >= DAY));
            if due && app.settings.borrow().auto_update {
                last = Some(SystemTime::now());
                // A failed check is silent: there is nothing the user should do about it,
                // and the next one is a day away.
                match updater.check().await {
                    Ok(Outcome::Installed(new)) => {
                        updater.current = new;
                        offer_restart(&app, new);
                    }
                    Ok(Outcome::Available(new)) => {
                        updater.seen = Some(new);
                        let _ = std::fs::write(app.data_dir.join("update-seen"), show(new));
                        app.toast(&format!("R3DBrowser {} is available", show(new)));
                    }
                    Ok(Outcome::Current) => {}
                    Err(e) => eprintln!("R3DBrowser: update check failed: {e:#}"),
                }
            }
            drop(app);
            glib::timeout_future_seconds(3600).await;
        }
    });
}

/// A check the user asked for, which unlike the daily one always gives an answer.
pub fn check_now(app: &Rc<App>) {
    let app = app.clone();
    glib::spawn_future_local(async move {
        let Some(updater) = Updater::new() else {
            return app.toast("This copy of R3DBrowser cannot check for updates");
        };
        app.toast("Checking for updates…");
        match updater.check().await {
            Ok(Outcome::Installed(new)) => offer_restart(&app, new),
            Ok(Outcome::Available(new)) => app.toast(&format!("R3DBrowser {} is available", show(new))),
            Ok(Outcome::Current) => app.toast("R3DBrowser is up to date"),
            Err(e) => app.toast(&format!("Could not check for updates: {e:#}")),
        }
    });
}

fn offer_restart(app: &Rc<App>, new: Version) {
    let toast = adw::Toast::builder()
        .title(format!("Updated to {}. Restart to finish", show(new)))
        .use_markup(false)
        .button_label("Restart")
        .timeout(30)
        .build();
    toast.connect_button_clicked(glib::clone!(
        #[weak]
        app,
        move |_| {
            // The tabs come back once, whatever the startup setting says.
            let _ = std::fs::write(app.data_dir.join("restore-once"), "");
            RESTART.store(true, Ordering::Relaxed);
            app.quit();
        }
    ));
    if let Some(overlay) = crate::preferences::toasts() {
        return overlay.add_toast(toast);
    }
    let active = app.gtk.active_window();
    let windows = app.windows.borrow();
    let window = windows.iter().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(windows.first());
    if let Some(overlay) = window.and_then(|w| toast_overlay(w.window.upcast_ref())) {
        overlay.add_toast(toast);
    }
}

fn toast_overlay(widget: &gtk::Widget) -> Option<adw::ToastOverlay> {
    if let Some(overlay) = widget.downcast_ref::<adw::ToastOverlay>() {
        return Some(overlay.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(overlay) = toast_overlay(&widget) {
            return Some(overlay);
        }
        child = widget.next_sibling();
    }
    None
}

/// Call when the application has quit: starts the new version in this process's place if the
/// user asked for a restart. Only then is the single-instance name free for it.
pub fn restart_if_asked() {
    if let Some(exe) = EXE.get().filter(|_| RESTART.load(Ordering::Relaxed)) {
        let error = Command::new(exe).exec();
        eprintln!("R3DBrowser: could not restart: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::{KeyAlgorithm, KeyPair};
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;

    /// Serves `files` by path. `cut` ends a program download after that many bytes, while still
    /// announcing the full length.
    fn serve(files: Vec<(String, Vec<u8>)>, cut: Option<usize>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0; 2048];
                let n = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default();
                let _ = match files.iter().find(|f| f.0 == path) {
                    Some((_, body)) => {
                        let sent = cut.filter(|_| path.starts_with("/download/")).unwrap_or(body.len());
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        stream.write_all(head.as_bytes()).and_then(|_| stream.write_all(&body[..sent]))
                    }
                    None => stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                };
            }
        });
        address
    }

    struct Release {
        keys: KeyPair,
        dir: tempfile::TempDir,
    }

    /// A stand-in program: all the updater asks of one is its version.
    fn program(version: &str) -> Vec<u8> {
        // The comment is there to be cut off: what is left still runs.
        format!("#!/bin/sh\necho 'R3DBrowser {version}'\n# The rest of the program.\n").into_bytes()
    }

    impl Release {
        fn new() -> Self {
            let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("bin")).unwrap();
            let exe = dir.path().join("bin/R3DBrowser");
            std::fs::write(&exe, program("1.0.0")).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { keys, dir }
        }

        fn exe(&self) -> PathBuf {
            self.dir.path().join("bin/R3DBrowser")
        }

        fn installed(&self) -> String {
            String::from_utf8(ask_version(&self.exe()).unwrap().stdout).unwrap().trim().to_string()
        }

        fn sign(&self, program: &[u8], comment: &str) -> Vec<u8> {
            minisign::sign(None, &self.keys.sk, program, Some(comment), None).unwrap().into_string().into_bytes()
        }

        /// The files of a release of `version`, signed by `signer`.
        fn files(&self, version: &str, signer: &Release) -> Vec<(String, Vec<u8>)> {
            let (program, asset) = (program(version), asset());
            let signature = signer.sign(&program, &format!("version:{version} file:{asset}"));
            vec![
                (format!("/latest/download/{asset}.minisig"), signature),
                (format!("/download/v{version}/{asset}"), program),
            ]
        }

        fn check(&self, releases: String) -> Result<Outcome> {
            let updater = Updater {
                releases,
                key: public_key(&self.keys.pk.to_box().unwrap().to_string()).unwrap(),
                current: (1, 0, 0),
                exe: self.exe(),
                own: self.dir.path().into(),
                seen: None,
            };
            glib::MainContext::new().block_on(updater.check())
        }
    }

    #[test]
    fn versions_are_three_plain_numbers() {
        assert_eq!(version("1.20.3"), Some((1, 20, 3)));
        assert!(version("0.10.0") > version("0.9.9"));
        for bad in ["1.2", "1.2.3.4", "1.2.3-rc1", "v1.2.3", "1.2.+3", "1..3", "", "1.2.99999999999"] {
            assert_eq!(version(bad), None, "{bad}");
        }
        assert!(version(env!("CARGO_PKG_VERSION")).is_some(), "the updater cannot compare this version");
    }

    #[test]
    fn a_missing_key_turns_updating_off() {
        assert!(public_key("").is_none());
        assert!(public_key("# No key yet.\n").is_none());
        assert!(public_key("untrusted comment: minisign public key\nnot-a-key\n").is_none());
        let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        assert!(public_key(&keys.pk.to_box().unwrap().to_string()).is_some());
        // The key in the repository is either absent or valid, never half-written.
        let shipped = PUBLIC_KEY.lines().any(|l| !l.trim().is_empty() && !l.starts_with('#') && !l.contains(' '));
        assert_eq!(public_key(PUBLIC_KEY).is_some(), shipped);
    }

    #[test]
    fn a_signed_newer_release_replaces_the_program() {
        let release = Release::new();
        let server = serve(release.files("1.2.0", &release), None);
        assert_eq!(release.check(server).unwrap(), Outcome::Installed((1, 2, 0)));
        assert_eq!(release.installed(), "R3DBrowser 1.2.0");
        let left: Vec<_> = std::fs::read_dir(release.dir.path().join("bin")).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert_eq!(left, ["R3DBrowser"], "nothing else stays behind");
    }

    #[test]
    fn a_release_signed_with_another_key_is_refused() {
        let (release, stranger) = (Release::new(), Release::new());
        let server = serve(release.files("1.2.0", &stranger), None);
        assert!(release.check(server).is_err());
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");
    }

    #[test]
    fn a_changed_program_is_refused() {
        let release = Release::new();
        let mut files = release.files("1.2.0", &release);
        files[1].1.extend_from_slice(b"# One more line, which changes nothing it does.\n");
        assert!(release.check(serve(files, None)).is_err());
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");
    }

    #[test]
    fn a_download_cut_short_is_refused() {
        let release = Release::new();
        let files = release.files("1.2.0", &release);
        // Once so that the server sends a complete but shorter answer, once so that it stops midway.
        let mut short = files.clone();
        let length = short[1].1.len();
        short[1].1.truncate(length - 5);
        assert!(release.check(serve(short, None)).is_err());
        assert!(release.check(serve(files, Some(10))).is_err());
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");
    }

    #[test]
    fn an_older_or_equal_release_is_never_installed() {
        let release = Release::new();
        for old in ["0.9.0", "1.0.0"] {
            let server = serve(release.files(old, &release), None);
            assert_eq!(release.check(server).unwrap(), Outcome::Current);
        }
        // An old program, genuinely signed, offered under a newer name.
        let asset = asset();
        let old = program("0.9.0");
        let files = vec![
            (format!("/latest/download/{asset}.minisig"), release.sign(&old, &format!("version:0.9.0 file:{asset}"))),
            (format!("/download/v1.2.0/{asset}"), old.clone()),
        ];
        assert_eq!(release.check(serve(files, None)).unwrap(), Outcome::Current);
        // A release whose signed version is not the program's own.
        let files = vec![
            (format!("/latest/download/{asset}.minisig"), release.sign(&old, &format!("version:1.2.0 file:{asset}"))),
            (format!("/download/v1.2.0/{asset}"), old),
        ];
        assert!(release.check(serve(files, None)).is_err());
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");
    }

    #[test]
    fn a_release_for_another_computer_is_refused() {
        let release = Release::new();
        let (program, asset) = (program("1.2.0"), asset());
        let files = vec![
            (format!("/latest/download/{asset}.minisig"), release.sign(&program, "version:1.2.0 file:R3DBrowser-linux-other")),
            (format!("/download/v1.2.0/{asset}"), program),
        ];
        assert!(release.check(serve(files, None)).is_err());
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");
    }

    #[test]
    fn a_program_that_is_not_ours_is_only_reported() {
        // Somewhere a package manager would put it.
        let release = Release::new();
        let mut updater_dir = release.dir.path().to_path_buf();
        updater_dir.push("elsewhere");
        let server = serve(release.files("1.2.0", &release), None);
        let updater = Updater {
            releases: server,
            key: public_key(&release.keys.pk.to_box().unwrap().to_string()).unwrap(),
            current: (1, 0, 0),
            exe: release.exe(),
            own: updater_dir,
            seen: None,
        };
        assert_eq!(glib::MainContext::new().block_on(updater.check()).unwrap(), Outcome::Available((1, 2, 0)));
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");

        // A directory that cannot be written to. The administrator can write anywhere.
        if std::fs::metadata("/proc/self").unwrap().uid() == 0 {
            return;
        }
        let bin = release.dir.path().join("bin");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
        let outcome = release.check(serve(release.files("1.2.0", &release), None));
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(outcome.unwrap(), Outcome::Available((1, 2, 0)));
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");
    }

    #[test]
    fn a_copy_from_a_package_is_told_apart() {
        for theirs in ["/usr/bin/R3DBrowser", "/usr/lib/r3dbrowser/R3DBrowser", "/nix/store/abc-r3dbrowser-1.0.0/bin/R3DBrowser"] {
            assert!(in_package_directory(Path::new(theirs)), "{theirs}");
        }
        for ours in ["/home/me/.local/bin/R3DBrowser", "/usr/local/bin/R3DBrowser", "/opt/R3DBrowser", "/usrlocal/R3DBrowser", "/home/me/usr/bin/R3DBrowser"] {
            assert!(!in_package_directory(Path::new(ours)), "{ours}");
        }
    }

    #[test]
    fn a_reported_release_is_not_downloaded_again() {
        let release = Release::new();
        let mut files = release.files("1.2.0", &release);
        files.truncate(1); // Asking for the program itself would fail.
        let updater = Updater {
            releases: serve(files, None),
            key: public_key(&release.keys.pk.to_box().unwrap().to_string()).unwrap(),
            current: (1, 0, 0),
            exe: release.exe(),
            own: release.dir.path().into(),
            seen: Some((1, 2, 0)),
        };
        assert_eq!(glib::MainContext::new().block_on(updater.check()).unwrap(), Outcome::Current);
    }

    #[test]
    fn a_release_that_does_not_run_here_is_not_installed() {
        let release = Release::new();
        let asset = asset();
        let broken = b"#!/bin/sh\necho 'cannot open shared object file' >&2\nexit 127\n".to_vec();
        let files = vec![
            (format!("/latest/download/{asset}.minisig"), release.sign(&broken, &format!("version:1.2.0 file:{asset}"))),
            (format!("/download/v1.2.0/{asset}"), broken),
        ];
        let error = release.check(serve(files, None)).unwrap_err();
        assert!(format!("{error:#}").contains("does not run on this system"), "{error:#}");
        assert_eq!(release.installed(), "R3DBrowser 1.0.0");
        assert_eq!(std::fs::read_dir(release.dir.path().join("bin")).unwrap().count(), 1);
    }
}
