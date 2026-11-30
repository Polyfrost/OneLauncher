use std::cell::Cell;

use cargo_packager_updater::{Config, Error, Update, UpdaterBuilder, WindowsConfig, check_update};
use oneclient_events::{Choice, EventBus, Prompt};
use oneclient_java::{HostArch, HostOs, HostTarget};
use uuid::Uuid;

use crate::constants::{RELEASES_URL, UPDATER_ENDPOINT, UPDATER_PUBKEY};
use crate::i18n::{t, tf};

pub const UPDATE_CHOICE_INSTALL: &str = "update.install";

enum UpdateAnswer {
    Install,
}

fn update_prompt(version: &str) -> Prompt<UpdateAnswer> {
    Prompt::new(
        t("oneclient.updater.available.title"),
        tf("oneclient.updater.prompt.body", &[&version]),
    )
    .option(
        Choice::primary(UPDATE_CHOICE_INSTALL, t("oneclient.updater.prompt.install")),
        UpdateAnswer::Install,
    )
    .dismiss(t("oneclient.updater.prompt.not_now"))
}

const PROGRESS_STEP: u64 = 256 * 1024;

pub fn spawn_update_check(auto_install: bool, events: EventBus) {
    tokio::spawn(async move {
        if let Err(err) = run_check(auto_install, events).await {
            tracing::warn!("update check failed: {err:#}");
        }
    });
}

/// Debug-only drives the full auto-update UX
pub fn spawn_simulated_update() {
    tokio::spawn(async move {
        if let Err(err) = run_simulated_update().await {
            tracing::warn!("simulated update failed: {err:#}");
        }
    });
}

async fn run_simulated_update() -> anyhow::Result<()> {
    const FAKE_VERSION: &str = "9999.9999.9999";
    const FAKE_TOTAL: u64 = 48 * 1024 * 1024;

    let events = crate::launcher::state()?.services.events.clone();

    if events.ask(update_prompt(FAKE_VERSION)).await?.is_none() {
        tracing::info!("user declined simulated update");
        return Ok(());
    }

    let progress_id = Uuid::new_v4();
    let label = tf("oneclient.updater.downloading", &[&FAKE_VERSION]);

    let mut downloaded = 0u64;
    events.progress(progress_id, &label, downloaded, FAKE_TOTAL);
    while downloaded < FAKE_TOTAL {
        downloaded = (downloaded + PROGRESS_STEP * 8).min(FAKE_TOTAL);
        events.progress(progress_id, &label, downloaded, FAKE_TOTAL);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    events.finish_progress(
        progress_id,
        t("oneclient.updater.finished.title"),
        tf("oneclient.updater.finished.body", &[&FAKE_VERSION]),
    );

    Ok(())
}

async fn run_check(auto_install: bool, events: EventBus) -> anyhow::Result<()> {
    // `check_update` performs a blocking HTTP request so offload it to a thread pool
    let Some(update) = tokio::task::spawn_blocking(check_for_update).await?? else {
        tracing::info!("no update available");
        return Ok(());
    };

    tracing::info!("update available: {}", update.version);

    // cargo-packager-updater can only replace an AppImage in place deb/rpm installs live
    // under a package-managed path that an install would fail on or clobber
    let Some(method) = install_method() else {
        tracing::info!("install is not self-updatable; notifying only");
        notify_manual_update(&events, &update.version);
        return Ok(());
    };

    if (!auto_install || method.needs_password())
        && events.ask(update_prompt(&update.version)).await?.is_none()
    {
        tracing::info!("user declined update {}", update.version);
        return Ok(());
    }

    download_and_install(update, method, events).await
}

fn notify_manual_update(events: &EventBus, version: &str) {
    events
        .notify(t("oneclient.updater.available.title"))
        .body(tf(
            "oneclient.updater.manual.body",
            &[&version, &RELEASES_URL],
        ))
        .link(RELEASES_URL)
        .send();
}

/// Debug-only shows the notify-only toast that non-self-updatable installs get
pub fn simulate_manual_update_toast() {
    match crate::launcher::state() {
        Ok(state) => notify_manual_update(&state.services.events, "9999.9999.9999"),
        Err(err) => tracing::warn!("simulated update toast failed: {err:#}"),
    }
}

#[derive(Clone, Copy)]
enum InstallMethod {
    Bundle,
    #[cfg(target_os = "linux")]
    Deb,
}

impl InstallMethod {
    fn needs_password(self) -> bool {
        match self {
            Self::Bundle => false,
            #[cfg(target_os = "linux")]
            Self::Deb => true,
        }
    }
}

fn install_method() -> Option<InstallMethod> {
    if cfg!(debug_assertions) {
        return None;
    }

    if std::env::var_os("ONECLIENT_DISABLE_AUTOUPDATE")
        .is_some_and(|val| val.eq_ignore_ascii_case("1"))
    {
        return None;
    }

    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("APPIMAGE").is_some() {
            Some(InstallMethod::Bundle)
        } else {
            deb::is_installed().then_some(InstallMethod::Deb)
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(InstallMethod::Bundle)
    }
}

fn check_for_update() -> anyhow::Result<Option<Update>> {
    let current: cargo_packager_updater::semver::Version = env!("CARGO_PKG_VERSION").parse()?;
    let config = Config {
        endpoints: vec![UPDATER_ENDPOINT.parse()?],
        pubkey: UPDATER_PUBKEY.into(),
        // The NSIS installer recreates the desktop and start menu shortcuts on every passive
        // install unless told not to, which brings back a shortcut the user deleted
        windows: Some(WindowsConfig {
            installer_args: Some(vec!["/NS".into()]),
            ..Default::default()
        }),
    };

    if let Some(target) = native_update_target(HostTarget::CURRENT, HostTarget::native().arch) {
        let native = UpdaterBuilder::new(current.clone(), config.clone())
            .target(target)
            .build()?
            .check();
        match native {
            Err(Error::TargetNotFound(_)) => {
                tracing::info!(
                    target,
                    "release has no native build, keeping this architecture"
                );
            }
            result => return Ok(result?),
        }
    }

    Ok(check_update(current, config)?)
}

fn native_update_target(built_for: HostTarget, native: HostArch) -> Option<&'static str> {
    match (built_for.os, built_for.arch, native) {
        (HostOs::Windows, HostArch::X86_64, HostArch::Aarch64) => Some("windows-aarch64"),
        _ => None,
    }
}

