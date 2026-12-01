//! The trust store for TLS clients that do not go through `net`'s reqwest client (Edge TTS's WebSocket).
//!
//! It is the platform's own store, so a proxy that intercepts TLS with a CA the system trusts (Surge, Clash in
//! MITM) is trusted here too; the bundled Mozilla roots are only a fallback when the platform store is empty.
use rustls::pki_types::CertificateDer;
use rustls::RootCertStore;
use std::sync::Arc;

/// Root certificates from the system store: the macOS Keychain, the Windows certificate store, or OpenSSL's
/// locations on Linux. On Unix, `SSL_CERT_FILE`/`SSL_CERT_DIR` replace it, as they do for curl and openssl.
pub fn root_store() -> RootCertStore {
    store_from(rustls_native_certs::load_native_certs().certs)
}

fn store_from(native: impl IntoIterator<Item = CertificateDer<'static>>) -> RootCertStore {
    let mut store = RootCertStore::empty();
    for cert in native {
        let _ = store.add(cert);
    }
    if store.is_empty() {
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    store
}

pub fn client_config() -> rustls::ClientConfig {
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("rustls default protocol versions")
        .with_root_certificates(root_store())
        .with_no_client_auth()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_store_is_not_empty() {
        assert!(!root_store().is_empty());
    }

    #[test]
    fn falls_back_to_webpki_when_the_platform_store_has_nothing() {
        let store = store_from(std::iter::empty());
        assert_eq!(store.len(), webpki_roots::TLS_SERVER_ROOTS.len());
    }
}
