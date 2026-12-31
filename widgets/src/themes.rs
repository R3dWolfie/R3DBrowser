//! Themes in the settings: a row of them to choose from, and the editor for the user's own. What a
//! theme is, and what may be in one, is core/src/theme.rs.
use crate::prefs::{Frame, Host, group};
use crate::prefs_groups;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{cairo, gdk, gio, glib, pango};
use r3dbrowser_core::settings::{Scheme, Settings};
use r3dbrowser_core::theme::{self, CORNERS, Colour, PARTS, READY, TEXT_SIZES, Theme, VEILS};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

const ENDING: &str = "r3dtheme";
type Again = Rc<OnceCell<Weak<dyn Fn()>>>;

/// The themes, what can be done with the one in use, and the accent of those that have none.
pub fn groups<H: Host>(host: &Rc<H>, frame: &Rc<Frame>, page: &adw::PreferencesPage) {
    let row = group(page, "Colours and Look", "Choose a theme, or make it your own: every colour, the font, the corners, a picture and your own rules.");
    let tiles = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(6)
        .column_spacing(8)
        .row_spacing(8)
        .build();
    row.add(&tiles);
    let button = |label: &str| gtk::Button::builder().label(label).build();
    let (edit, open, save, remove) = (button("Customise…"), button("Open a Theme File…"), button("Save as File…"), button("Delete"));
    let buttons = gtk::Box::builder().spacing(8).margin_top(12).build();
    [&edit, &open, &save, &remove].into_iter().for_each(|button| buttons.append(button));
    row.add(&buttons);

    // Which tiles there are is all that rebuilding changes: moving a slider draws them again.
    let shown: Rc<RefCell<Vec<String>>> = Rc::default();
    let accent: Rc<RefCell<Option<adw::PreferencesGroup>>> = Rc::default();
    // What follows when a tile is chosen, which is what makes the tiles.
    let again: Again = Rc::default();
    let refresh: Rc<dyn Fn()> = Rc::new(clone!(
        #[weak]
        host,
        #[weak]
        tiles,
        #[weak]
        edit,
        #[weak]
        remove,
        #[strong]
        accent,
        #[strong]
        again,
        move || {
            let (names, now, own, tinted) = {
                let settings = host.settings();
                let theme = settings.theme();
                let ready = READY.iter().map(|(name, ..)| name.to_string()).filter(|name| settings.themes.iter().all(|own| own.name != *name));
                let names: Vec<String> = ready.chain(settings.themes.iter().map(|theme| theme.name.clone())).collect();
                // A theme that is gone, or none at all, is the browser as it is.
                let now = if theme.name.is_empty() { READY[0].0.to_string() } else { theme.name.clone() };
                let own = settings.themes.iter().any(|own| own.name == now);
                (names, now, own, theme.dark.accent.is_none() || theme.light.accent.is_none())
            };
            if *shown.borrow() != names {
                while let Some(tile) = tiles.first_child() {
                    tiles.remove(&tile);
                }
                let mut first: Option<gtk::ToggleButton> = None;
                for name in &names {
                    let tile = tile(&host, name, *name == now, &again);
                    match &first {
                        Some(first) => tile.set_group(Some(first)),
                        None => first = Some(tile.clone()),
                    }
                    tiles.append(&tile);
                }
                *shown.borrow_mut() = names.clone();
            }
            for (at, name) in names.iter().enumerate() {
                let tile = tiles.child_at_index(at as i32).and_then(|child| child.child()).and_downcast::<gtk::ToggleButton>();
                if let Some(tile) = tile {
                    tile.set_active(*name == now);
                    tile.child().and_then(|content| content.first_child()).inspect(|preview| preview.queue_draw());
                }
            }
            edit.set_label(if own { "Edit…" } else { "Customise…" });
            remove.set_visible(own);
            if let Some(accent) = &*accent.borrow() {
                accent.set_visible(tinted);
            }
        }
    ));
    *accent.borrow_mut() = Some(prefs_groups::accent(host, page, &refresh));
    let _ = again.set(Rc::downgrade(&refresh));
    refresh();
    adw::StyleManager::default().connect_dark_notify(clone!(
        #[weak]
        tiles,
        #[strong]
        refresh,
        move |_| {
            if tiles.root().is_some() {
                refresh();
            }
        }
    ));

    edit.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        #[strong]
        refresh,
        move |_| {
            let name = own_theme(&host);
            refresh();
            edit_theme(&host, &frame, &name, &refresh);
        }
    ));
    open.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        #[strong]
        refresh,
        move |_| {
            glib::spawn_future_local(clone!(
                #[strong]
                refresh,
                async move {
                    match open_file(&host, &frame).await {
                        Ok(true) => refresh(),
                        Ok(false) => {}
                        Err(why) => frame.toast(&format!("{why:#}")),
                    }
                }
            ));
        }
    ));
    save.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        move |_| {
            glib::spawn_future_local(async move {
                match save_file(&host, &frame).await {
                    Ok(true) => frame.toast("Theme saved"),
                    Ok(false) => {}
                    Err(why) => frame.toast(&format!("{why:#}")),
                }
            });
        }
    ));
    remove.connect_clicked(clone!(
        #[weak]
        host,
        #[weak]
        frame,
        #[strong]
        refresh,
        move |_| {
            let theme = host.settings().theme();
            host.change(&|s| {
                s.themes.retain(|own| own.name != theme.name);
                s.theme.clear();
            });
            refresh();
            let (host, refresh, back) = (host.clone(), refresh.clone(), theme.clone());
            frame.toast_with(&format!("{} is deleted", theme.name), "Undo", move || {
                host.change(&|s| {
                    let name = theme::free_name(&back.name, &s.themes);
                    s.themes.push(Theme { name: name.clone(), ..back.clone() });
                    s.theme = name;
                });
                refresh();
            });
        }
    ));
}

