//! Certificates the user takes for a site's although nobody vouches for them. WebKit is told the
//! one certificate for each such site (our patch `0045`); it goes on checking every other one the
//! site shows, and nothing is ever switched off. With a build of WebKit without the patch there is
//! no such thing, and no way past the error.
use super::*;

fn tell(store: Ref, host: &str, certificate: Option<&[u8]>) {
    let Some(accept) = newer().accept_certificate else { return };
    let (bytes, size) = certificate.map_or((null(), 0), |certificate| (certificate.as_ptr(), certificate.len()));
    // SAFETY: a data store and a text that are alive, and as many bytes as are said, which WebKit copies.
    unsafe { accept(store, string(host).0, bytes, size) };
}

impl Engine {
    /// Whether this build of WebKit can be told of such certificates.
    pub fn accepts_certificates() -> bool {
        newer().accept_certificate.is_some()
    }

    /// Takes a certificate, in DER, for that of a host from now on; none takes it away again. For
    /// the ordinary tabs and those of containers, or for the private ones alone, which forget it
    /// with all else when the last private window has closed.
    pub fn accept_certificate(&self, private: bool, host: &str, certificate: Option<&[u8]>) {
        if private {
            if let Some(configuration) = &*self.private.borrow() {
                tell(wk!(WKPageConfigurationGetWebsiteDataStore(configuration.0)), host, certificate);
            }
            return;
        }
        match certificate {
            Some(certificate) => drop(self.accepted.borrow_mut().insert(host.into(), certificate.into())),
            None => drop(self.accepted.borrow_mut().remove(host)),
        }
        tell(self.store.0, host, certificate);
        self.containers.each_store(|store| tell(store, host, certificate));
    }

    /// Says all of them once more: WebKit's process for the network may have ended and begun anew.
    pub fn accept_certificates_again(&self) {
        let accepted = self.accepted.borrow().clone();
        for (host, certificate) in &accepted {
            tell(self.store.0, host, Some(certificate));
            self.containers.each_store(|store| tell(store, host, Some(certificate)));
        }
    }

    /// A container that is first used now takes them as the ordinary tabs do.
    pub(super) fn tell_of_certificates(&self, store: Ref) {
        self.accepted.borrow().iter().for_each(|(host, certificate)| tell(store, host, Some(certificate)));
    }
}
