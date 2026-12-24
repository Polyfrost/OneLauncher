use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::bundle as bundle_catalog_dao;
use oneclient_db::dao::cluster as cluster_dao;
use oneclient_db::dao::cluster_bisect as bisect_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use oneclient_db::dao::cluster_optional_mod as optional_dao;
use oneclient_db::models::ClusterPatch;
use oneclient_db::models::{
    BundleTrackedArtifactRow, ClusterBundleOverrideRow, ClusterRow, OptionalModStatus,
    OverrideType, SeenStatus,
};
use oneclient_events::GroupedProgressChild;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use futures_util::future::{BoxFuture, Shared};
use futures_util::{FutureExt, StreamExt};

use crate::bundles::install::{
    BUNDLE_INSTALL_CONCURRENCY, BundleVersions, accepted_bundles, adopt_external_ids,
    bundle_cluster, cached_bundle_version, decline_unasked_skyblock, detach_artifact,
    disable_was_deliberate, external_ids_by_sha1, find_override, find_user_suppression,
    heal_bundle_activity, heal_restores, hidden_flags, install_package_from_bundle,
    never_installed_files, outdated_user_copies, overrides_outside_declined, prefetch_bundle_file,
    remove_artifact_from_cluster, resolve_bundle_versions, set_artifact_enabled_to, takes_bundle,
};
use crate::bundles::manager::BundlesManager;
use crate::bundles::overrides;
use crate::bundles::types::{
    ApplyBundleUpdatesResult, BundleArchive, BundleFile, BundleFileKind, BundleOptionalPackage,
    BundlePackageAddition, BundlePackageRemoval, BundlePackageUpdate, BundleUpdateCheckResult,
    BundleWithUpdateStatus, FileUpdateStatus, external_bundle_key, managed_bundle_key,
};
use crate::ctx::ContentCtx;
use crate::error::{ContentError, ContentResult};
use crate::modpacks::{MODPACK_BUNDLE_NAME, is_imported_bundle};
use crate::packages::store::{CachedCopy, DownloadMeta, OldVersions, PackageStore, cached_copy};
use crate::packages::types::LinkedArtifactInfo;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};

static CLUSTER_UPDATE_LOCKS: OnceLock<Mutex<HashMap<i64, Arc<AsyncMutex<()>>>>> = OnceLock::new();

type SharedPrefetch = Shared<BoxFuture<'static, Result<(), String>>>;
pub(crate) type SharedVersions = Shared<BoxFuture<'static, Arc<BundleVersions>>>;

pub struct Prefetches {
    running: Mutex<HashMap<String, (SharedPrefetch, GroupedProgressChild)>>,
    permits: Semaphore,
    /// Half of `permits` across every background prefetch, so a launch of
    /// another instance can still download
    background: Semaphore,
}

impl Default for Prefetches {
    fn default() -> Self {
        Self {
            running: Mutex::default(),
            permits: Semaphore::new(BUNDLE_INSTALL_CONCURRENCY),
            background: Semaphore::new(BUNDLE_INSTALL_CONCURRENCY / 2),
        }
    }
}

pub const BUNDLE_APPLY_BUDGET: Duration = Duration::from_secs(60);
pub(crate) const FIRST_BUNDLE_INSTALL_BUDGET: Duration = Duration::from_secs(5 * 60);

fn file_sha1(file: &BundleFile) -> &str {
    match &file.kind {
        BundleFileKind::Managed { sha1, .. } => sha1,
        BundleFileKind::External { file, .. } => &file.sha1,
    }
}

fn prefetch_key(file: &BundleFile) -> String {
    let sha1 = file_sha1(file);
    format!(
        "{}@{}@{sha1}",
        file.kind.bundle_key(),
        file.kind.bundle_version_id()
    )
}

pub(crate) fn lookup_bundle_versions(files: &[BundleFile], ctx: &ContentCtx) -> SharedVersions {
    let files: Vec<BundleFile> = files
        .iter()
        .filter(|file| matches!(file.kind, BundleFileKind::Managed { .. }))
        .cloned()
        .collect();
    let ctx = ctx.clone();
    let task = tokio::spawn(async move { resolve_bundle_versions(&files, &ctx).await });
    async move {
        Arc::new(task.await.unwrap_or_else(|err| {
            tracing::warn!(error = %err, "bundle version lookup did not finish");
            BundleVersions::new()
        }))
    }
    .boxed()
    .shared()
}

fn shared_prefetch(
    file: &BundleFile,
    versions: Option<&SharedVersions>,
    meta: Option<&DownloadMeta>,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> SharedPrefetch {
    let key = prefetch_key(file);
    let mut running = ctx
        .prefetches
        .running
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some((task, source)) = running.get(&key) {
        if let Some(child) = child {
            source.mirror_into(child.clone());
        }
        return task.clone();
    }

    let source = GroupedProgressChild::source(file.display_name(), file.size);
    if let Some(child) = child {
        source.mirror_into(child.clone());
    }
    let task = tokio::spawn({
        let file = file.clone();
        let versions = versions.cloned();
        let meta = meta.cloned();
        let source = source.clone();
        let ctx = ctx.clone();
        let key = key.clone();
        async move {
            let fetched = async {
                let cached = cached_bundle_version(&file, &ctx).await.is_some();
                let batch = match (versions, &file.kind) {
                    (Some(versions), BundleFileKind::Managed { .. }) if !cached => {
                        Some(versions.await)
                    }
                    _ => None,
                };
                let _permit = ctx.prefetches.permits.acquire().await;
                prefetch_bundle_file(&file, batch.as_deref(), meta.as_ref(), Some(&source), &ctx)
                    .await
            }
            .await;
            ctx.prefetches
                .running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key);
            fetched.inspect_err(|err| {
                // Whoever asked for it may have stopped waiting
                tracing::info!(file = %file.display_name(), error = %err, "bundle file download failed");
            })
        }
    });
    let task = async move { task.await.map_err(|err| err.to_string())? }
        .boxed()
        .shared();
    running.insert(key, (task.clone(), source));
    task
}

async fn is_cached(file: &BundleFile, ctx: &ContentCtx) -> bool {
    let sha1 = file_sha1(file);
    matches!(
        cached_copy(&polyio::normalize_hash(sha1), ctx).await,
        Ok(CachedCopy::Intact(_))
    )
}

/// `None` when the file is not there by the deadline. One that already is counts
/// as fetched however late it is
pub(crate) async fn prefetch_until(
    file: &BundleFile,
    versions: Option<&SharedVersions>,
    meta: Option<&DownloadMeta>,
    child: Option<&GroupedProgressChild>,
    deadline: Option<Instant>,
    ctx: &ContentCtx,
) -> Option<Result<(), String>> {
    let expired = || async {
        if is_cached(file, ctx).await {
            return Some(Ok(()));
        }
        if let Some(child) = child {
            child.finish();
        }
        None
    };
    let task = shared_prefetch(file, versions, meta, child, ctx);
    if past(deadline) {
        return expired().await;
    }
    match deadline {
        Some(deadline) => {
            match tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), task).await {
                Ok(fetched) => Some(fetched),
                Err(_) => expired().await,
            }
        }
        None => Some(task.await),
    }
}

fn cluster_lock(cluster_id: i64) -> Arc<AsyncMutex<()>> {
    let locks = CLUSTER_UPDATE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.lock().unwrap_or_else(PoisonError::into_inner);
    map.entry(cluster_id)
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

#[tracing::instrument(level = "debug", skip(bundles, ctx))]
pub async fn check_bundle_updates(
    cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<BundleUpdateCheckResult> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    if !cluster.uses_bundles() {
        return Ok(BundleUpdateCheckResult {
            cluster_id,
            ..Default::default()
        });
    }
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Fabric);
    let archives = bundles
        .archives_for(ctx, &cluster.mc_version, loader)
        .await?;
    follow_version_move(&cluster, &archives, ctx).await?;
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let outdated = outdated_user_copies(cluster_id, &archives, &archives, false, ctx).await?;
    check_bundle_updates_inner(cluster_id, &archives, ctx, &overrides, &outdated).await
}

