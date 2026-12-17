//! Tab groups: the rules, without any widgets.
use serde::{Deserialize, Serialize};

/// Name and sRGB colour. Mid tones, so they read on the dark and the light palette alike.
pub const COLORS: &[(&str, [u8; 3])] = &[
    ("Red", [0xe5, 0x48, 0x4d]),
    ("Orange", [0xf7, 0x6b, 0x15]),
    ("Yellow", [0xe2, 0xa4, 0x00]),
    ("Green", [0x30, 0xa4, 0x6c]),
    ("Cyan", [0x12, 0xa5, 0xb8]),
    ("Blue", [0x3e, 0x8e, 0xff]),
    ("Purple", [0x8e, 0x5c, 0xe6]),
    ("Pink", [0xd6, 0x40, 0x9f]),
    ("Grey", [0x8b, 0x8d, 0x98]),
];

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Group {
    /// Unique within its window.
    pub id: u32,
    pub name: String,
    /// Index into `COLORS`.
    pub color: usize,
    pub collapsed: bool,
}

impl Group {
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() { "Unnamed group" } else { self.name.trim() }
    }

    /// The CSS class that sets `--group` to this group's colour.
    pub fn class(&self) -> String {
        format!("group-{}", self.color % COLORS.len())
    }
}

/// A new group for `groups`: an unused id, and the colour used least so far.
pub fn new_group(groups: &[Group]) -> Group {
    let id = groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
    let uses = |color: usize| groups.iter().filter(|g| g.color == color).count();
    let color = (0..COLORS.len() - 1).min_by_key(|c| uses(*c)).unwrap_or(0); // Grey only by choice.
    Group { id, color, ..Group::default() }
}

/// One class per colour, each setting `--group`.
pub fn css() -> String {
    let rule = |(i, (_, [r, g, b])): (usize, &(&str, [u8; 3]))| format!(".group-{i} {{ --group: rgb({r} {g} {b}); }}\n");
    COLORS.iter().enumerate().map(rule).collect()
}

/// The group of a tab after the user dragged it between `previous` and `next` in the tab bar:
/// dropped inside a group it joins it, dragged away from its own group it leaves it.
pub fn group_after_move(previous: Option<u32>, own: Option<u32>, next: Option<u32>) -> Option<u32> {
    if previous.is_some() && previous == next {
        previous
    } else if own.is_some() && (own == previous || own == next) {
        own
    } else {
        None
    }
}

/// The order that makes every group one run of tabs, as indexes into `groups`. Each group gathers
/// where its first tab is; nothing else moves.
pub fn contiguous(groups: &[Option<u32>]) -> Vec<usize> {
    let mut order = Vec::with_capacity(groups.len());
    let mut placed = vec![false; groups.len()];
    for (i, group) in groups.iter().enumerate() {
        if placed[i] {
            continue;
        }
        match group {
            None => order.push(i),
            Some(_) => {
                for (j, other) in groups.iter().enumerate().skip(i) {
                    if other == group {
                        placed[j] = true;
                        order.push(j);
                    }
                }
            }
        }
    }
    order
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Row {
    Header(u32),
    /// Index into the tabs given to `rows`.
    Tab(usize),
}

pub struct TabState {
    pub pinned: bool,
    pub group: Option<u32>,
    pub selected: bool,
}

/// What the sidebar lists: unpinned tabs, a header before each group, and of a collapsed group
/// only the tab in front, so the user never loses sight of the page they are on.
pub fn rows(tabs: &[TabState], collapsed: impl Fn(u32) -> bool) -> Vec<Row> {
    let mut rows = vec![];
    let mut last = None;
    for (i, tab) in tabs.iter().enumerate().filter(|(_, t)| !t.pinned) {
        if let Some(group) = tab.group.filter(|_| tab.group != last) {
            rows.push(Row::Header(group));
        }
        last = tab.group;
        if tab.selected || !tab.group.is_some_and(&collapsed) {
            rows.push(Row::Tab(i));
        }
    }
    rows
}

/// The smallest single replacement that turns `old` into `new`: position, items to remove, and
/// the range of `new` to put there. Keeps a list view from rebuilding rows that did not change.
pub fn splice<T: PartialEq>(old: &[T], new: &[T]) -> Option<(usize, usize, std::ops::Range<usize>)> {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if start == old.len() && start == new.len() {
        return None;
    }
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    Some((start, old.len() - start - end, start..new.len() - end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_joins_and_leaves_groups() {
        assert_eq!(group_after_move(Some(1), None, Some(1)), Some(1), "dropped inside a group");
        assert_eq!(group_after_move(Some(1), Some(2), Some(1)), Some(1), "from one group into another");
        assert_eq!(group_after_move(Some(1), Some(1), None), Some(1), "moved to the end of its own group");
        assert_eq!(group_after_move(None, Some(1), Some(1)), Some(1), "moved to the start of its own group");
        assert_eq!(group_after_move(None, Some(1), None), None, "dragged away");
        assert_eq!(group_after_move(Some(1), None, Some(2)), None, "between two groups");
        assert_eq!(group_after_move(Some(1), None, None), None, "next to a group is not in it");
    }

    #[test]
    fn groups_are_gathered_at_their_first_tab() {
        let (a, b) = (Some(1), Some(2));
        assert_eq!(contiguous(&[None, a, None, a, b, a, b]), [0, 1, 3, 5, 2, 4, 6]);
        assert_eq!(contiguous(&[a, a, None, b]), [0, 1, 2, 3]);
        assert!(contiguous(&[]).is_empty());
    }

    #[test]
    fn sidebar_rows() {
        let tab = |pinned, group, selected| TabState { pinned, group, selected };
        let tabs = [
            tab(true, None, false),
            tab(false, None, false),
            tab(false, Some(1), false),
            tab(false, Some(1), true),
            tab(false, Some(2), false),
            tab(false, None, false),
        ];
        use Row::*;
        assert_eq!(rows(&tabs, |_| false), [Tab(1), Header(1), Tab(2), Tab(3), Header(2), Tab(4), Tab(5)]);
        assert_eq!(rows(&tabs, |_| true), [Tab(1), Header(1), Tab(3), Header(2), Tab(5)]);
    }

    #[test]
    fn splices_are_minimal() {
        assert_eq!(splice(&[1, 2, 3], &[1, 2, 3]), None);
        assert_eq!(splice(&[1, 2, 3], &[1, 3]), Some((1, 1, 1..1)));
        assert_eq!(splice(&[1, 3], &[1, 2, 3]), Some((1, 0, 1..2)));
        assert_eq!(splice(&[1, 2, 3], &[1, 9, 8, 3]), Some((1, 1, 1..3)));
        assert_eq!(splice(&[1, 1], &[1, 1, 1]), Some((2, 0, 2..3)));
        assert_eq!(splice::<u8>(&[], &[]), None);
    }

    #[test]
    fn new_groups_get_fresh_ids_and_spread_colours() {
        let mut groups = vec![];
        for _ in 0..COLORS.len() - 1 {
            groups.push(new_group(&groups));
        }
        let mut colors: Vec<_> = groups.iter().map(|g| g.color).collect();
        colors.dedup();
        assert_eq!(colors.len(), COLORS.len() - 1);
        groups.remove(0);
        assert_eq!(new_group(&groups).id, groups.last().unwrap().id + 1);
        assert_eq!(new_group(&groups).color, 0);
        let old: Group = serde_json::from_str(r#"{"id": 4, "name": "Work", "later": 1}"#).unwrap();
        assert_eq!((old.id, old.label(), old.collapsed), (4, "Work", false));
    }
}
