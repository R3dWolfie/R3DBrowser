//! Which of Ctrl, Shift and Alt were held when a key was pressed in a page. The page sees every key
//! first and hands back what it has no use for, which takes as long as the page is busy. By then
//! the user has let go of Ctrl, and asking Windows for it is too late. So it is noted in the
//! message of the key as it arrives, which WebKit keeps and gives back as it was.
use gtk::gdk::ModifierType;
use windows_sys::Win32::Foundation::LPARAM;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};

/// The upper half of the number that comes with a key, of which Windows uses the lower one.
const HELD: [(u16, ModifierType, LPARAM); 3] =
    [(VK_CONTROL, ModifierType::CONTROL_MASK, 1 << 32), (VK_SHIFT, ModifierType::SHIFT_MASK, 1 << 33), (VK_MENU, ModifierType::ALT_MASK, 1 << 34)];

/// The message's number, with what is held right now noted in it.
pub fn note(number: LPARAM) -> LPARAM {
    // SAFETY: only reads the keyboard state of this thread.
    HELD.iter().filter(|(key, ..)| unsafe { GetKeyState((*key).into()) } < 0).fold(number & 0xffff_ffff, |number, (.., bit)| number | bit)
}

/// What was held as the key of this message was pressed.
pub fn held(number: LPARAM) -> ModifierType {
    HELD.iter().filter(|(.., bit)| number & bit != 0).fold(ModifierType::empty(), |held, (_, modifier, _)| held | *modifier)
}
