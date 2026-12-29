//! What both versions show of sites installed as apps: the icon a launcher gets, and the list in
//! the settings with Open and Uninstall.
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{cairo, gdk, gio, glib};
use r3dbrowser_core::apps::Installed;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// An icon smaller than this is too coarse to fill a launcher's square, and goes on a plate.
const SMALL_ICON: i32 = 64;

/// The settings around the list, and the browser behind them.
pub trait Host: Sized + 'static {
    /// Where an app is found, as the list says it: "your app launcher".
    const LAUNCHER: &'static str;
    /// Reads every installed app, by name. Runs away from the main thread.
    fn installed(&self) -> impl FnOnce() -> Vec<Installed> + Send + 'static;
    /// Shows the window of an app. Returns whether it is still installed.
    fn open_app(&self, id: &str) -> bool;
    /// Asks, then uninstalls an app. `done` runs once it is gone.
    fn confirm_uninstall(&self, app: &Installed, done: impl Fn() + 'static);
    fn toast(&self, text: &str);
}

/// A site's icon as a launcher shows it: a square PNG in the largest of `sizes` that the icon
/// fills, or the smallest of them. One too coarse for any goes on a plate of `plate` pixels.
pub fn launcher_icon(icon: &gdk::Texture, sizes: &[u32], plate: u32) -> Option<(Vec<u8>, u32, gdk::Texture)> {
    let (width, height) = (icon.width(), icon.height());
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 {
        return None;
    }
    let longest = width.max(height);
    let small = longest < SMALL_ICON;
    let fits = sizes.iter().copied().filter(|size| *size as i32 <= longest).max().or(sizes.iter().copied().min())?;
    let size = if small { plate as i32 } else { fits as i32 };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    icon.download(&mut pixels, width as usize * 4);
    let source = cairo::ImageSurface::create_for_data(pixels, cairo::Format::ARgb32, width, height, width * 4).ok()?;
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).ok()?;
    {
        let context = cairo::Context::new(&surface).ok()?;
        let side = size as f64;
        if small {
            // A light plate with round corners, as `favicons::visible` puts behind dark icons.
            let (radius, turn) = (side * 0.22, std::f64::consts::FRAC_PI_2);
            for (i, (x, y)) in [(side, 0.0), (side, side), (0.0, side), (0.0, 0.0)].into_iter().enumerate() {
                let inward = |edge: f64| if edge == 0.0 { radius } else { edge - radius };
                context.arc(inward(x), inward(y), radius, turn * (i as f64 - 1.0), turn * i as f64);
            }
            context.set_source_rgb(0.96, 0.95, 0.95);
            context.fill().ok()?;
        }
        let scale = if small { side / 2.0 } else { side } / longest as f64;
        context.translate((side - width as f64 * scale) / 2.0, (side - height as f64 * scale) / 2.0);
        context.scale(scale, scale);
        context.set_source_surface(&source, 0.0, 0.0).ok()?;
        context.source().set_filter(cairo::Filter::Best);
        context.paint().ok()?;
    }
    let stride = surface.stride() as usize;
    let bytes = glib::Bytes::from(&*surface.data().ok()?);
    let texture: gdk::Texture = gdk::MemoryTexture::new(size, size, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, stride).upcast();
    Some((texture.save_to_png_bytes().to_vec(), size as u32, texture))
}

/// A picture of an icon in a square of `side` pixels, for an icon file of Windows: blue, green,
/// red and alpha, row after row from the top, the colours not multiplied by the alpha.
pub fn pixels(icon: &gdk::Texture, side: u32) -> Option<Vec<u8>> {
    let (width, height) = (icon.width(), icon.height());
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 || side == 0 || side > 1024 {
        return None;
    }
    let mut source = vec![0u8; (width * height * 4) as usize];
    icon.download(&mut source, width as usize * 4);
    let source = cairo::ImageSurface::create_for_data(source, cairo::Format::ARgb32, width, height, width * 4).ok()?;
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, side as i32, side as i32).ok()?;
    {
        let context = cairo::Context::new(&surface).ok()?;
        let scale = side as f64 / width.max(height) as f64;
        context.translate((side as f64 - width as f64 * scale) / 2.0, (side as f64 - height as f64 * scale) / 2.0);
        context.scale(scale, scale);
        context.set_source_surface(&source, 0.0, 0.0).ok()?;
        context.source().set_filter(cairo::Filter::Best);
        context.paint().ok()?;
    }
    let stride = surface.stride() as usize;
    let data = surface.data().ok()?;
    let mut out = Vec::with_capacity((side * side * 4) as usize);
    for row in data.chunks(stride).take(side as usize) {
        for pixel in row[..side as usize * 4].chunks(4) {
            let alpha = pixel[3] as u32;
            let plain = |colour: u8| if alpha == 0 { 0 } else { ((colour as u32 * 255 + alpha / 2) / alpha).min(255) as u8 };
            out.extend_from_slice(&[plain(pixel[0]), plain(pixel[1]), plain(pixel[2]), pixel[3]]);
        }
    }
    Some(out)
}

