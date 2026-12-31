//! What pages ask of the user: whether they may use the camera, know the place and the like, a name and
//! a password for a site, whether to leave a page with something typed in it, files, and what a field
//! for a date, a colour or with suggestions is filled in with. Also what pages say aloud (alert,
//! confirm, prompt). A window that belongs to a page is there only while its tab is on screen, and the
//! rest of the browser stays usable. And the address of the link under the mouse.
use crate::browser::Browser;
use crate::dialogs;
use crate::tab::Tab;
use crate::webkit::asks::Asked;
use crate::webkit::{Answer, FilesWanted, Question, SignIn};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib, pango};
use r3dbrowser_core::permissions::{self, Outcome, Wish};
use serde::Deserialize;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// What a tab has open of this.
#[derive(Default)]
pub struct Requests {
    /// The windows that belong to its page.
    windows: RefCell<Vec<adw::Window>>,
    picker: RefCell<Option<Picker>>,
    link: RefCell<Option<(gtk::Popover, gtk::Label)>>,
}

#[cfg(test)]
impl Requests {
    /// The calendar that is open.
    pub fn calendar(&self) -> Option<gtk::Calendar> {
        self.picker.borrow().as_ref().and_then(|picker| picker.popover.child()).and_downcast()
    }

    pub fn suggestions(&self) -> Option<gtk::ListBox> {
        self.picker.borrow().as_ref().and_then(|picker| picker.list.clone())
    }
}

struct Picker {
    popover: gtk::Popover,
    /// The suggestions, if it shows some.
    list: Option<gtk::ListBox>,
    /// The page itself has closed it, and need not be told.
    over: Rc<Cell<bool>>,
}

/// What `Events::picker` gets.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Request {
    kind: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    /// Of a field for dates: "date", "datetime-local" and others, and what it holds.
    #[serde(rename = "type")]
    of: String,
    value: String,
    seconds: bool,
    red: u8,
    green: u8,
    blue: u8,
    suggestions: Vec<Suggestion>,
    key: String,
}

#[derive(Deserialize)]
struct Suggestion {
    value: String,
    label: String,
}

/// Year, month and day of what a field holds, and the time after it, if it has one.
fn date_of(value: &str) -> Option<(i32, i32, i32, String)> {
    let (date, time) = value.split_once('T').unwrap_or((value, ""));
    let mut parts = date.split('-');
    let mut next = || parts.next()?.parse::<i32>().ok();
    let (year, month, day) = (next()?, next()?, next()?);
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then(|| (year, month, day, time.to_string()))
}

