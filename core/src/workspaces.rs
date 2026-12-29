//! Workspaces: separate sets of tabs, such as Work, Games and School. This is the list, kept in
//! `workspaces.json`; every window shows one of them and has its own tabs in each. Nothing of it
//! is synced. No GTK widgets here.
use crate::groups::COLORS;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

/// The workspace of a private window, which has only the one and never shows it.
pub const NONE: u32 = 0;
/// The workspace every profile starts with, and where tabs from before workspaces are.
pub const HOME: u32 = 1;
/// Longer names would not fit the switcher.
const NAME_LENGTH: usize = 24;

/// The pictures a container can have, which a workspace can have too: the name in the file, the one people see, and the shape as
/// an SVG path in a square of 16.
pub const SHAPES: &[(&str, &str, &str)] = &[
    ("person", "Person", "M8 2a3 3 0 1 0 0 6a3 3 0 1 0 0-6z M2.5 14.5c0-3.2 2.4-5.3 5.5-5.3s5.5 2.1 5.5 5.3z"),
    (
        "briefcase",
        "Briefcase",
        "M2.5 5h11a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1z \
         M5.3 5V3.5a1.2 1.2 0 0 1 1.2-1.2h3a1.2 1.2 0 0 1 1.2 1.2V5H9.3V3.7H6.7V5z M7 8.2h2v1.6H7z",
    ),
    ("bank", "Bank", "M8 1.5L14.5 5.3v1.2h-13V5.3z M3 7.5h2V12H3z M7 7.5h2V12H7z M11 7.5h2V12h-2z M1.5 13h13v1.5h-13z"),
    (
        "cart",
        "Cart",
        "M1 2h2.2l.5 2H14.5L13 9.5H5.2l.4 1.5H13v1.5H4.3L2 3.5H1z \
         M5.5 13a1.2 1.2 0 1 0 0 2.4a1.2 1.2 0 1 0 0-2.4z M11.5 13a1.2 1.2 0 1 0 0 2.4a1.2 1.2 0 1 0 0-2.4z",
    ),
    ("house", "House", "M8 1.8L14.8 8H13v6H9.5v-4h-3v4H3V8H1.2z"),
    ("heart", "Heart", "M8 14S1.5 9.8 1.5 5.6A3.4 3.4 0 0 1 8 4.2a3.4 3.4 0 0 1 6.5 1.4C14.5 9.8 8 14 8 14z"),
    ("star", "Star", "M8 2L9.59 6.32L14.18 6.49L10.57 9.33L11.82 13.76L8 11.2L4.18 13.76L5.43 9.33L1.82 6.49L6.41 6.32z"),
    ("circle", "Circle", "M8 2.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z"),
];

