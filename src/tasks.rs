//! The task manager: what the browser's processes use, and the tabs that are awake.
//! WebKitGTK does not say which process runs which page, so memory is shown per process and the
//! tabs are listed beside them rather than matched up by guesswork.
use crate::app::App;
use crate::browser::{Browser, host};
use crate::downloads::format_size;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use webkit6::prelude::*;

/// Linux counts process time in hundredths of a second on every architecture GTK runs on.
const TICKS_PER_SECOND: f64 = 100.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    /// Bytes, with shared memory split between its users, so the sum is what the browser costs.
    pub memory: u64,
    /// Processor time used so far, in ticks.
    pub ticks: u64,
}

/// Name, parent and processor time from /proc/PID/stat.
fn parse_stat(stat: &str) -> Option<(String, u32, u64)> {
    // The name is in brackets and may itself hold brackets and spaces.
    let (head, rest) = stat.rsplit_once(')')?;
    let name = head.split_once('(')?.1;
    let fields: Vec<_> = rest.split_whitespace().collect();
    let number = |i: usize| fields.get(i)?.parse::<u64>().ok();
    Some((name.into(), number(1)? as u32, number(11)? + number(12)?))
}

/// Proportional memory in bytes from /proc/PID/smaps_rollup.
fn parse_pss(rollup: &str) -> Option<u64> {
    let line = rollup.lines().find(|l| l.starts_with("Pss:"))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? * 1024)
}

/// Resident memory in bytes from /proc/PID/statm, for when smaps_rollup cannot be read.
fn parse_statm(statm: &str) -> Option<u64> {
    let mut pages = statm.split_whitespace().skip(1).map(|n| n.parse::<u64>().ok());
    let (resident, shared) = (pages.next()??, pages.next()??);
    Some(resident.saturating_sub(shared) * 4096)
}

/// What a process is, from the 15 letters the kernel keeps of its name.
pub fn kind(name: &str) -> &'static str {
    match name {
        n if n.starts_with("WebKitWebProces") => "Web pages",
        n if n.starts_with("WebKitNetworkPr") => "Network",
        n if n.starts_with("WebKitGPUProces") => "Graphics",
        n if n == "bwrap" || n == "xdg-dbus-proxy" || n.ends_with("helper processes") => "Sandbox",
        _ => "Browser",
    }
}

/// `root` and every process started by it, directly or not.
fn family(parents: &HashMap<u32, u32>, root: u32) -> Vec<u32> {
    let descends = |pid: &u32| {
        std::iter::successors(Some(*pid), |p| parents.get(p).copied().filter(|parent| parent != p))
            .take(64)
            .any(|p| p == root)
    };
    let mut family: Vec<_> = parents.keys().copied().filter(descends).collect();
    family.sort();
    family
}

/// Reads /proc. Quick, but file reading all the same: call it off the main thread.
pub fn snapshot(root: u32) -> Vec<Process> {
    let mut stats = HashMap::new();
    let pids = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    for pid in pids.filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok()) {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        if let Some(stat) = parse_stat(&stat) {
            stats.insert(pid, stat);
        }
    }
    let parents: HashMap<u32, u32> = stats.iter().map(|(pid, stat)| (*pid, stat.1)).collect();
    let process = |pid: u32| {
        let (name, _, ticks) = stats.get(&pid)?.clone();
        let read = |file: &str| std::fs::read_to_string(format!("/proc/{pid}/{file}")).unwrap_or_default();
        let memory = parse_pss(&read("smaps_rollup")).or_else(|| parse_statm(&read("statm")))?;
        Some(Process { pid, name, memory, ticks })
    };
    merge_helpers(family(&parents, root).into_iter().filter_map(process).collect())
}

/// What the whole browser takes now, in bytes. Call it off the main thread.
pub fn used() -> u64 {
    snapshot(std::process::id()).iter().map(|p| p.memory).sum()
}

/// What it should take at most, a few busy moments aside: room for two heavy pages.
pub fn budget() -> u64 {
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let total = meminfo.lines().find_map(|l| l.strip_prefix("MemTotal:")?.trim().strip_suffix(" kB")?.parse::<u64>().ok());
    (total.unwrap_or_default() * 1024 / 16).clamp(768 << 20, 1 << 30)
}

/// The sandbox's small helpers as one entry, with process number 0: nobody needs them one by one.
fn merge_helpers(processes: Vec<Process>) -> Vec<Process> {
    let (helpers, mut rest): (Vec<_>, Vec<_>) = processes.into_iter().partition(|p| kind(&p.name) == "Sandbox");
    if !helpers.is_empty() {
        rest.push(Process {
            pid: 0,
            name: format!("{} helper processes", helpers.len()),
            memory: helpers.iter().map(|p| p.memory).sum(),
            ticks: helpers.iter().map(|p| p.ticks).sum(),
        });
    }
    rest
}

/// Share of one processor used between two readings, in percent.
fn cpu_percent(before: u64, after: u64, time: Duration) -> f64 {
    if time.is_zero() {
        return 0.0;
    }
    after.saturating_sub(before) as f64 / TICKS_PER_SECOND / time.as_secs_f64() * 100.0
}

