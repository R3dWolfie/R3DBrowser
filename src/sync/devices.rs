//! Tabs from the account's other devices, as this version shows them. What they are and how they
//! travel is in `core/src/sync/devices.rs`.
use crate::app::App;
use gtk::gio;
use gtk::prelude::*;
pub use r3dbrowser_core::sync::devices::*;
use std::rc::Rc;

/// Text for a desktop notification, whose service may read `<b>` and `&amp;` as markup: the
/// three characters that markup is made of give way to ones that only look like them.
fn unmarked(text: &str) -> String {
    let plain = |c| match c {
        '<' => '‹',
        '>' => '›',
        '&' => '＆',
        c => c,
    };
    text.chars().map(plain).collect()
}

/// Shows the tabs that other devices sent: as tabs in the background of a window that is not
/// private, with a word about them, and as a notification on the desktop that leads to them.
/// A few are announced one by one, many together.
pub(super) fn announce(app: &Rc<App>, tabs: &[(String, SentTab)], left: usize) {
    let active = app.gtk.active_window();
    let windows: Vec<_> = app.windows.borrow().iter().filter(|w| !w.private).cloned().collect();
    let window = windows.iter().find(|w| Some(w.window.upcast_ref()) == active.as_ref()).or(windows.first());
    let notify = |id: &str, heading: &str, body: &str, url: &str| {
        let shown = gio::Notification::new(&unmarked(heading));
        shown.set_body(Some(&unmarked(body)));
        shown.set_default_action_and_target_value("app.sent-tab", Some(&url.to_variant()));
        app.gtk.send_notification(Some(&format!("sent-{id}")), &shown);
    };
    for (_, tab) in tabs {
        if let Some(window) = window {
            window.add_sent_tab(&tab.url, &tab.name());
        }
    }
    let Some((first_id, first)) = tabs.first() else { return };
    if tabs.len() <= EACH_ANNOUNCED && left == 0 {
        for (id, tab) in tabs {
            if let Some(window) = window {
                window.toast(&format!("Tab from {}: {}", tab.sender(), tab.name()));
            }
            notify(id, &format!("Tab from {}", tab.sender()), &tab.name(), &tab.url);
        }
        return;
    }
    let words = many_arrived(tabs.len(), left);
    if let Some(window) = window {
        window.toast(&words);
    }
    notify(first_id, "Tabs from your other devices", &words, &first.url);
}

/// Goes to a tab that was sent here, from its notification: the tab if it is still open, or
/// else the page again.
pub fn show_sent(app: &Rc<App>, url: &str) {
    if !sendable(url) {
        return;
    }
    let windows: Vec<_> = app.windows.borrow().iter().filter(|w| !w.private).cloned().collect();
    if windows.iter().any(|window| window.switch_to(url)) {
        return;
    }
    let window = windows.first().cloned().unwrap_or_else(|| app.open_window(false));
    window.add_sent_tab(url, url);
    window.switch_to(url);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_service_that_reads_markup_gets_none_to_read() {
        assert_eq!(unmarked("<b>Q&A</b> <img src=x>"), "‹b›Q＆A‹/b› ‹img src=x›");
    }
}
