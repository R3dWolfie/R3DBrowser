//! One running copy for each data folder; a second one hands over its addresses and ends.
//!
//! GTK's own way goes through D-Bus, for which GLib starts a helper process on Windows. A copy
//! started just after another one was killed then waited for that helper forever.
use gtk::glib;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowExW, HWND_MESSAGE, RegisterClassW, SMTO_ABORTIFHUNG,
    SendMessageTimeoutW, WM_COPYDATA, WNDCLASSW,
};

/// Marks our messages among any other program's.
const ADDRESSES: usize = 0x5233_4442;

thread_local! {
    static OPEN: RefCell<Option<Box<dyn Fn(Vec<String>)>>> = RefCell::default();
}

fn name(data: &Path) -> Vec<u16> {
    let mut hash = DefaultHasher::new();
    data.to_string_lossy().to_lowercase().hash(&mut hash);
    format!("R3DBrowser-{:016x}\0", hash.finish()).encode_utf16().collect()
}

/// Claims `data` for this process. `Ok(false)` if another copy has it and took the addresses.
pub fn claim(data: &Path, addresses: &[String]) -> Result<bool, String> {
    let name = name(data);
    // SAFETY: the name ends in a zero. The handle stays open until the process ends.
    let taken = unsafe {
        let mutex = CreateMutexW(null(), 0, name.as_ptr());
        !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS
    };
    if !taken {
        return Ok(true);
    }
    let text = addresses.join("\n");
    let message = COPYDATASTRUCT { dwData: ADDRESSES, cbData: text.len() as u32, lpData: text.as_ptr() as *mut _ };
    for _ in 0..50 {
        // SAFETY: plain Win32 calls; `message` and `text` outlive the synchronous send.
        unsafe {
            let window = FindWindowExW(HWND_MESSAGE, null_mut(), name.as_ptr(), null());
            if !window.is_null() {
                AllowSetForegroundWindow(ASFW_ANY);
                let mut answer = 0;
                let sent = SendMessageTimeoutW(window, WM_COPYDATA, 0, &raw const message as LPARAM, SMTO_ABORTIFHUNG, 5000, &mut answer);
                if sent != 0 && answer == 1 {
                    return Ok(false);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100)); // It may have started only just now.
    }
    Err("It is already running but does not answer. End it in the Task Manager and try again.".into())
}

/// Calls `open` with the addresses later copies hand over; with none, they only want the window.
pub fn listen(data: &Path, open: impl Fn(Vec<String>) + 'static) {
    OPEN.set(Some(Box::new(open)));
    let name = name(data);
    // SAFETY: the class and its window use a name that outlives the calls.
    unsafe {
        let class = WNDCLASSW { lpfnWndProc: Some(receive), lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&class);
        CreateWindowExW(0, name.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), null_mut(), null());
    }
}

unsafe extern "system" fn receive(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_COPYDATA {
        // SAFETY: Windows copies the sender's structure and data into this process for the call.
        let data = unsafe { &*(l as *const COPYDATASTRUCT) };
        if data.dwData != ADDRESSES {
            return 0;
        }
        let bytes = if data.cbData == 0 { &[] } else { unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize) } };
        let addresses = String::from_utf8_lossy(bytes).lines().map(String::from).collect();
        glib::idle_add_local_once(move || {
            OPEN.with_borrow(|open| {
                if let Some(open) = open {
                    open(addresses);
                }
            });
        });
        return 1;
    }
    // SAFETY: passes on what Windows gave.
    unsafe { DefWindowProcW(window, message, w, l) }
}
