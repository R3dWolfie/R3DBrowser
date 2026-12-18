//! Tidying tabs: which of them are duplicates, and which have been left alone long enough to go
//! to the archive. The rules and the archive's clock; no GTK widgets here.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

/// How many tabs the archive keeps. The oldest go first.
pub const ARCHIVE_SIZE: usize = 500;
/// How long the browser runs, after it starts or the computer wakes, before it archives anything.
pub const GRACE: Duration = Duration::from_secs(10 * 60);
/// The clock is read at least this often while the browser runs. A longer silence means the
/// browser was not running, or the computer slept.
const AWAKE_GAP: u64 = 5 * 60;
/// Time away counts for this much at the most.
const LONGEST_AWAY: u64 = 24 * 60 * 60;

/// What "Archive tabs not used for" offers, in days; 0 is never.
pub const ARCHIVE_DAYS: &[u32] = &[0, 1, 7, 30];

/// An address without its `#fragment`, which names a place in a page and not another page.
pub fn page_of(uri: &str) -> &str {
    uri.split('#').next().unwrap_or(uri)
}

/// A tab, as far as closing duplicates goes.
pub struct Twin<'a> {
    pub uri: &'a str,
    pub container: Option<u32>,
    /// When it was last in front; larger is later.
    pub used: u64,
    /// Pinned, or with text typed into it: never closed.
    pub kept: bool,
}

/// The tabs to close so that no page is open twice in a container, as indexes into `tabs`. Of
/// each page the tab used last stays; where one is never closed, that one stays instead. Blank
/// tabs are not duplicates of each other.
pub fn duplicates(tabs: &[Twin]) -> Vec<usize> {
    let mut pages: HashMap<(&str, Option<u32>), Vec<usize>> = HashMap::new();
    for (at, tab) in tabs.iter().enumerate().filter(|(_, t)| !t.uri.is_empty()) {
        pages.entry((page_of(tab.uri), tab.container)).or_default().push(at);
    }
    let mut close = vec![];
    for same in pages.values().filter(|same| same.len() > 1) {
        let stays = if same.iter().any(|at| tabs[*at].kept) { None } else { same.iter().max_by_key(|at| tabs[**at].used) };
        close.extend(same.iter().filter(|at| !tabs[**at].kept && Some(*at) != stays));
    }
    close.sort();
    close
}

/// "Closed 3 tabs".
pub fn closed_message(count: usize) -> String {
    format!("Closed {count} {}", if count == 1 { "tab" } else { "tabs" })
}

/// The time that tabs age by. It follows the computer's clock while the browser runs. Time the
/// browser was not running, or the computer slept, counts for a day at the most and never for
/// more than a quarter of the time after which tabs are archived: coming back from a week away
/// must not find every tab archived. A clock set back does not make it run backwards.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Clock {
    /// The computer's clock when this one was last read, in Unix seconds.
    pub wall: u64,
    /// Seconds counted so far. Tabs note this when they are used.
    pub age: u64,
}

impl Clock {
    /// Brings the clock up to `wall`. `archive_after` is the setting, in seconds. Returns
    /// whether the browser was away: it has just started, or the computer has just woken.
    pub fn advance(&mut self, wall: u64, archive_after: u64) -> bool {
        let passed = wall.saturating_sub(self.wall);
        let away = self.wall == 0 || passed > AWAKE_GAP;
        let most = if archive_after == 0 { LONGEST_AWAY } else { LONGEST_AWAY.min(archive_after / 4) };
        self.age += if self.wall == 0 { 0 } else if away { passed.min(most) } else { passed };
        self.wall = wall;
        away
    }
}

/// A tab, as far as archiving goes.
pub struct Idle {
    /// When it was last in front, on the `Clock`.
    pub used: u64,
    /// Pinned, in front, playing sound, of a site that never sleeps, or otherwise not to be closed.
    pub exempt: bool,
}

/// The tabs to archive, as indexes into `tabs`: those not used for `after` seconds, once the
/// browser has been `running` for the grace period. `after` 0 archives nothing.
pub fn overdue(tabs: &[Idle], now: u64, after: u64, running: Duration) -> Vec<usize> {
    if after == 0 || running < GRACE {
        return vec![];
    }
    // A time that lies ahead, as from a session file of another clock, is no age at all.
    let old = |tab: &Idle| !tab.exempt && now.saturating_sub(tab.used) >= after;
    tabs.iter().enumerate().filter(|(_, tab)| old(tab)).map(|(at, _)| at).collect()
}

