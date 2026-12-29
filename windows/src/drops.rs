//! Text that is dropped on a part of the browser's own window, from a page or from another program.
//!
//! GTK's `DropTarget` finds no text on Windows, up to 4.25 at least: of the names it knows for text it only
//! goes by the last one, and Windows has the text under the first. So the first is asked for here.
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, glib};
use std::rc::Rc;

const TEXT: &str = "text/plain;charset=utf-8";
/// Longer than any address.
const MOST: usize = 256 * 1024;

/// Hands text that is dropped on `widget` to `then`, before anything inside of it gets it.
pub fn take_text(widget: &impl IsA<gtk::Widget>, then: impl Fn(String) + 'static) {
    let target = gtk::DropTargetAsync::new(Some(gdk::ContentFormats::new(&[TEXT])), gdk::DragAction::COPY);
    target.set_propagation_phase(gtk::PropagationPhase::Capture);
    let then = Rc::new(then);
    target.connect_drop(move |_, drop, _, _| {
        // Windows waits for `finish`, while the main loop goes on.
        glib::spawn_future_local(clone!(
            #[strong]
            drop,
            #[strong]
            then,
            async move {
                let text = read(&drop).await;
                drop.finish(if text.is_some() { gdk::DragAction::COPY } else { gdk::DragAction::empty() });
                text.into_iter().for_each(|text| then(text));
            }
        ));
        true
    });
    widget.add_controller(target);
}

async fn read(drop: &gdk::Drop) -> Option<String> {
    let (stream, _) = drop.read_future(&[TEXT], glib::Priority::DEFAULT).await.ok()?;
    let mut bytes = Vec::new();
    while bytes.len() < MOST {
        let part = stream.read_bytes_future(MOST, glib::Priority::DEFAULT).await.ok()?;
        if part.is_empty() {
            break;
        }
        bytes.extend_from_slice(&part);
    }
    let text = String::from_utf8_lossy(&bytes);
    Some(text.trim_end_matches('\0').to_string()).filter(|text| !text.is_empty())
}