/// A bundle with no counterpart among `archives` keeps its files and choices,
/// as it may not be published for the new version yet
#[tracing::instrument(level = "debug", skip_all, fields(cluster_id = cluster.id))]
pub(crate) async fn follow_version_move(
    cluster: &ClusterRow,
    archives: &[BundleArchive],
    ctx: &ContentCtx,
) -> ContentResult<()> {
    if archives.is_empty() {
        return Ok(());
    }
    let cluster_id = cluster.id;
    let renamed: HashMap<String, String> = bundle_catalog_dao::list_moved_from(
        &ctx.db,
        cluster_id,
        &cluster.mc_version,
        cluster.mc_loader,
        ContentType::Mod as i64,
    )
    .await?
    .into_iter()
    .filter_map(|(name, category)| {
        let category = category?;
        let to = archives.iter().find(|archive| {
            let candidate = archive.manifest.category.trim();
            candidate.eq_ignore_ascii_case(category.trim())
        })?;
        Some((name, to.manifest.name.clone()))
    })
    .collect();
    if renamed.is_empty() {
        return Ok(());
    }
    adopt_external_ids(cluster_id, archives, ctx).await?;

    let accepted = accepted_bundles(cluster_id, ctx).await?;
    let successor = |name: &str, package_id: &str| {
        archives
            .iter()
            .filter(|archive| {
                let mut files = archive.manifest.files.iter();
                files.any(|file| file.kind.package_id() == package_id)
            })
            .max_by_key(|archive| {
                (
                    renamed.get(name) == Some(&archive.manifest.name),
                    takes_bundle(archive, &accepted),
                )
            })
            .map(|archive| archive.manifest.name.clone())
    };

    let mut overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    overrides
        .sort_by_key(|row| OverrideType::parse(&row.override_type) == Some(OverrideType::Enabled));
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let packages: Vec<(String, String, String)> = overrides
        .into_iter()
        .map(|row| (row.bundle_name, row.package_id))
        .chain(
            tracked
                .into_iter()
                .filter_map(|row| Some((row.bundle_name?, row.package_id?))),
        )
        .filter(|(name, _)| renamed.contains_key(name))
        .filter_map(|(name, package_id)| {
            let to = successor(&name, &package_id)?;
            Some((name, package_id, to))
        })
        .collect();

    bundle_dao::move_to_bundles(
        &ctx.db,
        cluster_id,
        &packages,
        &renamed,
        ContentType::Mod as i64,
    )
    .await?;
    if !packages.is_empty() {
        tracing::info!(
            cluster_id,
            packages = packages.len(),
            "moved bundle choices to the bundles of the new game version"
        );
    }
    Ok(())
}

/// Local only nothing tracked and nothing opted into is a cluster no bundle can
/// update so the catalog never has to be fetched for it
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn cluster_has_bundle_content(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<bool> {
    if bundle_cluster(cluster_id, ctx).await?.is_none() {
        return Ok(false);
    }

    if bundle_dao::has_bundle_tracked(&ctx.db, cluster_id).await? {
        return Ok(true);
    }

    Ok(!bundle_dao::list_overrides(&ctx.db, cluster_id)
        .await?
        .is_empty())
}

/// `outdated` copies count as missing, so their replacements are offered
#[tracing::instrument(level = "debug", skip(archives, ctx, overrides, outdated))]
async fn check_bundle_updates_inner(
    cluster_id: i64,
    archives: &[BundleArchive],
    ctx: &ContentCtx,
    overrides: &[ClusterBundleOverrideRow],
    outdated: &HashSet<String>,
) -> ContentResult<BundleUpdateCheckResult> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).ok_or_else(|| {
        ContentError::InvalidData {
            reason: format!("unknown loader {}", cluster.mc_loader),
        }
    })?;

    let bundle_packages = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let all_linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let all_linked_by_hash: HashMap<String, &LinkedArtifactInfo> =
        all_linked.iter().map(|a| (a.hash.clone(), a)).collect();

    let (all_installed_managed_keys, all_installed_external_hashes) =
        installed_bundle_keys(ctx, &all_linked).await?;

    let tracked_bundle_names: HashSet<String> = bundle_packages
        .iter()
        .filter_map(|bp| bp.bundle_name.clone())
        .collect();
    let loaded_bundle_names: HashSet<String> =
        archives.iter().map(|a| a.manifest.name.clone()).collect();
    let unavailable_tracked: HashSet<String> = tracked_bundle_names
        .into_iter()
        .filter(|name| !loaded_bundle_names.contains(name))
        .collect();

    let delisted_bundles: HashSet<String> = if unavailable_tracked.is_empty() || archives.is_empty()
    {
        HashSet::new()
    } else {
        bundle_catalog_dao::list_delisted_names_for_version_loader(
            &ctx.db,
            &cluster.mc_version,
            loader as i64,
        )
        .await?
        .into_iter()
        .filter(|name| unavailable_tracked.contains(name))
        .collect()
    };

    let overrides_map: HashMap<(String, String), OverrideType> = overrides
        .iter()
        .filter_map(|o| {
            OverrideType::parse(&o.override_type)
                .map(|t| ((o.bundle_name.clone(), o.package_id.clone()), t))
        })
        .collect();

    let mut bundle_versions: HashMap<
        String,
        HashMap<String, (String, crate::bundles::types::BundleFile)>,
    > = HashMap::new();
    let mut hidden_dependency_keys_by_bundle: HashMap<String, HashSet<String>> = HashMap::new();
    let mut hidden_explicit_keys_by_bundle: HashMap<String, HashSet<String>> = HashMap::new();
    let mut shipped_keys_by_bundle: HashMap<String, HashSet<String>> = HashMap::new();
    let mut user_disabled_versions: HashMap<
        (String, String),
        (String, crate::bundles::types::BundleFile),
    > = HashMap::new();

    for archive in archives {
        let mut files_map = HashMap::new();
        let mut hidden_dependency_keys = HashSet::new();
        let mut hidden_explicit_keys = HashSet::new();
        let mut shipped_keys = HashSet::new();

        for file in &archive.manifest.files {
            shipped_keys.insert(file.kind.bundle_key());

            let user_override = overrides_map
                .get(&(archive.manifest.name.clone(), file.kind.package_id()))
                .copied();
            if !crate::bundles::effective_enabled(file, user_override) {
                if user_override == Some(OverrideType::Disabled) {
                    user_disabled_versions.insert(
                        (archive.manifest.name.clone(), file.kind.bundle_key()),
                        (file.kind.bundle_version_id(), file.clone()),
                    );
                }
                continue;
            }
            let key = file.kind.bundle_key();
            files_map.insert(key.clone(), (file.kind.bundle_version_id(), file.clone()));
            if file.hidden {
                hidden_explicit_keys.insert(key);
            }
        }

        for visible_key in files_map.keys() {
            hidden_dependency_keys.remove(visible_key);
        }

        hidden_dependency_keys_by_bundle
            .insert(archive.manifest.name.clone(), hidden_dependency_keys);
        hidden_explicit_keys_by_bundle.insert(archive.manifest.name.clone(), hidden_explicit_keys);
        shipped_keys_by_bundle.insert(archive.manifest.name.clone(), shipped_keys);
        bundle_versions.insert(archive.manifest.name.clone(), files_map);
    }

    let mut subscribed_bundles: HashSet<String> = bundle_packages
        .iter()
        .filter_map(|bp| bp.bundle_name.clone())
        .collect();

    let mut candidate_keys_by_bundle = HashMap::new();
    for archive in archives {
        let Some(files_map) = bundle_versions.get(&archive.manifest.name) else {
            continue;
        };
        let hidden_keys = hidden_dependency_keys_by_bundle
            .get(&archive.manifest.name)
            .cloned()
            .unwrap_or_default();
        let hidden_explicit = hidden_explicit_keys_by_bundle
            .get(&archive.manifest.name)
            .cloned()
            .unwrap_or_default();
        candidate_keys_by_bundle.insert(
            archive.manifest.name.clone(),
            collect_inferable_managed_keys(files_map, &hidden_keys, &hidden_explicit),
        );
    }

    for inferred in infer_bundle_names_from_unique_installed_keys(
        &candidate_keys_by_bundle,
        &all_installed_managed_keys,
    ) {
        subscribed_bundles.insert(inferred);
    }

    let subscribed_bundle_names: Vec<&str> = archives
        .iter()
        .filter(|a| subscribed_bundles.contains(&a.manifest.name))
        .map(|a| a.manifest.name.as_str())
        .collect();

    let external_ids = external_ids_by_sha1(archives);
    let mut updates_available = Vec::new();
    let mut removals_available = Vec::new();
    let suppressors =
        overrides_outside_declined(cluster_id, archives, overrides.to_vec(), ctx).await?;

    for bundle_pkg in &bundle_packages {
        let Some(pkg_id) = &bundle_pkg.package_id else {
            continue;
        };
        let Some(installed_version_id) = &bundle_pkg.bundle_version_id else {
            continue;
        };

        let installed_key =
            bundle_package_key(bundle_pkg, &all_linked_by_hash, &external_ids, pkg_id);

        let Some(bundle_name) = &bundle_pkg.bundle_name else {
            continue;
        };
        if bundle_name == MODPACK_BUNDLE_NAME || is_imported_bundle(bundle_name) {
            continue;
        }

        let mut matched_target = bundle_versions.get(bundle_name).and_then(|files_map| {
            files_map
                .get(&installed_key)
                .map(|(new_version_id, new_file)| {
                    (
                        bundle_name.clone(),
                        new_version_id.clone(),
                        new_file.clone(),
                    )
                })
        });

        if matched_target.is_none() {
            for candidate in &subscribed_bundle_names {
                if *candidate == bundle_name.as_str() {
                    continue;
                }
                if let Some((new_version_id, new_file)) = bundle_versions
                    .get(*candidate)
                    .and_then(|m| m.get(&installed_key))
                {
                    matched_target = Some((
                        (*candidate).to_string(),
                        new_version_id.clone(),
                        new_file.clone(),
                    ));
                    break;
                }
            }
        }

        if matched_target.is_none() {
            matched_target = user_disabled_versions
                .get(&(bundle_name.clone(), installed_key.clone()))
                .map(|(new_version_id, new_file)| {
                    (
                        bundle_name.clone(),
                        new_version_id.clone(),
                        new_file.clone(),
                    )
                });
        }

        if let Some((resolved_bundle_name, new_version_id, new_file)) = matched_target {
            if installed_version_id != &new_version_id {
                updates_available.push(BundlePackageUpdate {
                    cluster_id,
                    installed_hash: bundle_pkg.hash.clone(),
                    installed_version_id: installed_version_id.clone(),
                    bundle_name: resolved_bundle_name,
                    new_version_id,
                    new_file,
                });
            }
        } else {
            if unavailable_tracked.contains(bundle_name) && !delisted_bundles.contains(bundle_name)
            {
                continue;
            }

            let user_disabled = matches!(
                overrides_map.get(&(bundle_name.clone(), pkg_id.clone())),
                Some(OverrideType::Disabled | OverrideType::Removed)
            ) || find_user_suppression(&suppressors, pkg_id)
                == Some(OverrideType::Removed);
            let still_shipped = shipped_keys_by_bundle
                .get(bundle_name)
                .is_some_and(|keys| keys.contains(&installed_key));
            if user_disabled && still_shipped {
                continue;
            }

            let linked = all_linked_by_hash.get(&bundle_pkg.hash);
            removals_available.push(BundlePackageRemoval {
                cluster_id,
                hash: bundle_pkg.hash.clone(),
                package_id: pkg_id.clone(),
                bundle_name: bundle_name.clone(),
                provider: linked.and_then(|i| i.provider),
                project_id: linked
                    .and_then(|i| i.project_id.clone())
                    .or_else(|| Some(pkg_id.clone())),
                display_name: linked.map(|i| {
                    i.display_name
                        .clone()
                        .unwrap_or_else(|| i.file_name.clone())
                }),
            });
        }
    }

    updates_available.retain(|u| {
        let file_id = u.new_file.kind.package_id();
        !matches!(
            overrides_map.get(&(u.bundle_name.clone(), file_id.clone())),
            Some(OverrideType::Removed)
        ) && find_user_suppression(&suppressors, &file_id) != Some(OverrideType::Removed)
    });

    let addition_eligible_bundles = addition_eligible_bundles(
        ctx,
        cluster_id,
        archives,
        &bundle_packages,
        &all_linked,
        overrides,
        &overrides_map,
    )
    .await?;

    let mut additions_available = Vec::new();
    let mut optional_available: Vec<(String, BundleOptionalPackage)> = Vec::new();
    let mut planned_addition_keys = all_installed_managed_keys.clone();
    planned_addition_keys.extend(installed_external_keys(
        &all_installed_external_hashes,
        &bundle_packages,
    ));
    let installed_keys = planned_addition_keys.clone();
    let tracked_hashes: HashSet<&str> = bundle_packages
        .iter()
        .map(|row| row.hash.as_str())
        .collect();
    let live_or_tracked: Vec<_> = all_linked
        .iter()
        .filter(|item| {
            (item.enabled && !outdated.contains(&item.hash))
                || tracked_hashes.contains(item.hash.as_str())
        })
        .collect();
    let (live_managed_keys, _) = installed_bundle_keys(ctx, live_or_tracked).await?;
    planned_addition_keys.retain(|key| !key.starts_with("m:") || live_managed_keys.contains(key));
    let opt_outs = TypeOptOuts::load(
        cluster_id,
        archives,
        &addition_eligible_bundles,
        overrides,
        &installed_keys,
        ctx,
    )
    .await?;

    for archive in archives {
        if !addition_eligible_bundles.contains(&archive.manifest.name) {
            continue;
        }
        let suppressed_types = opt_outs.remember(archive, ctx).await?;

        for file in &archive.manifest.files {
            let suppressed = suppressed_types.contains(&file.content_type());
            let file_id = file.kind.package_id();
            let user_override = overrides_map
                .get(&(archive.manifest.name.clone(), file_id.clone()))
                .copied()
                .or_else(|| find_user_suppression(&suppressors, &file_id));

            let file_key = file.kind.bundle_key();
            let exact_file_installed = matches!(
                &file.kind,
                BundleFileKind::External { file: ext, .. }
                    if planned_addition_keys.contains(&external_bundle_key(&ext.sha1))
            );
            if planned_addition_keys.contains(&file_key) || exact_file_installed {
                continue;
            }

            if find_user_suppression(overrides, &file_id) == Some(OverrideType::Removed) {
                continue;
            }

            if suppressed && user_override.is_none() {
                continue;
            }

            if !crate::bundles::effective_enabled(file, user_override) {
                if user_override.is_none()
                    && file.is_optional_offer()
                    && !optional_available.iter().any(|(key, _)| *key == file_key)
                {
                    optional_available.push((
                        file_key,
                        BundleOptionalPackage {
                            cluster_id,
                            bundle_name: archive.manifest.name.clone(),
                            package_id: file_id,
                            file: file.clone(),
                        },
                    ));
                }
                continue;
            }

            // A bundle shipping the file enabled outranks one shipping it
            // disabled whichever order they happen to be iterated in
            optional_available.retain(|(key, _)| *key != file_key);

            additions_available.push(BundlePackageAddition {
                cluster_id,
                bundle_name: archive.manifest.name.clone(),
                new_file: file.clone(),
            });
            planned_addition_keys.insert(file_key);
        }
    }

    // A bundle listing the outdated file itself by link would bring it back
    // next to its replacement
    let replacing: HashSet<String> = additions_available
        .iter()
        .filter_map(|addition| match &addition.new_file.kind {
            BundleFileKind::Managed { project_id, .. } => Some(project_id.clone()),
            BundleFileKind::External { .. } => None,
        })
        .collect();
    additions_available.retain(|addition| match &addition.new_file.kind {
        BundleFileKind::External { file: ext, .. } if outdated.contains(&ext.sha1) => {
            !all_linked_by_hash
                .get(&ext.sha1)
                .and_then(|info| info.project_id.as_ref())
                .is_some_and(|project_id| replacing.contains(project_id))
        }
        _ => true,
    });

    Ok(BundleUpdateCheckResult {
        cluster_id,
        updates_available,
        removals_available,
        additions_available,
        optional_available: optional_available
            .into_iter()
            .map(|(_, offer)| offer)
            .collect(),
    })
}