/// The pictures a workspace can have besides an emoji: the name in the file, the one people see,
/// and the shape as an SVG path in a square of 16. The first eight are those of containers.
pub fn icons() -> Vec<(&'static str, &'static str, &'static str)> {
    let mut icons = vec![
        ("book", "Book", "M2 2.5h4.5A1.5 1.5 0 0 1 8 4v9.5a1.5 1.5 0 0 0-1.5-1.5H2z M14 2.5H9.5A1.5 1.5 0 0 0 8 4v9.5a1.5 1.5 0 0 1 1.5-1.5H14z"),
        (
            "gamepad",
            "Gamepad",
            "M4.5 4h7a3.5 3.5 0 0 1 3.4 4.3l-.7 3a2 2 0 0 1-3.5.8L9.5 10.5h-3L5.3 12.1a2 2 0 0 1-3.5-.8l-.7-3A3.5 3.5 0 0 1 4.5 4z \
             M4 6.2h1.4v1.1h1.1v1.4H5.4v1.1H4V8.7H2.9V7.3H4z M10.6 6.4a1 1 0 1 0 0 2a1 1 0 1 0 0-2z",
        ),
        ("music", "Music", "M6 2.5l7.5-1.5v9.3a2.2 2.2 0 1 1-1.5-2.1V4.3L7.5 5.2v6.6a2.2 2.2 0 1 1-1.5-2.1z"),
        ("code", "Code", "M5.6 3.6L1.2 8l4.4 4.4l1.1-1.1L3.4 8l3.3-3.3z M10.4 3.6L14.8 8l-4.4 4.4l-1.1-1.1L12.6 8L9.3 4.7z"),
    ];
    let shared = SHAPES.iter().filter(|i| i.0 != "circle" && i.0 != "house");
    icons.splice(0..0, shared.copied());
    icons.insert(0, *SHAPES.iter().find(|i| i.0 == "house").expect("containers have a house"));
    icons.push(*SHAPES.iter().find(|i| i.0 == "circle").expect("containers have a circle"));
    icons
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Workspace {
    /// Never used again once its workspace is deleted: session files and the archive name it.
    pub id: u32,
    pub name: String,
    /// A name from `icons`, or else an emoji.
    pub icon: String,
    /// Index into `groups::COLORS`.
    pub color: usize,
    /// The container new tabs open in, if any.
    pub container: Option<u32>,
}

impl Workspace {
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() { "Unnamed workspace" } else { self.name.trim() }
    }

    /// The CSS class that sets `--group` to this workspace's colour.
    pub fn class(&self) -> String {
        format!("group-{}", self.color % COLORS.len())
    }

    /// The shape of its picture, unless that is an emoji.
    pub fn shape(&self) -> Option<&'static str> {
        icons().iter().find(|i| i.0 == self.icon).map(|i| i.2)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    next: u32,
    workspaces: Vec<Workspace>,
}

fn home() -> Workspace {
    Workspace { id: HOME, name: "Home".into(), icon: "house".into(), color: 0, container: None }
}

/// What a file holds, made usable: ids are unique and not `NONE`, and there is a workspace.
fn checked(saved: Option<Saved>) -> (Vec<Workspace>, u32) {
    let Some(mut saved) = saved else { return (vec![home()], HOME + 1) };
    let mut seen = std::collections::HashSet::new();
    saved.workspaces.retain(|w| w.id != NONE && seen.insert(w.id));
    if saved.workspaces.is_empty() {
        saved.workspaces.push(home());
    }
    let above = saved.workspaces.iter().map(|w| w.id).max().unwrap_or(HOME) + 1;
    (saved.workspaces, saved.next.max(above))
}

/// The neighbour of `current` in `ids`, around the ends.
pub fn neighbour(ids: &[u32], current: u32, forward: bool) -> Option<u32> {
    let at = ids.iter().position(|id| *id == current)?;
    let step = if forward { 1 } else { ids.len() - 1 };
    ids.get((at + step) % ids.len()).copied().filter(|id| *id != current)
}

/// The workspaces there are.
pub struct Workspaces {
    file: PathBuf,
    list: RefCell<Vec<Workspace>>,
    next: Cell<u32>,
}

impl Workspaces {
    pub fn load(data_dir: &Path) -> Self {
        let file = data_dir.join("workspaces.json");
        let saved = std::fs::read(&file).ok().and_then(|json| serde_json::from_slice(&json).ok());
        let (list, next) = checked(saved);
        Self { file, list: RefCell::new(list), next: Cell::new(next) }
    }

    pub fn all(&self) -> Vec<Workspace> {
        self.list.borrow().clone()
    }

    pub fn ids(&self) -> Vec<u32> {
        self.list.borrow().iter().map(|w| w.id).collect()
    }

    pub fn get(&self, id: u32) -> Option<Workspace> {
        self.list.borrow().iter().find(|w| w.id == id).cloned()
    }

    /// The one that stands in for a workspace that is gone.
    pub fn first(&self) -> u32 {
        self.list.borrow().first().map_or(HOME, |w| w.id)
    }

