//! What a tab shows in place of a page that could not be loaded. These are widgets of the
//! browser, not pages: nothing a site sends can draw one, press its buttons or change its words.
use super::{Browser, Tab, host};
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use sha2::{Digest, Sha256};
use std::rc::Rc;
use webkit6::prelude::*;

/// Why a page did not load, as far as it changes what the user is told.
#[derive(Debug, PartialEq)]
pub(super) enum Problem {
    Offline,
    UnknownHost,
    Refused,
    TimedOut,
    /// The server answered, but not in a way that makes an encrypted connection.
    Handshake,
    Other(String),
}

impl Problem {
    pub(super) fn of(error: &glib::Error, online: bool) -> Self {
        use gio::IOErrorEnum as Io;
        if error.is::<gio::ResolverError>() {
            // Without a network no name can be looked up, whatever was typed.
            return if online { Self::UnknownHost } else { Self::Offline };
        }
        if error.is::<gio::TlsError>() {
            return Self::Handshake;
        }
        match error.kind::<Io>() {
            Some(Io::NetworkUnreachable) if !online => Self::Offline,
            Some(Io::ConnectionRefused) => Self::Refused,
            Some(Io::TimedOut | Io::HostUnreachable | Io::NetworkUnreachable) => Self::TimedOut,
            _ => Self::Other(error.message().into()),
        }
    }

    /// Icon, heading and explanation. `site` is the host, or the address where there is none.
    fn words(&self, site: &str) -> (&'static str, &'static str, String) {
        match self {
            Self::Offline => (
                "network-offline-symbolic",
                "No Internet Connection",
                "This computer is not connected to a network. Check the cable or the Wi-Fi, then try again.".into(),
            ),
            Self::UnknownHost => (
                "dialog-question-symbolic",
                "Site Not Found",
                format!("There is no site called {site}. Check the address for typing mistakes."),
            ),
            Self::Refused => (
                "network-error-symbolic",
                "Connection Refused",
                format!("{site} is reachable, but nothing there answers on this address. The site may be down, or the port may be wrong."),
            ),
            Self::TimedOut => (
                "network-error-symbolic",
                "No Answer",
                format!("{site} did not answer. It may be down, switched off, or blocked by a firewall."),
            ),
            Self::Handshake => (
                "channel-insecure-symbolic",
                "No Secure Connection",
                format!("{site} did not set up an encrypted connection. It may only work without encryption."),
            ),
            Self::Other(message) => ("dialog-warning-symbolic", "Page Not Loaded", format!("{site}: {message}")),
        }
    }
}

/// What is wrong with a certificate, most serious first, in words.
pub(super) fn certificate_faults(errors: gio::TlsCertificateFlags) -> Vec<&'static str> {
    use gio::TlsCertificateFlags as Flags;
    let known = [
        (Flags::REVOKED, "it was revoked by its issuer"),
        (Flags::BAD_IDENTITY, "it was issued for a different site"),
        (Flags::EXPIRED, "it has expired"),
        (Flags::NOT_ACTIVATED, "it is not valid yet"),
        (Flags::INSECURE, "it uses encryption that is too weak"),
        (Flags::UNKNOWN_CA, "it is signed by itself or by an authority this computer does not know"),
    ];
    let mut faults: Vec<_> = known.iter().filter(|(flag, _)| errors.contains(*flag)).map(|(_, text)| *text).collect();
    if faults.is_empty() {
        faults.push("it could not be checked");
    }
    faults
}

/// `AB:CD:…`, as other browsers and `openssl x509 -fingerprint -sha256` show it.
pub(super) fn fingerprint(certificate: &gio::TlsCertificate) -> String {
    let der = certificate.certificate();
    Sha256::digest(der.as_deref().unwrap_or_default()).iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(":")
}

fn pill(label: &str, suggested: bool) -> gtk::Button {
    let button = gtk::Button::builder().label(label).css_classes(["pill"]).build();
    if suggested {
        button.add_css_class("suggested-action");
    }
    button
}

