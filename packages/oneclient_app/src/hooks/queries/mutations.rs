use freya::query::{Mutation, MutationCapability, QueriesStorage, UseMutation, use_mutation};
use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::LiveSync;
use oneclient_core::clusters::Cluster;
use oneclient_core::clusters::features::{self, BundleSelection};
use oneclient_db::models::{ClusterId, ClusterKind};
use std::path::PathBuf;

use super::bundles::{
    AvailableBundlesQuery, BundleOverridesQuery, BundleUpdatesQuery, BundlesWithStatusQuery,
    FeatureSupportQuery, ImportedModpacksQuery, ModpackSourcesQuery, OnboardingBundlesQuery,
};
use super::cluster_content::{
    ClusterContentQuery, FolderPacksQuery, MigratableRoutesQuery, ShadowedModsQuery,
};
use super::clusters::{ListClustersQuery, SharedGroupsQuery};
use super::package_updates::PackageUpdatesQuery;
use super::settings_profiles::{
    ClusterProfileQuery, ClusterSettingsQuery, GameProfileQuery, ListNamedProfilesQuery,
};
use crate::i18n::{t, tf};

async fn timed(step: &'static str, fut: impl std::future::Future<Output = ()>) {
    let started = std::time::Instant::now();
    fut.await;
    tracing::debug!(
        target: "oneclient_app::perf",
        step,
        ms = started.elapsed().as_millis() as u64,
        "invalidate step"
    );
}

pub async fn invalidate_cluster_queries() {
    let started = std::time::Instant::now();
    QueriesStorage::<FeatureSupportQuery>::invalidate_all().await;
    timed(
        "cluster_content",
        QueriesStorage::<ClusterContentQuery>::invalidate_all(),
    )
    .await;
    timed(
        "folder_packs",
        QueriesStorage::<FolderPacksQuery>::invalidate_all(),
    )
    .await;
    timed(
        "shadowed_mods",
        QueriesStorage::<ShadowedModsQuery>::invalidate_all(),
    )
    .await;
    timed(
        "bundle_overrides",
        QueriesStorage::<BundleOverridesQuery>::invalidate_all(),
    )
    .await;
    timed(
        "bundles_with_status",
        QueriesStorage::<BundlesWithStatusQuery>::invalidate_all(),
    )
    .await;
    // Onboarding can open before OneClient's own versions are created; without
    // this its list stays empty and nothing can be matched to them
    timed(
        "onboarding_bundles",
        QueriesStorage::<OnboardingBundlesQuery>::invalidate_all(),
    )
    .await;
    timed(
        "migratable_routes",
        QueriesStorage::<MigratableRoutesQuery>::invalidate_all(),
    )
    .await;
    timed(
        "shared_groups",
        QueriesStorage::<SharedGroupsQuery>::invalidate_all(),
    )
    .await;
    timed(
        "clusters",
        QueriesStorage::<ListClustersQuery>::invalidate_all(),
    )
    .await;
    timed(
        "bundle_updates",
        QueriesStorage::<BundleUpdatesQuery>::invalidate_all(),
    )
    .await;
    timed(
        "available_bundles",
        QueriesStorage::<AvailableBundlesQuery>::invalidate_all(),
    )
    .await;
    timed(
        "package_updates",
        QueriesStorage::<PackageUpdatesQuery>::invalidate_all(),
    )
    .await;
    timed("bisect", super::bisect::invalidate_bisect_queries()).await;
    timed(
        "modpack_sources",
        QueriesStorage::<ModpackSourcesQuery>::invalidate_all(),
    )
    .await;
    timed(
        "imported_modpacks",
        QueriesStorage::<ImportedModpacksQuery>::invalidate_all(),
    )
    .await;
    tracing::debug!(
        target: "oneclient_app::perf",
        ms = started.elapsed().as_millis() as u64,
        "cluster queries invalidated"
    );
}

/// Split out of [`invalidate_cluster_queries`] so an install can wait for just
/// this before dropping its busy flag
pub async fn invalidate_cluster_content_queries() {
    crate::hooks::cloud_sync_signal(crate::hooks::CloudSignal::Changed(None));
    QueriesStorage::<ClusterContentQuery>::invalidate_all().await;
    QueriesStorage::<MigratableRoutesQuery>::invalidate_all().await;
}

/// Everything [`invalidate_cluster_queries`] does bar the cluster list and the
/// cached package updates neither of which an enabled flag can move
/// The bundle queries do move a toggle writes a bundle override and both read
/// those back
async fn invalidate_enabled_flag_queries() {
    timed(
        "cluster_content",
        QueriesStorage::<ClusterContentQuery>::invalidate_all(),
    )
    .await;
    timed(
        "bundle_overrides",
        QueriesStorage::<BundleOverridesQuery>::invalidate_all(),
    )
    .await;
    timed(
        "bundles_with_status",
        QueriesStorage::<BundlesWithStatusQuery>::invalidate_all(),
    )
    .await;
    timed(
        "bundle_updates",
        QueriesStorage::<BundleUpdatesQuery>::invalidate_all(),
    )
    .await;
}

