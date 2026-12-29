//! Why a page did not load, in the words both versions tell the user, and what is said of a
//! certificate nobody vouches for.
use base64::Engine;
use sha2::{Digest, Sha256};

/// Why a page did not load, as far as it changes what the user is told.
#[derive(Debug, PartialEq)]
pub enum Problem {
    Offline,
    UnknownHost,
    Refused,
    TimedOut,
    /// The server answered, but not in a way that makes an encrypted connection.
    Handshake,
    Other(String),
}

impl Problem {
    /// Icon, heading and explanation. `site` is the host, or the address where there is none.
    pub fn words(&self, site: &str) -> (&'static str, &'static str, String) {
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

    /// What curl, which loads pages on Windows, calls it. `online` is whether there is a network at all.
    pub fn of_curl(code: i32, message: &str, online: bool) -> Self {
        match code {
            // Without a network no name can be looked up, whatever was typed.
            5 | 6 if online => Self::UnknownHost,
            5 | 6 => Self::Offline,
            7 if !online => Self::Offline,
            7 => Self::Refused,
            28 => Self::TimedOut,
            35 => Self::Handshake,
            _ => Self::Other(message.into()),
        }
    }
}

/// What can be wrong with a certificate, in words, most serious first.
pub const REVOKED: &str = "it was revoked by its issuer";
pub const OTHER_SITE: &str = "it was issued for a different site";
pub const EXPIRED: &str = "it has expired";
pub const NOT_YET: &str = "it is not valid yet";
pub const WEAK: &str = "it uses encryption that is too weak";
pub const UNKNOWN_ISSUER: &str = "it is signed by itself or by an authority this computer does not know";
pub const UNCHECKED: &str = "it could not be checked";

/// What OpenSSL, which checks certificates on Windows, found wrong: one of its `X509_V_ERR` numbers.
/// With none the certificate itself held up, and what is left to be wrong is the name it is for.
pub fn openssl_fault(code: i32) -> &'static str {
    match code {
        23 => REVOKED,
        0 | 62 => OTHER_SITE,
        10 => EXPIRED,
        9 => NOT_YET,
        66..=68 => WEAK,
        2 | 18..=21 => UNKNOWN_ISSUER,
        _ => UNCHECKED,
    }
}

/// What the user is told about a site whose certificate was not accepted. `may_continue` is whether
/// the browser offers to load it all the same.
pub fn certificate_warning(site: &str, faults: &[&str], may_continue: bool) -> String {
    let advice = if may_continue {
        "Anywhere else it can mean that someone is listening in, so do not continue if you did not expect this."
    } else {
        "Anywhere else it can mean that someone is listening in. This version of the browser makes no exception for such a site."
    };
    format!(
        "{site} did not prove who it is: {}.\n\nThat is normal for a router or another device on your own network. {advice}",
        faults.join(", and ")
    )
}

/// `AB:CD:…` of a certificate in DER, as other browsers and `openssl x509 -fingerprint -sha256` show it.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|byte| format!("{byte:02X}")).collect::<Vec<_>>().join(":")
}

/// The first certificate of a PEM text, in DER.
pub fn der_of_pem(pem: &str) -> Option<Vec<u8>> {
    let body = pem.split_once("-----BEGIN CERTIFICATE-----")?.1.split_once("-----END CERTIFICATE-----")?.0;
    let letters: String = body.chars().filter(|letter| !letter.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(letters).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_curl_reports_is_told_apart() {
        assert_eq!(Problem::of_curl(6, "x", true), Problem::UnknownHost);
        assert_eq!(Problem::of_curl(6, "x", false), Problem::Offline, "without a network every name is unknown");
        assert_eq!(Problem::of_curl(7, "x", true), Problem::Refused);
        assert_eq!(Problem::of_curl(7, "x", false), Problem::Offline);
        assert_eq!(Problem::of_curl(28, "x", true), Problem::TimedOut);
        assert_eq!(Problem::of_curl(35, "x", true), Problem::Handshake);
        assert_eq!(Problem::of_curl(52, "nothing came", true), Problem::Other("nothing came".into()));
        assert!(Problem::UnknownHost.words("exmaple.com").2.contains("exmaple.com"));
    }

    #[test]
    fn a_certificate_is_read_and_its_faults_are_named() {
        let pem = include_str!("../../src/browser/test-certificate.pem");
        let der = der_of_pem(pem).expect("the test's certificate is one");
        assert_eq!(der[0], 0x30, "a sequence, as every certificate is");
        let print = fingerprint(&der);
        assert_eq!((print.len(), print.matches(':').count()), (95, 31), "{print}");
        assert_eq!(der_of_pem("no certificate"), None);
        assert_eq!(der_of_pem("-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----"), None);
        assert_eq!(openssl_fault(18), UNKNOWN_ISSUER);
        assert_eq!(openssl_fault(10), EXPIRED);
        assert_eq!(openssl_fault(0), OTHER_SITE);
        assert_eq!(openssl_fault(999), UNCHECKED);
        let warning = certificate_warning("router.test", &[OTHER_SITE, EXPIRED], true);
        assert!(warning.starts_with("router.test did not prove who it is: it was issued for a different site, and it has expired.\n\n"), "{warning}");
        assert!(warning.ends_with("do not continue if you did not expect this."));
        assert!(certificate_warning("router.test", &[EXPIRED], false).ends_with("makes no exception for such a site."));
    }
}
