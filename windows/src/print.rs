//! Printing. WebKit lays the page out for the paper and draws each sheet as an image of the size the
//! printer wants; the dialog and the printer are GTK's, which uses those of Windows. A PDF with text
//! that can be selected is made in another way: pdf.rs. The window that asks which of the two it is to
//! be is the one of the Linux version.
use crate::browser::Browser;
use crate::tab::windows_name;
use crate::webkit::{Frame, View};
use adw::prelude::*;
use gtk::cairo;
use gtk::glib;
use gtk::glib::clone;
use std::cell::{Cell, RefCell};
use r3dbrowser_widgets::print::{Found, To, Wanted, ask};
use std::path::Path;
use std::rc::Rc;
use windows_sys::Win32::Graphics::Printing::{EnumPrintersW, GetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_INFO_4W};

/// Dots per inch. More than this no eye tells apart on paper, and a sheet of 300 takes 35 MB.
const DOTS: f64 = 300.0;
const POINTS: f64 = 72.0; // of which an inch has 72
/// Pictures far down a page wait until someone scrolls there, which nobody does on paper.
pub const PICTURES: &str = "const waiting = [...document.querySelectorAll('img[loading=lazy]')].filter((image) => !image.complete);
    waiting.forEach((image) => image.loading = 'eager');
    await Promise.race([Promise.all(waiting.map((image) => image.decode().catch(() => 0))), new Promise((go) => setTimeout(go, 5000))]);
    return ''";

/// Where pictures of the pages go.
pub enum Onto<'a> {
    /// Windows' own window asks.
    Asked,
    /// Only with a WebKit that makes no PDFs itself.
    File(&'a Path),
    Printer { name: &'a str, copies: u32, wanted: &'a Wanted },
}

/// The printers of this computer, but for the one that makes PDFs: ours have text in them.
pub fn find_printers(found: Found) {
    let text = |at: *const u16| {
        // SAFETY: Windows ends its texts with a zero.
        let length = (0..).take_while(|i| unsafe { *at.add(*i) } != 0).count();
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(at, length) })
    };
    let mut usual = [0u16; 260];
    let mut length = usual.len() as u32;
    // SAFETY: a buffer of the length that is given. It stays empty if there is no usual printer.
    unsafe { GetDefaultPrinterW(usual.as_mut_ptr(), &mut length) };
    let usual = text(usual.as_ptr());
    let (mut size, mut count) = (0, 0);
    let which = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    // SAFETY: the first call only says how much room the list needs, and the second gets that much, aligned
    // for the pointers in it. The texts are in the same room.
    unsafe {
        EnumPrintersW(which, std::ptr::null(), 4, std::ptr::null_mut(), 0, &mut size, &mut count);
        let mut room = vec![0u64; (size as usize).div_ceil(8)];
        if size == 0 || EnumPrintersW(which, std::ptr::null(), 4, room.as_mut_ptr().cast(), size, &mut size, &mut count) == 0 {
            return;
        }
        for printer in std::slice::from_raw_parts(room.as_ptr().cast::<PRINTER_INFO_4W>(), count as usize) {
            let name = text(printer.pPrinterName);
            if name != "Microsoft Print to PDF" {
                found(&name, name == usual);
            }
        }
    }
}

impl Browser {
    /// Asks where a frame of the page goes, or all of it. With `print` a printer is offered first, else a PDF.
    pub fn ask_to_print(self: &Rc<Self>, view: &Rc<View>, frame: Option<Frame>, title: &str, print: bool) {
        if self.printing.get() || self.asking_to_print.borrow().upgrade().is_some() {
            return; // A page that asks twice has one window.
        }
        let asking = Rc::new(());
        self.asking_to_print.replace(Rc::downgrade(&asking));
        let (this, view, title) = (self.clone(), view.clone(), title.to_string());
        // Later: a page asks from inside WebKit, where no window is to be opened.
        glib::idle_add_local_once(move || {
            let (window, name) = (this.window().clone(), windows_name(&format!("{title}.pdf")));
            ask(window.upcast_ref(), &name, print, find_printers, move |wanted| {
                drop(asking);
                match &wanted.to {
                    To::File(file) => this.write_pdf(&view, frame, &title, file, &wanted),
                    To::Printer { name, copies } => this.print(&view, frame, &title, Onto::Printer { name, copies: *copies, wanted: &wanted }),
                    To::System => this.print(&view, frame, &title, Onto::Asked),
                }
            });
        });
    }

    /// Prints pictures of the pages.
    pub fn print(self: &Rc<Self>, view: &Rc<View>, frame: Option<Frame>, title: &str, onto: Onto) {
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
        if let Onto::Printer { name, copies, wanted } = &onto {
            let settings = gtk::PrintSettings::new();
            settings.set_printer(name);
            settings.set_n_copies(*copies as i32);
            settings.set_paper_size(&wanted.setup.paper_size());
            settings.set_orientation(wanted.setup.orientation());
            if !wanted.ranges.is_empty() {
                let end = |page: u32| page.min(i32::MAX as u32) as i32;
                let ranges: Vec<_> = wanted.ranges.iter().map(|(first, last)| gtk::PageRange::new(end(*first), end(*last))).collect();
                settings.set_print_pages(gtk::PrintPages::Ranges);
                settings.set_page_ranges(&ranges);
            }
            job.set_print_settings(Some(&settings));
            job.set_default_page_setup(Some(&wanted.setup));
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
                            this.notify("Text in this PDF cannot be selected. Choose Save as PDF when printing to keep it", None);
                        }
                    }
                    gtk::PrintOperationResult::Error => this.notify("The page could not be printed", None),
                    _ => {}
                }
            }
        ));
        let action = match onto {
            Onto::File(file) => {
                job.set_export_filename(file);
                gtk::PrintOperationAction::Export
            }
            Onto::Printer { .. } => gtk::PrintOperationAction::Print,
            Onto::Asked => gtk::PrintOperationAction::PrintDialog,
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
            self.ask_to_print(&view, None, &tab.page().title(), true);
        }
    }
}