pub async fn invalidate_after_cli() {
    invalidate_cluster_queries().await;
    invalidate_profile_queries().await;
    super::java::invalidate_java_queries().await;
    super::logs::invalidate_logs_queries().await;
    super::screenshots::invalidate_screenshots_queries().await;
    super::storage::invalidate_storage_queries().await;
    super::storage::invalidate_leftovers_queries().await;
    super::worlds::invalidate_all_world_queries().await;
    super::auth::invalidate_auth_queries(None).await;
}

pub async fn invalidate_profile_queries() {
    QueriesStorage::<ListNamedProfilesQuery>::invalidate_all().await;
    QueriesStorage::<GameProfileQuery>::invalidate_all().await;
    QueriesStorage::<ClusterProfileQuery>::invalidate_all().await;
    QueriesStorage::<ClusterSettingsQuery>::invalidate_all().await;
    QueriesStorage::<ListClustersQuery>::invalidate_all().await;
}

pub(crate) async fn take_bundles(
    actions: &crate::hooks::Actions,
    state: &std::sync::Arc<oneclient_core::LauncherState>,
    cluster_id: ClusterId,
    name: &str,
    batch: Option<(usize, usize)>,
    bundles: &[String],
) {
    if bundles.is_empty() {
        return;
    }
    if let Err(reason) = set_up_bundles(state, cluster_id, name, batch, Some(bundles)).await {
        actions
            .notify(tf("oneclient.mutations.take_bundles_failed", &[&name]))
            .body(reason)
            .error()
            .send();
    }
}

/// "Setting up X", and which one of how many it is in a batch of imports
pub(crate) fn setting_up_title(name: &str, batch: Option<(usize, usize)>) -> String {
    match batch {
        Some((position, total)) if total > 1 => tf(
            "oneclient.mutations.setting_up_batch",
            &[&name, &position, &total],
        ),
        _ => tf("oneclient.mutations.setting_up", &[&name]),
    }
}

