//! The Shortcuts page of the settings: every command with its keys, to change, add to or reset.
//! What a key press means and whose a shortcut is, is in `core/src/shortcuts.rs`.
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib};
use r3dbrowser_core::commands::Command;
use r3dbrowser_core::settings::Settings;
use r3dbrowser_core::shortcuts::{self, Accel, Press, assign, owner, pressed, remove};
use std::cell::RefCell;
use std::rc::Rc;

/// What the page asks of the browser around it.
pub trait Host: crate::prefs::Host {
    /// The commands this version has, in the order they are listed.
    fn commands(&self) -> Vec<&'static Command>;
    /// While a shortcut is recorded no key runs a command: all of them must reach the dialog.
    fn hold_keys(self: &Rc<Self>, held: bool);
}

struct Row {
    action: &'static Command,
    row: adw::ActionRow,
    keys: gtk::Box,
    reset: gtk::Button,
}

/// The page of the settings. `window` is what its dialogs are laid over.
pub fn page<H: Host>(host: &Rc<H>, window: &adw::Window) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    let group = |description: &str| {
        let group = adw::PreferencesGroup::new();
        if !description.is_empty() {
            group.set_description(Some(description));
        }
        page.add(&group);
        group
    };
    let search = gtk::SearchEntry::builder().placeholder_text("Search shortcuts").hexpand(true).build();
    let reset_all = gtk::Button::builder().label("Reset All").tooltip_text("Put every shortcut back to its default").build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    top.append(&search);
    top.append(&reset_all);
    let tools = group("");
    tools.add(&top);
    let group = group("Click a shortcut to change it. An action can have several.");

    let rows: Rc<Vec<Row>> = Rc::new(
        host.commands()
            .into_iter()
            .map(|action| {
                let keys = gtk::Box::builder().spacing(6).valign(gtk::Align::Center).build();
                let reset = gtk::Button::builder()
                    .icon_name("edit-undo-symbolic")
                    .tooltip_text("Reset to default")
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let row = adw::ActionRow::builder().title(action.label).activatable(true).build();
                row.add_suffix(&keys);
                row.add_suffix(&reset);
                group.add(&row);
                Row { action, row, keys, reset }
            })
            .collect(),
    );

    // Filled in below; the rows need it to redraw themselves after a change.
    let refresh: Rc<RefCell<Option<Box<dyn Fn()>>>> = Rc::default();
    // Only weak references point to these, so the page keeps them alive.
    let kept = (refresh.clone(), rows.clone());
    page.connect_destroy(move |_| {
        let _ = &kept;
    });
    let redraw = {
        let refresh = Rc::downgrade(&refresh);
        move || {
            if let Some(refresh) = refresh.upgrade()
                && let Some(refresh) = &*refresh.borrow()
            {
                refresh()
            }
        }
    };
    let record = {
        let (host, window, redraw) = (Rc::downgrade(host), window.downgrade(), redraw.clone());
        move |action: &'static Command, old: Option<String>| {
            if let (Some(host), Some(window)) = (host.upgrade(), window.upgrade()) {
                record(&host, &window, action, old, redraw.clone());
            }
        }
    };
    refresh.replace(Some(Box::new(clone!(
        #[weak]
        host,
        #[weak]
        rows,
        #[strong]
        record,
        move || {
            let settings = host.settings().clone();
            for Row { action, keys, reset, .. } in rows.iter() {
                let action: &'static Command = action;
                while let Some(child) = keys.first_child() {
                    keys.remove(&child);
                }
                let mine = shortcuts::keys(&settings, action.name);
                for accel in &mine {
                    let label = Accel::parse(accel).map_or(accel.clone(), |a| a.label());
                    let chip = gtk::Button::builder().label(&label).tooltip_text("Change or remove").css_classes(["shortcut"]).build();
                    let (record, accel) = (record.clone(), accel.clone());
                    chip.connect_clicked(move |_| record(action, Some(accel.clone())));
                    keys.append(&chip);
                }
                if mine.is_empty() {
                    keys.append(&gtk::Label::builder().label("Not set").css_classes(["dim-label"]).build());
                }
                let add = gtk::Button::builder()
                    .icon_name("list-add-symbolic")
                    .tooltip_text("Add a shortcut")
                    .css_classes(["flat", "circular"])
                    .build();
                let record = record.clone();
                add.connect_clicked(move |_| record(action, None));
                keys.append(&add);
                reset.set_visible(settings.keys.contains_key(action.name));
            }
        }
    ))));
    redraw();

    for Row { action, row, reset, .. } in rows.iter() {
        let action: &'static Command = action;
        let record = record.clone();
        row.connect_activated(clone!(
            #[weak]
            host,
            move |_| {
                // Clicking the row changes its only shortcut, or adds one.
                let mut mine = shortcuts::keys(&host.settings(), action.name);
                record(action, if mine.len() == 1 { mine.pop() } else { None });
            }
        ));
        let redraw = redraw.clone();
        reset.connect_clicked(clone!(
            #[weak]
            host,
            move |_| {
                let table = host.commands();
                host.change(&|s| shortcuts::reset(s, &table, action.name));
                redraw();
            }
        ));
    }
    let redraw_all = redraw.clone();
    reset_all.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        window,
        move |_| {
            let dialog = adw::AlertDialog::new(Some("Reset All Shortcuts?"), Some("Every shortcut goes back to its default."));
            dialog.add_responses(&[("cancel", "Cancel"), ("reset", "Reset All")]);
            dialog.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
            let redraw = redraw_all.clone();
            dialog.connect_response(
                Some("reset"),
                clone!(
                    #[weak]
                    host,
                    move |_, _| {
                        host.change(&|s| s.keys.clear());
                        redraw();
                    }
                ),
            );
            dialog.present(Some(&window));
        }
    ));
    let rows = Rc::downgrade(&rows);
    search.connect_search_changed(move |search| {
        let Some(rows) = rows.upgrade() else { return };
        let text = search.text().to_lowercase();
        for Row { action, row, keys, .. } in rows.iter() {
            let mut shown = action.label.to_lowercase().contains(&text);
            let mut chip = keys.first_child();
            while let Some(widget) = chip {
                let label = widget.downcast_ref::<gtk::Button>().and_then(|b| b.label());
                shown |= label.is_some_and(|l| l.to_lowercase().contains(&text));
                chip = widget.next_sibling();
            }
            row.set_visible(shown);
        }
    });
    page
}

