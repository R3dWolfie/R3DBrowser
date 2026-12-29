//! Ad blocking inside WebKit, as on Linux: the same filter lists, converted by the same code and
//! compiled once to WebKit's own format, which it maps into memory and shares between pages.
//! As there, pages wait until the lists an earlier run compiled have been found again, which
//! takes milliseconds. Nothing waits for a download or for compiling: those lists go to work
//! when they are there.
//!
//! Hiding rules for particular sites are a style sheet, given to pages when such a site is first
//! visited in a run (`Browser::hide_ads_on`).
use crate::net;
use crate::webkit::{Engine, RuleList, Rules};
use anyhow::{Context, Result, anyhow};
use futures_channel::oneshot;
use gtk::{gio, glib};
use r3dbrowser_core::filters::{HTTPS_ONLY, Kept, Lists, MAX_LIST, SiteHiding, VERSION, convert, hiding_css};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

pub struct Blocker {
    rules: Rules,
    folder: PathBuf,
    kept: Kept,
    /// The compiled lists, at work in every page while `on`.
    lists: RefCell<Vec<RuleList>>,
    /// What to hide on particular sites.
    hiding: RefCell<SiteHiding>,
    on: Cell<bool>,
    /// The list that loads addresses over HTTPS, once that was asked for, and whether it is now.
    https: RefCell<Option<RuleList>>,
    https_only: Cell<bool>,
    /// Whether pages may load: the lists of an earlier run are at work, or there are none to wait for.
    read: Cell<bool>,
    /// What waits for that.
    waiting: RefCell<Vec<Box<dyn FnOnce()>>>,
    /// Lists of the user's own that could not be used when they were last fetched, each with the reason.
    pub failed: RefCell<Vec<(String, String)>>,
    /// The lists are being fetched and compiled, and which ones are wanted after that, if others.
    renewing: Cell<bool>,
    wanted: RefCell<Option<Lists>>,
}