async fn set_up_bundles(
    state: &std::sync::Arc<oneclient_core::LauncherState>,
    cluster_id: ClusterId,
    name: &str,
    batch: Option<(usize, usize)>,
    selected: Option<&[String]>,
) -> Result<(), String> {
    let state = state.clone();
    let title = setting_up_title(name, batch);
    let selection = match selected {
        Some(keys) => BundleSelection::Picked(keys.to_vec()),
        _ => BundleSelection::Defaults,
    };
    crate::launcher::off_ui(async move {
        let progress =
            oneclient_events::GroupedProgressSession::start(&state.services.events, title);
        let result = features::enable_with_progress(&state, cluster_id, selection, &progress).await;
        if result.is_ok() {
            progress.finish();
        } else {
            progress.abort();
        }
        result.map_err(|err| err.to_string())
    })
    .await
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ClusterMutation;

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum ClusterAction {
    SetFeatures {
        cluster_id: ClusterId,
        on: bool,
    },
    SetArtifactEnabled {
        cluster_id: ClusterId,
        hash: String,
        enabled: bool,
    },
    RemoveArtifact {
        cluster_id: ClusterId,
        hash: String,
    },
    RemoveBundlePackageFromDisk {
        cluster_id: ClusterId,
        hash: String,
    },
    SetFolderPackEnabled {
        cluster_id: ClusterId,
        content_type: ContentType,
        name: String,
        enabled: bool,
    },
    RemoveFolderPack {
        cluster_id: ClusterId,
        content_type: ContentType,
        name: String,
        enabled: bool,
    },
    DeleteBundledArtifact {
        cluster_id: ClusterId,
        hash: String,
    },
    SetBundlePackageEnabled {
        cluster_id: ClusterId,
        bundle_name: String,
        package_id: String,
        enabled: bool,
        /// Manifest default matching it clears the override contradicting it
        /// writes `Enabled` / `Disabled`
        manifest_default: bool,
    },
    SetBundlePackageRemoved {
        cluster_id: ClusterId,
        bundle_name: String,
        package_id: String,
        hash: Option<String>,
        removed: bool,
    },
    SetDirTarget {
        cluster_id: ClusterId,
        target: oneclient_core::clusters::DirTarget,
        create: bool,
    },
    DeleteSharedGroup {
        name: String,
    },
    SetSharedPacks {
        cluster_id: ClusterId,
        enabled: bool,
    },
    VerifyFiles {
        cluster_id: ClusterId,
    },
    CreateInstance {
        kind: ClusterKind,
        name: String,
        mc_version: String,
        mc_loader: GameLoader,
        mc_loader_version: Option<String>,
        description: Option<String>,
        tags: Vec<String>,
        cover_source: Option<PathBuf>,
        bundles: Option<Vec<String>>,
        require_bundles: bool,
        dedicated: bool,
        shared_group: Option<String>,
    },
    UpdateInstance {
        cluster_id: ClusterId,
        name: String,
        description: Option<String>,
        tags: Vec<String>,
        cover_source: Option<PathBuf>,
        clear_cover: bool,
    },
    DeleteInstance {
        cluster_id: ClusterId,
    },
    DuplicateInstance {
        cluster_id: ClusterId,
    },
    ResetInstance {
        cluster_id: ClusterId,
    },
    Batch(Vec<ClusterAction>),
}

impl ClusterAction {
    /// The instance this action takes a package out of, which no install may be using meanwhile
    fn removes_from(&self) -> Option<ClusterId> {
        match self {
            Self::RemoveArtifact { cluster_id, .. }
            | Self::RemoveBundlePackageFromDisk { cluster_id, .. }
            | Self::DeleteBundledArtifact { cluster_id, .. }
            | Self::SetBundlePackageRemoved {
                cluster_id,
                removed: true,
                ..
            } => Some(*cluster_id),
            _ => None,
        }
    }
}

impl ClusterMutation {
    pub async fn run_detached(action: ClusterAction) -> Result<Option<ClusterId>, String> {
        let result = Self.run(&action).await;
        Self.on_settled(&action, &result).await;
        result
    }

    /// Runs one action. [`MutationCapability::run`] holds the instance guard a removal needs.
    async fn apply(&self, keys: &ClusterAction) -> Result<Option<ClusterId>, String> {
        let started = std::time::Instant::now();
        let state = crate::launcher::state().map_err(|e| e.to_string())?;
        let services = &state.services;
        let content = &state.services.content();
        let notify_deferred = |live: LiveSync, cluster_id: ClusterId| {
            if live == LiveSync::Deferred && state.games.is_active(cluster_id) {
                services
                    .events
                    .notify(t("oneclient.mutations.deferred.title"))
                    .body(t("oneclient.mutations.deferred.body"))
                    .send();
            }
        };
        let mut created = None;
        let _package_mutation = if matches!(
            keys,
            ClusterAction::SetArtifactEnabled { .. }
                | ClusterAction::RemoveArtifact { .. }
                | ClusterAction::RemoveBundlePackageFromDisk { .. }
                | ClusterAction::DeleteBundledArtifact { .. }
                | ClusterAction::SetBundlePackageEnabled { .. }
                | ClusterAction::SetDirTarget { .. }
                | ClusterAction::DeleteSharedGroup { .. }
                | ClusterAction::DeleteInstance { .. }
        ) {
            Some(oneclient_content::packages::package_mutation_guard().await)
        } else {
            None
        };
        // Mods locks its switches during a search, but Browse can offer Enable too
        let diagnosing = match keys {
            ClusterAction::SetArtifactEnabled {
                cluster_id, hash, ..
            } => {
                let is_mod = oneclient_db::dao::artifact::get_artifact_by_hash(&services.db, hash)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|file| file.content_type == ContentType::Mod as i64);
                is_mod
                    && oneclient_db::dao::cluster_bisect::is_active(&services.db, *cluster_id)
                        .await
                        .unwrap_or(false)
            }
            ClusterAction::SetBundlePackageRemoved {
                cluster_id,
                package_id,
                removed: false,
                ..
            } => {
                oneclient_db::dao::cluster_bisect::is_active(&services.db, *cluster_id)
                    .await
                    .unwrap_or(false)
                    && oneclient_content::bundles::bundle_package_type(
                        *cluster_id,
                        package_id,
                        state.bundles.as_ref(),
                        content,
                    )
                    .await
                    .ok()
                    .flatten()
                    .is_none_or(|kind| kind == ContentType::Mod)
            }
            _ => false,
        };
        let result = match keys {
            _ if diagnosing => Err(oneclient_content::ContentError::InvalidData {
                reason: t("oneclient.mutations.blocked.bisect_before_toggle").to_string(),
            }),
            ClusterAction::SetFeatures { cluster_id, on } => {
                let cluster = state
                    .clusters
                    .get(*cluster_id)
                    .await
                    .map_err(|err| err.to_string())?;
                let reason = if crate::hooks::update_check_running(*cluster_id)
                    || crate::hooks::modpack_job_running(*cluster_id)
                    || crate::hooks::exporting(*cluster_id)
                {
                    Err(t("oneclient.cluster.settings.features.wait_content").to_owned())
                } else if let Some(syncing) =
                    crate::hooks::sync_actions::sync_launch_block(*cluster_id).await
                {
                    Err(syncing.to_owned())
                } else if *on {
                    set_up_bundles(&state, *cluster_id, &cluster.name, None, None).await
                } else {
                    let state = state.clone();
                    let id = *cluster_id;
                    crate::launcher::off_ui(async move {
                        features::disable(&state, id)
                            .await
                            .map_err(|err| err.to_string())
                    })
                    .await
                };
                match reason {
                    Ok(()) => {
                        services
                            .events
                            .signal(oneclient_events::Signal::ClustersChanged);
                        Ok(())
                    }
                    Err(reason) => {
                        let title = if *on {
                            tf("oneclient.mutations.take_bundles_failed", &[&cluster.name])
                        } else {
                            t("oneclient.cluster.settings.features.disable_failed").to_owned()
                        };
                        services.events.notify(title).body(&reason).error().send();
                        Err(oneclient_content::ContentError::InvalidData { reason })
                    }
                }
            }
            ClusterAction::SetArtifactEnabled { cluster_id, .. }
            | ClusterAction::RemoveArtifact { cluster_id, .. }
            | ClusterAction::RemoveBundlePackageFromDisk { cluster_id, .. }
            | ClusterAction::DeleteBundledArtifact { cluster_id, .. }
            | ClusterAction::SetBundlePackageEnabled { cluster_id, .. }
            | ClusterAction::SetBundlePackageRemoved { cluster_id, .. }
            | ClusterAction::SetDirTarget { cluster_id, .. }
            | ClusterAction::VerifyFiles { cluster_id }
            | ClusterAction::DeleteInstance { cluster_id }
            | ClusterAction::DuplicateInstance { cluster_id }
            | ClusterAction::ResetInstance { cluster_id }
                if crate::hooks::update_check_running(*cluster_id) =>
            {
                Err(oneclient_content::ContentError::InvalidData {
                    reason: t("oneclient.mutations.blocked.update_check").to_string(),
                })
            }
            ClusterAction::SetArtifactEnabled { cluster_id, .. }
            | ClusterAction::RemoveArtifact { cluster_id, .. }
            | ClusterAction::RemoveBundlePackageFromDisk { cluster_id, .. }
            | ClusterAction::SetFolderPackEnabled { cluster_id, .. }
            | ClusterAction::RemoveFolderPack { cluster_id, .. }
            | ClusterAction::DeleteBundledArtifact { cluster_id, .. }
            | ClusterAction::SetBundlePackageEnabled { cluster_id, .. }
            | ClusterAction::SetBundlePackageRemoved { cluster_id, .. }
            | ClusterAction::SetSharedPacks { cluster_id, .. }
                if oneclient_core::clusters::is_resetting(*cluster_id) =>
            {
                Err(oneclient_content::ContentError::InvalidData {
                    reason: t("oneclient.mutations.blocked.reset_before_content").to_string(),
                })
            }
            ClusterAction::SetArtifactEnabled {
                cluster_id,
                hash,
                enabled,
            } => oneclient_core::set_artifact_enabled_to(*cluster_id, hash, *enabled, content)
                .await
                .map(|live| notify_deferred(live, *cluster_id)),
            ClusterAction::RemoveArtifact { cluster_id, hash } => {
                let outcome = oneclient_core::delete_artifact(*cluster_id, hash, content).await;
                if outcome.is_ok() {
                    crate::hooks::use_dispatch().consume_removed_undo(*cluster_id, hash);
                }
                outcome
            }
            ClusterAction::SetFolderPackEnabled {
                cluster_id,
                content_type,
                name,
                enabled,
            } => {
                let launcher = state.clone();
                folder_pack_op(&state, *cluster_id, |cluster| async move {
                    oneclient_core::game::set_folder_pack_enabled(
                        &launcher.services,
                        &cluster,
                        *content_type,
                        name,
                        *enabled,
                    )
                    .await
                })
                .await
            }
            ClusterAction::RemoveFolderPack {
                cluster_id,
                content_type,
                name,
                enabled,
            } => {
                let launcher = state.clone();
                folder_pack_op(&state, *cluster_id, |cluster| async move {
                    oneclient_core::game::remove_folder_pack(
                        &launcher.services,
                        &cluster,
                        *content_type,
                        name,
                        *enabled,
                    )
                    .await
                })
                .await
            }
            ClusterAction::RemoveBundlePackageFromDisk { cluster_id, hash } => {
                oneclient_core::remove_artifact_from_cluster(*cluster_id, hash, false, content)
                    .await
            }
            ClusterAction::DeleteBundledArtifact { cluster_id, hash } => {
                async {
                    let live =
                        oneclient_core::set_artifact_enabled_to(*cluster_id, hash, false, content)
                            .await?;
                    notify_deferred(live, *cluster_id);
                    oneclient_core::on_user_remove_artifact(*cluster_id, hash, content).await
                }
                .await
            }
            ClusterAction::SetBundlePackageEnabled {
                cluster_id,
                bundle_name,
                package_id,
                enabled,
                manifest_default,
            } => {
                oneclient_core::set_bundle_package_enabled(
                    *cluster_id,
                    bundle_name,
                    package_id,
                    *enabled,
                    *manifest_default,
                    content,
                )
                .await
            }
            ClusterAction::SetBundlePackageRemoved {
                cluster_id,
                bundle_name,
                package_id,
                hash,
                removed,
            } => {
                async {
                    let live = {
                        let _mutation = oneclient_content::packages::package_mutation_guard().await;
                        oneclient_core::set_bundle_package_removed(
                            *cluster_id,
                            bundle_name,
                            package_id,
                            hash.as_deref(),
                            *removed,
                            content,
                        )
                        .await?
                    };
                    notify_deferred(live, *cluster_id);
                    // A deleted mod has no files left, so a restore downloads it again now
                    if !*removed {
                        oneclient_content::bundles::install_cluster_bundles(
                            *cluster_id,
                            state.bundles.as_ref(),
                            None,
                            content,
                            None,
                        )
                        .await?;
                        // The bundle install skips files that fail, but this one was asked for
                        let linked =
                            oneclient_content::packages::PackageStore::list_linked_artifacts(
                                *cluster_id,
                                content,
                            )
                            .await?;
                        let tracked = oneclient_db::dao::cluster_bundle::list_bundle_tracked(
                            &services.db,
                            *cluster_id,
                        )
                        .await
                        .unwrap_or_default();
                        let restored = linked.iter().any(|file| {
                            file.enabled && file.project_id.as_ref() == Some(package_id)
                        }) || tracked.iter().any(|file| {
                            file.enabled != 0 && file.package_id.as_ref() == Some(package_id)
                        });
                        if !restored {
                            return Err(oneclient_content::ContentError::InvalidData {
                                reason: t("oneclient.mutations.restore_failed").to_string(),
                            });
                        }
                    }
                    Ok(())
                }
                .await
            }
            ClusterAction::SetDirTarget { cluster_id, .. }
                if state.games.is_syncing(*cluster_id) =>
            {
                Err(oneclient_content::ContentError::InvalidData {
                    reason: t("oneclient.mutations.blocked.sync_before_folder").to_string(),
                })
            }
            ClusterAction::SetDirTarget {
                cluster_id,
                target,
                create,
            } => {
                // Switching moves the instance's files, which a reset is moving too
                if oneclient_core::clusters::is_resetting(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.reset_before_folder").to_string(),
                    })
                } else if crate::hooks::modpack_job_running(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.modpack_folder").to_string(),
                    })
                } else if oneclient_core::clusters::has_imported_modpacks(&state, *cluster_id).await
                {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.modpacks_before_folder").to_string(),
                    })
                } else {
                    oneclient_core::game::switch_game_folder(
                        &state,
                        *cluster_id,
                        target.clone(),
                        *create,
                    )
                    .await
                    .map_err(|err| {
                        oneclient_content::ContentError::InvalidData {
                            reason: err.to_string(),
                        }
                    })
                }
            }
            ClusterAction::DeleteSharedGroup { .. } if state.games.any_syncing() => {
                Err(oneclient_content::ContentError::InvalidData {
                    reason: t("oneclient.mutations.blocked.sync_delete_folder").to_string(),
                })
            }
            ClusterAction::DeleteSharedGroup { name } => state
                .clusters
                .delete_shared_group(name)
                .await
                .map_err(|err| oneclient_content::ContentError::InvalidData {
                    reason: err.to_string(),
                }),
            ClusterAction::SetSharedPacks {
                cluster_id,
                enabled,
            } => state
                .clusters
                .set_shared_packs(*cluster_id, *enabled)
                .await
                .map_err(|err| oneclient_content::ContentError::InvalidData {
                    reason: err.to_string(),
                }),
            ClusterAction::VerifyFiles { cluster_id } => {
                // Reports its own outcome not the generic failure toast a
                // verify that finds nothing wrong is still a useful result
                let (state, cluster_id) = (state.clone(), *cluster_id);
                match crate::launcher::off_ui(async move {
                    oneclient_core::verify_cluster_files(&state, cluster_id).await
                })
                .await
                {
                    Ok(report) => {
                        let notify = services
                            .events
                            .notify(t("oneclient.mutations.verification_complete"));
                        let notify = notify.body(report.summary());
                        if report.unrepairable.is_empty() {
                            notify.send();
                        } else {
                            notify.error().send();
                        }
                        Ok(())
                    }
                    Err(err) => Err(oneclient_content::ContentError::InvalidData {
                        reason: err.to_string(),
                    }),
                }
            }
            ClusterAction::CreateInstance {
                kind,
                name,
                mc_version,
                mc_loader,
                mc_loader_version,
                description,
                tags,
                cover_source,
                bundles,
                require_bundles,
                dedicated,
                shared_group,
            } => {
                let global = state.settings.read().global_game_settings.clone();
                let mut options = oneclient_core::clusters::CreateClusterOptions::new(
                    name.clone(),
                    mc_version.clone(),
                    *mc_loader,
                )
                .kind(*kind)
                .user_created(true)
                .tags(tags.clone());
                options.mc_loader_version = mc_loader_version.clone();
                options.description = description.clone();

                match state.clusters.create(&global, options).await {
                    Ok(cluster) => {
                        if *dedicated
                            && let Err(err) = state
                                .clusters
                                .set_dedicated_dir(cluster.id, true, false)
                                .await
                        {
                            tracing::warn!(cluster_id = cluster.id, error = %err, "failed to give the new instance a dedicated directory");
                            services
                                .events
                                .notify(t("oneclient.mutations.dedicated_dir_failed.title"))
                                .body(tf("oneclient.mutations.dedicated_dir_failed.body", &[&err]))
                                .error()
                                .send();
                        }
                        if let Some(group) = shared_group
                            && let Err(err) = state
                                .clusters
                                .set_dir_target(
                                    cluster.id,
                                    &oneclient_core::clusters::DirTarget::Shared(Some(
                                        group.clone(),
                                    )),
                                    false,
                                )
                                .await
                        {
                            tracing::warn!(cluster_id = cluster.id, error = %err, "failed to put the new instance in its shared folder");
                            services
                                .events
                                .notify(tf(
                                    "oneclient.mutations.shared_group_failed.title",
                                    &[group],
                                ))
                                .body(tf("oneclient.mutations.shared_group_failed.body", &[&err]))
                                .error()
                                .send();
                        }

                        services
                            .events
                            .signal(oneclient_events::Signal::ClustersChanged);

                        if let Some(source) = cover_source
                            && let Err(err) =
                                state.clusters.set_cover_from_file(cluster.id, source).await
                        {
                            tracing::warn!(cluster_id = cluster.id, error = %err, "failed to store the instance cover");
                        }

                        let bundle_failure = if cluster.uses_bundles() {
                            set_up_bundles(
                                &state,
                                cluster.id,
                                &cluster.name,
                                None,
                                bundles.as_deref(),
                            )
                            .await
                            .err()
                        } else {
                            None
                        };
                        match bundle_failure.filter(|_| *require_bundles) {
                            Some(reason) => {
                                match state.clusters.delete(cluster.id, true).await {
                                    Ok(_) => {
                                        crate::hooks::forget_deleted_cluster(&state, cluster.id)
                                            .await;
                                        services
                                            .events
                                            .signal(oneclient_events::Signal::ClustersChanged);
                                    }
                                    Err(err) => {
                                        tracing::warn!(cluster_id = cluster.id, error = %err, "failed to remove the instance whose bundles did not install");
                                    }
                                }
                                Err(oneclient_content::ContentError::InvalidData { reason })
                            }
                            None => {
                                created = Some(cluster.id);
                                Ok(())
                            }
                        }
                    }
                    Err(err) => Err(oneclient_content::ContentError::InvalidData {
                        reason: err.to_string(),
                    }),
                }
            }
            ClusterAction::UpdateInstance {
                cluster_id,
                name,
                description,
                tags,
                cover_source,
                clear_cover,
            } => {
                let cover = if *clear_cover {
                    state.clusters.clear_cover(*cluster_id).await.ok();
                    oneclient_common::Patch::Clear
                } else if let Some(source) = cover_source {
                    match state
                        .clusters
                        .set_cover_from_file(*cluster_id, source)
                        .await
                    {
                        Ok(_) => oneclient_common::Patch::Unchanged,
                        Err(err) => {
                            tracing::warn!(cluster_id, error = %err, "failed to store the instance cover");
                            oneclient_common::Patch::Unchanged
                        }
                    }
                } else {
                    oneclient_common::Patch::Unchanged
                };

                let update = oneclient_core::clusters::ClusterUpdate {
                    name: Some(name.clone()),
                    description: match description {
                        Some(text) => oneclient_common::Patch::Set(text.clone()),
                        None => oneclient_common::Patch::Clear,
                    },
                    tags: Some(tags.clone()),
                    cover_path: cover,
                    ..Default::default()
                };

                state
                    .clusters
                    .update(*cluster_id, update)
                    .await
                    .map(|_| ())
                    .map_err(|err| oneclient_content::ContentError::InvalidData {
                        reason: err.to_string(),
                    })
            }
            ClusterAction::DeleteInstance { cluster_id } => {
                if oneclient_core::clusters::is_resetting(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.reset_before_delete").to_string(),
                    })
                } else if crate::hooks::modpack_job_running(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.modpack_before_delete").to_string(),
                    })
                } else if state.games.is_active(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.game_before_delete").to_string(),
                    })
                } else if state.games.is_syncing(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.sync_before_delete").to_string(),
                    })
                } else {
                    let (released, id) = (state.clone(), *cluster_id);
                    crate::launcher::off_ui(async move {
                        oneclient_core::clusters::release_imported_modpacks(&released, id).await;
                    })
                    .await;
                    let outcome = state
                        .clusters
                        .delete(*cluster_id, true)
                        .await
                        .map_err(|err| oneclient_content::ContentError::InvalidData {
                            reason: err.to_string(),
                        });
                    if outcome.is_ok()
                        || matches!(
                            oneclient_db::dao::cluster::get_by_id(&services.db, *cluster_id).await,
                            Ok(None)
                        )
                    {
                        crate::hooks::use_dispatch().consume_cluster_undos(*cluster_id, false);
                        crate::hooks::forget_deleted_cluster(&state, *cluster_id).await;
                        services
                            .events
                            .signal(oneclient_events::Signal::ClustersChanged);
                    }
                    outcome
                }
            }
            ClusterAction::DuplicateInstance { cluster_id } => {
                let claim = oneclient_core::clusters::ResetClaim::take(*cluster_id);
                if claim.is_none() {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.reset_before_duplicate").to_string(),
                    })
                } else if crate::hooks::modpack_job_running(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.modpack_before_duplicate")
                            .to_string(),
                    })
                } else if state.games.is_active(*cluster_id)
                    || oneclient_core::busy::is_launching(*cluster_id)
                {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.game_before_duplicate").to_string(),
                    })
                } else if oneclient_core::clusters::reset_unfinished(&state, *cluster_id)
                    .await
                    .unwrap_or(false)
                {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.reset_unfinished_before_duplicate")
                            .to_string(),
                    })
                } else if state.games.is_syncing(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.sync_before_duplicate").to_string(),
                    })
                } else if !matches!(
                    oneclient_db::dao::cluster_bisect::is_active(&state.services.db, *cluster_id)
                        .await,
                    Ok(false)
                ) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.bisect_before_duplicate")
                            .to_string(),
                    })
                } else if oneclient_content::packages::idle_instance_package_guard(*cluster_id)
                    .await
                    .is_none()
                {
                    // Waits out an install or Undo already changing the files. The claim above
                    // turns away later ones, so the guard isn't held for the whole copy.
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.actions.remove_busy").to_string(),
                    })
                } else {
                    let progress_id = uuid::Uuid::new_v4();
                    let progress = services.events.clone();
                    let (copier, id) = (state.clone(), *cluster_id);
                    let outcome = crate::launcher::off_ui(async move {
                        let _claim = claim;
                        let clusters = copier.clusters.list().await?;
                        let source = clusters
                            .iter()
                            .find(|c| c.id == id)
                            .ok_or(oneclient_core::clusters::ClusterError::NotFound(id))?;
                        let taken: Vec<&str> = clusters.iter().map(|c| c.name.as_str()).collect();
                        let limit = source
                            .linked_modpack_hash
                            .is_none()
                            .then_some(oneclient_cluster::naming::MAX_NAME_CHARS);
                        let name = unique_copy_name(&source.name, &taken, limit);
                        let label =
                            tf("oneclient.mutations.duplicating", &[&source.display_name()]);
                        let cluster = copier
                            .clusters
                            .duplicate(id, &name, |done, total| {
                                progress.progress(progress_id, label.clone(), done, total)
                            })
                            .await?;
                        if let Ok(dir) = cluster.dir() {
                            oneclient_content::packages::store::manifest::reassign(
                                &dir, cluster.id,
                            )
                            .await;
                        }
                        Ok::<_, oneclient_core::clusters::ClusterError>(cluster)
                    })
                    .await;
                    match outcome {
                        Ok(cluster) => {
                            created = Some(cluster.id);
                            services.events.finish_progress(
                                progress_id,
                                t("oneclient.mutations.duplicated.title"),
                                tf("oneclient.mutations.duplicated.body", &[&cluster.name]),
                            );
                            services
                                .events
                                .signal(oneclient_events::Signal::ClustersChanged);
                        }
                        Err(err) => services.events.fail_progress(
                            progress_id,
                            t("oneclient.mutations.action_failed"),
                            err.to_string(),
                        ),
                    }
                    Ok(())
                }
            }
            ClusterAction::ResetInstance { cluster_id } => {
                // Claimed here on the UI thread, where modpack jobs are claimed too, so neither
                // can slip in while the other is being handed to a background task
                let claim = oneclient_core::clusters::ResetClaim::take(*cluster_id);
                if crate::hooks::modpack_job_running(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.modpack_before_reset").to_string(),
                    })
                } else if crate::hooks::exporting(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.export_before_reset").to_string(),
                    })
                } else if state.games.is_active(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.game_before_reset").to_string(),
                    })
                } else if state.games.is_syncing(*cluster_id) {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.sync_before_reset").to_string(),
                    })
                } else if let Some(claim) = claim {
                    let (state, cluster_id) = (state.clone(), *cluster_id);
                    let outcome = crate::launcher::off_ui(async move {
                        let name = state
                            .clusters
                            .get(cluster_id)
                            .await
                            .map(|cluster| cluster.display_name())
                            .unwrap_or_default();
                        let session = oneclient_events::GroupedProgressSession::start(
                            &state.services.events,
                            tf("oneclient.mutations.resetting", &[&name]),
                        );
                        let result =
                            oneclient_core::clusters::reset_cluster(&state, claim, Some(&session))
                                .await;
                        if result.is_ok() {
                            session.finish();
                        } else {
                            session.abort();
                        }
                        result
                    })
                    .await;
                    services
                        .events
                        .signal(oneclient_events::Signal::ClustersChanged);
                    invalidate_profile_queries().await;
                    invalidate_cluster_queries().await;
                    match outcome {
                        Ok(report) => {
                            crate::hooks::use_dispatch()
                                .consume_cluster_undos(cluster_id, report.kept_shared_configs);
                            notify_reset(services, &report);
                            Ok(())
                        }
                        Err(err) => Err(oneclient_content::ContentError::InvalidData {
                            reason: err.to_string(),
                        }),
                    }
                } else {
                    Err(oneclient_content::ContentError::InvalidData {
                        reason: t("oneclient.mutations.blocked.already_resetting").to_string(),
                    })
                }
            }
            ClusterAction::Batch(_) => unreachable!(),
        };
        tracing::debug!(
            target: "oneclient_app::perf",
            ms = started.elapsed().as_millis() as u64,
            ok = result.is_ok(),
            "cluster action ran"
        );
        result.map(|()| created).map_err(|err| match err {
            // These reasons are written for the user, so the error's own prefix stays off
            oneclient_content::ContentError::InvalidData { reason } => reason,
            err => err.to_string(),
        })
    }
}

