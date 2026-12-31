//! The settings window as every version has it: a sidebar of pages, a search field that finds
//! settings by their words, and rows that several pages are made of. The pages themselves are
//! each version's own.
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use r3dbrowser_core::settings::Settings;
use std::cell::{Ref, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

/// What the rows of the settings ask of the browser around them.
pub trait Host: 'static {
    fn settings(&self) -> Ref<'_, Settings>;
    /// Changes the settings, saves them, and has everything that is open follow.
    fn change(self: &Rc<Self>, edit: &dyn Fn(&mut Settings));
    /// The address of the page in front, if it is a web page.
    fn current_address(self: &Rc<Self>) -> Option<String>;
    /// Where downloads go unless the user is asked.
    fn download_folder(&self) -> PathBuf;
    /// Where the pictures of the user's themes are.
    fn theme_pictures(&self) -> PathBuf;
    /// Pages that were as large as pages are without a choice are to stay so. For a version whose
    /// `change` does not see to it.
    fn default_zoom_changed(&self, _old: f64, _new: f64) {}
}

/// The window and what its pages share.
pub struct Frame {
    pub window: adw::Window,
    pub toasts: adw::ToastOverlay,
    pub stack: gtk::Stack,
    pub sidebar: gtk::ListBox,
    pub search: gtk::SearchEntry,
}

impl Frame {
    /// The window without its pages, which `add` gives it.
    pub fn new() -> Rc<Self> {
        let stack = gtk::Stack::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&stack));
        let sidebar = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
        let window = adw::Window::builder().title("Settings").default_width(1040).default_height(760).build();
        window.add_css_class("settings");
        let search = gtk::SearchEntry::builder().placeholder_text("Search settings").margin_start(10).margin_end(10).margin_bottom(6).build();
        let frame = Rc::new(Self { window, toasts, stack, sidebar, search });
        let (window, stack, sidebar, search) = (&frame.window, &frame.stack, &frame.sidebar, &frame.search);
        let nothing = adw::StatusPage::builder().icon_name("edit-find-symbolic").title("No Settings Found").description("Try other words.").build();
        stack.add_named(&nothing, Some("nothing"));

        let side = adw::ToolbarView::builder().content(&gtk::ScrolledWindow::builder().child(sidebar).hscrollbar_policy(gtk::PolicyType::Never).build()).build();
        side.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Settings", "")).build());
        side.add_top_bar(search);
        let main = adw::ToolbarView::builder().content(&frame.toasts).build();
        main.add_top_bar(&adw::HeaderBar::new());
        let content = adw::NavigationPage::builder().title("General").child(&main).tag("content").build();
        let split = adw::NavigationSplitView::builder()
            .sidebar(&adw::NavigationPage::builder().title("Settings").child(&side).build())
            .content(&content)
            .min_sidebar_width(230.0)
            .max_sidebar_width(270.0)
            .build();
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MaxWidth, 720.0, adw::LengthUnit::Sp));
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        window.add_breakpoint(narrow);
        window.set_content(Some(&split));

        sidebar.connect_row_selected(clone!(
            #[weak]
            stack,
            #[weak]
            content,
            move |_, row| {
                let Some(row) = row else { return };
                stack.set_visible_child_name(&row.widget_name());
                let title = stack.page(&stack.visible_child().expect("the page was just shown")).title();
                content.set_title(&title.unwrap_or_default());
            }
        ));
        sidebar.connect_row_activated(clone!(
            #[weak]
            split,
            move |_, _| split.set_show_content(true)
        ));
        search.connect_search_changed(clone!(
            #[weak]
            frame,
            move |search| frame.search(&search.text())
        ));
        search.set_key_capture_widget(Some(sidebar));

        // Escape and Ctrl+W close the window, as they close a tab or a dialog.
        let keys = gtk::ShortcutController::new();
        for trigger in ["Escape", "<Ctrl>w"] {
            let close = gtk::CallbackAction::new(|window, _| {
                // A dialog over the window has the keys to itself: one shows a recovery key.
                if let Some(window) = window.downcast_ref::<adw::Window>().filter(|window| window.visible_dialog().is_none()) {
                    window.close();
                }
                glib::Propagation::Stop
            });
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(trigger), Some(close)));
        }
        window.add_controller(keys);
        frame
    }

    /// One more page, at the end of the sidebar.
    pub fn add(&self, name: &str, title: &str, icon: &str, page: &impl IsA<gtk::Widget>) {
        self.stack.add_titled(page, Some(name), title);
        let line = gtk::Box::builder().spacing(12).margin_top(4).margin_bottom(4).build();
        line.append(&gtk::Image::from_icon_name(icon));
        line.append(&gtk::Label::builder().label(title).xalign(0.0).build());
        self.sidebar.append(&gtk::ListBoxRow::builder().child(&line).name(name).build());
    }

    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::builder().title(text).use_markup(false).build());
    }

    /// A message with a button, as for "Undo".
    pub fn toast_with(&self, text: &str, button: &str, clicked: impl Fn() + 'static) {
        let toast = adw::Toast::builder().title(text).use_markup(false).button_label(button).timeout(8).build();
        toast.connect_button_clicked(move |_| clicked());
        self.toasts.add_toast(toast);
    }

    /// Shows a page, by the name it was added with.
    pub fn show_page(&self, name: &str) {
        let mut row = self.sidebar.first_child();
        while let Some(widget) = row {
            if widget.widget_name() == name {
                self.sidebar.select_row(widget.downcast_ref::<gtk::ListBoxRow>());
            }
            row = widget.next_sibling();
        }
    }

    /// Shows only the groups, and the pages, that have the words.
    pub fn search(&self, text: &str) {
        let words: Vec<String> = text.to_lowercase().split_whitespace().map(Into::into).collect();
        let mut first = None;
        let mut row = self.sidebar.first_child();
        while let Some(entry) = row {
            let name = entry.widget_name();
            let page = self.stack.child_by_name(&name).expect("every sidebar row has a page");
            let title = self.stack.page(&page).title().unwrap_or_default().to_lowercase();
            let whole_page = words.iter().all(|w| title.contains(w));
            let mut found = whole_page;
            walk(&page, &mut |widget| {
                let Some(group) = widget.downcast_ref::<adw::PreferencesGroup>() else { return true };
                let mut text = format!("{} {}", group.title(), group.description().unwrap_or_default());
                walk(widget, &mut |inner| {
                    if let Some(row) = inner.downcast_ref::<adw::PreferencesRow>() {
                        text += &format!(" {}", row.title());
                        if row.find_property("subtitle").is_some() {
                            text += &format!(" {}", row.property::<Option<String>>("subtitle").unwrap_or_default());
                        }
                    }
                    true
                });
                let text = text.to_lowercase();
                let shown = whole_page || words.iter().all(|w| text.contains(w));
                group.set_visible(shown);
                found |= shown;
                false
            });
            entry.set_visible(found);
            if found && first.is_none() {
                first = Some(entry.clone());
            }
            row = entry.next_sibling();
        }
        let selected = self.sidebar.selected_row().filter(|row| row.is_visible());
        match selected.map(|row| row.upcast()).or(first) {
            Some(row) => {
                self.sidebar.select_row(row.downcast_ref::<gtk::ListBoxRow>());
                self.stack.set_visible_child_name(&row.widget_name());
            }
            None => self.stack.set_visible_child_name("nothing"),
        }
    }
}

