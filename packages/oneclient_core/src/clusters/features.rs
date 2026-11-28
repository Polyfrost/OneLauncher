use std::collections::HashSet;

use oneclient_cluster::{Cluster, ClusterStage};
use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::bundles::{self, BundleArchive, BundleFile};
use oneclient_content::modpacks::{MODPACK_BUNDLE_NAME, is_imported_bundle};
use oneclient_content::{ContentCtx, ContentError};
use oneclient_db::dao::{
    artifact as artifact_dao, bundle as catalog_dao, cluster_bundle as bundle_dao,
    cluster_feature::{self as feature_dao, FeatureState},
    cluster_flag::{self as flag_dao, ClusterFlag},
    setting_profile as profile_dao,
};
use oneclient_db::models::{ClusterId, ClusterKind, OverrideType};
use oneclient_events::GroupedProgressSession;

use crate::{LauncherResult, LauncherState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeatureSupport {
    BuiltIn,
    Supported,
    SupportedWithLoaderSwitch(GameLoader),
    Unsupported(UnsupportedReason),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    WrongLoader { supported: GameLoader },
    NoBundlesForVersion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleSelection {
    Defaults,
    Picked(Vec<String>),
}

pub async fn support_for(
    state: &LauncherState,
    mc_version: &str,
    loader: GameLoader,
    has_mods: bool,
) -> FeatureSupport {
    match available_archives(state, mc_version, loader, has_mods).await {
        Ok((support, _)) => support,
        Err(err) => {
            tracing::warn!(%err, mc_version, "could not check OneClient feature support");
            FeatureSupport::Unknown
        }
    }
}

async fn available_archives(
    state: &LauncherState,
    version: &str,
    loader: GameLoader,
    has_mods: bool,
) -> LauncherResult<(FeatureSupport, Vec<BundleArchive>)> {
    let ctx = &state.services.content();
    let mut archives = state.bundles.archives_for(ctx, version, loader).await?;
    archives.retain(|archive| feature_bundle(&archive.manifest.name));
    if !archives.is_empty() {
        return Ok((FeatureSupport::Supported, archives));
    }

    let known = catalog_dao::list_distinct_version_loaders(&ctx.db).await?;
    let preferred = [
        GameLoader::Fabric,
        GameLoader::Ornithe,
        GameLoader::Forge,
        GameLoader::NeoForge,
        GameLoader::Quilt,
        GameLoader::Vanilla,
    ];
    for candidate in preferred
        .into_iter()
        .filter(|&candidate| candidate != loader)
    {
        if !known
            .iter()
            .any(|group| group.mc_version == version && group.mc_loader == candidate as i64)
        {
            continue;
        }
        let mut archives = state.bundles.archives_for(ctx, version, candidate).await?;
        archives.retain(|archive| feature_bundle(&archive.manifest.name));
        if !archives.is_empty() {
            return Ok(if loader == GameLoader::Vanilla && !has_mods {
                (
                    FeatureSupport::SupportedWithLoaderSwitch(candidate),
                    archives,
                )
            } else {
                (
                    FeatureSupport::Unsupported(UnsupportedReason::WrongLoader {
                        supported: candidate,
                    }),
                    Vec::new(),
                )
            });
        }
    }

    let support = if known.is_empty() && state.bundles.catalog_revision() == 0 {
        FeatureSupport::Unknown
    } else {
        FeatureSupport::Unsupported(UnsupportedReason::NoBundlesForVersion)
    };
    Ok((support, Vec::new()))
}

pub async fn cluster_support(
    state: &LauncherState,
    cluster_id: ClusterId,
) -> LauncherResult<FeatureSupport> {
    let cluster = state.clusters.get(cluster_id).await?;
    if cluster.kind == ClusterKind::OneClient {
        return Ok(FeatureSupport::BuiltIn);
    }
    let has_mods = cluster.mc_loader == GameLoader::Vanilla
        && has_mods(&state.services.content(), &cluster, &HashSet::new()).await?;
    Ok(support_for(state, &cluster.mc_version, cluster.mc_loader, has_mods).await)
}

pub async fn enable(
    state: &LauncherState,
    cluster_id: ClusterId,
    selection: BundleSelection,
) -> LauncherResult<()> {
    let cluster = state.clusters.get(cluster_id).await?;
    let progress = GroupedProgressSession::start(
        &state.services.events,
        format!("Setting up {}", cluster.name),
    );
    let result = enable_with_progress(state, cluster_id, selection, &progress).await;
    progress.finish();
    result
}

pub async fn enable_with_progress(
    state: &LauncherState,
    cluster_id: ClusterId,
    selection: BundleSelection,
    progress: &GroupedProgressSession,
) -> LauncherResult<()> {
    if state.games.is_active(cluster_id) {
        return Err(invalid(
            "Close the game before changing OneClient features.",
        ));
    }
    let _launch = state.games.launch_slot().await;
    let _mutation = oneclient_content::packages::exclusive_package_mutation_guard().await;
    let cluster = state.clusters.get(cluster_id).await?;
    ensure_idle(state, &cluster)?;
    let ctx = state.services.content();
    if cluster.kind == ClusterKind::OneClient {
        // Built-in provisioning uses the existing installer and its own package guard.
        drop(_mutation);
        let archives = state
            .bundles
            .archives_for(&ctx, &cluster.mc_version, cluster.mc_loader)
            .await?;
        save_selection(&ctx, cluster_id, &archives, selection).await?;
        bundles::install_cluster_bundles(cluster_id, &state.bundles, Some(progress), &ctx, None)
            .await?;
        return super::apply_bundle_java_override(state, cluster_id, true, true, Some(progress))
            .await;
    }
    if let Some(pending) = feature_dao::get(&ctx.db, cluster_id).await? {
        if pending.phase == "active" && cluster.takes_bundles {
            return Ok(());
        }
        release(state, &cluster, &pending).await?;
    } else if cluster.takes_bundles {
        return Ok(());
    }

    let cluster = state.clusters.get(cluster_id).await?;
    let contains_mods = cluster.mc_loader == GameLoader::Vanilla
        && has_mods(&ctx, &cluster, &HashSet::new()).await?;
    let (support, archives) =
        available_archives(state, &cluster.mc_version, cluster.mc_loader, contains_mods).await?;
    let loader = match support {
        FeatureSupport::Supported => None,
        FeatureSupport::SupportedWithLoaderSwitch(loader) => Some(loader),
        FeatureSupport::Unsupported(UnsupportedReason::WrongLoader { supported }) => {
            return Err(invalid(format!(
                "OneClient features run on {supported} for Minecraft {}.",
                cluster.mc_version
            )));
        }
        FeatureSupport::Unsupported(UnsupportedReason::NoBundlesForVersion) => {
            return Err(invalid(format!(
                "OneClient features are unavailable for Minecraft {}.",
                cluster.mc_version
            )));
        }
        _ => return Err(invalid("The OneClient bundle catalog is unavailable.")),
    };

    let java_profile = cluster.setting_profile_name.clone();
    let java_before = match &java_profile {
        Some(profile) => profile_dao::get_by_name(&ctx.db, profile)
            .await?
            .and_then(|row| row.java_path),
        None => None,
    };
    let previous = FeatureState {
        java_before,
        java_set: None,
        java_profile,
        loader_before: loader.map(|_| cluster.mc_loader as i64),
        loader_version_before: cluster.mc_loader_version.clone(),
        loader_set: loader.map(|loader| loader as i64),
        stage_before: loader.map(|_| cluster.stage as i64),
        phase: "enabling".to_owned(),
    };
    feature_dao::begin(&ctx.db, cluster_id, &previous).await?;

    let result = async {
        if let Some(loader) = loader {
            let version = archives.iter().find_map(|archive| {
                let version = &archive.bundle.loader_version;
                (!version.is_empty()).then_some(version.as_str())
            });
            state
                .clusters
                .set_feature_loader(cluster_id, loader, version, ClusterStage::NotReady)
                .await?;
        }
        save_selection(&ctx, cluster_id, &archives, selection).await?;
        bundles::install_feature_bundles(cluster_id, &archives, Some(progress), &ctx).await?;
        let cluster = state.clusters.get(cluster_id).await?;
        super::java_override::apply_for_cluster(state, &cluster, true, true, Some(progress))
            .await?;
        state.clusters.set_takes_bundles(cluster_id, true).await?;
        feature_dao::set_phase(&ctx.db, cluster_id, "active").await?;
        Ok(())
    }
    .await;

    if let Err(err) = result {
        let cluster = state.clusters.get(cluster_id).await?;
        if let Some(pending) = feature_dao::get(&ctx.db, cluster_id).await?
            && let Err(cleanup) = release(state, &cluster, &pending).await
        {
            tracing::error!(cluster_id, %cleanup, "could not roll back OneClient features");
            return Err(invalid(format!(
                "{err} Feature cleanup could not finish: {cleanup}"
            )));
        }
        return Err(err);
    }

    Ok(())
}

/// What turning the features off does to the instance's loader, when
/// turning them on switched it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderAfterDisable {
    /// It goes back to this loader
    Back(GameLoader),
    /// It stays on this one: the player has added mods of their own since
    Stays(GameLoader),
}

/// Says ahead of time what [`disable`] will do to the loader, by the same
/// rule it uses: back to what it was, unless mods other than OneClient's
/// own are in the instance. `None` when turning them on switched nothing
pub async fn loader_after_disable(
    state: &LauncherState,
    cluster_id: ClusterId,
) -> LauncherResult<Option<LoaderAfterDisable>> {
    let cluster = state.clusters.get(cluster_id).await?;
    let Some(previous) = feature_dao::get(&state.services.db, cluster_id).await? else {
        return Ok(None);
    };
    if previous.loader_set != Some(cluster.mc_loader as i64) {
        return Ok(None);
    }
    let Some(loader) = previous
        .loader_before
        .and_then(|loader| GameLoader::from_repr(loader as u8))
    else {
        return Ok(None);
    };
    let ctx = state.services.content();
    let ours = feature_owned_hashes(&ctx, cluster_id).await?;
    Ok(Some(if has_mods(&ctx, &cluster, &ours).await? {
        LoaderAfterDisable::Stays(cluster.mc_loader)
    } else {
        LoaderAfterDisable::Back(loader)
    }))
}

/// What turning the features off would leave, worked out fresh each time
/// it is asked: the loader, and whether the features are available for
/// what the instance would then be
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisablePreview {
    pub loader: Option<LoaderAfterDisable>,
    /// For the instance's version on the loader it would be left with;
    /// [`FeatureSupport::Unknown`] when that could not be checked
    pub support_after: FeatureSupport,
}

/// [`loader_after_disable`], and whether OneClient's features could be
/// turned back on afterwards
pub async fn disable_preview(
    state: &LauncherState,
    cluster_id: ClusterId,
) -> LauncherResult<DisablePreview> {
    let loader = loader_after_disable(state, cluster_id).await?;
    let cluster = state.clusters.get(cluster_id).await?;
    let left_on = match loader {
        Some(LoaderAfterDisable::Back(loader) | LoaderAfterDisable::Stays(loader)) => loader,
        None => cluster.mc_loader,
    };
    let mods_after = if left_on == GameLoader::Vanilla {
        let ctx = state.services.content();
        let ours = feature_owned_hashes(&ctx, cluster_id).await?;
        has_mods(&ctx, &cluster, &ours).await?
    } else {
        false
    };
    let support_after = support_for(state, &cluster.mc_version, left_on, mods_after).await;
    Ok(DisablePreview {
        loader,
        support_after,
    })
}

/// The artifacts OneClient's features brought into the instance, which
/// turning them off unlinks: not ones the player had before
async fn feature_owned_hashes(ctx: &ContentCtx, id: ClusterId) -> LauncherResult<HashSet<String>> {
    let db = &ctx.db;
    let existing: HashSet<_> = feature_dao::existing_hashes(db, id)
        .await?
        .into_iter()
        .collect();
    let owners: HashSet<_> = feature_dao::bundle_names(db, id)
        .await?
        .into_iter()
        .collect();
    Ok(bundle_dao::list_bundle_tracked(db, id)
        .await?
        .into_iter()
        .filter(|row| {
            row.bundle_name
                .as_ref()
                .is_some_and(|name| feature_bundle(name) && owners.contains(name))
                && !existing.contains(&row.hash)
        })
        .map(|row| row.hash)
        .collect())
}

/// The loader turning the features off would put the instance back on, when
/// turning them on switched it: what `disable` restores, as long as the
/// player has not added mods of their own since
pub async fn loader_before(
    state: &LauncherState,
    cluster_id: ClusterId,
) -> LauncherResult<Option<GameLoader>> {
    let cluster = state.clusters.get(cluster_id).await?;
    let Some(previous) = feature_dao::get(&state.services.db, cluster_id).await? else {
        return Ok(None);
    };
    Ok((previous.loader_set == Some(cluster.mc_loader as i64))
        .then_some(previous.loader_before)
        .flatten()
        .and_then(|loader| GameLoader::from_repr(loader as u8)))
}

pub async fn disable(state: &LauncherState, cluster_id: ClusterId) -> LauncherResult<()> {
    if state.games.is_active(cluster_id) {
        return Err(invalid(
            "Close the game before changing OneClient features.",
        ));
    }
    let _launch = state.games.launch_slot().await;
    let _mutation = oneclient_content::packages::exclusive_package_mutation_guard().await;
    let cluster = state.clusters.get(cluster_id).await?;
    if cluster.kind == ClusterKind::OneClient {
        return Err(invalid(
            "OneClient features are always on for OneClient's own versions.",
        ));
    }
    ensure_idle(state, &cluster)?;

    if let Some(previous) = feature_dao::get(&state.services.db, cluster_id).await? {
        feature_dao::set_phase(&state.services.db, cluster_id, "disabling").await?;
        return release(state, &cluster, &previous).await;
    }
    if cluster.takes_bundles {
        // Older installs did not distinguish borrowed artifacts from feature
        // contributions. Keep their links and let the player manage them.
        state.clusters.set_takes_bundles(cluster_id, false).await?;
    }
    Ok(())
}

/// The launch slot is already held. Complete an interrupted transition using
/// the same local ownership records before the game can use half-applied files.
pub(crate) async fn recover_before_launch(
    state: &LauncherState,
    cluster: &Cluster,
) -> LauncherResult<bool> {
    let db = &state.services.db;
    let Some(previous) = feature_dao::get(db, cluster.id).await? else {
        return Ok(false);
    };
    if previous.phase == "active" && cluster.takes_bundles {
        return Ok(false);
    }
    let _mutation = oneclient_content::packages::exclusive_package_mutation_guard().await;
    release(state, cluster, &previous).await?;
    Ok(true)
}

async fn release(
    state: &LauncherState,
    cluster: &Cluster,
    previous: &FeatureState,
) -> LauncherResult<()> {
    let ctx = state.services.content();
    let db = &ctx.db;
    let id = cluster.id;
    let mut owners: HashSet<_> = feature_dao::bundle_names(db, id)
        .await?
        .into_iter()
        .collect();
    for hash in feature_owned_hashes(&ctx, id).await? {
        bundles::unlink_feature_artifact(id, &hash, &ctx).await?;
    }

    let root = cluster.dir()?;
    // Names are recorded before writing files, including archives with config
    // layers but no artifacts. Pack owners never enter the cleanup.
    owners.retain(|name| feature_bundle(name));
    for name in owners {
        bundles::release_bundle_overrides(&root, &name).await?;
    }

    if let (Some(profile), Some(set)) = (&previous.java_profile, &previous.java_set) {
        profile_dao::restore_java_if_unchanged(db, profile, set, previous.java_before.as_deref())
            .await?;
    }
    flag_dao::clear(db, id, ClusterFlag::BundleJavaOverride).await?;

    if previous.loader_set == Some(cluster.mc_loader as i64)
        && let Some(loader) = previous
            .loader_before
            .and_then(|loader| GameLoader::from_repr(loader as u8))
        && !has_mods(&ctx, cluster, &HashSet::new()).await?
    {
        state
            .clusters
            .set_feature_loader(
                id,
                loader,
                previous.loader_version_before.as_deref(),
                previous
                    .stage_before
                    .and_then(ClusterStage::from_repr)
                    .unwrap_or_default(),
            )
            .await?;
    }

    state.clusters.set_takes_bundles(id, false).await?;
    feature_dao::finish(db, id).await?;
    Ok(())
}

/// Whether the instance has mods, leaving out the artifacts in `ignore`
/// (OneClient's own, when saying ahead of time what turning them off does)
async fn has_mods(
    ctx: &ContentCtx,
    cluster: &Cluster,
    ignore: &HashSet<String>,
) -> LauncherResult<bool> {
    if cluster.linked_modpack_hash.is_some() {
        return Ok(true);
    }
    let artifacts = artifact_dao::list_cluster_artifacts_detailed(&ctx.db, cluster.id).await?;
    if artifacts.iter().any(|artifact| {
        artifact.content_type == ContentType::Mod as i64 && !ignore.contains(&artifact.hash)
    }) {
        return Ok(true);
    }
    let ignored_files: HashSet<String> = artifacts
        .iter()
        .filter(|artifact| ignore.contains(&artifact.hash))
        .map(|artifact| artifact.cluster_file_name.to_ascii_lowercase())
        .collect();
    let mods = cluster.game_dir()?.join(ContentType::Mod.folder_name());
    if polyio::try_exists(&mods).await? {
        let mut entries = polyio::read_dir(mods).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let jar = name.strip_suffix(".disabled").unwrap_or(&name);
            if jar.ends_with(".jar") && !ignored_files.contains(jar) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn ensure_idle(state: &LauncherState, cluster: &Cluster) -> LauncherResult<()> {
    let dir = cluster.game_dir()?;
    if state.games.is_active(cluster.id)
        || state.games.dir_in_use_by(&dir, Some(cluster.id)).is_some()
    {
        return Err(invalid(
            "Close the game before changing OneClient features.",
        ));
    }
    if cluster.stage.is_busy()
        || super::is_resetting(cluster.id)
        || state.games.is_dir_syncing(&dir)
    {
        return Err(invalid(
            "Wait for the current instance operation to finish.",
        ));
    }
    Ok(())
}

fn feature_bundle(name: &str) -> bool {
    name != MODPACK_BUNDLE_NAME && !is_imported_bundle(name)
}

fn invalid(reason: impl Into<String>) -> crate::LauncherError {
    ContentError::InvalidData {
        reason: reason.into(),
    }
    .into()
}

async fn save_selection(
    ctx: &ContentCtx,
    id: ClusterId,
    archives: &[BundleArchive],
    selection: BundleSelection,
) -> LauncherResult<()> {
    if let BundleSelection::Picked(keys) = selection {
        let (overrides, choices) =
            bundle_plan(UNCREATED_CLUSTER, archives, &keys.into_iter().collect());
        bundle_dao::save_overrides(&ctx.db, id, &overrides).await?;
        bundle_dao::save_bundle_choices(&ctx.db, id, &choices).await?;
    }
    Ok(())
}

pub const UNCREATED_CLUSTER: ClusterId = 0;

pub fn pkg_key(cluster_id: ClusterId, bundle_name: &str, package_id: &str) -> String {
    format!("{cluster_id}|{bundle_name}|{package_id}")
}

type BundleOverrides = Vec<(String, String, OverrideType)>;
type BundleChoices = Vec<(String, bool)>;

pub fn bundle_plan(
    cluster_id: i64,
    archives: &[BundleArchive],
    selected: &HashSet<String>,
) -> (BundleOverrides, BundleChoices) {
    let kept = kept_package_ids(cluster_id, archives, selected);
    let in_taken: HashSet<String> = archives
        .iter()
        .filter(|archive| bundle_taken(cluster_id, archive, selected))
        .flat_map(|archive| {
            archive
                .manifest
                .files
                .iter()
                .map(|file| file.kind.package_id())
        })
        .collect();
    let overrides = archives
        .iter()
        .flat_map(|archive| archive_overrides(cluster_id, archive, selected, &kept, &in_taken))
        .collect();
    let choices = archives
        .iter()
        .filter(|archive| !archive.manifest.enabled)
        .map(|archive| {
            let taken = bundle_taken(cluster_id, archive, selected);
            (archive.manifest.name.clone(), taken)
        })
        .collect();
    (overrides, choices)
}

/// True once anything visible in the bundle was taken including one opted-in extra that would otherwise lose its dependencies
pub fn bundle_taken(cluster_id: i64, archive: &BundleArchive, selected: &HashSet<String>) -> bool {
    archive.manifest.files.iter().any(|file| {
        !file.hidden
            && selected.contains(&pkg_key(
                cluster_id,
                &archive.manifest.name,
                &file.kind.package_id(),
            ))
    })
}

/// Bundles overlap deciding each archive alone recorded a removal for a package an accepted bundle was about to install
fn kept_package_ids(
    cluster_id: i64,
    archives: &[BundleArchive],
    selected: &HashSet<String>,
) -> HashSet<String> {
    let mut kept = HashSet::new();

    for archive in archives {
        let takes_hidden = bundle_taken(cluster_id, archive, selected);
        for file in &archive.manifest.files {
            let package_id = file.kind.package_id();
            let wanted = if file.hidden {
                takes_hidden
            } else {
                selected.contains(&pkg_key(cluster_id, &archive.manifest.name, &package_id))
            };
            if wanted {
                kept.insert(package_id);
            }
        }
    }

    kept
}

fn archive_overrides(
    cluster_id: i64,
    archive: &BundleArchive,
    selected: &HashSet<String>,
    kept_elsewhere: &HashSet<String>,
    in_taken: &HashSet<String>,
) -> Vec<(String, String, OverrideType)> {
    let bundle_name = &archive.manifest.name;
    let wants = |file: &BundleFile| {
        selected.contains(&pkg_key(cluster_id, bundle_name, &file.kind.package_id()))
    };

    // Hidden files follow the bundle kept if anything from it was taken dropped if not
    let takes_hidden = bundle_taken(cluster_id, archive, selected);

    let mut overrides = Vec::new();
    for file in &archive.manifest.files {
        let wanted = if file.hidden {
            takes_hidden
        } else {
            wants(file)
        };

        let override_type = match (wanted, file.enabled) {
            // Matches the manifest default nothing to record
            (true, true) | (false, false) => continue,
            // Opting into a mod the bundle ships turned off
            (true, false) => OverrideType::Enabled,
            // Only really declined if no bundle the user took ships the same package
            (false, true) => {
                if kept_elsewhere.contains(&file.kind.package_id()) {
                    continue;
                }
                if takes_hidden {
                    OverrideType::Disabled
                } else if in_taken.contains(&file.kind.package_id()) {
                    continue;
                } else {
                    OverrideType::Removed
                }
            }
        };

        overrides.push((bundle_name.clone(), file.kind.package_id(), override_type));
    }
    overrides
}
