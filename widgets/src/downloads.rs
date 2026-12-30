//! Downloads: the list all windows share, the toolbar button with its progress ring, and the panel.
//! Getting them is the part of each version.
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use r3dbrowser_core::address::{host, safe_name};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// What the list asks of a window of the browser.
pub trait Host: Sized + 'static {
    fn downloads(&self) -> &Rc<Downloads>;
    fn is_private(&self) -> bool;
    fn window(&self) -> gtk::Window;
    /// Where downloads go unless the user is asked.
    fn folder(&self) -> PathBuf;
    /// Gets a file again that did not come, or was cancelled.
    fn fetch(self: &Rc<Self>, uri: &str);
}

/// How many finished downloads are remembered.
const KEPT: usize = 200;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum State {
    Active,
    Done,
    Failed(String),
    Cancelled,
}

pub struct Item {
    /// Empty if that is nobody's business.
    pub uri: String,
    pub path: RefCell<String>,
    pub received: Cell<u64>,
    /// 0 while the server has not said.
    pub total: Cell<u64>,
    pub state: RefCell<State>,
    /// Bytes per second, smoothed.
    pub speed: Cell<f64>,
    sample: Cell<(Instant, u64)>,
    /// 0 for normal windows; private windows see only their own downloads.
    scope: usize,
    /// Ends it early. Gone once it has come to its end.
    cancel: RefCell<Option<Box<dyn Fn()>>>,
    /// Unix seconds.
    when: i64,
}

/// A finished download as kept in downloads.json.
#[derive(Serialize, Deserialize)]
struct Saved {
    uri: String,
    path: String,
    size: u64,
    state: State,
    when: i64,
}

pub struct Downloads {
    file: PathBuf,
    /// Newest first.
    items: RefCell<Vec<Rc<Item>>>,
    buttons: RefCell<Vec<Weak<dyn Follows>>>,
    ticking: Cell<bool>,
}

/// A button that shows how the downloads are getting on.
trait Follows {
    /// `list` when some were added, removed or finished.
    fn refresh(&self, list: bool);
}

fn scope<H: Host>(browser: &Rc<H>) -> usize {
    if browser.is_private() { Rc::as_ptr(browser) as usize } else { 0 }
}

impl Item {
    pub fn name(&self) -> String {
        let path = self.path.borrow();
        let name = Path::new(&*path).file_name().map(|n| n.to_string_lossy().into_owned());
        // A file name on disk can hold anything, and so can an address.
        safe_name(&name.unwrap_or_else(|| self.uri.rsplit('/').next().unwrap_or_default().to_string()))
    }

    pub fn active(&self) -> bool {
        *self.state.borrow() == State::Active
    }

    /// The line under the name.
    pub fn status(&self) -> String {
        let (received, total) = (self.received.get(), self.total.get());
        match &*self.state.borrow() {
            State::Active => progress_text(received, total, self.speed.get()),
            State::Done if !Path::new(&*self.path.borrow()).exists() => {
                format!("{} — File moved or deleted", format_size(received))
            }
            State::Done => [format_size(received), host(&self.uri)].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" — "),
            State::Failed(error) => format!("Failed — {error}"),
            State::Cancelled => "Cancelled".into(),
        }
    }

    /// The way to end it early, while it is running.
    pub fn set_cancel(&self, cancel: impl Fn() + 'static) {
        self.cancel.replace(Some(Box::new(cancel)));
    }

    pub fn cancel(&self) {
        // Taken out first: it may end the download, and with it this, at once.
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}

impl Downloads {
    pub fn load(file: &Path) -> Rc<Self> {
        let saved: Vec<Saved> =
            std::fs::read(file).ok().and_then(|json| serde_json::from_slice(&json).ok()).unwrap_or_default();
        let item = |s: Saved| {
            Rc::new(Item {
                uri: s.uri,
                path: RefCell::new(s.path),
                received: Cell::new(s.size),
                total: Cell::new(s.size),
                // One that was still running when the browser stopped did not finish.
                state: RefCell::new(if s.state == State::Active { State::Cancelled } else { s.state }),
                speed: Cell::default(),
                sample: Cell::new((Instant::now(), 0)),
                scope: 0,
                cancel: RefCell::default(),
                when: s.when,
            })
        };
        Rc::new(Self {
            file: file.into(),
            items: RefCell::new(saved.into_iter().map(item).collect()),
            buttons: RefCell::default(),
            ticking: Cell::default(),
        })
    }

