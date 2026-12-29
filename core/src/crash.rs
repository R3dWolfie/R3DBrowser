//! Crash reports: what one holds, cleaned of anything personal, how a panic of our own is noted,
//! and how the system's own record of a crash is read: Windows' Application log, and on Linux what
//! systemd's core dump service writes to the journal. Finding crashes, asking whether to send, and
//! sending are each version's own.
//!
//! A report says which version crashed, on which system and graphics card, in which of its
//! processes, and where: the file and the place in it. Never a page, a path, or anything typed.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where reports go: the sync server, which keeps them without anything about who sent them.
pub const ADDRESS: &str = "https://sync.r3dwolfie.com/v1/crash";

/// What a report holds. The server takes these fields and no others.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Report {
    /// R3DBrowser's version.
    pub version: String,
    /// "windows" or "linux".
    pub platform: String,
    /// The system, as "Windows 10 Home 22H2 (19045.5247)".
    pub os: String,
    /// The WebKit it ran on.
    pub engine: String,
    /// Each graphics card, with its driver's version.
    pub graphics: Vec<String>,
    /// The program that crashed, by its file name: R3DBrowser.exe or one of WebKit's.
    pub process: String,
    /// "crash" for one the system saw, "panic" for one our own code noticed.
    pub kind: String,
    /// What went wrong, as the system says it: 0xc0000005 is a read of memory that is not there.
    pub code: String,
    /// The file it happened in, that file's version, and where in it.
    pub module: String,
    pub module_version: String,
    pub offset: String,
    /// For a panic: the place in our source, then its message, cleaned.
    pub panic: String,
    /// The day it happened, not the time.
    pub date: String,
}

/// What every report from this computer and version has: added when it is sent.
#[derive(Clone, Debug, Default)]
pub struct System {
    pub version: String,
    pub platform: String,
    pub os: String,
    pub engine: String,
    pub graphics: Vec<String>,
}

impl Report {
    /// With what this computer and version are, which a report gets only when it is sent.
    pub fn on(self, system: &System) -> Self {
        let version = if self.version.is_empty() { system.version.clone() } else { self.version };
        Self { version, platform: system.platform.clone(), os: system.os.clone(), engine: system.engine.clone(), graphics: system.graphics.clone(), ..self }
    }

    /// The version is left for `on` to fill in, unless the crash is known to be of another.
    pub fn crash(fault: &Fault) -> Self {
        Self {
            process: fault.process.clone(),
            kind: "crash".into(),
            code: fault.code.clone(),
            module: fault.module.clone(),
            module_version: fault.module_version.clone(),
            offset: fault.offset.clone(),
            date: fault.date.clone(),
            ..Default::default()
        }
    }

    /// `place` is where in our source, as "src/tab.rs:120:5".
    pub fn panic(version: &str, process: &str, place: &str, message: &str, date: &str) -> Self {
        let panic = format!("{place}: {}", scrub(message));
        Self { version: version.into(), process: process.into(), kind: "panic".into(), panic, date: date.into(), ..Default::default() }
    }
}

/// The longest a panic's message may be, in characters.
const MESSAGE: usize = 900;

/// A text without the addresses, paths and email addresses in it, and not too long. A path is
/// anything with a slash: it may hold a user's name, and the file at its end is no help.
pub fn scrub(text: &str) -> String {
    let words = text.split_inclusive(char::is_whitespace).map(|word| {
        let (bare, space) = word.split_at(word.trim_end().len());
        let replaced = if bare.contains("://") || bare.starts_with("www.") || bare.contains("data:") {
            "<address>"
        } else if bare.contains('@') && bare.rsplit('@').next().is_some_and(|host| host.contains('.')) {
            "<email>"
        } else if bare.contains(['/', '\\']) {
            "<path>"
        } else {
            bare
        };
        format!("{replaced}{space}")
    });
    let clean: String = words.collect();
    let clean = clean.trim();
    match clean.char_indices().nth(MESSAGE) {
        Some((at, _)) => format!("{}…", &clean[..at]),
        None => clean.to_string(),
    }
}

/// Today, as 2026-12-27, in UTC.
pub fn today() -> String {
    glib::DateTime::now_utc().and_then(|now| now.format("%F")).map(String::from).unwrap_or_default()
}

