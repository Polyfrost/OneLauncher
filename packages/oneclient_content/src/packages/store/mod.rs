mod download;
mod gc;
mod link;
pub mod manifest;
pub mod undo;
mod paths;

pub(crate) use download::{CachedCopy, cached_copy, store_release_dependencies};
pub use download::{
    DownloadMeta, DownloadReason, download_external, download_version_file, ensure_artifact_file,
};
pub use gc::{
    GcReport, collect_unused_artifacts, evict_if_unused, find_unreferenced_files,
    remove_unreferenced_files,
};
pub use link::{
    LiveSync, drop_unmanaged_mod, link_or_copy, materialize_file, materialized_root, remove_entry,
    sharing_cluster_ids, sharing_with, sweep_staging_files, try_link_materialized,
    try_unlink_materialized,
};
pub use paths::{artifact_absolute_path, cache_file_path, relative_cache_path};

use oneclient_db::dao::{
    artifact as artifact_dao, cluster as cluster_dao, cluster_bundle as bundle_dao,
    package_metadata as meta_dao,
};
use oneclient_db::models::{ArtifactRow, ClusterRow, SeenStatus};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
// `paths` alone is this module's own cache-path helpers
use super::error::PackageError;
use super::file_identity::FileIdentity;
use super::types::{
    CachedArtifact, LinkedArtifactInfo, ProjectDetail, ProviderReleaseInfo, VersionDetail,
};
use super::{local_manifest, metadata_cache};
use crate::ctx::ContentCtx;
use crate::error::{ContentError, ContentResult};
use oneclient_cluster::pack_meta;
use oneclient_common::paths as common_paths;
use oneclient_common::strip_formatting;
use oneclient_events::GroupedProgressChild;
use polyio::{normalize_hash, sha1_file};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// What an install does with the project's other versions in the instance
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OldVersions<'a> {
    Keep,
    Drop,
    /// Also switches the ones listed here off in every instance sharing the
    /// pack folder, or those would put them back
    DropShared(&'a HashSet<String>),
}

pub struct PackageStore;

/// One bad file in a selection must not sink the rest so failures ride along
/// with the successes instead of replacing them
#[derive(Debug, Default)]
pub struct LocalImportReport {
    pub imported: Vec<ArtifactRow>,
    pub failed: Vec<(PathBuf, ContentError)>,
    /// Copies the instance already had linked before this import
    pub already_installed: Vec<ArtifactRow>,
}

