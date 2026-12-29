//! What a tab shows in place of a page that could not be loaded, with the words of the Linux
//! version. These are widgets of the browser, not pages: nothing a site sends can draw one, press
//! its buttons or change its words.
//!
//! A site whose certificate nobody vouches for is explained here, but there is no way past it.
//! WebKit's Windows port would take "continue" to mean: ask again and do not look at the
//! certificate. Whoever answers that second time would be believed, so an exception could not be
//! kept to the one certificate the user has seen.
use crate::address;
use crate::browser::Browser;
use crate::tab::Tab;
use crate::webkit::Unverified;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use r3dbrowser_core::failures::{self, Problem};
use std::ffi::c_void;
use std::rc::Rc;
use windows_sys::Win32::Security::Cryptography::{
    CERT_NAME_ISSUER_FLAG, CERT_NAME_RDN_TYPE, CERT_X500_NAME_STR, CertCreateCertificateContext, CertFreeCertificateContext, CertGetNameStringW,
    X509_ASN_ENCODING,
};

fn pill(label: &str, suggested: bool) -> gtk::Button {
    let button = gtk::Button::builder().label(label).css_classes(["pill"]).build();
    if suggested {
        button.add_css_class("suggested-action");
    }
    button
}

/// Loads the address of a tab once more.
pub fn retry(tab: &Rc<Tab>) -> gtk::Button {
    let retry = pill("Try Again", true);
    retry.set_halign(gtk::Align::Center);
    retry.connect_clicked(clone!(
        #[weak]
        tab,
        move |_| {
            let uri = tab.uri();
            tab.load(&uri);
        }
    ));
    retry
}

/// The address `uri` if it was made of `typed` by putting "https://" before it, which was a guess.
pub fn guessed(typed: &str, uri: &str) -> String {
    let guessed = !typed.trim().to_lowercase().starts_with("https://") && uri.starts_with("https://");
    if guessed { uri.into() } else { String::new() }
}

/// Leaves the error: back to the page the tab still holds, or to a blank tab.
fn back_button(browser: &Rc<Browser>, tab: &Rc<Tab>, suggested: bool) -> gtk::Button {
    let button = pill("Go Back", suggested);
    button.connect_clicked(clone!(
        #[weak]
        browser,
        #[weak]
        tab,
        move |_| {
            if !tab.clear_failure() {
                browser.open("", true);
                browser.close_page(tab.page());
            }
        }
    ));
    button
}

/// The page at `uri` failed to load: says why in its tab, and offers what may help.
pub fn show(browser: &Rc<Browser>, tab: &Rc<Tab>, uri: &str, code: i32, why: &str) {
    let host = address::host(uri);
    let site = Some(host.clone()).filter(|host| !host.is_empty()).unwrap_or_else(|| uri.into());
    if let Some(found) = tab.refused.take().filter(|found| found.host.eq_ignore_ascii_case(&host)) {
        return certificate(browser, tab, &site, &found);
    }
    let problem = Problem::of_curl(code, why, gio::NetworkMonitor::default().is_network_available());
    let (icon, title, body) = problem.words(&site);
    let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
    buttons.append(&retry(tab));
    // An address typed without "https://" was a guess; the site may only speak plain HTTP.
    let guessed = !uri.is_empty() && tab.guessed.borrow().trim_end_matches('/') == uri.trim_end_matches('/');
    let reachable = !matches!(problem, Problem::Offline | Problem::UnknownHost);
    let plain = uri.strip_prefix("https://").filter(|_| guessed && reachable);
    if let Some(rest) = plain.filter(|_| !browser.settings.borrow().https_only) {
        let plain = format!("http://{rest}");
        let button = pill("Try Without Encryption", false);
        button.set_tooltip_text(Some(&plain));
        button.connect_clicked(clone!(
            #[weak]
            tab,
            move |_| tab.load(&plain)
        ));
        buttons.append(&button);
    }
    if tab.view().is_some_and(|view| !view.shown().is_empty()) {
        buttons.append(&back_button(browser, tab, false));
    }
    tab.show_failure(icon, title, &body, &buttons);
}