/// Notes a panic of this program in a file in `folder`, before Rust's own hook says it. `process`
/// is the program's file name.
pub fn watch(folder: PathBuf, version: &'static str, process: &'static str) {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column())).unwrap_or_default();
        let report = Report::panic(version, process, &place, info.payload_as_str().unwrap_or_default(), &today());
        let name = format!("panic-{}.json", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        let _ = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join(name), serde_json::to_vec(&report).unwrap_or_default()));
        before(info);
    }));
}

/// The panics noted in `folder` that were not reported yet, the oldest first and at most `most`:
/// their files, to delete once they are sent or refused, and what they say.
pub fn panics(folder: &Path, most: usize) -> (Vec<PathBuf>, Vec<Report>) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("panic-")))
        .collect();
    files.sort();
    files.truncate(most);
    let reports = files.iter().filter_map(|path| serde_json::from_slice(&std::fs::read(path).ok()?).ok()).collect();
    (files, reports)
}

/// When a noted panic happened, in microseconds since 1970: its file is named after that.
pub fn panic_time(file: &Path) -> Option<u64> {
    let name = file.file_name()?.to_str()?;
    Some(name.strip_prefix("panic-")?.strip_suffix(".json")?.parse::<u128>().ok()? as u64 / 1000)
}

// ---- Linux ----

/// A crash as systemd's core dump service records it in the journal. Only what is named here is
/// ever read of an entry: not the command line, the environment or the dump itself.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Dump {
    /// When, in microseconds since 1970. Tells the entries apart, and only grows.
    pub time: u64,
    pub date: String,
    /// The program that crashed, by its file name.
    pub process: String,
    /// Where the program is and in which group of processes it ran: to tell ours from others
    /// with the same name. Never sent.
    pub path: String,
    pub group: String,
    /// The signal that ended it, as SIGSEGV.
    pub signal: String,
    /// The calls the crashing thread was in, the innermost first: the file and the place in it.
    pub frames: Vec<(String, String)>,
}

/// The fields of a journal entry that `dump` reads, for asking the journal for these alone.
pub const DUMP_FIELDS: &str = "MESSAGE,COREDUMP_EXE,COREDUMP_COMM,COREDUMP_CGROUP,COREDUMP_SIGNAL,COREDUMP_SIGNAL_NAME,COREDUMP_TIMESTAMP";
/// What marks an entry of the journal as a core dump.
pub const DUMP_MESSAGE: &str = "fc2e22bc6ee647b6b90729ab34a250b1";

/// Reads a crash from an entry of the journal as `journalctl -o json` writes it, if it is one.
pub fn dump(entry: &serde_json::Value) -> Option<Dump> {
    let text = |name: &str| entry[name].as_str().unwrap_or_default();
    let time: u64 = text("COREDUMP_TIMESTAMP").parse().ok()?;
    let path = text("COREDUMP_EXE");
    let process = path.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(text("COREDUMP_COMM"));
    if process.is_empty() {
        return None;
    }
    let signal = Some(text("COREDUMP_SIGNAL_NAME")).filter(|name| !name.is_empty()).map_or_else(|| text("COREDUMP_SIGNAL").to_string(), String::from);
    let date = glib::DateTime::from_unix_utc((time / 1_000_000) as i64).and_then(|at| at.format("%F")).map(String::from).unwrap_or_default();
    Some(Dump { time, date, process: process.into(), path: path.into(), group: text("COREDUMP_CGROUP").into(), signal, frames: frames(text("MESSAGE")) })
}

/// The calls of the thread that crashed, which the entry's text lists first: lines such as
/// `#0  0x00007f8e2c4a15cc __pthread_kill_implementation (libc.so.6 + 0x8e5cc)`. Only the file's
/// name and the place in it are kept. Nothing where the service could not read the dump.
fn frames(message: &str) -> Vec<(String, String)> {
    const MOST: usize = 12;
    let trace = message.split("Stack trace of thread").nth(1).unwrap_or_default();
    let lines = trace.lines().skip(1).map(str::trim).take_while(|line| line.starts_with('#'));
    let frame = |line: &str| {
        let (module, offset) = line.rsplit_once('(')?.1.strip_suffix(')')?.rsplit_once(" + ")?;
        let module = Some(module.trim()).filter(|module| *module != "n/a")?.rsplit('/').next()?;
        (!module.is_empty() && offset.starts_with("0x")).then(|| (module.to_string(), offset.to_string()))
    };
    lines.filter_map(frame).take(MOST).collect()
}