impl PackageStore {
    pub async fn check_compatible(
        project: &ProjectDetail,
        version: &VersionDetail,
        cluster_id: i64,
        ctx: &ContentCtx,
    ) -> ContentResult<bool> {
        let cluster = Self::get_cluster(cluster_id, ctx).await?;
        ensure_takes_mods(project.content_type, &cluster)?;
        Ok(ensure_compatible(project, version, &cluster).is_ok())
    }

    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn get_cluster(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<ClusterRow> {
        cluster_dao::get_by_id(&ctx.db, cluster_id)
            .await?
            .ok_or(PackageError::ClusterNotFound(cluster_id).into())
    }

    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn cached_artifact(
        hash: &str,
        ctx: &ContentCtx,
    ) -> ContentResult<Option<CachedArtifact>> {
        let Some(row) = artifact_dao::get_artifact_by_hash(&ctx.db, hash).await? else {
            return Ok(None);
        };

        Ok(Some(row_to_cached(row, ctx).await?))
    }

    #[tracing::instrument(level = "debug", skip(project, version, child, ctx), fields(project_id = %project.id, version_id = %version.version_id))]
    pub async fn download_and_cache(
        provider_id: ProviderId,
        project: &ProjectDetail,
        version: &VersionDetail,
        force: bool,
        meta: Option<&DownloadMeta>,
        child: Option<&GroupedProgressChild>,
        ctx: &ContentCtx,
    ) -> ContentResult<ArtifactRow> {
        let file = version.primary_file().ok_or(PackageError::NoPrimaryFile)?;
        if file.url.is_empty() {
            if file.sha1.is_empty() {
                return Err(ContentError::InvalidData {
                    reason: format!("{} has no download link or checksum", file.file_name),
                });
            }
            let sha1 = normalize_hash(&file.sha1);
            if let CachedCopy::Intact(row) =
                download::cached_version_file(provider_id, &project.id, version, &sha1, ctx).await?
            {
                return Ok(row);
            }
            return Err(PackageError::ManualDownload(Box::new(crate::modpacks::BlockedFile {
                project_id: project.id.clone(),
                version_id: version.version_id.clone(),
                project_name: project.name.clone(),
                file_name: file.file_name.clone(),
                path: file.file_name.clone(),
                sha1,
                size: file.size,
                content_type: project.content_type,
                page_url: crate::modpacks::download_page(project, &version.version_id),
            }))
            .into());
        }

        download::download_version_file(
            provider_id,
            &project.id,
            version,
            project.content_type,
            file,
            force,
            meta,
            child,
            ctx,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    #[tracing::instrument(skip(project, version, child, ctx), fields(project_id = %project.id, version_id = %version.version_id))]
    pub async fn install_to_cluster(
        provider_id: ProviderId,
        project: &ProjectDetail,
        version: &VersionDetail,
        cluster_id: i64,
        skip_compatibility: bool,
        force_download: bool,
        child: Option<&GroupedProgressChild>,
        ctx: &ContentCtx,
    ) -> ContentResult<(ArtifactRow, LiveSync)> {
        Self::install_to_cluster_recording_link(
            provider_id,
            project,
            version,
            cluster_id,
            skip_compatibility,
            force_download,
            OldVersions::Drop,
            None,
            child,
            ctx,
        )
        .await
        .map(|(artifact, live, _)| (artifact, live))
    }

    /// Returns the new link's timestamp when this install created it. Upserts of
    /// existing links return no timestamp, so an Undo cannot claim them.
    #[allow(clippy::too_many_arguments)]
    #[tracing::instrument(skip(project, version, meta, child, ctx), fields(project_id = %project.id, version_id = %version.version_id))]
    pub async fn install_to_cluster_recording_link(
        provider_id: ProviderId,
        project: &ProjectDetail,
        version: &VersionDetail,
        cluster_id: i64,
        skip_compatibility: bool,
        force_download: bool,
        old: OldVersions<'_>,
        meta: Option<&DownloadMeta>,
        child: Option<&GroupedProgressChild>,
        ctx: &ContentCtx,
    ) -> ContentResult<(ArtifactRow, LiveSync, Option<String>)> {
        tracing::info!("installing package to cluster");
        let cluster = Self::get_cluster(cluster_id, ctx).await?;

        if !skip_compatibility {
            ensure_compatible(project, version, &cluster)?;
        }

        let artifact = Self::download_and_cache(
            provider_id,
            project,
            version,
            force_download,
            Some(
                &meta
                    .cloned()
                    .unwrap_or_else(|| DownloadMeta::for_cluster(&cluster)),
            ),
            child,
            ctx,
        )
        .await?;

        let (enabled, added_at) =
            Self::link_artifact_recording_addition(&artifact, &cluster, None, ctx).await?;

        if old != OldVersions::Keep {
            Self::replace_other_versions(
                cluster_id,
                provider_id,
                &project.id,
                &artifact.hash,
                old,
                ctx,
            )
            .await?;
        }

        let live = if enabled {
            link::try_link_materialized(&cluster, &artifact, &artifact.file_name).await
        } else {
            LiveSync::Skipped
        };

        Ok((artifact, live, added_at))
    }

    /// Bundle-owned copies are stepped over
    /// unlinking one here would have the next bundle sync put it straight back
    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn replace_other_versions(
        cluster_id: i64,
        provider: ProviderId,
        project_id: &str,
        keep_hash: &str,
        old: OldVersions<'_>,
        ctx: &ContentCtx,
    ) -> ContentResult<()> {
        let others = artifact_dao::list_cluster_artifacts_for_project(
            &ctx.db,
            cluster_id,
            provider as i64,
            project_id,
            keep_hash,
        )
        .await?;

        for link in others {
            if bundle_dao::get_bundle_tracked(&ctx.db, cluster_id, &link.hash)
                .await?
                .is_some()
            {
                tracing::debug!(
                    hash = %link.hash,
                    "leaving a bundle-owned version of the project in place"
                );
                continue;
            }

            tracing::info!(
                cluster_id,
                project_id,
                hash = %link.hash,
                "dropping a superseded version of the project"
            );
            Self::unlink_superseded(cluster_id, &link.hash, old, ctx).await?;
        }

        Ok(())
    }

    /// Not `bundles::remove_artifact_from_cluster`
    /// `packages` must not depend on `bundles` and its override reconciliation
    /// does not apply here
    #[tracing::instrument(level = "debug", skip(ctx))]
    async fn unlink_superseded(
        cluster_id: i64,
        hash: &str,
        old: OldVersions<'_>,
        ctx: &ContentCtx,
    ) -> ContentResult<()> {
        let cluster = Self::get_cluster(cluster_id, ctx).await?;
        let content_type = artifact_dao::get_artifact_by_hash(&ctx.db, hash)
            .await?
            .and_then(|artifact| ContentType::from_repr(artifact.content_type as u8));
        let link = artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, hash).await?;

        // Before the unlink, so stopping in between cannot leave the others on
        if matches!(old, OldVersions::DropShared(hashes) if hashes.contains(hash))
            && content_type.is_some_and(|content_type| link::shares_content(&cluster, content_type))
        {
            let sharing = sharing_with(&ctx.db, &cluster).await?;
            artifact_dao::set_enabled_for_hash(&ctx.db, hash, 0, &sharing).await?;
        }
        artifact_dao::unlink_cluster_artifact(&ctx.db, cluster_id, hash).await?;

        if let (Some(content_type), Some(link)) = (content_type, &link) {
            let name = &link.cluster_file_name;
            drop_unmanaged_mod(&cluster, content_type, name, hash, &ctx.db).await;
        }

        if let (Some(content_type), Some(link)) = (content_type, link)
            && link::try_unlink_materialized(
                &cluster,
                content_type,
                &link.cluster_file_name,
                &ctx.db,
            )
            .await
                == LiveSync::Deferred
        {
            return Ok(());
        }

        if let Err(err) = gc::evict_if_unused(hash, ctx).await {
            tracing::warn!(hash, error = %err, "failed to evict the superseded artifact");
        }

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(artifact, cluster, ctx))]
    pub async fn link_artifact(
        artifact: &ArtifactRow,
        cluster: &ClusterRow,
        cluster_file_name: Option<&str>,
        ctx: &ContentCtx,
    ) -> ContentResult<bool> {
        Self::link_artifact_recording_addition(artifact, cluster, cluster_file_name, ctx)
            .await
            .map(|(enabled, _)| enabled)
    }

    async fn link_artifact_recording_addition(
        artifact: &ArtifactRow,
        cluster: &ClusterRow,
        cluster_file_name: Option<&str>,
        ctx: &ContentCtx,
    ) -> ContentResult<(bool, Option<String>)> {
        let content_type = ContentType::from_repr(artifact.content_type as u8);
        ensure_mods_unlocked(cluster.id, content_type, ctx).await?;

        let name = cluster_file_name.unwrap_or(&artifact.file_name);

        let (link, added_at) =
            artifact_dao::link_cluster_artifact_recording_addition(&ctx.db, cluster.id, &artifact.hash, name).await?;

        Ok((link.enabled != 0, added_at))
    }

    #[tracing::instrument(level = "debug", skip(artifact, ctx), fields(hash = %artifact.hash))]
    pub async fn sync_live_content(
        cluster_id: i64,
        artifact: &ArtifactRow,
        ctx: &ContentCtx,
    ) -> ContentResult<LiveSync> {
        let Some(link) =
            artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, &artifact.hash).await?
        else {
            return Ok(LiveSync::Skipped);
        };

        if link.enabled == 0 {
            return Ok(LiveSync::Skipped);
        }

        let cluster = Self::get_cluster(cluster_id, ctx).await?;

        Ok(link::try_link_materialized(&cluster, artifact, &link.cluster_file_name).await)
    }

    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn link_by_hash(
        hash: &str,
        cluster_id: i64,
        cluster_file_name: Option<&str>,
        ctx: &ContentCtx,
    ) -> ContentResult<()> {
        let artifact = artifact_dao::get_artifact_by_hash(&ctx.db, hash)
            .await?
            .ok_or(PackageError::ArtifactMissing(hash.to_string()))?;

        let cluster = Self::get_cluster(cluster_id, ctx).await?;

        Self::link_artifact(&artifact, &cluster, cluster_file_name, ctx)
            .await
            .map(|_| ())
    }

    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn list_linked_artifacts(
        cluster_id: i64,
        ctx: &ContentCtx,
    ) -> ContentResult<Vec<LinkedArtifactInfo>> {
        let rows = artifact_dao::list_cluster_artifacts_detailed(&ctx.db, cluster_id).await?;

        let mut linked: Vec<LinkedArtifactInfo> = rows
            .into_iter()
            .map(|row| LinkedArtifactInfo {
                hash: row.hash,
                cluster_file_name: row.cluster_file_name,
                enabled: row.enabled != 0,
                content_type: ContentType::from_repr(row.content_type as u8)
                    .unwrap_or(ContentType::Mod),
                file_name: row.file_name,
                size_bytes: row.size_bytes.map(|s| s as u64),
                project_id: row.project_id,
                version_id: row.version_id,
                display_name: row.display_name,
                display_version: row.display_version,
                provider: row.provider.and_then(|p| ProviderId::from_repr(p as u8)),
                published_at: row.published_at,
                added_at: row.added_at,
                seen_status: SeenStatus::from_repr(row.seen_status).unwrap_or_default(),
            })
            .collect();

        for info in linked.iter_mut().filter(|info| info.added_at.is_none()) {
            let Some(added_at) = Self::file_added_at(&info.hash, ctx).await else {
                continue;
            };
            if artifact_dao::fill_cluster_artifact_added_at(
                &ctx.db, cluster_id, &info.hash, &added_at,
            )
            .await
            .is_ok()
            {
                info.added_at = Some(added_at);
            }
        }

        Ok(linked)
    }

