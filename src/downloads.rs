//! Downloads: the list all windows share, the toolbar button with its progress ring, and the panel.
use crate::browser::{Browser, free_path, host};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib, pango};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use webkit6::{Download, DownloadError};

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
    download: RefCell<Option<Download>>,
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
    buttons: RefCell<Vec<Weak<Button>>>,
    ticking: Cell<bool>,
    /// Where files go instead of the Downloads folder. Tests set it.
    pub folder: RefCell<Option<PathBuf>>,
}

fn scope(browser: &Rc<Browser>) -> usize {
    if browser.private { Rc::as_ptr(browser) as usize } else { 0 }
}

impl Item {
    pub fn name(&self) -> String {
        let path = self.path.borrow();
        let name = Path::new(&*path).file_name().map(|n| n.to_string_lossy().into_owned());
        name.unwrap_or_else(|| self.uri.rsplit('/').next().unwrap_or_default().to_string())
    }

    fn active(&self) -> bool {
        *self.state.borrow() == State::Active
    }

    /// The line under the name.
    fn status(&self) -> String {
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
                download: RefCell::default(),
                when: s.when,
            })
        };
        Rc::new(Self {
            file: file.into(),
            items: RefCell::new(saved.into_iter().map(item).collect()),
            buttons: RefCell::default(),
            ticking: Cell::default(),
            folder: RefCell::default(),
        })
    }

    /// The downloads a window shows.
    pub fn items(&self, browser: &Rc<Browser>) -> Vec<Rc<Item>> {
        let scope = scope(browser);
        self.items.borrow().iter().filter(|i| i.scope == scope).cloned().collect()
    }

    fn changed(&self, list: bool) {
        let buttons: Vec<_> = self.buttons.borrow().iter().filter_map(Weak::upgrade).collect();
        self.buttons.borrow_mut().retain(|b| b.strong_count() > 0);
        buttons.iter().for_each(|b| b.refresh(list));
    }

    /// Writes the finished downloads of normal windows. Nothing from a private window is kept.
    fn save(&self) {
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

    fn remove(&self, item: &Rc<Item>) {
        self.items.borrow_mut().retain(|i| !Rc::ptr_eq(i, item));
        self.save();
        self.changed(true);
    }

    fn clear_finished(&self, browser: &Rc<Browser>) {
        let scope = scope(browser);
        self.items.borrow_mut().retain(|i| i.scope != scope || i.active());
        self.save();
        self.changed(true);
    }

    /// A private window takes its downloads with it.
    pub fn window_closed(&self, browser: &Rc<Browser>) {
        if !browser.private {
            return;
        }
        for item in self.items(browser) {
            let download = item.download.take();
            if let Some(download) = download {
                download.cancel();
            }
        }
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

/// Follows a download that WebKit has started in a window.
pub fn start(browser: &Rc<Browser>, download: &Download) {
    let downloads = browser.app.downloads.clone();
    let item = Rc::new(Item {
        uri: download.request().and_then(|r| r.uri()).unwrap_or_default().into(),
        path: RefCell::default(),
        received: Cell::default(),
        total: Cell::default(),
        state: RefCell::new(State::Active),
        speed: Cell::default(),
        sample: Cell::new((Instant::now(), 0)),
        scope: scope(browser),
        download: RefCell::new(Some(download.clone())),
        when: glib::DateTime::now_utc().map_or(0, |t| t.to_unix()),
    });
    downloads.items.borrow_mut().insert(0, item.clone());
    downloads.changed(true);
    downloads.tick();

    download.connect_decide_destination(clone!(
        #[weak]
        downloads,
        #[upgrade_or]
        false,
        move |download, suggested| {
            let folder = downloads.folder.borrow().clone();
            let folder = folder
                .or_else(|| glib::user_special_dir(glib::UserDirectory::Downloads))
                .unwrap_or_else(glib::home_dir);
            download.set_destination(&free_path(&folder, suggested).to_string_lossy());
            true
        }
    ));
    download.connect_created_destination(clone!(
        #[weak]
        downloads,
        #[weak]
        item,
        move |_, path| {
            item.path.replace(path.into());
            downloads.changed(true);
        }
    ));
    download.connect_response_notify(clone!(
        #[weak]
        item,
        move |download| item.total.set(download.response().map_or(0, |r| r.content_length()))
    ));
    download.connect_received_data(clone!(
        #[weak]
        item,
        move |download, _| item.received.set(download.received_data_length())
    ));
    download.connect_failed(clone!(
        #[weak]
        item,
        move |_, error| {
            let cancelled = error.matches(DownloadError::CancelledByUser);
            item.state.replace(if cancelled { State::Cancelled } else { State::Failed(error.message().into()) });
        }
    ));
    download.connect_finished(clone!(
        #[weak]
        browser,
        #[weak]
        item,
        move |download| {
            let downloads = &browser.app.downloads;
            item.download.take();
            item.received.set(download.received_data_length());
            if item.active() {
                item.state.replace(State::Done);
                browser.toast(&format!("Downloaded {}", item.name()));
            } else {
                // WebKit leaves what it had received; half a file is of no use.
                let path = PathBuf::from(&*item.path.borrow());
                gio::spawn_blocking(move || std::fs::remove_file(path));
                if let State::Failed(error) = &*item.state.borrow() {
                    browser.toast(&format!("Download failed: {error}"));
                }
            }
            downloads.save();
            downloads.changed(true);
        }
    ));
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

pub struct Button {
    pub root: gtk::MenuButton,
    browser: Weak<Browser>,
    ring: gtk::DrawingArea,
    /// Share of the running downloads that has arrived; negative if their size is unknown.
    fraction: Cell<f64>,
    popover: gtk::Popover,
    list: gtk::ListBox,
    clear: gtk::Button,
    rows: RefCell<Vec<Row>>,
}

struct Row {
    item: Rc<Item>,
    bar: gtk::ProgressBar,
    status: gtk::Label,
}

impl Button {
    pub fn new(browser: &Rc<Browser>) -> Rc<Self> {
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
            move |_| browser.app.downloads.clear_finished(&browser)
        ));
        this.popover.connect_closed(clone!(
            #[weak]
            this,
            move |_| this.refresh(false)
        ));
        browser.app.downloads.buttons.borrow_mut().push(Rc::downgrade(&this));
        this.refresh(true);
        this
    }

    pub fn show(&self) {
        self.root.set_visible(true);
        self.refresh(true); // Whether a file is still where it was saved may have changed.
        self.popover.popup();
    }

    /// Follows the downloads; `list` when some were added, removed or finished.
    fn refresh(&self, list: bool) {
        let Some(browser) = self.browser.upgrade() else { return };
        let items = browser.app.downloads.items(&browser);
        let active: Vec<_> = items.iter().filter(|i| i.active()).collect();
        let (received, total) = active.iter().fold((0, 0), |(r, t), i| (r + i.received.get(), t + i.total.get()));
        let fraction = match (active.is_empty(), active.iter().any(|i| i.total.get() == 0)) {
            (true, _) => 0.0,
            (_, true) => -1.0,
            _ => (received as f64 / total as f64).max(0.01),
        };
        self.fraction.set(fraction);
        self.ring.queue_draw();
        self.root.set_visible(!items.is_empty() || self.popover.is_visible());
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
        if list && self.popover.is_visible() || self.rows.borrow().len() != items.len() {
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

    fn fill(&self, browser: &Rc<Browser>, items: &[Rc<Item>]) {
        self.list.remove_all();
        let rows = items.iter().map(|item| {
            let (row, widget) = self.row(browser, item);
            self.list.append(&widget);
            row
        });
        let rows = rows.collect();
        self.rows.replace(rows);
    }

    fn row(&self, browser: &Rc<Browser>, item: &Rc<Item>) -> (Row, gtk::ListBoxRow) {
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

        let downloads = browser.app.downloads.clone();
        let add = |icon: &str, tooltip: &str, run: Box<dyn Fn(&Rc<Browser>, &Rc<Item>)>| {
            let button = crate::browser::button(icon, tooltip);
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
            Box::new(move |_: &Rc<Browser>, item: &Rc<Item>| downloads.remove(item))
        };
        let state = item.state.borrow().clone();
        match state {
            State::Active => add(
                "process-stop-symbolic",
                "Cancel",
                Box::new(|_, item| {
                    let download = item.download.borrow().clone();
                    if let Some(download) = download {
                        download.cancel();
                    }
                }),
            ),
            State::Done => {
                if Path::new(&*item.path.borrow()).exists() {
                    add("go-jump-symbolic", "Open", Box::new(open));
                    add(
                        "folder-symbolic",
                        "Show in folder",
                        Box::new(|browser, item| {
                            let file = gtk::FileLauncher::new(Some(&gio::File::for_path(&*item.path.borrow())));
                            file.open_containing_folder(Some(&browser.window), gio::Cancellable::NONE, |_| {});
                        }),
                    );
                } else {
                    title.add_css_class("dim-label");
                }
                add("edit-clear-symbolic", "Remove from the list", remove);
            }
            State::Failed(_) | State::Cancelled => {
                let downloads = downloads.clone();
                add(
                    "view-refresh-symbolic",
                    "Try again",
                    Box::new(move |browser, item| {
                        downloads.remove(item);
                        browser.session.download_uri(&item.uri);
                    }),
                );
                add("edit-clear-symbolic", "Remove from the list", remove);
            }
        }
        let widget = gtk::ListBoxRow::builder().child(&line).activatable(false).focusable(false).tooltip_text(&*item.path.borrow()).build();
        (Row { item: item.clone(), bar, status }, widget)
    }
}

/// Opens a downloaded file with its program, after a warning if the file itself is a program.
/// Only ever on request: a download never opens by itself.
fn open(browser: &Rc<Browser>, item: &Rc<Item>) {
    let launch = {
        let (window, path) = (browser.window.clone(), item.path.borrow().clone());
        move || {
            let file = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
            file.launch(Some(&window), gio::Cancellable::NONE, |_| {});
        }
    };
    if !is_dangerous(&item.name()) {
        return launch();
    }
    if let Some(button) = browser.downloads_button() {
        button.popover.popdown();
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
    dialog.present(Some(&browser.window));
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

    #[gtk::test]
    #[ignore]
    fn real_downloads() {
        use crate::testing::{self, page, serve, until};
        let (data, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (_server, base, _) = serve(|path, message| {
            if path.starts_with("/file/") {
                message.response_headers().unwrap().append("Content-Disposition", "attachment");
                message.set_response(Some("application/octet-stream"), soup::MemoryUse::Copy, &[7; 5000]);
            } else {
                page(message, "<!doctype html><title>Files</title>");
            }
        });
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            app.downloads.folder.replace(Some(folder.path().into()));
            let browser = app.front();
            let button = browser.downloads_button().unwrap();
            assert!(!button.root.is_visible(), "the button shows before there is a download");
            let done = |browser: &Rc<Browser>, count: usize| {
                let items = app.downloads.items(browser);
                items.len() == count && !items[0].active()
            };

            browser.navigate(&format!("{base}/file/report.pdf"));
            until("the download", || done(&browser, 1)).await;
            let item = app.downloads.items(&browser)[0].clone();
            assert_eq!((item.name().as_str(), item.received.get(), item.state.borrow().clone()), ("report.pdf", 5000, State::Done));
            assert_eq!(std::fs::read(folder.path().join("report.pdf")).unwrap(), [7; 5000]);
            assert_eq!(item.status(), "5.0 kB — 127.0.0.1");
            assert!(button.root.is_visible());

            // The same name again gets a new file; the first is not overwritten.
            browser.navigate(&format!("{base}/file/report.pdf"));
            until("the second download", || done(&browser, 2)).await;
            assert!(folder.path().join("report (1).pdf").exists());

            // One that fails says so, and leaves no half file.
            browser.session.download_uri("http://127.0.0.1:9/gone.zip");
            until("the failed download", || done(&browser, 3)).await;
            let failed = app.downloads.items(&browser)[0].clone();
            assert!(matches!(&*failed.state.borrow(), State::Failed(_)), "{:?}", failed.state.borrow());
            assert!(failed.status().starts_with("Failed — "));
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);

            // One that is cancelled, here while the server keeps silent.
            let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            browser.session.download_uri(&format!("http://{}/never.bin", silent.local_addr().unwrap()));
            until("the slow download to start", || app.downloads.items(&browser).len() == 4).await;
            let slow = app.downloads.items(&browser)[0].clone();
            assert!(slow.active() && button.root.has_css_class("downloading"));
            let download = slow.download.borrow().clone().expect("a running download can be cancelled");
            download.cancel();
            until("the cancelled download", || *slow.state.borrow() == State::Cancelled).await;
            assert!(!button.root.has_css_class("downloading"));

            // A private window's download is its own, and is never written down.
            let private = browser.app.open_window(true);
            private.open("", true);
            private.window.present();
            private.navigate(&format!("{base}/file/secret.txt"));
            until("the private download", || done(&private, 1)).await;
            assert_eq!(app.downloads.items(&browser).len(), 4);
            assert!(private.downloads_button().unwrap().root.is_visible());
            let file = data.path().join("downloads.json");
            until("the list to be saved", || std::fs::read_to_string(&file).is_ok_and(|s| s.contains("never.bin"))).await;
            testing::pause(300).await;
            let saved = std::fs::read_to_string(&file).unwrap();
            assert!(saved.contains("report (1).pdf") && !saved.contains("secret"), "{saved}");
            assert_eq!(Downloads::load(&file).items.borrow().len(), 4);

            // The panel lists them, newest first, and can forget them.
            button.show();
            assert_eq!(button.rows.borrow().len(), 4);
            assert_eq!(button.rows.borrow()[3].item.name(), "report.pdf");
            app.downloads.remove(&item);
            assert_eq!(button.rows.borrow().len(), 3);
            assert!(folder.path().join("report.pdf").exists(), "removing from the list deleted the file");
            app.downloads.clear_finished(&browser);
            assert!(app.downloads.items(&browser).is_empty() && app.downloads.items(&private).len() == 1);
            button.popover.popdown();
            until("the button to go", || !button.root.is_visible()).await;
            private.window.close();
            assert!(app.downloads.items.borrow().is_empty());
        });
    }

    #[test]
    fn finished_downloads_are_kept_but_unfinished_ones_are_not_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("downloads.json");
        let saved = |state| Saved { uri: "https://a.test/f.zip".into(), path: "/tmp/f.zip".into(), size: 7, state, when: 1 };
        let list = vec![saved(State::Done), saved(State::Active), saved(State::Failed("No space".into()))];
        std::fs::write(&file, serde_json::to_vec(&list).unwrap()).unwrap();
        let downloads = Downloads::load(&file);
        let states: Vec<_> = downloads.items.borrow().iter().map(|i| i.state.borrow().clone()).collect();
        assert_eq!(states, [State::Done, State::Cancelled, State::Failed("No space".into())]);
        assert_eq!(downloads.items.borrow()[0].name(), "f.zip");
        assert!(Downloads::load(&dir.path().join("missing.json")).items.borrow().is_empty());
    }
}