impl Dump {
    /// Whether the program that crashed is ours: the browser itself, or one of the engine's
    /// processes in the browser's own group, which the desktop names after `app_id`. Another
    /// browser with the same engine has its processes in a group of its own.
    pub fn is_ours(&self, exe: &str, app_id: &str) -> bool {
        (!exe.is_empty() && self.path == exe) || (!app_id.is_empty() && self.group.contains(app_id))
    }

    /// Whether this is how a panic that was noted at `panic` (in microseconds since 1970) ended:
    /// the program stops itself right after one, which the system records as a crash of its own.
    pub fn follows(&self, panic: u64, exe: &str) -> bool {
        // The journal's times are whole seconds.
        self.path == exe && self.signal == "SIGABRT" && self.time + 1_000_000 >= panic && self.time < panic + 10_000_000
    }
}

impl Report {
    /// The version is left for `on` to fill in, unless the crash is known to be of another.
    pub fn dump(dump: &Dump) -> Self {
        // Where the program was before it got to ending itself, which is always in the same place.
        let ending = |module: &str| module.starts_with("libc.so") || module.starts_with("ld-linux") || module.starts_with("libpthread");
        let at = dump.frames.iter().find(|frame| !ending(&frame.0)).or(dump.frames.first()).cloned().unwrap_or_default();
        let calls: Vec<String> = dump.frames.iter().map(|(module, offset)| format!("{module}+{}", offset.trim_start_matches("0x"))).collect();
        Self {
            process: dump.process.clone(),
            kind: "crash".into(),
            code: dump.signal.clone(),
            module: at.0,
            offset: at.1,
            panic: calls.join(" "),
            date: dump.date.clone(),
            ..Default::default()
        }
    }
}

/// A crash as Windows records it in its Application log: "Application Error", event 1000.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Fault {
    /// The event's number in the log, which only grows.
    pub record: u64,
    pub date: String,
    pub process: String,
    /// Where the program is: to tell ours from others with the same name. Never sent.
    pub path: String,
    pub module: String,
    pub module_version: String,
    pub code: String,
    pub offset: String,
}

impl Fault {
    /// Whether the program that crashed is in this folder or one below it.
    pub fn in_folder(&self, folder: &str) -> bool {
        let alike = |path: &str| path.replace('/', "\\").to_lowercase();
        let folder = alike(folder);
        let folder = folder.trim_end_matches('\\');
        !folder.is_empty() && alike(&self.path).strip_prefix(folder).is_some_and(|rest| rest.starts_with('\\'))
    }
}

/// The names of the event's values, in their order: older Windows writes them without names.
const FIELDS: [&str; 12] = [
    "AppName",
    "AppVersion",
    "AppTimeStamp",
    "ModuleName",
    "ModuleVersion",
    "ModuleTimeStamp",
    "ExceptionCode",
    "FaultingOffset",
    "ProcessId",
    "ProcessCreationTime",
    "AppPath",
    "ModulePath",
];

/// Reads a crash from the XML Windows gives for an event, if it is one.
pub fn fault(xml: &str) -> Option<Fault> {
    let between = |start: &str, end: &str| -> Option<&str> {
        let from = xml.find(start)? + start.len();
        Some(&xml[from..from + xml[from..].find(end)?])
    };
    let id = between("<EventID", "</EventID>")?;
    if id.rsplit('>').next()?.trim() != "1000" {
        return None;
    }
    let record = between("<EventRecordID>", "</EventRecordID>")?.trim().parse().ok()?;
    let time = between("<TimeCreated SystemTime=", "/>")?.trim_matches(['\'', '"', ' ']);
    let date = time.get(..10).unwrap_or_default().to_string();
    let data = between("<EventData>", "</EventData>").unwrap_or_default();
    let mut values = Vec::new();
    for (n, piece) in data.split("<Data").skip(1).enumerate() {
        let (head, rest) = piece.split_once('>')?;
        let name = head.split_once("Name=").map(|(_, name)| name.trim_matches(['\'', '"', ' ', '/'])).unwrap_or(FIELDS.get(n).copied().unwrap_or_default());
        let value = if head.ends_with('/') { "" } else { rest.split("</Data").next().unwrap_or_default() };
        values.push((name.to_string(), unescape(value)));
    }
    let get = |name: &str| values.iter().find(|(n, _)| n == name).map(|(_, v)| v.trim().to_string()).unwrap_or_default();
    let process = get("AppName");
    if process.is_empty() {
        return None;
    }
    Some(Fault {
        record,
        date,
        process,
        path: get("AppPath"),
        module: get("ModuleName"),
        module_version: get("ModuleVersion"),
        code: hex(&get("ExceptionCode"), 8),
        offset: hex(&get("FaultingOffset"), 1),
    })
}