    async fn file_added_at(hash: &str, ctx: &ContentCtx) -> Option<String> {
        let row = artifact_dao::get_artifact_by_hash(&ctx.db, hash)
            .await
            .ok()??;
        let modified = std::fs::metadata(artifact_absolute_path(&row.path).ok()?)
            .ok()?
            .modified()
            .ok()?;
        Some(
            chrono::DateTime::<chrono::Utc>::from(modified)
                .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                .to_string(),
        )
    }

    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn mark_artifact_new(
        cluster_id: i64,
        hash: &str,
        ctx: &ContentCtx,
    ) -> ContentResult<()> {
        artifact_dao::set_seen_status(&ctx.db, cluster_id, hash, SeenStatus::New).await?;
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn retire_seen_badges(ctx: &ContentCtx) -> ContentResult<u64> {
        Ok(artifact_dao::mark_all_seen(&ctx.db).await?)
    }

    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn set_artifact_enabled(
        cluster_id: i64,
        hash: &str,
        ctx: &ContentCtx,
    ) -> ContentResult<(bool, LiveSync)> {
        Self::write_artifact_enabled(cluster_id, hash, None, ctx).await
    }

    /// Returns the state it ended in which is the requested one unless the link was already there
    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn set_artifact_enabled_to(
        cluster_id: i64,
        hash: &str,
        enabled: bool,
        ctx: &ContentCtx,
    ) -> ContentResult<(bool, LiveSync)> {
        Self::write_artifact_enabled(cluster_id, hash, Some(enabled), ctx).await
    }

    /// Switches off several artifacts at once, and nothing if any of it fails.
    ///
    /// The all-or-nothing part is the point: this is how a package and the
    /// packages that require it go down together, and a set that half applied
    /// would leave mods enabled with their library missing — the state the
    /// warning in front of it exists to avoid. The database write is one
    /// transaction; the folder cleanup after it is best-effort, exactly as it
    /// is for a single toggle.
    ///
    /// Unlike [`Self::set_artifact_enabled`] this also records the bundle
    /// overrides, because it has to be one transaction to be atomic and only
    /// the storage layer can span two tables. `bundle_overrides` names the
    /// `(bundle_name, package_id)` pairs with no artifact of their own.
    #[tracing::instrument(level = "debug", skip(hashes, bundle_overrides, ctx), fields(count = hashes.len()))]
    pub async fn disable_artifacts(
        cluster_id: i64,
        hashes: &[String],
        bundle_overrides: &[(String, String)],
        ctx: &ContentCtx,
    ) -> ContentResult<()> {
        if hashes.is_empty() && bundle_overrides.is_empty() {
            return Ok(());
        }

        let cluster = Self::get_cluster(cluster_id, ctx).await?;
        let disabled =
            artifact_dao::disable_cluster_artifacts(&ctx.db, cluster_id, hashes, bundle_overrides)
                .await?;
        let sharing = link::sharing_with(&ctx.db, &cluster).await?;

        for link in disabled {
            let Some(artifact) = artifact_dao::get_artifact_by_hash(&ctx.db, &link.hash).await?
            else {
                continue;
            };
            let Some(content_type) = ContentType::from_repr(artifact.content_type as u8) else {
                continue;
            };

            if link::shares_content(&cluster, content_type) {
                artifact_dao::set_enabled_for_hash(&ctx.db, &link.hash, 0, &sharing).await?;
            }

            link::try_unlink_materialized(&cluster, content_type, &link.cluster_file_name, &ctx.db)
                .await;
            // The stored name is the clean one; a folder written before the
            // flag became authoritative may still hold the suffixed copy.
            link::try_unlink_materialized(
                &cluster,
                content_type,
                &format!("{}.disabled", link.cluster_file_name),
                &ctx.db,
            )
            .await;
        }

        Ok(())
    }

    /// `target` of `None` means "the opposite of whatever it is now"
    async fn write_artifact_enabled(
        cluster_id: i64,
        hash: &str,
        target: Option<bool>,
        ctx: &ContentCtx,
    ) -> ContentResult<(bool, LiveSync)> {
        let cluster = Self::get_cluster(cluster_id, ctx).await?;
        let artifact = artifact_dao::get_artifact_by_hash(&ctx.db, hash)
            .await?
            .ok_or(PackageError::ArtifactMissing(hash.to_string()))?;

        let link = artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, hash)
            .await?
            .ok_or(PackageError::ArtifactMissing(hash.to_string()))?;

        let content_type =
            ContentType::from_repr(artifact.content_type as u8).ok_or_else(|| {
                ContentError::InvalidData {
                    reason: format!("unknown content type {}", artifact.content_type),
                }
            })?;

        let enabled = target.unwrap_or(link.enabled == 0);
        let file_name = link
            .cluster_file_name
            .trim_end_matches(".disabled")
            .to_string();

        artifact_dao::update_cluster_artifact(
            &ctx.db,
            cluster_id,
            hash,
            &file_name,
            i64::from(enabled),
        )
        .await?;

        if link::shares_content(&cluster, content_type) {
            let sharing = link::sharing_with(&ctx.db, &cluster).await?;
            artifact_dao::set_enabled_for_hash(&ctx.db, hash, i64::from(enabled), &sharing).await?;
        }

        // Only the enable side has an outcome to report; a pack that is not in
        // the running folder needs no removing from it
        let live = if enabled {
            link::try_link_materialized(&cluster, &artifact, &file_name).await
        } else {
            link::try_unlink_materialized(&cluster, content_type, &link.cluster_file_name, &ctx.db)
                .await;
            if link.cluster_file_name != file_name {
                link::try_unlink_materialized(&cluster, content_type, &file_name, &ctx.db).await;
            }
            LiveSync::Skipped
        };

        Ok((enabled, live))
    }