impl Browser {
    /// A page failed to load. Returns whether that is shown here; if not, WebKit handles it.
    pub(super) fn load_failed(self: &Rc<Self>, tab: &Rc<Tab>, uri: &str, error: &glib::Error) -> bool {
        // Stopped by the user, replaced by another load, turned into a download, or a video that
        // WebKit plays in place of a page: not failures. An agent reads what WebKit itself shows.
        if error.matches(webkit6::NetworkError::Cancelled)
            || error.matches(webkit6::PolicyError::FrameLoadInterruptedByPolicyChange)
            || error.domain().as_str() == "WebKitPluginError"
            || tab.controlled()
        {
            return false;
        }
        // The connection broke after the page began to arrive: what came stays on screen.
        if !tab.provisional.get() {
            return true;
        }
        let problem = Problem::of(error, gio::NetworkMonitor::default().is_network_available());
        let site = Some(host(uri)).filter(|h| !h.is_empty()).unwrap_or_else(|| uri.into());
        let (icon, title, body) = problem.words(&site);
        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        let retry = pill("Try Again", true);
        retry.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            move |_| this.reload_tab(&tab, false)
        ));
        buttons.append(&retry);
        // An address typed without "https://" was a guess; the site may only speak plain HTTP.
        let guessed = tab.guessed.borrow().trim_end_matches('/') == uri.trim_end_matches('/');
        let reachable = !matches!(problem, Problem::Offline | Problem::UnknownHost);
        let plain = uri.strip_prefix("https://").filter(|_| guessed && reachable);
        if let Some(rest) = plain.filter(|_| !self.app.settings.borrow().https_only) {
            let plain = format!("http://{rest}");
            let button = pill("Try Without Encryption", false);
            button.set_tooltip_text(Some(&plain));
            button.connect_clicked(clone!(
                #[weak]
                tab,
                move |_| {
                    if let Some(view) = tab.view() {
                        view.load_uri(&plain);
                    }
                }
            ));
            buttons.append(&button);
        }
        if !tab.committed.borrow().is_empty() {
            buttons.append(&self.back_button(tab, false));
        }
        self.show_failure(tab, uri, icon, title, &body, &buttons);
        true
    }

    /// The site's certificate was not accepted. Always handled here.
    pub(super) fn certificate_failed(
        self: &Rc<Self>,
        tab: &Rc<Tab>,
        uri: &str,
        certificate: &gio::TlsCertificate,
        errors: gio::TlsCertificateFlags,
    ) -> bool {
        if tab.controlled() {
            return false;
        }
        let site = host(uri);
        let body = format!(
            "{site} did not prove who it is: {}.\n\nThat is normal for a router or another device on your own network. \
             Anywhere else it can mean that someone is listening in, so do not continue if you did not expect this.",
            certificate_faults(errors).join(", and ")
        );
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        buttons.append(&self.back_button(tab, true));
        let proceed = pill(&format!("Continue to {site}"), false);
        proceed.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            #[strong]
            certificate,
            #[strong]
            site,
            move |_| {
                this.app.trust_certificate(&this, &site, &certificate);
                this.reload_tab(&tab, false);
            }
        ));
        buttons.append(&proceed);
        content.append(&buttons);

        let details = adw::PreferencesGroup::new();
        let row = |title: &str, value: String| {
            let row = adw::ActionRow::builder().title(title).subtitle(value).subtitle_selectable(true).build();
            row.add_css_class("property");
            row
        };
        let expander = adw::ExpanderRow::builder().title("Certificate").build();
        expander.add_row(&row("Issued to", certificate.subject_name().unwrap_or_default().into()));
        expander.add_row(&row("Issued by", certificate.issuer_name().unwrap_or_default().into()));
        if let Some(until) = certificate.not_valid_after().and_then(|t| t.format("%e %B %Y").ok()) {
            expander.add_row(&row("Valid until", until.trim().into()));
        }
        expander.add_row(&row("SHA-256 fingerprint", fingerprint(certificate)));
        details.add(&expander);
        content.append(&adw::Clamp::builder().maximum_size(560).child(&details).build());
        self.show_failure(tab, uri, "channel-insecure-symbolic", "Certificate Not Trusted", &body, &content);
        true
    }

    /// Leaves the error: back to the page the tab still holds, or to a blank tab.
    fn back_button(self: &Rc<Self>, tab: &Rc<Tab>, suggested: bool) -> gtk::Button {
        let button = pill("Go Back", suggested);
        button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            tab,
            move |_| {
                if !tab.committed.borrow().is_empty() {
                    this.clear_failure(&tab);
                    this.refresh();
                } else {
                    this.open("", true);
                    this.close_page(&tab.page);
                }
            }
        ));
        button
    }

    fn show_failure(&self, tab: &Tab, uri: &str, icon: &str, title: &str, body: &str, child: &impl IsA<gtk::Widget>) {
        let page = adw::StatusPage::builder().icon_name(icon).title(title).description(body).child(child).build();
        page.add_css_class("error-page");
        tab.failed.replace(Some(uri.into()));
        tab.cover_with(Some(page.upcast_ref()));
        tab.page.set_loading(false);
        tab.page.set_title(&crate::history::shown(uri).0);
        self.refresh();
    }

    /// Puts the page back where its error was shown. Returns the address that had failed.
    pub(super) fn clear_failure(&self, tab: &Tab) -> Option<String> {
        let failed = tab.failed.take()?;
        tab.cover_with(None);
        let view = tab.view.borrow().clone();
        if let Some(view) = view {
            let title = view.title().filter(|t| !t.is_empty()).or(view.uri()).unwrap_or_default();
            tab.page.set_title(&title);
        }
        Some(failed)
    }

    pub fn reload(self: &Rc<Self>, bypass_cache: bool) {
        if let Some(tab) = self.current() {
            self.reload_tab(&tab, bypass_cache);
        }
    }

    /// Reloads a tab; one that shows an error tries its address again.
    pub(crate) fn reload_tab(self: &Rc<Self>, tab: &Rc<Tab>, bypass_cache: bool) {
        let view = tab.view.borrow().clone();
        let failed = tab.failed.borrow().clone();
        match (view, failed) {
            (Some(view), Some(uri)) => view.load_uri(&uri),
            (Some(view), None) if bypass_cache => view.reload_bypass_cache(),
            (Some(view), None) => view.reload(),
            (None, _) => self.wake(tab),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_told_apart() {
        use gio::IOErrorEnum as Io;
        let io = |kind: Io| glib::Error::new(kind, "x");
        let unknown = glib::Error::new(gio::ResolverError::NotFound, "x");
        assert_eq!(Problem::of(&unknown, true), Problem::UnknownHost);
        assert_eq!(Problem::of(&unknown, false), Problem::Offline, "without a network every name is unknown");
        assert_eq!(Problem::of(&io(Io::ConnectionRefused), true), Problem::Refused);
        assert_eq!(Problem::of(&io(Io::TimedOut), true), Problem::TimedOut);
        assert_eq!(Problem::of(&io(Io::HostUnreachable), true), Problem::TimedOut);
        assert_eq!(Problem::of(&io(Io::NetworkUnreachable), false), Problem::Offline);
        assert_eq!(Problem::of(&glib::Error::new(gio::TlsError::Handshake, "x"), true), Problem::Handshake);
        assert_eq!(Problem::of(&io(Io::NotFound), true), Problem::Other("x".into()));
        assert!(Problem::UnknownHost.words("exmaple.com").2.contains("exmaple.com"));
    }

    /// A self-signed site, a dead port, and a site that only speaks plain HTTP.
    #[gtk::test]
    #[ignore]
    fn failed_loads_show_an_error_page_and_certificates_can_be_accepted() {
        use crate::testing::{self, button, page, pause, until};
        use crate::urlbar::Security;
        let data = tempfile::tempdir().unwrap();
        // Answers anything at once in plain HTTP, as real servers do, also to the start of a TLS handshake.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let plain = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0; 2048]);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<!doctype html><title>Plain</title>plain");
            }
        });
        let secure = soup::Server::builder().build();
        secure.set_tls_certificate(&gio::TlsCertificate::from_pem(include_str!("test-certificate.pem")).unwrap());
        secure.add_handler(None, |_, message, path, _| {
            message.set_status(200, None);
            if path == "/sound.wav" {
                // A tenth of a second of silence.
                let mut wav = b"RIFF\x64\x03\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x03\0\0".to_vec();
                wav.resize(44 + 832, 128);
                message.set_response(Some("audio/wav"), soup::MemoryUse::Copy, &wav);
            } else {
                page(message, "<!doctype html><title>Router</title>router");
            }
        });
        secure.listen_local(0, soup::ServerListenOptions::IPV4_ONLY | soup::ServerListenOptions::HTTPS).unwrap();
        // A port that was free a moment ago: nothing listens there.
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let dead = |scheme: &str, path: &str| format!("{scheme}://127.0.0.1:{dead}/{path}");
        let router = format!("https://127.0.0.1:{}/", secure.uris()[0].port());
        glib::MainContext::default().block_on(async {
            let app = testing::app(data.path()).await;
            let browser = app.front();
            let tab = browser.current().unwrap();
            let shown = |tab: &Tab| tab.covering.borrow().clone().and_downcast::<adw::StatusPage>().map(|p| p.title().to_string());

            // A certificate nobody vouches for: an explanation, and no lock.
            browser.navigate(&router);
            until("the certificate error", || tab.failed.borrow().is_some()).await;
            assert_eq!(shown(&tab).as_deref(), Some("Certificate Not Trusted"));
            assert_eq!((tab.uri(), browser.urlbar().security()), (router.clone(), Security::Unknown));
            assert_eq!(tab.page.title(), router.trim_start_matches("https://").trim_end_matches('/'));
            assert!(app.store.certificates().unwrap().is_empty());

            // Continuing is remembered for that host, and the address bar keeps saying so.
            button(&tab.cover, "Continue to 127.0.0.1").unwrap().emit_clicked();
            let view = tab.view().unwrap();
            until("the router's page", || view.title().is_some_and(|t| t == "Router") && !view.is_loading()).await;
            assert!(tab.failed.borrow().is_none() && tab.covering.borrow().is_none());
            assert_eq!(browser.urlbar().security(), Security::Untrusted);
            let saved = app.store.certificates().unwrap();
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0].0, "127.0.0.1");

            // A sound or video opened by itself is played by WebKit, which reports that as a failed
            // load. It is not one.
            browser.navigate(&format!("{router}sound.wav"));
            until("the sound", || view.uri().is_some_and(|u| u.ends_with(".wav"))).await;
            pause(1500).await;
            assert!(tab.failed.borrow().is_none() && tab.covering.borrow().is_none(), "playing a sound was shown as an error");
            browser.navigate(&router);
            until("the router's page once more", || view.title().is_some_and(|t| t == "Router") && !view.is_loading()).await;

            // Nothing listens here. The error names the address; the page before it is still there.
            browser.navigate(&dead("http", ""));
            until("the connection error", || tab.failed.borrow().is_some()).await;
            assert_eq!(shown(&tab).as_deref(), Some("Connection Refused"));
            assert_eq!(tab.uri(), dead("http", ""));
            assert!(button(&tab.cover, "Try Without Encryption").is_none());
            button(&tab.cover, "Go Back").unwrap().emit_clicked();
            assert_eq!((tab.uri(), browser.urlbar().security()), (router.clone(), Security::Untrusted));
            assert!(tab.covering.borrow().is_none());

            // While another address loads and after it fails, the lock of the page before is not shown.
            browser.navigate(&dead("https", ""));
            assert_eq!(browser.urlbar().security(), Security::Unknown);
            until("the second error", || tab.failed.borrow().is_some()).await;
            assert_eq!(browser.urlbar().security(), Security::Unknown);

            // A typed address that was tried with https first offers plain http.
            let guess = plain.replace("http://", "https://") + "/";
            tab.guessed.replace(guess.clone());
            view.load_uri(&guess);
            until("the handshake error", || tab.uri() == guess && !view.is_loading() && tab.failed.borrow().is_some()).await;
            assert_eq!(shown(&tab).as_deref(), Some("No Secure Connection"));
            button(&tab.cover, "Try Without Encryption").unwrap().emit_clicked();
            until("the plain page", || view.title().is_some_and(|t| t == "Plain")).await;
            assert_eq!(browser.urlbar().security(), Security::Insecure);

            // Try Again loads the address that failed, not the page before it.
            browser.navigate(&dead("http", "again"));
            until("the last error", || tab.failed.borrow().is_some() && !view.is_loading()).await;
            button(&tab.cover, "Try Again").unwrap().emit_clicked();
            pause(300).await;
            until("the retry to fail", || !view.is_loading()).await;
            assert_eq!(tab.uri(), dead("http", "again"));

            // The exception outlasts a restart.
            let again = testing::app(data.path()).await;
            let browser = again.front();
            browser.navigate(&router);
            let view = browser.current_view().unwrap();
            until("the router's page again", || view.title().is_some_and(|t| t == "Router")).await;
            assert!(browser.current().unwrap().failed.borrow().is_none());
        });
    }

    #[test]
    fn certificate_faults_are_named() {
        use gio::TlsCertificateFlags as Flags;
        assert_eq!(certificate_faults(Flags::UNKNOWN_CA).len(), 1);
        let both = certificate_faults(Flags::EXPIRED | Flags::BAD_IDENTITY);
        assert_eq!(both, ["it was issued for a different site", "it has expired"]);
        assert_eq!(certificate_faults(Flags::empty()), ["it could not be checked"]);
    }
}