impl MutationCapability for ClusterMutation {
    type Ok = Option<ClusterId>;
    type Err = String;
    type Keys = ClusterAction;

    async fn run(&self, keys: &ClusterAction) -> Result<Option<ClusterId>, String> {
        let actions = match keys {
            ClusterAction::Batch(actions) => actions.as_slice(),
            action => std::slice::from_ref(action),
        };
        // Taken before the package guard, like every install, migration and Undo, and once for
        // a whole batch, which only ever covers one instance
        let _instance = match actions.iter().find_map(ClusterAction::removes_from) {
            Some(cluster_id) => Some(
                oneclient_content::packages::idle_instance_package_guard(cluster_id)
                    .await
                    .ok_or_else(|| t("oneclient.actions.remove_busy").to_string())?,
            ),
            None => None,
        };
        if !matches!(keys, ClusterAction::Batch(_)) {
            return self.apply(keys).await;
        }
        let mut errors = Vec::new();
        for action in actions {
            if let Err(err) = self.apply(action).await {
                errors.push(err);
            }
        }
        if errors.is_empty() {
            Ok(None)
        } else {
            Err(errors.join("\n"))
        }
    }

    async fn on_settled(&self, keys: &ClusterAction, result: &Result<Option<ClusterId>, String>) {
        if let Err(err) = result
            && !matches!(keys, ClusterAction::SetFeatures { .. })
            && let Ok(state) = crate::launcher::state()
        {
            state
                .services
                .events
                .notify(t("oneclient.mutations.action_failed"))
                .body(err)
                .error()
                .send();
        }
        let enabled_only = match keys {
            ClusterAction::Batch(actions) => actions
                .iter()
                .all(|a| matches!(a, ClusterAction::SetArtifactEnabled { .. })),
            keys => matches!(keys, ClusterAction::SetArtifactEnabled { .. }),
        };
        if enabled_only {
            invalidate_enabled_flag_queries().await;
        } else {
            invalidate_cluster_queries().await;
        }
    }
}

