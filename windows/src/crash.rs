//! Crash reports on Windows. Windows records every crash of a program in its Application log,
//! WebKit's processes included, and those that no program can catch itself ("fast fail"): the
//! browser looks there for its own, by the folder they ran from. Panics of its own code it notes
//! in a file. `r3dbrowser_core::crash` says what a report holds; the browser asks before it sends.
use crate::net;
use r3dbrowser_core::crash::{self, Fault, Report, System};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SEM_NOGPFAULTERRORBOX, SetErrorMode};
use windows_sys::Win32::System::EventLog::{EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender, EvtRenderEventXml};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};

/// Crashes older than this are not looked for: two weeks, in milliseconds.
const LOOK_BACK: u64 = 14 * 24 * 3600 * 1000;
/// At most this many are reported at once. A program that crashes at every start would
/// otherwise have the next report wait for the whole list.
const AT_ONCE: usize = 5;

fn folder(data: &Path) -> PathBuf {
    data.join("crashes")
}

/// Has Windows record the crashes of this program and of the processes it starts from now on. A
/// program can switch that off for all it starts, as command lines and build tools do.
pub fn record() {
    // SAFETY: sets one switch of this process.
    unsafe { SetErrorMode(GetErrorMode() & !SEM_NOGPFAULTERRORBOX) };
}

/// Notes a panic of this program in a file, before Rust's own hook says it.
pub fn watch(data: &Path) {
    let folder = folder(data);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column())).unwrap_or_default();
        let report = Report::panic(env!("CARGO_PKG_VERSION"), "R3DBrowser.exe", &place, info.payload_as_str().unwrap_or_default(), &crash::today());
        let name = format!("panic-{}.json", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        let _ = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(name), serde_json::to_vec(&report).unwrap_or_default()));
        before(info);
    }));
}

/// Crashes not yet reported, and how to let them go once they are sent or refused.
pub struct Found {
    pub reports: Vec<Report>,
    panics: Vec<PathBuf>,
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

/// The crashes since the last look, with what this computer is. Takes some milliseconds: not on
/// the main thread.
pub fn found(data: &Path, ours: &[PathBuf]) -> Found {
    let folder = folder(data);
    let mut panics: Vec<PathBuf> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("panic-")))
        .collect();
    panics.sort();
    panics.truncate(AT_ONCE);
    let mut reports: Vec<Report> = panics.iter().filter_map(|path| serde_json::from_slice(&std::fs::read(path).ok()?).ok()).collect();
    let seen: u64 = std::fs::read_to_string(folder.join("last-seen")).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    let ours: Vec<String> = ours.iter().map(|folder| folder.to_string_lossy().into_owned()).collect();
    let faults: Vec<Fault> = faults(seen).into_iter().filter(|fault| ours.iter().any(|folder| fault.in_folder(folder))).collect();
    let newest = faults.iter().map(|fault| fault.record).max().unwrap_or(0);
    let installed = installed();
    reports.extend(faults.iter().take(AT_ONCE).map(|fault| {
        let mut report = Report::crash(fault);
        // Windows keeps the crashes of a version that was there before this one.
        if fault.date < installed {
            report.version = format!("before {}", env!("CARGO_PKG_VERSION"));
        }
        report
    }));
    let system = system();
    Found { reports: reports.into_iter().map(|report| report.on(&system)).collect(), panics, newest, data: data.into() }
}

/// Sends a report. Waits for the network.
pub fn send(report: &Report) -> anyhow::Result<()> {
    let address = std::env::var("R3DBROWSER_CRASH_ADDRESS").unwrap_or_else(|_| crash::ADDRESS.into());
    net::post(&address, "application/json", &serde_json::to_vec(report)?, 1 << 10).map(drop)
}