/// Asks for a key press and gives it to the action, in place of `old` or as one more.
fn record<H: Host>(host: &Rc<H>, window: &adw::Window, action: &'static Command, old: Option<String>, done: impl Fn() + Clone + 'static) {
    let old_label = old.as_deref().and_then(Accel::parse).map(|a| a.label());
    let hint = match &old_label {
        Some(old) => format!("Press the new keys together.\nBackspace removes {old}. Escape cancels."),
        None => "Press the keys together. Escape cancels.".into(),
    };
    let icon = gtk::Image::builder().icon_name("input-keyboard-symbolic").pixel_size(48).css_classes(["accent"]).build();
    let title = gtk::Label::builder().label(action.label).css_classes(["title-2"]).build();
    let hint = gtk::Label::builder().label(hint).justify(gtk::Justification::Center).css_classes(["dim-label"]).build();
    let message = gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).visible(false).build();
    let cancel = gtk::Button::builder().label("Cancel").build();
    let take = gtk::Button::builder().label("Move It Here").css_classes(["suggested-action"]).visible(false).build();
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::Center).margin_top(8).build();
    buttons.append(&cancel);
    buttons.append(&take);
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    [icon.upcast_ref::<gtk::Widget>(), title.upcast_ref(), hint.upcast_ref(), message.upcast_ref(), buttons.upcast_ref()]
        .iter()
        .for_each(|w| content.append(*w));
    content.set_margin_top(28);
    content.set_margin_bottom(24);
    content.set_margin_start(24);
    content.set_margin_end(24);
    let dialog = adw::Dialog::builder().title("Set Shortcut").content_width(400).child(&content).build();

    // While recording, the keys must reach this dialog and nothing else.
    let app = host.clone();
    app.hold_keys(true);
    dialog.connect_closed(clone!(
        #[strong]
        app,
        move |_| app.hold_keys(false)
    ));

    // The shortcut waiting for "Move It Here".
    let wanted: Rc<RefCell<Option<Accel>>> = Rc::default();
    let finish = Rc::new(clone!(
        #[weak]
        dialog,
        #[strong]
        app,
        #[strong]
        old,
        move |edit: &dyn Fn(&mut Settings, Option<&str>)| {
            dialog.close(); // First: closing puts the shortcuts back, the change then replaces them.
            app.change(&|s| edit(s, old.as_deref()));
            done();
        }
    ));
    cancel.connect_clicked(clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    take.connect_clicked(clone!(
        #[strong]
        wanted,
        #[strong]
        finish,
        #[strong]
        app,
        move |_| {
            if let Some(accel) = wanted.take() {
                finish(&|s, old| assign(s, &app.commands(), action.name, old, &accel));
            }
        }
    ));

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(clone!(
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, keycode, state| {
            let has = |m: gdk::ModifierType| state.contains(m);
            let (ctrl, shift) = (has(gdk::ModifierType::CONTROL_MASK), has(gdk::ModifierType::SHIFT_MASK));
            let (alt, sup) = (has(gdk::ModifierType::ALT_MASK), has(gdk::ModifierType::SUPER_MASK));
            let bare = !(ctrl || shift || alt || sup);
            if bare && key == gdk::Key::Escape {
                dialog.close();
                return glib::Propagation::Stop;
            }
            if bare && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && wanted.borrow().is_some() {
                take.emit_clicked();
                return glib::Propagation::Stop;
            }
            if bare && matches!(key, gdk::Key::BackSpace | gdk::Key::Delete) && old.is_some() {
                finish(&|s, old| remove(s, action.name, old.unwrap_or_default()));
                return glib::Propagation::Stop;
            }
            // The key this one is without Shift, to tell Shift+T from the Shift that types "+".
            let plain = dialog.display().map_keycode(keycode).and_then(|keys| keys.into_iter().find(|k| k.0.level() == 0)).map(|k| k.1);
            let shift_made_key = plain.is_some_and(|plain| plain.to_lower() != key.to_lower());
            let name = if key == gdk::Key::ISO_Left_Tab { key.name() } else { key.to_lower().name() };
            wanted.replace(None);
            take.set_visible(false);
            message.set_visible(true);
            message.set_css_classes(&["error"]);
            match pressed(&name.unwrap_or_default(), ctrl, shift, alt, sup, shift_made_key) {
                Press::Wait => message.set_visible(false),
                Press::Refused(why) => message.set_label(why),
                Press::Accel(accel) => {
                    let table = app.commands();
                    let taken = owner(&app.settings(), &table, &accel).filter(|other| other.name != action.name);
                    match taken {
                        Some(other) => {
                            message.set_label(&format!("{} is the shortcut for “{}”.", accel.label(), other.label));
                            message.set_css_classes(&["warning"]);
                            take.set_visible(true);
                            wanted.replace(Some(accel));
                        }
                        None => finish(&|s, old| assign(s, &table, action.name, old, &accel)),
                    }
                }
            }
            glib::Propagation::Stop
        }
    ));
    dialog.add_controller(keys);
    dialog.present(Some(window));
}