/// The name of the theme in use as one of the user's own: a ready-made one is copied first.
fn own_theme<H: Host>(host: &Rc<H>) -> String {
    let theme = host.settings().theme();
    if host.settings().themes.iter().any(|own| own.name == theme.name) {
        return theme.name;
    }
    let wanted = if theme.name.is_empty() || theme.name == READY[0].0 { "My theme".to_string() } else { format!("My {}", theme.name) };
    let name = theme::free_name(&wanted, &host.settings().themes);
    host.change(&|s| {
        s.themes.push(Theme { name: name.clone(), ..theme.clone() });
        s.theme = name.clone();
    });
    name
}

fn theme_named(settings: &Settings, name: &str) -> Theme {
    settings.themes.iter().find(|theme| theme.name == name).cloned().or_else(|| theme::ready(name)).unwrap_or_default()
}

/// A theme to choose, with a small picture of the browser in its colours.
fn tile<H: Host>(host: &Rc<H>, name: &str, active: bool, again: &Again) -> gtk::ToggleButton {
    let preview = gtk::DrawingArea::builder().content_width(112).content_height(66).build();
    preview.set_draw_func(clone!(
        #[weak]
        host,
        #[to_owned]
        name,
        move |_, context, width, height| {
            let settings = host.settings();
            let theme = theme_named(&settings, &name);
            let colours = theme.shown(adw::StyleManager::default().is_dark(), settings.accent_hue);
            let _ = draw(context, width as f64, height as f64, &colours, theme.corners as f64 / 100.0);
        }
    ));
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
    content.append(&preview);
    content.append(&gtk::Label::builder().label(name).ellipsize(pango::EllipsizeMode::End).max_width_chars(12).build());
    let button = gtk::ToggleButton::builder().child(&content).active(active).css_classes(["theme"]).tooltip_text(name).build();
    button.connect_toggled(clone!(
        #[weak]
        host,
        #[to_owned]
        name,
        #[strong]
        again,
        move |button| {
            if button.is_active() && host.settings().theme().name != name {
                host.change(&|s| s.theme = if name == READY[0].0 && s.themes.iter().all(|own| own.name != name) { String::new() } else { name.clone() });
                if let Some(refresh) = again.get().and_then(Weak::upgrade) {
                    refresh();
                }
            }
        }
    ));
    button
}

