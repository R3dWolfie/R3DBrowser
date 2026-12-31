//! Save as PDF. WebKit makes the file (our patch `0067`), with the page's text as text and its links;
//! what print.rs sends to a printer are pictures of the pages. The dialog is that of the Linux version.
use crate::browser::Browser;
use crate::print::{Onto, PICTURES};
use crate::webkit::{Frame, View};
use gtk::{gio, glib};
use r3dbrowser_widgets::print::Wanted;
use std::path::Path;
use std::rc::Rc;

/// The margins of a sheet, from the top clockwise, as somebody sees them who reads it. GTK gives those of the paper
/// as it goes through a printer, also for a page that lies on its side, whose top is at the paper's left edge.
fn turned([top, right, bottom, left]: [f64; 4], orientation: gtk::PageOrientation) -> [f64; 4] {
    match orientation {
        gtk::PageOrientation::Landscape => [left, top, right, bottom],
        gtk::PageOrientation::ReverseLandscape => [right, bottom, left, top],
        gtk::PageOrientation::ReversePortrait => [bottom, left, top, right],
        _ => [top, right, bottom, left],
    }
}

impl Browser {
    pub fn save_pdf(self: &Rc<Self>) {
        let Some(tab) = self.current().filter(|tab| !tab.failed()) else { return };
        let Some(view) = tab.view() else { return };
        self.ask_to_print(&view, None, &tab.page().title(), false);
    }

    /// Saves the page as it was asked for, and says so.
    pub fn write_pdf(self: &Rc<Self>, view: &Rc<View>, frame: Option<Frame>, title: &str, file: &Path, wanted: &Wanted) {
        if self.printing.replace(true) {
            return; // It is laid out for something else just now.
        }
        let (this, page, title) = (self.clone(), view.clone(), title.to_string());
        let (setup, ranges, file) = (wanted.setup.clone(), wanted.ranges.clone(), file.to_path_buf());
        view.call(PICTURES, &[], move |_| {
            let points = gtk::Unit::Points;
            let area = (setup.page_width(points), setup.page_height(points));
            let margins = turned([setup.top_margin(points), setup.right_margin(points), setup.bottom_margin(points), setup.left_margin(points)], setup.orientation());
            let made = {
                let (this, page, file, all) = (this.clone(), page.clone(), file.clone(), ranges.is_empty());
                // Later: this is called from inside WebKit.
                move |pdf| drop(glib::spawn_future_local(async move { this.pdf_made(&page, pdf, file, all).await }))
            };
            let frame = frame.unwrap_or_else(|| page.main_frame());
            if !page.pdf(&frame, area, margins, &ranges, made) {
                // An older build of WebKit: pictures of all pages, as a printer gets them.
                this.printing.set(false);
                this.print(&page, Some(frame), &title, Onto::File(&file));
            }
        });
    }