    /// The downloads a window shows.
    pub fn items<H: Host>(&self, browser: &Rc<H>) -> Vec<Rc<Item>> {
        let scope = scope(browser);
        self.items.borrow().iter().filter(|i| i.scope == scope).cloned().collect()
    }

    /// Lists a download that a window has started.
    pub fn add<H: Host>(self: &Rc<Self>, browser: &Rc<H>, uri: &str) -> Rc<Item> {
        let item = Rc::new(Item {
            uri: uri.into(),
            path: RefCell::default(),
            received: Cell::default(),
            total: Cell::default(),
            state: RefCell::new(State::Active),
            speed: Cell::default(),
            sample: Cell::new((Instant::now(), 0)),
            scope: scope(browser),
            cancel: RefCell::default(),
            when: glib::DateTime::now_utc().map_or(0, |t| t.to_unix()),
        });
        self.items.borrow_mut().insert(0, item.clone());
        self.changed(true);
        self.tick();
        item
    }

    /// A download has come to its end, however it ended.
    pub fn ended(&self, item: &Item, state: State) {
        item.cancel.take();
        item.state.replace(state);
        self.save();
        self.changed(true);
    }

    pub fn changed(&self, list: bool) {
        let buttons: Vec<_> = self.buttons.borrow().iter().filter_map(Weak::upgrade).collect();
        self.buttons.borrow_mut().retain(|b| b.strong_count() > 0);
        buttons.iter().for_each(|b| b.refresh(list));
    }

    /// Writes the finished downloads of normal windows. Nothing from a private window is kept.
    pub fn save(&self) {
        let saved: Vec<_> = self
            .items
            .borrow()
            .iter()
            .filter(|i| i.scope == 0 && !i.active())
            .take(KEPT)
            .map(|i| Saved {
                uri: i.uri.clone(),
                path: i.path.borrow().clone(),
                size: i.received.get(),
                state: i.state.borrow().clone(),
                when: i.when,
            })
            .collect();
        let Ok(json) = serde_json::to_vec(&saved) else { return };
        let file = self.file.clone();
        gio::spawn_blocking(move || {
            let new = file.with_extension("json.new");
            if std::fs::write(&new, json).is_ok() {
                let _ = std::fs::rename(new, file);
            }
        });
    }

    pub fn remove(&self, item: &Rc<Item>) {
        self.items.borrow_mut().retain(|i| !Rc::ptr_eq(i, item));
        self.save();
        self.changed(true);
    }

    pub fn clear_finished<H: Host>(&self, browser: &Rc<H>) {
        let scope = scope(browser);
        self.items.borrow_mut().retain(|i| i.scope != scope || i.active());
        self.save();
        self.changed(true);
    }

    /// A private window takes its downloads with it.
    pub fn window_closed<H: Host>(&self, browser: &Rc<H>) {
        if !browser.is_private() {
            return;
        }
        self.items(browser).iter().for_each(|item| item.cancel());
        let scope = scope(browser);
        self.items.borrow_mut().retain(|i| i.scope != scope);
    }

    /// Measures speed twice a second while anything is downloading.
    fn tick(self: &Rc<Self>) {
        if self.ticking.replace(true) {
            return;
        }
        glib::timeout_add_local(
            Duration::from_millis(500),
            clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    let active: Vec<_> = this.items.borrow().iter().filter(|i| i.active()).cloned().collect();
                    for item in &active {
                        let (then, before) = item.sample.get();
                        let now = item.received.get();
                        item.speed.set(smooth(item.speed.get(), now.saturating_sub(before), then.elapsed()));
                        item.sample.set((Instant::now(), now));
                    }
                    this.changed(false);
                    if active.is_empty() {
                        this.ticking.set(false);
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                }
            ),
        );
    }
}