#[tracing::instrument(skip(bundles, ctx))]
pub async fn apply_bundle_updates(
    cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
    deadline: Option<Instant>,
) -> ContentResult<ApplyBundleUpdatesResult> {
    let session =
        oneclient_events::GroupedProgressSession::start(&ctx.events, "Updating bundle content");
    let result =
        apply_bundle_updates_with(cluster_id, bundles, ctx, Some(&session), deadline).await;
    if result.is_ok() {
        session.finish();
    } else {
        session.abort();
    }
    result
}

async fn pending_bundle_files(
    cluster: &ClusterRow,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<Vec<BundleFile>> {
    let check = check_bundle_updates(cluster.id, bundles, ctx).await?;
    let mut files: Vec<BundleFile> = check
        .updates_available
        .into_iter()
        .map(|update| update.new_file)
        .chain(
            check
                .additions_available
                .into_iter()
                .map(|addition| addition.new_file),
        )
        .collect();
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Fabric);
    let archives = bundles
        .archives_for(ctx, &cluster.mc_version, loader)
        .await?;
    files.extend(never_installed_files(cluster.id, &archives, ctx).await?);
    let mut seen = HashSet::new();
    files.retain(|file| seen.insert(prefetch_key(file)));
    Ok(files)
}

/// The hashes of the files the next launch of this instance installs
pub async fn pending_bundle_hashes(
    cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<HashSet<String>> {
    let Some(cluster) = bundle_cluster(cluster_id, ctx).await? else {
        return Ok(HashSet::new());
    };
    Ok(pending_bundle_files(&cluster, bundles, ctx)
        .await?
        .iter()
        .map(|file| polyio::normalize_hash(file_sha1(file)))
        .collect())
}

/// Downloads the cluster's pending bundle files into the package cache without
/// installing them, so the launch finds them there. Returns how many failed
#[tracing::instrument(level = "debug", skip(bundles, ctx))]
pub async fn prefetch_bundle_updates(
    cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<usize> {
    let Some(cluster) = bundle_cluster(cluster_id, ctx).await? else {
        return Ok(0);
    };
    if bisect_dao::is_active(&ctx.db, cluster_id).await? {
        return Ok(0);
    }

    let mut files = pending_bundle_files(&cluster, bundles, ctx).await?;
    if files.is_empty() {
        return Ok(0);
    }
    files.sort_by_key(|file| std::cmp::Reverse(file.size));

    tracing::info!(
        cluster_id,
        files = files.len(),
        "downloading bundle updates ahead of the next launch"
    );
    let meta = &bundles.download_meta(&cluster).await;
    let versions = &lookup_bundle_versions(&files, ctx);
    let failed = futures_util::stream::iter(files)
        .map(|file| async move {
            let _slot = ctx.prefetches.background.acquire().await;
            shared_prefetch(&file, Some(versions), Some(meta), None, ctx).await
        })
        .buffer_unordered(usize::MAX)
        .filter(|fetched| std::future::ready(fetched.is_err()))
        .count()
        .await;
    Ok(failed)
}

pub(crate) fn past(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() >= deadline)
}

/// The caller holds the package mutation guard; taking it again here could
/// wait behind a writer that is itself waiting for the caller
///
/// The caller owns `session`'s lifetime
/// sharing one across clusters makes a batch surface as a single notification
#[tracing::instrument(skip(bundles, ctx, session))]
pub async fn apply_bundle_updates_with(
    cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
    session: Option<&oneclient_events::GroupedProgressSession>,
    deadline: Option<Instant>,
) -> ContentResult<ApplyBundleUpdatesResult> {
    let Some(cluster) = bundle_cluster(cluster_id, ctx).await? else {
        return Ok(ApplyBundleUpdatesResult::default());
    };
    let meta = &bundles.download_meta(&cluster).await;

    if bisect_dao::is_active(&ctx.db, cluster_id).await? {
        tracing::info!(
            cluster_id,
            "holding bundle updates while a mod bisect is running"
        );
        return Ok(ApplyBundleUpdatesResult::default());
    }

    let lock = cluster_lock(cluster_id);
    let _guard = lock.lock().await;

    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Fabric);
    let archives = &bundles
        .archives_for(ctx, &cluster.mc_version, loader)
        .await?;
    follow_version_move(&cluster, archives, ctx).await?;
    // Must run first
    // the check below never consults `enabled` so unrecorded disables would
    // read as healthy and be left untouched
    heal_bundle_activity(cluster_id, archives, ctx).await?;
    decline_unasked_skyblock(&cluster, archives, ctx).await?;
    let outdated = outdated_user_copies(cluster_id, archives, archives, false, ctx).await?;

    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let check =
        check_bundle_updates_inner(cluster_id, archives, ctx, &overrides, &outdated).await?;
    let suppressing = overrides_outside_declined(cluster_id, archives, overrides, ctx).await?;

    tracing::info!(
        cluster_id,
        updates = check.updates_available.len(),
        additions = check.additions_available.len(),
        removals = check.removals_available.len(),
        "applying bundle updates"
    );

    let mut result = ApplyBundleUpdatesResult::default();

    let has_downloads =
        !check.updates_available.is_empty() || !check.additions_available.is_empty();
    if let Some(s) = session.filter(|_| has_downloads) {
        let count = (check.updates_available.len() + check.additions_available.len()) as u64;
        let bytes: u64 = check
            .updates_available
            .iter()
            .map(|u| u.new_file.size.max(1))
            .chain(
                check
                    .additions_available
                    .iter()
                    .map(|a| a.new_file.size.max(1)),
            )
            .sum();
        s.expect(oneclient_events::TaskCategory::Packages, count, bytes);
    }

    let mut to_fetch: Vec<BundleFile> = check
        .updates_available
        .iter()
        .map(|u| u.new_file.clone())
        .chain(check.additions_available.iter().map(|a| a.new_file.clone()))
        .collect();
    // Largest first. Six fetches run at once and the phase waits for the last
    // one, so a large file that starts late becomes a tail the small ones have
    // already finished in front of. Started first, it overlaps them instead.
    to_fetch.sort_by_key(|file| std::cmp::Reverse(file.size));
    let versions = &lookup_bundle_versions(&to_fetch, ctx);
    let fetched = futures_util::stream::iter(to_fetch.into_iter().map(|file| async move {
        let child = session.map(|s| {
            let c = s.child(
                file.display_name(),
                file.size.max(1),
                oneclient_events::TaskCategory::Packages,
            );
            c.set_phase(oneclient_events::TaskPhase::Downloading);
            c
        });
        let Some(fetched) = prefetch_until(
            &file,
            Some(versions),
            Some(meta),
            child.as_ref(),
            deadline,
            ctx,
        )
        .await
        else {
            return (file, None);
        };
        if let Some(child) = child {
            child.finish();
        }
        (file, Some(fetched))
    }))
    .buffer_unordered(BUNDLE_INSTALL_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;

    for (file, fetched) in fetched {
        match fetched {
            Some(Ok(())) => {}
            Some(Err(err)) => {
                tracing::warn!(
                    cluster_id,
                    package_id = %file.kind.package_id(),
                    error = %err,
                    "bundle download failed"
                );
                result
                    .downloads_failed
                    .push(format!("{}: {err}", file.display_name()));
                result.stopped_early = true;
            }
            None => {
                result
                    .downloads_failed
                    .push(format!("{}: ran out of time", file.display_name()));
                result.stopped_early = true;
                result.timed_out = true;
            }
        }
    }

    if result.stopped_early {
        tracing::warn!(
            cluster_id,
            "bundle content not fully downloaded, nothing applied; the cluster keeps its current content"
        );
        return Ok(result);
    }

    let feature_managed = super::install::feature_managed(cluster_id, ctx).await?;
    let existing_hashes: HashSet<_> = if feature_managed {
        oneclient_db::dao::cluster_feature::existing_hashes(&ctx.db, cluster_id)
            .await?
            .into_iter()
            .collect()
    } else {
        HashSet::new()
    };
    let on_before: HashSet<String> = if has_downloads {
        PackageStore::list_linked_artifacts(cluster_id, ctx)
            .await?
            .into_iter()
            .filter(|artifact| artifact.enabled)
            .map(|artifact| artifact.hash)
            .collect()
    } else {
        HashSet::new()
    };
    let wants = match PackageStore::get_cluster(cluster_id, ctx).await {
        Ok(cluster) => crate::modpacks::imported_wants(&cluster).await,
        Err(_) => Vec::new(),
    };
    for removal in check.removals_available {
        if existing_hashes.contains(&removal.hash) {
            continue;
        }
        if let Ok(true) =
            crate::modpacks::hand_to_wanting_pack(cluster_id, &removal.hash, &wants, ctx).await
        {
            continue;
        }
        // Keeps the user's choice, as a later bundle can ship the mod again
        match detach_artifact(cluster_id, &removal.hash, ctx).await {
            Ok(()) => result.removals_applied.push(removal),
            Err(err) => {
                tracing::warn!(
                    cluster_id,
                    package_id = %removal.package_id,
                    error = %format!("{err:#}"),
                    "bundle removal failed"
                );
                result
                    .removals_failed
                    .push(format!("{}: {err:#}", removal.package_id));
            }
        }
    }

    for update in check.updates_available {
        if existing_hashes.contains(&update.installed_hash) {
            continue;
        }
        // An update that stays off must not take the user's own copy with it
        let stays_off = !on_before.contains(&update.installed_hash)
            && disable_was_deliberate(find_user_suppression(
                &suppressing,
                &update.new_file.kind.package_id(),
            ));
        let old = if stays_off {
            OldVersions::Keep
        } else {
            OldVersions::Drop
        };
        let applied = match install_update_file(
            &update.new_file,
            update.cluster_id,
            &update.bundle_name,
            meta,
            old,
            Some(&update.installed_hash),
            feature_managed,
            ctx,
        )
        .await
        {
            Ok(Some(hash)) => reconcile_update(&update, &hash, &suppressing, &on_before, ctx).await,
            Ok(None) => continue,
            Err(err) => Err(err),
        };
        match applied {
            Ok(()) => result.updates_applied.push(update),
            Err(err) => {
                tracing::warn!(
                    cluster_id,
                    package_id = %update.new_file.kind.package_id(),
                    from = %update.installed_version_id,
                    to = %update.new_version_id,
                    error = %format!("{err:#}"),
                    "bundle update failed"
                );
                result
                    .updates_failed
                    .push(format!("{}: {err:#}", update.new_file.display_name()));
            }
        }
    }

    for addition in check.additions_available {
        let applied = match install_update_file(
            &addition.new_file,
            addition.cluster_id,
            &addition.bundle_name,
            meta,
            OldVersions::DropShared(&outdated),
            None,
            feature_managed,
            ctx,
        )
        .await
        {
            Ok(Some(hash)) => {
                reconcile_addition(&addition, &hash, &suppressing, &on_before, ctx).await
            }
            Ok(None) => continue,
            Err(err) => Err(err),
        };
        match applied {
            Ok(()) => result.additions_applied.push(addition),
            Err(err) => {
                let file_id = addition.new_file.kind.package_id();
                tracing::warn!(
                    cluster_id,
                    package_id = %file_id,
                    error = %format!("{err:#}"),
                    "bundle addition failed"
                );
                result.additions_failed.push(format!("{file_id}: {err:#}"));
            }
        }
    }

    let applied_something =
        !result.updates_applied.is_empty() || !result.additions_applied.is_empty();
    result.optional_available =
        settle_optional_offers(cluster_id, check.optional_available, applied_something, ctx).await;

    {
        let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
        let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Fabric);
        if let Ok(archives) = bundles.archives_for(ctx, &cluster.mc_version, loader).await {
            let accepted = accepted_bundles(cluster_id, ctx).await?;
            for archive in archives.iter().filter(|a| takes_bundle(a, &accepted)) {
                let sync = if feature_managed {
                    super::install::extract_bundle_overrides_for_cluster(archive, cluster_id, ctx)
                        .await
                } else {
                    overrides::sync_bundle_overrides(
                        &archive.bundle.path,
                        &archive.manifest.name,
                        &cluster,
                        Some(&ctx.events),
                    )
                    .await
                    .map(|_| ())
                };
                if let Err(err) = sync {
                    tracing::warn!(
                        bundle = %archive.manifest.name,
                        error = %err,
                        "failed to sync bundle overrides during update"
                    );
                }
            }
        }
    }

    let failures =
        result.updates_failed.len() + result.removals_failed.len() + result.additions_failed.len();
    if failures == 0 {
        sync_cluster_loader_version_from_bundles(cluster_id, bundles, ctx).await?;
    }

    Ok(result)
}

