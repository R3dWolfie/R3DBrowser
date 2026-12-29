//! Text fields are never freed once they have had the keyboard.
//!
//! GTK 4.24.1 has the input method of a field told of every message Windows sends, from the moment
//! the field gets the keyboard. It registers each time, takes that back only once, and not at all
//! for a field that has left its window by then. After such a field was freed, the next message
//! went to memory that was gone, and the browser crashed: at some time after the command palette,
//! a dialog or a tab with a field in it had closed. GTK 4.24.2 has mended it. This can go once the
//! GTK of `webkit-build.txt` is as new.
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};

thread_local! {
    /// The fields that have had the keyboard and are still in use somewhere.
    static USED: RefCell<Vec<gtk::Widget>> = RefCell::default();
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Watches every window there is and will be. Once is enough.
pub fn watch() {
    if WATCHING.replace(true) {
        return;
    }
    let windows = gtk::Window::toplevels();
    let look = |windows: &gtk::gio::ListModel, at: u32, added: u32| {
        for window in (at..at + added).filter_map(|n| windows.item(n).and_downcast::<gtk::Window>()) {
            window.connect_focus_widget_notify(|window| {
                if let Some(field) = gtk::prelude::GtkWindowExt::focus(window) {
                    keep(field);
                }
            });
        }
    };
    look(&windows, 0, windows.n_items());
    windows.connect_items_changed(move |windows, at, _, added| look(windows, at, added));
}

fn keep(field: gtk::Widget) {
    if !field.is::<gtk::Text>() && !field.is::<gtk::TextView>() {
        return;
    }
    let gone: Vec<gtk::Widget> = USED.with_borrow_mut(|used| {
        if !used.contains(&field) {
            used.push(field);
        }
        // Nobody else has any use for these.
        used.extract_if(.., |field| field.ref_count() == 1).collect()
    });
    for field in gone {
        // It is not disposed of: that frees its input method, which is what must not go. What the
        // browser attached to it goes, and so does what was typed, which may be a password.
        // SAFETY: a plain call on an object that is alive.
        unsafe { glib::gobject_ffi::g_signal_handlers_destroy(field.as_ptr().cast()) };
        if let Some(text) = field.downcast_ref::<gtk::Text>() {
            text.set_text("");
        } else if let Some(text) = field.downcast_ref::<gtk::TextView>() {
            text.buffer().set_text("");
        }
        std::mem::forget(field);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// usage: cargo test -- --ignored --nocapture fields_outlive_their_windows
    /// Without `watch` this crashes sooner or later, with GTK 4.24.1.
    #[test]
    #[ignore]
    fn fields_outlive_their_windows() {
        adw::init().unwrap();
        watch();
        let window = gtk::Window::builder().default_width(400).default_height(300).build();
        let button = gtk::Button::with_label("Palette");
        window.set_child(Some(&button));
        window.present();
        glib::MainContext::default().block_on(async {
            let mut weak = vec![];
            for n in 0..40 {
                // A field in a popover, as the palette has, gets the keyboard twice and goes with it.
                let entry = gtk::Entry::new();
                let popover = gtk::Popover::builder().child(&entry).build();
                popover.set_parent(&button);
                popover.popup();
                entry.grab_focus();
                glib::timeout_future(std::time::Duration::from_millis(40)).await;
                button.grab_focus();
                entry.grab_focus();
                glib::timeout_future(std::time::Duration::from_millis(40)).await;
                weak.push(entry.downgrade());
                popover.unparent();
                drop((entry, popover));
                window.set_default_size(400 + n, 300);
            }
            glib::timeout_future(std::time::Duration::from_millis(300)).await;
            assert!(weak.iter().filter(|entry| entry.upgrade().is_some()).count() <= 1, "whole entries stay, and not only their fields");
        });
        assert!(USED.with_borrow(|used| used.len()) <= 2, "fields nobody uses are still held");
        println!("fields_outlive_their_windows passed");
        std::process::exit(0);
    }
}
