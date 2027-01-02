mod cache;
mod config;
mod download;
mod error;
mod request;
mod response;
mod resume;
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
pub use service::{RequestClient, ResumableResponse};

pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
