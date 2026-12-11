use std::sync::Arc;

use clap::Subcommand;
use oneclient_common::paths;
use oneclient_core::LauncherState;
use oneclient_core::settings::LauncherSettings;
use serde::{Deserialize, Serialize};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

use super::Host;
use crate::Output;
use crate::ipc::{self, IpcCommand};
use crate::output::{accent, dim, good, heading};

#[derive(Debug, Clone, Subcommand, Serialize, Deserialize)]
pub enum TermsCommand {
    /// Read the terms of service and privacy policy
    Show,
    /// Accept the current terms
    Accept,
    /// Decline the terms, which turns off Polyfrost's online services
    Decline,
}

pub(crate) async fn save_settings(
    state: &LauncherState,
    change: impl FnOnce(&mut LauncherSettings),
) -> anyhow::Result<LauncherSettings> {
    let updated = {
        let mut settings = state.settings.write();
        change(&mut settings);
        settings.clone()
    };
    oneclient_core::settings::store::save_current_settings_and_apply(
        &state.services,
        &state.settings,
    )
    .await?;
    Ok(updated)
}

pub(super) async fn terms(
    state: &Arc<LauncherState>,
    command: TermsCommand,
    out: &Output,
) -> anyhow::Result<()> {
    match command {
        TermsCommand::Show => {
            let document = oneclient_core::fetch_terms(&state.services.requester).await?;
            let mut text = crate::markdown::render(&document.terms);
            if let Some(privacy) = &document.privacy {
                text.push_str(&format!(
                    "\n{}\n\n{}",
                    heading("Privacy policy"),
                    crate::markdown::render(privacy)
                ));
            }
            text.push_str(&format!("\n{}", dim(document.terms_url())));
            out.page(text);
            Ok(())
        }
        TermsCommand::Accept => {
            let document = oneclient_core::fetch_terms(&state.services.requester).await?;
            accept_terms(state, &document, out).await
        }
        TermsCommand::Decline => decline_terms(state, out).await,
    }
}

pub(super) async fn accept_terms(
    state: &LauncherState,
    document: &oneclient_core::TermsDocument,
    out: &Output,
) -> anyhow::Result<()> {
    let was_declined = state.settings.read().declined_tos;
    save_settings(state, |settings| record_acceptance(settings, document)).await?;
    out.line(format!("{} Accepted the terms", good("✓")));
    if was_declined {
        out.line(dim(
            "OneClient reconnects to Polyfrost services the next time it starts",
        ));
    }
    Ok(())
}

fn record_acceptance(settings: &mut LauncherSettings, document: &oneclient_core::TermsDocument) {
    settings.accepted_tos_version = document.version;
    settings.accepted_privacy_version = document.privacy_version();
    settings.declined_tos = false;
}

pub(super) fn has_accepted(
    settings: &LauncherSettings,
    document: &oneclient_core::TermsDocument,
) -> bool {
    settings.accepted_tos_version >= document.version
        && settings.accepted_privacy_version >= document.privacy_version()
}

pub(super) async fn decline_terms(state: &LauncherState, out: &Output) -> anyhow::Result<()> {
    oneclient_common::consent::decline();
    save_settings(state, |settings| {
        settings.declined_tos = true;
        settings.accepted_tos_version = 0;
        settings.accepted_privacy_version = 0;
    })
    .await?;
    ipc::send(IpcCommand::DeclineTerms);
    out.line("Declined the terms, Polyfrost's online services are off");
    Ok(())
}

pub(super) async fn changelog(
    state: &Arc<LauncherState>,
    all: bool,
    out: &Output,
) -> anyhow::Result<()> {
    let entries = oneclient_core::fetch_changelog(&state.services.requester).await?;
    let Some(latest) = entries.first() else {
        out.line("No changelog yet");
        return Ok(());
    };
    let latest = latest.version.clone();

    let text = entries
        .iter()
        .take(if all { entries.len() } else { 1 })
        .map(|entry| {
            format!(
                "{}\n\n{}",
                heading(&entry.version),
                crate::markdown::render(&entry.body)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    out.page(text);

    save_settings(state, |settings| {
        settings.seen_changelog_version = Some(latest);
    })
    .await?;
    Ok(())
}

pub(super) fn info(out: &Output) -> anyhow::Result<()> {
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_memory(MemoryRefreshKind::nothing().with_ram())
            .with_cpu(CpuRefreshKind::nothing()),
    );
    let cpu = system
        .cpus()
        .first()
        .map(|cpu| cpu.brand().to_string())
        .unwrap_or_default();

    let lines = [
        format!(
            "OneClient v{} ({})",
            env!("CARGO_PKG_VERSION"),
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
        ),
        System::kernel_long_version(),
        cpu,
        format!("RAM Total of {} MB", system.total_memory() / 1024 / 1024),
        format!("Data folder {}", paths::data_dir()?.display()),
        format!("Config folder {}", paths::config_dir()?.display()),
    ];
    out.line(lines.join("\n"));
    Ok(())
}

pub(super) async fn update(host: Host, out: &Output) -> anyhow::Result<()> {
    if host == Host::Gui {
        ipc::send(IpcCommand::CheckUpdate);
        out.line("OneClient is checking for updates and will offer to install one");
        return Ok(());
    }

    let found = tokio::task::spawn_blocking(crate::update::check_for_update).await??;
    match found {
        Some(update) => {
            out.line(format!(
                "{} OneClient {} is out, you have {}",
                good("Update:"),
                update.version,
                env!("CARGO_PKG_VERSION")
            ));
            out.line(format!(
                "Open OneClient to install it, or download it from {}",
                accent(crate::update::RELEASES_URL)
            ));
        }
        None => out.line(format!(
            "OneClient {} is up to date",
            env!("CARGO_PKG_VERSION")
        )),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acceptance_records_privacy_version_fallback() {
        let document: oneclient_core::TermsDocument =
            serde_json::from_str(r#"{"version":3,"terms":"x"}"#).unwrap();
        let mut settings = LauncherSettings::default();
        assert!(!has_accepted(&settings, &document));

        record_acceptance(&mut settings, &document);
        assert_eq!(settings.accepted_privacy_version, 3);
        assert!(has_accepted(&settings, &document));

        let newer_privacy: oneclient_core::TermsDocument =
            serde_json::from_str(r#"{"version":3,"privacy_version":4,"terms":"x"}"#).unwrap();
        assert!(!has_accepted(&settings, &newer_privacy));
    }
}
