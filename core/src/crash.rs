//! Crash reports: what one holds, cleaned of anything personal, and how Windows' own record of a
//! crash is read. Finding crashes, asking whether to send, and sending are each version's own.
//!
//! A report says which version crashed, on which system and graphics card, in which of its
//! processes, and where: the file and the place in it. Never a page, a path, or anything typed.
use serde::{Deserialize, Serialize};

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
}
