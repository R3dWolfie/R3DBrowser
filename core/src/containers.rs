//! Containers: tabs that keep their own cookies and site data, so that one site can be signed in to
//! with several accounts. The list is in `containers.json`; a container's data is in
//! `containers/<id>` of the profile and of the cache. History, bookmarks, passwords and per-site
//! settings are shared by all of them. What a version does with them is its own: src/containers.rs
//! on Linux, windows/src/containers.rs there.
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

/// The colours of groups of tabs, and the pictures a workspace can have too.
pub use crate::groups::COLORS;
pub use crate::workspaces::SHAPES as ICONS;

/// Longer names would push the address out of its bar.
pub const NAME_LENGTH: usize = 24;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Container {
    /// Never used again once its container is deleted: the directory is named after it.
    pub id: u32,
    pub name: String,
    /// Index into `COLORS`.
    pub color: usize,
    /// A name from `ICONS`.
    pub icon: String,
}

impl Container {
    pub fn label(&self) -> &str {
        if self.name.trim().is_empty() { "Unnamed container" } else { self.name.trim() }
    }

    /// The CSS class that sets `--container` to this container's colour.
    pub fn class(&self) -> String {
        format!("container-{}", self.color % COLORS.len())
    }

    pub fn rgb(&self) -> [u8; 3] {
        COLORS[self.color % COLORS.len()].1
    }

    /// The shape of its picture, as an SVG path in a square of 16.
    pub fn shape(&self) -> &'static str {
        ICONS.iter().find(|i| i.0 == self.icon).unwrap_or(&ICONS[ICONS.len() - 1]).2
    }
}

/// One class per colour, each setting `--container`.
pub fn css() -> String {
    let rule = |(i, (_, [r, g, b])): (usize, &(&str, [u8; 3]))| format!(".container-{i} {{ --container: rgb({r} {g} {b}); }}\n");
    COLORS.iter().enumerate().map(rule).collect()
}

/// What a new profile starts with, as Firefox does.
fn defaults() -> Vec<Container> {
    let container = |id, name: &str, color, icon: &str| Container { id, name: name.into(), color, icon: icon.into() };
    vec![
        container(1, "Personal", 5, "person"),
        container(2, "Work", 1, "briefcase"),
        container(3, "Banking", 3, "bank"),
        container(4, "Shopping", 7, "cart"),
    ]
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    next: u32,
    containers: Vec<Container>,
}

/// The containers there are.
pub struct List {
    file: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    list: RefCell<Vec<Container>>,
    next: Cell<u32>,
}

impl List {
    pub fn load(data_dir: &Path, cache_dir: &Path) -> Self {
        let file = data_dir.join("containers.json");
        let saved: Option<Saved> = std::fs::read(&file).ok().and_then(|json| serde_json::from_slice(&json).ok());
        let (list, next) = match saved {
            Some(mut saved) => {
                let mut seen = std::collections::HashSet::new();
                saved.containers.retain(|c| c.id > 0 && seen.insert(c.id));
                let above = saved.containers.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                (saved.containers, saved.next.max(above))
            }
            None => (defaults(), 5),
        };
        Self { file, data: data_dir.join("containers"), cache: cache_dir.join("containers"), list: RefCell::new(list), next: Cell::new(next) }
    }

    pub fn all(&self) -> Vec<Container> {
        self.list.borrow().clone()
    }

    pub fn get(&self, id: u32) -> Option<Container> {
        self.list.borrow().iter().find(|c| c.id == id).cloned()
    }

    /// Where a container keeps its data, and its cache.
    pub fn dirs(&self, id: u32) -> (PathBuf, PathBuf) {
        (self.data.join(id.to_string()), self.cache.join(id.to_string()))
    }