/// Endings of files for what a page takes, such as "image/*" and "application/pdf". `None` if it
/// takes anything, or something that has no ending here.
fn endings(wanted: &FilesWanted) -> Option<Vec<String>> {
    let mut all: Vec<String> = wanted.extensions.iter().map(|end| end.to_lowercase()).collect();
    for kind in &wanted.types {
        let known: &[&str] = match kind.as_str() {
            "image/*" => &["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "svg", "ico", "tif", "tiff", "heic"],
            "video/*" => &["mp4", "webm", "mkv", "mov", "avi", "m4v", "mpg", "mpeg", "ogv"],
            "audio/*" => &["mp3", "ogg", "opus", "wav", "flac", "m4a", "aac", "weba", "mid"],
            "text/*" => &["txt", "csv", "html", "htm", "css", "md", "xml", "json", "log"],
            "image/jpeg" => &["jpg", "jpeg"],
            "text/plain" => &["txt", "log", "md"],
            // Windows knows a type by one ending.
            other => {
                let end = gio::content_type_from_mime_type(other).filter(|end| end.starts_with('.') && end.len() > 1)?;
                all.push(end[1..].to_lowercase());
                continue;
            }
        };
        all.extend(known.iter().map(|end| end.to_string()));
    }
    all.dedup();
    Some(all).filter(|all| !all.is_empty())
}

/// A field with its caption, for a window of ours.
fn field(under: &gtk::Box, caption: &str, entry: &impl IsA<gtk::Widget>) {
    under.append(&gtk::Label::builder().label(caption).xalign(0.0).css_classes(["caption", "dim-label"]).build());
    under.append(entry);
}

impl Tab {
    /// Shows a window that belongs to the page: now if the tab is on screen, or else once it is.
    pub fn show_request(self: &Rc<Self>, browser: &Rc<Browser>, window: adw::Window) {
        window.connect_unmap(clone!(
            #[weak(rename_to = tab)]
            self,
            move |window| {
                // Closed, and not only put away with its tab.
                if tab.browser().is_none_or(|browser| browser.on_screen(&tab)) {
                    tab.requests.windows.borrow_mut().retain(|other| other != window);
                    if let Some(browser) = tab.browser() {
                        browser.settle_keyboard();
                    }
                }
            }
        ));
        self.requests.windows.borrow_mut().push(window.clone());
        if browser.on_screen(self) {
            window.present();
        } else {
            self.page().set_needs_attention(true);
        }
    }

    /// The tab has come on screen, or gone from it.
    pub fn show_requests(&self, on_screen: bool) {
        let windows = self.requests.windows.borrow().clone();
        for window in windows {
            if on_screen {
                self.page().set_needs_attention(false);
                window.present();
            } else {
                window.set_visible(false);
            }
        }
        if !on_screen {
            self.close_picker();
            self.show_link(None);
        }
    }

    /// The page goes: nobody waits for an answer any more.
    pub fn end_requests(&self) {
        for window in self.requests.windows.take() {
            window.close();
        }
        self.close_picker();
        if let Some((popover, _)) = self.requests.link.take() {
            popover.unparent();
        }
    }

    // ---- The address of a link ----

    /// Shows where the link under the mouse leads, in the lower corner of the page where the mouse
    /// is not. It is a window of its own: nothing GTK draws can be seen on top of WebKit's.
    pub fn show_link(&self, link: Option<&str>) {
        let Some(link) = link.filter(|_| self.stack.is_mapped()) else {
            if let Some((popover, _)) = &*self.requests.link.borrow() {
                popover.popdown();
            }
            return;
        };
        let mut shown = self.requests.link.borrow_mut();
        let (popover, label) = shown.get_or_insert_with(|| {
            let label = gtk::Label::builder().ellipsize(pango::EllipsizeMode::Middle).css_classes(["caption"]).build();
            let popover = gtk::Popover::builder().child(&label).has_arrow(false).autohide(false).can_focus(false).can_target(false).position(gtk::PositionType::Top).css_classes(["link-address"]).build();
            popover.set_parent(&self.pane);
            (popover, label)
        });
        label.set_text(link);
        let (width, height) = (self.stack.width(), self.stack.height());
        label.set_max_width_chars((width / 12).clamp(20, 160));
        let mut mouse = POINT { x: 0, y: 0 };
        let scale = self.stack.scale_factor().max(1);
        let near = self.view().is_some_and(|view| {
            // SAFETY: plain calls, with a window that is there as long as the view.
            let known = unsafe { GetCursorPos(&mut mouse) != 0 && ScreenToClient(view.window(), &mut mouse) != 0 };
            known && mouse.x < (width / 2) * scale && mouse.y > (height - 48) * scale
        });
        popover.set_halign(if near { gtk::Align::End } else { gtk::Align::Start });
        popover.set_pointing_to(Some(&gdk::Rectangle::new(if near { width - 1 } else { 0 }, height, 1, 1)));
        popover.popup();
    }

    // ---- What fields are filled in with ----

    /// Whether this is the window of what is shown for a field.
    pub fn picks_in(&self, surface: &gdk::Surface) -> bool {
        self.requests.picker.borrow().as_ref().is_some_and(|picker| picker.popover.surface().as_ref() == Some(surface))
    }

    /// Escape: closes what is shown for a field. Returns whether something was.
    pub fn escape_picker(&self) -> bool {
        let popover = self.requests.picker.borrow().as_ref().map(|picker| picker.popover.clone()).filter(|popover| popover.is_mapped());
        if let Some(popover) = &popover {
            popover.popdown();
        }
        popover.is_some()
    }

    fn close_picker(&self) {
        if let Some(picker) = self.requests.picker.take() {
            picker.popover.popdown();
            picker.popover.unparent();
        }
    }

    /// The page wants something shown for a field, or no longer.
    pub fn pick(self: &Rc<Self>, request: &str) {
        let Ok(mut request) = serde_json::from_str::<Request>(request) else { return };
        // On a screen with larger text a pixel of the page is more than one here.
        let scale = self.view().map_or(1.0, |view| view.pixels_per_unit()) / self.pane.native().and_then(|native| native.surface()).map_or(1.0, |surface| surface.scale());
        for number in [&mut request.x, &mut request.y, &mut request.width, &mut request.height] {
            *number = (f64::from(*number) * scale).round() as i32;
        }
        match request.kind.as_str() {
            "key" => return self.pick_by_key(&request.key),
            "closed" => {
                if let Some(picker) = &*self.requests.picker.borrow() {
                    picker.over.set(true);
                }
                return self.close_picker();
            }
            _ => {}
        }
        if let Some(picker) = &*self.requests.picker.borrow() {
            picker.over.set(true); // Another field, or the same with other suggestions.
        }
        self.close_picker();
        let answer = clone!(
            #[weak(rename_to = tab)]
            self,
            move |value: Option<&str>| {
                if let Some(view) = tab.view() {
                    view.answer_picker(value);
                }
            }
        );
        // The keyboard stays with the field: without it, WebKit takes the field for left and ends this.
        // It ends it too when the user clicks elsewhere in the page.
        let popover = gtk::Popover::builder().has_arrow(false).autohide(false).can_focus(false).position(gtk::PositionType::Bottom).halign(gtk::Align::Start).build();
        let mut list = None;
        match request.kind.as_str() {
            "date" if ["date", "datetime-local"].contains(&request.of.as_str()) => popover.set_child(Some(&calendar(&request, answer.clone()))),
            "color" => popover.set_child(Some(&colours(&request, answer.clone()))),
            "list" => {
                // The field says which keys are meant for the list.
                let rows = suggestions(&request, answer.clone());
                popover.add_css_class("suggestions");
                popover.set_child(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(260).width_request(request.width.max(160)).child(&rows).build()));
                list = Some(rows);
            }
            // Months, weeks and times are typed, as on Linux.
            _ => return answer(None),
        }
        popover.set_parent(&self.pane);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(request.x, request.y, request.width, request.height)));
        let over = Rc::new(Cell::new(false));
        popover.connect_closed(clone!(
            #[strong]
            over,
            move |_| {
                if !over.replace(true) {
                    let answer = answer.clone();
                    glib::idle_add_local_once(move || answer(None));
                }
            }
        ));
        popover.popup();
        self.requests.picker.replace(Some(Picker { popover, list, over }));
    }

    fn pick_by_key(&self, key: &str) {
        let picker = self.requests.picker.borrow();
        let Some(list) = picker.as_ref().and_then(|picker| picker.list.clone()) else { return };
        drop(picker);
        let now = list.selected_row().map_or(-1, |row| row.index());
        let next = match key {
            "Down" => now + 1,
            "Up" if now < 0 => list.observe_children().n_items() as i32 - 1,
            "Up" => now - 1,
            "Enter" => {
                if let Some(row) = list.selected_row() {
                    row.activate();
                }
                return;
            }
            _ => return,
        };
        if let Some(row) = list.row_at_index(next.max(0)) {
            list.select_row(Some(&row));
        }
    }
}

