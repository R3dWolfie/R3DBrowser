//! Windows that ask or tell something. They are real windows and not libadwaita's dialogs: those
//! are drawn inside the browser window, where the page's own window would cover them.
use crate::webkit::{Answer, Question};
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use std::cell::RefCell;
use std::rc::Rc;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

/// A window that belongs to another opens over its middle; one that does not goes wherever Windows
/// puts it. libadwaita's own dialogs, shown without a parent, and a few windows of ours have none:
/// they get the browser window that was in use. The small window of a video finds its corner itself.
pub fn give_parents(app: &adw::Application) {
    let app = app.downgrade();
    gtk::Window::toplevels().connect_items_changed(move |all, at, _, added| {
        for window in (at..at + added).filter_map(|n| all.item(n).and_downcast::<gtk::Window>()) {
            let app = app.clone();
            // Only then is it known what the window is.
            window.connect_realize(move |window| {
                let alone = window.transient_for().is_none() && !window.is::<gtk::ApplicationWindow>();
                if alone && window.title().as_deref() != Some(r3dbrowser_core::pip::TITLE) {
                    window.set_transient_for(app.upgrade().and_then(|app| app.active_window()).as_ref());
                }
            });
        }
    });
}

/// For failures before there is a window.
pub fn fatal(why: &str) {
    if crate::agent::headless() {
        return crate::agent::failed(why); // The message would wait for ever for somebody to close it.
    }
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(&format!("R3DBrowser could not start.\n\n{why}")), wide("R3DBrowser"));
    // SAFETY: both texts end in a zero and outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
}

/// A window with a heading, a text, room for more, and two buttons. The second closes it, as Escape
/// does. It does not lock the browser behind it: it may belong to one page of many.
pub fn plain(parent: &impl IsA<gtk::Window>, heading: &str, text: &str, yes: &str, no: &str) -> (gtk::Box, gtk::Button, adw::Window) {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(18).margin_bottom(18).margin_start(18).margin_end(18).build();
    column.append(&gtk::Label::builder().label(heading).wrap(true).xalign(0.0).css_classes(["heading"]).build());
    let text = gtk::Label::builder().label(text).wrap(true).xalign(0.0).yalign(0.0).selectable(true).can_focus(false).build();
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .vexpand(true)
        .max_content_height(320)
        .child(&text)
        .build();
    column.append(&scroll);
    let more = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    column.append(&more);
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    let ok = gtk::Button::builder().label(yes).css_classes(["suggested-action"]).build();
    let cancel = gtk::Button::builder().label(no).visible(!no.is_empty()).build();
    buttons.append(&cancel);
    buttons.append(&ok);
    column.append(&buttons);

    let window = adw::Window::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .title("R3DBrowser")
        .default_width(420)
        .resizable(false)
        .content(&column)
        .default_widget(&ok)
        .build();
    cancel.connect_clicked(clone!(
        #[weak]
        window,
        move |_| window.close()
    ));
    let escape = gtk::EventControllerKey::new();
    escape.connect_key_pressed(clone!(
        #[weak]
        window,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                window.close();
            }
            glib::Propagation::Proceed
        }
    ));
    window.add_controller(escape);
    (more, ok, window)
}

/// A page's alert, confirm or prompt. The heading names the site, so a page cannot pose as the browser.
pub fn question(parent: &impl IsA<gtk::Window>, site: &str, question: Question, answer: Answer) -> adw::Window {
    let (message, default, cancels) = match question {
        Question::Alert(message) => (message, None, false),
        Question::Confirm(message) => (message, None, true),
        Question::Prompt(message, default) => (message, Some(default), true),
    };
    let site = if site.is_empty() { "This page" } else { site };
    let (more, ok, window) = plain(parent, &format!("{site} says"), &message, "OK", if cancels { "Cancel" } else { "" });
    let entry = default.map(|default| gtk::Entry::builder().text(default).activates_default(true).build());
    if let Some(entry) = &entry {
        more.append(entry);
    }
    let answer = Rc::new(RefCell::new(Some(answer)));
    ok.connect_clicked(clone!(
        #[weak]
        window,
        #[strong]
        answer,
        move |_| {
            if let Some(answer) = answer.take() {
                answer(Some(entry.as_ref().map(|e| e.text().to_string()).unwrap_or_default()));
            }
            window.close();
        }
    ));
    window.connect_close_request(move |_| {
        if let Some(answer) = answer.take() {
            answer(None);
        }
        glib::Propagation::Proceed
    });
    window
}