struct Window {
    app: Rc<App>,
    window: adw::Window,
    total: gtk::Label,
    summary: gtk::Label,
    tabs: gtk::ListBox,
    processes: gtk::ListBox,
    /// The last reading, to work out processor use.
    before: RefCell<(Instant, HashMap<u32, u64>)>,
    /// What the tab list shows, to rebuild it only when that changes.
    listed: RefCell<Vec<(adw::TabPage, String, bool)>>,
    rows: RefCell<HashMap<u32, (gtk::Label, gtk::Label)>>,
}

pub fn show(browser: &Rc<Browser>) {
    thread_local!(static OPEN: RefCell<glib::WeakRef<adw::Window>> = RefCell::default());
    if let Some(window) = OPEN.with_borrow(|w| w.upgrade()) {
        return window.present();
    }
    let list = || gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    let heading = |text: &str| gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).margin_top(12).build();
    let total = gtk::Label::builder().label("…").xalign(0.0).css_classes(["title-1", "numeric"]).build();
    let summary = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label"]).build();
    let (tabs, processes) = (list(), list());
    tabs.set_placeholder(Some(&gtk::Label::builder().label("No tab is awake").css_classes(["dim-label"]).margin_top(14).margin_bottom(14).build()));
    let note = gtk::Label::builder()
        .label("Memory is counted per process: WebKit does not tell which process runs which tab. Sleeping tabs use none.")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dim-label", "caption"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();
    let (awake, running) = (heading("Awake Tabs"), heading("Processes"));
    let children: [&gtk::Widget; 7] = [
        total.upcast_ref(),
        summary.upcast_ref(),
        awake.upcast_ref(),
        tabs.upcast_ref(),
        running.upcast_ref(),
        processes.upcast_ref(),
        note.upcast_ref(),
    ];
    children.iter().for_each(|c| content.append(*c));
    let scroll = gtk::ScrolledWindow::builder()
        .child(&adw::Clamp::builder().child(&content).maximum_size(720).build())
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let window = adw::Window::builder()
        .application(&browser.app.gtk)
        .title("Task Manager")
        .default_width(620)
        .default_height(680)
        .content(&toolbar)
        .css_classes(["task-manager"])
        .build();
    OPEN.with_borrow(|w| w.set(Some(&window)));

    let this = Rc::new(Window {
        app: browser.app.clone(),
        window,
        total,
        summary,
        tabs,
        processes,
        before: RefCell::new((Instant::now(), HashMap::new())),
        listed: RefCell::default(),
        rows: RefCell::default(),
    });
    let refresh = clone!(
        #[weak]
        this,
        move || {
            this.list_tabs();
            glib::spawn_future_local(async move {
                let root = std::process::id();
                if let Ok(processes) = gio::spawn_blocking(move || snapshot(root)).await {
                    this.list_processes(&processes);
                }
            });
        }
    );
    refresh();
    let timer = glib::timeout_add_seconds_local(2, {
        let refresh = refresh.clone();
        move || {
            refresh();
            glib::ControlFlow::Continue
        }
    });
    let timer = RefCell::new(Some(timer));
    // `this` lives as long as the window: the handler below is what holds it.
    this.window.clone().connect_close_request(move |_| {
        let _ = &this;
        if let Some(timer) = timer.take() {
            timer.remove();
        }
        glib::Propagation::Proceed
    });
    if let Some(window) = OPEN.with_borrow(|w| w.upgrade()) {
        window.present();
    }
}

