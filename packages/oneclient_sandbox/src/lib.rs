//! Runs the game in an OS sandbox that can see its own instance and nothing
//! else of the user's
//!
//! - Windows: an AppContainer per instance, plus a job object
//! - macOS: a Seatbelt profile through `sandbox-exec`
//! - Linux: bubblewrap, or Landlock when bubblewrap is unavailable
//!
//! Mods share the game's process, so this can't separate one mod from
//! another; it separates every mod from the user's browser profiles, Discord,
//! wallets, other launchers and OneClient's own credentials. Whatever the
//! sandbox does not cover is reported through [`Protection`] so the UI can be
//! honest about it.

pub mod connections;
mod env;
#[cfg(any(target_os = "linux", test))]
mod flatpak;
mod sensitive;
mod spawn;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use sensitive::{game_dir_refusal, grant_refusal, is_sensitive_path, sensitive_reason};
pub use spawn::{GameChild, SpawnSpec};

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("could not set up the game sandbox: {0}")]
    Setup(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type SandboxResult<T> = Result<T, SandboxError>;

/// `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`
#[cfg(windows)]
pub(crate) const DETACHED_FLAGS: u32 = 0x0000_0008 | 0x0000_0200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Stable per instance: Windows keys the AppContainer on it
    pub instance_id: i64,
    /// Launcher-owned files every game needs: Java, libraries, assets,
    /// natives, the content store, the agent
    pub runtime: Vec<PathBuf>,
    /// The game and instance directories
    pub read_write: Vec<PathBuf>,
    /// Folders the user granted to this instance
    pub extra_read_only: Vec<PathBuf>,
    pub extra_read_write: Vec<PathBuf>,
    /// Where `user.home`, `HOME`, `APPDATA` and temp files are redirected
    pub home: PathBuf,
    pub temp: PathBuf,
    pub microphone: bool,
    /// Let the game reach servers on this machine. Windows asks for admin
    /// to allow it; Linux keeps them out only where pasta can give the game
    /// a network of its own
    pub localhost: bool,
    /// Unix: the launcher's Discord relay socket, shown to the game where
    /// Discord's own would be. Discord's real socket stays out of reach
    pub discord_socket: Option<PathBuf>,
    /// Linux: the game can only draw through X11 (LWJGL 2, or GLFW before
    /// 3.4), so on a Wayland desktop it needs XWayland
    pub x11: bool,
    /// No network at all (installer processors, which only transform jars).
    /// Landlock can't take the network away, so there it stays reachable
    pub offline: bool,
}

/// How well the sandbox protects this launch, for the badge in the UI
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "level", content = "reasons", rename_all = "snake_case")]
pub enum Protection {
    Full,
    /// Sandboxed, with gaps the user should know about
    Partial(Vec<String>),
    /// Not sandboxed
    Off(String),
}

impl Protection {
    pub fn is_sandboxed(&self) -> bool {
        !matches!(self, Self::Off(_))
    }
}

/// A sandbox ready to start the game
pub struct Prepared {
    pub protection: Protection,
    /// Windows: grant this SID access to the broker pipes
    pub app_container_sid: Option<String>,
    inner: Backend,
}

enum Backend {
    None,
    #[cfg(windows)]
    Windows(windows::Container),
    #[cfg(target_os = "macos")]
    MacOs(macos::Profile),
    #[cfg(target_os = "linux")]
    Linux(linux::Plan),
}

/// Applies grants and builds the sandbox for one launch. Never fails the
/// launch on an unsupported system; it reports [`Protection::Off`] instead
pub async fn prepare(policy: &SandboxPolicy) -> SandboxResult<Prepared> {
    for dir in [&policy.home, &policy.temp] {
        replace_link(dir);
        polyio::create_dir_all(dir)
            .await
            .map_err(|e| SandboxError::Setup(e.to_string()))?;
    }

    #[cfg(windows)]
    {
        let policy = policy.clone();
        let container = tokio::task::spawn_blocking(move || windows::Container::prepare(&policy))
            .await
            .map_err(|e| SandboxError::Setup(e.to_string()))??;
        return Ok(Prepared {
            protection: container.protection(),
            app_container_sid: Some(container.sid_string().to_string()),
            inner: Backend::Windows(container),
        });
    }

    #[cfg(target_os = "macos")]
    {
        let profile = macos::Profile::build(policy)?;
        return Ok(Prepared {
            protection: profile.protection(),
            app_container_sid: None,
            inner: Backend::MacOs(profile),
        });
    }

    #[cfg(target_os = "linux")]
    {
        let plan = linux::Plan::build(policy).await?;
        return Ok(Prepared {
            protection: plan.protection(),
            app_container_sid: None,
            inner: Backend::Linux(plan),
        });
    }

    #[allow(unreachable_code)]
    Ok(unsandboxed("this system has no supported sandbox"))
}

