//! Every command by name, with what people read for it and its default shortcuts. Each version of
//! the browser has a table of its own that says what a command runs; this one keeps the names,
//! words and keys the same in all of them. Each version has every command; tests see to it.

pub struct Command {
    pub name: &'static str,
    pub label: &'static str,
    /// Default shortcuts, written as GTK does: `<Ctrl><Shift>t`.
    pub keys: &'static [&'static str],
}

const fn command(name: &'static str, label: &'static str, keys: &'static [&'static str]) -> Command {
    Command { name, label, keys }
}

pub const COMMANDS: &[Command] = &[
    command("new-tab", "New Tab", &["<Ctrl>t"]),
    command("new-window", "New Window", &["<Ctrl>n"]),
    command("new-private-window", "New Private Window", &["<Ctrl><Shift>p"]),
    command("close-tab", "Close Tab", &["<Ctrl>w"]),
    command("close-window", "Close Window", &["<Ctrl><Shift>w"]),
    command("reopen-tab", "Reopen Closed Tab", &["<Ctrl><Shift>t"]),
    command("pin-tab", "Pin or Unpin Tab", &[]),
    command("mute-tab", "Mute or Unmute Tab", &["<Ctrl>m"]),
    command("duplicate-tab", "Duplicate Tab", &[]),
    command("sleep-tab", "Put Tab to Sleep", &[]),
    command("new-tab-right", "New Tab to the Right", &[]),
    command("close-other-tabs", "Close Other Tabs", &[]),
    command("close-tabs-right", "Close Tabs to the Right", &[]),
    command("move-tab-to-window", "Move Tab to New Window", &[]),
    command("new-group", "Add Tab to New Group", &[]),
    command("ungroup-tab", "Remove Tab from Group", &[]),
    command("next-tab", "Next Tab", &["<Ctrl>Tab", "<Ctrl>Page_Down"]),
    command("previous-tab", "Previous Tab", &["<Ctrl><Shift>Tab", "<Ctrl>Page_Up"]),
    command("move-tab-right", "Move Tab Right", &["<Ctrl><Shift>Page_Down"]),
    command("move-tab-left", "Move Tab Left", &["<Ctrl><Shift>Page_Up"]),
    command("tab-1", "Go to Tab 1", &["<Ctrl>1"]),
    command("tab-2", "Go to Tab 2", &["<Ctrl>2"]),
    command("tab-3", "Go to Tab 3", &["<Ctrl>3"]),
    command("tab-4", "Go to Tab 4", &["<Ctrl>4"]),
    command("tab-5", "Go to Tab 5", &["<Ctrl>5"]),
    command("tab-6", "Go to Tab 6", &["<Ctrl>6"]),
    command("tab-7", "Go to Tab 7", &["<Ctrl>7"]),
    command("tab-8", "Go to Tab 8", &["<Ctrl>8"]),
    command("last-tab", "Go to Last Tab", &["<Ctrl>9"]),
    command("close-duplicate-tabs", "Close Duplicate Tabs", &[]),
    command("archived-tabs", "Archived Tabs", &[]),
    command("tab-overview", "Tab Overview", &["<Ctrl><Shift>a"]),
    command("next-workspace", "Next Workspace", &["<Ctrl><Alt>Page_Down"]),
    command("previous-workspace", "Previous Workspace", &["<Ctrl><Alt>Page_Up"]),
    command("new-workspace", "New Workspace", &[]),
    command("edit-workspace", "Edit Workspace", &[]),
    command("split-view", "Split View", &["<Ctrl><Alt>s"]),
    command("vertical-tabs", "Vertical Tabs", &[]),
    command("toggle-sidebar", "Show or Hide Tab Titles in the Sidebar", &["<Ctrl><Alt>z"]),
    command("home", "Homepage", &["<Alt>Home"]),
    command("address", "Go to Address Bar", &["<Ctrl>l", "F6"]),
    command("back", "Back", &["<Alt>Left"]),
    command("forward", "Forward", &["<Alt>Right"]),
    command("reload", "Reload", &["<Ctrl>r", "F5"]),
    command("reload-all", "Reload Without Cache", &["<Ctrl><Shift>r", "<Ctrl>F5"]),
    command("find", "Find in Page", &["<Ctrl>f"]),
    command("translate-page", "Translate Page", &[]),
    command("summarize-kagi", "Summarize with Kagi", &["<Ctrl><Alt>k"]),
    command("send-tab-to-device", "Send Tab to Device", &[]),
    command("qr-code", "QR Code for This Page", &[]),
    command("print", "Print", &["<Ctrl>p"]),
    command("save-pdf", "Save as PDF", &[]),
    command("save-page", "Save Page As", &["<Ctrl>s"]),
    command("screenshot", "Screenshot of Whole Page", &["<Ctrl><Shift>s"]),
    command("reader-view", "Reader View", &["<Ctrl><Alt>r"]),
    command("picture-in-picture", "Picture-in-Picture", &["<Ctrl><Alt>p"]),
    command("dark-site", "Dark Pages On or Off for This Site", &["<Ctrl><Alt>d"]),
    command("install-app", "Install as App", &[]),
    command("bookmark", "Bookmark This Page", &["<Ctrl>d"]),
    command("agent-control", "Agent Control", &[]),
    command("bookmarks", "Bookmarks", &["<Ctrl><Shift>o"]),
    command("history", "History", &["<Ctrl>h"]),
    command("clear-history", "Clear Recent History", &["<Ctrl><Shift>Delete"]),
    command("downloads", "Downloads", &["<Ctrl><Shift>y", "<Ctrl>j"]),
    command("task-manager", "Task Manager", &["<Shift>Escape"]),
    command("shortcuts", "Keyboard Shortcuts", &["<Ctrl>question"]),
    command("about", "About R3DBrowser", &[]),
    command("import", "Import from Another Browser", &[]),
    command("update-filters", "Update Ad Blocker", &[]),
    command("zoom-in", "Zoom In", &["<Ctrl>plus", "<Ctrl>equal"]),
    command("zoom-out", "Zoom Out", &["<Ctrl>minus"]),
    command("zoom-reset", "Reset Zoom", &["<Ctrl>0"]),
    command("fullscreen", "Full Screen", &["F11"]),
    command("inspect", "Developer Tools", &["F12", "<Ctrl><Shift>i"]),
    command("command-palette", "Command Palette", &["<Ctrl>k"]),
    command("settings", "Settings", &["<Ctrl>comma"]),
    command("passwords", "Passwords", &[]),
    command("sync", "Sync", &[]),
    command("sync-now", "Sync Now", &[]),
    command("extensions", "Extensions", &[]),
    command("check-for-updates", "Check for Updates", &[]),
    command("quit", "Quit", &["<Ctrl>q"]),
];

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut at = 0;
    while at < a.len() {
        if a[at] != b[at] {
            return false;
        }
        at += 1;
    }
    true
}

/// The command of this name, if there is one. Also while compiling, for a shell's own table.
pub const fn find(name: &str) -> Option<&'static Command> {
    let mut at = 0;
    while at < COMMANDS.len() {
        if same(COMMANDS[at].name, name) {
            return Some(&COMMANDS[at]);
        }
        at += 1;
    }
    None
}

/// What a command is called. Empty for one that is not known.
pub fn label(name: &str) -> &'static str {
    find(name).map_or("", |command| command.label)
}

/// As `find`, for a name that must be here: a table with a command nobody named does not compile.
pub const fn named(name: &str) -> &'static Command {
    match find(name) {
        Some(command) => command,
        None => panic!("no such command in core/src/commands.rs"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_default_shortcuts_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for command in COMMANDS {
            assert!(seen.insert(command.name), "{} is listed twice", command.name);
            for key in command.keys {
                assert!(seen.insert(key), "{key} is used twice");
            }
        }
        assert_eq!(find("new-tab").map(|command| command.label), Some("New Tab"));
        assert!(find("new-ta").is_none() && find("").is_none());
    }
}
