//! The browser's own place in systemd's tree of programs. A launcher such as Vicinae starts
//! programs inside its own service, and then they share its fate: Plasma's System Monitor counts
//! them under "Background Services", and restarting the launcher kills them.
use crate::APP_ID;
use adw::prelude::*;
use gtk::{gio, glib};
use std::time::{Duration, Instant};

/// Whether a process in `cgroup` (the text of /proc/self/cgroup) should move to a place of its own.
/// Not if it has one already, or if someone chose its place with `systemd-run`.
fn misplaced(cgroup: &str) -> bool {
    let unit = cgroup.trim().rsplit('/').next().unwrap_or_default();
    let chosen = unit.starts_with("run-") && unit.ends_with(".scope");
    (unit.ends_with(".service") || unit.ends_with(".scope")) && !unit.contains(APP_ID) && !chosen
}

/// Moves this process to a scope named as the desktop expects of an application. Call it before
/// WebKit starts its processes: they inherit the place. Without systemd nothing changes.
pub fn claim() {
    let cgroup = || std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if !misplaced(&cgroup()) {
        return;
    }
    let pid = std::process::id();
    let properties = [
        ("Description", "R3DBrowser".to_variant()),
        ("PIDs", vec![pid].to_variant()),
        ("Slice", "app.slice".to_variant()),
        ("CollectMode", "inactive-or-failed".to_variant()),
    ];
    let properties: Vec<(&str, glib::Variant)> = properties.into();
    let auxiliary: Vec<(&str, Vec<(&str, glib::Variant)>)> = Vec::new();
    let arguments = (format!("app-{APP_ID}-{pid}.scope"), "fail", properties, auxiliary).to_variant();
    let asked = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).and_then(|bus| {
        bus.call_sync(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartTransientUnit",
            Some(&arguments),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            500,
            gio::Cancellable::NONE,
        )
    });
    // The answer comes before the move, which takes a few milliseconds more.
    let start = Instant::now();
    while asked.is_ok() && misplaced(&cgroup()) && start.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_browser_in_someone_elses_place_moves() {
        let app = "0::/user.slice/user-1000.slice/user@1000.service/app.slice";
        assert!(misplaced(&format!("{app}/vicinae.service\n")));
        assert!(misplaced(&format!("{app}/app-kitty@eef7.service\n")));
        assert!(!misplaced(&format!("{app}/app-{APP_ID}@eef7.service\n")));
        assert!(!misplaced(&format!("{app}/app-gnome-{APP_ID}-12.scope\n")));
        assert!(!misplaced(&format!("{app}/run-p12-i34.scope\n")), "systemd-run may have set limits");
        assert!(!misplaced("0::/\n"), "in a container");
        assert!(!misplaced(""));
    }
}