async fn install_update_file(
    file: &BundleFile,
    cluster_id: i64,
    bundle: &str,
    meta: &DownloadMeta,
    old: OldVersions<'_>,
    replacing: Option<&str>,
    feature_managed: bool,
    ctx: &ContentCtx,
) -> ContentResult<Option<String>> {
    if !feature_managed {
        return install_package_from_bundle(
            file,
            cluster_id,
            bundle,
            true,
            old,
            Some(meta),
            None,
            ctx,
        )
        .await
        .map(Some);
    }

    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    oneclient_db::dao::cluster_feature::record_bundle(&ctx.db, cluster_id, bundle).await?;
    super::feature_install::link(&cluster, bundle, file, meta, None, ctx, replacing).await
}

#[tracing::instrument(level = "debug", skip_all, fields(cluster_id, offers = offers.len()))]
async fn settle_optional_offers(
    cluster_id: i64,
    offers: Vec<BundleOptionalPackage>,
    applied_something: bool,
    ctx: &ContentCtx,
) -> Vec<BundleOptionalPackage> {
    let queued = match optional_dao::list_pending(&ctx.db, cluster_id).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                cluster_id,
                error = %err,
                "could not read the optional mod queue, leaving it untouched"
            );
            return offers;
        }
    };

    let has_new_offer = offers
        .iter()
        .any(|offer| !queued.iter().any(|row| row.package_id == offer.package_id));

    if applied_something || has_new_offer {
        queue_optional_offers(cluster_id, &offers, ctx).await;
    }

    // Everything here was already queued, so it has been reported once
    // already reporting it again would re-notify on every app start
    if !has_new_offer {
        return Vec::new();
    }

    let skipped: HashSet<&str> = queued
        .iter()
        .filter(|row| row.status() == OptionalModStatus::Skipped)
        .map(|row| row.package_id.as_str())
        .collect();

    offers
        .into_iter()
        .filter(|offer| !skipped.contains(offer.package_id.as_str()))
        .collect()
}