async fn folder_pack_op<F, Fut>(
    state: &oneclient_core::LauncherState,
    cluster_id: ClusterId,
    op: F,
) -> Result<(), oneclient_content::ContentError>
where
    F: FnOnce(Cluster) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    let invalid = |err: &dyn std::fmt::Display| oneclient_content::ContentError::InvalidData {
        reason: err.to_string(),
    };
    let cluster = state
        .clusters
        .get(cluster_id)
        .await
        .map_err(|e| invalid(&e))?;
    op(cluster).await.map_err(|e| invalid(&e))
}

fn unique_copy_name(base: &str, taken: &[&str], limit: Option<usize>) -> String {
    let named = |n: usize, base: &str| {
        if n == 1 {
            tf("oneclient.cluster.settings.instance.copy_name", &[&base])
        } else {
            tf(
                "oneclient.cluster.settings.instance.copy_name_numbered",
                &[&base, &n],
            )
        }
    };
    (1..)
        .map(|n| {
            let over = limit.map_or(0, |max| named(n, base).chars().count().saturating_sub(max));
            let kept: String = base
                .chars()
                .take(base.chars().count().saturating_sub(over))
                .collect();
            named(n, kept.trim_end())
        })
        .find(|name| !taken.iter().any(|t| t.eq_ignore_ascii_case(name)))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::unique_copy_name;

    #[test]
    fn each_copy_of_an_instance_gets_its_own_name() {
        assert_eq!(unique_copy_name("Foo", &["Foo"], Some(20)), "Foo (Copy)");
        assert_eq!(
            unique_copy_name("Foo", &["Foo", "Foo (Copy)"], Some(20)),
            "Foo (Copy 2)"
        );
        assert_eq!(
            unique_copy_name("Foo", &["Foo", "foo (copy)", "Foo (Copy 2)"], Some(20)),
            "Foo (Copy 3)"
        );
        assert_eq!(
            unique_copy_name("Hypixel Skyblock 1.8", &[], Some(20)),
            "Hypixel Skybl (Copy)"
        );
        assert_eq!(
            unique_copy_name("Hypixel Skyblock 1.8", &["Hypixel Skybl (Copy)"], Some(20)),
            "Hypixel Sky (Copy 2)"
        );
        assert_eq!(
            unique_copy_name("Hypixel Skyblock 1.8", &[], None),
            "Hypixel Skyblock 1.8 (Copy)"
        );
    }
}

