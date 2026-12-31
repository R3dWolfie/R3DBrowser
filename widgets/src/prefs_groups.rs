//! Groups of the settings' General and Appearance pages that are the same in every version. A
//! version puts them on its pages in the order it wants, with its own between them.
use crate::prefs::{Frame, Host, Removable, choice, group, number, switch};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gdk, gio, glib};
use r3dbrowser_core::address::{homepage_address, host_of};
use r3dbrowser_core::settings::{ACCENTS, Scheme, Startup, valid_search};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

pub fn startup<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) {
    let group = group(page, "Startup", "");
    let options = [Startup::RestoreTabs, Startup::Homepage, Startup::NewTab];
    let at = options.iter().position(|o| *o == host.settings().startup).unwrap_or(0);
    group.add(&choice("When R3DBrowser starts", "", &["Continue where you left off", "Open the homepage", "Open a new tab"], at, {
        let host = host.clone();
        move |at| host.change(&|s| s.startup = options[at])
    }));
}

pub fn homepage<H: Host>(host: &Rc<H>, frame: &Rc<Frame>, page: &adw::PreferencesPage) {
    let group = group(page, "Homepage", "Leave the address empty for the new tab page.");
    let home = adw::EntryRow::builder().title("Homepage address").text(&host.settings().homepage).show_apply_button(true).build();
    let current = gtk::Button::builder().label("Use Current Page").valign(gtk::Align::Center).css_classes(["flat"]).build();
    home.add_suffix(&current);
    home.connect_apply(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        move |home| match homepage_address(&home.text()) {
            Some(address) => {
                home.remove_css_class("error");
                home.set_text(&address);
                host.change(&|s| s.homepage = address.clone());
            }
            None => {
                home.add_css_class("error");
                frame.toast("That is not a web address");
            }
        }
    ));
    current.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        #[weak]
        home,
        move |_| match host.current_address() {
            Some(address) => {
                home.set_text(&address);
                home.remove_css_class("error");
                host.change(&|s| s.homepage = address.clone());
            }
            None => frame.toast("The tab in front has no web page"),
        }
    ));
    group.add(&home);
    group.add(&switch(host, "Open the homepage in new tabs", "", |s| s.new_tab_is_homepage, |s, on| s.new_tab_is_homepage = on));
    group.add(&switch(host, "Show the home button", "In the toolbar", |s| s.home_button, |s, on| s.home_button = on));
}

pub fn search<H: Host>(host: &Rc<H>, frame: &Rc<Frame>, page: &adw::PreferencesPage) {
    let group = group(page, "Search", "");
    let (engines, now) = (host.settings().engines(), host.settings().search.clone());
    let mut names: Vec<&str> = engines.iter().map(|e| e.0.as_str()).collect();
    names.push("Another one");
    let at = engines.iter().position(|e| e.1 == now).unwrap_or(engines.len());
    let custom = adw::EntryRow::builder()
        .title("Search address, with %s where the words go")
        .text(&now)
        .show_apply_button(true)
        .visible(at == engines.len())
        .build();
    group.add(&choice("Search engine", "Used when you type words in the address bar", &names, at, {
        let (host, custom, engines) = (host.clone(), custom.clone(), engines.clone());
        move |at| {
            custom.set_visible(at == engines.len());
            match engines.get(at) {
                Some(engine) => host.change(&|s| s.search = engine.1.clone()),
                None => {
                    custom.grab_focus();
                }
            }
        }
    }));
    custom.connect_apply(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        move |custom| {
            let address = custom.text().trim().to_string();
            if valid_search(&address) {
                custom.remove_css_class("error");
                host.change(&|s| s.search = address.clone());
                frame.toast("Search engine changed");
            } else {
                custom.add_css_class("error");
                frame.toast("A search address looks like https://example.com/search?q=%s");
            }
        }
    ));
    group.add(&custom);
}