/// Tabs, an address bar and a card, in the order of `PARTS`.
fn draw(context: &cairo::Context, width: f64, height: f64, colours: &[Colour; PARTS.len()], corners: f64) -> Result<(), cairo::Error> {
    let [accent, background, text, panels, raised, lines, faint] = *colours;
    let set = |colour: Colour| {
        let [r, g, b] = colour.0.map(|part| part as f64 / 255.0);
        context.set_source_rgb(r, g, b);
    };
    let block = |x: f64, y: f64, w: f64, h: f64, corner: f64| {
        let r = (corner * corners).min(w / 2.0).min(h / 2.0);
        context.new_sub_path();
        for (turn, x, y) in [(-1.0, x + w - r, y + r), (0.0, x + w - r, y + h - r), (1.0, x + r, y + h - r), (2.0, x + r, y + r)] {
            let quarter = std::f64::consts::FRAC_PI_2;
            context.arc(x, y, r, turn * quarter, (turn + 1.0) * quarter);
        }
        context.close_path();
    };
    block(0.5, 0.5, width - 1.0, height - 1.0, 7.0);
    set(background);
    context.fill_preserve()?;
    context.save()?;
    context.clip();
    // The tab in front with its line, and one behind it.
    block(8.0, 7.0, 38.0, 13.0, 3.0);
    set(raised);
    context.fill()?;
    set(accent);
    context.rectangle(10.0, 18.5, 34.0, 1.5);
    context.fill()?;
    set(text);
    context.rectangle(13.0, 12.0, 22.0, 2.0);
    context.fill()?;
    set(faint);
    context.rectangle(54.0, 12.0, 22.0, 2.0);
    context.fill()?;
    // The address bar.
    block(8.5, 25.5, width - 17.0, 12.0, 4.0);
    set(panels);
    context.fill_preserve()?;
    set(lines);
    context.set_line_width(1.0);
    context.stroke()?;
    // Words, and a button.
    set(text);
    context.rectangle(9.0, 46.0, 40.0, 2.0);
    context.fill()?;
    set(faint);
    context.rectangle(9.0, 52.0, 28.0, 2.0);
    context.fill()?;
    block(width - 36.0, 45.0, 27.0, 11.0, 4.0);
    set(accent);
    context.fill()?;
    context.restore()?;
    block(0.5, 0.5, width - 1.0, height - 1.0, 7.0);
    set(lines);
    context.stroke()
}

// ---- Files ----

fn filter(name: &str, set: impl Fn(&gtk::FileFilter)) -> gio::ListStore {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(name));
    set(&filter);
    let all = gio::ListStore::new::<gtk::FileFilter>();
    all.append(&filter);
    all
}

/// Whether it is a picture that can be drawn.
fn is_picture(data: &[u8]) -> bool {
    gdk::Texture::from_bytes(&glib::Bytes::from(data)).is_ok()
}

async fn open_file<H: Host>(host: &Rc<H>, frame: &Rc<Frame>) -> anyhow::Result<bool> {
    let filters = filter("Themes", |filter| filter.add_suffix(ENDING));
    let dialog = gtk::FileDialog::builder().title("Open a Theme").filters(&filters).build();
    let Ok(file) = dialog.open_future(Some(&frame.window)).await else { return Ok(false) };
    let (data, _) = file.load_contents_future().await?;
    let (mut theme, picture) = Theme::import(std::str::from_utf8(&data).map_err(|_| anyhow::anyhow!("This is not a theme of R3DBrowser"))?)?;
    if !theme.css.trim().is_empty() {
        let ask = adw::AlertDialog::builder()
            .heading("Use This Theme's Own Rules?")
            .body(format!("“{}” brings rules of its own. They can move, change or hide any part of the browser's window, so only use them from someone you trust.", theme.name))
            .close_response("without")
            .default_response("without")
            .build();
        ask.add_responses(&[("without", "Only the Colours"), ("with", "Use the Rules")]);
        if ask.choose_future(Some(&frame.window)).await != "with" {
            theme.css.clear();
        }
    }
    if let Some(picture) = picture.filter(|picture| is_picture(picture)) {
        theme.picture = theme::keep_picture(&host.theme_pictures(), &picture)?;
    }
    host.change(&|s| {
        let name = theme::free_name(&theme.name, &s.themes);
        s.themes.push(Theme { name: name.clone(), ..theme.clone() });
        s.theme = name;
    });
    Ok(true)
}

