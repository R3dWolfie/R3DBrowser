//! Which language a page is in, and whether its translation is worth offering. No GTK widgets
//! here; `browser/translate.rs` asks the page and shows the offer.
use whatlang::Lang;

/// The languages the browser can name: the two-letter code pages and Kagi use, the one the
/// text check answers with, and the name in English.
const LANGUAGES: &[(&str, Lang, &str)] = &[
    ("af", Lang::Afr, "Afrikaans"),
    ("ak", Lang::Aka, "Akan"),
    ("am", Lang::Amh, "Amharic"),
    ("ar", Lang::Ara, "Arabic"),
    ("hy", Lang::Hye, "Armenian"),
    ("az", Lang::Aze, "Azerbaijani"),
    ("be", Lang::Bel, "Belarusian"),
    ("bn", Lang::Ben, "Bengali"),
    ("bg", Lang::Bul, "Bulgarian"),
    ("my", Lang::Mya, "Burmese"),
    ("ca", Lang::Cat, "Catalan"),
    ("zh", Lang::Cmn, "Chinese"),
    ("hr", Lang::Hrv, "Croatian"),
    ("cs", Lang::Ces, "Czech"),
    ("da", Lang::Dan, "Danish"),
    ("nl", Lang::Nld, "Dutch"),
    ("en", Lang::Eng, "English"),
    ("eo", Lang::Epo, "Esperanto"),
    ("et", Lang::Est, "Estonian"),
    ("fi", Lang::Fin, "Finnish"),
    ("fr", Lang::Fra, "French"),
    ("ka", Lang::Kat, "Georgian"),
    ("de", Lang::Deu, "German"),
    ("el", Lang::Ell, "Greek"),
    ("gu", Lang::Guj, "Gujarati"),
    ("he", Lang::Heb, "Hebrew"),
    ("hi", Lang::Hin, "Hindi"),
    ("hu", Lang::Hun, "Hungarian"),
    ("id", Lang::Ind, "Indonesian"),
    ("it", Lang::Ita, "Italian"),
    ("ja", Lang::Jpn, "Japanese"),
    ("jv", Lang::Jav, "Javanese"),
    ("kn", Lang::Kan, "Kannada"),
    ("km", Lang::Khm, "Khmer"),
    ("ko", Lang::Kor, "Korean"),
    ("la", Lang::Lat, "Latin"),
    ("lv", Lang::Lav, "Latvian"),
    ("lt", Lang::Lit, "Lithuanian"),
    ("mk", Lang::Mkd, "Macedonian"),
    ("ml", Lang::Mal, "Malayalam"),
    ("mr", Lang::Mar, "Marathi"),
    ("ne", Lang::Nep, "Nepali"),
    ("no", Lang::Nob, "Norwegian"),
    ("or", Lang::Ori, "Odia"),
    ("fa", Lang::Pes, "Persian"),
    ("pl", Lang::Pol, "Polish"),
    ("pt", Lang::Por, "Portuguese"),
    ("pa", Lang::Pan, "Punjabi"),
    ("ro", Lang::Ron, "Romanian"),
    ("ru", Lang::Rus, "Russian"),
    ("sr", Lang::Srp, "Serbian"),
    ("sn", Lang::Sna, "Shona"),
    ("si", Lang::Sin, "Sinhala"),
    ("sk", Lang::Slk, "Slovak"),
    ("sl", Lang::Slv, "Slovenian"),
    ("es", Lang::Spa, "Spanish"),
    ("sv", Lang::Swe, "Swedish"),
    ("tl", Lang::Tgl, "Tagalog"),
    ("ta", Lang::Tam, "Tamil"),
    ("te", Lang::Tel, "Telugu"),
    ("th", Lang::Tha, "Thai"),
    ("tr", Lang::Tur, "Turkish"),
    ("tk", Lang::Tuk, "Turkmen"),
    ("uk", Lang::Ukr, "Ukrainian"),
    ("ur", Lang::Urd, "Urdu"),
    ("uz", Lang::Uzb, "Uzbek"),
    ("vi", Lang::Vie, "Vietnamese"),
    ("cy", Lang::Cym, "Welsh"),
    ("yi", Lang::Yid, "Yiddish"),
    ("zu", Lang::Zul, "Zulu"),
];