    fn save(&self) -> std::io::Result<()> {
        let saved = Saved { next: self.next.get(), containers: self.all() };
        // Write, then rename: a crash midway must not lose the list.
        let new = self.file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(&saved)?)?;
        std::fs::rename(new, &self.file)
    }

    /// A new container in the colour used least so far.
    pub fn add(&self, name: &str) -> std::io::Result<Container> {
        let uses = |color: usize| self.list.borrow().iter().filter(|c| c.color == color).count();
        let color = (0..COLORS.len() - 1).min_by_key(|c| uses(*c)).unwrap_or(0); // Grey only by choice.
        let container = Container { id: self.next.get(), name: name.into(), color, icon: "circle".into() };
        self.next.set(container.id + 1);
        self.list.borrow_mut().push(container.clone());
        self.save()?;
        Ok(container)
    }

    pub fn edit(&self, id: u32, edit: impl FnOnce(&mut Container)) -> std::io::Result<()> {
        let before = self.all();
        if let Some(container) = self.list.borrow_mut().iter_mut().find(|c| c.id == id) {
            edit(container);
            container.name = container.name.chars().take(NAME_LENGTH).collect();
        }
        if before == self.all() { Ok(()) } else { self.save() }
    }

    /// Takes a container off the list. Its data is the caller's to remove.
    pub fn remove(&self, id: u32) -> std::io::Result<()> {
        self.list.borrow_mut().retain(|c| c.id != id);
        self.save()
    }

    /// Removes directories no container owns: of one deleted while WebKit still wrote to it, or
    /// whose removal failed.
    pub fn remove_strays(&self) {
        let known: Vec<String> = self.list.borrow().iter().map(|c| c.id.to_string()).collect();
        let roots = [self.data.clone(), self.cache.clone()];
        gio::spawn_blocking(move || {
            for root in roots {
                for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
                    if !known.iter().any(|id| entry.file_name().to_str() == Some(id)) {
                        let _ = std::fs::remove_dir_all(entry.path());
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::tempdir;

    #[test]
    fn the_list_starts_with_four_and_is_kept() {
        let dir = tempdir().unwrap();
        let containers = List::load(dir.path(), &dir.path().join("cache"));
        let names: Vec<_> = containers.all().iter().map(|c| c.name.clone()).collect();
        assert_eq!(names, ["Personal", "Work", "Banking", "Shopping"]);
        assert!(!dir.path().join("containers.json").exists(), "nothing is written until something changes");
        assert!(containers.all().iter().all(|c| ICONS.iter().any(|i| i.0 == c.icon) && c.color < COLORS.len()));

        let school = containers.add("School").unwrap();
        assert_eq!((school.id, school.color), (5, 0), "a new one takes the next number and an unused colour");
        containers.edit(2, |c| (c.name, c.color) = ("An employer with a very long name indeed".into(), 8)).unwrap();
        assert_eq!(containers.get(2).unwrap().name, "An employer with a very ");
        containers.edit(1, |c| c.name = "  ".into()).unwrap();
        assert_eq!(containers.get(1).unwrap().label(), "Unnamed container");
        assert_eq!(containers.get(2).unwrap().class(), "container-8");
        assert_eq!(containers.dirs(5).0, dir.path().join("containers").join("5"));

        // A deleted container's number is not given out again: its directory may still be there.
        containers.remove(5).unwrap();
        let again = List::load(dir.path(), &dir.path().join("cache"));
        assert_eq!(again.all(), containers.all());
        assert_eq!(again.add("").unwrap().id, 6);
        assert!(again.get(5).is_none());
    }

    #[test]
    fn a_damaged_list_is_repaired() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("containers.json");
        std::fs::write(&file, r#"{"next":2,"containers":[{"id":7,"name":"A"},{"id":7,"name":"B"},{"id":0,"name":"C"}]}"#).unwrap();
        let containers = List::load(dir.path(), dir.path());
        assert_eq!(containers.all().len(), 1);
        assert_eq!(containers.add("").unwrap().id, 8, "never the number of a container there is");
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(List::load(dir.path(), dir.path()).all().len(), 4);
        assert!(css().contains(".container-0 { --container: rgb("));
    }
}