#[tracing::instrument(level = "debug", skip_all, fields(cluster_id, offers = offers.len()))]
async fn queue_optional_offers(
    cluster_id: i64,
    offers: &[BundleOptionalPackage],
    ctx: &ContentCtx,
) {
    for offer in offers {
        if let Err(err) = optional_dao::queue(
            &ctx.db,
            cluster_id,
            &offer.bundle_name,
            &offer.package_id,
            &offer.file.kind.bundle_version_id(),
        )
        .await
        {
            tracing::warn!(
                cluster_id,
                package_id = %offer.package_id,
                error = %err,
                "failed to queue an optional mod offer"
            );
        }
    }

    let offered: Vec<String> = offers
        .iter()
        .map(|offer| offer.package_id.clone())
        .collect();
    if let Err(err) = optional_dao::retain(&ctx.db, cluster_id, &offered).await {
        tracing::warn!(cluster_id, error = %err, "failed to prune stale optional mod offers");
    }
}

async fn settle_bundle_file(
    cluster_id: i64,
    hash: &str,
    suppression: Option<OverrideType>,
    already_on: bool,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    if already_on {
        PackageStore::set_artifact_enabled_to(cluster_id, hash, true, ctx).await?;
    } else {
        set_artifact_enabled_to(cluster_id, hash, !disable_was_deliberate(suppression), ctx)
            .await?;
    }
    Ok(())
}

#[tracing::instrument(level = "debug", skip_all, fields(cluster_id = update.cluster_id, bundle = %update.bundle_name, new_version = %update.new_version_id))]
async fn reconcile_update(
    update: &BundlePackageUpdate,
    hash: &str,
    overrides: &[ClusterBundleOverrideRow],
    on_before: &HashSet<String>,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let file_id = update.new_file.kind.package_id();
    let suppression = find_user_suppression(overrides, &file_id);
    let already_on = on_before.contains(hash) || on_before.contains(&update.installed_hash);
    settle_bundle_file(update.cluster_id, hash, suppression, already_on, ctx).await?;

    if hash != update.installed_hash {
        artifact_dao::set_seen_status(&ctx.db, update.cluster_id, hash, SeenStatus::Updated)
            .await?;
        remove_artifact_from_cluster(update.cluster_id, &update.installed_hash, false, ctx).await?;
    }

    Ok(())
}

#[tracing::instrument(level = "debug", skip_all, fields(cluster_id = addition.cluster_id, bundle = %addition.bundle_name))]
async fn reconcile_addition(
    addition: &BundlePackageAddition,
    hash: &str,
    overrides: &[ClusterBundleOverrideRow],
    on_before: &HashSet<String>,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let file_id = addition.new_file.kind.package_id();
    let suppression = find_override(overrides, &addition.bundle_name, &file_id)
        .or_else(|| find_user_suppression(overrides, &file_id));
    settle_bundle_file(
        addition.cluster_id,
        hash,
        suppression,
        on_before.contains(hash),
        ctx,
    )
    .await?;

    artifact_dao::set_seen_status(&ctx.db, addition.cluster_id, hash, SeenStatus::New).await?;

    Ok(())
}

#[tracing::instrument(level = "debug", skip(bundles, ctx))]
async fn sync_cluster_loader_version_from_bundles(
    cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Fabric);
    let bundle_packages = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let all_linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let archives = bundles
        .archives_for(ctx, &cluster.mc_version, loader)
        .await?;

    let (managed_keys, _) = installed_bundle_keys(ctx, &all_linked).await?;
    let subscribed: HashSet<String> = bundle_packages
        .iter()
        .filter_map(|bp| bp.bundle_name.clone())
        .chain(infer_subscribed_from_archives(
            &archives,
            &HashMap::new(),
            &managed_keys,
        ))
        .collect();

    let target = select_highest_loader_version(
        archives
            .iter()
            .filter(|a| subscribed.contains(&a.manifest.name))
            .map(|a| a.manifest.loader_version.as_str()),
    );

    let Some(target) = target else {
        return Ok(());
    };

    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let kept = keeps_chosen_loader(&cluster, ctx).await?;
    if cluster
        .mc_loader_version
        .as_deref()
        .is_some_and(|current| compare_version_like(current, &target).is_ge())
    {
        if kept {
            flag_dao::clear(&ctx.db, cluster_id, ClusterFlag::LoaderPick).await?;
        }
        return Ok(());
    }
    if kept {
        return Ok(());
    }

    cluster_dao::update(
        &ctx.db,
        cluster_id,
        &ClusterPatch {
            mc_loader_version: Some(Some(target)),
            ..Default::default()
        },
    )
    .await?;

    Ok(())
}

async fn keeps_chosen_loader(cluster: &ClusterRow, ctx: &ContentCtx) -> ContentResult<bool> {
    let pick = flag_dao::get(&ctx.db, cluster.id, ClusterFlag::LoaderPick).await?;
    Ok(pick.is_some() && pick == cluster.mc_loader_version)
}