/// What Windows reads out of a certificate: whom it was issued to and by, and until when it holds.
fn details(der: &[u8]) -> Option<(String, String, String)> {
    // SAFETY: the bytes are there for the call, which copies them. What it gives is freed below.
    let context = unsafe { CertCreateCertificateContext(X509_ASN_ENCODING, der.as_ptr(), der.len() as u32) };
    if context.is_null() {
        return None;
    }
    let name = |flags: u32| {
        let how: u32 = CERT_X500_NAME_STR;
        let mut text = [0u16; 512];
        // SAFETY: a place for as many letters as it is told, and a number that outlives the call.
        let length = unsafe { CertGetNameStringW(context, CERT_NAME_RDN_TYPE, flags, (&raw const how).cast::<c_void>(), text.as_mut_ptr(), text.len() as u32) };
        String::from_utf16_lossy(&text[..(length as usize).saturating_sub(1)])
    };
    let (subject, issuer) = (name(0), name(CERT_NAME_ISSUER_FLAG));
    // SAFETY: a certificate that was read has this, for as long as it is not freed.
    let until = unsafe { (*(*context).pCertInfo).NotAfter };
    // In steps of a ten millionth of a second since 1601, of which 1970 is 11,644,473,600 seconds.
    let seconds = ((u64::from(until.dwHighDateTime) << 32 | u64::from(until.dwLowDateTime)) / 10_000_000) as i64 - 11_644_473_600;
    let until = glib::DateTime::from_unix_utc(seconds).and_then(|time| time.format("%e %B %Y")).map(|text| text.trim().to_string()).unwrap_or_default();
    // SAFETY: made above, and not used after this.
    unsafe { CertFreeCertificateContext(context) };
    Some((subject, issuer, until))
}

/// The site's certificate was not accepted.
fn certificate(browser: &Rc<Browser>, tab: &Rc<Tab>, site: &str, found: &Unverified) {
    let body = failures::certificate_warning(site, &[failures::openssl_fault(found.fault)], false);
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
    let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
    buttons.append(&back_button(browser, tab, true));
    buttons.append(&retry(tab));
    content.append(&buttons);
    if let Some(der) = found.chain.first().and_then(|pem| failures::der_of_pem(pem)) {
        let group = adw::PreferencesGroup::new();
        let row = |title: &str, value: &str| {
            let row = adw::ActionRow::builder().title(title).subtitle(value).subtitle_selectable(true).use_markup(false).build();
            row.add_css_class("property");
            row
        };
        let expander = adw::ExpanderRow::builder().title("Certificate").build();
        if let Some((subject, issuer, until)) = details(&der) {
            expander.add_row(&row("Issued to", &subject));
            expander.add_row(&row("Issued by", &issuer));
            if !until.is_empty() {
                expander.add_row(&row("Valid until", &until));
            }
        }
        expander.add_row(&row("SHA-256 fingerprint", &failures::fingerprint(&der)));
        group.add(&expander);
        content.append(&adw::Clamp::builder().maximum_size(560).child(&group).build());
    }
    tab.show_failure("channel-insecure-symbolic", "Certificate Not Trusted", &body, &content);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_address_made_by_guessing_is_one() {
        assert_eq!(guessed("example.com", "https://example.com/"), "https://example.com/");
        assert_eq!(guessed(" HTTPS://example.com", "HTTPS://example.com"), "");
        assert_eq!(guessed("http://example.com", "http://example.com"), "");
        assert_eq!(guessed("ducks", "https://search.test/?q=ducks"), "https://search.test/?q=ducks", "a search is no site that failed");
    }

    #[test]
    fn windows_reads_a_certificate() {
        let der = failures::der_of_pem(include_str!("../../src/browser/test-certificate.pem")).unwrap();
        let (subject, issuer, until) = details(&der).expect("Windows reads it");
        assert_eq!((subject.as_str(), issuer.as_str()), ("CN=R3DBrowser test", "CN=R3DBrowser test"));
        assert!(until.ends_with(" 2126"), "{until}");
        assert_eq!(details(b"no certificate"), None);
    }
}