// ---- Words and numbers ----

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

pub fn format_duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds.div_ceil(60)),
        _ => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
    }
}

fn progress_text(received: u64, total: u64, speed: f64) -> String {
    let mut parts = vec![if total > 0 {
        format!("{} of {}", format_size(received), format_size(total))
    } else {
        format_size(received)
    }];
    if speed >= 1.0 {
        parts.push(format!("{}/s", format_size(speed as u64)));
        if total > received {
            parts.push(format!("{} left", format_duration(((total - received) as f64 / speed).ceil() as u64)));
        }
    }
    parts.join(" — ")
}

/// The new speed estimate after `bytes` more arrived over `time`.
fn smooth(speed: f64, bytes: u64, time: Duration) -> f64 {
    if time.is_zero() {
        return speed;
    }
    let now = bytes as f64 / time.as_secs_f64();
    if speed == 0.0 { now } else { speed * 0.7 + now * 0.3 }
}

/// Whether opening the file can run code. Such files get a warning first.
pub fn is_dangerous(name: &str) -> bool {
    const RUNS: &[&str] = &[
        "appimage", "apk", "bash", "bat", "bin", "cmd", "com", "deb", "desktop", "dmg", "elf", "exe", "flatpak",
        "flatpakref", "jar", "js", "ksh", "msi", "pkg", "pl", "ps1", "py", "rb", "rpm", "run", "scr", "sh", "snap", "vbs",
        "zsh",
    ];
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
    extension.is_some_and(|e| RUNS.contains(&e.as_str()))
}

// ---- The button and its panel ----

pub struct Button<H: Host> {
    pub root: gtk::MenuButton,
    browser: Weak<H>,
    ring: gtk::DrawingArea,
    /// Share of the running downloads that has arrived; negative if their size is unknown.
    fraction: Cell<f64>,
    pub popover: gtk::Popover,
    list: gtk::ListBox,
    clear: gtk::Button,
    rows: RefCell<Vec<Row>>,
    /// It is to open as soon as it has a place. Until then nothing says so, and with an empty list it would be hidden.
    opening: Rc<Cell<bool>>,
}

struct Row {
    item: Rc<Item>,
    bar: gtk::ProgressBar,
    status: gtk::Label,
}