/// The Landlock ABI this kernel offers, for tests; 0 without Landlock
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn landlock_abi() -> i64 {
    linux::landlock_abi()
}

/// Linux: builds the Landlock fallback even where bubblewrap is installed,
/// so tests can check both backends on one machine
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub async fn prepare_landlock(policy: &SandboxPolicy) -> SandboxResult<Prepared> {
    for dir in [&policy.home, &policy.temp] {
        replace_link(dir);
        polyio::create_dir_all(dir)
            .await
            .map_err(|e| SandboxError::Setup(e.to_string()))?;
    }
    let plan = linux::Plan::build_with(policy, false).await?;
    Ok(Prepared {
        protection: plan.protection(),
        app_container_sid: None,
        inner: Backend::Linux(plan),
    })
}

/// The reason given when the user turned the sandbox off for an instance
pub const SANDBOX_OFF: &str = "The sandbox is turned off for this instance";

/// The protection a launch with these settings will get, for the UI before
/// the game runs. [`prepare`] decides for real; this asks the same questions
/// of the system without building a sandbox
pub fn expected_protection(
    sandbox: bool,
    localhost: bool,
    microphone: bool,
    x11: bool,
) -> Protection {
    let _ = (localhost, microphone, x11);
    if !sandbox {
        return Protection::Off(SANDBOX_OFF.into());
    }
    #[cfg(windows)]
    return windows::expected(localhost);
    #[cfg(target_os = "macos")]
    return macos::expected(localhost);
    #[cfg(target_os = "linux")]
    return linux::expected(microphone, x11, localhost);
    #[allow(unreachable_code)]
    Protection::Off("this system has no supported sandbox".into())
}

/// The folders the game may write, without those inside another one
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn write_roots(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let all: Vec<PathBuf> = policy
        .read_write
        .iter()
        .chain(&policy.extra_read_write)
        .chain([&policy.home, &policy.temp])
        // every path starts with an empty one, which would stand in for all
        // the others
        .filter(|dir| !dir.as_os_str().is_empty())
        .cloned()
        .collect();
    let mut roots: Vec<PathBuf> = Vec::new();
    for dir in &all {
        let inside_another = all
            .iter()
            .any(|other| other != dir && dir.starts_with(other) && !other.starts_with(dir));
        if !inside_another && !roots.contains(dir) {
            roots.push(dir.clone());
        }
    }
    roots
}

/// `dirs` without those inside one of the folders the game may write. The
/// game reaches those through that folder already, and it may have replaced
/// one with a link to anywhere (`.oneclient/home` to the real home): granted
/// on its own, a sandbox would follow the link and grant where it points
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn outside_write_roots<'a>(
    dirs: impl IntoIterator<Item = &'a PathBuf>,
    policy: &SandboxPolicy,
) -> Vec<PathBuf> {
    let roots = write_roots(policy);
    dirs.into_iter()
        .filter(|dir| !roots.iter().any(|root| dir.starts_with(root)))
        .cloned()
        .collect()
}

/// Makes `dir` a real folder again if the game left a link in its place, so
/// the game's home and temp files stay where the launcher put them
fn replace_link(dir: &std::path::Path) {
    if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
        tracing::warn!(dir = %dir.display(), "replacing a link the game left in its own folder");
        let _ = std::fs::remove_file(dir).or_else(|_| std::fs::remove_dir(dir));
    }
}

/// For instances the user opted out of the sandbox
pub fn unsandboxed(reason: impl Into<String>) -> Prepared {
    Prepared {
        protection: Protection::Off(reason.into()),
        app_container_sid: None,
        inner: Backend::None,
    }
}