async fn download_and_install(
    update: Update,
    method: InstallMethod,
    events: EventBus,
) -> anyhow::Result<()> {
    let progress_id = Uuid::new_v4();
    let version = update.version.clone();
    let label = tf("oneclient.updater.downloading", &[&version]);

    events.progress(progress_id, &label, 0, 0);

    let task_events = events.clone();
    let task_version = version.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let events = task_events;
        let version = task_version;
        let update = match method {
            InstallMethod::Bundle => update,
            #[cfg(target_os = "linux")]
            InstallMethod::Deb => deb::update(update)?,
        };

        let downloaded = Cell::new(0u64);
        let last_sent = Cell::new(0u64);

        let bytes = update.download_extended(
            |chunk, total| {
                let now = downloaded.get() + chunk as u64;
                downloaded.set(now);
                let total = total.unwrap_or(0);

                if now == chunk as u64
                    || (total > 0 && now >= total)
                    || now - last_sent.get() >= PROGRESS_STEP
                {
                    last_sent.set(now);
                    events.progress(progress_id, &label, now, total);
                }
            },
            || {},
        )?;

        let total = downloaded.get().max(1);
        events.progress(progress_id, &label, total, total);

        match method {
            InstallMethod::Bundle => update.install(bytes)?,
            #[cfg(target_os = "linux")]
            InstallMethod::Deb => deb::install(&bytes)?,
        }

        // Converts the same download card into its finished state rather than adding a second
        events.finish_progress(
            progress_id,
            t("oneclient.updater.finished.title"),
            tf("oneclient.updater.finished.body", &[&version]),
        );
        Ok(())
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|result| result);

    if result.is_err() {
        events.fail_progress(
            progress_id,
            t("oneclient.updater.failed.title"),
            tf("oneclient.updater.failed.body", &[&version]),
        );
        notify_manual_update(&events, &version);
    }
    result?;

    tracing::info!("update installed; restart to apply");
    Ok(())
}

#[cfg(target_os = "linux")]
mod deb {
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use anyhow::Context;
    use cargo_packager_updater::Update;

    const PACKAGE: &str = "one-client";
    const BINARY: &str = "/usr/bin/oneclient_app";
    const PKEXEC: &str = "/usr/bin/pkexec";
    const INSTALL_SCRIPT: &str = r#"set -e
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cat > "$dir/oneclient.deb"
[ "$(wc -c < "$dir/oneclient.deb")" -eq "$1" ]
apt-get install -y -o DPkg::Lock::Timeout=120 "$dir/oneclient.deb" < /dev/null
"#;

    pub fn is_installed() -> bool {
        std::env::current_exe().is_ok_and(|exe| exe == Path::new(BINARY))
            && Path::new(PKEXEC).exists()
            && Command::new("dpkg-query")
                .args(["-W", "-f=${Status}", PACKAGE])
                .output()
                .is_ok_and(|out| out.status.success() && out.stdout == b"install ok installed")
    }

    pub fn update(mut update: Update) -> anyhow::Result<Update> {
        let url = update
            .download_url
            .as_str()
            .strip_suffix(".AppImage")
            .with_context(|| format!("unexpected Linux update url {}", update.download_url))?;
        let url = format!("{url}.deb");

        update.signature = reqwest::blocking::get(format!("{url}.sig"))?
            .error_for_status()?
            .text()?
            .trim()
            .to_owned();
        update.download_url = url.parse()?;
        Ok(update)
    }

    pub fn install(bytes: &[u8]) -> anyhow::Result<()> {
        let mut child = Command::new(PKEXEC)
            .args(["/bin/sh", "-c", INSTALL_SCRIPT, "sh"])
            .arg(bytes.len().to_string())
            .stdin(Stdio::piped())
            .spawn()
            .context("failed to run pkexec")?;

        let written = child
            .stdin
            .take()
            .context("pkexec has no stdin")?
            .write_all(bytes);

        let status = child.wait().context("failed to wait for pkexec")?;
        anyhow::ensure!(status.success(), "package install exited with {status}");
        written.context("failed to send the package to pkexec")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_emulated_windows_x64_build_moves_to_arm64() {
        let target = |os, arch, native| native_update_target(HostTarget { arch, os }, native);
        let (x64, arm64) = (HostArch::X86_64, HostArch::Aarch64);

        assert_eq!(target(HostOs::Windows, x64, arm64), Some("windows-aarch64"));
        assert_eq!(target(HostOs::Windows, x64, x64), None);
        assert_eq!(target(HostOs::Windows, arm64, arm64), None);
        assert_eq!(target(HostOs::MacOs, x64, arm64), None);
    }
}