#[tracing::instrument(level = "debug", skip(bundles, ctx))]
pub async fn get_bundles_with_update_status(
    cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<Vec<BundleWithUpdateStatus>> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    if !cluster.uses_bundles() {
        return Ok(Vec::new());
    }
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Fabric);
    let bundle_packages = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let all_linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let all_linked_by_hash: HashMap<String, &LinkedArtifactInfo> =
        all_linked.iter().map(|a| (a.hash.clone(), a)).collect();

    let archives = bundles
        .archives_for(ctx, &cluster.mc_version, loader)
        .await?;
    let external_ids = external_ids_by_sha1(&archives);

    let mut installed_map: HashMap<String, &BundleTrackedArtifactRow> = HashMap::new();
    for bundle_pkg in &bundle_packages {
        let Some(pkg_id) = &bundle_pkg.package_id else {
            continue;
        };
        let key = bundle_package_key(bundle_pkg, &all_linked_by_hash, &external_ids, pkg_id);
        installed_map.insert(key, bundle_pkg);
    }

    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let overrides_map: HashMap<(String, String), OverrideType> = overrides
        .iter()
        .filter_map(|o| {
            OverrideType::parse(&o.override_type)
                .map(|t| ((o.bundle_name.clone(), o.package_id.clone()), t))
        })
        .collect();

    // Same liveness the updater uses so an untracked older install is not hidden from the list while it still takes on new files
    let live_bundles = addition_eligible_bundles(
        ctx,
        cluster_id,
        &archives,
        &bundle_packages,
        &all_linked,
        &overrides,
        &overrides_map,
    )
    .await?;
    let accepted = accepted_bundles(cluster_id, ctx).await?;
    // Kept apart from `live_bundles` so awaiting a first install alone gives no opt-out ownership
    let awaiting_install = bundles_awaiting_first_install(
        &archives,
        &bundle_packages,
        &all_linked_by_hash,
        &overrides_map,
        &accepted,
        &live_bundles,
    );

    let (installed_managed_keys, installed_external_hashes) =
        installed_bundle_keys(ctx, &all_linked).await?;
    let mut installed_keys = installed_managed_keys;
    installed_keys.extend(installed_external_keys(
        &installed_external_hashes,
        &bundle_packages,
    ));
    let opt_outs = TypeOptOuts::load(
        cluster_id,
        &archives,
        &live_bundles,
        &overrides,
        &installed_keys,
        ctx,
    )
    .await?;
    let mut results = Vec::new();

    for archive in archives {
        let mut files = Vec::new();
        let mut has_updates = false;

        for file in &archive.manifest.files {
            let new_version_id = file.kind.bundle_version_id();
            let status = if let Some(installed) = installed_map.get(&file.kind.bundle_key()) {
                let installed_version = installed.bundle_version_id.as_deref().unwrap_or("");
                if installed_version == new_version_id {
                    FileUpdateStatus::UpToDate
                } else {
                    has_updates = true;
                    FileUpdateStatus::UpdateAvailable {
                        installed_version_id: installed_version.to_string(),
                        new_version_id,
                    }
                }
            } else if matches!(
                overrides_map.get(&(archive.manifest.name.clone(), file.kind.package_id())),
                Some(OverrideType::Removed)
            ) {
                FileUpdateStatus::RemovedByUser
            } else {
                FileUpdateStatus::NotInstalled
            };
            files.push((file.clone(), status));
        }

        let awaiting_types = awaiting_install.get(&archive.manifest.name);
        let opted_in_types =
            if live_bundles.contains(&archive.manifest.name) || awaiting_types.is_some() {
                let suppressed = opt_outs.suppressed(&archive, awaiting_types);
                archive
                    .manifest
                    .files
                    .iter()
                    .map(|f| f.content_type())
                    .filter(|ct| !suppressed.contains(ct))
                    .collect()
            } else {
                HashSet::new()
            };

        results.push(BundleWithUpdateStatus {
            opted_in_types,
            taken: takes_bundle(&archive, &accepted),
            archive,
            files,
            has_updates,
        });
    }

    Ok(results)
}

fn bundle_package_key(
    bundle_pkg: &BundleTrackedArtifactRow,
    linked: &HashMap<String, &LinkedArtifactInfo>,
    external_ids: &HashMap<String, String>,
    package_id: &str,
) -> String {
    if package_id == bundle_pkg.hash {
        return external_bundle_key(
            external_ids
                .get(package_id)
                .map_or(package_id, String::as_str),
        );
    }
    let provider = linked.get(&bundle_pkg.hash).and_then(|info| info.provider);
    if provider.is_none() && external_ids.values().any(|id| id == package_id) {
        external_bundle_key(package_id)
    } else {
        managed_bundle_key(provider.unwrap_or(ProviderId::Modrinth), package_id)
    }
}

/// Keys both the exact file and the id it was tracked under so a GitHub-hosted file still counts as installed once the bundle moves to a newer release
fn installed_external_keys(
    hashes: &HashSet<String>,
    bundle_packages: &[BundleTrackedArtifactRow],
) -> HashSet<String> {
    let tracked_package_by_hash: HashMap<&str, &str> = bundle_packages
        .iter()
        .filter_map(|bp| Some((bp.hash.as_str(), bp.package_id.as_deref()?)))
        .collect();
    hashes
        .iter()
        .flat_map(|hash| {
            std::iter::once(hash.as_str())
                .chain(tracked_package_by_hash.get(hash.as_str()).copied())
        })
        .map(external_bundle_key)
        .collect()
}

fn keys_shipped_by_several_bundles<'a>(
    archives: impl IntoIterator<Item = &'a BundleArchive>,
) -> HashSet<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();

    for archive in archives {
        let mut seen: HashSet<String> = HashSet::new();
        for file in &archive.manifest.files {
            let key = file.kind.bundle_key();
            if seen.insert(key.clone()) {
                *counts.entry(key).or_default() += 1;
            }
        }
    }

    counts
        .into_iter()
        .filter_map(|(key, count)| (count > 1).then_some(key))
        .collect()
}

struct TypeOptOuts<'a> {
    cluster_id: i64,
    overrides: &'a [ClusterBundleOverrideRow],
    stray_overrides: Vec<ClusterBundleOverrideRow>,
    installed_keys: &'a HashSet<String>,
    shared_keys: HashSet<String>,
    remembered: HashMap<String, HashSet<ContentType>>,
}

impl<'a> TypeOptOuts<'a> {
    async fn load(
        cluster_id: i64,
        archives: &[BundleArchive],
        live: &HashSet<String>,
        overrides: &'a [ClusterBundleOverrideRow],
        installed_keys: &'a HashSet<String>,
        ctx: &ContentCtx,
    ) -> ContentResult<Self> {
        let shipped: HashSet<(&str, String)> = archives
            .iter()
            .flat_map(|a| {
                a.manifest
                    .files
                    .iter()
                    .map(|f| (a.manifest.name.as_str(), f.kind.package_id()))
            })
            .collect();
        let stray_overrides = overrides
            .iter()
            .filter(|o| !shipped.contains(&(o.bundle_name.as_str(), o.package_id.clone())))
            .filter(|o| !is_imported_bundle(&o.bundle_name))
            .cloned()
            .collect();

        let mut remembered: HashMap<String, HashSet<ContentType>> = HashMap::new();
        for (bundle_name, content_type) in
            bundle_dao::list_type_opt_outs(&ctx.db, cluster_id).await?
        {
            if let Some(ct) = ContentType::from_repr(content_type as u8) {
                remembered.entry(bundle_name).or_default().insert(ct);
            }
        }

        Ok(Self {
            cluster_id,
            overrides,
            stray_overrides,
            installed_keys,
            shared_keys: keys_shipped_by_several_bundles(
                archives.iter().filter(|a| live.contains(&a.manifest.name)),
            ),
            remembered,
        })
    }

    /// `awaiting_install` counts files of the types launch installs for the
    /// first time, which on an installed type would override the user's opt-out
    fn signals(
        &self,
        archive: &BundleArchive,
        awaiting_install: Option<&HashSet<ContentType>>,
    ) -> (HashSet<ContentType>, HashSet<ContentType>) {
        let bundle_name = &archive.manifest.name;
        let mut all_suppressed: HashMap<ContentType, bool> = HashMap::new();

        for file in archive.manifest.files.iter().filter(|f| !f.hidden) {
            let package_id = file.kind.package_id();
            let override_type = find_override(self.overrides, bundle_name, &package_id)
                .or_else(|| find_user_suppression(&self.stray_overrides, &package_id));
            let key = file.kind.bundle_key();
            let installed = self.installed_keys.contains(&key)
                || matches!(&file.kind, BundleFileKind::External { file: ext, .. }
                    if self.installed_keys.contains(&external_bundle_key(&ext.sha1)));
            let awaited = file.enabled
                && awaiting_install.is_some_and(|types| types.contains(&file.content_type()));
            if override_type.is_none() && !installed && !awaited {
                continue;
            }
            if self.shared_keys.contains(&key) {
                continue;
            }

            let suppressed = matches!(
                override_type,
                Some(OverrideType::Disabled | OverrideType::Removed)
            );
            let entry = all_suppressed.entry(file.content_type()).or_insert(true);
            *entry = *entry && suppressed;
        }

        let seen = all_suppressed.keys().copied().collect();
        let suppressed = all_suppressed
            .into_iter()
            .filter_map(|(ct, all)| all.then_some(ct))
            .collect();
        (seen, suppressed)
    }

    fn suppressed(
        &self,
        archive: &BundleArchive,
        awaiting_install: Option<&HashSet<ContentType>>,
    ) -> HashSet<ContentType> {
        let (seen, mut suppressed) = self.signals(archive, awaiting_install);
        suppressed.extend(
            self.remembered
                .get(&archive.manifest.name)
                .into_iter()
                .flatten()
                .filter(|ct| !seen.contains(ct)),
        );
        suppressed
    }

    async fn remember(
        &self,
        archive: &BundleArchive,
        ctx: &ContentCtx,
    ) -> ContentResult<HashSet<ContentType>> {
        let bundle_name = &archive.manifest.name;
        let (seen, suppressed) = self.signals(archive, None);
        let remembered = self.remembered.get(bundle_name);

        for ct in &seen {
            let opted_out = suppressed.contains(ct);
            if opted_out != remembered.is_some_and(|r| r.contains(ct)) {
                bundle_dao::set_type_opt_out(
                    &ctx.db,
                    self.cluster_id,
                    bundle_name,
                    *ct as i64,
                    opted_out,
                )
                .await?;
            }
        }

        Ok(self.suppressed(archive, None))
    }
}

