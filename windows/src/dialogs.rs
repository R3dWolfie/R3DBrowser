//! Windows that ask or tell something. They are real windows and not libadwaita's dialogs: those
//! are drawn inside the browser window, where the page's own window would cover them.
use crate::webkit::{Answer, Question};
use adw::prelude::*;
use gtk::glib;
use gtk::glib::clone;
use std::cell::RefCell;
use std::rc::Rc;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

/// For failures before there is a window.
pub fn fatal(why: &str) {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(&format!("R3DBrowser could not start.\n\n{why}")), wide("R3DBrowser"));
    // SAFETY: both texts end in a zero and outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
}

/// A page's alert, confirm or prompt. The heading names the site, so a page cannot pose as the browser.
pub fn ask(parent: &impl IsA<gtk::Window>, site: &str, question: Question, answer: Answer) {
    let (message, default, cancels) = match question {
        Question::Alert(message) => (message, None, false),
        Question::Confirm(message) => (message, None, true),
        Question::Prompt(message, default) => (message, Some(default), true),
    };
    let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    column.set_margin_top(18);
    column.set_margin_bottom(18);
    column.set_margin_start(18);
    column.set_margin_end(18);
    let site = if site.is_empty() { "This page" } else { site };
    column.append(&gtk::Label::builder().label(format!("{site} says")).wrap(true).xalign(0.0).css_classes(["heading"]).build());
    let text = gtk::Label::builder().label(message).wrap(true).xalign(0.0).yalign(0.0).selectable(true).can_focus(false).build();
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .vexpand(true)
        .max_content_height(320)
        .child(&text)
        .build();
    column.append(&scroll);
    let entry = default.map(|default| gtk::Entry::builder().text(default).activates_default(true).build());
    if let Some(entry) = &entry {
        column.append(entry);
    }
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    let ok = gtk::Button::builder().label("OK").css_classes(["suggested-action"]).build();
    let cancel = gtk::Button::with_label("Cancel");
    if cancels {
        buttons.append(&cancel);
    }
    buttons.append(&ok);
    column.append(&buttons);

    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("R3DBrowser")
        .default_width(420)
        .resizable(false)
        .content(&column)
        .default_widget(&ok)
        .build();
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
        .version(format!("{} preview for Windows", env!("CARGO_PKG_VERSION")))
        .comments("Pages are not sandboxed in this preview. Do not use it for sites you do not trust.")
        .website("https://github.com/R3dWolfie/R3DBrowser")
        .logo(logo)
        .build()
        .present();
}
