use std::sync::Arc;

use oneclient_cluster::ClusterKind;
use oneclient_common::domain::{GameLoader, PackageUpdateMode};
use oneclient_content::modpacks::is_newer_version;
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use oneclient_events::{Choice, Prompt, Signal};

use crate::LauncherResult;
use crate::clusters::{Cluster, ClusterUpdate};
use crate::game::get_loader_versions;
use crate::state::LauncherState;

pub async fn loader_update_policy(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
) -> LauncherResult<PackageUpdateMode> {
    let mode = flag_dao::get(&state.services.db, cluster.id, ClusterFlag::LoaderUpdate).await?;
    let fallback = if cluster.kind == ClusterKind::OneClient {
        PackageUpdateMode::Automatic
    } else {
        PackageUpdateMode::default()
    };
    Ok(mode
        .as_deref()
        .and_then(PackageUpdateMode::parse)
        .unwrap_or(fallback))
}

pub async fn set_loader_update_policy(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    mode: PackageUpdateMode,
) -> LauncherResult<()> {
    let value = Some(mode.as_str());
    Ok(flag_dao::set(
        &state.services.db,
        cluster_id,
        ClusterFlag::LoaderUpdate,
        value,
    )
    .await?)
}

pub async fn available_loader_update(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
) -> LauncherResult<Option<String>> {
    if !matches!(cluster.mc_loader, GameLoader::Fabric | GameLoader::Ornithe) {
        return Ok(None);
    }

    let mc_version = oneclient_common::version::normalize_mc_version_input(&cluster.mc_version);
    let newest = {
        let mut metadata = state.metadata.lock().await;
        get_loader_versions(
            &mut metadata,
            &state.services.mc(),
            &mc_version,
            cluster.mc_loader,
        )
        .await?
        .into_iter()
        .next()
    };

    Ok(newest.filter(|newest| match &cluster.mc_loader_version {
        Some(pinned) => is_newer_version(newest, pinned),
        None => cluster.kind == ClusterKind::OneClient,
    }))
}

pub async fn set_loader_version(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    version: String,
) -> LauncherResult<Cluster> {
    let cluster = state.clusters.get(cluster_id).await?;
    let skipped = loader_update_policy(state, &cluster).await? == PackageUpdateMode::Automatic;
    if skipped {
        set_loader_update_policy(state, cluster_id, PackageUpdateMode::Skip).await?;
    }
    let cluster = match state
        .clusters
        .update(cluster_id, ClusterUpdate::default().loader_version(version))
        .await
    {
        Ok(cluster) => cluster,
        Err(err) => {
            if skipped {
                set_loader_update_policy(state, cluster_id, PackageUpdateMode::Automatic).await?;
            }
            return Err(err.into());
        }
    };
    if skipped
        && matches!(available_loader_update(state, &cluster).await, Ok(None))
        && state.clusters.get(cluster_id).await?.mc_loader_version == cluster.mc_loader_version
    {
        set_loader_update_policy(state, cluster_id, PackageUpdateMode::Automatic).await?;
    }
    Ok(cluster)
}

pub async fn apply_loader_update(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    version: String,
) -> LauncherResult<Cluster> {
    tracing::info!(cluster_id, %version, "updating the cluster's loader");
    let cluster = state
        .clusters
        .update(cluster_id, ClusterUpdate::default().loader_version(version))
        .await?;
    state.services.events.signal(Signal::ClustersChanged);
    Ok(cluster)
}

pub async fn auto_update_loader(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
) -> LauncherResult<Option<Cluster>> {
    if loader_update_policy(state, cluster).await? != PackageUpdateMode::Automatic {
        return Ok(None);
    }
    let Some(version) = available_loader_update(state, cluster).await? else {
        return Ok(None);
    };
    if loader_update_policy(state, cluster).await? != PackageUpdateMode::Automatic {
        return Ok(None);
    }
    apply_loader_update(state, cluster.id, version)
        .await
        .map(Some)
}

/// The current and newest loader version, when the cluster asks before a
/// loader update and one is out
pub async fn loader_update_offer(
    state: &Arc<LauncherState>,
    cluster_id: i64,
) -> Option<(String, String)> {
    let cluster = state.clusters.get(cluster_id).await.ok()?;
    match loader_update_policy(state, &cluster).await.ok()? {
        PackageUpdateMode::Prompt => {}
        PackageUpdateMode::Automatic | PackageUpdateMode::Skip => return None,
    }
    let current = cluster.mc_loader_version.clone()?;
    match available_loader_update(state, &cluster).await {
        Ok(latest) => latest.map(|latest| (current, latest)),
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not check for a loader update");
            None
        }
    }
}

/// `None` updates once, a mode is remembered for every later launch
pub fn loader_update_prompt(current: &str, latest: &str) -> Prompt<Option<PackageUpdateMode>> {
    Prompt::new(
        "Fabric Loader update",
        format!(
            "Fabric Loader {latest} is available for this instance, which is on {current}. \
             Would you like to update it?"
        ),
    )
    .option(
        Choice::new("loader.update.always", "Always update"),
        Some(PackageUpdateMode::Automatic),
    )
    .option(Choice::primary("loader.update.once", "Update"), None)
    .option(
        Choice::new("loader.update.never", "Never ask again"),
        Some(PackageUpdateMode::Skip),
    )
    .dismiss("Not now")
}

/// Applies an answer to [`loader_update_prompt`]. Remembering always update
/// leaves the update itself to the launch
pub async fn answer_loader_update(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    latest: String,
    answer: Option<PackageUpdateMode>,
) -> LauncherResult<()> {
    match answer {
        None => apply_loader_update(state, cluster_id, latest)
            .await
            .map(drop),
        Some(mode) => set_loader_update_policy(state, cluster_id, mode).await,
    }
}
