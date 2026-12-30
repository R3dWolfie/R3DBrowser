//! Themes: how the browser looks, as far as the user can change it. A theme names only what it
//! wants different; the rest follows from what it gives, or stays as R3DBrowser is. One stylesheet
//! (style.css) draws all of it, from the variables made here.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::fmt::Write;
use std::path::Path;

/// Written as `#rrggbb`, and as nothing else: a theme can come from anyone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Colour(pub [u8; 3]);

impl Colour {
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.trim().strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let part = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
        Some(Self([part(0)?, part(2)?, part(4)?]))
    }

    pub fn hex(self) -> String {
        let [r, g, b] = self.0;
        format!("#{r:02x}{g:02x}{b:02x}")
    }

    /// How bright it looks, 0 to 1, as WCAG counts it.
    fn luminance(self) -> f64 {
        let [r, g, b] = self.0.map(|part| linear(part as f64 / 255.0));
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// From 1 (the same) to 21 (black on white). Text wants 4.5.
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Its lightness and its two axes of colour in Oklab, where steps look even.
    fn oklab(self) -> [f64; 3] {
        let [r, g, b] = self.0.map(|part| linear(part as f64 / 255.0));
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        [
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        ]
    }

    fn from_oklab([lightness, a, b]: [f64; 3]) -> Self {
        let l = (lightness + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let m = (lightness - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let s = (lightness - 0.0894841775 * a - 1.2914855480 * b).powi(3);
        let parts = [
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        ];
        Self(parts.map(|part| {
            let part = part.clamp(0.0, 1.0);
            let part = if part <= 0.0031308 { part * 12.92 } else { 1.055 * part.powf(1.0 / 2.4) - 0.055 };
            (part * 255.0).round() as u8
        }))
    }

    fn from_oklch(lightness: f64, chroma: f64, hue: u16) -> Self {
        let (sin, cos) = (hue as f64).to_radians().sin_cos();
        Self::from_oklab([lightness, chroma * cos, chroma * sin])
    }

    /// The colour on the way to `other`; 0 is this one, 1 the other.
    fn towards(self, other: Self, way: f64) -> Self {
        let (from, to) = (self.oklab(), other.oklab());
        Self::from_oklab(std::array::from_fn(|at| from[at] + (to[at] - from[at]) * way))
    }

    /// What can be read on it.
    fn text_on(self) -> &'static str {
        if self.contrast(Self([255; 3])) >= 3.0 { "#fff" } else { "#000" }
    }
}

fn linear(part: f64) -> f64 {
    if part <= 0.04045 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
}

impl Serialize for Colour {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for Colour {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| D::Error::custom("a colour is written as #rrggbb"))
    }
}

/// The colours of a theme while the browser is dark, or while it is light.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Colours {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<Colour>,
    /// Behind the toolbar, the tabs and the new tab page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Colour>,
    /// The address bar, menus, cards and settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panels: Option<Colour>,
    /// The tab in front, and what the pointer is over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raised: Option<Colour>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<Colour>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faint: Option<Colour>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<Colour>,
}

/// One colour of `Colours` in the editor: its name, what it is for, and where it is.
pub type Part = (&'static str, &'static str, fn(&mut Colours) -> &mut Option<Colour>);

pub const PARTS: [Part; 7] = [
    ("Accent", "Buttons, links and the line of the tab in front", |c| &mut c.accent),
    ("Background", "Behind the toolbar and the tabs", |c| &mut c.background),
    ("Text", "", |c| &mut c.text),
    ("Panels", "The address bar, menus and settings", |c| &mut c.panels),
    ("Highlight", "The tab in front, and what the pointer is over", |c| &mut c.raised),
    ("Lines", "Around the address bar, menus and cards", |c| &mut c.lines),
    ("Faint text", "Hints, and tabs that are not in front", |c| &mut c.faint),
];

