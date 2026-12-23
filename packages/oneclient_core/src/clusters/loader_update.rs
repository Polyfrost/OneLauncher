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
    let db = &state.services.db;
    let previous_pick = flag_dao::get(db, cluster_id, ClusterFlag::LoaderPick).await?;
    flag_dao::set(db, cluster_id, ClusterFlag::LoaderPick, Some(&version)).await?;
    let cluster = match state
        .clusters
        .update(cluster_id, ClusterUpdate::default().loader_version(version))
        .await
    {
        Ok(cluster) => cluster,
        Err(err) => {
            flag_dao::set(
                db,
                cluster_id,
                ClusterFlag::LoaderPick,
                previous_pick.as_deref(),
            )
            .await?;
            if skipped {
                set_loader_update_policy(state, cluster_id, PackageUpdateMode::Automatic).await?;
            }
            return Err(err.into());
        }
    };
    let no_newer = matches!(available_loader_update(state, &cluster).await, Ok(None))
        && state.clusters.get(cluster_id).await?.mc_loader_version == cluster.mc_loader_version;
    if skipped && no_newer {
        set_loader_update_policy(state, cluster_id, PackageUpdateMode::Automatic).await?;
        if matches!(cluster.mc_loader, GameLoader::Fabric | GameLoader::Ornithe) {
            flag_dao::clear(db, cluster_id, ClusterFlag::LoaderPick).await?;
        }
    }
    Ok(cluster)
}

pub(crate) async fn loader_version_offered(
    state: &Arc<LauncherState>,
    mc_version: &str,
    loader: GameLoader,
    version: &str,
) -> bool {
    let mc_version = oneclient_common::version::normalize_mc_version_input(mc_version);
    let offered = {
        let mut metadata = state.metadata.lock().await;
        get_loader_versions(&mut metadata, &state.services.mc(), &mc_version, loader).await
    };
    match offered {
        Ok(offered) if !offered.is_empty() && !offered.iter().any(|v| v == version) => {
            tracing::info!(%loader, version, "the loader version is not offered, leaving it unpinned");
            false
        }
        _ => true,
    }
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

pub enum LoaderCheck {
    Nothing,
    Updated(String),
    Offer(String, String),
}

pub async fn loader_update_check(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    manual: bool,
) -> Option<LoaderCheck> {
    let cluster = state.clusters.get(cluster_id).await.ok()?;
    match loader_update_policy(state, &cluster).await.ok()? {
        PackageUpdateMode::Prompt => {}
        PackageUpdateMode::Skip if manual => {}
        PackageUpdateMode::Automatic if manual => {
            return match auto_update_loader(state, &cluster).await {
                Ok(Some(updated)) => Some(LoaderCheck::Updated(format!(
                    "{} Loader {}",
                    updated.mc_loader,
                    updated.mc_loader_version.unwrap_or_default()
                ))),
                Ok(None) => Some(LoaderCheck::Nothing),
                Err(err) => {
                    tracing::warn!(cluster_id, error = %err, "could not update the loader");
                    None
                }
            };
        }
        PackageUpdateMode::Automatic | PackageUpdateMode::Skip => {
            return Some(LoaderCheck::Nothing);
        }
    }
    let Some(current) = cluster.mc_loader_version.clone() else {
        return Some(LoaderCheck::Nothing);
    };
    match available_loader_update(state, &cluster).await {
        Ok(Some(latest)) => Some(LoaderCheck::Offer(current, latest)),
        Ok(None) => Some(LoaderCheck::Nothing),
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not check for a loader update");
            None
        }
    }
}

pub struct LoaderUpdateText {
    pub title: fn() -> String,
    pub body: fn(&str, &str) -> String,
    pub always: fn() -> String,
    pub once: fn() -> String,
    pub never: fn() -> String,
    pub not_now: fn() -> String,
}

impl LoaderUpdateText {
    pub const ENGLISH: Self = Self {
        title: || "Fabric Loader update".to_string(),
        body: |latest, current| {
            format!(
                "Fabric Loader {latest} is available for this instance, which is on {current}. \
                 Would you like to update it?"
            )
        },
        always: || "Always update".to_string(),
        once: || "Update".to_string(),
        never: || "Never ask again".to_string(),
        not_now: || "Not now".to_string(),
    };
}

/// `None` updates once, a mode is remembered for every later launch
pub fn loader_update_prompt(
    current: &str,
    latest: &str,
    text: &LoaderUpdateText,
) -> Prompt<Option<PackageUpdateMode>> {
    Prompt::new((text.title)(), (text.body)(latest, current))
        .option(
            Choice::new("loader.update.always", (text.always)()),
            Some(PackageUpdateMode::Automatic),
        )
        .option(Choice::primary("loader.update.once", (text.once)()), None)
        .option(
            Choice::new("loader.update.never", (text.never)()),
            Some(PackageUpdateMode::Skip),
        )
        .dismiss((text.not_now)())
}

/// Applies an answer to [`loader_update_prompt`]. Remembering always update
/// leaves the update itself to the launch, unless the check is manual
pub async fn answer_loader_update(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    latest: String,
    answer: Option<PackageUpdateMode>,
    manual: bool,
) -> LauncherResult<()> {
    match answer {
        None => apply_loader_update(state, cluster_id, latest)
            .await
            .map(drop),
        Some(PackageUpdateMode::Automatic) if manual => {
            set_loader_update_policy(state, cluster_id, PackageUpdateMode::Automatic).await?;
            apply_loader_update(state, cluster_id, latest)
                .await
                .map(drop)
        }
        Some(mode) => set_loader_update_policy(state, cluster_id, mode).await,
    }
}
