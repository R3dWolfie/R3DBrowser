//! The browser that an agent has for itself, `R3DBrowser --mcp --headless`. On Linux it runs on a
//! private virtual display. Windows has desktops: a program's windows are on the one it was started
//! on, and one is shown at a time. The adapter makes one that is never shown and starts the browser
//! there. So all of it goes as in a window that somebody looks at (the page is laid out, its timers
//! run, it can be photographed), but nothing appears on the screen or in the taskbar, not for a
//! moment and whatever window the browser opens, and the keyboard stays where it is.
//!
//! The profile is a folder of its own that goes with it. The browser reads its input, which only the
//! adapter holds: when that closes, because the adapter ends or is ended, the browser ends too.
use super::pipe;
use anyhow::{Context, Result, anyhow, bail, ensure};
use r3dbrowser_core::agent::{DISABLED, own_settings};
use r3dbrowser_core::settings::Settings;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree, SetHandleInformation, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_WINDOW_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, GetSecurityDescriptorSacl, LABEL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CREATEWINDOW, DESKTOP_ENUMERATE, DESKTOP_READ_CONTROL, DESKTOP_READOBJECTS, DESKTOP_WRITE_DAC, DESKTOP_WRITE_OWNER, GetProcessWindowStation,
    GetThreadDesktop, GetUserObjectInformationW, HDESK, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, GetCurrentThreadId, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};

/// Set for the browser that is started here, as on Linux.
const INSTANCE: &str = "R3D_MCP_INSTANCE";
/// How long it may take until it answers. It starts with an empty profile, on any computer.
const TO_START: Duration = Duration::from_secs(30);
/// How long it may take for an answer. It gives up a call by itself before that, if it is well.
const TO_ANSWER: Duration = Duration::from_secs(40);
/// How the folders with the profiles begin, among those for passing things.
const PROFILE: &str = "r3dbrowser-headless-";
/// The file in such a folder that the adapter holds open for as long as it needs the folder.
const HELD: &str = "in-use";
/// The file in a profile that says why the browser did not start.
const WHY: &str = "why.txt";

// ---- In the browser ----

/// Whether this browser is one that an agent has for itself.
pub fn headless() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    *KNOWN.get_or_init(|| std::env::var_os(INSTANCE).is_some())
}

/// Ends this browser once the adapter that started it is gone, however that came about. At once
/// and with no farewell: nothing of its profile is kept, and WebKit's processes end with this one.
pub fn watch_parent() {
    // WebKit's processes have no business with either.
    pipe::keep_to_ourselves(&io::stdin());
    pipe::keep_to_ourselves(&io::stderr());
    std::thread::spawn(|| {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        // SAFETY: ends this process.
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    });
}

/// Notes for the adapter why this browser cannot start.
pub fn failed(why: &str) {
    eprintln!("{why}");
    let _ = std::fs::write(crate::data_dir().join(WHY), why);
}

// ---- In the adapter ----

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn failure(what: &str) -> anyhow::Error {
    anyhow!("{what}: {}", io::Error::last_os_error())
}