pub const TEXT_SIZES: (u32, u32) = (80, 150);
pub const CORNERS: (u32, u32) = (0, 200);
/// How much of the background's colour lies over the picture of the new tab page, in percent.
pub const VEILS: (u32, u32) = (0, 95);

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Theme {
    pub name: String,
    pub dark: Colours,
    pub light: Colours,
    /// Empty for the browser's own.
    pub font: String,
    /// Both in percent of what they usually are.
    pub text_size: u32,
    pub corners: u32,
    /// The picture of the new tab page: its file's name in the profile's folder for them.
    pub picture: String,
    pub veil: u32,
    /// The user's own rules, after all others.
    pub css: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            name: String::new(),
            dark: Colours::default(),
            light: Colours::default(),
            font: String::new(),
            text_size: 100,
            corners: 100,
            picture: String::new(),
            veil: 40,
            css: String::new(),
        }
    }
}

const LONGEST_NAME: usize = 40;
const LONGEST_CSS: usize = 64 << 10;

/// The palette without a theme, as lightness and chroma for dark and light: R3D-Renderer-Website's
/// dark inks, R3DPrints' light ones. The accent's hue tints all of it. Last, how far each is on the
/// way from the background to the text, for a theme that has only those.
const INKS: [(&str, (f64, f64), (f64, f64), f64); 9] = [
    ("red-400", (0.66, 0.185), (0.50, 0.200), 0.0),
    ("red-500", (0.58, 0.190), (0.52, 0.205), 0.0),
    ("ink-0", (0.07, 0.010), (0.98, 0.005), 0.0),
    ("ink-50", (0.10, 0.012), (0.96, 0.006), 0.037),
    ("ink-100", (0.13, 0.013), (0.93, 0.007), 0.074),
    ("ink-200", (0.17, 0.014), (0.88, 0.008), 0.123),
    ("ink-300", (0.24, 0.013), (0.82, 0.010), 0.21),
    ("ink-500", (0.64, 0.008), (0.48, 0.010), 0.68),
    ("ink-800", (0.88, 0.004), (0.20, 0.010), 1.0),
];

impl Theme {
    pub fn colours(&self, dark: bool) -> &Colours {
        if dark { &self.dark } else { &self.light }
    }

    /// Every colour of the palette, in the order of `INKS`, and whether the theme has a say in it.
    /// `hue` is the accent of a theme that has none.
    fn inks(&self, dark: bool, hue: u16) -> [(Colour, bool); 9] {
        let c = self.colours(dark);
        let usual = INKS.map(|(_, d, l, _)| {
            let (lightness, chroma) = if dark { d } else { l };
            Colour::from_oklch(lightness, chroma, hue)
        });
        let (background, text) = (c.background.unwrap_or(usual[2]), c.text.unwrap_or(usual[8]));
        let between = c.background.is_some() || c.text.is_some();
        // Also for words, so further from the background than the accent itself.
        let link = c.accent.map(|accent| accent.towards(Colour(if dark { [255; 3] } else { [0; 3] }), 0.15));
        let chosen = [link, c.accent, c.background, c.panels, c.panels, c.raised, c.lines, c.faint, c.text];
        std::array::from_fn(|at| match chosen[at] {
            Some(colour) => (colour, true),
            None if between && at > 2 => (background.towards(text, INKS[at].3), true),
            None => (usual[at], false),
        })
    }

    /// What each of `PARTS` is with this theme, chosen or not.
    pub fn shown(&self, dark: bool, hue: u16) -> [Colour; PARTS.len()] {
        let inks = self.inks(dark, hue);
        [1, 2, 8, 4, 5, 6, 7].map(|at| inks[at].0)
    }

    /// The variables style.css is written with.
    pub fn palette(&self, dark: bool, hue: u16) -> String {
        let mut css = String::from(":root {\n");
        for ((name, d, l, _), (colour, own)) in INKS.into_iter().zip(self.inks(dark, hue)) {
            let (lightness, chroma) = if dark { d } else { l };
            let value = if own { colour.hex() } else { format!("oklch({lightness:.2} {chroma:.3} {hue})") };
            let _ = writeln!(css, "--{name}: {value};");
        }
        let _ = writeln!(css, "--on-red: {};", self.colours(dark).accent.map_or("#fff", Colour::text_on));
        css + "}\n"
    }