/// Every command with its shortcuts, as they are set now.
/// `over` is the window it is laid over. Without one it is a window of its own.
pub fn show<H: Host>(host: &Rc<H>, over: Option<&gtk::Widget>) {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    for action in host.commands() {
        let keys = shortcuts::keys(&host.settings(), action.name);
        let row = adw::ActionRow::builder().title(action.label).build();
        let caps = gtk::Box::builder().spacing(10).valign(gtk::Align::Center).build();
        for key in keys.iter().filter_map(|k| gtk::accelerator_parse(k)).map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers)) {
            caps.append(&gtk::Label::builder().label(key).css_classes(["keycap"]).build());
        }
        row.add_suffix(&caps);
        list.append(&row);
    }
    let search = gtk::SearchEntry::builder().placeholder_text("Search commands").hexpand(true).build();
    list.set_filter_func(clone!(
        #[weak]
        search,
        #[upgrade_or]
        true,
        move |row| {
            let title = row.downcast_ref::<adw::ActionRow>().map(|r| r.title().to_lowercase()).unwrap_or_default();
            title.contains(&search.text().to_lowercase())
        }
    ));
    search.connect_search_changed(clone!(
        #[weak]
        list,
        move |_| list.invalidate_filter()
    ));
    let clamp = adw::Clamp::builder().child(&list).margin_top(12).margin_bottom(24).margin_start(12).margin_end(12).build();
    let scroll = gtk::ScrolledWindow::builder().child(&clamp).hscrollbar_policy(gtk::PolicyType::Never).build();
    let toolbar = adw::ToolbarView::builder().content(&scroll).build();
    toolbar.add_top_bar(&adw::HeaderBar::builder().title_widget(&search).build());
    let dialog =
        adw::Dialog::builder().title("Keyboard Shortcuts").content_width(560).content_height(680).child(&toolbar).build();
    dialog.present(over);
}