    /// Prefer [`Self::import_local_files`] for anything the user selected in one
    /// go it asks the providers about the whole set in a single request
    #[tracing::instrument(level = "debug", skip(ctx))]
    pub async fn import_local_file(
        path: &Path,
        hash: Option<&str>,
        content_type: ContentType,
        cluster_id: i64,
        ctx: &ContentCtx,
    ) -> ContentResult<ArtifactRow> {
        let cluster = Self::get_cluster(cluster_id, ctx).await?;
        let row = store_local_file(path, hash, content_type, &cluster, ctx).await?;

        describe_imports(&[(row.clone(), content_type)], &cluster, ctx).await;
        Ok(row)
    }

    /// A whole drop at once so identifying twenty jars costs the two requests
    /// one jar would rather than forty
    ///
    /// A file that cannot be stored is reported rather than returned one
    /// unreadable jar must not sink the rest of the selection
    #[tracing::instrument(level = "debug", skip(files, ctx), fields(files = files.len()))]
    pub async fn import_local_files(
        files: &[(PathBuf, ContentType)],
        cluster_id: i64,
        ctx: &ContentCtx,
    ) -> ContentResult<LocalImportReport> {
        let cluster = Self::get_cluster(cluster_id, ctx).await?;

        // A zip handed over as a mod is a container of jars rather than a mod
        // itself: pull the jars out and import those, leaving zips without any
        // jars alone.
        let temp_root =
            std::env::temp_dir().join(format!("oneclient-mods-zip-{}", std::process::id()));
        let files = expand_mod_zips(files, &temp_root).await;

        let mut report = LocalImportReport::default();
        let mut stored = Vec::with_capacity(files.len());

        for (path, content_type) in &files {
            // Hash up front so a copy the instance already has can be reported
            // instead of silently stored again; the cache layer hashes the
            // non-cached remainder anyway, so nothing is hashed twice on the
            // storing path
            let hash = match sha1_file(path).await {
                Ok(hash) => Some(normalize_hash(&hash)),
                Err(_) => None,
            };

            if let Some(hash) = hash.as_deref() {
                let known = artifact_dao::get_artifact_by_hash(&ctx.db, hash).await?;
                if let Some(row) = known
                    && artifact_absolute_path(&row.path)?.exists()
                    && artifact_dao::is_cluster_linked(&ctx.db, cluster_id, hash).await?
                {
                    report.already_installed.push(row);
                    continue;
                }
            }

            match store_local_file(path, hash.as_deref(), *content_type, &cluster, ctx).await {
                Ok(row) => {
                    stored.push((row.clone(), *content_type));
                    report.imported.push(row);
                }
                Err(err) => {
                    tracing::warn!("could not import {}: {err}", path.display());
                    report.failed.push((path.clone(), err));
                }
            }
        }

        describe_imports(&stored, &cluster, ctx).await;
        if polyio::try_exists(&temp_root).await.unwrap_or(false) {
            let _ = polyio::remove_dir_all(&temp_root).await;
        }
        Ok(report)
    }

    #[tracing::instrument(level = "debug", skip(artifacts, cluster, ctx), fields(files = artifacts.len()))]
    pub async fn describe_artifacts(
        artifacts: &[(ArtifactRow, ContentType)],
        cluster: &ClusterRow,
        ctx: &ContentCtx,
    ) {
        describe_imports(artifacts, cluster, ctx).await;
    }

