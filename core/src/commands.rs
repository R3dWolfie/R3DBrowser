//! What every command is called, wherever it is listed: in a menu, the command palette or the
//! settings. Both versions have their commands in a table of their own, with what each does there;
//! the names and the words are the same.

/// The name of each command and what the user reads for it.
pub const LABELS: &[(&str, &str)] = &[
    ("new-tab", "New Tab"),
    ("new-window", "New Window"),
    ("new-private-window", "New Private Window"),
    ("close-tab", "Close Tab"),
    ("close-window", "Close Window"),
    ("reopen-tab", "Reopen Closed Tab"),
    ("pin-tab", "Pin or Unpin Tab"),
    ("mute-tab", "Mute or Unmute Tab"),
    ("duplicate-tab", "Duplicate Tab"),
    ("sleep-tab", "Put Tab to Sleep"),
    ("new-tab-right", "New Tab to the Right"),
    ("close-other-tabs", "Close Other Tabs"),
    ("close-tabs-right", "Close Tabs to the Right"),
    ("move-tab-to-window", "Move Tab to New Window"),
    ("new-group", "Add Tab to New Group"),
    ("ungroup-tab", "Remove Tab from Group"),
    ("next-tab", "Next Tab"),
    ("previous-tab", "Previous Tab"),
    ("move-tab-right", "Move Tab Right"),
    ("move-tab-left", "Move Tab Left"),
    ("tab-1", "Go to Tab 1"),
    ("tab-2", "Go to Tab 2"),
    ("tab-3", "Go to Tab 3"),
    ("tab-4", "Go to Tab 4"),
    ("tab-5", "Go to Tab 5"),
    ("tab-6", "Go to Tab 6"),
    ("tab-7", "Go to Tab 7"),
    ("tab-8", "Go to Tab 8"),
    ("last-tab", "Go to Last Tab"),
    ("close-duplicate-tabs", "Close Duplicate Tabs"),
    ("archived-tabs", "Archived Tabs"),
    ("tab-overview", "Tab Overview"),
    ("next-workspace", "Next Workspace"),
    ("previous-workspace", "Previous Workspace"),
    ("new-workspace", "New Workspace"),
    ("edit-workspace", "Edit Workspace"),
    ("split-view", "Split View"),
    ("vertical-tabs", "Vertical Tabs"),
    ("toggle-sidebar", "Show or Hide Tab Titles in the Sidebar"),
    ("home", "Homepage"),
    ("address", "Go to Address Bar"),
    ("back", "Back"),
    ("forward", "Forward"),
    ("reload", "Reload"),
    ("reload-all", "Reload Without Cache"),
    ("find", "Find in Page"),
    ("translate-page", "Translate Page"),
    ("summarize-kagi", "Summarize with Kagi"),
    ("send-tab-to-device", "Send Tab to Device"),
    ("qr-code", "QR Code for This Page"),
    ("print", "Print"),
    ("save-page", "Save Page As"),
    ("screenshot", "Screenshot of Whole Page"),
    ("reader-view", "Reader View"),
    ("picture-in-picture", "Picture-in-Picture"),
    ("dark-site", "Dark Pages On or Off for This Site"),
    ("install-app", "Install as App"),
    ("bookmark", "Bookmark This Page"),
    ("agent-control", "Agent Control"),
    ("bookmarks", "Bookmarks"),
    ("history", "History"),
    ("clear-history", "Clear Recent History"),
    ("downloads", "Downloads"),
    ("task-manager", "Task Manager"),
    ("shortcuts", "Keyboard Shortcuts"),
    ("about", "About R3DBrowser"),
    ("import", "Import from Another Browser"),
    ("update-filters", "Update Ad Blocker"),
    ("zoom-in", "Zoom In"),
    ("zoom-out", "Zoom Out"),
    ("zoom-reset", "Reset Zoom"),
    ("fullscreen", "Full Screen"),
    ("inspect", "Developer Tools"),
    ("command-palette", "Command Palette"),
    ("settings", "Settings"),
    ("passwords", "Passwords"),
    ("sync", "Sync"),
    ("sync-now", "Sync Now"),
    ("extensions", "Extensions"),
    ("check-for-updates", "Check for Updates"),
    ("quit", "Quit"),
];

/// What a command is called. Empty for one that is not known.
pub fn label(name: &str) -> &'static str {
    LABELS.iter().find(|command| command.0 == name).map_or("", |command| command.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_one_name_and_words() {
        for (at, (name, words)) in LABELS.iter().enumerate() {
            assert!(!name.is_empty() && !words.is_empty());
            assert!(LABELS[..at].iter().all(|other| other.0 != *name), "{name} is listed twice");
        }
        assert_eq!((label("reader-view"), label("no-such-command")), ("Reader View", ""));
    }
}