    /// The rest of what the stylesheet takes from a theme. `picture` is the address of its picture.
    pub fn shape(&self, picture: Option<&str>) -> String {
        let font = plain_font(&self.font);
        let font = if font.is_empty() { "\"Sora\", sans-serif".into() } else { format!("\"{font}\", \"Sora\", sans-serif") };
        let (corners, size) = (self.corners.min(CORNERS.1) as f64 / 100.0, self.text_size.clamp(TEXT_SIZES.0, TEXT_SIZES.1));
        let mut css = format!(":root {{ --corners: {corners}; }}\nwindow, popover, tooltip {{ font-family: {font}; }}\n");
        if size != 100 {
            // Not for popovers, which are inside a window and would grow twice.
            let _ = writeln!(css, "window, tooltip {{ font-size: {size}%; }}");
        }
        if let Some(address) = picture.filter(|address| !address.contains(['"', '\\', '\n'])) {
            let veil = format!("color-mix(in srgb, var(--ink-0) {}%, transparent)", self.veil.min(VEILS.1));
            let _ = writeln!(
                css,
                ".new-tab {{ background: linear-gradient({veil}, {veil}), url(\"{address}\"); background-size: cover; background-position: center; }}"
            );
        }
        css
    }

    /// The first pair of colours that are hard to tell apart, for a warning in the editor.
    pub fn hard_to_read(&self, dark: bool, hue: u16) -> Option<&'static str> {
        let [_, background, text, panels, raised, _, faint] = self.shown(dark, hue);
        if text.contrast(background) < 4.5 {
            Some("The text is hard to read on the background")
        } else if text.contrast(panels) < 4.5 {
            Some("The text is hard to read on the panels")
        } else if text.contrast(raised) < 4.5 {
            Some("The text is hard to read on the highlight")
        } else if faint.contrast(background) < 3.0 {
            Some("The faint text is hard to read on the background")
        } else {
            None
        }
    }

    /// As a file to give away. The picture goes along, if it was read: it is on this computer only.
    pub fn export(&self, picture: Option<&[u8]>) -> Result<String> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let theme = Self { picture: String::new(), ..self.clone() };
        Ok(serde_json::to_string_pretty(&File { r3dbrowser_theme: FORMAT, theme, picture_data: picture.map(|data| STANDARD.encode(data)) })?)
    }

    /// A theme from a file, which can be anyone's: names, colours and numbers are put in order,
    /// and rules that would fetch something are refused. The caller asks before `css` is used, and
    /// checks that the picture is one.
    pub fn import(text: &str) -> Result<(Self, Option<Vec<u8>>)> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        ensure!(text.len() <= LARGEST_FILE, "The file is too large for a theme");
        let Ok(file) = serde_json::from_str::<File>(text) else { bail!("This is not a theme of R3DBrowser") };
        ensure!(file.r3dbrowser_theme <= FORMAT, "This theme needs a newer R3DBrowser");
        let mut theme = file.theme;
        theme.name = plain_name(&theme.name);
        if theme.name.is_empty() {
            theme.name = "Theme".into();
        }
        theme.font = plain_font(&theme.font);
        theme.text_size = theme.text_size.clamp(TEXT_SIZES.0, TEXT_SIZES.1);
        theme.corners = theme.corners.min(CORNERS.1);
        theme.veil = theme.veil.min(VEILS.1);
        theme.picture.clear();
        check_css(&theme.css)?;
        let picture = file.picture_data.map(|data| STANDARD.decode(data)).transpose()?;
        Ok((theme, picture))
    }
}

const FORMAT: u32 = 1;
const LARGEST_FILE: usize = 24 << 20;

#[derive(Serialize, Deserialize)]
struct File {
    r3dbrowser_theme: u32,
    #[serde(flatten)]
    theme: Theme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    picture_data: Option<String>,
}

/// A name that fits on a button.
pub fn plain_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect::<String>().trim().into()
}

/// A font's name goes into the stylesheet between quotes.
fn plain_font(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric() || " -_.'&+".contains(*c)).take(80).collect::<String>().trim().into()
}

/// Whether the user's own rules may be used. They can change how everything looks, and fetch
/// nothing: GTK would also open an address on the network.
pub fn check_css(css: &str) -> Result<()> {
    ensure!(css.len() <= LONGEST_CSS, "That is too long");
    // A backslash can spell any of the words below another way.
    ensure!(!css.contains('\\'), "Backslashes are not possible here");
    let lower = css.to_lowercase();
    ensure!(!["url(", "@import", "image(", "resource:"].iter().any(|word| lower.contains(word)), "Rules cannot load files or addresses");
    let mut open = 0i32;
    for c in css.chars() {
        open += match c {
            '{' => 1,
            '}' => -1,
            _ => 0,
        };
        ensure!(open >= 0, "There is a closing bracket too many");
    }
    ensure!(open == 0, "A closing bracket is missing");
    Ok(())
}