    #[tracing::instrument(level = "debug", skip(ctx, progress))]
    pub async fn resolve_or_download(
        provider_id: ProviderId,
        project_id: &str,
        version_id: &str,
        meta: Option<&DownloadMeta>,
        progress: Option<&oneclient_events::GroupedProgressSession>,
        ctx: &ContentCtx,
    ) -> ContentResult<ArtifactRow> {
        let provider = ctx.providers.get(provider_id)?;

        let version = provider.get_version(project_id, version_id, ctx).await?;

        let project = provider.get_project(project_id, ctx).await?;

        let Some(session) = progress else {
            return Self::download_and_cache(
                provider_id,
                &project,
                &version,
                false,
                meta,
                None,
                ctx,
            )
            .await;
        };
        let size = version.primary_file().map_or(0, |file| file.size).max(1);
        session.expect(oneclient_events::TaskCategory::Packages, 1, size);
        session
            .run_child(
                format!("{} {}", project.name, version.version_number),
                size,
                oneclient_events::TaskCategory::Packages,
                |child| async move {
                    child.set_phase(oneclient_events::TaskPhase::Downloading);
                    Self::download_and_cache(
                        provider_id,
                        &project,
                        &version,
                        false,
                        meta,
                        Some(&child),
                        ctx,
                    )
                    .await
                },
            )
            .await
    }
}

/// A running mod diagnostics session decides which mods are on so adding or
/// removing one underneath it would make its answer wrong
pub(crate) async fn ensure_mods_unlocked(
    cluster_id: i64,
    content_type: Option<ContentType>,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    if content_type == Some(ContentType::Mod)
        && oneclient_db::dao::cluster_bisect::is_active(&ctx.db, cluster_id).await?
    {
        return Err(PackageError::DiagnosticsRunning.into());
    }
    Ok(())
}

/// Replaces zip entries handed over as mods with the jars they contain. Zips
/// without any jar entry (a resource pack dropped on the mods page, say) and
/// zips that cannot be read are handed over untouched, like before.
async fn expand_mod_zips(
    files: &[(PathBuf, ContentType)],
    temp_root: &Path,
) -> Vec<(PathBuf, ContentType)> {
    let mut expanded = Vec::with_capacity(files.len());
    for (path, content_type) in files {
        let is_zip = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        if *content_type != ContentType::Mod || !is_zip {
            expanded.push((path.clone(), *content_type));
            continue;
        }
        match extract_mod_jars(path, temp_root).await {
            Ok(jars) if !jars.is_empty() => {
                tracing::debug!(
                    zip = %path.display(),
                    count = jars.len(),
                    "importing the jars inside a dropped zip"
                );
                expanded.extend(jars.into_iter().map(|jar| (jar, ContentType::Mod)));
            }
            Ok(_) => expanded.push((path.clone(), *content_type)),
            Err(err) => {
                tracing::warn!(
                    zip = %path.display(),
                    %err,
                    "could not open the dropped zip as a mod container"
                );
                expanded.push((path.clone(), *content_type));
            }
        }
    }
    expanded
}

/// Writes every jar entry of a zip into a fresh folder under `temp_root`, one
/// temp file per jar and named after the jar so the imported artifacts keep
/// their original file names.
async fn extract_mod_jars(zip: &Path, temp_root: &Path) -> ContentResult<Vec<PathBuf>> {
    let jar_names: Vec<String> = polyio::zip_entry_names(zip)
        .await?
        .into_iter()
        .filter(|name| {
            !name.ends_with('/')
                && Path::new(name)
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
        })
        .collect();
    if jar_names.is_empty() {
        return Ok(Vec::new());
    }

    let stem = zip
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("zip");
    let dir = temp_root.join(polyio::sanitize_path(stem));
    polyio::create_dir_all(&dir).await?;

    let mut cursor =
        polyio::ZipEntryCursor::open(zip, |name| jar_names.iter().any(|jar| jar == name)).await?;
    let mut jars = Vec::with_capacity(jar_names.len());
    let mut used = std::collections::HashSet::new();
    for name in jar_names {
        let bytes = cursor.read(&name).await?;
        // Keep the jar's own name so the imported artifact is named after it,
        // suffixing a copy from a nested folder whose name collides.
        let base = Path::new(&name)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| name.clone());
        let mut file_name = base.clone();
        let mut attempt = 1;
        while !used.insert(file_name.clone()) {
            file_name = format!("{base}.{attempt}.jar");
            attempt += 1;
        }
        let target = dir.join(polyio::sanitize_path(&file_name));
        polyio::write(&target, &bytes).await?;
        jars.push(target);
    }
    Ok(jars)
}

/// Copies the file into the cache unless an identical one is already there and
/// links it to the cluster working out what it is comes after
async fn store_local_file(
    path: &Path,
    hash: Option<&str>,
    content_type: ContentType,
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<ArtifactRow> {
    ensure_takes_mods(content_type, cluster)?;

    let row = match hash {
        Some(hash) => cache_hashed_file(path, hash, content_type, ctx).await?,
        None => cache_local_file(path, content_type, ctx).await?,
    };
    PackageStore::link_artifact(&row, cluster, None, ctx).await?;
    Ok(row)
}

pub async fn cache_local_file(
    path: &Path,
    content_type: ContentType,
    ctx: &ContentCtx,
) -> ContentResult<ArtifactRow> {
    let hash = normalize_hash(&sha1_file(path).await?);
    cache_hashed_file(path, &hash, content_type, ctx).await
}

async fn cache_hashed_file(
    path: &Path,
    hash: &str,
    content_type: ContentType,
    ctx: &ContentCtx,
) -> ContentResult<ArtifactRow> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PackageError::InvalidLocalFile(path.display().to_string()))?
        .to_string();

    let cached = cached_copy(hash, ctx).await?;
    if let CachedCopy::Intact(row) = cached {
        return Ok(row);
    }

    let dest = cache_file_path(
        content_type,
        ProviderId::Local,
        "imported",
        &hash[..hash.len().min(16)],
        &file_name,
    )?;
    if let Some(parent) = dest.parent() {
        polyio::create_dir_all(parent).await?;
    }
    polyio::copy_replacing(path, &dest).await?;

    let size = polyio::stat(&dest).await?.len();
    let stored_path = relative_cache_path(&dest)?;

    let row = artifact_dao::insert_artifact(
        &ctx.db,
        hash,
        content_type as i64,
        &stored_path,
        &file_name,
        Some(size as i64),
    )
    .await?;
    cached.discard_damaged(&dest, hash).await;
    Ok(row)
}

