//! Widgets that are the same in every version of R3DBrowser built with GTK. No WebKit here.
pub mod apps;
pub mod bookmarks;
pub mod containers;
pub mod downloads;
pub mod editors;
pub mod extensions;
pub mod history_view;
pub mod icons;
pub mod import;
pub mod menu;
pub mod newtab;
pub mod palette;
pub mod passkeys;
pub mod prefs;
pub mod prefs_groups;
pub mod qr;
pub mod shortcuts;
pub mod sidebar;
pub mod sync;
pub mod tabbar;
pub mod urlbar;
pub mod wallet;

/// What a dialog of libadwaita opens over. It is drawn inside that window, and on Windows a page is
/// a window of its own that covers it there: over the browser window it has to be one as well.
pub fn over(window: &gtk::Window) -> Option<&gtk::Window> {
    use gtk::prelude::*;
    (!cfg!(windows) || !window.is::<gtk::ApplicationWindow>()).then_some(window)
}