impl Prepared {
    /// Starts the game. `spec.env` should already be the full environment
    /// the game gets (see [`SpawnSpec::from_command`])
    pub fn spawn(&self, spec: SpawnSpec) -> std::io::Result<GameChild> {
        match &self.inner {
            Backend::None => spawn::plain(spec),
            #[cfg(windows)]
            Backend::Windows(container) => container.spawn(spec),
            #[cfg(target_os = "macos")]
            Backend::MacOs(profile) => profile.spawn(spec),
            #[cfg(target_os = "linux")]
            Backend::Linux(plan) => plan.spawn(spec),
        }
    }

    pub fn is_sandboxed(&self) -> bool {
        self.protection.is_sandboxed()
    }
}

/// Gives a running sandboxed game access to one more folder the user picked.
/// Only Windows can widen a running sandbox; elsewhere this returns `false`
/// and the grant applies from the next launch
pub fn grant_live(instance_id: i64, path: &std::path::Path, write: bool) -> SandboxResult<bool> {
    #[cfg(windows)]
    {
        windows::grant_live(instance_id, path, write)?;
        return Ok(true);
    }
    #[allow(unreachable_code)]
    {
        let _ = (instance_id, path, write);
        Ok(false)
    }
}

/// Takes back a folder grant. Windows applies it at once; elsewhere the
/// sandbox is rebuilt from settings at every launch, so nothing is needed
pub fn revoke_grant(instance_id: i64, path: &std::path::Path) -> SandboxResult<()> {
    #[cfg(windows)]
    windows::revoke(instance_id, path)?;
    #[cfg(not(windows))]
    let _ = (instance_id, path);
    Ok(())
}

/// Drops the per-instance sandbox identity when an instance is deleted
pub fn forget_instance(instance_id: i64) {
    #[cfg(windows)]
    windows::forget(instance_id);
    #[cfg(not(windows))]
    let _ = instance_id;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unset_folder_grants_nothing_and_hides_nothing() {
        let instance = PathBuf::from("/data/clusters/a");
        let policy = SandboxPolicy {
            runtime: vec![PathBuf::from("/data/metadata")],
            read_write: vec![instance.clone()],
            ..Default::default()
        };
        assert_eq!(write_roots(&policy), [instance]);
        assert_eq!(
            outside_write_roots(&policy.runtime, &policy),
            [PathBuf::from("/data/metadata")]
        );
    }

    #[test]
    fn folders_inside_the_instance_are_never_granted_on_their_own() {
        let instance = PathBuf::from("/data/clusters/a");
        let policy = SandboxPolicy {
            runtime: vec![PathBuf::from("/data/metadata")],
            read_write: vec![instance.clone()],
            extra_read_only: vec![instance.join("screenshots"), PathBuf::from("/pics")],
            extra_read_write: vec![PathBuf::from("/shared"), PathBuf::from("/shared/inner")],
            home: instance.join(".oneclient/home"),
            temp: instance.join(".oneclient/tmp"),
            ..Default::default()
        };
        assert_eq!(
            write_roots(&policy),
            [instance.clone(), PathBuf::from("/shared")]
        );
        assert_eq!(
            outside_write_roots(
                policy.runtime.iter().chain(&policy.extra_read_only),
                &policy
            ),
            [PathBuf::from("/data/metadata"), PathBuf::from("/pics")]
        );
        // a home outside the instance is still granted
        let apart = SandboxPolicy {
            home: PathBuf::from("/data/homes/a"),
            ..policy
        };
        assert!(write_roots(&apart).contains(&PathBuf::from("/data/homes/a")));
    }

    #[test]
    fn the_prediction_follows_the_settings() {
        assert_eq!(
            expected_protection(false, false, false, false),
            Protection::Off(SANDBOX_OFF.into())
        );
        #[cfg(windows)]
        {
            assert_eq!(
                expected_protection(true, false, false, false),
                Protection::Full
            );
            assert!(matches!(
                expected_protection(true, true, false, false),
                Protection::Partial(gaps) if gaps.len() == 1
            ));
        }
    }
}
