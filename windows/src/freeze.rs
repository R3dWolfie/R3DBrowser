//! Notices when the window does not answer any more, and notes where the program is stuck. For
//! Windows that is no crash: it offers to close the program, and nothing is recorded anywhere. The
//! note waits beside those of panics, and is asked about and sent as they are.
use r3dbrowser_core::crash::{self, Report};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, GetThreadContext, RtlLookupFunctionEntry, RtlVirtualUnwind};
use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW};
use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, ResumeThread, SuspendThread};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DefWindowProcW, HWND_MESSAGE, PostMessageW, RegisterClassW, WM_APP, WNDCLASSW};
use windows_sys::w;

/// How often it is looked at, and for how long there may be no answer. Windows itself calls a
/// program frozen after five seconds.
const EVERY: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(5);
/// How long it is watched after that, to say how long it lasted.
const FOLLOWED: Duration = Duration::from_secs(120);
/// At most so many are noted in one run.
const NOTED: usize = 3;
/// Calls in one another, the innermost first.
const DEPTH: usize = 60;
const POLL: Duration = Duration::from_millis(100);
/// `CONTEXT_FULL` of an x64 processor.
const REGISTERS: u32 = 0x0010_000b;

static ANSWERED: AtomicBool = AtomicBool::new(true);

extern "system" fn answer(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_APP {
        ANSWERED.store(true, Ordering::SeqCst);
        return 0;
    }
    // SAFETY: passes on what it was called with.
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Watches the thread that calls this, which has to be one with windows. `after` runs on another
/// thread, when it answers again after a note was made.
pub fn watch(data: &Path, after: impl Fn() + Send + 'static) {
    // SAFETY: the class and its procedure stay, and so does the window, until the program ends.
    let (window, thread) = unsafe {
        let name = w!("R3DBrowser.Answers");
        let class = WNDCLASSW { lpfnWndProc: Some(answer), hInstance: GetModuleHandleW(null()), lpszClassName: name, ..std::mem::zeroed() };
        RegisterClassW(&class);
        let window = CreateWindowExW(0, name, null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), class.hInstance, null());
        let mut thread: HANDLE = null_mut();
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut thread, 0, 0, DUPLICATE_SAME_ACCESS);
        (window as usize, thread as usize)
    };
    if window == 0 || thread == 0 {
        return;
    }
    let folder = data.join("crashes");
    let run = move || {
        let mut noted = 0;
        while noted < NOTED {
            std::thread::sleep(EVERY);
            if answers(window, PATIENCE) {
                continue;
            }
            // SAFETY: the handle is that of the watched thread, which is not this one.
            let first = describe(&unsafe { calls(thread as HANDLE) });
            noted += 1;
            // At once: the user may close the program now, as Windows offers. A longer one is said below.
            let file = folder.join(format!("panic-freeze-{}.json", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()));
            let write = |lasted: &str, calls: &Calls| {
                let report = Report::panic(env!("CARGO_PKG_VERSION"), "R3DBrowser.exe", &format!("frozen in {}", calls.place), &format!("{lasted}, {}", calls.list), &crash::today());
                let _ = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, serde_json::to_vec(&report).unwrap_or_default()));
            };
            write("not over yet", &first);
            // Counted in pauses, not by a clock: a computer that sleeps meanwhile is not frozen.
            let mut waited = PATIENCE;
            while !ANSWERED.load(Ordering::SeqCst) && waited < FOLLOWED {
                std::thread::sleep(POLL);
                waited += POLL;
            }
            if ANSWERED.load(Ordering::SeqCst) {
                write(&format!("for {} s", waited.as_secs()), &first);
                after();
            }
        }
        // SAFETY: nobody uses it any more.
        unsafe { CloseHandle(thread as HANDLE) };
    };
    let _ = std::thread::Builder::new().name("freeze".into()).spawn(run);
}

/// Whether the thread takes a message within this time.
fn answers(window: usize, within: Duration) -> bool {
    ANSWERED.store(false, Ordering::SeqCst);
    // SAFETY: a window that stays. A message that cannot be sent, as the queue is full, is no answer either.
    unsafe { PostMessageW(window as HWND, WM_APP, 0, 0) };
    let mut waited = Duration::ZERO;
    while !ANSWERED.load(Ordering::SeqCst) {
        if waited >= within {
            return false;
        }
        std::thread::sleep(POLL);
        waited += POLL;
    }
    true
}

#[repr(align(16))]
struct Aligned(CONTEXT);

