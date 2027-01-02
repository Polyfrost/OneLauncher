use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use freya::prelude::spawn_global;
use oneclient_common::Patch;
use oneclient_core::settings::store::save_current_settings_and_apply;
use oneclient_core::{LauncherState, ProfileUpdate};
use oneclient_db::models::ClusterId;
use oneclient_events::{Choice, Prompt, Signal};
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
    Download,
    Automatic,
}

impl Switch {
    /// Automatic can still find a native build from another vendor, so an
    /// emulated pin is worth clearing when Microsoft has none
    fn plan(installed: bool, published: Option<bool>, emulated: bool) -> Option<Self> {
        match published {
            _ if installed => Some(Self::Installed),
            Some(true) => Some(Self::Download),
            Some(false) if emulated => Some(Self::Automatic),
            _ => None,
        }
    }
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

    if offers_off(&state) || microsoft_opted_out(&state) || already_migrated(&state) {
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

    match oneclient_core::vendor_java_installed(&state, cluster_id, &JavaVendor::Microsoft, major)
        .await
    {
        Ok(true) => return,
        Ok(false) => {}
        Err(err) => {
            tracing::warn!("could not check for a Microsoft Java runtime: {err:#}");
            return;
        }
    }

    if publishes(&state, major).await != Some(true) {
        return;
    }

    tracing::info!(
        cluster_id,
        major,
        "fetching a Microsoft runtime for the cluster on Automatic"
    );
    install_and_unpin(cluster_id, major, refresh);
}

pub async fn offer_for_pinned_cluster(actions: &Actions, cluster_id: ClusterId) {
    let Ok(state) = launcher::state() else {
        return;
    };

    let offer = off_ui({
        let state = state.clone();
        async move {
            if offers_off(&state) {
                return None;
            }

            let pinned = pinned_runtime(&state, cluster_id).await?;

            let emulated = oneclient_core::native_java_fits(&state, cluster_id, &pinned)
                .await
                .unwrap_or_else(|err| {
                    tracing::warn!(cluster_id, "could not check the cluster's natives: {err:#}");
                    false
                });
            let declined = if emulated {
                state.settings.read().skip_native_java
            } else {
                pinned.vendor == JavaVendor::Microsoft || microsoft_opted_out(&state)
            };
            if declined {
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

            let installed = match oneclient_core::vendor_java_installed(
                &state,
                cluster_id,
                &JavaVendor::Microsoft,
                major,
            )
            .await
            {
                Ok(installed) => installed,
                Err(err) => {
                    tracing::warn!("could not check for a Microsoft Java runtime: {err:#}");
                    false
                }
            };

            let published = if installed {
                None
            } else {
                publishes(&state, major).await
            };
            let switch = Switch::plan(installed, published, emulated)?;
            Some((major, switch, emulated))
        }
    })
    .await;
    let Some((major, switch, emulated)) = offer else {
        return;
    };

    if !claim_ask(cluster_id) {
        return;
    }

    match actions.events().ask(offer_prompt(switch, emulated)).await {
        Ok(Some(chosen)) => match chosen.value {
            MicrosoftJavaAnswer::Install => {
                let refresh = ui_refresh_channel();
                match switch {
                    Switch::Installed => {
                        let body = tf("oneclient.microsoft_java.switched.immediate", &[&major]);
                        unpin_to_automatic(&state, cluster_id, major, body, refresh).await;
                    }
                    Switch::Download => install_and_unpin(cluster_id, major, refresh),
                    Switch::Automatic => {
                        let body = t("oneclient.microsoft_java.switched.automatic").to_owned();
                        unpin_to_automatic(&state, cluster_id, major, body, refresh).await;
                    }
                }
            }
            MicrosoftJavaAnswer::Never if emulated => actions.skip_native_java(),
            MicrosoftJavaAnswer::Never => actions.skip_microsoft_java(),
        },
        Ok(None) => tracing::info!(cluster_id, "Microsoft Java offer dismissed"),
        Err(err) => tracing::warn!(cluster_id, "Microsoft Java offer failed: {err:#}"),
    }
}

fn offer_prompt(switch: Switch, emulated: bool) -> Prompt<MicrosoftJavaAnswer> {
    let title = if emulated {
        "oneclient.microsoft_java.offer.title_emulated"
    } else {
        "oneclient.microsoft_java.offer.title"
    };
    let body = if emulated {
        "oneclient.microsoft_java.offer.body_emulated"
    } else {
        "oneclient.microsoft_java.offer.body"
    };
    let body = match switch {
        Switch::Installed => tf(
            body,
            &[&t("oneclient.microsoft_java.offer.closing.installed")],
        ),
        Switch::Download => tf(
            body,
            &[&t("oneclient.microsoft_java.offer.closing.download")],
        ),
        Switch::Automatic => t("oneclient.microsoft_java.offer.body_emulated_automatic").to_owned(),
    };

    Prompt::new(t(title), body)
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

fn install_and_unpin(cluster_id: ClusterId, major: u32, refresh: UnboundedSender<()>) {
    tokio::spawn(async move {
        let Ok(state) = launcher::state() else { return };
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
                return;
            }
        };

        events.signal(Signal::JavaChanged);
        tracing::info!(cluster_id, version = %runtime.version, "installed a Microsoft runtime");

        let body = tf("oneclient.microsoft_java.switched.next_launch", &[&major]);
        unpin_to_automatic(&state, cluster_id, major, body, refresh).await;
    });
}

async fn unpin_to_automatic(
    state: &Arc<LauncherState>,
    cluster_id: ClusterId,
    major: u32,
    switched: String,
    refresh: UnboundedSender<()>,
) {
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
            events
                .notify(t("oneclient.microsoft_java.switched.title"))
                .body(switched)
                .send();
        }
        // Only when installation was successfull and the cluster is not pointing to the new version
        Err(err) => events
            .notify(t("oneclient.microsoft_java.not_switched.title"))
            .body(tf(
                "oneclient.microsoft_java.not_switched.body",
                &[&major, &err],
            ))
            .error()
            .send(),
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

fn offers_off(state: &Arc<LauncherState>) -> bool {
    std::env::var_os("ONECLIENT_DISABLE_JAVA_AUTOINSTALL")
        .is_some_and(|val| val.eq_ignore_ascii_case("1"))
        || !state.settings.read().seen_onboarding
}

fn microsoft_opted_out(state: &Arc<LauncherState>) -> bool {
    oneclient_java::vendors::default_vendor() != JavaVendor::Microsoft
        || state.settings.read().skip_microsoft_java
}

fn claim_ask(cluster_id: ClusterId) -> bool {
    ASKED
        .lock()
        .map(|mut asked| asked.insert(cluster_id))
        .unwrap_or(false)
}

/// `None` when Microsoft could not be asked
async fn publishes(state: &Arc<LauncherState>, major: u32) -> Option<bool> {
    match state
        .java
        .latest_package(&JavaVendor::Microsoft, major)
        .await
    {
        Ok(Some(_)) => Some(true),
        Ok(None) => {
            tracing::info!(major, "Microsoft publishes no build for this host");
            Some(false)
        }
        Err(err) => {
            tracing::warn!("could not reach Microsoft's downloads: {err:#}");
            None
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
    fn an_emulated_pin_goes_back_to_automatic_when_microsoft_has_no_build() {
        assert_eq!(
            Switch::plan(false, Some(false), true),
            Some(Switch::Automatic)
        );
        assert_eq!(Switch::plan(false, Some(false), false), None);
        assert_eq!(Switch::plan(false, None, true), None);
    }
}