async fn save_file<H: Host>(host: &Rc<H>, frame: &Rc<Frame>) -> anyhow::Result<bool> {
    let (mut theme, hue) = (host.settings().theme(), host.settings().accent_hue);
    if theme.name.is_empty() {
        theme.name = READY[0].0.into();
    }
    // The accent of the settings is part of how it looks here.
    for (dark, colours) in [(true, &mut theme.dark), (false, &mut theme.light)] {
        if colours.accent.is_none() && *colours == Default::default() {
            colours.accent = Some(Theme::default().shown(dark, hue)[0]);
        }
    }
    let dialog = gtk::FileDialog::builder().title("Save Theme").initial_name(format!("{}.{ENDING}", theme.name.replace(['/', '\\', ':'], " "))).build();
    let Ok(file) = dialog.save_future(Some(&frame.window)).await else { return Ok(false) };
    let text = theme.export(theme::picture(&host.theme_pictures(), &theme).as_deref())?;
    file.replace_contents_future(text, None, false, gio::FileCreateFlags::REPLACE_DESTINATION).await.map_err(|(_, why)| why)?;
    Ok(true)
}

// ---- The editor ----

fn rgba(colour: Colour) -> gdk::RGBA {
    let [r, g, b] = colour.0.map(|part| part as f32 / 255.0);
    gdk::RGBA::new(r, g, b, 1.0)
}

fn colour(rgba: gdk::RGBA) -> Colour {
    Colour([rgba.red(), rgba.green(), rgba.blue()].map(|part| (part * 255.0).round() as u8))
}

/// One theme being edited. Everything is saved, and shown by every window, as it is changed.
struct Editor<H> {
    host: Rc<H>,
    name: RefCell<String>,
    /// Which of the two sets of colours is edited, and shown meanwhile.
    dark: Cell<bool>,
    /// Set while the controls are made to show the theme, so that they do not change it.
    syncing: Cell<bool>,
    sync: RefCell<Vec<Box<dyn Fn(&Theme)>>>,
    changed: Rc<dyn Fn()>,
}

impl<H: Host> Editor<H> {
    fn theme(&self) -> Theme {
        theme_named(&self.host.settings(), &self.name.borrow())
    }

    fn edit(&self, edit: &dyn Fn(&mut Theme)) {
        if self.syncing.get() {
            return;
        }
        let name = self.name.borrow().clone();
        self.host.change(&|s| {
            if let Some(theme) = s.themes.iter_mut().find(|theme| theme.name == name) {
                edit(theme);
            }
        });
        self.show();
        (self.changed)();
    }

    fn edit_colours(&self, edit: &dyn Fn(&mut theme::Colours)) {
        let dark = self.dark.get();
        self.edit(&|theme| edit(if dark { &mut theme.dark } else { &mut theme.light }));
    }

    /// Has every control show the theme as it is.
    fn show(&self) {
        let theme = self.theme();
        self.syncing.set(true);
        self.sync.borrow().iter().for_each(|sync| sync(&theme));
        self.syncing.set(false);
    }

    fn on_show(&self, sync: impl Fn(&Theme) + 'static) {
        self.sync.borrow_mut().push(Box::new(sync));
    }
}

/// Calls `act` once things have been quiet for a moment: a slider that is dragged, words typed.
fn settled(wait: u64, act: impl Fn() + 'static) -> impl Fn() {
    let (pending, act) = (Rc::new(Cell::new(None::<glib::SourceId>)), Rc::new(act));
    move || {
        if let Some(timer) = pending.take() {
            timer.remove();
        }
        let (done, act) = (pending.clone(), act.clone());
        pending.set(Some(glib::timeout_add_local_once(Duration::from_millis(wait), move || {
            done.take();
            act();
        })));
    }
}

fn reset_button(tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name("edit-undo-symbolic").tooltip_text(tooltip).valign(gtk::Align::Center).css_classes(["flat"]).build()
}