fn calendar(request: &Request, answer: impl Fn(Option<&str>) + Clone + 'static) -> gtk::Calendar {
    let calendar = gtk::Calendar::new();
    let with_time = request.of == "datetime-local";
    let held = date_of(&request.value);
    if let Some((year, month, day, _)) = &held
        && let Ok(date) = glib::DateTime::from_local(*year, *month, *day, 12, 0, 0.0)
    {
        calendar.select_day(&date);
    }
    let time = held.map(|held| held.3).filter(|time| !time.is_empty()).unwrap_or_else(|| {
        let form = if request.seconds { "%H:%M:%S" } else { "%H:%M" };
        glib::DateTime::now_local().and_then(|now| now.format(form)).map_or("12:00".into(), Into::into)
    });
    calendar.connect_day_selected(move |calendar| {
        let date = calendar.date();
        let day = format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day_of_month());
        answer(Some(&if with_time { format!("{day}T{time}") } else { day }));
    });
    calendar
}

fn colours(request: &Request, answer: impl Fn(Option<&str>) + Clone + 'static) -> gtk::Box {
    let part = |value: u8| f32::from(value) / 255.0;
    let now = gdk::RGBA::new(part(request.red), part(request.green), part(request.blue), 1.0);
    #[allow(deprecated)] // What took its place opens a window of its own, over which the page's would be.
    let chooser = gtk::ColorChooserWidget::builder().use_alpha(false).build();
    #[allow(deprecated)]
    gtk::prelude::ColorChooserExt::set_rgba(&chooser, &now);
    #[allow(deprecated)]
    chooser.connect_rgba_notify(move |chooser| {
        let colour = gtk::prelude::ColorChooserExt::rgba(chooser);
        let part = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        answer(Some(&format!("#{:02x}{:02x}{:02x}", part(colour.red()), part(colour.green()), part(colour.blue()))));
    });
    let around = gtk::Box::builder().margin_top(6).margin_bottom(6).margin_start(6).margin_end(6).build();
    around.append(&chooser);
    around
}

