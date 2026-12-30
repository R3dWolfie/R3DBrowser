//! Printing. WebKit lays the page out for the paper and draws each sheet as an image of the size the
//! printer wants; the dialog and the printer are GTK's, which uses those of Windows. A PDF with text
//! that can be selected is made in another way: pdf.rs.
use crate::browser::Browser;
use crate::webkit::{Frame, View};
use adw::prelude::*;
use gtk::cairo;
use gtk::glib;
use gtk::glib::clone;
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

/// Dots per inch. More than this no eye tells apart on paper, and a sheet of 300 takes 35 MB.
const DOTS: f64 = 300.0;
const POINTS: f64 = 72.0; // of which an inch has 72
/// Pictures far down a page wait until someone scrolls there, which nobody does on paper.
pub const PICTURES: &str = "const waiting = [...document.querySelectorAll('img[loading=lazy]')].filter((image) => !image.complete);
    waiting.forEach((image) => image.loading = 'eager');
    await Promise.race([Promise.all(waiting.map((image) => image.decode().catch(() => 0))), new Promise((go) => setTimeout(go, 5000))]);
    return ''";

impl Browser {
    /// Prints a frame of the page `view` shows, or all of it: after asking on which printer, or into a
    /// PDF file.
    pub fn print(self: &Rc<Self>, view: &Rc<View>, frame: Option<Frame>, title: &str, file: Option<&Path>) {
        if self.printing.replace(true) {
            return; // A page that asks twice still has one dialog.
        }
        let frame = Rc::new(frame.unwrap_or_else(|| view.main_frame()));
        let job = gtk::PrintOperation::new();
        job.set_job_name(title);
        job.set_unit(gtk::Unit::Points);
        job.set_allow_async(true);
        job.set_show_progress(true);
        if let Some(settings) = &*self.print_settings.borrow() {
            job.set_print_settings(Some(settings));
        }
        // How high each sheet is for a width of one, once WebKit has laid the page out.
        let sheets: Rc<RefCell<Option<Vec<f64>>>> = Rc::default();
        let paper = Rc::new(Cell::new((0.0, 0.0)));
        job.connect_begin_print(clone!(
            #[strong]
            view,
            #[strong]
            frame,
            #[strong]
            sheets,
            #[strong]
            paper,
            move |_, context| {
                paper.set((context.width(), context.height()));
                let sheets = sheets.clone();
                view.lay_out(&frame, paper.get(), move |found| drop(sheets.replace(Some(found))));
            }
        ));
        // Asked again and again until there is an answer.
        job.connect_paginate(clone!(
            #[strong]
            sheets,
            move |job, _| {
                let count = sheets.borrow().as_ref().map(Vec::len);
                if let Some(count) = count {
                    job.set_n_pages(count.max(1) as i32);
                }
                count.is_some()
            }
        ));
        job.connect_draw_page(clone!(
            #[strong]
            view,
            #[strong]
            frame,
            #[strong]
            sheets,
            #[strong]
            paper,
            move |job, context, number| {
                let Some(ratio) = sheets.borrow().as_ref().and_then(|sheets| sheets.get(number as usize).copied()) else { return };
                let dots = context.dpi_x().clamp(POINTS, DOTS);
                let width = (paper.get().0 / POINTS * dots).round().max(1.0);
                let size = (width as u32, (width * ratio).round().max(1.0) as u32);
                job.set_defer_drawing();
                let (job, context) = (job.clone(), context.clone());
                view.draw_sheet(&frame, paper.get(), number as u32, size, move |image| {
                    if let Some((pixels, stride)) = image
                        && let Ok(image) = cairo::ImageSurface::create_for_data(pixels, cairo::Format::Rgb24, size.0 as i32, size.1 as i32, stride as i32)
                    {
                        let sheet = context.cairo_context();
                        sheet.scale(POINTS / dots, POINTS / dots);
                        // Past the last sheet there is nobody left to tell.
                        let _ = sheet.set_source_surface(&image, 0.0, 0.0).and_then(|()| sheet.paint());
                    }
                    job.draw_page_finish();
                });
            }
        ));
        job.connect_done(clone!(
            #[strong(rename_to = this)]
            self,
            #[strong]
            view,
            move |job, result| {
                view.end_printing();
                this.printing.set(false);
                match result {
                    gtk::PrintOperationResult::Apply => {
                        let settings = job.print_settings();
                        // Windows' own printer for files got pictures of the pages, as every printer does.
                        let into_a_pdf = settings.as_ref().and_then(|settings| settings.printer()).is_some_and(|printer| printer.contains("PDF"));
                        this.print_settings.replace(settings);
                        if into_a_pdf {
                            this.notify("Text in a printed PDF cannot be selected. Save as PDF, in the menu, keeps it", None);
                        }
                    }
                    gtk::PrintOperationResult::Error => this.notify("The page could not be printed", None),
                    _ => {}
                }
            }
        ));
        let action = match file {
            Some(file) => {
                job.set_export_filename(file);
                gtk::PrintOperationAction::Export
            }
            None => gtk::PrintOperationAction::PrintDialog,
        };
        let this = self.clone();
        view.call(PICTURES, &[], move |_| {
            // Later: this is called from inside WebKit, and the dialog takes its time.
            glib::idle_add_local_once(move || {
                if let Err(why) = job.run(action, Some(this.window())) {
                    this.printing.set(false);
                    this.notify(&format!("Could not print: {}", why.message()), None);
                }
            });
        });
    }

    pub fn print_page(self: &Rc<Self>) {
        let Some(tab) = self.current().filter(|tab| !tab.failed()) else { return };
        if let Some(view) = tab.view() {
            self.print(&view, None, &tab.page().title(), None);
        }
    }
}
