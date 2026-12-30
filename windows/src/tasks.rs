//! The task manager: what the browser's processes use, and the tabs that are awake. As on Linux,
//! memory is shown for each process and the tabs are listed beside them.
use crate::address::host;
use crate::browser::Browser;
use crate::shared::Shared;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

/// Windows counts process time in ten millionths of a second.
const TICKS_PER_SECOND: f64 = 10_000_000.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    /// Bytes that are this process's alone, so the sum is what the browser costs.
    pub memory: u64,
    /// Processor time used so far, in ticks.
    pub ticks: u64,
}

/// What a process is, from the name of its program.
pub fn kind(name: &str) -> &'static str {
    match name.to_ascii_lowercase().as_str() {
        "webkitwebprocess.exe" => "Web pages",
        "webkitnetworkprocess.exe" => "Network",
        "webkitgpuprocess.exe" => "Graphics",
        _ => "Browser",
    }
}

/// `root` and every process started by it, directly or not.
fn family(parents: &HashMap<u32, u32>, root: u32) -> Vec<u32> {
    let descends = |pid: &u32| std::iter::successors(Some(*pid), |p| parents.get(p).copied().filter(|parent| parent != p)).take(64).any(|p| p == root);
    let mut family: Vec<_> = parents.keys().copied().filter(descends).collect();
    family.sort();
    family
}

/// Every process there is: its number, its parent's, and the name of its program.
fn all() -> Vec<(u32, u32, String)> {
    let mut found = vec![];
    // SAFETY: plain calls. The entry says how large it is, and the list is closed again.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(list, &mut entry);
        while more != 0 {
            let length = entry.szExeFile.iter().position(|letter| *letter == 0).unwrap_or(entry.szExeFile.len());
            found.push((entry.th32ProcessID, entry.th32ParentProcessID, String::from_utf16_lossy(&entry.szExeFile[..length])));
            more = Process32NextW(list, &mut entry);
        }
        CloseHandle(list);
    }
    found
}

/// The memory that is a process's alone, and the processor time it has used.
fn measure(pid: u32) -> Option<(u64, u64)> {
    let ticks = |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    // SAFETY: plain calls that fill in what they are given, on a process that is closed again.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        // What it holds of the computer's memory right now and shares with nobody, as Windows' own
        // Task Manager counts. What it has set aside is many times that: WebKit reserves plenty.
        let mut memory: PROCESS_MEMORY_COUNTERS_EX2 = std::mem::zeroed();
        let mut asked = |size: usize| GetProcessMemoryInfo(process, (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(), size as u32) != 0;
        // A Windows 10 without its later updates knows only the shorter answer, with what is shared.
        let exact = asked(size_of::<PROCESS_MEMORY_COUNTERS_EX2>());
        let measured = exact || asked(size_of::<PROCESS_MEMORY_COUNTERS>());
        let used = if exact { memory.PrivateWorkingSetSize } else { memory.WorkingSetSize };
        let (mut made, mut ended, mut inside, mut own) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let timed = GetProcessTimes(process, &mut made, &mut ended, &mut inside, &mut own) != 0;
        CloseHandle(process);
        (measured && timed).then(|| (used as u64, ticks(inside) + ticks(own)))
    }
}

/// Asks Windows about the browser's processes. Quick, but call it off the main thread all the same.
pub fn snapshot(root: u32) -> Vec<Process> {
    let all = all();
    // A process can outlive its parent, whose number Windows then gives to another: only one that
    // is the browser's own program or WebKit's counts as started by it.
    let ours = |name: &str| kind(name) != "Browser" || name.eq_ignore_ascii_case("R3DBrowser.exe");
    let parents: HashMap<u32, u32> = all.iter().map(|(pid, parent, _)| (*pid, *parent)).collect();
    let names: HashMap<u32, &str> = all.iter().map(|(pid, _, name)| (*pid, name.as_str())).collect();
    let process = |pid: u32| {
        let name = names.get(&pid).filter(|name| pid == root || ours(name))?;
        let (memory, ticks) = measure(pid)?;
        Some(Process { pid, name: name.to_string(), memory, ticks })
    };
    family(&parents, root).into_iter().filter_map(process).collect()
}

/// Share of one processor used between two readings, in percent.
fn cpu_percent(before: u64, after: u64, time: Duration) -> f64 {
    if time.is_zero() {
        return 0.0;
    }
    after.saturating_sub(before) as f64 / TICKS_PER_SECOND / time.as_secs_f64() * 100.0
}

/// As the Linux version writes sizes: in thousands, with a decimal while that says something.
pub fn format_size(bytes: u64) -> String {
    let units = ["bytes", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 999.5 && unit < units.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} bytes"),
        _ if value < 99.95 => format!("{value:.1} {}", units[unit]),
        _ => format!("{value:.0} {}", units[unit]),
    }
}

