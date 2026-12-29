use std::cell::Cell;
use std::sync::Arc;

use impasto::network::{OpenWireTlsConnector, crypto_provider, root_cert_store};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::{
    HttpError,
    options::{Pins, error},
};

pub(super) const MISMATCH: &str = "HTTP certificate pin mismatch";

#[derive(Debug)]
struct PinMismatchError;

impl std::fmt::Display for PinMismatchError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(MISMATCH)
    }
}

impl std::error::Error for PinMismatchError {}

fn is_rustls_pin_mismatch(err: &(dyn std::error::Error + 'static)) -> bool {
    matches!(
        err.downcast_ref::<rustls::Error>(),
        Some(rustls::Error::InvalidCertificate(CertificateError::Other(other)))
            if other.0.is::<PinMismatchError>()
    )
}

pub(super) fn is_pin_mismatch(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = current {
        if is_rustls_pin_mismatch(err) {
            return true;
        }
        if let Some(io_err) = err.downcast_ref::<std::io::Error>()
            && let Some(inner) = io_err.get_ref()
            && is_rustls_pin_mismatch(inner)
        {
            return true;
        }
        current = err.source();
    }
    false
}

fn pin_mismatch_tls_error() -> rustls::Error {
    rustls::Error::InvalidCertificate(CertificateError::Other(rustls::OtherError(Arc::new(
        PinMismatchError,
    ))))
}

#[derive(Debug)]
struct PinVerifier {
    roots: Arc<RootCertStore>,
    provider: Arc<rustls::crypto::CryptoProvider>,
    pins: Arc<Pins>,
}

pub(super) fn connector(pins: Arc<Pins>) -> Result<OpenWireTlsConnector, HttpError> {
    connector_with_roots(root_cert_store(), pins)
}

pub(super) fn connector_with_roots(
    roots: Arc<RootCertStore>,
    pins: Arc<Pins>,
) -> Result<OpenWireTlsConnector, HttpError> {
    let provider = crypto_provider();
    let config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| error("network", "TLS protocol configuration is unavailable"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinVerifier {
            roots,
            provider,
            pins,
        }))
        .with_no_client_auth();
    // Pinned clients must not coalesce HTTP/2 connections across different hostnames because
    // pinning is evaluated during the TLS handshake for the initial connection host.
    Ok(OpenWireTlsConnector::from_config(config, false))
}