fn suggestions(request: &Request, answer: impl Fn(Option<&str>) + Clone + 'static) -> gtk::ListBox {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
    let values: Vec<String> = request.suggestions.iter().map(|suggestion| suggestion.value.clone()).collect();
    for suggestion in &request.suggestions {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&gtk::Label::builder().label(&suggestion.value).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::End).build());
        if !suggestion.label.is_empty() && suggestion.label != suggestion.value {
            line.append(&gtk::Label::builder().label(&suggestion.label).ellipsize(pango::EllipsizeMode::End).css_classes(["dim-label"]).build());
        }
        list.append(&gtk::ListBoxRow::builder().child(&line).focusable(false).build());
    }
    list.connect_row_activated(move |_, row| {
        if let Some(value) = values.get(row.index() as usize) {
            answer(Some(value));
        }
    });
    list
}

impl Browser {
    /// A tab came on screen or went from it: what its page asks goes with it.
    pub fn show_requests(&self) {
        let tabs = self.all.borrow().clone();
        for tab in tabs {
            tab.show_requests(self.on_screen(&tab));
        }
    }

    /// A page's alert, confirm or prompt.
    pub fn page_asks(self: &Rc<Self>, tab: &Rc<Tab>, site: &str, question: Question, answer: Answer) {
        tab.show_request(self, dialogs::question(self.window(), site, question, answer));
    }