/// A dropped file arrives as a file name and nothing else so it is worth
/// finding out what it actually is before it lands in the list
///
/// The providers get asked first and for the whole batch at once because a jar
/// downloaded by hand from Modrinth or CurseForge is the same file the browser
/// would have installed and deserves the same card an update check included
/// the jar's own manifest only answers for what neither of them recognises
///
/// Never fails an unidentified mod is still a perfectly good import
#[tracing::instrument(level = "debug", skip(imports, ctx), fields(files = imports.len()))]
async fn describe_imports(imports: &[(ArtifactRow, ContentType)], cluster: &ClusterRow, ctx: &ContentCtx) {
    let mut unknown = Vec::new();
    for (row, content_type) in imports {
        if !already_described(row, ctx).await {
            unknown.push((row, *content_type));
        }
    }

    if unknown.is_empty() {
        return;
    }

    let identities: Vec<FileIdentity> = unknown
        .iter()
        .map(|(row, _)| FileIdentity::from_sha1(&row.hash))
        .collect();

    // Offline or rate limited every jar then falls through to its own manifest
    let found = ctx
        .providers
        .lookup_versions(&identities, ctx)
        .await
        .inspect_err(|err| tracing::debug!("provider lookup failed: {err}"))
        .unwrap_or_default();

    for (row, content_type) in unknown {
        if let Some((provider, version)) = found.get(&row.hash) {
            // A hash can identify a project whose matched build has nothing to do
            // with the cluster the file was dropped into; that jar is a local file
            // and must not end up under the provider as an installable release
            if version_matches_cluster(version, content_type, cluster) {
                match record_release(*provider, version, &row.hash, ctx).await {
                    Ok(()) => continue,
                    Err(err) => {
                        tracing::debug!("could not record a release for {}: {err}", row.file_name);
                    }
                }
            } else {
                tracing::debug!(
                    file = row.file_name,
                    "matched release does not fit the cluster, keeping the file local"
                );
            }
        }

        if let Err(err) = record_manifest(row, content_type, ctx).await {
            tracing::debug!("could not read {} for metadata: {err}", row.file_name);
        }
    }
}

/// Whether the identified build fits the cluster it was imported into, the same
/// loader and game version checks a download has to pass
fn version_matches_cluster(
    version: &VersionDetail,
    content_type: ContentType,
    cluster: &ClusterRow,
) -> bool {
    if content_type == ContentType::Mod {
        let cluster_loader =
            GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla);

        if !version.loaders.is_empty()
            && !version
                .loaders
                .iter()
                .any(|l| cluster_loader.compatible_with(*l))
        {
            return false;
        }
    }

    crate::packages::dependencies::supports_game_version(&version.game_versions, &cluster.mc_version)
}

/// The same file may already have arrived through the browser or an earlier
/// import and describing it again buys nothing
async fn already_described(row: &ArtifactRow, ctx: &ContentCtx) -> bool {
    if artifact_dao::get_release_by_hash(&ctx.db, &row.hash)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        return true;
    }

    !metadata_cache::read_cached_package_meta(
        ctx,
        ProviderId::Local,
        std::slice::from_ref(&row.hash),
    )
    .await
    .is_empty()
}

/// Written exactly as a download would have so the row joins the update flow
/// rather than sitting outside it
pub(crate) async fn record_release(
    provider: ProviderId,
    version: &VersionDetail,
    hash: &str,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let published_at = version.published.to_rfc3339();

    artifact_dao::upsert_provider_release(
        &ctx.db,
        provider as i64,
        &version.project_id,
        &version.version_id,
        hash,
        &version.name,
        &version.version_number,
        Some(published_at.as_str()),
        &serde_json::to_string(&version.game_versions)?,
        &serde_json::to_string(&version.loaders)?,
    )
    .await?;

    Ok(())
}

/// Cached under the artifact hash because a mod nobody recognises has no
/// project id to be keyed by
async fn record_manifest(
    row: &ArtifactRow,
    content_type: ContentType,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let path = artifact_absolute_path(&row.path)?;
    let (name, description, author, icon) = match content_type {
        ContentType::Mod => {
            let manifest = local_manifest::read_jar_manifest(&path).await;
            let icon = match &manifest.icon_entry {
                Some(entry) => store_local_icon(&row.hash, &path, entry).await,
                None => None,
            };
            let author = manifest.author_line();
            (manifest.name, manifest.description, author, icon)
        }
        ContentType::ResourcePack => {
            if polyio::stat(&path).await.is_err() {
                return Ok(());
            }
            let pack = pack_meta::read_pack_meta(&path).await;
            let icon = match &pack.icon {
                Some(bytes) => match pack_meta::store_pack_icon(bytes).await {
                    Some(icon) => Some(icon),
                    None => return Ok(()),
                },
                None => None,
            };
            (None, pack.description, String::new(), icon)
        }
        _ => return Ok(()),
    };

    // A jar that parsed to nothing still gets a row so `already_described` stops
    // both providers being asked about it on every later import
    meta_dao::upsert_package_metadata(
        &ctx.db,
        ProviderId::Local as i64,
        &row.hash,
        &name.unwrap_or_else(|| strip_formatting(&row.file_name)),
        description.as_deref().unwrap_or_default(),
        &author,
        icon.as_deref(),
    )
    .await?;

    Ok(())
}