type PathCheck<'a> = &'a dyn Fn(&webpki::VerifiedPath<'_>) -> Result<(), webpki::Error>;

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server: &ServerName<'_>,
        _ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let end_entity = webpki::EndEntityCert::try_from(leaf).map_err(map_webpki_error)?;
        let host = server.to_str();
        let pin_required = self.pins.required(&host);
        let saw_valid_path = Cell::new(false);

        let check_path = |path: &webpki::VerifiedPath<'_>| -> Result<(), webpki::Error> {
            saw_valid_path.set(true);
            if path_matches_pin(&self.pins, &host, path) {
                Ok(())
            } else {
                Err(webpki::Error::ExtensionValueInvalid)
            }
        };
        let verify_path_cb: Option<PathCheck<'_>> = pin_required.then_some(&check_path as _);

        let path_result = end_entity.verify_for_usage(
            self.provider.signature_verification_algorithms.all,
            &self.roots.roots,
            intermediates,
            now,
            webpki::KeyUsage::server_auth(),
            None,
            verify_path_cb,
        );

        match path_result {
            Ok(_) => {
                end_entity
                    .verify_is_valid_for_subject_name(server)
                    .map_err(map_webpki_error)?;
                Ok(ServerCertVerified::assertion())
            }
            Err(_) if pin_required && saw_valid_path.get() => {
                // Report hostname mismatch rather than pin mismatch if the certificate is not valid
                // for the requested server name.
                end_entity
                    .verify_is_valid_for_subject_name(server)
                    .map_err(map_webpki_error)?;
                Err(pin_mismatch_tls_error())
            }
            Err(error) => Err(map_webpki_error(error)),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn path_matches_pin(pins: &Pins, host: &str, path: &webpki::VerifiedPath<'_>) -> bool {
    let leaf_spki = path.end_entity().subject_public_key_info();
    let intermediate_spkis: Vec<_> = path
        .intermediate_certificates()
        .map(webpki::Cert::subject_public_key_info)
        .collect();
    let anchor_spki = wrap_der_sequence(path.anchor().subject_public_key_info.as_ref());

    pins.verify_spki_ders(
        host,
        std::iter::once(leaf_spki.as_ref())
            .chain(intermediate_spkis.iter().map(AsRef::as_ref))
            .chain(std::iter::once(anchor_spki.as_slice())),
    )
}

/// Wraps DER SEQUENCE contents (such as `TrustAnchor::subject_public_key_info`) with the outer
/// ASN.1 `SEQUENCE` tag (`0x30`) and DER length encoding so the bytes match full X.509 SPKI DER.
pub(super) fn wrap_der_sequence(contents: &[u8]) -> Vec<u8> {
    let len = contents.len();
    let mut der = Vec::with_capacity(1 + 5 + len);
    der.push(0x30);
    if let Ok(short) = u8::try_from(len)
        && short < 0x80
    {
        der.push(short);
    } else {
        let len_bytes = len.to_be_bytes();
        let first_non_zero = len_bytes
            .iter()
            .position(|&byte| byte != 0)
            .unwrap_or(len_bytes.len() - 1);
        let slice = &len_bytes[first_non_zero..];
        let count = u8::try_from(slice.len()).unwrap_or(0);
        der.push(0x80 | count);
        der.extend_from_slice(slice);
    }
    der.extend_from_slice(contents);
    der
}

fn map_webpki_error(error: webpki::Error) -> rustls::Error {
    let cert_error = match error {
        webpki::Error::UnknownIssuer => CertificateError::UnknownIssuer,
        webpki::Error::CertExpired { .. } => CertificateError::Expired,
        webpki::Error::CertNotValidYet { .. } => CertificateError::NotValidYet,
        webpki::Error::CertNotValidForName(_) => CertificateError::NotValidForName,
        webpki::Error::InvalidSignatureForPublicKey => CertificateError::BadSignature,
        webpki::Error::BadDer | webpki::Error::BadDerTime => CertificateError::BadEncoding,
        other => CertificateError::Other(rustls::OtherError(Arc::new(other))),
    };
    rustls::Error::InvalidCertificate(cert_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::test_pki;

    fn test_time() -> UnixTime {
        // 2026-12-29T00:00:00Z
        UnixTime::since_unix_epoch(std::time::Duration::from_secs(1_798_502_400))
    }

    fn roots_from(certs: &[&test_pki::TestCert]) -> Arc<RootCertStore> {
        let mut store = RootCertStore::empty();
        for cert in certs {
            store
                .add(cert.cert_der.clone())
                .unwrap_or_else(|e| panic!("add root cert: {e}"));
        }
        Arc::new(store)
    }

    fn make_verifier(roots: Arc<RootCertStore>, pin_list: Vec<(&str, Vec<String>)>) -> PinVerifier {
        let pins = Pins::new(
            pin_list
                .into_iter()
                .map(|(h, v)| (h.to_owned(), v))
                .collect(),
        )
        .unwrap_or_else(|e| panic!("valid pins: {}", e.message));
        PinVerifier {
            roots,
            provider: crypto_provider(),
            pins: Arc::new(pins),
        }
    }

    #[test]
    fn verified_path_accepts_leaf_intermediate_and_root_pins() {
        let root = test_pki::generate_ca("Test Root CA", 1);
        let interm = test_pki::generate_intermediate("Test Interm CA", &root, 2);
        let leaf = test_pki::generate_leaf("example.test", &interm, 3, &["example.test"], &[]);
        let roots = roots_from(&[&root]);
        let server = ServerName::try_from("example.test").unwrap_or_else(|e| panic!("{e}"));

        // Verify wrap_der_sequence matches the full X.509 SPKI DER of the TrustAnchor.
        let anchor_spki = wrap_der_sequence(roots.roots[0].subject_public_key_info.as_ref());
        assert_eq!(anchor_spki, root.spki_der);

        for pin in [leaf.spki_pin(), interm.spki_pin(), root.spki_pin()] {
            let verifier = make_verifier(Arc::clone(&roots), vec![("example.test", vec![pin])]);
            let res = verifier.verify_server_cert(
                &leaf.cert_der,
                std::slice::from_ref(&interm.cert_der),
                &server,
                &[],
                test_time(),
            );
            assert!(res.is_ok(), "pin in verified path must pass: {res:?}");
        }
    }

    #[test]
    fn decoy_pinned_certificate_outside_verified_path_is_rejected() {
        let root = test_pki::generate_ca("Real Root CA", 10);
        let interm = test_pki::generate_intermediate("Real Interm CA", &root, 11);
        let leaf = test_pki::generate_leaf("pinned.test", &interm, 12, &["pinned.test"], &[]);
        // Unrelated certificate whose SPKI is pinned, appended by an attacker to the wire chain.
        let decoy_root = test_pki::generate_ca("Decoy Root CA", 99);
        let decoy = test_pki::generate_leaf("other.test", &decoy_root, 100, &["other.test"], &[]);

        let roots = roots_from(&[&root]);
        let verifier = make_verifier(roots, vec![("pinned.test", vec![decoy.spki_pin()])]);
        let server = ServerName::try_from("pinned.test").unwrap_or_else(|e| panic!("{e}"));

        let wire_intermediates = [interm.cert_der.clone(), decoy.cert_der.clone()];
        let err = verifier
            .verify_server_cert(
                &leaf.cert_der,
                &wire_intermediates,
                &server,
                &[],
                test_time(),
            )
            .err()
            .unwrap_or_else(|| panic!("decoy pinned cert must not bypass VerifiedPath pinning"));
        assert!(
            is_pin_mismatch(&err),
            "expected pin mismatch error, got: {err:?}"
        );
    }

    #[test]
    fn cross_signed_ca_backtracks_to_pinned_verified_path() {
        let root_a = test_pki::generate_ca("Cross Root A", 20);
        let root_b = test_pki::generate_ca("Cross Root B", 21);
        let interm_a = test_pki::generate_intermediate("Shared Interm", &root_a, 22);
        let interm_b = test_pki::TestCert::cross_sign_intermediate(&interm_a, &root_b, 23);
        let leaf = test_pki::generate_leaf("cross.test", &interm_a, 24, &["cross.test"], &[]);

        let roots = roots_from(&[&root_a, &root_b]);
        let verifier = make_verifier(roots, vec![("cross.test", vec![root_b.spki_pin()])]);
        let server = ServerName::try_from("cross.test").unwrap_or_else(|e| panic!("{e}"));

        let intermediates = [interm_a.cert_der, interm_b.cert_der];
        let res =
            verifier.verify_server_cert(&leaf.cert_der, &intermediates, &server, &[], test_time());
        assert!(
            res.is_ok(),
            "verifier must backtrack from Root A to pinned Root B path: {res:?}"
        );
    }

    #[test]
    fn hostname_mismatch_expired_and_untrusted_report_certificate_errors() {
        let root = test_pki::generate_ca("Test Root", 30);
        let untrusted = test_pki::generate_ca("Untrusted Root", 31);
        let leaf = test_pki::generate_leaf("good.test", &root, 32, &["good.test"], &[]);
        let expired = test_pki::generate_leaf_with_validity(
            "good.test",
            &root,
            33,
            &["good.test"],
            &[],
            "200101000000Z",
            "210101000000Z",
        );
        let self_signed = test_pki::generate_leaf("good.test", &untrusted, 34, &["good.test"], &[]);

        let roots = roots_from(&[&root]);
        let verifier = make_verifier(
            roots,
            vec![
                ("good.test", vec![root.spki_pin()]),
                ("wrong.test", vec![untrusted.spki_pin()]),
            ],
        );

        let wrong_name = ServerName::try_from("wrong.test").unwrap_or_else(|e| panic!("{e}"));
        let err = verifier
            .verify_server_cert(&leaf.cert_der, &[], &wrong_name, &[], test_time())
            .err()
            .unwrap_or_else(|| panic!("wrong hostname must fail"));
        assert!(
            matches!(
                err,
                rustls::Error::InvalidCertificate(CertificateError::NotValidForName)
            ),
            "expected NotValidForName, got: {err:?}"
        );

        let good_name = ServerName::try_from("good.test").unwrap_or_else(|e| panic!("{e}"));
        let err = verifier
            .verify_server_cert(&expired.cert_der, &[], &good_name, &[], test_time())
            .err()
            .unwrap_or_else(|| panic!("expired cert must fail"));
        assert!(
            matches!(
                err,
                rustls::Error::InvalidCertificate(CertificateError::Expired)
            ),
            "expected Expired, got: {err:?}"
        );

        let err = verifier
            .verify_server_cert(&self_signed.cert_der, &[], &good_name, &[], test_time())
            .err()
            .unwrap_or_else(|| panic!("untrusted issuer must fail"));
        assert!(
            matches!(
                err,
                rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)
            ),
            "expected UnknownIssuer, got: {err:?}"
        );
    }
}
