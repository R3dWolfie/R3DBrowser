//! Crash reports on Linux: finding crashes, asking whether to send, and sending. What a report
//! holds is in `core/src/crash.rs`, the same as on Windows; `docs/CRASHES.md` says it in words.
//!
//! A panic of our own code is noted in `crashes/` in the profile as it happens. A crash that the
//! system saw, of the browser or of one of WebKit's processes, is read from the journal, where
//! systemd's core dump service notes each one: the program, the signal, and the calls the crashing
//! thread was in. The dump itself is never opened, and of an entry only the fields a report
//! needs are asked for. Nothing is sent before the user said so.
use crate::APP_ID;
use crate::app::App;
use adw::prelude::*;
use anyhow::{Result, ensure};
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::crash::{self, Dump, Report, System};
use soup::prelude::*;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// How far back the journal is read.
const LOOK_BACK: &str = "-14days";
/// At most this many are reported at once. A program that crashes at every start would
/// otherwise have the next report wait for the whole list.
const AT_ONCE: usize = 5;
/// The program's name in a report.
const PROCESS: &str = "R3DBrowser";

thread_local! {
    /// Only the browser that `main` started looks for crashes: never a test.
    static STARTED: Cell<bool> = const { Cell::new(false) };
    /// Crashes are being looked for, or asked about: not again until that is over.
    static LOOKING: Cell<bool> = const { Cell::new(false) };
}

fn folder(data: &Path) -> PathBuf {
    data.join("crashes")
}

/// Notes a panic of this program in a file, before Rust's own hook says it.
pub fn watch(data: &Path) {
    crash::watch(folder(data), env!("CARGO_PKG_VERSION"), PROCESS);
}

/// Crashes not yet reported, and how to let them go once they are sent or refused.
pub struct Found {
    pub reports: Vec<Report>,
    panics: Vec<PathBuf>,
    /// When the newest crash in the journal happened, read or not.
    newest: u64,
    data: PathBuf,
}

impl Found {
    /// They are not reported again.
    pub fn done(self) {
        for panic in self.panics {
            let _ = std::fs::remove_file(panic);
        }
        if self.newest > 0 {
            // The folder is not there yet if none of the crashes was a panic.
            let folder = folder(&self.data);
            let written = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join("last-seen"), self.newest.to_string()));
            if let Err(why) = written {
                eprintln!("could not note which crashes were reported: {why}");
            }
        }
    }
}

/// Looks for them. Reads files and asks the journal, so not on the main thread.
fn found(data: &Path) -> Found {
    let seen: u64 = std::fs::read_to_string(folder(data).join("last-seen")).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    let exe = std::env::current_exe().unwrap_or_default();
    let installed = std::fs::metadata(&exe).and_then(|file| file.modified()).ok();
    let installed = installed.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |at| at.as_micros() as u64);
    gather(data, dumps(seen), &exe.to_string_lossy(), installed, &system())
}

/// The reports for the panics noted in the profile and for these crashes from the journal, of
/// which only ours count. `installed` is when this version was put here, in microseconds since 1970.
fn gather(data: &Path, dumps: Vec<Dump>, exe: &str, installed: u64, system: &System) -> Found {
    let (panics, mut reports) = crash::panics(&folder(data), AT_ONCE);
    let noted: Vec<u64> = panics.iter().filter_map(|file| crash::panic_time(file)).collect();
    let ours: Vec<&Dump> = dumps.iter().filter(|dump| dump.is_ours(exe, APP_ID)).collect();
    let newest = ours.iter().map(|dump| dump.time).max().unwrap_or(0);
    // The browser ends itself after a panic, which the system records too: the panic says more.
    let apart = ours.iter().filter(|dump| !noted.iter().any(|panic| dump.follows(*panic, exe)));
    reports.extend(apart.take(AT_ONCE).map(|dump| {
        let mut report = Report::dump(dump);
        // The journal keeps the crashes of a version that was there before this one.
        if dump.time < installed {
            report.version = format!("before {}", env!("CARGO_PKG_VERSION"));
        }
        report
    }));
    Found { reports: reports.into_iter().map(|report| report.on(system)).collect(), panics, newest, data: data.into() }
}