/// Where a thread is, and where all that it was called from goes on.
///
/// # Safety
/// `thread` is another thread of this process, with the right to stop it.
unsafe fn calls(thread: HANDLE) -> Vec<u64> {
    // Everything that needs memory comes before and after: the thread may be stopped while it has
    // the lock of the heap.
    let mut found = Vec::with_capacity(DEPTH);
    unsafe {
        let mut at = Aligned(std::mem::zeroed());
        let context = &mut at.0;
        context.ContextFlags = REGISTERS;
        if SuspendThread(thread) == u32::MAX {
            return found;
        }
        if GetThreadContext(thread, context) != 0 {
            let mut stack: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            VirtualQuery(context.Rsp as *const _, &mut stack, size_of::<MEMORY_BASIC_INFORMATION>());
            let (from, to) = (context.Rsp, stack.BaseAddress as u64 + stack.RegionSize as u64);
            while found.len() < DEPTH && context.Rip != 0 && (from..to.saturating_sub(8)).contains(&context.Rsp) {
                found.push(context.Rip);
                let mut base = 0;
                let function = RtlLookupFunctionEntry(context.Rip, &mut base, null_mut());
                if function.is_null() {
                    // One that calls nothing and keeps nothing: only the way back is on the stack.
                    context.Rip = *(context.Rsp as *const u64);
                    context.Rsp += 8;
                } else {
                    let (mut data, mut frame) = (null_mut(), 0);
                    RtlVirtualUnwind(0, base, context.Rip, function, context, &mut data, &mut frame, null_mut());
                }
            }
        }
        ResumeThread(thread);
    }
    found
}

/// What a report says of them.
struct Calls {
    /// The innermost one in a file of ours, or else the innermost.
    place: String,
    /// All, as "ntdll.dll+1a2b user32.dll+3c4d+5e6f": those in the same file one after the other.
    list: String,
}

fn describe(calls: &[u64]) -> Calls {
    let ours = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|folder| folder.to_string_lossy().to_lowercase())).unwrap_or_default();
    let (mut list, mut last, mut place) = (String::new(), String::new(), None);
    for &call in calls {
        let mut module: HMODULE = null_mut();
        let mut path = [0u16; 512];
        // SAFETY: the buffer is as large as it says. The module stays: it has code that is running.
        let length = unsafe {
            GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, call as *const u16, &mut module);
            if module.is_null() { 0 } else { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) }
        };
        // The file's name only: the folder may hold the user's.
        let path = String::from_utf16_lossy(&path[..length as usize]);
        let name = path.rsplit('\\').next().filter(|name| !name.is_empty()).unwrap_or("?").to_string();
        let offset = call - module as u64;
        if place.is_none() && !ours.is_empty() && path.to_lowercase().starts_with(&ours) {
            place = Some(format!("{name}+{offset:x}"));
        }
        if name == last {
            list += &format!("+{offset:x}");
        } else {
            list += &format!("{}{name}+{offset:x}", if list.is_empty() { "" } else { " " });
            last = name;
        }
    }
    let first = list.split(' ').next().unwrap_or("?").to_string();
    Calls { place: place.unwrap_or(first), list }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use windows_sys::Win32::System::Threading::Sleep;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};

    /// usage: cargo test -- --ignored a_freeze_is_noted   (a quarter of a minute)
    #[test]
    #[ignore]
    fn a_freeze_is_noted() {
        let data = tempfile::tempdir().unwrap();
        let over = Arc::new(AtomicBool::new(false));
        let heard = over.clone();
        watch(data.path(), move || heard.store(true, Ordering::SeqCst));
        let pump = |seconds: u32| {
            for _ in 0..seconds * 20 {
                // SAFETY: plain calls, with a message to write to.
                unsafe {
                    let mut message: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&message);
                    }
                    Sleep(50);
                }
            }
        };
        let notes = || std::fs::read_dir(data.path().join("crashes")).map(|all| all.flatten().map(|entry| std::fs::read_to_string(entry.path()).unwrap()).collect::<Vec<_>>()).unwrap_or_default();
        pump(8);
        assert!(notes().is_empty(), "it answers: {:?}", notes());
        // SAFETY: a plain call.
        unsafe { Sleep(14_000) };
        let early = notes();
        assert!(early.len() == 1 && early[0].contains("not over yet"), "noted while it lasts: {early:?}");
        pump(2);
        let noted = notes();
        println!("{}", noted[0]);
        let report: Report = serde_json::from_str(&noted[0]).unwrap();
        assert!(report.kind == "panic" && report.panic.starts_with("frozen in ") && report.panic.contains(": for "), "{}", report.panic);
        assert!(report.panic.to_lowercase().contains("ntdll.dll+") && report.panic.contains("R3DBrowser"), "{}", report.panic);
        assert!(!report.panic.contains('\\') && !report.panic.contains("<path>") && over.load(Ordering::SeqCst), "{}", report.panic);
        println!("a_freeze_is_noted passed");
    }
}