/// Calls `visit` for every widget below `root`. Returning false skips that widget's children.
pub fn walk(root: &gtk::Widget, visit: &mut dyn FnMut(&gtk::Widget) -> bool) {
    let mut child = root.first_child();
    while let Some(widget) = child {
        if visit(&widget) {
            walk(&widget, visit);
        }
        child = widget.next_sibling();
    }
}

// ---- Rows ----

/// A group on a page. The search field finds groups by their titles and their rows.
pub fn group(page: &adw::PreferencesPage, title: &str, description: &str) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title(title).build();
    if !description.is_empty() {
        group.set_description(Some(description));
    }
    page.add(&group);
    group
}

/// A switch for one setting.
pub fn switch<H: Host>(host: &Rc<H>, title: &str, subtitle: &str, get: fn(&Settings) -> bool, set: fn(&mut Settings, bool)) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(get(&host.settings())).build();
    row.connect_active_notify(clone!(
        #[weak]
        host,
        move |row| host.change(&|s| set(s, row.is_active()))
    ));
    row
}

/// A row that offers a few choices. `chosen` gets the position of the one picked.
pub fn choice(title: &str, subtitle: &str, options: &[&str], selected: usize, chosen: impl Fn(usize) + 'static) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).subtitle(subtitle).model(&gtk::StringList::new(options)).selected(selected as u32).build();
    row.connect_selected_notify(move |row| chosen(row.selected() as usize));
    row
}

pub fn number(title: &str, subtitle: &str, range: (f64, f64), value: f64, changed: impl Fn(f64) + 'static) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(range.0, range.1, 1.0);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row.set_value(value);
    row.connect_value_notify(move |row| changed(row.value()));
    row
}

/// Keeps `value` alive for as long as the widget is, for things only weak references point to.
pub fn keep<T: 'static>(widget: &impl IsA<gtk::Widget>, value: T) {
    widget.connect_destroy(move |_| {
        let _ = &value;
    });
}

/// A list of things the user can remove again, such as sites, inside a group. It lives as long
/// as its group.
pub struct Removable {
    group: glib::WeakRef<adw::PreferencesGroup>,
    rows: RefCell<Vec<adw::ActionRow>>,
    empty: String,
    items: Box<dyn Fn() -> Vec<Item>>,
    remove: Box<dyn Fn(&str)>,
}

/// Title, subtitle, and the key `remove` is called with.
pub type Item = (String, String, String);

impl Removable {
    /// `empty` is what the list says when there is nothing in it. `items` reads what to show;
    /// it is asked again after every `remove`.
    pub fn new(group: &adw::PreferencesGroup, empty: &str, items: impl Fn() -> Vec<Item> + 'static, remove: impl Fn(&str) + 'static) -> Rc<Self> {
        let list = Rc::new(Self {
            group: group.downgrade(),
            rows: RefCell::default(),
            empty: empty.into(),
            items: Box::new(items),
            remove: Box::new(remove),
        });
        keep(group, list.clone());
        list.refresh();
        list
    }

    pub fn refresh(self: &Rc<Self>) {
        let Some(group) = self.group.upgrade() else { return };
        for row in self.rows.take() {
            group.remove(&row);
        }
        let mut rows = Vec::new();
        for (title, subtitle, key) in (self.items)() {
            let row = adw::ActionRow::builder().title(title).subtitle(subtitle).use_markup(false).build();
            let button = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            button.connect_clicked(clone!(
                #[weak(rename_to = list)]
                self,
                move |_| {
                    (list.remove)(&key);
                    list.refresh();
                }
            ));
            row.add_suffix(&button);
            rows.push(row);
        }
        if rows.is_empty() && !self.empty.is_empty() {
            let row = adw::ActionRow::builder().title(&self.empty).build();
            row.add_css_class("dim-label");
            rows.push(row);
        }
        rows.iter().for_each(|row| group.add(row));
        self.rows.replace(rows);
    }
}