/// Stricter than subscription
/// emptying a bundle is how a user opts out and an absent override is not
/// consent for a file that did not exist back then
#[tracing::instrument(level = "debug", skip_all)]
async fn addition_eligible_bundles(
    ctx: &ContentCtx,
    cluster_id: i64,
    archives: &[BundleArchive],
    bundle_packages: &[BundleTrackedArtifactRow],
    all_linked: &[LinkedArtifactInfo],
    overrides: &[ClusterBundleOverrideRow],
    overrides_map: &HashMap<(String, String), OverrideType>,
) -> ContentResult<HashSet<String>> {
    let live: Vec<_> = all_linked.iter().filter(|item| item.enabled).collect();
    let (live_managed_keys, _) = installed_bundle_keys(ctx, live).await?;

    let mut eligible = live_bundle_names(bundle_packages, overrides);
    if !bisect_dao::is_active(&ctx.db, cluster_id).await? {
        eligible.extend(bundles_launch_heals(archives, bundle_packages, overrides));
    }
    eligible.extend(infer_subscribed_from_archives(
        archives,
        overrides_map,
        &live_managed_keys,
    ));
    let accepted = accepted_bundles(cluster_id, ctx).await?;
    eligible.retain(|name| {
        !archives
            .iter()
            .any(|archive| archive.manifest.name == *name && !takes_bundle(archive, &accepted))
    });

    Ok(eligible)
}

/// The content types of each taken bundle that launch installs for the first
/// time, kept only while launch installs at least one file of them. A bundle
/// with copies tracked counts only while live so emptying it stays an opt-out
fn bundles_awaiting_first_install(
    archives: &[BundleArchive],
    bundle_packages: &[BundleTrackedArtifactRow],
    linked: &HashMap<String, &LinkedArtifactInfo>,
    overrides_map: &HashMap<(String, String), OverrideType>,
    accepted: &HashSet<String>,
    live: &HashSet<String>,
) -> HashMap<String, HashSet<ContentType>> {
    let mut installed: HashMap<&str, HashSet<ContentType>> = HashMap::new();
    for row in bundle_packages {
        if let Some(name) = row.bundle_name.as_deref() {
            installed
                .entry(name)
                .or_default()
                .extend(linked.get(&row.hash).map(|info| info.content_type));
        }
    }

    archives
        .iter()
        .filter(|archive| takes_bundle(archive, accepted))
        .filter(|archive| {
            live.contains(&archive.manifest.name)
                || !installed.contains_key(archive.manifest.name.as_str())
        })
        .filter_map(|archive| {
            let tracked = installed.get(archive.manifest.name.as_str());
            let types: HashSet<ContentType> = archive
                .manifest
                .files
                .iter()
                .map(|file| file.content_type())
                .filter(|ct| !tracked.is_some_and(|types| types.contains(ct)))
                .collect();
            archive
                .manifest
                .files
                .iter()
                .any(|file| {
                    let choice = overrides_map
                        .get(&(archive.manifest.name.clone(), file.kind.package_id()))
                        .copied();
                    types.contains(&file.content_type())
                        && crate::bundles::effective_enabled(file, choice)
                })
                .then(|| (archive.manifest.name.clone(), types))
        })
        .collect()
}

fn live_bundle_names(
    bundle_packages: &[BundleTrackedArtifactRow],
    overrides: &[ClusterBundleOverrideRow],
) -> HashSet<String> {
    bundle_packages
        .iter()
        .filter(|bp| bp.enabled != 0)
        .filter_map(|bp| bp.bundle_name.clone())
        .chain(
            overrides
                .iter()
                .filter(|o| OverrideType::parse(&o.override_type) == Some(OverrideType::Enabled))
                .map(|o| o.bundle_name.clone()),
        )
        .collect()
}

/// Launch heals one archive at a time in archive order, so a switched-off
/// package shared by two bundles goes to the earlier one. Launch drops a
/// declined bundle's own overrides before healing which never changes the
/// outcome for a taken bundle since that one still reads them
fn bundles_launch_heals(
    archives: &[BundleArchive],
    bundle_packages: &[BundleTrackedArtifactRow],
    overrides: &[ClusterBundleOverrideRow],
) -> HashSet<String> {
    let mut live_packages: HashSet<String> = bundle_packages
        .iter()
        .filter(|row| row.enabled != 0)
        .filter_map(|row| row.package_id.clone())
        .collect();
    let mut healed = HashSet::new();

    for archive in archives {
        let hidden = hidden_flags(std::slice::from_ref(archive));
        for row in bundle_packages {
            if let Some((bundle_name, package_id, _)) =
                heal_restores(row, &hidden, overrides, &live_packages)
            {
                live_packages.insert(package_id.to_string());
                healed.insert(bundle_name.to_string());
            }
        }
    }

    healed
}

#[tracing::instrument(level = "debug", skip_all)]
async fn installed_bundle_keys<'a>(
    ctx: &ContentCtx,
    linked: impl IntoIterator<Item = &'a LinkedArtifactInfo>,
) -> ContentResult<(HashSet<String>, HashSet<String>)> {
    let mut managed = HashSet::new();
    let mut external = HashSet::new();

    for item in linked {
        if let Some(release) = artifact_dao::get_release_by_hash(&ctx.db, &item.hash).await? {
            let provider =
                ProviderId::from_repr(release.provider as u8).unwrap_or(ProviderId::Modrinth);
            managed.insert(managed_bundle_key(provider, &release.project_id));
        } else {
            external.insert(item.hash.clone());
        }
    }

    Ok((managed, external))
}

fn collect_inferable_managed_keys(
    bundle_files_map: &HashMap<String, (String, crate::bundles::types::BundleFile)>,
    hidden_dependency_keys: &HashSet<String>,
    hidden_explicit_keys: &HashSet<String>,
) -> HashSet<String> {
    bundle_files_map
        .keys()
        .filter(|key| {
            key.starts_with("m:")
                && !hidden_dependency_keys.contains(*key)
                && !hidden_explicit_keys.contains(*key)
        })
        .cloned()
        .collect()
}

fn infer_bundle_names_from_unique_installed_keys(
    candidate_keys_by_bundle: &HashMap<String, HashSet<String>>,
    all_installed_managed_keys: &HashSet<String>,
) -> HashSet<String> {
    let mut key_occurrence_count: HashMap<String, usize> = HashMap::new();
    for candidate_keys in candidate_keys_by_bundle.values() {
        for key in candidate_keys {
            *key_occurrence_count.entry(key.clone()).or_default() += 1;
        }
    }

    candidate_keys_by_bundle
        .iter()
        .filter_map(|(bundle_name, candidate_keys)| {
            let has_unique = candidate_keys.iter().any(|key| {
                all_installed_managed_keys.contains(key)
                    && key_occurrence_count.get(key).copied().unwrap_or_default() == 1
            });
            if has_unique {
                Some(bundle_name.clone())
            } else {
                None
            }
        })
        .collect()
}

fn infer_subscribed_from_archives(
    archives: &[BundleArchive],
    overrides_map: &HashMap<(String, String), OverrideType>,
    managed_keys: &HashSet<String>,
) -> HashSet<String> {
    let mut candidate_keys_by_bundle = HashMap::new();
    for archive in archives {
        let mut keys = HashSet::new();
        for file in &archive.manifest.files {
            let user_override = overrides_map
                .get(&(archive.manifest.name.clone(), file.kind.package_id()))
                .copied();
            if !crate::bundles::effective_enabled(file, user_override) {
                continue;
            }
            if let BundleFileKind::Managed {
                provider,
                project_id,
                ..
            } = &file.kind
                && !file.hidden
            {
                keys.insert(managed_bundle_key(*provider, project_id));
            }
        }
        candidate_keys_by_bundle.insert(archive.manifest.name.clone(), keys);
    }
    infer_bundle_names_from_unique_installed_keys(&candidate_keys_by_bundle, managed_keys)
}

fn compare_version_segment(left: &str, right: &str) -> Ordering {
    match (left.parse::<u64>(), right.parse::<u64>()) {
        (Ok(left_num), Ok(right_num)) => left_num.cmp(&right_num),
        (Ok(_), Err(_)) => Ordering::Greater,
        (Err(_), Ok(_)) => Ordering::Less,
        (Err(_), Err(_)) => left.cmp(right),
    }
}