pub(crate) async fn describe_local_packs(hashes: &[String], ctx: &ContentCtx) {
    for hash in hashes {
        let row = match artifact_dao::get_artifact_by_hash(&ctx.db, hash).await {
            Ok(Some(row)) if row.content_type == ContentType::ResourcePack as i64 => row,
            Ok(_) => continue,
            Err(err) => {
                tracing::debug!("could not look up artifact {hash}: {err}");
                continue;
            }
        };
        if let Err(err) = record_manifest(&row, ContentType::ResourcePack, ctx).await {
            tracing::debug!("could not read {} for metadata: {err}", row.file_name);
        }
    }
}

/// Kept out of the package cache which the collector sweeps by artifact path
/// and would take an icon sitting next to its jar for an orphan
async fn store_local_icon(hash: &str, jar: &std::path::Path, entry: &str) -> Option<String> {
    let bytes = local_manifest::read_jar_icon(jar, entry).await?;
    if bytes.is_empty() {
        return None;
    }

    let extension = std::path::Path::new(entry)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| ext.len() <= 4 && ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("png")
        .to_ascii_lowercase();
    let name = format!("{hash}.{extension}");

    let dir = common_paths::local_icons_dir().ok()?;
    polyio::create_dir_all(&dir).await.ok()?;
    polyio::write(dir.join(&name), &bytes).await.ok()?;

    Some(format!("{}{name}", common_paths::LOCAL_IMAGE_SCHEME))
}

#[tracing::instrument(level = "debug", skip(row, ctx), fields(hash = %row.hash))]
async fn row_to_cached(row: ArtifactRow, ctx: &ContentCtx) -> ContentResult<CachedArtifact> {
    let path = artifact_absolute_path(&row.path)?;
    let release = artifact_dao::get_release_by_hash(&ctx.db, &row.hash)
        .await?
        .map(|r| ProviderReleaseInfo {
            provider: ProviderId::from_repr(r.provider as u8).unwrap_or(ProviderId::Local),
            project_id: r.project_id,
            version_id: r.version_id,
            display_name: r.display_name,
            display_version: r.display_version,
            mc_versions: serde_json::from_str(&r.mc_versions).unwrap_or_default(),
            loaders: serde_json::from_str(&r.mc_loaders).unwrap_or_default(),
        });

    Ok(CachedArtifact {
        hash: row.hash,
        content_type: ContentType::from_repr(row.content_type as u8).unwrap_or(ContentType::Mod),
        path,
        file_name: row.file_name,
        size_bytes: row.size_bytes.map(|s| s as u64),
        release,
    })
}

fn ensure_compatible(
    project: &ProjectDetail,
    version: &VersionDetail,
    cluster: &ClusterRow,
) -> ContentResult<()> {
    ensure_takes_mods(project.content_type, cluster)?;

    if project.provider == ProviderId::Local {
        return Ok(());
    }

    if project.content_type == ContentType::Mod {
        let cluster_loader =
            GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla);

        if !version.loaders.is_empty()
            && !version
                .loaders
                .iter()
                .any(|l| cluster_loader.compatible_with(*l))
        {
            return Err(PackageError::IncompatibleLoader.into());
        }
    }

    if !crate::packages::dependencies::supports_game_version(
        &version.game_versions,
        &cluster.mc_version,
    ) {
        return Err(PackageError::IncompatibleMcVersion.into());
    }

    Ok(())
}

