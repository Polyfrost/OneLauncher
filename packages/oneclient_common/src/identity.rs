use std::sync::OnceLock;

/// What tells two launchers built on these crates apart on one machine
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub name: &'static str,
    pub version: &'static str,
    /// Folder inside the Polyfrost one, also part of the Windows pipe name
    pub folder: &'static str,
    pub scheme: &'static str,
    /// File name of the app binary without an extension, also its Linux icon name
    pub binary: &'static str,
    /// What the command line program is called
    pub cli: &'static str,
    pub default_theme: &'static str,
    /// The release feed only carries OneClient builds
    pub self_updates: bool,
    /// Creates a cluster for every version in the OneClient catalog
    pub provisions_clusters: bool,
}

pub const ONECLIENT: Identity = Identity {
    name: "OneClient",
    version: env!("CARGO_PKG_VERSION"),
    folder: if cfg!(debug_assertions) {
        "OneClient-dev"
    } else {
        "OneClient"
    },
    scheme: if cfg!(debug_assertions) {
        "oneclient-dev"
    } else {
        "oneclient"
    },
    binary: "oneclient_app",
    cli: "oneclient",
    default_theme: "dark",
    self_updates: true,
    provisions_clusters: true,
};

static CURRENT: OnceLock<Identity> = OnceLock::new();

/// Must run before anything reads a path, or that path belongs to OneClient
///
/// # Panics
/// If the identity was already read or set, since data may already be in the wrong folder
pub fn set(identity: Identity) {
    assert!(
        CURRENT.set(identity).is_ok(),
        "the launcher identity must be set first and only once"
    );
}

/// Name and version as shown in logs and the settings page
#[must_use]
pub fn label() -> String {
    let Identity { name, version, .. } = current();
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    format!("{name} v{version} ({build})")
}

#[must_use]
pub fn current() -> &'static Identity {
    CURRENT.get_or_init(|| ONECLIENT)
}