    async fn pdf_made(self: &Rc<Self>, page: &View, pdf: Option<Vec<u8>>, file: std::path::PathBuf, all: bool) {
        page.end_printing();
        self.printing.set(false);
        let Some(pdf) = pdf else {
            return self.notify(if all { "The page could not be saved as a PDF" } else { "The document does not have these pages" }, None);
        };
        let path = file.clone();
        match gio::spawn_blocking(move || std::fs::write(path, pdf)).await {
            Ok(Ok(())) => self.note_to_open("PDF saved", &file),
            Ok(Err(why)) => self.notify(&format!("Could not save the PDF: {why}"), None),
            Err(_) => self.notify("Could not save the PDF", None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts_tests::{go, passed, pause, serve, start, until};
    use gtk::prelude::*;
    use r3dbrowser_widgets::print::To;

    /// The sheets of a PDF by their width and height in points, as Skia writes them.
    fn sheets(pdf: &[u8]) -> Vec<(f64, f64)> {
        let text = String::from_utf8_lossy(pdf);
        let sheet = |rest: &str| {
            let numbers: Vec<f64> = rest.split(']').next().unwrap_or_default().split_whitespace().filter_map(|number| number.parse().ok()).collect();
            (numbers[2].round(), numbers[3].round())
        };
        text.split("/MediaBox [").skip(1).map(sheet).collect()
    }

    fn wanted(landscape: bool, ranges: Vec<(u32, u32)>) -> Wanted {
        let setup = gtk::PageSetup::new();
        setup.set_paper_size_and_default_margins(&gtk::PaperSize::new(Some("iso_a4")));
        setup.set_orientation(if landscape { gtk::PageOrientation::Landscape } else { gtk::PageOrientation::Portrait });
        Wanted { setup, ranges, to: To::System }
    }

    /// GTK takes the paper's margins at the top and bottom off the width of a page that lies on its side.
    #[test]
    fn margins_turn_with_the_page() {
        use gtk::PageOrientation::{Landscape, Portrait, ReverseLandscape, ReversePortrait};
        for (orientation, seen) in [(Portrait, [1.0, 2.0, 3.0, 4.0]), (Landscape, [4.0, 1.0, 2.0, 3.0]), (ReversePortrait, [3.0, 4.0, 1.0, 2.0]), (ReverseLandscape, [2.0, 3.0, 4.0, 1.0])] {
            assert_eq!(turned([1.0, 2.0, 3.0, 4.0], orientation), seen, "{orientation:?}");
            let (across, down) = (seen[1] + seen[3], seen[0] + seen[2]);
            assert_eq!((across, down), if matches!(orientation, Portrait | ReversePortrait) { (6.0, 4.0) } else { (4.0, 6.0) }, "{orientation:?}");
        }
    }

    /// Fails with a WebKit built without our `0067-printed-pages-as-a-pdf.patch`, and further on without `0068` and `0069`.
    /// usage: cargo test -- --ignored --nocapture a_page_is_saved_as_a_pdf_with_its_text
    #[test]
    #[ignore]
    fn a_page_is_saved_as_a_pdf_with_its_text() {
        let (data, _app, browser) = start();
        let site = serve(|path, _| {
            let query = path.split_once('?').map_or("", |(_, query)| query);
            let part = |name: &str| format!("<section id={name} style='height:200mm;break-after:page'><h1 style='font-family:Segoe UI'>{name} part</h1><p style='font-family:Cambria'>In a font that shares its file.</p><a href='https://example.org/{name}'>A link</a> <a href='#Third'>To the end</a></section>");
            let page = format!("<!doctype html><title>Parts ?{query}</title><body style='background:#fe8'>{}{}{}", part("First"), part("Second"), part("Third"));
            (String::new(), page)
        });
        glib::MainContext::default().block_on(async {
            go(&browser, &format!("{site}/?one")).await;
            let view = browser.current().unwrap().view().unwrap();
            let file = data.path().join("all.pdf");
            browser.write_pdf(&view, None, "Parts", &file, &wanted(false, vec![]));
            until("the PDF is there", || !browser.printing.get() && file.exists()).await;
            pause(500).await;
            let pdf = std::fs::read(&file).unwrap();
            let text = String::from_utf8_lossy(&pdf).into_owned();
            println!("{} bytes, sheets {:?}, fonts {}", pdf.len(), sheets(&pdf), text.matches("/FontFile2").count());
            assert!(pdf.starts_with(b"%PDF") && sheets(&pdf).len() >= 3 && sheets(&pdf).iter().all(|sheet| *sheet == (595.0, 842.0)));
            assert!(text.contains("/ToUnicode"), "text that can be selected: the engine lacks 0067");
            println!("ok: the text of all pages is text, on sheets of A4");
            // Both fonts whole would be several megabytes, and the second one is not to be read at all then.
            assert!(pdf.len() < 300_000, "the fonts are there whole: the engine lacks 0068, or found no harfbuzz-subset");
            println!("ok: of its fonts there is what the page shows");
            assert!(["First", "Second", "Third"].iter().all(|name| text.contains(&format!("/URI (https://example.org/{name})"))) && text.contains("/Dest /Third"), "the engine lacks 0069");
            println!("ok: its links lead to their pages");

            let second = data.path().join("second.pdf");
            browser.write_pdf(&view, None, "Parts", &second, &wanted(true, vec![(1, 1)]));
            until("the second page is there", || !browser.printing.get() && second.exists()).await;
            pause(500).await;
            assert_eq!(sheets(&std::fs::read(&second).unwrap()), [(842.0, 595.0)]);
            println!("ok: one page alone, on a sheet that lies on its side");
            let none = data.path().join("none.pdf");
            browser.write_pdf(&view, None, "Parts", &none, &wanted(false, vec![(90, 95)]));
            until("a page that is not there is refused", || !browser.printing.get()).await;
            pause(500).await;
            assert!(!none.exists());

            // The page itself asks to be printed, more than once: one window of ours, with the printers there are.
            let open = || gtk::Window::list_toplevels().into_iter().filter_map(|w| w.downcast::<gtk::Window>().ok()).filter(|w| w.is_visible() && w.title().is_some_and(|t| t == "Print")).collect::<Vec<_>>();
            view.call_in(None, "print(); print(); return ''", &[], |_| {});
            until("the window that asks where to", || !open().is_empty()).await;
            pause(500).await;
            assert_eq!(open().len(), 1);
            println!("ok: a page that asks to be printed gets our window");
            open()[0].close();
            until("it is closed", || open().is_empty() && browser.asking_to_print.borrow().upgrade().is_none()).await;
            let printers = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let found = printers.clone();
            crate::print::find_printers(Box::new(move |name, usual| found.borrow_mut().push((name.to_string(), usual))));
            println!("printers: {:?}", printers.borrow());
            assert!(printers.borrow().iter().all(|(name, _)| !name.is_empty() && name != "Microsoft Print to PDF"));
            // The page is laid out for the screen again, and still there.
            go(&browser, &format!("{site}/?two")).await;
        });
        passed("a_page_is_saved_as_a_pdf_with_its_text");
    }
}