fn ensure_takes_mods(content_type: ContentType, cluster: &ClusterRow) -> ContentResult<()> {
    let vanilla = GameLoader::from_repr(cluster.mc_loader as u8)
        .is_none_or(|loader| loader == GameLoader::Vanilla);

    if content_type == ContentType::Mod && vanilla && cluster.is_isolated() {
        return Err(PackageError::IncompatibleLoader.into());
    }

    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::packages::types::PackageBody;
    use chrono::Utc;

    async fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = tokio::fs::File::create(path).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        for (name, bytes) in entries {
            let builder =
                async_zip::ZipEntryBuilder::new((*name).into(), async_zip::Compression::Deflate);
            writer
                .write_entry_whole(builder, bytes)
                .await
                .unwrap();
        }
        writer.close().await.unwrap();
    }

    fn project(content_type: ContentType) -> ProjectDetail {
        ProjectDetail {
            id: "p".into(),
            slug: "p".into(),
            provider: ProviderId::Modrinth,
            content_type,
            name: "p".into(),
            summary: String::new(),
            author: String::new(),
            members: Vec::new(),
            gallery: Vec::new(),
            body: PackageBody::Raw(String::new()),
            license: None,
            links: Vec::new(),
            version_ids: Vec::new(),
            game_versions: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            created: Utc::now(),
            updated: Utc::now(),
            downloads: 0,
        }
    }

    fn version(loaders: Vec<GameLoader>, game_versions: Vec<&str>) -> VersionDetail {
        VersionDetail {
            version_id: "v".into(),
            project_id: "p".into(),
            name: "v".into(),
            version_number: "1".into(),
            changelog: None,
            game_versions: game_versions.into_iter().map(Into::into).collect(),
            loaders,
            published: Utc::now(),
            downloads: 0,
            files: Vec::new(),
            dependencies: Vec::new(),
        }
    }

    pub(crate) fn cluster(loader: GameLoader, mc_version: &str) -> ClusterRow {
        ClusterRow {
            id: 1,
            name: "c".into(),
            folder_name: "c".into(),
            setting_profile_name: None,
            mc_version: mc_version.into(),
            mc_loader: loader as i64,
            stage: 0,
            mc_loader_version: None,
            created_at: None,
            last_played: None,
            overall_played: None,
            linked_modpack_hash: None,
            kind: 0,
            user_created: 0,
            description: None,
            tags: "[]".into(),
            cover_path: None,
            takes_bundles: 0,
        }
    }

    #[test]
    fn resource_pack_installs_into_modded_cluster() {
        let result = ensure_compatible(
            &project(ContentType::ResourcePack),
            &version(vec![GameLoader::Vanilla], vec!["1.21.4"]),
            &cluster(GameLoader::Fabric, "1.21.4"),
        );

        assert!(result.is_ok(), "resource packs are not bound to the loader");
    }

    #[test]
    fn mod_still_rejects_incompatible_loader() {
        let result = ensure_compatible(
            &project(ContentType::Mod),
            &version(vec![GameLoader::Forge], vec!["1.21.4"]),
            &cluster(GameLoader::Fabric, "1.21.4"),
        );

        assert!(matches!(
            result,
            Err(ContentError::Package(PackageError::IncompatibleLoader))
        ));
    }

    #[test]
    fn resource_pack_still_rejects_incompatible_mc_version() {
        let result = ensure_compatible(
            &project(ContentType::ResourcePack),
            &version(vec![GameLoader::Vanilla], vec!["1.7.10"]),
            &cluster(GameLoader::Fabric, "1.21.4"),
        );

        assert!(matches!(
            result,
            Err(ContentError::Package(PackageError::IncompatibleMcVersion))
        ));
    }

    #[tokio::test]
    async fn a_manual_download_replaces_a_damaged_cached_pack() {
        oneclient_common::paths::set_data_dir(std::env::temp_dir().join("oneclient-content-test"));
        let dir = polyio::testing::ScratchDir::new("manual-download");
        let ctx = ContentCtx::new(
            oneclient_db::connect(dir.path().join("test.db")).await.unwrap(),
            oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
            oneclient_events::EventBus::new(tokio::sync::mpsc::unbounded_channel().0),
            super::super::provider::PackageProviderRegistry::new(),
            Default::default(),
        );
        let wanted = b"the real pack";
        let sha1 = polyio::sha1_bytes(wanted);
        let mut version = version(Vec::new(), Vec::new());
        version.files.push(super::super::types::VersionFile {
            sha1: sha1.to_uppercase(),
            url: String::new(),
            file_name: "pack.zip".into(),
            primary: true,
            size: wanted.len() as u64,
            fingerprint: None,
        });
        let damaged = dir.path().join("pack.zip");
        tokio::fs::write(&damaged, b"bad").await.unwrap();
        artifact_dao::insert_artifact(
            &ctx.db,
            &sha1,
            ContentType::Modpack as i64,
            damaged.to_str().unwrap(),
            "pack.zip",
            Some(3),
        )
        .await
        .unwrap();
        let project = project(ContentType::Modpack);

        let result = PackageStore::download_and_cache(
            ProviderId::CurseForge,
            &project,
            &version,
            false,
            None,
            None,
            &ctx,
        )
        .await;

        let Err(ContentError::Package(PackageError::ManualDownload(file))) = result else {
            panic!("expected a manual download, got {result:?}");
        };
        assert_eq!(file.sha1, sha1);
        assert_eq!(file.file_name, "pack.zip");

        let downloaded = dir.path().join("downloads").join("pack.zip");
        tokio::fs::create_dir_all(downloaded.parent().unwrap()).await.unwrap();
        tokio::fs::write(&downloaded, wanted).await.unwrap();
        cache_local_file(&downloaded, ContentType::Modpack, &ctx).await.unwrap();

        let row = PackageStore::download_and_cache(
            ProviderId::CurseForge,
            &project,
            &version,
            false,
            None,
            None,
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(row.hash, sha1);
        let cached = artifact_absolute_path(&row.path).unwrap();
        let read = tokio::fs::read(&cached).await;
        let _ = std::fs::remove_dir_all(cached.parent().unwrap());
        assert_eq!(read.unwrap(), wanted);
#[tokio::test]
    async fn a_zip_of_mods_expands_to_its_jars() {
        let root = polyio::testing::ScratchDir::new("mods_zip_expands");
        polyio::create_dir_all(root.path()).await.unwrap();
        let zip = root.path().join("pack of mods.zip");
        write_zip(
            &zip,
            &[
                ("sodium.jar", b"first".as_slice()),
                ("nested/deep/flashback.jar", b"second".as_slice()),
                ("pack.mcmeta", b"not a jar".as_slice()),
            ],
        )
        .await;

        let temp_root = root.path().join("temp");
        let jars = extract_mod_jars(&zip, &temp_root).await.unwrap();

        assert_eq!(jars.len(), 2);
        let mut names: Vec<String> = jars
            .iter()
            .map(|jar| jar.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["flashback.jar", "sodium.jar"]);
        for jar in &jars {
            let name = jar.file_name().unwrap().to_string_lossy();
            let expected: &[u8] = if name == "sodium.jar" {
                b"first"
            } else {
                b"second"
            };
            assert_eq!(polyio::read(jar).await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn a_zip_without_jars_stays_whole() {
        let root = polyio::testing::ScratchDir::new("mods_zip_without_jars");
        polyio::create_dir_all(root.path()).await.unwrap();
        let zip = root.path().join("resource.zip");
        write_zip(&zip, &[("pack.mcmeta", b"{}".as_slice())]).await;
        let temp_root = root.path().join("temp");

        let files = expand_mod_zips(
            &[(zip.clone(), ContentType::Mod), (zip.clone(), ContentType::ResourcePack)],
            &temp_root,
        )
        .await;

        assert_eq!(files.len(), 2);
        assert_eq!(files[0], (zip.clone(), ContentType::Mod));
        assert_eq!(files[1], (zip.clone(), ContentType::ResourcePack));
    }
}