/// The day this program was put on this computer, as 2026-12-27. The program's own date is that of
/// its build; the installer writes its list of files last.
fn installed() -> String {
    let changed = std::env::current_exe().and_then(|exe| std::fs::metadata(exe.with_file_name("unins000.dat")).or_else(|_| std::fs::metadata(&exe))).and_then(|meta| meta.modified());
    let seconds = changed.ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    gtk::glib::DateTime::from_unix_utc(seconds).and_then(|at| at.format("%F")).map(String::from).unwrap_or_default()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Windows' records of crashes newer than the one numbered `after`, newest first.
fn faults(after: u64) -> Vec<Fault> {
    let query = format!(
        "*[System[Provider[@Name='Application Error'] and (EventID=1000) and (EventRecordID>{after}) and TimeCreated[timediff(@SystemTime) <= {LOOK_BACK}]]]"
    );
    let (channel, query) = (wide("Application"), wide(&query));
    let mut found = Vec::new();
    // SAFETY: both texts end in a zero and outlive the calls, every handle is closed once, and
    // the buffers are as large as Windows is told.
    unsafe {
        let results = EvtQuery(0, channel.as_ptr(), query.as_ptr(), EvtQueryChannelPath | EvtQueryReverseDirection);
        if results == 0 {
            eprintln!("could not read Windows' record of crashes: {}", std::io::Error::last_os_error());
            return found;
        }
        loop {
            let mut events: [EVT_HANDLE; 16] = [0; 16];
            let mut returned = 0u32;
            if EvtNext(results, events.len() as u32, events.as_mut_ptr(), 2000, 0, &mut returned) == 0 {
                break;
            }
            for &event in &events[..returned as usize] {
                if let Some(fault) = render(event).as_deref().and_then(crash::fault) {
                    found.push(fault);
                }
                EvtClose(event);
            }
            if found.len() >= 200 {
                break;
            }
        }
        EvtClose(results);
    }
    found
}

/// An event as XML.
unsafe fn render(event: EVT_HANDLE) -> Option<String> {
    let (mut used, mut count) = (0u32, 0u32);
    // SAFETY: asked for its size first, with no buffer, which Windows answers with the size.
    unsafe {
        EvtRender(0, event, EvtRenderEventXml, 0, null_mut(), &mut used, &mut count);
        let mut buffer = vec![0u16; used as usize / 2 + 1];
        let size = (buffer.len() * 2) as u32;
        if EvtRender(0, event, EvtRenderEventXml, size, buffer.as_mut_ptr().cast(), &mut used, &mut count) == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..used as usize / 2]).trim_end_matches('\0').to_string())
    }
}

/// A text, or a number as text, from the registry's part for the whole computer.
fn registry(key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let mut text = vec![0u16; 512];
    let mut size = (text.len() * 2) as u32;
    // SAFETY: the texts end in a zero, and the buffer is as large as Windows is told.
    let found = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), text.as_mut_ptr().cast(), &mut size) };
    if found == 0 {
        return Some(String::from_utf16_lossy(&text[..size as usize / 2]).trim_end_matches('\0').trim().to_string());
    }
    let mut number = 0u32;
    let mut size = 4u32;
    // SAFETY: as above, for four bytes.
    let found = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&raw mut number).cast(), &mut size) };
    (found == 0).then(|| number.to_string())
}

/// What every report from here has: the version, Windows' own, WebKit's and the graphics cards.
fn system() -> System {
    let windows = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = registry(windows, "CurrentBuild").unwrap_or_default();
    let mut name = registry(windows, "ProductName").unwrap_or_else(|| "Windows".into());
    // Windows 11 still calls itself Windows 10 there.
    if build.parse::<u32>().is_ok_and(|build| build >= 22000) {
        name = name.replace("Windows 10", "Windows 11");
    }
    let release = registry(windows, "DisplayVersion").or_else(|| registry(windows, "ReleaseId")).unwrap_or_default();
    let update = registry(windows, "UBR").map(|n| format!(".{n}")).unwrap_or_default();
    let os = format!("{name} {release} ({build}{update})").replace("  ", " ");
    // The display adapters' class: one key for each, "0000" and on.
    let class = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let graphics = (0..10)
        .filter_map(|n| {
            let key = format!(r"{class}\{n:04}");
            let card = registry(&key, "DriverDesc")?;
            Some(format!("{card} {}", registry(&key, "DriverVersion").unwrap_or_default()).trim().to_string())
        })
        .take(4)
        .collect();
    System { version: env!("CARGO_PKG_VERSION").into(), platform: "windows".into(), os, engine: engine(), graphics }
}