impl Window {
    fn list_tabs(self: &Rc<Self>) {
        let windows = self.app.windows.borrow().clone();
        let mut awake = vec![];
        let mut asleep = 0;
        for browser in &windows {
            for tab in browser.pages() {
                match tab.view() {
                    Some(view) => awake.push((browser.clone(), tab.page().clone(), view)),
                    None => asleep += 1,
                }
            }
        }
        let tabs = awake.len() + asleep;
        self.summary.set_text(&format!(
            "used by R3DBrowser — {} of {tabs} {} awake",
            awake.len(),
            if tabs == 1 { "tab" } else { "tabs" }
        ));
        let listed: Vec<_> = awake.iter().map(|(_, page, _)| (page.clone(), page.title().to_string(), page.is_selected())).collect();
        if *self.listed.borrow() == listed {
            return;
        }
        self.listed.replace(listed);
        self.tabs.remove_all();
        for (browser, page, view) in awake {
            let uri = view.uri().unwrap_or_default();
            let mut about = vec![host(&uri)];
            if view.is_playing_audio() {
                about.push("playing sound".into());
            }
            if browser.private {
                about.push("private".into());
            }
            about.retain(|s| !s.is_empty());
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&page.title()))
                .subtitle(glib::markup_escape_text(&about.join(" — ")))
                .title_lines(1)
                .subtitle_lines(1)
                .focusable(false)
                .build();
            let icon = gtk::Image::builder().pixel_size(16).build();
            icon.set_from_gicon(&page.icon().unwrap_or_else(|| gio::ThemedIcon::new("adw-tab-icon-missing-symbolic").upcast()));
            row.add_prefix(&icon);
            let sleep = gtk::Button::builder()
                .label("Put to sleep")
                .valign(gtk::Align::Center)
                .sensitive(!page.is_selected())
                .tooltip_text(if page.is_selected() { "The tab in front of a window cannot sleep" } else { "Frees its memory; the page comes back when you return to it" })
                .build();
            let end = gtk::Button::builder()
                .label("End")
                .valign(gtk::Align::Center)
                .tooltip_text("Stops the page at once")
                .css_classes(["destructive-action"])
                .build();
            sleep.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                browser,
                #[weak]
                page,
                move |_| {
                    browser.sleep_page(&page);
                    this.list_tabs();
                }
            ));
            end.connect_clicked(clone!(
                #[weak]
                view,
                move |_| view.terminate_web_process()
            ));
            row.add_suffix(&sleep);
            row.add_suffix(&end);
            self.tabs.append(&row);
        }
    }

    fn list_processes(&self, processes: &[Process]) {
        let (then, before) = self.before.replace((Instant::now(), processes.iter().map(|p| (p.pid, p.ticks)).collect()));
        let total: u64 = processes.iter().map(|p| p.memory).sum();
        self.total.set_text(&format_size(total));
        let same = processes.len() == self.rows.borrow().len() && processes.iter().all(|p| self.rows.borrow().contains_key(&p.pid));
        if !same {
            self.processes.remove_all();
            self.rows.borrow_mut().clear();
            let mut sorted = processes.to_vec();
            sorted.sort_by_key(|p| std::cmp::Reverse(p.memory));
            for process in sorted {
                let row = adw::ActionRow::builder()
                    .title(kind(&process.name))
                    .subtitle(match process.pid {
                        0 => process.name.clone(),
                        pid => format!("{} — process {pid}", process.name),
                    })
                    .focusable(false)
                    .build();
                let value = |width: i32| {
                    gtk::Label::builder()
                        .xalign(1.0)
                        .width_chars(width)
                        .ellipsize(pango::EllipsizeMode::None)
                        .css_classes(["numeric"])
                        .build()
                };
                let (cpu, memory) = (value(7), value(9));
                cpu.add_css_class("dim-label");
                row.add_suffix(&cpu);
                row.add_suffix(&memory);
                self.processes.append(&row);
                self.rows.borrow_mut().insert(process.pid, (memory, cpu));
            }
        }
        for process in processes {
            if let Some((memory, cpu)) = self.rows.borrow().get(&process.pid) {
                memory.set_text(&format_size(process.memory));
                let used = before.get(&process.pid).map_or(0.0, |b| cpu_percent(*b, process.ticks, then.elapsed()));
                cpu.set_text(&format!("{used:.0}% CPU"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_proc_files() {
        let stat = "4242 (Web Content (x) y) S 17 4242 4242 0 -1 4194560 900 0 3 0 250 50 0 0 20 0 9 0 100 1 2";
        assert_eq!(parse_stat(stat), Some(("Web Content (x) y".into(), 17, 300)));
        assert_eq!(parse_stat("garbage"), None);
        assert_eq!(parse_pss("Rss:  900 kB\nPss:   512 kB\nPss_Dirty: 1 kB\n"), Some(512 * 1024));
        assert_eq!(parse_pss(""), None);
        assert_eq!(parse_statm("5000 300 100 1 0 200 0"), Some(200 * 4096));
    }

    #[test]
    fn finds_the_whole_family_and_nothing_else() {
        let parents = HashMap::from([(1, 0), (10, 1), (11, 10), (12, 11), (20, 1), (21, 20), (30, 30)]);
        assert_eq!(family(&parents, 10), [10, 11, 12]);
        assert_eq!(family(&parents, 30), [30]);
        assert!(family(&parents, 99).is_empty());
    }

    #[test]
    fn sandbox_helpers_are_one_entry() {
        let process = |pid, name: &str, memory| Process { pid, name: name.into(), memory, ticks: 1 };
        let merged = merge_helpers(vec![process(1, "R3DBrowser", 500), process(2, "bwrap", 3), process(3, "xdg-dbus-proxy", 4)]);
        assert_eq!(merged, [process(1, "R3DBrowser", 500), Process { pid: 0, name: "2 helper processes".into(), memory: 7, ticks: 2 }]);
        assert_eq!(kind(&merged[1].name), "Sandbox");
        assert_eq!(merge_helpers(vec![process(1, "R3DBrowser", 500)]).len(), 1);
    }

    #[test]
    fn processor_share() {
        assert_eq!(cpu_percent(100, 150, Duration::from_secs(1)), 50.0);
        assert_eq!(cpu_percent(100, 300, Duration::from_secs(1)), 200.0, "two cores busy");
        assert_eq!(cpu_percent(100, 150, Duration::ZERO), 0.0);
    }

    #[test]
    fn this_process_is_in_its_own_snapshot() {
        let me = std::process::id();
        let processes = snapshot(me);
        assert!(processes.iter().any(|p| p.pid == me && p.memory > 0));
        assert_eq!(kind("WebKitWebProces"), "Web pages");
        assert_eq!(kind("R3DBrowser"), "Browser");
    }
}