/// This user's crashes in the journal since the one at `after`, the oldest first. None where
/// there is no journal, or no service that notes crashes in it.
fn dumps(after: u64) -> Vec<Dump> {
    use std::os::unix::fs::MetadataExt;
    use std::process::{Command, Stdio};
    let Ok(user) = std::fs::metadata("/proc/self").map(|own| own.uid()) else { return Vec::new() };
    let asked = Command::new("journalctl")
        .args(["--quiet", "--no-pager", "--all", "--output=json"])
        .arg(format!("--output-fields={}", crash::DUMP_FIELDS))
        .arg(format!("--since={LOOK_BACK}"))
        .arg(format!("MESSAGE_ID={}", crash::DUMP_MESSAGE))
        .arg(format!("COREDUMP_UID={user}"))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(answer) = asked else { return Vec::new() };
    let entries = answer.stdout.split(|byte| *byte == b'\n').filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok());
    entries.filter_map(|entry| crash::dump(&entry)).filter(|dump| dump.time > after).collect()
}

/// What this computer is: the system's name and the kernel's version, WebKit's version, and
/// each graphics card as the numbers of its maker and model with the driver's name.
fn system() -> System {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).map_or("Linux", |name| name.trim_matches('"'));
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    // Without what follows the numbers: someone's own kernel may be named after them.
    let kernel = kernel.trim().split('-').next().unwrap_or_default().to_string();
    let engine = format!("webkitgtk-{}.{}.{}", webkit6::functions::major_version(), webkit6::functions::minor_version(), webkit6::functions::micro_version());
    System { version: env!("CARGO_PKG_VERSION").into(), platform: "linux".into(), os: format!("{name} ({kernel})"), engine, graphics: cards(Path::new("/sys/class/drm")) }
}

/// The graphics cards the kernel lists in `folder`, as "10de:2684 nvidia".
fn cards(folder: &Path) -> Vec<String> {
    let read = |file: PathBuf| std::fs::read_to_string(file).unwrap_or_default().trim().trim_start_matches("0x").to_string();
    let mut names: Vec<String> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    // "card0", not "card0-DP-1", which is one of its screens.
    let cards = names.iter().filter(|name| name.strip_prefix("card").is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())));
    let card = |name: &String| {
        let device = folder.join(name).join("device");
        let (maker, model) = (read(device.join("vendor")), read(device.join("device")));
        let driver = std::fs::read_link(device.join("driver")).ok().and_then(|link| Some(link.file_name()?.to_string_lossy().into_owned())).unwrap_or_default();
        (!maker.is_empty()).then(|| format!("{maker}:{model} {driver}").trim().to_string())
    };
    cards.filter_map(card).take(4).collect()
}

/// Sends a report, without cookies or anything else that could tell one sender from another.
async fn send(report: &Report) -> Result<()> {
    let address = std::env::var("R3DBROWSER_CRASH_ADDRESS").unwrap_or_else(|_| crash::ADDRESS.into());
    send_to(&address, report).await
}

async fn send_to(address: &str, report: &Report) -> Result<()> {
    let session = soup::Session::builder().user_agent("R3DBrowser").timeout(60).build();
    let message = soup::Message::new("POST", address)?;
    message.set_request_body_from_bytes(Some("application/json"), Some(&glib::Bytes::from_owned(serde_json::to_vec(report)?)));
    session.send_and_read_future(&message, glib::Priority::LOW).await?;
    ensure!(message.status() == soup::Status::Ok, "the server answered {}", message.status_code());
    Ok(())
}

/// For the browser that stays, once it has a window: asks once whether reports may go by
/// themselves, and looks for what the last run left.
pub fn start(app: &Rc<App>) {
    STARTED.set(true);
    ask_once(app);
    look(app, &[5]);
}

/// A message with a button in the window in use, which stays until it is answered or put away.
/// `over` is called when it goes, clicked or not.
fn tell(app: &Rc<App>, text: &str, button: &str, clicked: impl Fn() + 'static, over: impl Fn() + 'static) {
    let toast = adw::Toast::builder().title(text).use_markup(false).button_label(button).timeout(0).build();
    toast.connect_button_clicked(move |_| clicked());
    toast.connect_dismissed(move |_| over());
    let active = app.gtk.active_window();
    let windows = app.windows.borrow();
    match windows.iter().find(|window| Some(window.window.upcast_ref()) == active.as_ref()).or(windows.first()) {
        Some(window) => window.add_toast(toast),
        None => LOOKING.set(false),
    }
}