/// "c0000005" or "0x00000000000a1b2c" as "0xc0000005" and "0xa1b2c": with at least `digits` digits.
fn hex(text: &str, digits: usize) -> String {
    let digits_only = text.trim().trim_start_matches("0x").trim_start_matches("0X").to_lowercase();
    if digits_only.is_empty() || !digits_only.chars().all(|c| c.is_ascii_hexdigit()) {
        return text.trim().to_string();
    }
    let short = digits_only.trim_start_matches('0');
    format!("0x{short:0>digits$}")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Windows 10 renders an event of a crash of WebKit's page process.
    const EVENT: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System>\
        <Provider Name='Application Error' Guid='{a0e9b465-b939-57d7-b27d-95d8e925ff57}'/><EventID Qualifiers='0'>1000</EventID>\
        <Version>0</Version><Level>2</Level><Task>100</Task><Opcode>0</Opcode><Keywords>0x80000000000000</Keywords>\
        <TimeCreated SystemTime='2026-12-27T00:05:12.4469213Z'/><EventRecordID>48211</EventRecordID><Correlation/>\
        <Execution ProcessID='0' ThreadID='0'/><Channel>Application</Channel><Computer>LAPTOP-JANE</Computer><Security/></System>\
        <EventData><Data Name='AppName'>WebKitWebProcess.exe</Data><Data Name='AppVersion'>0.0.0.0</Data>\
        <Data Name='AppTimeStamp'>676d5b8e</Data><Data Name='ModuleName'>WebKit2.dll</Data><Data Name='ModuleVersion'>0.0.0.0</Data>\
        <Data Name='ModuleTimeStamp'>676d5b8a</Data><Data Name='ExceptionCode'>c0000005</Data><Data Name='FaultingOffset'>00000000013a4f2c</Data>\
        <Data Name='ProcessId'>0x2f54</Data><Data Name='ProcessCreationTime'>0x1db57d9ab1c2e3f</Data>\
        <Data Name='AppPath'>C:\\Users\\Jane Doe\\AppData\\Local\\Programs\\R3DBrowser\\webkit\\WebKitWebProcess.exe</Data>\
        <Data Name='ModulePath'>C:\\Users\\Jane Doe\\AppData\\Local\\Programs\\R3DBrowser\\webkit\\WebKit2.dll</Data>\
        <Data Name='IntegratorReportId'>8c1b3a52-7d4e-4f0a-9b51-3e2d1c0f9a87</Data><Data Name='PackageFullName'></Data>\
        <Data Name='PackageRelativeAppId'/></EventData></Event>";

    #[test]
    fn windows_record_of_a_crash_is_read() {
        let fault = fault(EVENT).unwrap();
        assert_eq!(
            fault,
            Fault {
                record: 48211,
                date: "2026-12-27".into(),
                process: "WebKitWebProcess.exe".into(),
                path: "C:\\Users\\Jane Doe\\AppData\\Local\\Programs\\R3DBrowser\\webkit\\WebKitWebProcess.exe".into(),
                module: "WebKit2.dll".into(),
                module_version: "0.0.0.0".into(),
                code: "0xc0000005".into(),
                offset: "0x13a4f2c".into(),
            }
        );
        assert!(fault.in_folder("C:\\Users\\Jane Doe\\AppData\\Local\\Programs\\R3DBrowser"));
        assert!(fault.in_folder("c:\\users\\jane doe\\appdata\\local\\programs\\r3dbrowser\\"), "Windows does not mind the case");
        assert!(fault.in_folder("C:/Users/Jane Doe/AppData/Local/Programs/R3DBrowser/webkit"), "nor which slash");
        assert!(!fault.in_folder("C:\\Users\\Jane Doe\\AppData\\Local\\Programs\\R3DBrowser2"));
        assert!(!fault.in_folder(""));

        // Older Windows names no values: they come in their order.
        let unnamed = EVENT.split("<Data Name='").fold(String::new(), |mut all, piece| {
            if all.is_empty() {
                all.push_str(piece);
            } else {
                all.push_str("<Data>");
                all.push_str(piece.split_once("'>").map_or(piece, |(_, rest)| rest));
            }
            all
        });
        let old = super::fault(&unnamed.replace("<Data>PackageRelativeAppId'/>", "")).unwrap();
        assert_eq!((old.process.as_str(), old.code.as_str(), old.offset.as_str()), ("WebKitWebProcess.exe", "0xc0000005", "0x13a4f2c"));

        // Other events, and ones that are not whole, are none.
        assert_eq!(super::fault(&EVENT.replace(">1000<", ">1001<")), None);
        assert_eq!(super::fault(&EVENT.replace("<EventRecordID>48211", "<EventRecordID>x")), None);
        assert_eq!(super::fault("<Event/>"), None);
    }

    #[test]
    fn a_report_holds_nothing_of_the_computer_but_what_it_is() {
        let system = System {
            version: "0.2.1".into(),
            platform: "windows".into(),
            os: "Windows 10 Home 22H2 (19045.5247)".into(),
            engine: "webkit-own-331445-3".into(),
            graphics: vec!["Intel(R) UHD Graphics 31.0.101.2111".into()],
        };
        let report = Report::crash(&fault(EVENT).unwrap()).on(&system);
        let sent = serde_json::to_string(&report).unwrap();
        for private in ["Jane", "LAPTOP", "Users", "8c1b3a52", "0x2f54"] {
            assert!(!sent.contains(private), "{private} in {sent}");
        }
        assert_eq!((report.module.as_str(), report.date.as_str(), report.kind.as_str()), ("WebKit2.dll", "2026-12-27", "crash"));
        assert_eq!((report.version.as_str(), report.os.as_str()), ("0.2.1", "Windows 10 Home 22H2 (19045.5247)"));

        let message = "could not open C:\\Users\\Jane Doe\\x.txt for https://bank.test/a?b=1 (jane@mail.test): Os { code: 2 }";
        let report = Report::panic("0.2.0", "R3DBrowser.exe", "src/tab.rs:120:5", message, "2026-12-27").on(&system);
        assert_eq!(report.version, "0.2.0", "the version that panicked, not the one that sends");
        assert_eq!(report.panic, "src/tab.rs:120:5: could not open <path> <path> for <address> <email> Os { code: 2 }");
    }

    #[test]
    fn a_long_message_is_cut() {
        let long = "é".repeat(MESSAGE + 50);
        let cut = scrub(&long);
        assert_eq!(cut.chars().count(), MESSAGE + 1);
        assert!(cut.ends_with('…'));
        assert_eq!(scrub("  short  "), "short");
        assert_eq!(today().len(), 10);
    }

    #[test]
    fn a_core_dump_in_the_journal_is_read() {
        let message = "Process 4242 (WebKitWebProcess) of user 1000 dumped core.\n\nModule libfoo.so from rpm foo-1.2\n\
            Stack trace of thread 4242:\n\
            #0  0x00007f8e2c4a15cc __pthread_kill_implementation (libc.so.6 + 0x8e5cc)\n\
            #1  0x00007f8e2c44ad02 raise (libc.so.6 + 0x37d02)\n\
            #2  0x00007f8e31a2b3c4 _ZN7WebCore4Page4drawEv (/usr/lib/libwebkitgtk-6.0.so.4 + 0x1a2b3c4)\n\
            #3  0x0000000000000000 n/a (n/a + 0x0)\n\
            #4  0x000055d0c0de1234 main (WebKitWebProcess + 0x1234)\n\n\
            Stack trace of thread 4243:\n#0  0x00007f8e2c4a0000 poll (libc.so.6 + 0x1000)\nELF object binary architecture: AMD x86-64";
        let group = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-com.r3dwolfie.r3dbrowser-77.scope";
        let entry = serde_json::json!({
            "MESSAGE": message, "COREDUMP_EXE": "/usr/lib/webkitgtk-6.0/WebKitWebProcess", "COREDUMP_COMM": "WebKitWebProces", "COREDUMP_CGROUP": group,
            "COREDUMP_SIGNAL": "6", "COREDUMP_SIGNAL_NAME": "SIGABRT", "COREDUMP_TIMESTAMP": "1798329600000000", "COREDUMP_CMDLINE": "never read",
        });
        let dump = dump(&entry).unwrap();
        assert_eq!((dump.process.as_str(), dump.signal.as_str(), dump.date.as_str(), dump.time), ("WebKitWebProcess", "SIGABRT", "2026-12-27", 1798329600000000));
        assert_eq!(dump.frames.len(), 4, "the crashing thread's calls that are in a file: {:?}", dump.frames);
        assert!(dump.is_ours("/usr/bin/R3DBrowser", "com.r3dwolfie.r3dbrowser") && !dump.is_ours("/usr/bin/R3DBrowser", "org.gnome.Epiphany"));
        assert!(!dump.follows(1798329599000000, "/usr/bin/R3DBrowser"), "a page's process is not the browser");

        let report = Report::dump(&dump);
        assert_eq!((report.kind.as_str(), report.code.as_str(), report.module.as_str(), report.offset.as_str()), ("crash", "SIGABRT", "libwebkitgtk-6.0.so.4", "0x1a2b3c4"));
        assert_eq!(report.panic, "libc.so.6+8e5cc libc.so.6+37d02 libwebkitgtk-6.0.so.4+1a2b3c4 WebKitWebProcess+1234");
        let sent = serde_json::to_string(&report).unwrap();
        assert!(!sent.contains("user") && !sent.contains("/usr") && !sent.contains("never read") && !sent.contains("4242"), "{sent}");

        // The browser's own end after a panic is that panic, not one more crash.
        let own = Dump { path: "/usr/bin/R3DBrowser".into(), signal: "SIGABRT".into(), time: 5_000_000, ..Default::default() };
        assert!(own.follows(4_000_000, "/usr/bin/R3DBrowser") && own.follows(5_900_000, "/usr/bin/R3DBrowser"));
        assert!(!own.follows(7_000_000, "/usr/bin/R3DBrowser") && !own.follows(4_000_000, "/opt/other"));
        assert!(own.is_ours("/usr/bin/R3DBrowser", "com.r3dwolfie.r3dbrowser"), "started from a terminal, in no group of its own");

        // Without a trace, and with a number for the signal: still a crash of a known program.
        let bare = super::dump(&serde_json::json!({"COREDUMP_COMM": "R3DBrowser", "COREDUMP_SIGNAL": "11", "COREDUMP_TIMESTAMP": "1798329600000000", "MESSAGE": null})).unwrap();
        assert_eq!((bare.process.as_str(), bare.signal.as_str(), bare.frames.len()), ("R3DBrowser", "11", 0));
        assert_eq!(Report::dump(&bare).module, "");
        assert!(super::dump(&serde_json::json!({"MESSAGE": "Started Session 3."})).is_none());
    }

    #[test]
    fn noted_panics_are_found_oldest_first() {
        let dir = crate::testing::tempdir().unwrap();
        for (name, place) in [("panic-2000000.json", "b.rs:2:2"), ("panic-1000000.json", "a.rs:1:1"), ("last-seen", ""), ("panic-3000000.json", "c.rs:3:3")] {
            let report = Report::panic("0.4.0", "R3DBrowser", place, "it broke", "2026-12-27");
            std::fs::write(dir.path().join(name), serde_json::to_vec(&report).unwrap()).unwrap();
        }
        let (files, reports) = panics(dir.path(), 2);
        assert_eq!(reports.iter().map(|report| report.panic.as_str()).collect::<Vec<_>>(), ["a.rs:1:1: it broke", "b.rs:2:2: it broke"]);
        assert_eq!(files.iter().map(|file| panic_time(file)).collect::<Vec<_>>(), [Some(1000), Some(2000)]);
        assert!(panics(&dir.path().join("none"), 5).1.is_empty());
    }
}