pub(crate) fn compare_version_like(left: &str, right: &str) -> Ordering {
    let left_segments: Vec<String> = left
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let right_segments: Vec<String> = right
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();

    for index in 0..left_segments.len().max(right_segments.len()) {
        match (left_segments.get(index), right_segments.get(index)) {
            (Some(left_segment), Some(right_segment)) => {
                let cmp = compare_version_segment(left_segment, right_segment);
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => break,
        }
    }
    Ordering::Equal
}

fn select_highest_loader_version<'a>(
    versions: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    versions
        .into_iter()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .max_by(|left, right| compare_version_like(left, right))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use oneclient_events::{
        Event, EventBus, GroupedProgressEvent, GroupedProgressSession, ProgressEvent, TaskCategory,
    };
    use oneclient_net::{NetConfig, RequestClient};
    use std::path::Path;
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::bundles::BundleError;
    use crate::bundles::install::batch_key;
    use crate::bundles::types::BundleFileType;
    use crate::packages::provider::PackageProviderRegistry;
    use crate::packages::types::{ExternalFile, VersionDetail, VersionFile};

    async fn test_ctx(dir: &Path) -> (ContentCtx, EventBus, UnboundedReceiver<Event>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let ctx = ContentCtx::new(
            oneclient_db::connect(dir.join("test.db")).await.unwrap(),
            RequestClient::new(NetConfig::default()).unwrap(),
            events.clone(),
            PackageProviderRegistry::new(),
            Default::default(),
        );
        (ctx, events, rx)
    }

    fn unreachable_file() -> BundleFile {
        BundleFile {
            enabled: true,
            hidden: false,
            path: "mods/unreachable.jar".to_string(),
            size: 1,
            file_type: BundleFileType::Normal,
            kind: BundleFileKind::External {
                file: ExternalFile {
                    name: "unreachable.jar".to_string(),
                    url: "unsupported://example.invalid/unreachable.jar".to_string(),
                    sha1: "not a hash".to_string(),
                    size: 1,
                    content_type: ContentType::Mod,
                },
                id: Some("unreachable".to_string()),
                meta: None,
            },
        }
    }

    #[tokio::test]
    async fn a_download_leaves_finishing_its_progress_to_the_caller() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, events, mut rx) = test_ctx(dir.dir_path()).await;
        let file = unreachable_file();
        let session = GroupedProgressSession::start(&events, "test");
        let child = session.child("unreachable.jar", 1, TaskCategory::Packages);

        assert!(
            shared_prefetch(&file, None, None, Some(&child), &ctx)
                .await
                .is_err()
        );

        while let Ok(event) = rx.try_recv() {
            assert!(
                !matches!(
                    event,
                    Event::Progress(ProgressEvent::Grouped(
                        GroupedProgressEvent::FinishChild { .. }
                    ))
                ),
                "the caller still has its install to report on"
            );
        }
    }

    #[tokio::test]
    async fn an_external_file_does_not_wait_for_the_version_lookup() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, _events, _rx) = test_ctx(dir.dir_path()).await;
        let never: SharedVersions = futures_util::future::pending().boxed().shared();

        let fetched = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            shared_prefetch(&unreachable_file(), Some(&never), None, None, &ctx),
        )
        .await;

        assert!(fetched.expect("waited for the lookup").is_err());
    }

    #[tokio::test]
    async fn a_managed_file_downloads_with_the_version_from_the_batch() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, _events, _rx) = test_ctx(dir.dir_path()).await;
        let sha1 = polyio::sha1_bytes(b"jar");
        let jar = dir.dir_path().join("mod.jar");
        tokio::fs::write(&jar, b"jar").await.unwrap();
        artifact_dao::insert_artifact(
            &ctx.db,
            &sha1,
            ContentType::Mod as i64,
            &jar.to_string_lossy(),
            "mod.jar",
            Some(3),
        )
        .await
        .unwrap();
        let version = VersionDetail {
            version_id: "aaa".to_string(),
            project_id: "project".to_string(),
            name: String::new(),
            version_number: String::new(),
            changelog: None,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            published: chrono::Utc::now(),
            downloads: 0,
            files: vec![VersionFile {
                sha1: sha1.clone(),
                url: String::new(),
                file_name: "mod.jar".to_string(),
                primary: true,
                size: 3,
                fingerprint: None,
            }],
            dependencies: Vec::new(),
        };
        let batch = Arc::new(BundleVersions::from([(
            batch_key(ProviderId::Modrinth, "aaa"),
            Ok(version),
        )]));
        let versions: SharedVersions = futures_util::future::ready(batch).boxed().shared();

        let fetched = shared_prefetch(
            &managed_file("aaa", &sha1),
            Some(&versions),
            None,
            None,
            &ctx,
        )
        .await;

        assert_eq!(fetched, Ok(()));
    }

    #[tokio::test]
    async fn waiting_for_the_version_lookup_takes_no_download_slot() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, _events, _rx) = test_ctx(dir.dir_path()).await;
        let (started, waiting) = tokio::sync::oneshot::channel();
        let never: SharedVersions = async move {
            let _ = started.send(());
            std::future::pending().await
        }
        .boxed()
        .shared();

        let _task = shared_prefetch(&managed_file("aaa", "a"), Some(&never), None, None, &ctx);
        waiting.await.unwrap();

        assert_eq!(
            ctx.prefetches.permits.available_permits(),
            BUNDLE_INSTALL_CONCURRENCY
        );
    }

    #[tokio::test]
    async fn a_failed_download_can_be_tried_again() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, _events, _rx) = test_ctx(dir.dir_path()).await;
        let file = unreachable_file();

        assert!(
            shared_prefetch(&file, None, None, None, &ctx)
                .await
                .is_err()
        );
        assert!(ctx.prefetches.running.lock().unwrap().is_empty());

        let retry = shared_prefetch(&file, None, None, None, &ctx);
        assert_eq!(ctx.prefetches.running.lock().unwrap().len(), 1);
        assert!(retry.await.is_err());
    }

    fn managed_file(version_id: &str, sha1: &str) -> BundleFile {
        BundleFile {
            enabled: true,
            hidden: false,
            path: "mods/managed.jar".to_string(),
            size: 1,
            file_type: BundleFileType::Normal,
            kind: BundleFileKind::Managed {
                provider: ProviderId::Modrinth,
                project_id: "project".to_string(),
                version_id: version_id.to_string(),
                sha1: sha1.to_string(),
            },
        }
    }

    #[tokio::test]
    async fn each_distinct_file_gets_its_own_download() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, _events, _rx) = test_ctx(dir.dir_path()).await;
        let _held = ctx
            .prefetches
            .permits
            .acquire_many(BUNDLE_INSTALL_CONCURRENCY as u32)
            .await
            .unwrap();

        let mut other_project = managed_file("v1", "aaaa");
        let mut other_provider = managed_file("v1", "aaaa");
        if let BundleFileKind::Managed { project_id, .. } = &mut other_project.kind {
            *project_id = "other".to_string();
        }
        if let BundleFileKind::Managed { provider, .. } = &mut other_provider.kind {
            *provider = ProviderId::CurseForge;
        }
        let mut external_revision = unreachable_file();
        if let BundleFileKind::External { file, .. } = &mut external_revision.kind {
            file.sha1 = "another hash".to_string();
        }

        for file in [
            managed_file("v1", "aaaa"),
            managed_file("v1", "bbbb"),
            managed_file("v2", "aaaa"),
            managed_file("v1", "aaaa"),
            other_project,
            other_provider,
            unreachable_file(),
            external_revision,
        ] {
            drop(shared_prefetch(&file, None, None, None, &ctx));
        }

        assert_eq!(ctx.prefetches.running.lock().unwrap().len(), 7);
    }

    #[tokio::test]
    async fn a_session_joining_a_running_download_sees_its_progress() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, events, mut rx) = test_ctx(dir.dir_path()).await;
        let file = unreachable_file();
        let session = GroupedProgressSession::start(&events, "test");
        let joiner = session.child("joiner", 10, TaskCategory::Packages);

        let _started = shared_prefetch(&file, None, None, None, &ctx);
        let _joined = shared_prefetch(&file, None, None, Some(&joiner), &ctx);
        let source = ctx.prefetches.running.lock().unwrap()[&prefetch_key(&file)]
            .1
            .clone();
        source.set_progress(5, Some(10));

        let mut joiner_id = None;
        let mut joiner_progress = None;
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::Progress(ProgressEvent::Grouped(GroupedProgressEvent::AddChild {
                    child_id,
                    label,
                    ..
                })) if label == "joiner" => joiner_id = Some(child_id),
                Event::Progress(ProgressEvent::Grouped(GroupedProgressEvent::UpdateChild {
                    child_id,
                    current,
                    ..
                })) if Some(child_id) == joiner_id => joiner_progress = Some(current),
                _ => {}
            }
        }
        assert_eq!(joiner_progress, Some(5));
    }

    #[tokio::test]
    async fn a_download_past_the_deadline_starts_without_waiting() {
        let dir = polyio::tempdir().await.unwrap();
        let (ctx, events, mut rx) = test_ctx(dir.dir_path()).await;
        let session = GroupedProgressSession::start(&events, "test");
        let _held = ctx
            .prefetches
            .permits
            .acquire_many(BUNDLE_INSTALL_CONCURRENCY as u32)
            .await
            .unwrap();

        let results = crate::bundles::install::install_bundle_files(
            vec![unreachable_file()],
            1,
            "Bundle",
            true,
            OldVersions::Drop,
            Some(&session),
            None,
            &ctx,
            Some(Instant::now()),
        )
        .await;

        assert!(matches!(
            results.as_slice(),
            [(
                _,
                Err(crate::ContentError::Bundle(BundleError::StillDownloading))
            )]
        ));
        assert_eq!(ctx.prefetches.running.lock().unwrap().len(), 1);
        let finished = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|event| {
                matches!(
                    event,
                    Event::Progress(ProgressEvent::Grouped(
                        GroupedProgressEvent::FinishChild { .. }
                    ))
                )
            })
            .count();
        assert_eq!(finished, 1, "a skipped file must not hold its reservation");
    }
}