/// Asks once whether reports may go by themselves. Whoever says no, or nothing, is asked when
/// there is one.
fn ask_once(app: &Rc<App>) {
    if app.settings.borrow().asked_about_reports || app.settings.borrow().send_crash_reports {
        return;
    }
    glib::timeout_add_local_once(Duration::from_secs(2), clone!(
        #[weak]
        app,
        move || {
            let Some(window) = app.windows.borrow().first().map(|window| window.window.clone()) else { return };
            app.change(|s| s.asked_about_reports = true);
            let why = "When R3DBrowser crashes, it can send a short report by itself, so that it gets fixed: the version, \
                your system and graphics card, and where in the program it happened. No pages, no history, nothing you typed, \
                and nothing that says who you are. The settings can change this at any time.";
            let dialog = adw::AlertDialog::new(Some("Send Crash Reports?"), Some(why));
            dialog.add_responses(&[("no", "No, Thanks"), ("yes", "Send Reports")]);
            dialog.set_response_appearance("yes", adw::ResponseAppearance::Suggested);
            dialog.set_close_response("no");
            dialog.connect_response(Some("yes"), move |_, _| app.change(|s| s.send_crash_reports = true));
            dialog.present(Some(&window));
        }
    ));
}

/// Looks for crashes after each of these waits, in seconds, until there are some: the last
/// run's, or a page's that just crashed, which the system notes a while after. Asks whether to
/// send what it finds, or sends it, once that was the answer.
pub fn look(app: &Rc<App>, waits: &'static [u64]) {
    if !STARTED.get() || LOOKING.replace(true) {
        return;
    }
    let data = app.data_dir.clone();
    glib::spawn_future_local(clone!(
        #[weak]
        app,
        async move {
            let mut all = None;
            for &wait in waits {
                glib::timeout_future(Duration::from_secs(wait)).await;
                let data = data.clone();
                all = gio::spawn_blocking(move || found(&data)).await.ok().filter(|found| !found.reports.is_empty());
                if all.is_some() {
                    break;
                }
            }
            let Some(found) = all else { return LOOKING.set(false) };
            if app.settings.borrow().send_crash_reports {
                return send_all(&app, found, false);
            }
            // Put away without an answer, it is asked about again at the next look.
            let found = Rc::new(Cell::new(Some(found)));
            let clicked = clone!(
                #[weak]
                app,
                #[strong]
                found,
                move || {
                    if let Some(found) = found.take() {
                        ask(&app, found);
                    }
                }
            );
            tell(&app, "R3DBrowser crashed. A report would help fix it.", "Send Report…", clicked, move || {
                if found.take().is_some() {
                    LOOKING.set(false);
                }
            });
        }
    ));
}

/// Shows the reports whole and asks whether to send them.
fn ask(app: &Rc<App>, found: Found) {
    let Some(window) = app.windows.borrow().first().map(|window| window.window.clone()) else { return LOOKING.set(false) };
    let shown = found.reports.iter().map(|report| serde_json::to_string_pretty(report).unwrap_or_default()).collect::<Vec<_>>().join("\n\n");
    let why = "R3DBrowser crashed. A report says which version it was, on which system and graphics card, \
        and where in the program. It holds no pages, history or anything you typed, and nothing that says who you are.";
    let text = gtk::Label::builder().label(shown).xalign(0.0).yalign(0.0).selectable(true).can_focus(false).css_classes(["monospace"]).build();
    let scroll = gtk::ScrolledWindow::builder().child(&text).min_content_height(220).build();
    let dialog = adw::AlertDialog::new(Some("Send a Crash Report?"), Some(why));
    dialog.set_extra_child(Some(&gtk::Expander::builder().label("What the report says").child(&scroll).build()));
    dialog.add_responses(&[("not", "Don't Send"), ("always", "Always Send"), ("once", "Send")]);
    dialog.set_response_appearance("once", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("once"));
    // Closed without an answer: asked again at the next look.
    dialog.set_close_response("later");
    let found = Cell::new(Some(found));
    dialog.connect_response(
        None,
        clone!(
            #[weak]
            app,
            move |_, answer| {
                let Some(found) = found.take() else { return };
                match answer {
                    "always" => {
                        app.change(|s| s.send_crash_reports = true);
                        send_all(&app, found, true);
                    }
                    "once" => send_all(&app, found, true),
                    "not" => {
                        found.done();
                        LOOKING.set(false);
                    }
                    _ => LOOKING.set(false),
                }
            }
        ),
    );
    dialog.present(Some(&window));
}

