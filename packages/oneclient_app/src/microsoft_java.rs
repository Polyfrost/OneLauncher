use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use freya::prelude::spawn_global;
use oneclient_common::Patch;
use oneclient_core::settings::store::save_current_settings_and_apply;
use oneclient_core::{LauncherState, ProfileUpdate};
use oneclient_db::models::ClusterId;
use oneclient_events::{Choice, LaunchStage, Prompt, Signal};
use oneclient_java::{JavaRuntime, JavaVendor};
use tokio::sync::mpsc::UnboundedSender;

use crate::hooks::Actions;
use crate::i18n::{t, tf};
use crate::launcher;
use crate::launcher::off_ui;

/// Front-ends match on these
pub const MICROSOFT_JAVA_CHOICE_INSTALL: &str = "java.microsoft.install";
pub const MICROSOFT_JAVA_CHOICE_NEVER: &str = "java.microsoft.never";

/// Cancel works per session, "Don't ask again" is set in settings
static ASKED: Mutex<BTreeSet<ClusterId>> = Mutex::new(BTreeSet::new());

enum MicrosoftJavaAnswer {
    Install,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Switch {
    Installed,
    BeforeLaunch,
    NextLaunch,
}

impl Switch {
    /// A pin newer than required still starts the game so only one that is too
    /// old is worth holding the launch for
    fn plan(pinned_major: u32, required_major: u32, installed: bool) -> Self {
        if installed {
            Self::Installed
        } else if pinned_major < required_major {
            Self::BeforeLaunch
        } else {
            Self::NextLaunch
        }
    }