struct Window {
    app: Rc<Shared>,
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
    if let Some(window) = OPEN.with_borrow(|open| open.upgrade()) {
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
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_top(6).margin_bottom(24).margin_start(18).margin_end(18).build();
    let (awake, running) = (heading("Awake Tabs"), heading("Processes"));
    let children: [&gtk::Widget; 7] = [total.upcast_ref(), summary.upcast_ref(), awake.upcast_ref(), tabs.upcast_ref(), running.upcast_ref(), processes.upcast_ref(), note.upcast_ref()];
    children.iter().for_each(|child| content.append(*child));
    let scroll = gtk::ScrolledWindow::builder().child(&adw::Clamp::builder().child(&content).maximum_size(720).build()).hscrollbar_policy(gtk::PolicyType::Never).build();
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let window = adw::Window::builder().title("Task Manager").default_width(620).default_height(680).content(&toolbar).css_classes(["task-manager"]).build();
    window.set_application(browser.window().application().as_ref());
    OPEN.with_borrow(|open| open.set(Some(&window)));

    let app: &Rc<Shared> = browser;
    let this = Rc::new(Window {
        app: app.clone(),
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
    if let Some(window) = OPEN.with_borrow(|open| open.upgrade()) {
        window.present();
    }
}

impl Window {
    fn list_tabs(self: &Rc<Self>) {
        let windows = self.app.windows.borrow().clone();
        let mut awake = vec![];
        let mut asleep = 0;
        for browser in &windows {
            // Of every workspace. Both sides of a split view are in front.
            for tab in browser.all_pages() {
                let in_front = browser.on_screen(&tab);
                match tab.view() {
                    Some(view) => awake.push((browser.clone(), tab.clone(), view, in_front || tab.in_pip())),
                    None => asleep += 1,
                }
            }
        }
        let tabs = awake.len() + asleep;
        self.summary.set_text(&format!("used by R3DBrowser — {} of {tabs} {} awake", awake.len(), if tabs == 1 { "tab" } else { "tabs" }));
        let listed: Vec<_> = awake.iter().map(|(_, tab, _, front)| (tab.page().clone(), tab.page().title().to_string(), *front)).collect();
        if *self.listed.borrow() == listed {
            return;
        }
        self.listed.replace(listed);
        r3dbrowser_widgets::clear(&self.tabs);
        for (browser, tab, view, front) in awake {
            let page = tab.page();
            let mut about = vec![host(&view.uri())];
            if view.plays_sound() {
                about.push("playing sound".into());
            }
            if browser.private {
                about.push("private".into());
            }
            about.extend(tab.accounts.container.get().and_then(|id| browser.containers().get(id)).map(|container| container.label().to_string()));
            about.retain(|part| !part.is_empty());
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
                .sensitive(!front)
                .tooltip_text(if front { "The tab in front of a window cannot sleep" } else { "Frees its memory; the page comes back when you return to it" })
                .build();
            let end = gtk::Button::builder().label("End").valign(gtk::Align::Center).tooltip_text("Stops the page at once").css_classes(["destructive-action"]).build();
            sleep.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                #[weak]
                tab,
                move |_| {
                    tab.sleep();
                    this.list_tabs();
                }
            ));
            end.connect_clicked(clone!(
                #[weak]
                view,
                move |_| view.end()
            ));
            row.add_suffix(&sleep);
            row.add_suffix(&end);
            self.tabs.append(&row);
        }
    }

    fn list_processes(&self, processes: &[Process]) {
        let (then, before) = self.before.replace((Instant::now(), processes.iter().map(|process| (process.pid, process.ticks)).collect()));
        let total: u64 = processes.iter().map(|process| process.memory).sum();
        self.total.set_text(&format_size(total));
        let same = processes.len() == self.rows.borrow().len() && processes.iter().all(|process| self.rows.borrow().contains_key(&process.pid));
        if !same {
            self.processes.remove_all();
            self.rows.borrow_mut().clear();
            let mut sorted = processes.to_vec();
            sorted.sort_by_key(|process| std::cmp::Reverse(process.memory));
            for process in sorted {
                let row = adw::ActionRow::builder().title(kind(&process.name)).subtitle(format!("{} — process {}", process.name, process.pid)).focusable(false).build();
                let value = |width: i32| gtk::Label::builder().xalign(1.0).width_chars(width).ellipsize(pango::EllipsizeMode::None).css_classes(["numeric"]).build();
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
                let used = before.get(&process.pid).map_or(0.0, |before| cpu_percent(*before, process.ticks, then.elapsed()));
                cpu.set_text(&format!("{used:.0}% CPU"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_finds_itself_and_what_it_started() {
        let this = std::process::id();
        let found = snapshot(this);
        let own = found.iter().find(|process| process.pid == this).expect("this process is among them");
        assert!(own.memory > 1 << 20 && kind(&own.name) == "Browser", "{own:?}");
        // Children of children count, strangers do not, and a parent that names itself ends the search.
        let parents: HashMap<u32, u32> = [(1, 0), (10, 1), (11, 10), (12, 11), (20, 2), (30, 30)].into();
        assert_eq!(family(&parents, 10), [10, 11, 12]);
        assert_eq!(family(&parents, 30), [30]);
        assert_eq!((kind("WebKitWebProcess.exe"), kind("WebKitNetworkProcess.exe"), kind("WebKitGPUProcess.exe"), kind("R3DBrowser.exe")), ("Web pages", "Network", "Graphics", "Browser"));
        assert_eq!(cpu_percent(0, 5_000_000, Duration::from_secs(1)), 50.0);
        assert_eq!((format_size(999), format_size(1500), format_size(123_456_789)), ("999 bytes".into(), "1.5 kB".into(), "123 MB".into()));
    }
}