impl<H: Host> Button<H> {
    pub fn new(browser: &Rc<H>) -> Rc<Self> {
        let ring = gtk::DrawingArea::builder().can_target(false).css_classes(["download-ring"]).build();
        let overlay = gtk::Overlay::builder()
            .child(&gtk::Image::from_icon_name("folder-download-symbolic"))
            .width_request(24)
            .height_request(24)
            .build();
        overlay.add_overlay(&ring);

        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["downloads"]).build();
        let empty = gtk::Label::builder().label("No downloads").css_classes(["dim-label"]).margin_top(24).margin_bottom(24).build();
        list.set_placeholder(Some(&empty));
        let scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(460)
            .build();
        let title = gtk::Label::builder().label("Downloads").xalign(0.0).hexpand(true).css_classes(["heading"]).build();
        let clear = gtk::Button::builder().label("Clear finished").css_classes(["flat"]).build();
        let top = gtk::Box::builder().spacing(8).margin_start(8).build();
        top.append(&title);
        top.append(&clear);
        let panel = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).width_request(400).build();
        panel.append(&top);
        panel.append(&scroll);
        let folder = gtk::Button::builder().label("Open Downloads Folder").css_classes(["flat"]).build();
        panel.append(&folder);
        let popover = gtk::Popover::builder().child(&panel).css_classes(["downloads-panel"]).build();
        let root = gtk::MenuButton::builder()
            .child(&overlay)
            .popover(&popover)
            .tooltip_text("Downloads")
            .visible(false)
            .css_classes(["flat"])
            .build();

        let this = Rc::new(Self {
            root,
            browser: Rc::downgrade(browser),
            ring,
            fraction: Cell::new(0.0),
            popover,
            list,
            clear,
            rows: RefCell::default(),
            opening: Rc::default(),
        });
        this.ring.set_draw_func(clone!(
            #[weak]
            this,
            move |ring, cr, width, height| {
                let fraction = this.fraction.get();
                if fraction == 0.0 {
                    return;
                }
                let color = ring.color();
                let radius = width.min(height) as f64 / 2.0 - 1.5;
                let turn = std::f64::consts::TAU;
                cr.set_line_width(2.0);
                cr.set_source_rgba(color.red() as f64, color.green() as f64, color.blue() as f64, 0.25);
                cr.arc(width as f64 / 2.0, height as f64 / 2.0, radius, 0.0, turn);
                let _ = cr.stroke();
                // Of unknown size: a quarter, to show that something is going on.
                let share = if fraction < 0.0 { 0.25 } else { fraction.min(1.0) };
                cr.set_source_rgba(color.red() as f64, color.green() as f64, color.blue() as f64, 1.0);
                cr.arc(width as f64 / 2.0, height as f64 / 2.0, radius, -turn / 4.0, -turn / 4.0 + turn * share);
                let _ = cr.stroke();
            }
        ));
        this.clear.connect_clicked(clone!(
            #[weak]
            browser,
            move |_| browser.downloads().clear_finished(&browser)
        ));
        folder.connect_clicked(clone!(
            #[weak]
            browser,
            #[weak]
            this,
            move |_| {
                this.popover.popdown();
                let folder = gtk::FileLauncher::new(Some(&gio::File::for_path(browser.folder())));
                folder.launch(Some(&browser.window()), gio::Cancellable::NONE, |_| {});
            }
        ));
        this.popover.connect_closed(clone!(
            #[weak]
            this,
            move |_| this.refresh(false)
        ));
        let follows: Weak<dyn Follows> = Rc::downgrade(&this) as Weak<dyn Follows>;
        browser.downloads().buttons.borrow_mut().push(follows);
        this.refresh(true);
        this
    }

    pub fn show(&self) {
        self.refresh(true); // Whether a file is still where it was saved may have changed.
        self.opening.set(true);
        self.root.set_visible(true); // Also with nothing to list.
        // By way of the button, which knows then that it is open.
        if self.root.width() > 0 {
            self.root.popup();
            return self.opening.set(false);
        }
        // The panel goes under the button, which has no place in the toolbar yet.
        let opening = self.opening.clone();
        self.root.add_tick_callback(move |root, _| {
            if root.width() == 0 {
                return glib::ControlFlow::Continue;
            }
            root.popup();
            opening.set(false);
            glib::ControlFlow::Break
        });
    }

    /// What the panel lists, as it is shown.
    pub fn listed(&self) -> Vec<Rc<Item>> {
        self.rows.borrow().iter().map(|row| row.item.clone()).collect()
    }

    /// What it says of each, or that there is none.
    pub fn said(&self) -> Vec<String> {
        let nothing = self.list.first_child().and_downcast::<gtk::Label>().map(|label| label.text().into());
        self.rows.borrow().iter().map(|row| row.status.text().into()).chain(nothing).collect()
    }

    fn fill(&self, browser: &Rc<H>, items: &[Rc<Item>]) {
        crate::clear(&self.list);
        let rows = items.iter().map(|item| {
            let (row, widget) = self.row(browser, item);
            self.list.append(&widget);
            row
        });
        let rows = rows.collect();
        self.rows.replace(rows);
    }

    fn row(&self, browser: &Rc<H>, item: &Rc<Item>) -> (Row, gtk::ListBoxRow) {
        let name = item.name();
        let (kind, _) = gio::content_type_guess(Some(&name), None::<&[u8]>);
        let icon = gtk::Image::builder().gicon(&gio::content_type_get_symbolic_icon(&kind)).pixel_size(24).build();
        let title = gtk::Label::builder().label(&name).xalign(0.0).ellipsize(pango::EllipsizeMode::Middle).build();
        let status = gtk::Label::builder()
            .label(item.status())
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption", "numeric"])
            .build();
        let (received, total) = (item.received.get(), item.total.get());
        let bar = gtk::ProgressBar::builder()
            .fraction(if total > 0 { received as f64 / total as f64 } else { 0.0 })
            .visible(item.active())
            .build();
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).valign(gtk::Align::Center).build();
        text.append(&title);
        text.append(&bar);
        text.append(&status);
        let line = gtk::Box::builder().spacing(10).css_classes(["download"]).build();
        line.append(&icon);
        line.append(&text);

        let downloads = browser.downloads().clone();
        let add = |icon: &str, tooltip: &str, run: Box<dyn Fn(&Rc<H>, &Rc<Item>)>| {
            let button = gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).css_classes(["flat"]).build();
            button.set_valign(gtk::Align::Center);
            button.connect_clicked(clone!(
                #[weak]
                browser,
                #[weak]
                item,
                move |_| run(&browser, &item)
            ));
            line.append(&button);
        };
        let remove = {
            let downloads = downloads.clone();
            Box::new(move |_: &Rc<H>, item: &Rc<Item>| downloads.remove(item))
        };
        let state = item.state.borrow().clone();
        match state {
            State::Active => add(
                "process-stop-symbolic",
                "Cancel",
                Box::new(|_, item| item.cancel()),
            ),
            State::Done => {
                if Path::new(&*item.path.borrow()).exists() {
                    let popover = self.popover.downgrade();
                    add("go-jump-symbolic", "Open", Box::new(move |browser, item| open(browser, item, popover.upgrade())));
                    add(
                        "folder-symbolic",
                        "Show in folder",
                        Box::new(|browser, item| {
                            let file = gtk::FileLauncher::new(Some(&gio::File::for_path(&*item.path.borrow())));
                            file.open_containing_folder(Some(&browser.window()), gio::Cancellable::NONE, |_| {});
                        }),
                    );
                } else {
                    title.add_css_class("dim-label");
                }
                add("edit-clear-symbolic", "Remove from the list", remove);
            }
            State::Failed(_) | State::Cancelled => {
                if !item.uri.is_empty() {
                    let downloads = downloads.clone();
                    add(
                        "view-refresh-symbolic",
                        "Try again",
                        Box::new(move |browser, item| {
                            downloads.remove(item);
                            browser.fetch(&item.uri);
                        }),
                    );
                }
                add("edit-clear-symbolic", "Remove from the list", remove);
            }
        }
        let widget = gtk::ListBoxRow::builder().child(&line).activatable(false).focusable(false).tooltip_text(&*item.path.borrow()).build();
        (Row { item: item.clone(), bar, status }, widget)
    }
}