/// Text shorter than this says too little about its language.
const ENOUGH: usize = 120;

/// Every language by code and name, in the order of the names.
pub fn languages() -> impl Iterator<Item = (&'static str, &'static str)> {
    LANGUAGES.iter().map(|l| (l.0, l.2))
}

/// The code of the language in a tag such as `fr-CA`, `pt_BR.UTF-8` or `FR`, if it is one the
/// browser can name.
pub fn code(tag: &str) -> Option<&'static str> {
    let first = tag.trim().split(['-', '_', '.', '@']).next()?.to_ascii_lowercase();
    // Codes that were replaced long ago and are still written, and the two kinds of Norwegian.
    let first = match first.as_str() {
        "iw" => "he",
        "in" => "id",
        "nb" | "nn" => "no",
        "fil" => "tl",
        other => other,
    };
    LANGUAGES.iter().find(|l| l.0 == first).map(|l| l.0)
}

/// The name of a language, or its code if the browser has no name for it.
pub fn name(code: &str) -> &str {
    LANGUAGES.iter().find(|l| l.0 == code).map_or(code, |l| l.2)
}

/// The first language in a list of locales, as glib's `language_names` gives them. English if
/// none of them is a language: "C" and "POSIX" are not.
pub fn first_language<'a>(locales: impl IntoIterator<Item = &'a str>) -> &'static str {
    locales.into_iter().find_map(code).unwrap_or("en")
}

/// The language pages are translated into: the one chosen in the settings, or the system's.
pub fn target(chosen: &str) -> &'static str {
    code(chosen).unwrap_or_else(|| {
        let names = gtk::glib::language_names();
        first_language(names.iter().map(|name| name.as_str()))
    })
}

/// The language a piece of text is written in and how sure that is, from 0 to 1. `None` when
/// the text is too short or the answer is doubtful.
fn guess(text: &str) -> Option<(&'static str, f64)> {
    if text.chars().filter(|c| c.is_alphabetic()).count() < ENOUGH {
        return None;
    }
    let info = whatlang::detect(text).filter(|info| info.is_reliable())?;
    LANGUAGES.iter().find(|l| l.1 == info.lang()).map(|l| (l.0, info.confidence()))
}

