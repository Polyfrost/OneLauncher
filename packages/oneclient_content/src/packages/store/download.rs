use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::models::ArtifactRow;

use super::paths::{artifact_absolute_path, cache_file_path, relative_cache_path};
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::local_manifest;
use crate::packages::types::{ExternalFile, VersionDetail, VersionFile};
use oneclient_common::constants::MODRINTH_CDN_PREFIX;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::models::ClusterRow;
use oneclient_events::GroupedProgressChild;
use polyio::normalize_hash;
use std::path::{Path, PathBuf};

pub(crate) enum CachedCopy {
    Intact(ArtifactRow),
    Damaged(PathBuf),
    Missing,
}

impl CachedCopy {
    /// Removes the damaged copy once its replacement is written to `dest`
    pub(super) async fn discard_damaged(self, dest: &Path, hash: &str) {
        if let Self::Damaged(damaged) = self
            && damaged != dest
            && !oneclient_net::matches_on_disk(&damaged, hash).await
        {
            polyio::remove_file(&damaged).await.ok();
        }
    }
}

pub(crate) async fn cached_copy(hash: &str, ctx: &ContentCtx) -> ContentResult<CachedCopy> {
    let Some(row) = artifact_dao::get_artifact_by_hash(&ctx.db, hash).await? else {
        return Ok(CachedCopy::Missing);
    };
    let cached = artifact_absolute_path(&row.path)?;
    if !cached.exists() {
        return Ok(CachedCopy::Missing);
    }
    if oneclient_net::matches_on_disk(&cached, hash).await {
        return Ok(CachedCopy::Intact(row));
    }
    tracing::warn!(
        "cached copy of {hash} at {} does not match its hash, replacing it",
        cached.display()
    );
    Ok(CachedCopy::Damaged(cached))
}

pub(super) async fn refile_pack(
    row: ArtifactRow,
    requested: ContentType,
    ctx: &ContentCtx,
) -> ContentResult<ArtifactRow> {
    if row.content_type != ContentType::Mod as i64 {
        return Ok(row);
    }
    let path = artifact_absolute_path(&row.path)?;
    let Some(content_type) = local_manifest::pack_stored_as_mod(&path, requested).await else {
        return Ok(row);
    };

    tracing::info!(file = %row.file_name, ?content_type, "filing a pack that was stored as a mod");
    let row = artifact_dao::insert_artifact(
        &ctx.db,
        &row.hash,
        content_type as i64,
        &row.path,
        &row.file_name,
        row.size_bytes,
    )
    .await?;
    if let Err(err) = super::record_manifest(&row, content_type, ctx).await {
        tracing::debug!("could not read {} for metadata: {err}", row.file_name);
    }
    Ok(row)
}