const fn rgb(hex: u32) -> Option<Colour> {
    Some(Colour([(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]))
}

const fn colours(accent: u32, background: u32, panels: u32, raised: u32, lines: u32, faint: u32, text: u32) -> Colours {
    Colours { accent: rgb(accent), background: rgb(background), panels: rgb(panels), raised: rgb(raised), lines: rgb(lines), faint: rgb(faint), text: rgb(text) }
}

/// Themes to choose or to start from: name, dark, light. The first is the browser as it is, in
/// whatever accent the user chose. The well-known ones have their makers' colours.
pub const READY: [(&str, Colours, Colours); 8] = {
    const NONE: Colours = Colours { accent: None, background: None, panels: None, raised: None, lines: None, faint: None, text: None };
    [
        ("R3D", NONE, NONE),
        (
            "Catppuccin",
            colours(0xcba6f7, 0x1e1e2e, 0x28283b, 0x313244, 0x45475a, 0xa6adc8, 0xcdd6f4),
            colours(0x8839ef, 0xeff1f5, 0xe6e9ef, 0xccd0da, 0xbcc0cc, 0x5c5f77, 0x4c4f69),
        ),
        (
            "Nord",
            colours(0x88c0d0, 0x2e3440, 0x3b4252, 0x434c5e, 0x4c566a, 0xb6bfce, 0xeceff4),
            colours(0x5e81ac, 0xeceff4, 0xe5e9f0, 0xd8dee9, 0xc2cad8, 0x4c566a, 0x2e3440),
        ),
        (
            "Dracula",
            colours(0xbd93f9, 0x282a36, 0x313442, 0x44475a, 0x565a72, 0xb4b9d0, 0xf8f8f2),
            colours(0x7c4dcc, 0xf8f8f2, 0xefeff0, 0xdedfe8, 0xc9cbd8, 0x5a5f7d, 0x282a36),
        ),
        (
            "Gruvbox",
            colours(0xfe8019, 0x282828, 0x32302f, 0x3c3836, 0x504945, 0xbdae93, 0xebdbb2),
            colours(0xaf3a03, 0xfbf1c7, 0xf2e5bc, 0xebdbb2, 0xd5c4a1, 0x665c54, 0x3c3836),
        ),
        (
            "Solarized",
            colours(0x268bd2, 0x002b36, 0x073642, 0x0f4453, 0x1d5566, 0x93a1a1, 0xeee8d5),
            colours(0x268bd2, 0xfdf6e3, 0xeee8d5, 0xe2dcc6, 0xcfc9b4, 0x586e75, 0x073642),
        ),
        (
            "Black",
            colours(0xffffff, 0x000000, 0x0c0c0c, 0x1c1c1c, 0x2c2c2c, 0xa0a0a0, 0xf2f2f2),
            colours(0x000000, 0xffffff, 0xf5f5f5, 0xe6e6e6, 0xcfcfcf, 0x555555, 0x0a0a0a),
        ),
        (
            "High contrast",
            colours(0xffd400, 0x000000, 0x000000, 0x333333, 0xffffff, 0xffffff, 0xffffff),
            colours(0x0000c8, 0xffffff, 0xffffff, 0xd6d6d6, 0x000000, 0x000000, 0x000000),
        ),
    ]
};

/// A ready-made theme by its name.
pub fn ready(name: &str) -> Option<Theme> {
    let (name, dark, light) = READY.into_iter().find(|(ready, ..)| *ready == name)?;
    Some(Theme { name: name.into(), dark, light, ..Theme::default() })
}

/// A name no other theme has: the one wanted, or with a number after it.
pub fn free_name(wanted: &str, themes: &[Theme]) -> String {
    let wanted = Some(plain_name(wanted)).filter(|name| !name.is_empty()).unwrap_or("My theme".into());
    let taken = |name: &str| themes.iter().any(|theme| theme.name == name) || READY.iter().any(|(ready, ..)| *ready == name);
    let base = wanted.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
    let base = if base.is_empty() { wanted.as_str() } else { base };
    std::iter::once(wanted.clone()).chain((2..).map(|n| format!("{base} {n}"))).find(|name| !taken(name)).expect("numbers do not end")
}

pub const LARGEST_PICTURE: usize = 16 << 20;

/// Keeps a picture for a theme, and says what `Theme::picture` is to be. The caller has seen that
/// it is a picture. Named after what is in it, so the same one is there once.
pub fn keep_picture(folder: &Path, data: &[u8]) -> Result<String> {
    use sha2::{Digest, Sha256};
    ensure!(data.len() <= LARGEST_PICTURE, "The picture is larger than {} MB", LARGEST_PICTURE >> 20);
    let name = Sha256::digest(data).iter().take(16).fold(String::new(), |name, byte| name + &format!("{byte:02x}"));
    std::fs::create_dir_all(folder)?;
    let new = folder.join(format!("{name}.new"));
    std::fs::write(&new, data)?;
    std::fs::rename(new, folder.join(&name))?;
    Ok(name)
}

/// The picture of a theme, if it has one.
pub fn picture(folder: &Path, theme: &Theme) -> Option<Vec<u8>> {
    let name = Path::new(&theme.picture).file_name()?;
    std::fs::read(folder.join(name)).ok()
}

/// Takes away the pictures that no theme has any more.
pub fn tidy_pictures(folder: &Path, themes: &[Theme]) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if !themes.iter().any(|theme| file.file_name() == theme.picture.as_str()) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_six_digits_and_nothing_else() {
        assert_eq!(Colour::parse(" #A1b2C3 "), Some(Colour([0xa1, 0xb2, 0xc3])));
        assert_eq!(Colour([1, 2, 255]).hex(), "#0102ff");
        for bad in ["", "#", "red", "#fff", "#12345g", "#1234567", "a1b2c3", "#ффф", "#12345;", "#+12345"] {
            assert_eq!(Colour::parse(bad), None, "{bad}");
        }
        assert!((Colour([0; 3]).contrast(Colour([255; 3])) - 21.0).abs() < 0.01);
        // There and back again, and a hue as a browser would have it.
        for colour in [Colour([0; 3]), Colour([255; 3]), Colour([0x88, 0xc0, 0xd0]), Colour([255, 0, 0])] {
            assert_eq!(Colour::from_oklab(colour.oklab()), colour);
            assert_eq!(colour.towards(Colour([9, 9, 9]), 0.0), colour);
        }
        // sRGB's own green is at 142.5, and hues are whole here.
        let green = Colour::from_oklch(0.8664, 0.2948, 142).0;
        assert!(green[1] > 250 && green[0] < 30 && green[2] < 30, "{green:?}");
    }

    #[test]
    fn a_theme_names_only_what_differs() {
        // Without one, the palette is what it always was.
        let usual = Theme::default().palette(true, 22);
        assert!(usual.contains("--ink-0: oklch(0.07 0.010 22);\n") && usual.contains("--red-500: oklch(0.58 0.190 22);\n"), "{usual}");
        assert!(usual.contains("--ink-300: oklch(0.24 0.013 22);\n") && usual.contains("--on-red: #fff;"), "{usual}");
        // An accent alone leaves the rest, and a bright one gets dark words.
        let mut theme = Theme::default();
        theme.dark.accent = Colour::parse("#ffee00");
        let css = theme.palette(true, 22);
        assert!(css.contains("--red-500: #ffee00;") && css.contains("--on-red: #000;") && css.contains("--ink-0: oklch(0.07 0.010 22);"), "{css}");
        assert_eq!(theme.palette(false, 22), Theme::default().palette(false, 22), "the light one is its own");
        // A background brings the steps up to the text with it.
        theme.dark.background = Colour::parse("#102030");
        theme.dark.lines = Colour::parse("#445566");
        let css = theme.palette(true, 22);
        assert!(css.contains("--ink-0: #102030;") && css.contains("--ink-200: #"), "{css}");
        let [_, background, _, panels, raised, ..] = theme.shown(true, 22);
        assert!(background.contrast(panels) > 1.05 && panels.contrast(raised) > 1.05, "{css}");
        assert!(css.contains("--ink-300: #445566;"), "{css}");
    }

    #[test]
    fn ready_themes_can_be_read() {
        for (name, ..) in READY {
            let theme = ready(name).unwrap();
            for dark in [true, false] {
                assert_eq!(theme.hard_to_read(dark, 22), None, "{name}, dark {dark}");
                let c = theme.colours(dark);
                if let (Some(faint), Some(background), Some(accent)) = (c.faint, c.background, c.accent) {
                    assert!(faint.contrast(background) >= 4.5, "{name}, dark {dark}: faint text {:.1}", faint.contrast(background));
                    assert!(accent.contrast(background) >= 3.0, "{name}, dark {dark}: accent {:.1}", accent.contrast(background));
                }
            }
        }
        let mut theme = Theme::default();
        theme.dark.text = Colour::parse("#101010");
        assert_eq!(theme.hard_to_read(true, 22), Some("The text is hard to read on the background"));
        assert_eq!(theme.hard_to_read(false, 22), None);
    }

    #[test]
    fn files_go_out_and_come_back() {
        let mut theme = Theme { name: "Sea".into(), font: "Inter".into(), css: "tabbar tab { font-weight: 700; }".into(), corners: 0, ..ready("Nord").unwrap() };
        theme.picture = "abc.png".into();
        let text = theme.export(Some(b"picture")).unwrap();
        assert!(!text.contains("abc.png"), "{text}");
        let (back, picture) = Theme::import(&text).unwrap();
        assert_eq!((back, picture.as_deref()), (Theme { picture: String::new(), ..theme }, Some(b"picture".as_slice())));
    }

    #[test]
    fn a_strangers_file_is_put_in_order() {
        let import = |body: &str| Theme::import(&format!("{{\"r3dbrowser_theme\": 1, {body}}}"));
        let (theme, picture) = import(r#""name": " a\n\tb ", "font": "x\"; } window { opacity: 0", "text_size": 9000, "corners": 9000, "picture": "../../key""#).unwrap();
        assert_eq!((theme.name.as_str(), theme.text_size, theme.corners, theme.picture.as_str(), picture), ("a b", 150, 200, "", None));
        let shape = theme.shape(None);
        assert!(!shape.contains("opacity:") && shape.matches('{').count() == shape.matches('}').count(), "{shape}");
        for bad in [
            r#""dark": {"accent": "red; } * { opacity: 0"}"#,
            r#""css": "a { background: URL('https://a.test/') }""#,
            r#""css": "@import 'x';""#,
            r#""css": "a { background: \\75rl(x) }""#,
            r#""css": "} a {""#,
            r#""css": "a {""#,
        ] {
            assert!(import(bad).is_err(), "{bad}");
        }
        assert!(Theme::import("{}").is_err() && Theme::import(r#"{"r3dbrowser_theme": 2}"#).is_err());
    }

    #[test]
    fn names_and_pictures_are_kept_apart() {
        let mut themes = vec![Theme { name: "Sea".into(), ..Theme::default() }, Theme { name: "Sea 2".into(), ..Theme::default() }];
        assert_eq!(free_name("Sea", &themes), "Sea 3");
        assert_eq!(free_name("Sea 2", &themes), "Sea 3");
        assert_eq!((free_name("Nord", &themes), free_name(" ", &themes), free_name("7", &themes)), ("Nord 2".into(), "My theme".into(), "7".into()));
        let folder = crate::testing::tempdir().unwrap();
        themes[0].picture = keep_picture(folder.path(), b"one").unwrap();
        themes[1].picture = keep_picture(folder.path(), b"two").unwrap();
        assert_eq!(keep_picture(folder.path(), b"one").unwrap(), themes[0].picture);
        assert_eq!(picture(folder.path(), &themes[1]).as_deref(), Some(b"two".as_slice()));
        themes.pop();
        tidy_pictures(folder.path(), &themes);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
        assert_eq!(picture(folder.path(), &Theme::default()), None);
        assert!(keep_picture(folder.path(), &vec![0; LARGEST_PICTURE + 1]).is_err());
    }

    #[test]
    fn a_picture_cannot_leave_its_place() {
        let theme = Theme::default();
        assert!(theme.shape(Some("file:///a/b.png")).contains("url(\"file:///a/b.png\")"));
        assert!(!theme.shape(Some("file:///a\"); } b {")).contains("url("));
    }
}