fn notify_reset(
    services: &oneclient_core::LauncherServices,
    report: &oneclient_core::clusters::ResetReport,
) {
    if let Some(err) = &report.reinstall_error {
        let mut body = tf("oneclient.mutations.reset.reinstall_failed", &[&err]);
        if let Some(backup) = &report.backup_dir {
            body.push(' ');
            body.push_str(&tf(
                "oneclient.mutations.reset.moved_to",
                &[&backup.display()],
            ));
        }
        body.push(' ');
        body.push_str(t("oneclient.mutations.reset.run_again"));
        services
            .events
            .notify(t("oneclient.mutations.reset.unfinished"))
            .body(body)
            .error()
            .send();
        return;
    }

    let mut body = if report.kept_shared_configs {
        t("oneclient.mutations.reset.done_kept_configs").to_string()
    } else {
        t("oneclient.mutations.reset.done").to_string()
    };
    if let Some(backup) = &report.backup_dir {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.mutations.reset.moved_to",
            &[&backup.display()],
        ));
    }

    let notify = services.events.notify(t("oneclient.mutations.reset.title"));
    if report.not_moved.is_empty() {
        notify.body(body).send();
    } else {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.mutations.reset.not_moved",
            &[&report.not_moved.join(", ")],
        ));
        notify.body(body).error().send();
    }
}

pub fn use_cluster_mutation() -> UseMutation<ClusterMutation> {
    use_mutation(Mutation::new(ClusterMutation))
}