    fn closing(self) -> &'static str {
        match self {
            Self::Installed => t("oneclient.microsoft_java.offer.closing.installed"),
            Self::BeforeLaunch => t("oneclient.microsoft_java.offer.closing.before_launch"),
            Self::NextLaunch => t("oneclient.microsoft_java.offer.closing.download"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferOutcome {
    Launch,
    /// The player asked for the switch but the cluster is still on a Java too
    /// old for the game and they have already been told why
    Abort,
}

pub fn spawn_auto_install() {
    tokio::spawn(auto_install(ui_refresh_channel()));
}

fn ui_refresh_channel() -> UnboundedSender<()> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    spawn_global(async move {
        while rx.recv().await.is_some() {
            crate::hooks::invalidate_profile_queries().await;
        }
    });
    tx
}

async fn auto_install(refresh: UnboundedSender<()>) {
    let Ok(state) = launcher::state() else {
        return;
    };

    if opted_out(&state) || already_migrated(&state) {
        return;
    }

    let Some(cluster_id) = automatic_cluster(&state).await else {
        return;
    };

    let major = match oneclient_core::required_java_major(&state, cluster_id).await {
        Ok(Some(major)) => major,
        Ok(None) => {
            tracing::info!(cluster_id, "the cluster's manifest names no Java version");
            return;
        }
        Err(err) => {
            tracing::warn!(
                cluster_id,
                "could not read the cluster's Java version: {err:#}"
            );
            return;
        }
    };

    match state
        .java
        .has_vendor_runtime(&JavaVendor::Microsoft, Some(major))
        .await
    {
        Ok(true) => return,
        Ok(false) => {}
        Err(err) => {
            tracing::warn!("could not check for a Microsoft Java runtime: {err:#}");
            return;
        }
    }

    if !publishes(&state, major).await {
        return;
    }

    tracing::info!(
        cluster_id,
        major,
        "fetching a Microsoft runtime for the cluster on Automatic"
    );
    install_and_unpin(cluster_id, major, false, refresh).await;
}

pub async fn offer_for_pinned_cluster(actions: &Actions, cluster_id: ClusterId) -> OfferOutcome {
    let Ok(state) = launcher::state() else {
        return OfferOutcome::Launch;
    };

    let offer = off_ui({
        let state = state.clone();
        async move {
            if opted_out(&state) {
                return None;
            }

            let pinned = pinned_runtime(&state, cluster_id).await?;

            if pinned.vendor == JavaVendor::Microsoft {
                return None;
            }

            let major = match oneclient_core::required_java_major(&state, cluster_id).await {
                Ok(Some(major)) => major,
                Ok(None) => {
                    tracing::info!(cluster_id, "the cluster's manifest names no Java version");
                    return None;
                }
                Err(err) => {
                    tracing::warn!(
                        cluster_id,
                        "could not read the cluster's Java version: {err:#}"
                    );
                    return None;
                }
            };

            let installed = match state
                .java
                .has_vendor_runtime(&JavaVendor::Microsoft, Some(major))
                .await
            {
                Ok(installed) => installed,
                Err(err) => {
                    tracing::warn!("could not check for a Microsoft Java runtime: {err:#}");
                    false
                }
            };

            if !installed && !publishes(&state, major).await {
                return None;
            }

            let too_old = pinned.major < major;
            Some((major, too_old, Switch::plan(pinned.major, major, installed)))
        }
    })
    .await;
    let Some((major, too_old, switch)) = offer else {
        return OfferOutcome::Launch;
    };

    if !claim_ask(cluster_id) {
        return OfferOutcome::Launch;
    }

    match actions.events().ask(offer_prompt(switch)).await {
        Ok(Some(chosen)) => match chosen.value {
            MicrosoftJavaAnswer::Install => match switch {
                Switch::Installed => {
                    let refresh = ui_refresh_channel();
                    if !unpin_to_automatic(&state, cluster_id, major, true, refresh).await
                        && too_old
                    {
                        release_ask(cluster_id);
                        return OfferOutcome::Abort;
                    }
                }
                Switch::BeforeLaunch => {
                    let events = &state.services.events;
                    events.game_stage(cluster_id, LaunchStage::Downloading);
                    let refresh = ui_refresh_channel();
                    if !off_ui(install_and_unpin(cluster_id, major, true, refresh)).await {
                        release_ask(cluster_id);
                        return OfferOutcome::Abort;
                    }
                    events.game_stage(cluster_id, LaunchStage::Checking);
                }
                Switch::NextLaunch => {
                    tokio::spawn(install_and_unpin(
                        cluster_id,
                        major,
                        false,
                        ui_refresh_channel(),
                    ));
                }
            },
            MicrosoftJavaAnswer::Never => actions.skip_microsoft_java(),
        },
        Ok(None) => tracing::info!(cluster_id, "Microsoft Java offer dismissed"),
        Err(err) => tracing::warn!(cluster_id, "Microsoft Java offer failed: {err:#}"),
    }

    OfferOutcome::Launch
}

fn offer_prompt(switch: Switch) -> Prompt<MicrosoftJavaAnswer> {
    Prompt::new(
        t("oneclient.microsoft_java.offer.title"),
        tf("oneclient.microsoft_java.offer.body", &[&switch.closing()]),
    )
    .option(
        Choice::new(
            MICROSOFT_JAVA_CHOICE_NEVER,
            t("oneclient.microsoft_java.offer.never"),
        ),
        MicrosoftJavaAnswer::Never,
    )
    .option(
        Choice::primary(
            MICROSOFT_JAVA_CHOICE_INSTALL,
            t("oneclient.microsoft_java.offer.proceed"),
        ),
        MicrosoftJavaAnswer::Install,
    )
    .dismiss(t("oneclient.common.cancel"))
}

/// Whether the cluster ended up on Automatic with the runtime installed
async fn install_and_unpin(
    cluster_id: ClusterId,
    major: u32,
    immediate: bool,
    refresh: UnboundedSender<()>,
) -> bool {
    let Ok(state) = launcher::state() else {
        return false;
    };
    let events = state.services.events.clone();

    let runtime = match state
        .java
        .install_runtime_from(&JavaVendor::Microsoft, major)
        .await
    {
        Ok(runtime) => runtime,
        Err(err) => {
            events
                .notify(t("oneclient.microsoft_java.install_failed"))
                .body(err.to_string())
                .error()
                .send();
            return false;
        }
    };

    events.signal(Signal::JavaChanged);
    tracing::info!(cluster_id, version = %runtime.version, "installed a Microsoft runtime");

    unpin_to_automatic(&state, cluster_id, major, immediate, refresh).await
}

async fn unpin_to_automatic(
    state: &Arc<LauncherState>,
    cluster_id: ClusterId,
    major: u32,
    immediate: bool,
    refresh: UnboundedSender<()>,
) -> bool {
    let events = state.services.events.clone();

    mark_migrated(state).await;

    // Cleared rather than pointed at the new runtime Automatic ranks the
    // default vendor first so it lands on this one anyway and the cluster
    // keeps following later Microsoft installs instead of freezing on one
    let update = ProfileUpdate {
        java_path: Patch::Clear,
        ..Default::default()
    };

    match state.clusters.update_profile(cluster_id, update).await {
        Ok(_) => {
            let _ = refresh.send(());
            let body = if immediate {
                tf("oneclient.microsoft_java.switched.immediate", &[&major])
            } else {
                tf("oneclient.microsoft_java.switched.next_launch", &[&major])
            };
            events
                .notify(t("oneclient.microsoft_java.switched.title"))
                .body(body)
                .send();
            true
        }
        // Only when installation was successfull and the cluster is not pointing to the new version
        Err(err) => {
            events
                .notify(t("oneclient.microsoft_java.not_switched.title"))
                .body(tf(
                    "oneclient.microsoft_java.not_switched.body",
                    &[&major, &err],
                ))
                .error()
                .send();
            false
        }
    }
}

fn already_migrated(state: &Arc<LauncherState>) -> bool {
    state.settings.read().microsoft_java_migrated
}

async fn mark_migrated(state: &Arc<LauncherState>) {
    {
        let mut settings = state.settings.write();
        if settings.microsoft_java_migrated {
            return;
        }
        settings.microsoft_java_migrated = true;
    }

    if let Err(err) = save_current_settings_and_apply(&state.services, &state.settings).await {
        tracing::warn!("could not record the Microsoft Java migration: {err:#}");
    }
}

fn opted_out(state: &Arc<LauncherState>) -> bool {
    if std::env::var_os("ONECLIENT_DISABLE_JAVA_AUTOINSTALL")
        .is_some_and(|val| val.eq_ignore_ascii_case("1"))
    {
        return true;
    }

    if oneclient_java::vendors::default_vendor() != JavaVendor::Microsoft {
        return true;
    }

    let settings = state.settings.read();
    settings.skip_microsoft_java || !settings.seen_onboarding
}

fn claim_ask(cluster_id: ClusterId) -> bool {
    ASKED
        .lock()
        .map(|mut asked| asked.insert(cluster_id))
        .unwrap_or(false)
}

fn release_ask(cluster_id: ClusterId) {
    if let Ok(mut asked) = ASKED.lock() {
        asked.remove(&cluster_id);
    }
}

/// If there is not Microsoft build for given host, the offer is abandoned
async fn publishes(state: &Arc<LauncherState>, major: u32) -> bool {
    match state
        .java
        .latest_package(&JavaVendor::Microsoft, major)
        .await
    {
        Ok(Some(_)) => true,
        Ok(None) => {
            tracing::info!(major, "Microsoft publishes no build for this host");
            false
        }
        Err(err) => {
            tracing::warn!("could not reach Microsoft's downloads: {err:#}");
            false
        }
    }
}

/// Only the cluster the launcher opens on the one the home panel preselects last played first and newest version when nothing has been played yet
async fn automatic_cluster(state: &Arc<LauncherState>) -> Option<ClusterId> {
    let clusters = match state.clusters.list().await {
        Ok(clusters) => clusters,
        Err(err) => {
            tracing::warn!("could not read the cluster list: {err:#}");
            return None;
        }
    };

    let cluster = crate::utils::sort_clusters_for_home(clusters)
        .into_iter()
        .next()?;

    let global = state.settings.read().global_game_settings.clone();

    match state.clusters.resolve_settings(&global, &cluster).await {
        Ok(profile) => {
            let automatic = profile.java_path.is_none();
            tracing::info!(
                cluster_id = cluster.id,
                name = %cluster.name,
                automatic,
                "checked the Java of the cluster the launcher opens on"
            );
            automatic.then_some(cluster.id)
        }
        Err(err) => {
            tracing::warn!(
                cluster_id = cluster.id,
                "could not resolve cluster settings: {err:#}"
            );
            None
        }
    }
}

/// `None` when the cluster is on Automatic or when its pin points at a runtime that is no longer on disk
async fn pinned_runtime(state: &Arc<LauncherState>, cluster_id: ClusterId) -> Option<JavaRuntime> {
    let cluster = state.clusters.get(cluster_id).await.ok()?;
    let global = state.settings.read().global_game_settings.clone();
    let profile = state
        .clusters
        .resolve_settings(&global, &cluster)
        .await
        .ok()?;

    let path = profile.java_path?;
    state.java.runtime_for_profile(Some(&path)).await.ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_too_old_for_the_game_switches_before_the_launch() {
        assert_eq!(Switch::plan(8, 25, false), Switch::BeforeLaunch);
        assert_eq!(Switch::plan(17, 21, false), Switch::BeforeLaunch);
    }

    #[test]
    fn a_pin_the_game_can_run_on_does_not_hold_the_launch() {
        assert_eq!(Switch::plan(25, 25, false), Switch::NextLaunch);
        assert_eq!(Switch::plan(25, 21, false), Switch::NextLaunch);
    }

    #[test]
    fn an_installed_runtime_never_waits_for_a_download() {
        assert_eq!(Switch::plan(8, 25, true), Switch::Installed);
        assert_eq!(Switch::plan(25, 25, true), Switch::Installed);
    }
}