impl<H: Host> Follows for Button<H> {
    fn refresh(&self, list: bool) {
        let Some(browser) = self.browser.upgrade() else { return };
        let items = browser.downloads().items(&browser);
        let active: Vec<_> = items.iter().filter(|i| i.active()).collect();
        let (received, total) = active.iter().fold((0, 0), |(r, t), i| (r + i.received.get(), t + i.total.get()));
        let fraction = match (active.is_empty(), active.iter().any(|i| i.total.get() == 0)) {
            (true, _) => 0.0,
            (_, true) => -1.0,
            _ => (received as f64 / total as f64).max(0.01),
        };
        self.fraction.set(fraction);
        self.ring.queue_draw();
        self.root.set_visible(!items.is_empty() || self.popover.is_visible() || self.opening.get());
        self.root.set_tooltip_text(Some(&match active.len() {
            0 => "Downloads".to_string(),
            n if fraction > 0.0 => format!("{n} downloading — {:.0}%", fraction * 100.0),
            n => format!("{n} downloading"),
        }));
        if active.is_empty() {
            self.root.remove_css_class("downloading");
        } else {
            self.root.add_css_class("downloading");
        }
        self.clear.set_sensitive(items.iter().any(|i| !i.active()));
        // Also while it is closed: the button opens it without a word to anyone.
        if list || self.rows.borrow().len() != items.len() {
            self.fill(&browser, &items);
        } else if self.popover.is_visible() {
            for row in self.rows.borrow().iter().filter(|r| r.item.active()) {
                let (received, total) = (row.item.received.get(), row.item.total.get());
                if total > 0 {
                    row.bar.set_fraction(received as f64 / total as f64);
                } else {
                    row.bar.pulse();
                }
                row.status.set_text(&row.item.status());
            }
        }
    }
}

