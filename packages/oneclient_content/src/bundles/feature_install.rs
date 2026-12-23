use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Instant, SystemTime};

use oneclient_common::{domain::ContentType, paths};
use oneclient_db::dao::{artifact as artifact_dao, cluster_bundle as bundle_dao, cluster_feature};
use oneclient_db::models::{ArtifactRow, ClusterRow, OverrideType};
use oneclient_events::{GroupedProgressChild, GroupedProgressSession, TaskCategory};

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::read_jar_manifest;
use crate::packages::store::{
    DownloadMeta, PackageStore, artifact_absolute_path, download_external, drop_unmanaged_mod,
    ensure_mods_unlocked, unlink_materialized,
};

use super::install::{
    PresentContent, accepted_bundles, file_child, find_override, find_user_suppression,
    overrides_outside_declined, removable_content_type, resolve_bundle_version, takes_bundle,
    wants_file,
};
use super::{BundleArchive, BundleFile, BundleFileKind, overrides};

async fn fetch(
    file: &BundleFile,
    meta: &DownloadMeta,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<(ArtifactRow, String)> {
    match &file.kind {
        BundleFileKind::Managed {
            provider,
            project_id,
            version_id,
            sha1,
        } => {
            let project = crate::packages::cached_project_detail(
                ctx,
                *provider,
                project_id,
                file.content_type(),
            )
            .await;
            let version =
                resolve_bundle_version(*provider, project_id, version_id, sha1, ctx).await?;
            let artifact = PackageStore::download_and_cache(
                *provider,
                &project,
                &version,
                false,
                Some(meta),
                child,
                ctx,
            )
            .await?;
            let name = artifact.file_name.clone();
            Ok((artifact, name))
        }
        BundleFileKind::External { file, .. } => {
            let artifact = download_external(file, false, Some(meta), child, ctx).await?;
            Ok((artifact, file.name.clone()))
        }
    }
}

/// Installs an explicit feature plan while the caller holds the package mutation guard.
/// Existing links are left alone even when they point to the exact artifact being installed.
pub async fn install_feature_bundles(
    cluster_id: i64,
    bundles: &super::manager::BundlesManager,
    archives: &[BundleArchive],
    progress: Option<&GroupedProgressSession>,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    install(cluster_id, bundles, archives, progress, ctx, None).await
}

pub(super) async fn install(
    cluster_id: i64,
    bundles: &super::manager::BundlesManager,
    archives: &[BundleArchive],
    progress: Option<&GroupedProgressSession>,
    ctx: &ContentCtx,
    deadline: Option<Instant>,
) -> ContentResult<()> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let meta = bundles.download_meta(&cluster).await;
    let accepted = accepted_bundles(cluster_id, ctx).await?;
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let suppressors =
        overrides_outside_declined(cluster_id, archives, overrides.clone(), ctx).await?;
    for archive in archives {
        let bundle = &archive.manifest.name;
        if bundle == crate::modpacks::MODPACK_BUNDLE_NAME
            || crate::modpacks::is_imported_bundle(bundle)
        {
            continue;
        }
        oneclient_db::dao::cluster_feature::record_bundle(&ctx.db, cluster_id, bundle).await?;
        let taken = takes_bundle(archive, &accepted);
        if taken {
            overrides::sync_feature_overrides(&archive.bundle.path, bundle, &cluster).await?;
        }

        let present = PresentContent::load(cluster_id, ctx).await?;
        let files = archive.manifest.files.iter().filter(|file| {
            let package = file.kind.package_id();
            wants_file(
                file,
                find_override(&overrides, bundle, &package)
                    .or_else(|| find_user_suppression(&suppressors, &package)),
                taken,
            ) && find_user_suppression(&overrides, &package) != Some(OverrideType::Removed)
                && !present.contains(file)
        });
        let files: Vec<_> = files.collect();
        if let Some(progress) = progress {
            progress.expect(
                TaskCategory::Packages,
                files.len() as u64,
                files.iter().map(|file| file.size.max(1)).sum(),
            );
        }
        for file in files {
            let child = file_child(file, progress);
            let download = fetch(file, &meta, child.as_ref(), ctx);
            let downloaded = match deadline {
                Some(deadline) => match tokio::time::timeout_at(deadline.into(), download).await {
                    Ok(result) => result,
                    Err(_) => return Ok(()),
                },
                None => download.await,
            };
            let result = match downloaded {
                Ok((artifact, name)) => {
                    link_prepared(&cluster, bundle, file, artifact, name, ctx, None).await
                }
                Err(err) => Err(err),
            };
            if let Some(child) = child {
                child.finish();
            }
            result?;
        }
    }
    Ok(())
}

/// Removes a feature's cluster link without evicting its cached artifact or
/// changing the user's bundle package choices.
pub async fn unlink_feature_artifact(
    cluster_id: i64,
    hash: &str,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let content_type = removable_content_type(cluster_id, hash, ctx).await?;
    let link = artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, hash).await?;
    artifact_dao::unlink_cluster_artifact(&ctx.db, cluster_id, hash).await?;
    if let (Some(content_type), Some(link)) = (content_type, link) {
        drop_unmanaged_mod(
            &cluster,
            content_type,
            &link.cluster_file_name,
            hash,
            &ctx.db,
        )
        .await;
        unlink_materialized(
            &cluster,
            content_type,
            &link.cluster_file_name,
            &ctx.db,
            Some(hash),
        )
        .await;
    }
    Ok(())
}