/// What to do with crash reports.
pub enum Send {
    Not,
    Once,
    Always,
}

/// Asks whether reports of crashes may be sent by themselves. `yes` is called if so.
pub fn may_send_reports(parent: &impl IsA<gtk::Window>, yes: impl Fn() + 'static) {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_top(18).margin_bottom(18).margin_start(18).margin_end(18).build();
    column.append(&gtk::Label::builder().label("Send Crash Reports?").xalign(0.0).css_classes(["heading"]).build());
    let why = "When R3DBrowser crashes or freezes, it can send a short report by itself, so that it gets fixed: the version, \
        your Windows and graphics card, and where in the program it happened. No pages, no history, nothing you typed, \
        and nothing that says who you are. The settings can change this at any time.";
    column.append(&gtk::Label::builder().label(why).wrap(true).xalign(0.0).build());
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    let (no, send) = (gtk::Button::with_label("No, Thanks"), gtk::Button::builder().label("Send Reports").css_classes(["suggested-action"]).build());
    buttons.append(&no);
    buttons.append(&send);
    column.append(&buttons);
    let window = adw::Window::builder().transient_for(parent).modal(true).title("R3DBrowser").default_width(460).resizable(false).content(&column).build();
    no.connect_clicked(clone!(
        #[weak]
        window,
        move |_| window.close()
    ));
    send.connect_clicked(clone!(
        #[weak]
        window,
        move |_| {
            yes();
            window.close();
        }
    ));
    window.present();
}

/// Asks whether to send crash reports, and shows them whole. `answer` gets `None` if the window
/// was closed without one.
pub fn crash_report(parent: &impl IsA<gtk::Window>, reports: &str, answer: impl Fn(Option<Send>) + 'static) {
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    column.set_margin_top(18);
    column.set_margin_bottom(18);
    column.set_margin_start(18);
    column.set_margin_end(18);
    column.append(&gtk::Label::builder().label("Send a Crash Report?").xalign(0.0).css_classes(["heading"]).build());
    let why = "R3DBrowser crashed or froze. A report says which version it was, on which Windows and graphics card, \
        and where in the program. It holds no pages, history or anything you typed, and nothing that says who you are.";
    column.append(&gtk::Label::builder().label(why).wrap(true).xalign(0.0).build());
    let text = gtk::Label::builder().label(reports).xalign(0.0).yalign(0.0).selectable(true).can_focus(false).css_classes(["monospace"]).build();
    let scroll = gtk::ScrolledWindow::builder().propagate_natural_height(true).max_content_height(240).child(&text).build();
    column.append(&gtk::Expander::builder().label("What the report says").child(&scroll).build());
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    let not = gtk::Button::with_label("Don't Send");
    let always = gtk::Button::with_label("Always Send");
    let once = gtk::Button::builder().label("Send").css_classes(["suggested-action"]).build();
    for button in [&not, &always, &once] {
        buttons.append(button);
    }
    column.append(&buttons);

    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("R3DBrowser")
        .default_width(460)
        .resizable(false)
        .content(&column)
        .default_widget(&once)
        .build();
    let answer = Rc::new(RefCell::new(Some(answer)));
    for (button, choice) in [(not, Send::Not), (once, Send::Once), (always, Send::Always)] {
        let choice = RefCell::new(Some(choice));
        button.connect_clicked(clone!(
            #[weak]
            window,
            #[strong]
            answer,
            move |_| {
                if let (Some(answer), Some(choice)) = (answer.take(), choice.take()) {
                    answer(Some(choice));
                }
                window.close();
            }
        ));
    }
    window.connect_close_request(move |_| {
        if let Some(answer) = answer.take() {
            answer(None);
        }
        glib::Propagation::Proceed
    });
    window.present();
}

pub fn about(parent: &impl IsA<gtk::Window>, logo: &gtk::gdk::Texture) {
    gtk::AboutDialog::builder()
        .transient_for(parent)
        .modal(true)
        .program_name("R3DBrowser")
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A fast, light web browser in R3D colours.\nRust, GTK and WebKit. Never Chromium.")
        .website("https://github.com/R3dWolfie/R3DBrowser")
        .logo(logo)
        .build()
        .present();
}
