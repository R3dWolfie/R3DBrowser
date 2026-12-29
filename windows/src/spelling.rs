//! The languages what is typed is checked in: those of the user's list in Windows' settings. WebKit
//! asks Windows' own spell checker, which skips those it has no dictionary for (patch 0023).
use std::ptr::null_mut;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_MULTI_SZ, RegGetValueW};

/// For WebKit: "en-US,de-DE".
pub fn languages() -> String {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"Control Panel\International\User Profile"), wide("Languages"));
    let mut text = vec![0u16; 1024];
    let mut size = (text.len() * 2) as u32;
    // SAFETY: the names end in a zero, and the buffer is as large as Windows is told.
    let found = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_MULTI_SZ, null_mut(), text.as_mut_ptr().cast(), &mut size) };
    let list = if found == 0 { &text[..size as usize / 2] } else { &[] };
    joined(list)
}

/// Texts that each end in a zero. English if there is none.
fn joined(list: &[u16]) -> String {
    let names: Vec<String> = list.split(|c| *c == 0).filter(|name| !name.is_empty()).map(String::from_utf16_lossy).collect();
    if names.is_empty() { "en-US".into() } else { names.join(",") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_listed_for_webkit() {
        let list: Vec<u16> = "en-US\0he\0\0".encode_utf16().collect();
        assert_eq!(joined(&list), "en-US,he");
        assert_eq!(joined(&[]), "en-US");
        assert!(!languages().is_empty());
    }
}