    fn save(&self) -> std::io::Result<()> {
        let saved = Saved { next: self.next.get(), workspaces: self.all() };
        // Write, then rename: a crash midway must not lose the list.
        let new = self.file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(&saved)?)?;
        std::fs::rename(new, &self.file)
    }

    /// A new workspace in the colour used least so far.
    pub fn add(&self, name: &str) -> std::io::Result<Workspace> {
        let uses = |color: usize| self.list.borrow().iter().filter(|w| w.color == color).count();
        let color = (0..COLORS.len() - 1).min_by_key(|c| uses(*c)).unwrap_or(0); // Grey only by choice.
        let workspace = Workspace { id: self.next.get(), name: name.into(), icon: "circle".into(), color, container: None };
        self.next.set(workspace.id + 1);
        self.list.borrow_mut().push(workspace.clone());
        self.save()?;
        Ok(workspace)
    }

    pub fn edit(&self, id: u32, edit: impl FnOnce(&mut Workspace)) -> std::io::Result<()> {
        let before = self.all();
        if let Some(workspace) = self.list.borrow_mut().iter_mut().find(|w| w.id == id) {
            edit(workspace);
            workspace.name = workspace.name.chars().take(NAME_LENGTH).collect();
        }
        if before == self.all() { Ok(()) } else { self.save() }
    }

    /// Takes a workspace off the list. The last one stays.
    pub fn remove(&self, id: u32) -> std::io::Result<bool> {
        if self.list.borrow().len() < 2 || self.get(id).is_none() {
            return Ok(false);
        }
        self.list.borrow_mut().retain(|w| w.id != id);
        self.save()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_starts_with_home_and_keeps_what_is_made() {
        let dir = crate::testing::tempdir().unwrap();
        let workspaces = Workspaces::load(dir.path());
        assert_eq!(workspaces.all(), [home()]);
        assert!(!workspaces.remove(HOME).unwrap(), "the last workspace cannot go");
        let work = workspaces.add("Work").unwrap();
        let games = workspaces.add("Games").unwrap();
        assert_eq!((work.id, games.id), (2, 3));
        assert_ne!(work.color, games.color);
        workspaces.edit(work.id, |w| (w.icon, w.container, w.name) = ("🧪".into(), Some(2), "x".repeat(40))).unwrap();
        assert!(workspaces.remove(games.id).unwrap());

        let again = Workspaces::load(dir.path());
        assert_eq!(again.ids(), [HOME, work.id]);
        let work = again.get(work.id).unwrap();
        assert_eq!((work.icon.as_str(), work.container, work.name.len(), work.shape()), ("🧪", Some(2), NAME_LENGTH, None));
        assert_eq!(again.add("School").unwrap().id, 4, "a deleted workspace's number is not used again");
        assert!(again.remove(HOME).unwrap(), "Home can go while another is left");
        assert_eq!(again.first(), work.id);
    }

    #[test]
    fn a_damaged_list_still_has_a_workspace() {
        let saved = |json: &str| checked(serde_json::from_str(json).ok());
        assert_eq!(saved("not json").0, [home()]);
        assert_eq!(saved(r#"{"workspaces": []}"#).0, [home()]);
        let (list, next) = saved(r#"{"next": 2, "workspaces": [{"id": 0}, {"id": 7, "name": "A"}, {"id": 7, "name": "B"}]}"#);
        assert_eq!((list.len(), list[0].name.as_str(), next), (1, "A", 8));
    }

    #[test]
    fn switching_goes_around_the_ends() {
        assert_eq!(neighbour(&[1, 4, 9], 1, true), Some(4));
        assert_eq!(neighbour(&[1, 4, 9], 9, true), Some(1));
        assert_eq!(neighbour(&[1, 4, 9], 1, false), Some(9));
        assert_eq!(neighbour(&[1], 1, true), None);
        assert_eq!(neighbour(&[1, 4], 5, true), None);
    }

    #[test]
    fn every_picture_is_a_shape() {
        let icons = icons();
        assert_eq!(icons[0].0, "house");
        let mut names: Vec<_> = icons.iter().map(|i| i.0).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), icons.len());
        assert!(Workspace { icon: "gamepad".into(), ..home() }.shape().is_some());
    }
}