/// The list of apps. It is read again whenever the page comes into view, so an app installed or
/// deleted meanwhile, also by hand in the launcher's folder, shows as it is.
struct List<H: Host> {
    prefs: Weak<H>,
    /// Not held: the group holds this list.
    group: glib::WeakRef<adw::PreferencesGroup>,
    rows: RefCell<Vec<adw::ActionRow>>,
}

/// The group that lists the apps. It fills when it comes into view.
pub fn group<H: Host>(prefs: &Rc<H>) -> adw::PreferencesGroup {
    let about = format!("A site installed as an app has its own entry in {} and opens in a window of its own. “Install as App” in the menu installs the page in front.", H::LAUNCHER);
    let group = adw::PreferencesGroup::builder().title("Apps").description(about).build();
    let list = Rc::new(List { prefs: Rc::downgrade(prefs), group: group.downgrade(), rows: RefCell::default() });
    // The group keeps the list, and loses it with its last reference.
    group.connect_map(move |_| list.refresh());
    group
}

impl<H: Host> List<H> {
    fn refresh(self: &Rc<Self>) {
        let Some(prefs) = self.prefs.upgrade() else { return };
        let read = prefs.installed();
        glib::spawn_future_local(clone!(
            #[weak(rename_to = list)]
            self,
            async move {
                // Launcher entries and their icons are files: read away from this thread.
                let read = gio::spawn_blocking(move || {
                    let with_icon = |app: Installed| (app.icon.as_ref().and_then(|icon| gdk::Texture::from_filename(icon).ok()), app);
                    read().into_iter().map(with_icon).collect::<Vec<_>>()
                });
                list.show(read.await.unwrap_or_default());
            }
        ));
    }

    fn show(self: &Rc<Self>, apps: Vec<(Option<gdk::Texture>, Installed)>) {
        let Some(group) = self.group.upgrade() else { return };
        for row in self.rows.take() {
            group.remove(&row);
        }
        let mut rows: Vec<adw::ActionRow> = apps.into_iter().map(|(icon, app)| self.row(icon, app)).collect();
        if rows.is_empty() {
            let row = adw::ActionRow::builder().title("No apps yet").build();
            row.add_css_class("dim-label");
            rows.push(row);
        }
        rows.iter().for_each(|row| group.add(row));
        self.rows.replace(rows);
    }

    fn row(self: &Rc<Self>, icon: Option<gdk::Texture>, app: Installed) -> adw::ActionRow {
        let site = r3dbrowser_core::history::shown(&app.url).0;
        let row = adw::ActionRow::builder().title(&app.name).subtitle(site).use_markup(false).build();
        let picture = gtk::Image::builder().pixel_size(32).build();
        match &icon {
            Some(icon) => picture.set_paintable(Some(icon)),
            None => picture.set_icon_name(Some("application-x-executable-symbolic")),
        }
        row.add_prefix(&picture);
        let open = gtk::Button::builder().label("Open").valign(gtk::Align::Center).css_classes(["flat"]).build();
        let uninstall = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Uninstall")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        open.connect_clicked(clone!(
            #[weak(rename_to = list)]
            self,
            #[strong(rename_to = id)]
            app.id,
            move |_| {
                let Some(prefs) = list.prefs.upgrade() else { return };
                if !prefs.open_app(&id) {
                    prefs.toast("That app is no longer installed");
                    list.refresh();
                }
            }
        ));
        uninstall.connect_clicked(clone!(
            #[weak(rename_to = list)]
            self,
            move |_| {
                let Some(prefs) = list.prefs.upgrade() else { return };
                let again = Rc::downgrade(&list);
                prefs.confirm_uninstall(&app, move || {
                    if let Some(list) = again.upgrade() {
                        list.refresh();
                    }
                });
            }
        ));
        row.add_suffix(&open);
        row.add_suffix(&uninstall);
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_is_scaled_for_an_icon_file() {
        // Half see-through red, as textures hold it: blue, green, red, alpha, multiplied.
        let half: Vec<u8> = [0u8, 0, 128, 128].repeat(4 * 2);
        let texture: gdk::Texture = gdk::MemoryTexture::new(4, 2, gdk::MemoryFormat::B8g8r8a8Premultiplied, &glib::Bytes::from_owned(half), 16).upcast();
        let scaled = pixels(&texture, 16).unwrap();
        assert_eq!(scaled.len(), 16 * 16 * 4);
        let at = |x: usize, y: usize| &scaled[(y * 16 + x) * 4..][..4];
        assert_eq!(at(8, 8), [0, 0, 255, 128], "the colour is whole again, and the alpha kept");
        assert_eq!(at(8, 0), [0, 0, 0, 0], "a wide picture leaves room above and below");
        assert!(pixels(&texture, 0).is_none());
        let (png, size, shown) = launcher_icon(&texture, &[256], 256).unwrap();
        assert_eq!((size, shown.width(), &png[1..4]), (256, 256, &b"PNG"[..]), "one too coarse goes on a plate of the size asked for");
    }
}
