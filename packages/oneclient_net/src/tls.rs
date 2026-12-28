use std::sync::{Arc, LazyLock};

use reqwest::ClientBuilder;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme};
use rustls_platform_verifier::Verifier;

static MOZILLA_VERIFIER: LazyLock<Option<Verifier>> = LazyLock::new(|| {
    let provider = CryptoProvider::get_default()?.clone();
    let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned();
    Verifier::new_with_extra_roots(roots, provider)
        .inspect_err(|error| tracing::warn!(%error, "could not load the bundled root certificates"))
        .ok()
});

fn mozilla_verifier() -> Option<&'static dyn ServerCertVerifier> {
    MOZILLA_VERIFIER
        .as_ref()
        .map(|verifier| verifier as &dyn ServerCertVerifier)
}

/// The HTTP version is set here because reqwest does not add ALPN to a
/// preconfigured TLS backend.
pub fn with_tls(builder: ClientBuilder, http1_only: bool) -> ClientBuilder {
    crate::install_crypto_provider();
    let builder = if http1_only {
        builder.http1_only()
    } else {
        builder
    };

    if cfg!(windows) {
        match fallback_config(http1_only) {
            Ok(config) => return builder.tls_backend_preconfigured(config),
            Err(error) => tracing::warn!(%error, "could not set up the root certificate fallback"),
        }
    }
    builder.tls_backend_rustls()
}

fn fallback_config(http1_only: bool) -> Result<ClientConfig, Error> {
    let provider = CryptoProvider::get_default()
        .cloned()
        .ok_or_else(|| Error::General("no crypto provider installed".into()))?;
    let verifier = FallbackVerifier {
        platform: Verifier::new(provider.clone())?,
        fallback: mozilla_verifier,
    };

    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = if http1_only {
        vec![b"http/1.1".to_vec()]
    } else {
        vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    };
    Ok(config)
}

/// Checks a chain with the system roots, and again with Mozilla's roots only
/// when the system could not build a trusted chain.
#[derive(Debug)]
struct FallbackVerifier<V> {
    platform: V,
    fallback: fn() -> Option<&'static dyn ServerCertVerifier>,
}

impl<V: ServerCertVerifier> ServerCertVerifier for FallbackVerifier<V> {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let error = match self.platform.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Err(error @ Error::InvalidCertificate(CertificateError::UnknownIssuer)) => error,
            result => return result,
        };

        let Some(fallback) = (self.fallback)() else {
            return Err(error);
        };
        fallback.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.platform.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.platform.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.platform.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use rustls::OtherError;

    use super::*;

    #[derive(Debug)]
    struct Stub(Option<CertificateError>);

    impl ServerCertVerifier for Stub {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, Error> {
            match &self.0 {
                Some(error) => Err(Error::InvalidCertificate(error.clone())),
                None => Ok(ServerCertVerified::assertion()),
            }
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            unreachable!()
        }

        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            unreachable!()
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            Vec::new()
        }
    }

    fn verify(
        platform: Option<CertificateError>,
        fallback: fn() -> Option<&'static dyn ServerCertVerifier>,
    ) -> Result<(), Error> {
        FallbackVerifier {
            platform: Stub(platform),
            fallback,
        }
        .verify_server_cert(
            &CertificateDer::from(Vec::new()),
            &[],
            &ServerName::try_from("example.com").unwrap(),
            &[],
            UnixTime::now(),
        )
        .map(|_| ())
    }

    #[test]
    fn unknown_issuer_is_checked_again() {
        assert!(verify(Some(CertificateError::UnknownIssuer), || Some(&Stub(None))).is_ok());
        assert_eq!(
            verify(Some(CertificateError::UnknownIssuer), || Some(&Stub(Some(
                CertificateError::Expired
            )))),
            Err(Error::InvalidCertificate(CertificateError::Expired))
        );
    }

    #[test]
    fn missing_fallback_keeps_the_first_error() {
        assert_eq!(
            verify(Some(CertificateError::UnknownIssuer), || None),
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
        );
    }

    #[test]
    fn other_results_never_load_the_fallback() {
        assert!(verify(None, || panic!("fallback used")).is_ok());
        for error in [
            CertificateError::NotValidForName,
            CertificateError::Revoked,
            CertificateError::Expired,
            CertificateError::BadSignature,
        ] {
            assert_eq!(
                verify(Some(error.clone()), || panic!("fallback used")),
                Err(Error::InvalidCertificate(error))
            );
        }
        let other = CertificateError::Other(OtherError(Arc::new(std::fmt::Error)));
        assert!(verify(Some(other), || panic!("fallback used")).is_err());
    }

    #[test]
    fn clients_build_with_the_fallback() {
        crate::install_crypto_provider();
        assert!(mozilla_verifier().is_some());
        for http1_only in [false, true] {
            ClientBuilder::new()
                .tls_backend_preconfigured(fallback_config(http1_only).unwrap())
                .build()
                .unwrap();
        }
    }
}