pub(super) async fn link(
    cluster: &ClusterRow,
    bundle: &str,
    file: &BundleFile,
    meta: &DownloadMeta,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
    replacing: Option<&str>,
) -> ContentResult<Option<String>> {
    let (artifact, name) = fetch(file, meta, child, ctx).await?;
    link_prepared(cluster, bundle, file, artifact, name, ctx, replacing).await
}

async fn link_prepared(
    cluster: &ClusterRow,
    bundle: &str,
    file: &BundleFile,
    artifact: ArtifactRow,
    name: String,
    ctx: &ContentCtx,
    replacing: Option<&str>,
) -> ContentResult<Option<String>> {
    let id = cluster.id;
    if artifact_dao::get_cluster_artifact(&ctx.db, id, &artifact.hash)
        .await?
        .is_some()
    {
        // A linked hash can be the player's own copy or another pack's copy.
        return Ok((replacing == Some(artifact.hash.as_str())).then_some(artifact.hash));
    }

    let package = file.kind.package_id();
    let content_type = file.content_type();
    let root = paths::cluster_dir(&cluster.folder_name)?.join(content_type.folder_name());
    let mut linked = artifact_dao::list_cluster_artifacts_detailed(&ctx.db, id).await?;
    // A materialized copy of the previous version is ours only while its
    // contents still match the tracked hash. Keep player replacements safe.
    let mut previous = None;
    if let Some(row) = linked
        .iter()
        .find(|row| Some(row.hash.as_str()) == replacing && row.content_type == content_type as i64)
    {
        let path = root.join(&row.cluster_file_name);
        for candidate in [
            path,
            root.join(format!("{}.disabled", row.cluster_file_name)),
        ] {
            if polyio::sha1_file(&candidate)
                .await
                .is_ok_and(|hash| hash == row.hash)
            {
                previous = Some(candidate);
                break;
            }
        }
    }
    let mut collision = false;
    for candidate in [root.join(&name), root.join(format!("{name}.disabled"))] {
        if previous.as_ref() != Some(&candidate) && polyio::try_exists(&candidate).await? {
            collision = true;
        }
    }
    linked.retain(|row| Some(row.hash.as_str()) != replacing);
    let name_in_use = linked.iter().any(|row| {
        row.content_type == content_type as i64 && row.cluster_file_name.eq_ignore_ascii_case(&name)
    });
    let duplicate_mod = content_type == ContentType::Mod
        && duplicates_existing_mod(cluster, &artifact.path, &linked, previous.as_deref(), ctx)
            .await?;
    if collision || name_in_use || duplicate_mod {
        cluster_feature::displace_package(&ctx.db, id, bundle, &package).await?;
        return Ok(None);
    }

    ensure_mods_unlocked(id, Some(content_type), ctx).await?;
    let linked = cluster_feature::link_artifact(
        &ctx.db,
        id,
        &artifact.hash,
        &name,
        bundle,
        &file.kind.bundle_version_id(),
        &package,
    )
    .await?;
    Ok(linked.then_some(artifact.hash))
}

type ModIds = HashMap<PathBuf, (SystemTime, u64, Option<String>)>;

/// The mod id a jar declares. Kept while the file is unchanged: every feature
/// mod is compared with every mod there, which can be hundreds
async fn mod_id(jar: &Path) -> Option<String> {
    static KNOWN: LazyLock<Mutex<ModIds>> = LazyLock::new(Mutex::default);
    let meta = tokio::fs::metadata(jar).await.ok()?;
    let (at, size) = (meta.modified().ok()?, meta.len());
    if let Some((_, _, id)) = KNOWN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(jar)
        .filter(|(known, length, _)| (*known, *length) == (at, size))
    {
        return id.clone();
    }
    let id = read_jar_manifest(jar).await.mod_id;
    KNOWN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(jar.to_path_buf(), (at, size, id.clone()));
    id
}

async fn duplicates_existing_mod(
    cluster: &ClusterRow,
    artifact_path: &str,
    linked: &[oneclient_db::models::LinkedArtifactRow],
    previous: Option<&std::path::Path>,
    ctx: &ContentCtx,
) -> ContentResult<bool> {
    let artifact = artifact_absolute_path(artifact_path)?;
    let Some(incoming) = mod_id(&artifact).await else {
        return Ok(false);
    };
    for row in linked
        .iter()
        .filter(|row| row.content_type == ContentType::Mod as i64)
    {
        if let Some(existing) = artifact_dao::get_artifact_by_hash(&ctx.db, &row.hash).await?
            && mod_id(&artifact_absolute_path(&existing.path)?)
                .await
                .is_some_and(|id| id.eq_ignore_ascii_case(&incoming))
        {
            return Ok(true);
        }
    }
    let mods = paths::cluster_dir(&cluster.folder_name)?.join(ContentType::Mod.folder_name());
    // Forge also loads what sits in a folder named after the game version
    for dir in [mods.join(&cluster.mc_version), mods] {
        let Ok(mut files) = polyio::read_dir(dir).await else {
            continue;
        };
        while let Some(file) = files.next_entry().await? {
            let path = file.path();
            if previous == Some(path.as_path()) {
                continue;
            }
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                && mod_id(&path)
                    .await
                    .is_some_and(|id| id.eq_ignore_ascii_case(&incoming))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
