//! Save as PDF. WebKit makes the file (our patch `0067`), with the page's text as text and its links;
//! what print.rs sends to a printer are pictures of the pages. The dialog is that of the Linux version.
use crate::browser::Browser;
use crate::print::PICTURES;
use crate::tab::windows_name;
use crate::webkit::View;
use adw::prelude::*;
use gtk::{gio, glib};
use r3dbrowser_widgets::pdf::{Wanted, ask};
use std::rc::Rc;

impl Browser {
    pub fn save_pdf(self: &Rc<Self>) {
        let Some(tab) = self.current().filter(|tab| !tab.failed()) else { return };
        let Some(view) = tab.view() else { return };
        let title = tab.page().title();
        let this = self.clone();
        ask(self.window().upcast_ref(), &windows_name(&format!("{title}.pdf")), move |wanted| this.write_pdf(&view, &title, wanted));
    }

    /// Saves the page as it was asked for, and says so.
    pub fn write_pdf(self: &Rc<Self>, view: &Rc<View>, title: &str, wanted: Wanted) {
        if self.printing.replace(true) {
            return; // It is laid out for something else just now.
        }
        let (this, page, title) = (self.clone(), view.clone(), title.to_string());
        view.call(PICTURES, &[], move |_| {
            let (setup, points) = (&wanted.setup, gtk::Unit::Points);
            let area = (setup.page_width(points), setup.page_height(points));
            let margins = [setup.top_margin(points), setup.right_margin(points), setup.bottom_margin(points), setup.left_margin(points)];
            let made = {
                let (this, page, file, all) = (this.clone(), page.clone(), wanted.file.clone(), wanted.ranges.is_empty());
                // Later: this is called from inside WebKit.
                move |pdf| drop(glib::spawn_future_local(async move { this.pdf_made(&page, pdf, file, all).await }))
            };
            if !page.pdf(&page.main_frame(), area, margins, &wanted.ranges, made) {
                // An older build of WebKit: pictures of all pages, as a printer gets them.
                this.printing.set(false);
                this.print(&page, None, &title, Some(&wanted.file));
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
    use std::path::Path;

    /// The sheets of a PDF by their width and height in points, as Skia writes them.
    fn sheets(pdf: &[u8]) -> Vec<(f64, f64)> {
        let text = String::from_utf8_lossy(pdf);
        let sheet = |rest: &str| {
            let numbers: Vec<f64> = rest.split(']').next().unwrap_or_default().split_whitespace().filter_map(|number| number.parse().ok()).collect();
            (numbers[2].round(), numbers[3].round())
        };
        text.split("/MediaBox [").skip(1).map(sheet).collect()
    }

    fn wanted(file: &Path, landscape: bool, ranges: Vec<(u32, u32)>) -> Wanted {
        let setup = gtk::PageSetup::new();
        setup.set_paper_size_and_default_margins(&gtk::PaperSize::new(Some("iso_a4")));
        setup.set_orientation(if landscape { gtk::PageOrientation::Landscape } else { gtk::PageOrientation::Portrait });
        Wanted { setup, ranges, file: file.into() }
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
            browser.write_pdf(&view, "Parts", wanted(&file, false, vec![]));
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
            browser.write_pdf(&view, "Parts", wanted(&second, true, vec![(1, 1)]));
            until("the second page is there", || !browser.printing.get() && second.exists()).await;
            pause(500).await;
            assert_eq!(sheets(&std::fs::read(&second).unwrap()), [(842.0, 595.0)]);
            println!("ok: one page alone, on a sheet that lies on its side");
            let none = data.path().join("none.pdf");
            browser.write_pdf(&view, "Parts", wanted(&none, false, vec![(90, 95)]));
            until("a page that is not there is refused", || !browser.printing.get()).await;
            pause(500).await;
            assert!(!none.exists());
            // The page is laid out for the screen again, and still there.
            go(&browser, &format!("{site}/?two")).await;
        });
        passed("a_page_is_saved_as_a_pdf_with_its_text");
    }
}
