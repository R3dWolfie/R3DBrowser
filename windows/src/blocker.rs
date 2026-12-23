//! Ad blocking inside WebKit, as on Linux: the same filter lists, converted by the same code and
//! compiled once to WebKit's own format, which it maps into memory and shares between pages.
//! No window and no page waits for any of it: the lists go to work when they are there.
//!
//! Hiding rules for particular sites are left out. On Linux they are a style sheet added to the
//! page, and WebKit's C interface has none to add.
use crate::net;
use crate::webkit::{Engine, RuleList, Rules};
use anyhow::{Context, Result, anyhow};
use futures_channel::oneshot;
use gtk::{gio, glib};
use r3dbrowser_core::filters::{Kept, Lists, MAX_LIST, VERSION, convert};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Blocker {
    rules: Rules,
    folder: PathBuf,
    kept: Kept,
    /// The compiled lists, at work in every page while `on`.
    lists: RefCell<Vec<RuleList>>,
    on: Cell<bool>,
}

impl Blocker {
    /// Begins to read the lists an earlier run compiled into `folder`, and after that to renew
    /// them if they are old. Nothing with a WebKit that has no content rule lists. `failed` hears
    /// why there are no lists when there never were any.
    pub fn start(engine: &Engine, folder: PathBuf, on: bool, lists: Lists, failed: impl Fn(&str) + 'static) -> Option<Rc<Self>> {
        let rules = engine.rules(&folder)?;
        let kept = Kept::new(&folder);
        let this = Rc::new(Self { rules, folder, kept, lists: RefCell::default(), on: Cell::new(on) });
        glib::spawn_future_local(glib::clone!(
            #[strong]
            this,
            async move {
                this.load().await;
                if !this.kept.is_stale(&lists, this.lists.borrow().is_empty()) {
                    return;
                }
                let first = this.kept.updated().is_none();
                // After a failure the lists of before keep working, and the next start tries again.
                if let Err(why) = this.update(&lists).await
                    && first
                {
                    failed(&format!("{why:#}"));
                }
            }
        ));
        Some(this)
    }

    /// Whether ads are blocked, in the pages that are open too.
    pub fn set_on(&self, on: bool) {
        self.on.set(on);
        self.apply();
    }

    fn apply(&self) {
        if self.on.get() { self.rules.set(&self.lists.borrow()) } else { self.rules.set(&[]) }
    }

    /// Finds the lists of an earlier run again, which takes no compiling.
    async fn load(&self) {
        let (folder, kept) = (self.folder.clone(), self.kept.clone());
        let known = gio::spawn_blocking(move || {
            let _ = std::fs::create_dir_all(&folder);
            let known: Vec<String> = kept.installed().into_iter().filter(|name| name.starts_with(VERSION)).collect();
            sweep(&folder, &known);
            known
        });
        let mut lists = Vec::new();
        for name in known.await.unwrap_or_default() {
            lists.extend(self.lookup(&name).await);
        }
        self.lists.replace(lists);
        self.apply();
    }

    async fn lookup(&self, name: &str) -> Option<RuleList> {
        let (sender, receiver) = oneshot::channel();
        self.rules.lookup(name, move |list| drop(sender.send(list)));
        receiver.await.ok().flatten()
    }

    /// Downloads the lists and compiles them. If that fails, the lists in use stay.
    async fn update(&self, lists: &Lists) -> Result<()> {
        let fetch = async |url: &str| {
            let url = url.to_string();
            gio::spawn_blocking(move || net::get(&url, MAX_LIST)).await.map_err(|_| anyhow!("the download stopped"))?
        };
        // Lists of the user's own that could not be used are left out; nothing here can add any yet.
        lists.update(fetch, async |texts| self.install(texts).await).await?;
        self.kept.set_chosen(lists)?;
        Ok(())
    }

    async fn install(&self, texts: Vec<String>) -> Result<()> {
        #[cfg(test)]
        let start = std::time::Instant::now();
        let (converted, _) = gio::spawn_blocking(move || convert(texts)).await.map_err(|_| anyhow!("the lists could not be read"))??;
        #[cfg(test)]
        println!("lists converted after {:?}", start.elapsed());
        // New names every time, and the old lists deleted at the next start: Windows lets no file
        // be replaced or deleted while a page process has it mapped.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis());
        let (mut names, mut lists) = (Vec::new(), Vec::new());
        for (id, json) in converted {
            let name = format!("{id}-{now}");
            let (sender, receiver) = oneshot::channel();
            self.rules.compile(&name, json, move |list| drop(sender.send(list)));
            lists.push(receiver.await.ok().flatten().with_context(|| format!("compiling {id}"))?);
            names.push(name);
        }
        #[cfg(test)]
        println!("and compiled after {:?}", start.elapsed());
        self.kept.set_installed(&names)?;
        self.lists.replace(lists);
        self.apply();
        Ok(())
    }

    /// How many compiled lists there are to block with.
    #[cfg(test)]
    pub fn lists(&self) -> usize {
        self.lists.borrow().len()
    }
}

/// Deletes the compiled lists that are no longer in use. At the start only, see `install`.
fn sweep(folder: &Path, keep: &[String]) {
    // How WebKit names the file of a list, before the list's own name.
    const PREFIX: &str = "ContentRuleList-";
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = file.file_name();
        if name.to_string_lossy().strip_prefix(PREFIX).is_some_and(|list| !keep.iter().any(|kept| kept == list)) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lists_out_of_use_are_deleted() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["ContentRuleList-v3-network-0-1", "ContentRuleList-v3-network-0-2", "ContentRuleList-v2-hiding", "updated", "lists"] {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        sweep(folder.path(), &["v3-network-0-2".into()]);
        let mut left: Vec<_> = std::fs::read_dir(folder.path()).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["ContentRuleList-v3-network-0-2", "lists", "updated"]);
    }
}