/// Tells one profile and one desktop from all others.
fn unique() -> String {
    format!("{}-{:x}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos())
}

/// A desktop of Windows that is never shown. It is there for as long as this or a program on it is.
struct Desktop {
    handle: HDESK,
    /// The window station it is in and its own name, as a program is started on it.
    name: Vec<u16>,
}

impl Desktop {
    fn new() -> Result<Self> {
        let name = format!("r3dbrowser-agent-{}", unique());
        // SAFETY: the names end in a zero. `rights` points into `descriptor`, which is freed when both
        // are done with, and the attributes are there as long as the call.
        let handle = unsafe {
            // Whoever may use the desktop that the user sees may use this one: the processes of pages are
            // in a container, and Windows starts none on a desktop that does not let the container in.
            let (mut rights, mut descriptor) = (null_mut(), null_mut());
            let code = GetSecurityInfo(GetThreadDesktop(GetCurrentThreadId()), SE_WINDOW_OBJECT, DACL_SECURITY_INFORMATION, null_mut(), null_mut(), &mut rights, null_mut(), &mut descriptor);
            ensure!(code == ERROR_SUCCESS, "Windows does not say who may use a desktop: {}", io::Error::from_raw_os_error(code as i32));
            let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
            let access = DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_ENUMERATE | DESKTOP_READ_CONTROL | DESKTOP_WRITE_DAC | DESKTOP_WRITE_OWNER;
            let made = CreateDesktopW(wide(&name).as_ptr(), null(), null(), 0, access, &attributes);
            let why = failure("Windows makes no desktop");
            LocalFree(descriptor as HLOCAL);
            ensure!(!made.is_null(), why);
            made
        };
        let mut desktop = Self { handle, name: Vec::new() };
        desktop.let_in_low_integrity()?;
        desktop.name = wide(OsString::from_wide(&station()?).to_string_lossy().into_owned() + "\\" + &name);
        Ok(desktop)
    }

    /// A process in a container is of low integrity, and Windows keeps those from anything that is not
    /// marked for them, as it marks the desktop that the user sees.
    fn let_in_low_integrity(&self) -> Result<()> {
        let mut descriptor = null_mut();
        // SAFETY: the text ends in a zero. `label` points into `descriptor`, which is freed after its use.
        unsafe {
            let made = ConvertStringSecurityDescriptorToSecurityDescriptorW(wide("S:(ML;;NW;;;LW)").as_ptr(), SDDL_REVISION_1, &mut descriptor, null_mut());
            ensure!(made != 0, failure("Windows does not take the mark for a desktop"));
            let (mut there, mut label, mut default) = (0, null_mut(), 0);
            GetSecurityDescriptorSacl(descriptor, &mut there, &mut label, &mut default);
            let code = SetSecurityInfo(self.handle, SE_WINDOW_OBJECT, LABEL_SECURITY_INFORMATION, null_mut(), null_mut(), null(), label);
            LocalFree(descriptor as HLOCAL);
            ensure!(code == ERROR_SUCCESS, "Windows does not mark the desktop: {}", io::Error::from_raw_os_error(code as i32));
        }
        Ok(())
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: ours, and not used after this.
        unsafe { CloseDesktop(self.handle) };
    }
}

/// The name of the window station this process is in, without a zero at its end.
fn station() -> Result<Vec<u16>> {
    let mut name = vec![0u16; 256];
    let mut length = 0;
    // SAFETY: the length is that of `name`, in bytes.
    let told = unsafe { GetUserObjectInformationW(GetProcessWindowStation(), UOI_NAME, name.as_mut_ptr().cast(), (name.len() * 2) as u32, &mut length) };
    ensure!(told != 0, failure("Windows does not name the window station"));
    name.truncate(name.iter().position(|unit| *unit == 0).unwrap_or(name.len()));
    Ok(name)
}

/// The folder of one browser: its profile, and what it downloads.
struct Profile {
    folder: PathBuf,
    /// Nobody else can open this file while it is open here, so nobody takes the folder for left behind.
    held: Option<File>,
}

impl Profile {
    fn new(within: &Path) -> Result<Self> {
        let folder = within.join(format!("{PROFILE}{}", unique()));
        std::fs::create_dir(&folder).with_context(|| folder.display().to_string())?;
        let held = OpenOptions::new().write(true).create_new(true).share_mode(0).open(folder.join(HELD))?;
        Ok(Self { folder, held: Some(held) })
    }

    fn data(&self) -> PathBuf {
        self.folder.join("data")
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        drop(self.held.take());
        // WebKit's processes need a moment to end after the browser, and nothing goes that they have open.
        let until = Instant::now() + Duration::from_secs(5);
        while std::fs::remove_dir_all(&self.folder).is_err() && self.folder.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Clears away the profiles of adapters that were ended and could not do it.
fn sweep(within: &Path) {
    for entry in std::fs::read_dir(within).into_iter().flatten().flatten() {
        let folder = entry.path();
        if !entry.file_name().to_string_lossy().starts_with(PROFILE) || !folder.is_dir() {
            continue;
        }
        let left = match File::open(folder.join(HELD)) {
            Ok(_) => true,
            // It is just being made, or the last attempt to clear it away did not get to its end.
            Err(why) if why.kind() == io::ErrorKind::NotFound => {
                entry.metadata().and_then(|about| about.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Duration::from_secs(3600)))
            }
            Err(_) => false, // It is in use.
        };
        if left {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// Has a program that is started from now on get this handle.
fn hand_on(handle: &impl AsRawHandle) -> Result<()> {
    // SAFETY: a plain call for a handle that is open.
    ensure!(unsafe { SetHandleInformation(handle.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } != 0, failure("A handle cannot be handed on"));
    Ok(())
}

/// A browser that was started for this adapter. Dropping it ends the browser and removes its profile.
pub struct Instance {
    /// What the browser reads. It ends when this closes.
    input: Option<io::PipeWriter>,
    process: OwnedHandle,
    profile: Profile,
    _desktop: Desktop,
}

impl Instance {
    fn new(within: &Path) -> Result<Self> {
        let profile = Profile::new(within)?;
        let data = profile.data();
        std::fs::create_dir(&data)?;
        own_settings(&profile.folder.join("downloads")).save(&data.join("settings.json"))?;
        let desktop = Desktop::new()?;

        // It must not hold on to what the adapter's client reads and writes. What it has to say goes where
        // the adapter's own complaints go.
        pipe::keep_to_ourselves(&io::stdin());
        pipe::keep_to_ourselves(&io::stdout());
        pipe::keep_to_ourselves(&io::stderr());
        let (read, input) = io::pipe()?;
        let nothing = OpenOptions::new().write(true).open("NUL")?;
        let complaints = io::stderr().as_raw_handle();
        // SAFETY: a handle of this process, which stays its own: the copy is what is handed on.
        let complaints = if complaints.is_null() { None } else { unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(complaints) }.try_clone_to_owned().ok() };
        hand_on(&read)?;
        hand_on(&nothing)?;
        if let Some(complaints) = &complaints {
            hand_on(complaints)?;
        }

        // SAFETY: Windows keeps the environment behind a lock of its own.
        unsafe {
            std::env::set_var(INSTANCE, "1");
            std::env::set_var("R3DBROWSER_DATA", &data);
            std::env::set_var("GSK_RENDERER", "cairo"); // The window around the page is drawn for nobody.
            std::env::set_var("GTK_A11Y", "none");
        }
        let program = std::env::current_exe()?;
        let mut command: Vec<u16> = [b'"' as u16].into_iter().chain(program.as_os_str().encode_wide()).chain([b'"' as u16, 0]).collect();
        let mut place = desktop.name.clone();
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: place.as_mut_ptr(),
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: read.as_raw_handle(),
            hStdOutput: nothing.as_raw_handle(),
            hStdError: complaints.as_ref().map_or(nothing.as_raw_handle(), AsRawHandle::as_raw_handle),
            ..Default::default()
        };
        // Not std's own way to start a program: that one knows no desktops.
        // SAFETY: every text ends in a zero, and all of it is there until the call returns.
        let process = unsafe {
            let mut made: PROCESS_INFORMATION = std::mem::zeroed();
            // In its own folder, or it would keep the one the client works in from being moved or deleted.
            let started = CreateProcessW(wide(&program).as_ptr(), command.as_mut_ptr(), null(), null(), 1, 0, null(), wide(&profile.folder).as_ptr(), &startup, &mut made);
            ensure!(started != 0, failure("Could not start R3DBrowser"));
            drop(OwnedHandle::from_raw_handle(made.hThread));
            OwnedHandle::from_raw_handle(made.hProcess)
        };
        Ok(Self { input: Some(input), process, profile, _desktop: desktop })
    }

    /// Whether it has ended, or does within this time.
    fn ends_within(&self, time: Duration) -> bool {
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), time.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    /// Ends it if what this gives is still there after `TO_ANSWER`: nobody sees that it hangs, and the
    /// adapter would wait for ever. The call then fails, and the next one starts another browser.
    pub fn answers_in_time(&self) -> Option<mpsc::Sender<()>> {
        let process = self.process.try_clone().ok()?;
        let (answered, waiting) = mpsc::channel();
        std::thread::spawn(move || {
            if waiting.recv_timeout(TO_ANSWER) == Err(mpsc::RecvTimeoutError::Timeout) {
                // SAFETY: a process that this one started.
                unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            }
        });
        Some(answered)
    }

    /// Waits until it lets the adapter in.
    fn reach(&self) -> Result<File> {
        let data = self.profile.data();
        let until = Instant::now() + TO_START;
        loop {
            if let Some(pipe) = pipe::reach(&data)? {
                return Ok(pipe);
            }
            let ended = self.ends_within(Duration::from_millis(100));
            if ended || Instant::now() > until {
                let why = std::fs::read_to_string(data.join(WHY)).unwrap_or_default();
                bail!("Headless startup failed. {}", if !why.is_empty() { &why } else if ended { "The browser ended at once." } else { "The browser did not answer in time." });
            }
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        drop(self.input.take());
        if !self.ends_within(Duration::from_secs(5)) {
            // SAFETY: a process that this one started.
            unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
            self.ends_within(Duration::from_secs(2));
        }
    }
}

/// Starts a browser for this adapter alone, if the user of the one with this data folder allows
/// agents. Nothing else of that profile is looked at.
pub fn start(data: &Path) -> Result<(File, Option<Instance>)> {
    ensure!(Settings::load(&data.join("settings.json")).agent_control, "{DISABLED}");
    let within = std::env::temp_dir();
    sweep(&within);
    let instance = Instance::new(&within)?;
    Ok((instance.reach()?, Some(instance)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::System::StationsAndDesktops::{OpenDesktopW, OpenInputDesktop};

    /// Who may use a desktop, and its mark, as Windows writes them.
    fn rights(desktop: HDESK, what: u32) -> String {
        let (mut descriptor, mut text) = (null_mut(), null_mut());
        unsafe {
            let code = GetSecurityInfo(desktop, SE_WINDOW_OBJECT, what, null_mut(), null_mut(), null_mut(), null_mut(), &mut descriptor);
            assert_eq!(code, ERROR_SUCCESS);
            assert_ne!(ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, SDDL_REVISION_1, what, &mut text, null_mut()), 0);
            let length = (0..).take_while(|&at| *text.add(at) != 0).count();
            let found = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text as HLOCAL);
            LocalFree(descriptor as HLOCAL);
            found
        }
    }

    /// Needs no window. What starts on it is tried by tests/mcp.rs.
    #[test]
    fn a_desktop_is_made_that_nobody_sees_and_pages_may_use() {
        let desktop = Desktop::new().unwrap();
        let place = String::from_utf16_lossy(&desktop.name[..desktop.name.len() - 1]);
        let name = place.split_once('\\').expect("the window station, and the desktop").1.to_string();
        let shown = rights(unsafe { GetThreadDesktop(GetCurrentThreadId()) }, DACL_SECURITY_INFORMATION);
        println!("{place}: {shown} {}", rights(desktop.handle, LABEL_SECURITY_INFORMATION));
        // What may be done and by whom, without how the entry came to be there.
        let entries = |list: &str| {
            let fields = |entry: &str| entry.trim_end_matches(')').split(';').map(String::from).collect::<Vec<_>>();
            list.split('(').skip(1).map(fields).map(|fields| (fields[0].clone(), fields[2].clone(), fields[5].clone())).collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(entries(&rights(desktop.handle, DACL_SECURITY_INFORMATION)), entries(&shown), "the same may use it as the one that is shown");
        assert!(rights(desktop.handle, LABEL_SECURITY_INFORMATION).contains(";;;LW)"));
        let open = || unsafe { OpenDesktopW(wide(&name).as_ptr(), 0, 0, DESKTOP_READOBJECTS) };
        let again = open();
        assert!(!again.is_null(), "a program finds it by its name");
        unsafe {
            CloseDesktop(again);
            // The one the user sees is still the one from before.
            let input = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
            if !input.is_null() {
                let mut now = vec![0u16; 256];
                GetUserObjectInformationW(input, UOI_NAME, now.as_mut_ptr().cast(), 512, &mut 0);
                assert!(!String::from_utf16_lossy(&now).starts_with(&name));
                CloseDesktop(input);
            }
        }
        drop(desktop);
        assert!(open().is_null(), "it goes with its last user");
    }

    #[test]
    fn profiles_go_with_their_adapters_and_what_is_left_behind_goes_later() {
        let within = tempfile::tempdir().unwrap();
        let there = |name: &Path| name.exists();
        let mine = Profile::new(within.path()).unwrap();
        std::fs::create_dir_all(mine.data().join("webkit")).unwrap();
        // One whose adapter was ended, one that is just being made, and something of another program.
        let (left, young, other) = (within.path().join(format!("{PROFILE}1")), within.path().join(format!("{PROFILE}2")), within.path().join("other"));
        for folder in [&left, &young, &other] {
            std::fs::create_dir_all(folder.join("data")).unwrap();
        }
        std::fs::write(left.join(HELD), "").unwrap();
        std::fs::write(other.join(HELD), "").unwrap();
        sweep(within.path());
        assert!(there(&mine.folder) && there(&young) && there(&other) && !there(&left));
        let folder = mine.folder.clone();
        drop(mine);
        assert!(!there(&folder));
    }

    #[test]
    fn nothing_starts_unless_agents_are_allowed() {
        let data = tempfile::tempdir().unwrap();
        assert_eq!(start(data.path()).err().map(|why| why.to_string()).as_deref(), Some(DISABLED));
        assert!(!headless(), "the tests are no browser of an agent");
    }
}