/// A number with a slider, in percent.
fn slider<H: Host>(editor: &Rc<Editor<H>>, title: &str, range: (u32, u32), part: fn(&mut Theme) -> &mut u32) -> adw::ActionRow {
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, range.0 as f64, range.1 as f64, 5.0);
    scale.set_width_request(200);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Left);
    scale.set_format_value_func(|_, value| format!("{value:.0}%"));
    let act = settled(30, clone!(
        #[weak]
        editor,
        #[weak]
        scale,
        move || {
            let value = scale.value().round() as u32;
            editor.edit(&|theme| *part(theme) = value);
        }
    ));
    scale.connect_value_changed(clone!(
        #[weak]
        editor,
        move |_| {
            if !editor.syncing.get() {
                act();
            }
        }
    ));
    editor.on_show(clone!(
        #[weak]
        scale,
        move |theme| scale.set_value(*part(&mut theme.clone()) as f64)
    ));
    let row = adw::ActionRow::builder().title(title).build();
    row.add_suffix(&scale);
    row
}

fn edit_theme<H: Host>(host: &Rc<H>, frame: &Rc<Frame>, name: &str, changed: &Rc<dyn Fn()>) {
    let before = theme_named(&host.settings(), name);
    let scheme = host.settings().scheme;
    let editor = Rc::new(Editor {
        host: host.clone(),
        name: RefCell::new(name.into()),
        dark: Cell::new(adw::StyleManager::default().is_dark()),
        syncing: Cell::default(),
        sync: RefCell::default(),
        changed: changed.clone(),
    });
    let page = adw::PreferencesPage::new();
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&page));

    // ---- Name ----
    let general = group(&page, "", "");
    let title = adw::EntryRow::builder().title("Name").text(name).show_apply_button(true).build();
    title.connect_apply(clone!(
        #[weak]
        editor,
        move |title| {
            let old = editor.name.borrow().clone();
            if theme::plain_name(&title.text()) == old {
                return;
            }
            let name = theme::free_name(&title.text(), &editor.host.settings().themes);
            editor.host.change(&|s| {
                if let Some(theme) = s.themes.iter_mut().find(|theme| theme.name == old) {
                    theme.name = name.clone();
                    s.theme = name.clone();
                }
            });
            title.set_text(&name);
            editor.name.replace(name);
            (editor.changed)();
        }
    ));
    general.add(&title);

    // ---- Colours ----
    let colours = group(&page, "Colours", "Choose an accent, a background and a text, and the rest follows. Or set each one.");
    let which = gtk::Box::builder().css_classes(["linked"]).valign(gtk::Align::End).build();
    let dark = gtk::ToggleButton::with_label("While dark");
    let light = gtk::ToggleButton::with_label("While light");
    light.set_group(Some(&dark));
    if editor.dark.get() { dark.set_active(true) } else { light.set_active(true) }
    which.append(&dark);
    which.append(&light);
    colours.set_header_suffix(Some(&which));
    dark.connect_toggled(clone!(
        #[weak]
        editor,
        move |dark| {
            // The browser shows what is being edited. It goes back as this window closes.
            editor.dark.set(dark.is_active());
            editor.host.change(&|s| s.scheme = if dark.is_active() { Scheme::Dark } else { Scheme::Light });
            editor.show();
            (editor.changed)();
        }
    ));
    let warning = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["warning"]).margin_top(8).visible(false).build();
    editor.on_show(clone!(
        #[weak(rename_to = editor)]
        editor,
        #[weak]
        warning,
        move |theme| {
            let hard = theme.hard_to_read(editor.dark.get(), editor.host.settings().accent_hue);
            warning.set_label(hard.unwrap_or_default());
            warning.set_visible(hard.is_some());
        }
    ));
    for (at, (title, subtitle, part)) in PARTS.into_iter().enumerate() {
        let dialog = gtk::ColorDialog::builder().title(title).with_alpha(false).build();
        let button = gtk::ColorDialogButton::builder().dialog(&dialog).valign(gtk::Align::Center).build();
        let reset = reset_button("Let it follow from the others");
        button.connect_rgba_notify(clone!(
            #[weak]
            editor,
            move |button| {
                let chosen = colour(button.rgba());
                editor.edit_colours(&|colours| *part(colours) = Some(chosen));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            editor,
            move |_| editor.edit_colours(&|colours| *part(colours) = None)
        ));
        editor.on_show(clone!(
            #[weak(rename_to = editor)]
            editor,
            #[weak]
            button,
            #[weak]
            reset,
            move |theme| {
                let dark = editor.dark.get();
                button.set_rgba(&rgba(theme.shown(dark, editor.host.settings().accent_hue)[at]));
                reset.set_visible(part(&mut theme.colours(dark).clone()).is_some());
            }
        ));
        let row = adw::ActionRow::builder().title(title).subtitle(subtitle).build();
        row.add_suffix(&reset);
        row.add_suffix(&button);
        colours.add(&row);
    }
    // Under the colours: a group puts whatever is not a row there.
    colours.add(&warning);

    // ---- Text and shape ----
    let shape = group(&page, "Text and Shape", "");
    let font = gtk::FontDialogButton::builder()
        .dialog(&gtk::FontDialog::builder().title("Font").build())
        .level(gtk::FontLevel::Family)
        .use_font(true)
        .valign(gtk::Align::Center)
        .build();
    let usual = reset_button("The font of R3DBrowser");
    // What the button was last told to show. Hearing that back, maybe after `syncing`, is no choice.
    let told: Rc<RefCell<String>> = Rc::default();
    font.connect_font_desc_notify(clone!(
        #[weak]
        editor,
        #[strong]
        told,
        move |font| {
            let family = font.font_desc().and_then(|desc| desc.family()).unwrap_or_default().to_string();
            if family != *told.borrow() {
                editor.edit(&|theme| theme.font = family.clone());
            }
        }
    ));
    usual.connect_clicked(clone!(
        #[weak]
        editor,
        move |_| editor.edit(&|theme| theme.font.clear())
    ));
    editor.on_show(clone!(
        #[weak]
        font,
        #[weak]
        usual,
        move |theme| {
            let mut desc = pango::FontDescription::new();
            desc.set_family(if theme.font.is_empty() { "Sora" } else { &theme.font });
            // By the name of what is really used: the computer may not have the font. The button
            // would say "None", and then take the first font there is for the one chosen.
            let used = font.pango_context().load_font(&desc).and_then(|font| font.describe().family().map(|name| name.to_string()));
            desc.set_family(used.as_deref().unwrap_or("Sans"));
            told.replace(desc.family().unwrap_or_default().into());
            font.set_font_desc(&desc);
            usual.set_visible(!theme.font.is_empty());
        }
    ));
    let row = adw::ActionRow::builder().title("Font").subtitle("Of the browser, not of pages").build();
    row.add_suffix(&usual);
    row.add_suffix(&font);
    shape.add(&row);
    shape.add(&slider(&editor, "Text size", TEXT_SIZES, |theme| &mut theme.text_size));
    shape.add(&slider(&editor, "Round corners", CORNERS, |theme| &mut theme.corners));

    // ---- Picture ----
    let picture = group(&page, "New Tab Page", "");
    let choose = gtk::Button::builder().label("Choose…").valign(gtk::Align::Center).build();
    let none = reset_button("No picture");
    choose.connect_clicked(clone!(
        #[weak]
        editor,
        #[weak]
        toasts,
        move |choose| {
            let window = choose.root().and_downcast::<gtk::Window>();
            glib::spawn_future_local(async move {
                let filters = filter("Pictures", |filter| ["png", "jpg", "jpeg", "webp"].iter().for_each(|ending| filter.add_suffix(ending)));
                let dialog = gtk::FileDialog::builder().title("Choose a Picture").filters(&filters).build();
                let Ok(file) = dialog.open_future(window.as_ref()).await else { return };
                let kept = match file.load_contents_future().await {
                    Ok((data, _)) if is_picture(&data) => theme::keep_picture(&editor.host.theme_pictures(), &data),
                    Ok(_) => Err(anyhow::anyhow!("This file is not a picture that can be shown")),
                    Err(why) => Err(why.into()),
                };
                match kept {
                    Ok(name) => editor.edit(&|theme| theme.picture = name.clone()),
                    Err(why) => toasts.add_toast(adw::Toast::builder().title(format!("{why:#}")).use_markup(false).build()),
                }
            });
        }
    ));
    none.connect_clicked(clone!(
        #[weak]
        editor,
        move |_| editor.edit(&|theme| theme.picture.clear())
    ));
    let row = adw::ActionRow::builder().title("Picture").subtitle("Behind the search field and your sites").build();
    row.add_suffix(&none);
    row.add_suffix(&choose);
    picture.add(&row);
    let veil = slider(&editor, "Dim the picture", VEILS, |theme| &mut theme.veil);
    picture.add(&veil);
    editor.on_show(clone!(
        #[weak]
        none,
        #[weak]
        veil,
        move |theme| {
            none.set_visible(!theme.picture.is_empty());
            veil.set_sensitive(!theme.picture.is_empty());
        }
    ));

    // ---- Own rules ----
    let rules = group(&page, "Your Own Rules", "For anything the settings above do not reach, in GTK's CSS. The colours are --red-500, --red-400 and --ink-0 to --ink-800.");
    let text = gtk::TextView::builder().monospace(true).top_margin(10).bottom_margin(10).left_margin(10).right_margin(10).accepts_tab(false).build();
    text.buffer().set_text(&before.css);
    let problem = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["warning"]).margin_top(6).visible(false).build();
    let act = settled(500, clone!(
        #[weak]
        editor,
        #[weak]
        text,
        #[weak]
        problem,
        move || {
            let buffer = text.buffer();
            let css = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string();
            let wrong = theme::check_css(&css).err().map(|why| why.to_string()).or_else(|| mistake(&css));
            problem.set_label(wrong.as_deref().unwrap_or_default());
            problem.set_visible(wrong.is_some());
            if wrong.is_none() {
                editor.edit(&|theme| theme.css = css.clone());
            }
        }
    ));
    text.buffer().connect_changed(move |_| act());
    let scrolled = gtk::ScrolledWindow::builder().child(&text).min_content_height(130).max_content_height(320).propagate_natural_height(true).css_classes(["card"]).build();
    rules.add(&scrolled);
    rules.add(&problem);

    // ---- The window ----
    let bar = adw::HeaderBar::new();
    let undo = gtk::Button::builder().label("Undo All").tooltip_text("Back to how the theme was when you opened this").build();
    undo.connect_clicked(clone!(
        #[weak]
        editor,
        #[weak]
        text,
        #[strong]
        before,
        move |_| {
            editor.edit(&|theme| *theme = Theme { name: theme.name.clone(), ..before.clone() });
            text.buffer().set_text(&before.css);
        }
    ));
    bar.pack_start(&undo);
    let view = adw::ToolbarView::builder().content(&toasts).build();
    view.add_top_bar(&bar);
    // Beside the browser, not over it: what changes is to be seen.
    let window = adw::Window::builder().title("Edit Theme").content(&view).default_width(560).default_height(760).transient_for(&frame.window).destroy_with_parent(true).build();
    window.add_css_class("settings");
    let keys = gtk::ShortcutController::new();
    keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string("<Ctrl>w"), Some(gtk::NamedAction::new("window.close"))));
    window.add_controller(keys);
    editor.show();
    // The editor is kept until the window goes, on its own or with the settings; all in it points
    // there weakly. Not until it is freed: anything may still hold it then.
    let kept = Cell::new(Some(editor));
    window.connect_unmap(move |_| {
        let Some(editor) = kept.take() else { return };
        editor.host.change(&|s| s.scheme = scheme);
        theme::tidy_pictures(&editor.host.theme_pictures(), &editor.host.settings().themes);
        (editor.changed)();
    });
    window.present();
}

/// What GTK cannot read in the user's rules, with the line.
fn mistake(css: &str) -> Option<String> {
    let first: Rc<RefCell<Option<String>>> = Rc::default();
    let provider = gtk::CssProvider::new();
    provider.connect_parsing_error(clone!(
        #[strong]
        first,
        move |_, section, error| {
            first.borrow_mut().get_or_insert_with(|| format!("Line {}: {}", section.start_location().lines() + 1, error.message()));
        }
    ));
    provider.load_from_string(css);
    first.take()
}
