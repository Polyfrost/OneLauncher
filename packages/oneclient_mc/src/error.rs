use oneclient_common::domain::GameLoader;
use oneclient_net::NetworkFailure;
use thiserror::Error;

pub type McResult<T> = Result<T, McError>;

#[derive(Debug, Error)]
pub enum McError {
    #[error("no client download exists for version {0}")]
    NoClientDownload(String),

    #[error("failed to resolve library artifact path for {0}")]
    LibraryPath(String),

    #[error(
        "library {library} is missing from the install; the game cannot start without it (expected at {path})"
    )]
    MissingLibrary { library: String, path: String },

    #[error("invalid game version {0}")]
    InvalidVersion(String),

    #[error("failed to fetch metadata")]
    FetchError,

    #[error("loader {0} does not use a modded manifest")]
    NotModdedManifest(GameLoader),

    #[error("loader {0} does not use a vanilla manifest")]
    NotVanillaManifest(GameLoader),

    #[error("no matching loader found")]
    NoMatchingLoader,

    #[error("requested loader version '{requested}' was not found")]
    RequestedLoaderVersionNotFound { requested: String },

    #[error("{loader} has no build for Minecraft {version}")]
    NoMatchingVersion { loader: GameLoader, version: String },

    #[error(
        "{version} ships no native libraries for {platform}; this platform is not supported \
		 by this version"
    )]
    NoNativesForPlatform { version: String, platform: String },

    #[error("{}", assets_unavailable_message(*.failed, *.network))]
    AssetsUnavailable {
        failed: usize,
        network: Option<NetworkFailure>,
    },

    #[error("cancelled: {failed} file(s) could not be downloaded")]
    IncompleteInstallCancelled { failed: usize },

    /// A Mojang response was well-formed JSON but not what the API documents
    #[error("minecraft: {0}")]
    Minecraft(String),

    #[error("minecraft returned HTTP {status}: {body}")]
    MinecraftStatus { status: u16, body: String },

    #[error("failed to parse metadata: {0}")]
    ParseError(#[from] serde_json::Error),

    #[error(transparent)]
    Request(#[from] oneclient_net::RequestError),

    #[error(transparent)]
    Io(#[from] polyio::IOError),

    #[error(transparent)]
    StdIo(#[from] std::io::Error),

    #[error(transparent)]
    Paths(#[from] oneclient_common::PathsError),

    #[error("Invalid URL: {0}")]
    Url(#[from] url::ParseError),
}

fn assets_unavailable_message(failed: usize, network: Option<NetworkFailure>) -> String {
    let guidance = network.map_or(
        "Check your internet connection and try again.",
        NetworkFailure::user_message,
    );
    format!(
        "{failed} Minecraft game asset{} could not be downloaded, so the game was not started: \
         without {} it loads to a black screen. {guidance}",
        if failed == 1 { "" } else { "s" },
        if failed == 1 { "it" } else { "them" },
    )
}

impl McError {
    #[must_use]
    pub fn network_failure(&self) -> Option<NetworkFailure> {
        match self {
            Self::Request(source) => source.network_failure(),
            Self::AssetsUnavailable { network, .. } => *network,
            _ => None,
        }
    }

    /// Environment fault rather than a launcher bug drives Sentry policy upstream
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Request(source) => source.is_transient(),
            Self::AssetsUnavailable { network, .. } => network.is_some(),
            Self::Io(polyio::IOError::IOError(source))
            | Self::Io(polyio::IOError::PathIOError { source, .. })
            | Self::StdIo(source) => {
                use std::io::ErrorKind;
                matches!(
                    source.kind(),
                    ErrorKind::ConnectionRefused
                        | ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::NotConnected
                        | ErrorKind::TimedOut
                )
            }
            _ => false,
        }
    }

    #[must_use]
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::MinecraftStatus { status, .. }
            | Self::Request(oneclient_net::RequestError::HttpStatus { status, .. }) => {
                Some(*status)
            }
            _ => None,
        }
    }
}