/// The language of a page, from what its `<html lang>` says and a sample of its text.
///
/// The page's own word counts first: close languages, such as Danish and Norwegian, are easy to
/// mix up from a sample. But many sites say "en" on every page whatever its language, and some
/// leave a template's language on pages written in the reader's own. So text that is certainly
/// in another language than announced wins when one of the two is `target`, where being wrong
/// means an offer nobody wants or a missing one.
pub fn page_language(declared: &str, sample: &str, target: &str) -> Option<&'static str> {
    let guessed = guess(sample);
    match (code(declared), guessed) {
        (Some(said), Some((found, sure))) if said != found && (said == target || found == target) && sure > 0.95 => Some(found),
        (Some(said), _) => Some(said),
        (None, found) => found.map(|(code, _)| code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRENCH: &str = "Maître Corbeau, sur un arbre perché, tenait en son bec un fromage. Maître Renard, par l'odeur \
        alléché, lui tint à peu près ce langage : Et bonjour, Monsieur du Corbeau. Que vous êtes joli ! Que vous me semblez beau !";
    const ENGLISH: &str = "The quick brown fox jumps over the lazy dog, and then the dog wakes up and wonders what just \
        happened to it. Nobody in the village had ever seen a fox do such a thing before that morning.";
    const GERMAN: &str = "Es war einmal ein kleines Mädchen, das hatte jedermann lieb, der sie nur ansah, am allerliebsten \
        aber ihre Großmutter, die wusste gar nicht, was sie alles dem Kinde geben sollte.";
    const JAPANESE: &str = "吾輩は猫である。名前はまだ無い。どこで生れたかとんと見当がつかぬ。何でも薄暗いじめじめした所でニャーニャー泣いていた事だけは記憶している。\
        吾輩はここで始めて人間というものを見た。しかもあとで聞くとそれは書生という人間中で一番獰悪な種族であったそうだ。この書生というのは時々我々を捕えて煮て食うという話である。";
    const RUSSIAN: &str = "Все счастливые семьи похожи друг на друга, каждая несчастливая семья несчастлива по-своему. \
        Все смешалось в доме Облонских. Жена узнала, что муж был в связи с бывшею в их доме француженкою-гувернанткой.";

    #[test]
    fn language_tags_are_read_whatever_their_form() {
        for (tag, code_) in [("fr", "fr"), ("fr-CA", "fr"), ("FR", "fr"), (" pt_BR.UTF-8 ", "pt"), ("zh-Hant-TW", "zh"), ("nb-NO", "no"), ("iw", "he"), ("sr@latin", "sr")] {
            assert_eq!(code(tag), Some(code_), "{tag}");
        }
        for tag in ["", "C", "POSIX", "x-klingon", "français", "e"] {
            assert_eq!(code(tag), None, "{tag}");
        }
        assert_eq!((name("fr"), name("zh"), name("xx")), ("French", "Chinese", "xx"));
    }

    #[test]
    fn the_system_language_is_the_first_real_one() {
        assert_eq!(first_language(["de_AT.UTF-8", "de_AT", "de", "C"]), "de");
        assert_eq!(first_language(["C", "en_GB"]), "en");
        assert_eq!(first_language(["C"]), "en");
        assert_eq!(first_language([]), "en");
        assert_eq!(target("ja"), "ja");
    }

    #[test]
    fn languages_are_listed_once_and_by_name() {
        let names: Vec<_> = languages().map(|l| l.1).collect();
        assert!(names.is_sorted(), "the settings list them in this order");
        let mut codes: Vec<_> = languages().map(|l| l.0).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), LANGUAGES.len());
        assert!(languages().all(|l| code(l.0) == Some(l.0)));
    }

    #[test]
    fn text_tells_its_language() {
        for (text, code) in [(FRENCH, "fr"), (ENGLISH, "en"), (GERMAN, "de"), (JAPANESE, "ja"), (RUSSIAN, "ru")] {
            assert_eq!(guess(text).map(|g| g.0), Some(code), "{text}");
        }
        // Too little to go by, or nothing a language is written in.
        for text in ["", "Bonjour", "OK", "1234567890 ".repeat(40).as_str(), "€ $ % & / ( ) = ? ".repeat(40).as_str()] {
            assert_eq!(guess(text), None, "{text}");
        }
    }

    #[test]
    fn a_page_is_in_the_language_it_says_unless_its_text_is_sure_of_another() {
        // What the page says is enough, and all there is when it has little text.
        assert_eq!(page_language("fr-FR", "", "en"), Some("fr"));
        assert_eq!(page_language("fr", FRENCH, "en"), Some("fr"));
        assert_eq!(page_language("en-US", "Sign in", "en"), Some("en"));
        // A page that says nothing is read.
        assert_eq!(page_language("", FRENCH, "en"), Some("fr"));
        assert_eq!(page_language("", ENGLISH, "en"), Some("en"));
        assert_eq!(page_language("", "Bonjour", "en"), None);
        assert_eq!(page_language("x-default", JAPANESE, "en"), Some("ja"));
        // "en" on every page of a site, whatever its language.
        assert_eq!(page_language("en", FRENCH, "en"), Some("fr"));
        assert_eq!(page_language("en", RUSSIAN, "en"), Some("ru"));
        // A template's language left on a page in the reader's own.
        assert_eq!(page_language("de", ENGLISH, "en"), Some("en"));
        // Neither is the reader's language: the page's word stands.
        assert_eq!(page_language("de", FRENCH, "en"), Some("de"));
    }
}