/// Opens a downloaded file with its program, after a warning if the file itself is a program.
/// Only ever on request: a download never opens by itself.
fn open<H: Host>(browser: &Rc<H>, item: &Rc<Item>, list: Option<gtk::Popover>) {
    let launch = {
        let (window, path) = (browser.window(), item.path.borrow().clone());
        move || {
            let file = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
            file.launch(Some(&window), gio::Cancellable::NONE, |_| {});
        }
    };
    if !is_dangerous(&item.name()) {
        return launch();
    }
    if let Some(list) = list {
        list.popdown();
    }
    let body = format!(
        "{} is a program or script. It can do anything you can do on this computer. Open it only if you trust where it came from.",
        item.name()
    );
    let dialog = adw::AlertDialog::new(Some("Open This File?"), Some(&body));
    dialog.add_responses(&[("cancel", "Cancel"), ("open", "Open")]);
    dialog.set_response_appearance("open", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(Some("open"), move |_, _| launch());
    dialog.present(crate::over(&browser.window()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_times_read_well() {
        for (bytes, text) in [(0, "0 bytes"), (999, "999 bytes"), (1000, "1.0 kB"), (1_234_567, "1.2 MB"), (150_000_000, "150 MB"), (2_500_000_000, "2.5 GB")] {
            assert_eq!(format_size(bytes), text);
        }
        for (seconds, text) in [(0, "0 s"), (59, "59 s"), (61, "2 min"), (3600, "1 h 0 min"), (5000, "1 h 23 min")] {
            assert_eq!(format_duration(seconds), text);
        }
        assert_eq!(progress_text(1_000_000, 4_000_000, 500_000.0), "1.0 MB of 4.0 MB — 500 kB/s — 6 s left");
        assert_eq!(progress_text(1_000_000, 0, 500_000.0), "1.0 MB — 500 kB/s");
        assert_eq!(progress_text(0, 4_000_000, 0.0), "0 bytes of 4.0 MB");
    }

    #[test]
    fn speed_is_smoothed() {
        let second = Duration::from_secs(1);
        assert_eq!(smooth(0.0, 1000, second), 1000.0);
        assert_eq!(smooth(1000.0, 2000, second), 1300.0);
        assert_eq!(smooth(1000.0, 500, Duration::ZERO), 1000.0);
    }

    #[test]
    fn programs_and_scripts_are_dangerous() {
        for name in ["setup.EXE", "install.sh", "tool.AppImage", "a.tar.deb", "run.py", "x.desktop"] {
            assert!(is_dangerous(name), "{name}");
        }
        for name in ["photo.jpg", "report.pdf", "archive.tar.gz", "sh", "notes.txt", "exe"] {
            assert!(!is_dangerous(name), "{name}");
        }
    }

    #[test]
    fn finished_downloads_are_kept_but_unfinished_ones_are_not_resumed() {
        let dir = std::env::temp_dir().join(format!("r3dbrowser-downloads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("downloads.json");
        let saved = |state| Saved { uri: "https://a.test/f.zip".into(), path: "/tmp/f.zip".into(), size: 7, state, when: 1 };
        let list = vec![saved(State::Done), saved(State::Active), saved(State::Failed("No space".into()))];
        std::fs::write(&file, serde_json::to_vec(&list).unwrap()).unwrap();
        let downloads = Downloads::load(&file);
        let states: Vec<_> = downloads.items.borrow().iter().map(|i| i.state.borrow().clone()).collect();
        assert_eq!(states, [State::Done, State::Cancelled, State::Failed("No space".into())]);
        assert_eq!(downloads.items.borrow()[0].name(), "f.zip");
        assert!(Downloads::load(&dir.join("missing.json")).items.borrow().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
