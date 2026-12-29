//! Reader view: what the Linux and the Windows version share of it. Mozilla's Readability
//! (`src/readability/`) reads the article out of a copy of the page, in a script world of its own,
//! and this makes the page that shows it.
use crate::settings::Settings;
use serde::Deserialize;

/// Readability runs here, away from the page's scripts and from the password code.
pub const WORLD: &str = "r3dbrowser-reader";
/// Text sizes on offer, in percent, and how far one press of a button goes.
pub const SIZES: (u32, u32) = (70, 200);
pub const STEP: u32 = 10;

/// Nothing but pictures, sound and video may be fetched, and nothing runs: an article's markup is
/// the page's own. Styles come from the browser as a user style sheet, which no policy stops.
const POLICY: &str = "default-src 'none'; script-src 'none'; img-src http: https: data:; media-src http: https:; form-action 'none'";

#[derive(Deserialize, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Article {
    pub title: String,
    pub byline: String,
    pub site: String,
    /// Markup, as the page wrote it.
    pub content: String,
    pub words: u32,
    pub letters: u32,
    pub dir: String,
    pub lang: String,
}

/// Whether the page looks like an article. Cheap: it weighs paragraphs, and stops at enough.
pub fn readerable_script() -> String {
    format!("(function () {{\n{}\nreturn isProbablyReaderable(document);\n}})()", include_str!("../../src/readability/Readability-readerable.js"))
}

/// Readability changes the document it is given, so it gets a copy.
pub fn article_script() -> String {
    format!(
        r#"(function () {{
{}
const article = new Readability(document.cloneNode(true)).parse();
if (!article || !article.content) return "";
const text = (article.textContent || "").trim();
return JSON.stringify({{
  title: article.title || "", byline: article.byline || "", site: article.siteName || "", content: article.content,
  words: text ? text.split(/\s+/).length : 0, letters: text.length, dir: article.dir || "", lang: article.lang || "",
}});
}})()"#,
        include_str!("../../src/readability/Readability.js")
    )
}

/// At 220 words a minute. Writing without spaces between words is counted by its letters.
fn reading_minutes(words: u32, letters: u32) -> u32 {
    let spaced = letters < words.saturating_mul(12);
    let minutes = if spaced { words as f64 / 220.0 } else { letters as f64 / 500.0 };
    (minutes.round() as u32).max(1)
}

fn escape(text: &str) -> String {
    glib::markup_escape_text(text.trim()).into()
}

/// The page reader view shows. Only `content` is markup; the rest is text.
pub fn document(article: &Article) -> String {
    let minutes = reading_minutes(article.words, article.letters);
    let mut about: Vec<String> = vec![];
    if !article.byline.trim().is_empty() {
        about.push(escape(&article.byline));
    }
    about.push(format!("{minutes} min read"));
    let site = if article.site.trim().is_empty() { String::new() } else { format!("<p class=\"site\">{}</p>", escape(&article.site)) };
    // Only what a language or a direction can be: these go into attributes.
    let word = |text: &str| text.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>();
    let dir = if article.dir.eq_ignore_ascii_case("rtl") { "rtl" } else { "auto" };
    format!(
        "<!DOCTYPE html><html lang=\"{}\" dir=\"{dir}\"><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\"><title>{}</title></head>\
         <body><main><header>{site}<h1>{}</h1><p class=\"about\">{}</p></header><article>{}</article></main></body></html>",
        word(&article.lang),
        escape(&article.title),
        escape(&article.title),
        about.join(" · "),
        article.content
    )
}

/// Colours and text size, in front of the rules that use them.
pub fn style(settings: &Settings, dark: bool) -> String {
    let size = settings.reader_text_size.clamp(SIZES.0, SIZES.1) as f64 / 100.0;
    format!("{}:root {{ --size: {size}; }}\n{}", settings.palette(dark), include_str!("../../src/browser/reader.css"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_article_is_wrapped_as_text_under_a_policy() {
        let article = Article {
            title: "Ducks & <b>geese</b>".into(),
            byline: " A. \"Writer\" ".into(),
            site: "<script>alert(1)</script>".into(),
            content: "<p>Body</p>".into(),
            words: 660,
            letters: 3600,
            lang: "en-GB\" onload=\"x".into(),
            dir: "ltr".into(),
        };
        let html = document(&article);
        assert!(html.contains("<h1>Ducks &amp; &lt;b&gt;geese&lt;/b&gt;</h1>"), "{html}");
        assert!(html.contains("A. &quot;Writer&quot; · 3 min read"), "{html}");
        assert!(html.contains("<p class=\"site\">&lt;script&gt;alert(1)&lt;/script&gt;</p>") && !html.contains("<script"), "{html}");
        assert!(html.contains("<html lang=\"en-GBonloadx\" dir=\"auto\">"), "{html}");
        assert!(html.contains("script-src 'none'") && html.contains("<article><p>Body</p></article>"));
        // No byline, no site: no empty lines for them.
        let bare = document(&Article { content: "x".into(), ..Article::default() });
        assert!(bare.contains("<header><h1></h1><p class=\"about\">1 min read</p></header>"), "{bare}");
    }

    #[test]
    fn reading_time_and_style() {
        assert_eq!(reading_minutes(0, 0), 1);
        assert_eq!(reading_minutes(220, 1300), 1);
        assert_eq!(reading_minutes(2200, 13000), 10);
        // Japanese: hardly a space in 3000 letters.
        assert_eq!(reading_minutes(12, 3000), 6);
        let settings = Settings { reader_text_size: 130, accent_hue: 200, ..Settings::default() };
        let css = style(&settings, true);
        assert!(css.contains("--size: 1.3;") && css.contains("--ink-0: oklch(0.07 0.010 200);"), "{css}");
        assert!(style(&settings, false).contains("--ink-0: oklch(0.98 0.005 200);"));
        // A size from a settings file written by hand stays within reach of the buttons.
        assert!(style(&Settings { reader_text_size: 5000, ..Settings::default() }, true).contains("--size: 2;"));
    }
}
