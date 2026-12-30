use thiserror::Error;

#[derive(Debug, Error)]
pub enum GameError {
    #[error("no client download exists for version {0}")]
    NoClientDownload(String),

    #[error("failed to resolve library artifact path for {0}")]
    LibraryPath(String),

    #[error("download hash mismatch for {path}: expected {expected}, got {actual}")]
    HashMismatch {
        path: String,
        expected: String,
        actual: String,
    },

    #[error("cluster is missing a required Java version")]
    MissingJavaVersion,

    #[error("forge processor failed: {0}")]
    ProcessorFailed(String),

    #[error("processor main class not found for {0}")]
    ProcessorMainClass(String),

    #[error("cluster {0} is already running")]
    AlreadyRunning(i64),

    #[error("another cluster ({0}) is already running in the same directory")]
    DirectoryInUse(i64),

    #[error(
        "{0} is already running in the shared game directory; close it before launching another cluster"
    )]
    SharedDirectoryBusy(String),

    #[error("this instance is being reset or copied; wait for that to finish before launching it")]
    Resetting,

    #[error(
        "the problem mod search is switching this instance's mods; launch it again once that finishes"
    )]
    Diagnosing,

    #[error(
        "this instance's last reset didn't finish; run Reset Instance again from its settings before launching it"
    )]
    ResetUnfinished,

    #[error("this instance is syncing from the shared folder; wait for it to finish")]
    Syncing,

    #[error("{0} is syncing from the shared folder; wait for it to finish before launching")]
    SharedDirectorySyncing(String),

    #[error(
        "the shared folder {0} is missing; pick a folder for this instance in its settings before launching"
    )]
    SharedFolderMissing(String),

    #[error(
        "couldn't copy {0} into this instance's mods folder; check free disk space or turn off Copy Mod Files in its settings"
    )]
    ModCopyFailed(String),

    #[error(
        "couldn't put {0} into this instance's mods folder; something may be locking it (antivirus, or another copy of the game). Close the game, allow the OneClient folder in your antivirus, and try again"
    )]
    ModLinkFailed(String),

    #[error(
        "Some of OneClient's mods for this instance aren't downloaded yet ({0}), and the game would crash or start with no mods. Check your connection (turn off VPN or proxy, allow OneClient in your antivirus) and launch again; finished downloads are kept"
    )]
    BundleContentMissing(String),

    #[error("failed to spawn the game process: {0}")]
    Spawn(String),

    #[error(
        "the wrapper command '{program}' could not be started: {reason}. Check the Wrapper Command setting."
    )]
    WrapperSpawn { program: String, reason: String },

    #[error("start the game once on this version before changing this setting")]
    OptionsOutdated,

    #[error("the game isn't running")]
    NotRunning,

    #[error("this Java installation has no jcmd; use a full JDK to take thread dumps")]
    JcmdMissing,

    #[error("thread dump failed: {0}")]
    ThreadDump(String),
}

impl GameError {
    pub(crate) fn wrapper_spawn(program: &str, err: &std::io::Error) -> Self {
        let reason = match err.kind() {
            std::io::ErrorKind::NotFound => "command not found".to_string(),
            std::io::ErrorKind::PermissionDenied => {
                "insufficient permissions or file is not an executable".to_string()
            }
            _ => err.to_string(),
        };

        Self::WrapperSpawn {
            program: program.to_string(),
            reason,
        }
    }
}