pub fn downloads<H: Host>(host: &Rc<H>, frame: &Rc<Frame>, page: &adw::PreferencesPage) {
    let group = group(page, "Downloads", "");
    let folder = adw::ActionRow::builder().title("Save files to").use_markup(false).subtitle_selectable(true).build();
    let choose = gtk::Button::builder().label("Choose…").valign(gtk::Align::Center).build();
    let reset = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text("Back to the Downloads folder")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    folder.add_suffix(&reset);
    folder.add_suffix(&choose);
    let show_folder = clone!(
        #[weak]
        host,
        #[weak]
        folder,
        #[weak]
        reset,
        move || {
            folder.set_subtitle(&host.download_folder().to_string_lossy());
            reset.set_visible(!host.settings().download_dir.is_empty());
        }
    );
    show_folder();
    choose.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        #[strong]
        show_folder,
        move |_| {
            let start = gio::File::for_path(host.download_folder());
            let dialog = gtk::FileDialog::builder().title("Save Files To").initial_folder(&start).build();
            let show_folder = show_folder.clone();
            glib::spawn_future_local(async move {
                let chosen = dialog.select_folder_future(Some(&frame.window)).await.ok().and_then(|f| f.path());
                if let Some(path) = chosen.and_then(|p| p.to_str().map(String::from)) {
                    host.change(&|s| s.download_dir = path.clone());
                    show_folder();
                }
            });
        }
    ));
    reset.connect_clicked(clone!(
        #[weak]
        host,
        move |_| {
            host.change(&|s| s.download_dir.clear());
            show_folder();
        }
    ));
    group.add(&folder);
    group.add(&switch(host, "Always ask where to save", "", |s| s.ask_where_to_save, |s, on| s.ask_where_to_save = on));
}

pub fn zoom<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) {
    let group = group(page, "Zoom", "");
    let mut zooms = vec![50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300];
    let percent = (host.settings().zoom * 100.0).round() as i32;
    if !zooms.contains(&percent) {
        zooms.push(percent);
        zooms.sort();
    }
    let labels: Vec<String> = zooms.iter().map(|z| format!("{z}%")).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let at = zooms.iter().position(|z| *z == percent).unwrap_or(0);
    group.add(&choice("Default zoom", "Pages you have not zoomed yourself", &labels, at, {
        let host = host.clone();
        move |at| {
            let (old, new) = (host.settings().zoom, zooms[at] as f64 / 100.0);
            host.change(&|s| s.zoom = new);
            host.default_zoom_changed(old, new);
        }
    }));
}

/// Returns the group, for what else a version does with tabs that are left alone.
pub fn sleeping_tabs<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) -> adw::PreferencesGroup {
    let group = group(
        page,
        "Sleeping Tabs",
        "Tabs you have not looked at for a while are unloaded to free memory. They come back as you left them when you select them. Pinned tabs and tabs playing sound never sleep.",
    );
    let now = host.settings().sleep_minutes;
    let mut times = vec![0, 1, 5, 15, 30, 60, 240];
    if !times.contains(&now) {
        times.push(now);
        times.sort();
    }
    let labels: Vec<String> = times
        .iter()
        .map(|t| match *t {
            0 => "Never".into(),
            1 => "1 minute".into(),
            t if t % 60 == 0 => format!("{} hour{}", t / 60, if t == 60 { "" } else { "s" }),
            t => format!("{t} minutes"),
        })
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let at = times.iter().position(|t| *t == now).unwrap_or(0);
    group.add(&choice("Put tabs to sleep after", "", &labels, at, {
        let host = host.clone();
        move |at| host.change(&|s| s.sleep_minutes = times[at])
    }));
    group
}