/// "3 days ago", for the list of archived tabs. Both times in Unix seconds.
pub fn ago(then: i64, now: i64) -> String {
    let count = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match (now - then).max(0) {
        s if s < 60 => "Just now".into(),
        s if s < 3600 => count(s / 60, "minute"),
        s if s < 86400 => count(s / 3600, "hour"),
        s => count(s / 86400, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    fn twin(uri: &str, container: Option<u32>, used: u64, kept: bool) -> Twin<'_> {
        Twin { uri, container, used, kept }
    }

    #[test]
    fn of_each_page_the_tab_used_last_stays() {
        let tabs = [
            twin("https://a.test/x", None, 5, false),
            twin("https://a.test/x#top", None, 9, false),
            twin("https://a.test/x", None, 7, false),
            twin("https://a.test/y", None, 1, false),
            twin("https://a.test/x?q=1", None, 1, false),
        ];
        assert_eq!(duplicates(&tabs), [0, 2], "the fragment is no difference; the path and the query are");
        assert!(duplicates(&tabs[3..]).is_empty());
        assert!(duplicates(&[]).is_empty());
    }

    #[test]
    fn containers_pinned_tabs_and_blank_tabs() {
        let work = Some(2);
        let tabs = [twin("https://a.test/", None, 1, false), twin("https://a.test/", work, 2, false), twin("https://a.test/", work, 3, false)];
        assert_eq!(duplicates(&tabs), [1], "the same page in another container is another page");
        // A pinned tab stays, whichever was used last, and so does typed text.
        let tabs = [twin("https://a.test/", None, 1, true), twin("https://a.test/", None, 9, false), twin("https://a.test/", None, 5, false)];
        assert_eq!(duplicates(&tabs), [1, 2]);
        let tabs = [twin("https://a.test/", None, 1, true), twin("https://a.test/", None, 9, true)];
        assert!(duplicates(&tabs).is_empty());
        let tabs = [twin("", None, 1, false), twin("", None, 2, false)];
        assert!(duplicates(&tabs).is_empty(), "new tabs are not copies of each other");
        assert_eq!((closed_message(1).as_str(), closed_message(3).as_str()), ("Closed 1 tab", "Closed 3 tabs"));
    }

    #[test]
    fn only_old_tabs_that_may_go_are_archived() {
        let tab = |used, exempt| Idle { used, exempt };
        let now = 100 * DAY;
        let tabs = [tab(now - 8 * DAY, false), tab(now - 6 * DAY, false), tab(now - 30 * DAY, true), tab(now - 7 * DAY, false), tab(now + DAY, false)];
        assert_eq!(overdue(&tabs, now, 7 * DAY, GRACE), [0, 3]);
        assert_eq!(overdue(&tabs, now, DAY, GRACE), [0, 1, 3]);
        assert!(overdue(&tabs, now, 0, GRACE).is_empty(), "never");
        assert!(overdue(&tabs, now, 30 * DAY, GRACE).is_empty());
    }

    #[test]
    fn nothing_is_archived_right_after_the_start() {
        let tabs = [Idle { used: 0, exempt: false }];
        assert!(overdue(&tabs, 90 * DAY, 7 * DAY, Duration::ZERO).is_empty());
        assert!(overdue(&tabs, 90 * DAY, 7 * DAY, GRACE - Duration::from_secs(1)).is_empty());
        assert_eq!(overdue(&tabs, 90 * DAY, 7 * DAY, GRACE), [0]);
    }

    #[test]
    fn time_away_counts_for_little() {
        let week = 7 * DAY;
        let mut clock = Clock::default();
        assert!(clock.advance(1_000_000, week), "the first reading is a start");
        assert_eq!(clock.age, 0);
        // Running: every half minute counts in full.
        for step in 1..=10 {
            assert!(!clock.advance(1_000_000 + step * 30, week));
        }
        assert_eq!(clock.age, 300);
        // A night off counts in full, a fortnight for one day.
        assert!(clock.advance(clock.wall + 12 * 3600, week));
        assert_eq!(clock.age, 300 + 12 * 3600);
        let before = clock.age;
        assert!(clock.advance(clock.wall + 14 * DAY, week));
        assert_eq!(clock.age - before, DAY);
        // So a tab used the evening before a fortnight away is two days old, not fifteen.
        let used = before - 3600;
        assert!(overdue(&[Idle { used, exempt: false }], clock.age, week, GRACE).is_empty());

        // With "1 day", a weekend away is six hours: it does not archive what was open on Friday.
        let before = clock.age;
        assert!(clock.advance(clock.wall + 3 * DAY, DAY));
        assert_eq!(clock.age - before, 6 * 3600);
        // With "Never" the clock still runs, for when the setting changes.
        let before = clock.age;
        clock.advance(clock.wall + 3 * DAY, 0);
        assert_eq!(clock.age - before, DAY);
    }

    #[test]
    fn a_clock_set_back_or_forward_archives_nothing_early() {
        let week = 7 * DAY;
        let mut clock = Clock { wall: 2_000_000_000, age: 50 * DAY };
        // Set back a year: no time passes, and the next readings count from there.
        assert!(!clock.advance(clock.wall - 365 * DAY, week));
        assert_eq!(clock.age, 50 * DAY);
        assert!(!clock.advance(clock.wall + 30, week));
        assert_eq!(clock.age, 50 * DAY + 30);
        // Set forward ten years: that looks like time away, and counts for a day.
        assert!(clock.advance(clock.wall + 3650 * DAY, week));
        assert_eq!(clock.age, 51 * DAY + 30);
        let saved: Clock = serde_json::from_str(&serde_json::to_string(&clock).unwrap()).unwrap();
        assert_eq!(saved, clock);
        assert_eq!(serde_json::from_str::<Clock>("{}").unwrap(), Clock::default());
    }

    #[test]
    fn how_long_ago() {
        assert_eq!(ago(1000, 1030), "Just now");
        assert_eq!(ago(1000, 1000 + 60), "1 minute ago");
        assert_eq!(ago(1000, 1000 + 2 * 3600 + 5), "2 hours ago");
        assert_eq!(ago(1000, 1000 + 3 * 86400), "3 days ago");
        assert_eq!(ago(1000, 10), "Just now", "a clock set back");
    }
}