impl Blocker {
    /// Asks WebKit for the lists an earlier run compiled into `folder`, and after that renews
    /// them if they are old. Nothing with a WebKit that has no content rule lists. `failed` hears
    /// why there are no lists when there never were any.
    pub fn start(engine: &Engine, folder: PathBuf, on: bool, lists: Lists, failed: impl Fn(&str) + 'static) -> Option<Rc<Self>> {
        let rules = engine.rules(&folder)?;
        let kept = Kept::new(&folder);
        // A few names in a small file, read here and not on another thread: its answer would
        // come only when the main loop next turns, which at the start is after the window has
        // been built and drawn. The first page would wait for all of that.
        let known: Vec<String> = kept.installed().into_iter().filter(|name| name.starts_with(VERSION)).collect();
        let this = Rc::new(Self {
            rules,
            folder,
            kept,
            lists: RefCell::default(),
            hiding: RefCell::default(),
            on: Cell::new(on),
            https: RefCell::default(),
            https_only: Cell::default(),
            // With no lists to find, or none to use, pages have nothing to wait for.
            read: Cell::new(!on || known.is_empty()),
            waiting: RefCell::default(),
            failed: RefCell::default(),
            renewing: Cell::default(),
            wanted: RefCell::default(),
        });
        // Asked now, so that WebKit reads them while the window is being built, and put to work
        // where it answers: a task of the main loop's would hear of it only after the window
        // has been shown.
        let found = Rc::new(RefCell::new(Vec::new()));
        let left = Rc::new(Cell::new(known.len()));
        let (all, answered) = oneshot::channel();
        let all = Rc::new(RefCell::new(Some(all)));
        for name in &known {
            this.rules.lookup(
                name,
                glib::clone!(
                    #[strong]
                    this,
                    #[strong]
                    found,
                    #[strong]
                    left,
                    #[strong]
                    all,
                    move |list| {
                        found.borrow_mut().extend(list);
                        left.set(left.get() - 1);
                        // Answers that come after pages stopped waiting are left out, as lists
                        // may have been compiled since.
                        if left.get() == 0
                            && let Some(all) = all.take()
                            && !all.is_canceled()
                        {
                            this.lists.replace(found.take());
                            this.apply();
                            this.ready();
                            let _ = all.send(());
                        }
                    }
                ),
            );
        }
        glib::spawn_future_local(glib::clone!(
            #[strong]
            this,
            async move {
                let folder = this.folder.clone();
                let none = known.is_empty();
                let kept = Kept::new(&folder);
                let swept = gio::spawn_blocking(move || {
                    let _ = std::fs::create_dir_all(&folder);
                    sweep(&folder, &known);
                });
                // Read beside it: a file of a megabyte. The pages that load first may be without.
                this.hiding.replace(gio::spawn_blocking(move || kept.hiding()).await.unwrap_or_default());
                // WebKit always answers, but should it ever not, pages must still load: without
                // the lists rather than never. They are then compiled again below.
                if !none && glib::future_with_timeout(Duration::from_secs(2), answered).await.is_err() {
                    eprintln!("the ad blocker's lists were not found in time; pages load without them for now");
                }
                this.ready();
                // Before anything is compiled: a new list must not be taken for one out of use.
                let _ = swept.await;
                // Before 0.4.0 the rules for particular sites were not kept.
                if !this.kept.is_stale(&lists, this.lists.borrow().is_empty() || !this.folder.join("hiding.json").exists()) {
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

    /// The style sheet that hides a site's own ads. Often empty.
    pub fn hiding_css(&self, host: &str) -> String {
        hiding_css(&self.hiding.borrow(), host)
    }

    /// Lets the pages load that waited.
    fn ready(&self) {
        self.read.set(true);
        // Taken out first: what waited may load a page, which can come back here.
        let waiting = self.waiting.take();
        waiting.into_iter().for_each(|act| act());
    }

    /// Runs `act` once the lists of an earlier run are at work or are known not to exist: at
    /// once but for the first milliseconds. A page that loads before would load unfiltered.
    pub fn once_read(&self, act: impl FnOnce() + 'static) {
        if self.read.get() { act() } else { self.waiting.borrow_mut().push(Box::new(act)) }
    }

    /// Whether ads are blocked, in the pages that are open too.
    pub fn set_on(&self, on: bool) {
        self.on.set(on);
        self.apply();
    }

    /// Whether addresses are loaded over HTTPS even if they say otherwise.
    pub fn set_https_only(self: &Rc<Self>, on: bool) {
        self.https_only.set(on);
        if !on || self.https.borrow().is_some() {
            return self.apply();
        }
        let this = self.clone();
        self.rules.compile(&format!("{VERSION}-https-only"), HTTPS_ONLY.into(), move |list| {
            this.https.replace(list);
            this.apply();
        });
    }

    fn apply(&self) {
        let (lists, https) = (self.lists.borrow(), self.https.borrow());
        let lists = lists.iter().filter(|_| self.on.get());
        self.rules.set(lists.chain(https.iter().filter(|_| self.https_only.get())));
    }

    /// Downloads the lists and compiles them. If that fails, the lists in use stay.
    async fn update(&self, lists: &Lists) -> Result<()> {
        let fetch = async |url: &str| {
            let url = url.to_string();
            gio::spawn_blocking(move || net::get(&url, MAX_LIST)).await.map_err(|_| anyhow!("the download stopped"))?
        };
        // Lists of the user's own that could not be used are left out, and named in the settings.
        let failed = lists.update(fetch, async |texts| self.install(texts).await).await?;
        self.failed.replace(failed);
        self.kept.set_chosen(lists)?;
        Ok(())
    }

    /// Downloads and compiles these lists now: the user asked, or chose other lists. One at a
    /// time, as compiling takes much memory; what is asked for meanwhile comes after, and its `done`
    /// is never called. The first one's hears how it all went.
    pub fn renew(self: &Rc<Self>, lists: Lists, done: impl FnOnce(Result<(), String>) + 'static) {
        if self.renewing.replace(true) {
            self.wanted.replace(Some(lists));
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            let mut went = this.update(&lists).await;
            loop {
                let Some(next) = this.wanted.take() else { break };
                went = this.update(&next).await;
            }
            this.renewing.set(false);
            done(went.map_err(|why| format!("{why:#}")));
        });
    }

    /// When the lists were last fetched.
    pub fn updated(&self) -> Option<SystemTime> {
        self.kept.updated()
    }

    async fn install(&self, texts: Vec<String>) -> Result<()> {
        #[cfg(test)]
        let start = std::time::Instant::now();
        let (converted, hiding) = gio::spawn_blocking(move || convert(texts)).await.map_err(|_| anyhow!("the lists could not be read"))??;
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
        self.kept.set_hiding(&hiding)?;
        self.kept.set_installed(&names)?;
        self.hiding.replace(hiding);
        self.lists.replace(lists);
        self.apply();
        #[cfg(test)]
        println!("this process after compiling: {}", tests::memory());
        give_back();
        #[cfg(test)]
        println!("and after giving memory back: {}", tests::memory());
        Ok(())
    }

    /// How many compiled lists there are to block with.
    #[cfg(test)]
    pub fn lists(&self) -> usize {
        self.lists.borrow().len()
    }
}

/// Compiling leaves nearly 300 MB in this process's memory that it will not touch again. Windows
/// is asked to take those pages now and not only when memory runs short; the ones still in use
/// come back as they are touched. What the process has reserved stays as it is: compacting the
/// heap was tried and gave nothing back.
fn give_back() {
    // SAFETY: the process is this one, and the call only asks.
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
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
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};

    /// What this process has in memory now, and what it has asked Windows for in all.
    pub fn memory() -> String {
        // SAFETY: the structure is as large as Windows is told.
        let counters = unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
            counters
        };
        format!("working set {} MB, committed {} MB", counters.WorkingSetSize >> 20, counters.PagefileUsage >> 20)
    }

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