pub fn never_sleep<H: Host>(host: &Rc<H>, frame: &Rc<Frame>, page: &adw::PreferencesPage) {
    let group = group(page, "Sites That Never Sleep", "For chat, mail and anything else that must keep running in the background.");
    let add_current = gtk::Button::builder().label("Add Current Site").css_classes(["flat"]).build();
    group.set_header_suffix(Some(&add_current));
    let add = adw::EntryRow::builder().title("Add a site, such as mail.example.com").show_apply_button(true).build();
    group.add(&add);
    let list = Removable::new(
        &group,
        "No sites yet",
        clone!(
            #[weak]
            host,
            #[upgrade_or_default]
            move || host.settings().never_sleep.iter().map(|site| (site.clone(), String::new(), site.clone())).collect()
        ),
        clone!(
            #[weak]
            host,
            move |site| host.change(&|s| {
                s.never_sleep.remove(site);
            })
        ),
    );
    let add_site = clone!(
        #[weak]
        host,
        #[weak]
        frame,
        #[upgrade_or]
        false,
        move |text: &str| match host_of(text) {
            Some(site) => {
                host.change(&|s| {
                    s.never_sleep.insert(site.clone());
                });
                list.refresh();
                true
            }
            None => {
                frame.toast("That is not the name of a site");
                false
            }
        }
    );
    add.connect_apply({
        let add_site = add_site.clone();
        move |add| {
            if add_site(&add.text()) {
                add.set_text("");
            }
        }
    });
    add_current.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        move |_| match host.current_address() {
            Some(address) => {
                add_site(&address);
            }
            None => frame.toast("The tab in front has no web page"),
        }
    ));
}

pub fn picture_in_picture<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) {
    let group = group(page, "Picture-in-Picture", "");
    group.add(&switch(
        host,
        "Pop out playing videos",
        "A video playing with sound goes on in a small window when you switch to another tab, and comes back when you return",
        |s| s.pip_auto,
        |s, on| s.pip_auto = on,
    ));
}

/// Returns the row, for a line about each shape a version knows.
pub fn mouse_gestures<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) -> adw::ExpanderRow {
    let group = group(
        page,
        "Mouse Gestures",
        "Hold the right mouse button over a page and draw a shape. A right click without moving opens the menu as ever.",
    );
    let gestures = adw::ExpanderRow::builder().title("Mouse gestures").show_enable_switch(true).expanded(true).build();
    gestures.set_enable_expansion(host.settings().mouse_gestures);
    gestures.connect_enable_expansion_notify(clone!(
        #[weak]
        host,
        move |row| host.change(&|s| s.mouse_gestures = row.enables_expansion())
    ));
    group.add(&gestures);
    gestures
}

// ---- Appearance ----

pub fn theme<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) {
    let group = group(page, "Theme", "");
    let now = host.settings().scheme;
    let themes = gtk::Box::builder().spacing(12).homogeneous(true).build();
    let mut first: Option<gtk::ToggleButton> = None;
    for (scheme, label, class) in [(Scheme::Dark, "Dark", "dark"), (Scheme::Light, "Light", "light"), (Scheme::System, "Follow System", "system")] {
        let preview = gtk::Box::builder().css_classes(["theme-preview", class]).height_request(64).build();
        preview.append(&gtk::Box::builder().css_classes(["bar"]).hexpand(true).valign(gtk::Align::Start).height_request(14).build());
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
        content.append(&preview);
        content.append(&gtk::Label::new(Some(label)));
        let button = gtk::ToggleButton::builder().child(&content).active(now == scheme).css_classes(["theme"]).build();
        match &first {
            Some(first) => button.set_group(Some(first)),
            None => first = Some(button.clone()),
        }
        button.connect_toggled(clone!(
            #[weak]
            host,
            move |button| {
                if button.is_active() {
                    host.change(&|s| s.scheme = scheme);
                }
            }
        ));
        themes.append(&button);
    }
    group.add(&themes);
}

