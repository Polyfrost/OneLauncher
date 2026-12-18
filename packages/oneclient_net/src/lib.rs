mod cache;
mod config;
mod download;
mod error;
mod request;
mod response;
mod service;

pub mod status;

pub use cache::{EtagPolicy, Fetched, commit_etag, fetch_cached};
pub use config::NetConfig;
pub use download::{
    download_verified, download_verified_with_headers, fetch_verified, matches_on_disk,
};
pub use error::{NetworkFailure, RequestError, classify_network_failure, error_chain};
pub use request::*;
pub use response::*;
pub use service::RequestClient;

pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub fn with_fallback_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    if cfg!(windows) {
        builder.tls_certs_merge(fallback_roots())
    } else {
        builder
    }
}

fn fallback_roots() -> Vec<reqwest::Certificate> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .filter_map(|der| reqwest::Certificate::from_der(der).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_roots_parse_every_bundled_root() {
        assert_eq!(
            fallback_roots().len(),
            webpki_root_certs::TLS_SERVER_ROOT_CERTS.len()
        );
    }

    #[test]
    fn client_builds_with_fallback_roots() {
        install_crypto_provider();
        with_fallback_roots(reqwest::Client::builder().tls_backend_rustls())
            .tls_certs_merge(fallback_roots())
            .build()
            .expect("client with fallback roots");
    }
}