/// The WebKit this program was built with, as its release among ours names it.
fn engine() -> String {
    let built = include_str!("../webkit-build.txt");
    let address = built.lines().find_map(|line| line.strip_prefix("address")).unwrap_or_default().trim();
    address.split("/download/").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or(address).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_computer_is_described() {
        let system = system();
        println!("{system:?}");
        assert!(system.os.starts_with("Windows") && system.os.contains('('), "{}", system.os);
        assert!(system.engine.starts_with("webkit-"), "{}", system.engine);
        assert!(!system.graphics.is_empty(), "every computer has a display adapter, if only Windows' own");
    }

    /// A program that crashes, and Windows' record of it found by the folder it ran from.
    #[test]
    fn a_crash_is_found_where_windows_records_it() {
        if std::env::var_os("R3DBROWSER_CRASH_NOW").is_some() {
            record();
            // SAFETY: not at all, on purpose: this process is to crash as a program would.
            unsafe {
                windows_sys::Win32::System::ErrorReporting::WerSetFlags(windows_sys::Win32::System::ErrorReporting::WER_FAULT_REPORTING_NO_UI);
                std::ptr::null_mut::<u64>().write_volatile(7);
            }
        }
        let before = faults(0).iter().map(|fault| fault.record).max().unwrap_or(0);
        let exe = std::env::current_exe().unwrap();
        let ended = std::process::Command::new(&exe)
            .args(["--exact", "crash::tests::a_crash_is_found_where_windows_records_it", "--nocapture"])
            .env("R3DBROWSER_CRASH_NOW", "1")
            .status()
            .unwrap();
        assert_eq!(ended.code().map(|code| code as u32), Some(0xc0000005), "it crashed");
        let folder = exe.parent().unwrap().to_path_buf();
        let mut found = None;
        for _ in 0..60 {
            found = faults(before).into_iter().find(|fault| fault.in_folder(&folder.to_string_lossy()));
            if found.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let fault = found.unwrap_or_else(|| {
            let run = |program: &str, args: &[&str]| {
                std::process::Command::new(program).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
            };
            let settings = run("reg", &["query", r"HKLM\SOFTWARE\Microsoft\Windows\Windows Error Reporting"]);
            let newest = run("wevtutil", &["qe", "Application", "/c:5", "/rd:true", "/f:text"]);
            panic!("no record of the crash in {}. Recorded: {:?}\nWindows' settings: {settings}\nIts newest records: {newest}", folder.display(), faults(0));
        });
        println!("{fault:?}");
        assert_eq!(fault.code, "0xc0000005");
        assert!(fault.process.ends_with(".exe") && fault.process == exe.file_name().unwrap().to_string_lossy(), "{fault:?}");

        // Found once, and then no more.
        let data = tempfile::tempdir().unwrap();
        let found = super::found(data.path(), std::slice::from_ref(&folder));
        let report = found.reports.iter().find(|report| report.process == fault.process).expect("a report of the crash");
        assert_eq!((report.platform.as_str(), report.kind.as_str(), report.version.as_str()), ("windows", "crash", env!("CARGO_PKG_VERSION")));
        found.done();
        let again = super::found(data.path(), &[folder]);
        assert!(again.reports.iter().all(|report| report.process != fault.process), "reported again: {:?}", again.reports);
    }

    #[test]
    fn a_panic_is_noted_and_reported_once() {
        let data = tempfile::tempdir().unwrap();
        watch(data.path());
        let _ = std::thread::spawn(|| panic!("could not open C:\\Users\\Jane\\x.txt")).join();
        let _ = std::panic::take_hook();
        let found = super::found(data.path(), &[]);
        let report = found.reports.iter().find(|report| report.kind == "panic").expect("the panic");
        assert!(report.panic.contains("crash.rs:") && report.panic.ends_with("could not open <path>"), "{}", report.panic);
        assert_eq!(report.process, "R3DBrowser.exe");
        found.done();
        assert!(super::found(data.path(), &[]).reports.is_empty());
    }
}
