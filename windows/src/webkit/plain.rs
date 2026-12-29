//! Pages of the browser's own making, such as the article of reader view. Nothing is added to them:
//! no script of the browser or of an extension, and no rule list. What is written into them as a
//! script does not run, and how they look is for the browser to say.
use super::*;
use extension::Piece;

/// What such pages are made with. Cookies and site data are those of the ordinary or the private tabs.
pub struct Plain {
    configuration: Owned,
    content: Owned,
    sheet: RefCell<Option<Piece>>,
}

impl Engine {
    pub fn plain(&self, private: Option<u32>) -> Plain {
        let store = wk!(WKPageConfigurationGetWebsiteDataStore(self.configuration(private)));
        let preferences = Owned(wk!(WKPreferencesCreate()));
        wk!(WKPreferencesSetJavaScriptMarkupEnabled(preferences.0, false));
        wk!(WKPreferencesSetJavaScriptCanOpenWindowsAutomatically(preferences.0, false));
        let content = Owned(wk!(WKUserContentControllerCreate()));
        let configuration = Owned(wk!(WKPageConfigurationCreate()));
        wk!(WKPageConfigurationSetWebsiteDataStore(configuration.0, store));
        wk!(WKPageConfigurationSetContext(configuration.0, self.context.0));
        wk!(WKPageConfigurationSetPreferences(configuration.0, preferences.0));
        wk!(WKPageConfigurationSetUserContentController(configuration.0, content.0));
        Plain { configuration, content, sheet: RefCell::default() }
    }
}

impl Plain {
    /// For `View::for_page`.
    pub fn configuration(&self) -> Ref {
        self.configuration.0
    }

    /// The one style sheet of these pages, which their own rules cannot undo. Pages that are open follow.
    pub fn set_style(&self, css: &str) {
        let sheet = Piece::sheet(css);
        sheet.add(self.content.0);
        if let Some(before) = self.sheet.replace(Some(sheet)) {
            before.remove(self.content.0);
        }
    }
}

impl View {
    /// Shows this markup as the page at `base`, which is where what it names is asked for.
    pub fn load_html(&self, html: &str, base: &str) {
        let url = Owned(wk!(WKURLCreateWithUTF8CString(c_text(base).as_ptr())));
        wk!(WKPageLoadHTMLString(self.page, string(html).0, url.0));
    }
}