pub fn dark_pages<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) {
    use r3dbrowser_core::dark::CHOICES;
    let group = group(page, "Pages", "");
    let choices: Vec<&str> = CHOICES.iter().map(|c| c.0).collect();
    let chosen = CHOICES.iter().position(|c| c.1 == host.settings().dark_pages).unwrap_or_default();
    group.add(&choice(
        "Dark pages",
        "Light sites are shown dark. Ctrl+Alt+D turns it off on one site",
        &choices,
        chosen,
        clone!(
            #[weak]
            host,
            move |at| host.change(&|s| s.dark_pages = CHOICES[at].1)
        ),
    ));
}

/// The accent of a browser without a theme of its own colours. `changed` is called after each change.
pub fn accent<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage, changed: &Rc<dyn Fn()>) -> adw::PreferencesGroup {
    let group = group(page, "Accent Colour", "");
    let swatches = gtk::Box::builder().spacing(10).valign(gtk::Align::Center).margin_top(10).margin_bottom(10).build();
    let hue = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 359.0, 1.0);
    hue.set_value(host.settings().accent_hue as f64);
    hue.set_hexpand(true);
    hue.add_css_class("hue");
    // The wheel over the slider scrolls the page like anywhere else, instead of changing the colour.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    wheel.connect_scroll(clone!(
        #[weak]
        hue,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, _, dy| {
            let scrolled = hue.ancestor(gtk::ScrolledWindow::static_type()).and_downcast::<gtk::ScrolledWindow>();
            if let Some(page) = scrolled.map(|s| s.vadjustment()) {
                page.set_value(page.value() + dy * page.step_increment().max(40.0));
            }
            glib::Propagation::Stop
        }
    ));
    hue.add_controller(wheel);
    // Their colours cannot come from the palette: each shows a hue other than the current one.
    let colours = gtk::CssProvider::new();
    let css: String = ACCENTS.iter().map(|(_, hue)| format!("button.swatch.hue-{hue} {{ background-color: oklch(0.6 0.19 {hue}); }}\n")).collect();
    colours.load_from_string(&css);
    gtk::style_context_add_provider_for_display(&gdk::Display::default().expect("no display"), &colours, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    let buttons: Rc<Vec<(u16, gtk::ToggleButton)>> = Rc::new(
        ACCENTS
            .iter()
            .map(|(name, hue)| {
                let button = gtk::ToggleButton::builder().tooltip_text(*name).css_classes(["swatch", &format!("hue-{hue}")]).build();
                button.set_child(Some(&gtk::Image::from_icon_name("object-select-symbolic")));
                swatches.append(&button);
                (*hue, button)
            })
            .collect(),
    );
    // Set while the controls are made to match the setting, so that they do not change it back.
    let syncing = Rc::new(Cell::new(false));
    let sync = clone!(
        #[weak]
        host,
        #[weak]
        hue,
        #[strong]
        buttons,
        #[strong]
        syncing,
        #[strong]
        changed,
        move || {
            changed();
            syncing.set(true);
            let now = host.settings().accent_hue;
            buttons.iter().for_each(|(hue, button)| button.set_active(*hue == now));
            hue.set_value(now as f64);
            syncing.set(false);
        }
    );
    sync();
    for (colour, button) in buttons.iter() {
        let colour = *colour;
        button.connect_toggled(clone!(
            #[weak]
            host,
            #[strong]
            syncing,
            #[strong]
            sync,
            move |_| {
                if !syncing.get() {
                    host.change(&|s| s.accent_hue = colour);
                    sync();
                }
            }
        ));
    }
    // Dragging the slider recolours everything as it moves, but not more often than the screen
    // can show, and the settings file is not rewritten for every step in between.
    let pending: Rc<Cell<Option<glib::SourceId>>> = Rc::default();
    hue.connect_value_changed(clone!(
        #[weak]
        host,
        #[strong]
        sync,
        move |hue| {
            if syncing.get() {
                return;
            }
            if let Some(timer) = pending.take() {
                timer.remove();
            }
            let (value, pending_done, sync) = (hue.value() as u16, pending.clone(), sync.clone());
            pending.set(Some(glib::timeout_add_local_once(Duration::from_millis(30), move || {
                pending_done.take();
                host.change(&|s| s.accent_hue = value);
                sync();
            })));
        }
    ));
    let presets = adw::ActionRow::builder().title("Colour").build();
    presets.add_suffix(&swatches);
    group.add(&presets);
    let custom = adw::ActionRow::builder().title("Any colour").build();
    custom.add_suffix(&hue);
    group.add(&custom);
    group
}