    /// Whether the page of a tab may have something of the user's: from memory, or by asking.
    pub fn page_wants(self: &Rc<Self>, tab: &Rc<Tab>, asked: Asked) {
        if tab.extension().is_some() {
            return; // Without an answer it is refused.
        }
        let wish = asked.wish;
        if wish == Wish::Screen {
            return self.choose_screen(tab, asked);
        }
        let settle = move |asked: Asked, allow: bool| {
            if allow && wish == Wish::Location {
                crate::location::joined();
            }
            asked.answer(allow);
        };
        let uri = tab.view().map(|view| view.shown()).unwrap_or_default();
        let outcome = permissions::consider(&self.settings.borrow(), &uri, self.private, wish);
        let (question, site) = match outcome {
            Outcome::Known(allow) => return settle(asked, allow),
            Outcome::Ask { question, site } => (question, site),
        };
        let (more, allow, window) = dialogs::plain(self.window(), permissions::HEADING, &question, "Allow", "Block");
        // Not what the Enter key says that was meant for the page.
        allow.remove_css_class("suggested-action");
        window.set_default_widget(gtk::Widget::NONE);
        let remember = gtk::CheckButton::builder().label(permissions::REMEMBER).active(wish.is_for_good()).build();
        if site.is_some() {
            more.append(&remember);
        }
        let shared = Rc::downgrade(self);
        let keep = Rc::new(move |allow: bool| {
            if let (Some(this), Some(site)) = (shared.upgrade(), site.as_ref().filter(|_| remember.is_active())) {
                this.change(|settings| permissions::remember(settings, site, wish, allow));
            }
        });
        let asked = Rc::new(RefCell::new(Some(asked)));
        allow.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            asked,
            #[strong]
            keep,
            move |_| {
                if let Some(asked) = asked.take() {
                    settle(asked, true);
                    keep(true);
                }
                window.close();
            }
        ));
        window.connect_close_request(clone!(
            #[weak]
            tab,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |window| {
                if let Some(asked) = asked.take() {
                    settle(asked, false);
                    // The page may also have gone, and nobody have said anything.
                    if tab.requests.windows.borrow().contains(window) {
                        keep(false);
                    }
                }
                glib::Propagation::Proceed
            }
        ));
        tab.show_request(self, window);
    }

    /// Asks for the name and the password that a site, or a proxy, wants.
    pub fn sign_in(self: &Rc<Self>, tab: &Rc<Tab>, to: SignIn) {
        let place = if [0, 80, 443].contains(&to.port) { to.host.clone() } else { format!("{}:{}", to.host, to.port) };
        let mut text = if to.proxy { format!("The proxy {place} wants a name and a password.") } else { format!("{place} wants a name and a password.") };
        if !to.realm.trim().is_empty() {
            text += &format!(" It says: “{}”", to.realm.chars().take(200).collect::<String>());
        }
        if !to.secure {
            text += "\n\nWhat you type is sent without encryption. Others on the way can read it.";
        }
        if to.failures > 0 {
            text = format!("That was not right. {text}");
        }
        let (column, ok, window) = dialogs::plain(self.window(), "Sign In", &text, "Sign In", "Cancel");
        let (user, password) = (gtk::Entry::builder().activates_default(true).build(), gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build());
        field(&column, "Name", &user);
        field(&column, "Password", &password);
        // Without an answer `to` goes with the window, and the site hears that there is none.
        let to = Rc::new(RefCell::new(Some(to)));
        ok.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            to,
            #[weak]
            user,
            #[weak]
            password,
            move |_| {
                if let Some(to) = to.take() {
                    to.answer(&user.text(), &password.text());
                }
                window.close();
            }
        ));
        window.connect_close_request(move |_| {
            drop(to.take());
            glib::Propagation::Proceed
        });
        tab.show_request(self, window);
        user.grab_focus();
    }

    /// Asks before something that was typed is lost. The page's own words are not shown, as in every browser.
    pub fn may_leave(self: &Rc<Self>, tab: &Rc<Tab>, answer: Box<dyn FnOnce(bool)>) {
        let (_, leave, window) = dialogs::plain(self.window(), "Leave This Page?", "What you typed or changed there may not be saved.", "Leave", "Stay");
        leave.remove_css_class("suggested-action");
        leave.add_css_class("destructive-action");
        let answer = Rc::new(RefCell::new(Some(answer)));
        leave.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            answer,
            move |_| {
                if let Some(answer) = answer.take() {
                    answer(true);
                }
                window.close();
            }
        ));
        window.connect_close_request(move |_| {
            if let Some(answer) = answer.take() {
                answer(false);
            }
            glib::Propagation::Proceed
        });
        tab.show_request(self, window);
    }

    /// Lets the user pick files for a field of a page: what the page takes first, and anything else.
    pub fn choose_files(&self, wanted: FilesWanted, answer: Box<dyn FnOnce(Vec<PathBuf>)>) {
        let title = match (wanted.folders, wanted.several) {
            (false, false) => "Choose a File",
            (false, true) => "Choose Files",
            (true, false) => "Choose a Folder",
            (true, true) => "Choose Folders",
        };
        let dialog = gtk::FileDialog::builder().title(title).build();
        let paths = |files: gio::ListModel| (0..files.n_items()).filter_map(|at| files.item(at).and_downcast::<gio::File>()?.path()).collect::<Vec<_>>();
        if wanted.folders {
            // The page gets all that is in there, whatever endings it named, and sorts it out itself.
            if wanted.several {
                dialog.select_multiple_folders(Some(self.window()), gio::Cancellable::NONE, move |chosen| answer(chosen.map(paths).unwrap_or_default()));
            } else {
                dialog.select_folder(Some(self.window()), gio::Cancellable::NONE, move |chosen| answer(chosen.ok().and_then(|folder| folder.path()).into_iter().collect()));
            }
            return;
        }
        if let Some(endings) = endings(&wanted) {
            let (fits, all) = (gtk::FileFilter::new(), gtk::FileFilter::new());
            fits.set_name(Some("What the page takes"));
            endings.iter().for_each(|end| fits.add_suffix(end));
            all.set_name(Some("All files"));
            all.add_pattern("*");
            dialog.set_filters(Some(&gio::ListStore::from_iter([fits, all])));
        }
        if wanted.several {
            dialog.open_multiple(Some(self.window()), gio::Cancellable::NONE, move |chosen| answer(chosen.map(paths).unwrap_or_default()));
        } else {
            dialog.open(Some(self.window()), gio::Cancellable::NONE, move |chosen| answer(chosen.ok().and_then(|file| file.path()).into_iter().collect()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read_as_fields_write_them() {
        assert_eq!(date_of("2026-12-30"), Some((2026, 12, 30, String::new())));
        assert_eq!(date_of("2026-02-03T14:05"), Some((2026, 2, 3, "14:05".into())));
        for no in ["", "2026", "2026-13-01", "30.12.2026", "2026-W05"] {
            assert_eq!(date_of(no), None, "{no}");
        }
    }

    #[test]
    fn what_a_page_takes_becomes_endings() {
        let wanted = |types: &[&str], extensions: &[&str]| FilesWanted { several: false, folders: false, types: types.iter().map(|s| s.to_string()).collect(), extensions: extensions.iter().map(|s| s.to_string()).collect() };
        assert_eq!(endings(&wanted(&[], &[])), None, "anything");
        assert_eq!(endings(&wanted(&[], &["DOCX", "odt"])), Some(vec!["docx".into(), "odt".into()]));
        let pictures = endings(&wanted(&["image/*"], &["psd"])).unwrap();
        assert!(["psd", "png", "jpg", "webp"].iter().all(|end| pictures.iter().any(|one| one == end)), "{pictures:?}");
        assert_eq!(endings(&wanted(&["nobody/knows-this"], &[])), None, "all files, rather than none");
    }

    #[test]
    fn requests_are_read() {
        let request: Request = serde_json::from_str(r#"{"kind":"list","x":1,"y":2,"width":3,"height":4,"suggestions":[{"value":"a","label":""}]}"#).unwrap();
        assert_eq!((request.kind.as_str(), request.width, request.suggestions.len()), ("list", 3, 1));
        let date: Request = serde_json::from_str(r#"{"kind":"date","x":1,"y":2,"width":3,"height":4,"type":"date","value":"2026-12-30","minimum":-6e13,"maximum":8.64e15,"seconds":false,"milliseconds":false}"#).unwrap();
        assert_eq!((date.of.as_str(), date.value.as_str()), ("date", "2026-12-30"));
    }
}
