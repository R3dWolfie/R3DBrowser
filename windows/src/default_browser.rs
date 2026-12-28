//! Making R3DBrowser the program that opens links. The installer tells Windows that it can (the
//! [Registry] of r3dbrowser.iss). Which program does, only the user can say, in Windows' own
//! settings: Windows lets no program decide that.
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::UI::Shell::{ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID, AssocQueryStringW, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// What the installer names links opened with this program.
const LINKS: &str = "R3DBrowserURL";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Whether Windows knows this program as a browser: not a copy that was only built or unpacked.
pub fn can_be() -> bool {
    let (key, name) = (wide("Software\\RegisteredApplications"), wide("R3DBrowser"));
    // SAFETY: both names end in a zero, and nothing is written.
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == 0 }
}

pub fn is() -> bool {
    let (mut name, mut length) = ([0u16; 128], 128);
    let scheme = wide("https");
    // SAFETY: the buffer is as long as it says.
    let answer = unsafe { AssocQueryStringW(ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID, scheme.as_ptr(), null(), name.as_mut_ptr(), &mut length) };
    answer == 0 && String::from_utf16_lossy(&name).trim_end_matches('\0') == LINKS
}

/// Opens the page of Windows' settings where the user can choose this program.
pub fn choose() {
    let (open, page) = (wide("open"), wide("ms-settings:defaultapps?registeredAppUser=R3DBrowser"));
    // SAFETY: both texts end in a zero.
    unsafe { ShellExecuteW(null_mut(), open.as_ptr(), page.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}