/// Sends the reports, and lets them go once they are there. What could not be sent waits for the
/// next look. Sent without being `asked`, a note says so, with a button that stops it.
fn send_all(app: &Rc<App>, found: Found, asked: bool) {
    glib::spawn_future_local(clone!(
        #[weak]
        app,
        async move {
            let mut failed = None;
            for report in &found.reports {
                failed = failed.or(send(report).await.err());
            }
            LOOKING.set(false);
            match failed {
                Some(why) => eprintln!("could not send the crash report: {why:#}"),
                None => {
                    found.done();
                    if !asked {
                        let stop = clone!(
                            #[weak]
                            app,
                            move || app.change(|s| s.send_crash_reports = false)
                        );
                        tell(&app, "A crash report was sent.", "Stop Sending Them", stop, || {});
                    }
                }
            }
        }
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn crashes_of_ours_become_reports_once() {
        let data = tempfile::tempdir().unwrap();
        let exe = "/usr/bin/R3DBrowser";
        let group = format!("/user.slice/app.slice/app-{APP_ID}-12.scope");
        let system = System { version: "0.4.0".into(), platform: "linux".into(), os: "Some Linux (7.3.8)".into(), engine: "webkitgtk-2.54.1".into(), graphics: vec!["10de:2684 nvidia".into()] };
        // A panic, noted at second 2000, and the end of the browser that the system saw right after.
        std::fs::create_dir_all(folder(data.path())).unwrap();
        let panic = Report::panic("0.4.0", PROCESS, "src/tab.rs:1:1", "it broke", "2026-12-27");
        std::fs::write(folder(data.path()).join("panic-2000000000000.json"), serde_json::to_vec(&panic).unwrap()).unwrap();
        let dump = |time: u64, path: &str, group: &str, signal: &str| Dump {
            time: time * 1_000_000,
            date: "2026-12-27".into(),
            process: path.rsplit('/').next().unwrap().into(),
            path: path.into(),
            group: group.into(),
            signal: signal.into(),
            frames: vec![("libwebkitgtk-6.0.so.4".into(), "0x1a2b".into())],
        };
        let dumps = vec![
            dump(900, "/usr/lib/webkitgtk-6.0/WebKitWebProcess", &group, "SIGSEGV"),
            dump(2001, exe, &group, "SIGABRT"),
            dump(2500, "/usr/lib/webkitgtk-6.0/WebKitWebProcess", "/user.slice/app.slice/app-org.gnome.Epiphany-3.scope", "SIGSEGV"),
            dump(3000, "/usr/lib/webkitgtk-6.0/WebKitNetworkProcess", &group, "SIGBUS"),
            dump(3500, "/usr/bin/godot", "/user.slice/app.slice/app-godot-4.scope", "SIGABRT"),
        ];
        let found = gather(data.path(), dumps.clone(), exe, 1000 * 1_000_000, &system);
        let said: Vec<(&str, &str, &str, &str)> = found.reports.iter().map(|report| (report.kind.as_str(), report.process.as_str(), report.code.as_str(), report.version.as_str())).collect();
        let before = concat!("before ", env!("CARGO_PKG_VERSION"));
        assert_eq!(said, [("panic", PROCESS, "", "0.4.0"), ("crash", "WebKitWebProcess", "SIGSEGV", before), ("crash", "WebKitNetworkProcess", "SIGBUS", "0.4.0")]);
        assert!(found.reports.iter().all(|report| report.platform == "linux" && report.os == "Some Linux (7.3.8)" && report.graphics.len() == 1));
        assert_eq!(found.newest, 3000 * 1_000_000, "another program's crash is not ours to remember");

        // Sent or refused, they are not found again; a later crash is.
        found.done();
        assert_eq!(std::fs::read_to_string(folder(data.path()).join("last-seen")).unwrap(), "3000000000");
        assert!(gather(data.path(), Vec::new(), exe, 0, &system).reports.is_empty(), "the panic's file is gone");
        let later = gather(data.path(), vec![dump(4000, exe, "", "SIGSEGV")], exe, 0, &system);
        assert_eq!((later.reports.len(), later.reports[0].process.as_str()), (1, PROCESS));
    }

    #[test]
    fn this_computer_is_described_without_its_name() {
        let system = system();
        assert!(system.os.ends_with(')') && system.engine.starts_with("webkitgtk-2."), "{} {}", system.os, system.engine);
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        let user = std::env::var("USER").unwrap_or_default();
        let said = format!("{} {} {:?}", system.os, system.engine, system.graphics).to_lowercase();
        for name in [host.trim(), user.trim()].into_iter().filter(|name| name.len() > 3) {
            assert!(!said.contains(&name.to_lowercase()), "the report would name this computer or its user");
        }

        let sys = tempfile::tempdir().unwrap();
        for (card, maker, model) in [("card1", "0x10de\n", "0x2684\n"), ("card0", "0x8086\n", "0x9a49\n")] {
            let device = sys.path().join(card).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("vendor"), maker).unwrap();
            std::fs::write(device.join("device"), model).unwrap();
        }
        std::os::unix::fs::symlink("/sys/bus/pci/drivers/nvidia", sys.path().join("card1/device/driver")).unwrap();
        std::fs::create_dir_all(sys.path().join("card1-DP-1")).unwrap();
        std::fs::create_dir_all(sys.path().join("version")).unwrap();
        assert_eq!(cards(sys.path()), ["8086:9a49", "10de:2684 nvidia"]);
    }

    /// A report arrives as the server takes it, and says nothing beside what it holds. Not with
    /// the other tests: the updater's keep GLib's ten threads for blocking work busy all at once,
    /// and one more request among them waits for a thread that never comes free.
    /// usage: scripts/headless.sh 60 cargo test a_report_is_sent_bare -- --ignored
    #[test]
    #[ignore]
    fn a_report_is_sent_bare() {
        let heard: Rc<RefCell<Vec<(String, Vec<String>)>>> = Rc::default();
        let report = Report { version: "0.4.0".into(), platform: "linux".into(), os: "Some Linux (7.3.8)".into(), process: PROCESS.into(), kind: "crash".into(), code: "SIGSEGV".into(), date: "2026-12-27".into(), ..Default::default() };
        // A main loop of this test's own: other tests use the shared one from their threads.
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let server = soup::Server::builder().build();
                server.add_handler(Some("/v1/crash"), clone!(
                    #[strong]
                    heard,
                    move |_, message, _, _| {
                        let body = message.request_body().and_then(|body| body.flatten()).map(|bytes| String::from_utf8_lossy(&bytes[..]).into_owned()).unwrap_or_default();
                        let mut headers = Vec::new();
                        if let Some(sent) = message.request_headers() {
                            sent.foreach(|name, _| headers.push(name.to_lowercase()));
                        }
                        heard.borrow_mut().push((body, headers));
                        message.set_status(if heard.borrow().len() == 1 { 200 } else { 429 }, None);
                        message.set_response(Some("application/json"), soup::MemoryUse::Copy, b"{}");
                    }
                ));
                server.listen_local(0, soup::ServerListenOptions::IPV4_ONLY).unwrap();
                let address = format!("http://127.0.0.1:{}/v1/crash", server.uris()[0].port());
                context.block_on(async {
                    send_to(&address, &report).await.unwrap();
                    assert!(send_to(&address, &report).await.is_err(), "a refusal is a failure, and the report waits");
                });
            })
            .unwrap();
        let (body, headers) = heard.borrow()[0].clone();
        assert_eq!(serde_json::from_str::<Report>(&body).unwrap(), report);
        for name in ["cookie", "referer", "origin", "authorization"] {
            assert!(!headers.iter().any(|header| header == name), "{name} was sent: {headers:?}");
        }
    }
}
