//! Additional CA certificates for HTTP requests made by the CLI and hub.
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use std::{io, sync::LazyLock};
use ureq::tls::{Certificate, RootCerts, TlsConfig};

static EXTRA: LazyLock<Vec<CertificateDer<'static>>> = LazyLock::new(|| {
    let Some(path) = std::env::var_os("NODE_EXTRA_CA_CERTS").filter(|p| !p.is_empty()) else {
        return vec![];
    };
    let Ok(certs) = CertificateDer::pem_file_iter(path) else {
        return vec![];
    };
    let mut store = RootCertStore::empty();
    certs
        .flatten()
        .filter(|cert| store.add(cert.clone()).is_ok())
        .collect()
});

pub(super) fn service_tls() -> TlsConfig {
    static CONFIG: LazyLock<TlsConfig> = LazyLock::new(|| {
        if EXTRA.is_empty() {
            return TlsConfig::default();
        }
        // ureq accepts a replacement list of DER certificates. Only include
        // public roots whose DER carries the exact WebPKI trust constraints.
        // In particular, never turn a domain-limited CA into a global one.
        let public = webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .filter(|cert| {
                let mut store = RootCertStore::empty();
                store.add((*cert).clone()).is_ok()
                    && webpki_roots::TLS_SERVER_ROOTS.contains(&store.roots[0])
            });
        let roots = public
            .chain(EXTRA.iter())
            .map(|cert| Certificate::from_der(cert.as_ref()));
        TlsConfig::builder()
            .root_certs(RootCerts::from(roots))
            .build()
    });
    CONFIG.clone()
}

pub(crate) fn hyper_tls() -> io::Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    roots.add_parsable_certificates(EXTRA.iter().cloned());
    Ok(
        ClientConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

#[test]
fn updater_uses_bundled_roots() {
    let agent = super::update_agent(std::time::Duration::from_secs(10));
    let tls = agent.config().tls_config();
    assert!(matches!(tls.root_certs(), RootCerts::WebPki));
    assert!(!tls.disable_verification());
}

#[test]
fn service_trust_preserves_public_root_constraints() {
    let config = service_tls();
    assert!(!config.disable_verification());
    if EXTRA.is_empty() {
        assert!(matches!(config.root_certs(), RootCerts::WebPki));
        return;
    }
    let RootCerts::Specific(certs) = config.root_certs() else {
        panic!("missing service trust bundle");
    };
    let mut store = RootCertStore::empty();
    for cert in &certs[..certs.len() - EXTRA.len()] {
        store.add(CertificateDer::from(cert.der())).unwrap();
    }
    assert!(store.roots.iter().all(|r| webpki_roots::TLS_SERVER_ROOTS.contains(r)));
    for root in webpki_roots::TLS_SERVER_ROOTS {
        if root.name_constraints.is_none() {
            assert!(store.roots.contains(root));
        }
    }
}