/// Font sizes, the text of reader view if this version has one (the smallest and largest it can
/// be, in percent), and spelling.
pub fn text_on_pages<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage, reader: Option<(u32, u32)>) {
    let group = group(page, "Text on Pages", "");
    let (size, smallest, reader_size) = (host.settings().font_size, host.settings().min_font_size, host.settings().reader_text_size);
    group.add(&number("Font size", "For pages that do not choose one. Most browsers use 16", (9.0, 40.0), size as f64, {
        let host = host.clone();
        move |size| host.change(&|s| s.font_size = size as u32)
    }));
    group.add(&number("Smallest font size", "No page shows text smaller than this. 0 for no limit", (0.0, 24.0), smallest as f64, {
        let host = host.clone();
        move |size| host.change(&|s| s.min_font_size = size as u32)
    }));
    if let Some(sizes) = reader {
        group.add(&number("Reader view text size", "In percent. The A− and A+ buttons of reader view change it too", (sizes.0 as f64, sizes.1 as f64), reader_size.clamp(sizes.0, sizes.1) as f64, {
            let host = host.clone();
            move |size| host.change(&|s| s.reader_text_size = size as u32)
        }));
    }
    group.add(&switch(host, "Check spelling", "Of what you type, in the languages your system is set to", |s| s.spell_check, |s, on| s.spell_check = on));
}

// ---- AI Agents ----

/// The whole AI Agents page. `program` is how a terminal starts this browser, quoted for it.
pub fn agents<H: Host>(host: &Rc<H>, frame: &Rc<Frame>, page: &adw::PreferencesPage, program: &str) {
    let about = "Programs like Claude Code and Codex can open pages here, read them and click for you. \
                 They use the sites you are signed in to, only in tabs they open or you share with them. \
                 They never see saved passwords or private windows.";
    let allow = group(page, "AI Agents", about);
    allow.add(&switch(host, "Allow agents", "Any program running under your account can connect while this is on", |s| s.agent_control, |s, on| {
        s.agent_control = on;
        s.agent_search &= on;
    }));
    allow.add(&switch(host, "Search history and bookmarks", "Agents can look up addresses and titles you have visited", |s| s.agent_search, |s, on| s.agent_search = on));

    let connect = group(page, "Connect an Agent", "Run one of these once in a terminal.");
    for (name, command) in [
        ("Claude Code", format!("claude mcp add r3dbrowser -- {program} --mcp")),
        ("Codex", format!("codex mcp add r3dbrowser -- {program} --mcp")),
    ] {
        let row = adw::ActionRow::builder().title(name).subtitle(&command).subtitle_selectable(true).use_markup(false).build();
        let copy = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copy").valign(gtk::Align::Center).css_classes(["flat"]).build();
        copy.connect_clicked(clone!(
            #[weak]
            frame,
            move |button| {
                button.clipboard().set_text(&command);
                frame.toast("Copied");
            }
        ));
        row.add_suffix(&copy);
        connect.add(&row);
    }
}

// ---- About ----

pub fn crash_reports<H: Host>(host: &Rc<H>, page: &adw::PreferencesPage) {
    let group = group(page, "Crash Reports", "");
    group.add(&switch(
        host,
        "Send crash reports",
        "Without asking each time. They hold no pages, history or anything typed",
        |s| s.send_crash_reports,
        |s, on| s.send_crash_reports = on,
    ));
}