/// What a file is downloaded for. Modrinth reads it from the
/// `modrinth-download-meta` header to fill in the game version and loader of
/// its download analytics
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DownloadMeta {
    pub game_version: String,
    pub loader: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DownloadReason>,
    /// Modrinth version id of the modpack the file is part of
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependent_on: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadReason {
    Modpack,
}

impl DownloadMeta {
    pub fn new(mc_version: &str, loader: GameLoader) -> Self {
        Self {
            game_version: mc_version.to_string(),
            loader: loader.modrinth_name(),
            reason: None,
            dependent_on: None,
        }
    }

    pub fn for_cluster(cluster: &ClusterRow) -> Self {
        let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or_default();
        Self::new(&cluster.mc_version, loader)
    }

    /// Only Modrinth's CDN gets the header, other hosts have no use for it
    fn headers(meta: Option<&Self>, url: &str) -> reqwest::header::HeaderMap {
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(meta) = meta
            && url.starts_with(MODRINTH_CDN_PREFIX)
            && let Ok(json) = serde_json::to_string(meta)
            && let Ok(value) = reqwest::header::HeaderValue::from_str(&json)
        {
            headers.insert("modrinth-download-meta", value);
        }
        headers
    }
}

#[tracing::instrument(level = "debug", skip(child, ctx))]
pub async fn ensure_artifact_file(
    hash: &str,
    url: &str,
    dest: &Path,
    meta: Option<&DownloadMeta>,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<u64> {
    if oneclient_net::matches_on_disk(dest, hash).await {
        return Ok(polyio::stat(dest).await?.len());
    }

    tracing::debug!("downloading artifact file");
    // Modrinth and CurseForge both index by SHA-1
    let expected = polyio::Checksum::sha1(hash);
    oneclient_net::download_verified_with_headers(
        &ctx.net,
        &ctx.events,
        url,
        &DownloadMeta::headers(meta, url),
        dest,
        Some(&expected),
        0,
        child
            .cloned()
            .map(oneclient_net::ResponseNotifyOptions::grouped),
    )
    .await?;

    Ok(polyio::stat(dest).await?.len())
}

#[allow(clippy::too_many_arguments)]
#[tracing::instrument(level = "debug", skip(version, file, meta, child, ctx))]
pub async fn download_version_file(
    provider: ProviderId,
    project_id: &str,
    version: &VersionDetail,
    content_type: ContentType,
    file: &VersionFile,
    force: bool,
    meta: Option<&DownloadMeta>,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<ArtifactRow> {
    let hash = normalize_hash(&file.sha1);
    let cached = if force {
        CachedCopy::Missing
    } else {
        cached_version_file(provider, project_id, version, content_type, &hash, ctx).await?
    };
    if let CachedCopy::Intact(row) = cached {
        return Ok(row);
    }

    let dest = cache_file_path(
        content_type,
        provider,
        project_id,
        &version.version_id,
        &file.file_name,
    )?;

    let size = ensure_artifact_file(&hash, &file.url, &dest, meta, child, ctx).await?;
    let content_type = local_manifest::settle_content_type(&dest, content_type).await;
    let stored_path = relative_cache_path(&dest)?;

    let row = artifact_dao::insert_artifact(
        &ctx.db,
        &hash,
        content_type as i64,
        &stored_path,
        &file.file_name,
        Some(size as i64),
    )
    .await?;
    cached.discard_damaged(&dest, &hash).await;

    record_release(provider, project_id, version, &hash, ctx).await?;

    Ok(row)
}

pub(super) async fn cached_version_file(
    provider: ProviderId,
    project_id: &str,
    version: &VersionDetail,
    content_type: ContentType,
    hash: &str,
    ctx: &ContentCtx,
) -> ContentResult<CachedCopy> {
    let mut cached = cached_copy(hash, ctx).await?;
    if let CachedCopy::Intact(row) = cached {
        cached = CachedCopy::Intact(refile_pack(row, content_type, ctx).await?);
        // The cached copy may have arrived as a local import, which
        // knows nothing of its provider; this download does
        record_release(provider, project_id, version, hash, ctx).await?;
    }
    Ok(cached)
}

async fn record_release(
    provider: ProviderId,
    project_id: &str,
    version: &VersionDetail,
    hash: &str,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let published_at = version.published.to_rfc3339();

    artifact_dao::upsert_provider_release(
        &ctx.db,
        provider as i64,
        project_id,
        &version.version_id,
        hash,
        &version.name,
        &version.version_number,
        Some(published_at.as_str()),
        &serde_json::to_string(&version.game_versions)?,
        &serde_json::to_string(&version.loaders)?,
    )
    .await?;

    // The provider handed us the dependency list along with the version, and
    // this is the only moment it is guaranteed to be in hand. Keeping it is what
    // lets the launcher answer "what needs this?" later without a round trip
    // per installed package — see `crate::packages::dependents`.
    store_release_dependencies(provider, project_id, version, ctx).await?;

    Ok(())
}

pub(crate) async fn store_release_dependencies(
    provider: ProviderId,
    project_id: &str,
    version: &VersionDetail,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let dependencies: Vec<(String, String, String)> = version
        .dependencies
        .iter()
        .map(|dep| {
            (
                dep.project_id.clone().unwrap_or_default(),
                dep.version_id.clone().unwrap_or_default(),
                dep.kind.as_str().to_string(),
            )
        })
        .collect();

    artifact_dao::replace_release_dependencies(
        &ctx.db,
        provider as i64,
        project_id,
        &version.version_id,
        &dependencies,
    )
    .await?;

    Ok(())
}

#[tracing::instrument(level = "debug", skip(file, meta, child, ctx), fields(name = %file.name))]
pub async fn download_external(
    file: &ExternalFile,
    force: bool,
    meta: Option<&DownloadMeta>,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<ArtifactRow> {
    if !polyio::Checksum::sha1(&file.sha1).is_well_formed() {
        return Err(crate::error::ContentError::InvalidData {
            reason: format!("'{}' has an invalid SHA-1 hash", file.name),
        });
    }
    let hash = normalize_hash(&file.sha1);
    let cached = if force {
        CachedCopy::Missing
    } else {
        cached_copy(&hash, ctx).await?
    };
    if let CachedCopy::Intact(row) = cached {
        return refile_pack(row, file.content_type, ctx).await;
    }

    let dest = cache_file_path(
        file.content_type,
        ProviderId::Local,
        "external",
        &hash[..hash.len().min(16)],
        &file.name,
    )?;
    let size = ensure_artifact_file(&hash, &file.url, &dest, meta, child, ctx).await?;
    let content_type = local_manifest::settle_content_type(&dest, file.content_type).await;
    let stored_path = relative_cache_path(&dest)?;

    let row = artifact_dao::insert_artifact(
        &ctx.db,
        &hash,
        content_type as i64,
        &stored_path,
        &file.name,
        Some(size as i64),
    )
    .await?;
    cached.discard_damaged(&dest, &hash).await;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modrinth_downloads_say_what_they_are_for() {
        let meta = DownloadMeta::new("1.21.11", GameLoader::Fabric);
        let url = "https://cdn.modrinth.com/data/AANobbMI/versions/x/sodium.jar";

        let headers = DownloadMeta::headers(Some(&meta), url);

        assert_eq!(
            headers["modrinth-download-meta"],
            r#"{"game_version":"1.21.11","loader":"fabric"}"#
        );
    }

    #[test]
    fn modpack_downloads_name_their_modpack() {
        let meta = DownloadMeta {
            reason: Some(DownloadReason::Modpack),
            dependent_on: Some("zSLSxmnP".to_string()),
            ..DownloadMeta::new("1.21.11", GameLoader::Fabric)
        };
        let url = "https://cdn.modrinth.com/data/AANobbMI/versions/x/sodium.jar";

        assert_eq!(
            DownloadMeta::headers(Some(&meta), url)["modrinth-download-meta"],
            r#"{"game_version":"1.21.11","loader":"fabric","reason":"modpack","dependent_on":"zSLSxmnP"}"#
        );
    }

    #[test]
    fn other_hosts_get_no_modrinth_header() {
        let meta = DownloadMeta::new("1.21.11", GameLoader::Fabric);

        assert!(
            DownloadMeta::headers(Some(&meta), "https://edge.forgecdn.net/files/1/2/a.jar")
                .is_empty()
        );
        assert!(
            DownloadMeta::headers(None, "https://cdn.modrinth.com/data/a/versions/b/c.jar")
                .is_empty()
        );
    }
}
