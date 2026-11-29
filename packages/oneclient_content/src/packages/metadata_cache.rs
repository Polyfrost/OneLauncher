use std::collections::HashMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::package_metadata as meta_dao;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::ProviderId;
use crate::packages::store::artifact_absolute_path;
use crate::packages::types::{
    DependencyKind, PackageBody, ProjectDetail, VersionDependency, VersionDetail, VersionFile,
};
use oneclient_common::domain::{ContentType, GameLoader};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedPackageMeta {
    pub provider: ProviderId,
    pub updated_at: Option<String>,
    pub project_id: String,
    pub name: String,
    pub summary: String,
    pub author: String,
    pub icon_url: Option<String>,
}

#[tracing::instrument(level = "debug", skip(ctx, project_ids))]
pub async fn read_cached_package_meta(
    ctx: &ContentCtx,
    provider: ProviderId,
    project_ids: &[String],
) -> HashMap<String, CachedPackageMeta> {
    if project_ids.is_empty() {
        return HashMap::new();
    }

    let rows = meta_dao::get_package_metadata_batch(&ctx.db, provider as i64, project_ids)
        .await
        .unwrap_or_default();

    rows.into_iter()
        .map(|row| {
            (
                row.project_id.clone(),
                CachedPackageMeta {
                    provider,
                    updated_at: row.updated_at,
                    project_id: row.project_id,
                    name: row.name,
                    summary: row.summary,
                    author: row.author,
                    icon_url: row.icon_url,
                },
            )
        })
        .collect()
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn cached_project_detail(
    ctx: &ContentCtx,
    provider: ProviderId,
    project_id: &str,
    content_type: ContentType,
) -> ProjectDetail {
    let cached =
        read_cached_package_meta(ctx, provider, std::slice::from_ref(&project_id.to_string()))
            .await;
    let meta = cached.get(project_id);

    ProjectDetail {
        id: project_id.to_string(),
        slug: String::new(),
        provider,
        content_type,
        name: meta
            .map(|m| m.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| project_id.to_string()),
        summary: meta.map(|m| m.summary.clone()).unwrap_or_default(),
        author: meta.map(|m| m.author.clone()).unwrap_or_default(),
        members: Vec::new(),
        gallery: Vec::new(),
        body: PackageBody::Raw(String::new()),
        license: None,
        links: Vec::new(),
        version_ids: Vec::new(),
        game_versions: Vec::new(),
        loaders: Vec::new(),
        icon_url: meta.and_then(|m| m.icon_url.clone()),
        created: Utc::now(),
        updated: Utc::now(),
        downloads: 0,
    }
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn get_version_cached(
    ctx: &ContentCtx,
    provider: ProviderId,
    project_id: &str,
    version_id: &str,
) -> ContentResult<VersionDetail> {
    if let Some(cached) = cached_version_detail(ctx, provider, project_id, version_id).await {
        return Ok(cached);
    }

    ctx.providers
        .get(provider)?
        .get_version(project_id, version_id, ctx)
        .await
}

#[tracing::instrument(level = "debug", skip(ctx))]
async fn cached_version_detail(
    ctx: &ContentCtx,
    provider: ProviderId,
    project_id: &str,
    version_id: &str,
) -> Option<VersionDetail> {
    let release =
        artifact_dao::get_provider_release(&ctx.db, provider as i64, project_id, version_id)
            .await
            .ok()
            .flatten()?;
    let artifact = artifact_dao::get_artifact_by_hash(&ctx.db, &release.hash)
        .await
        .ok()
        .flatten()?;

    let path = artifact_absolute_path(&artifact.path).ok()?;
    if !path.exists() {
        return None;
    }

    let dependencies =
        artifact_dao::list_release_dependencies(&ctx.db, provider as i64, project_id, version_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| {
                Some(VersionDependency {
                    project_id: (!row.dependency_project_id.is_empty())
                        .then_some(row.dependency_project_id),
                    version_id: (!row.dependency_version_id.is_empty())
                        .then_some(row.dependency_version_id),
                    kind: DependencyKind::parse(&row.kind)?,
                })
            })
            .collect();

    let game_versions: Vec<String> = serde_json::from_str(&release.mc_versions).unwrap_or_default();
    let loaders: Vec<GameLoader> = serde_json::from_str(&release.mc_loaders).unwrap_or_default();
    let published = release
        .published_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(Utc::now);

    Some(VersionDetail {
        version_id: version_id.to_string(),
        project_id: project_id.to_string(),
        name: release.display_name,
        version_number: release.display_version,
        changelog: None,
        game_versions,
        loaders,
        published,
        downloads: 0,
        files: vec![VersionFile {
            sha1: release.hash,
            url: String::new(),
            file_name: artifact.file_name,
            primary: true,
            size: artifact.size_bytes.unwrap_or(0) as u64,
            fingerprint: None,
        }],
        // Recorded alongside the release since the reverse lookup needed them
        // offline, so a cached version is no longer a version without a
        // dependency list. A release from before that is simply empty here.
        dependencies,
    })
}

/// How long a project's cached name, summary and icon are trusted before the
/// provider is asked again. A modder updating their project page would
/// otherwise never show up here - the cache filled once and stayed (#1302)
const META_REFRESH_TTL: chrono::Duration = chrono::Duration::days(7);

const SQLITE_DATETIME: &str = "%Y-%m-%d %H:%M:%S";

fn is_stale(updated_at: Option<&str>) -> bool {
    match updated_at.and_then(|s| chrono::NaiveDateTime::parse_from_str(s, SQLITE_DATETIME).ok()) {
        Some(updated) => updated < chrono::Utc::now().naive_utc() - META_REFRESH_TTL,
        None => true,
    }
}

#[tracing::instrument(level = "debug", skip(ctx, project_ids))]
pub async fn fetch_package_meta(
    ctx: &ContentCtx,
    provider: ProviderId,
    project_ids: &[String],
) -> ContentResult<HashMap<String, CachedPackageMeta>> {
    if project_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let provider_repr = provider as i64;
    let mut out: HashMap<String, CachedPackageMeta> = HashMap::new();

    for row in meta_dao::get_package_metadata_batch(&ctx.db, provider_repr, project_ids).await? {
        out.insert(
            row.project_id.clone(),
            CachedPackageMeta {
                provider,
                updated_at: row.updated_at,
                project_id: row.project_id,
                name: row.name,
                summary: row.summary,
                author: row.author,
                icon_url: row.icon_url,
            },
        );
    }

    if provider == ProviderId::Local {
        return Ok(out);
    }

    // A row older than the TTL is as good as missing: the provider is the only
    // source for an updated name, summary or icon, and a project whose author
    // line never filled in is worth one more try too
    let missing: Vec<String> = project_ids
        .iter()
        .filter(|id| {
            out.get(*id)
                .is_none_or(|m| m.author.is_empty() || is_stale(m.updated_at.as_deref()))
        })
        .cloned()
        .collect();
    if missing.is_empty() {
        return Ok(out);
    }

    tracing::debug!(
        count = missing.len(),
        "fetching missing or stale package metadata from provider"
    );

    let details = match ctx
        .providers
        .get(provider)?
        .get_projects(&missing, ctx)
        .await
    {
        Ok(details) => details,
        // The cached copy still renders; the refresh simply waits for next time
        Err(err) => {
            tracing::debug!(
                count = missing.len(),
                %err,
                "package metadata refresh failed, serving the cached copy"
            );
            return Ok(out);
        }
    };

    for detail in details {
        let meta = CachedPackageMeta {
            provider,
            updated_at: Some(chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()),
            project_id: detail.id,
            name: detail.name,
            summary: detail.summary,
            author: detail.author,
            icon_url: detail.icon_url,
        };
        meta_dao::upsert_package_metadata(
            &ctx.db,
            provider_repr,
            &meta.project_id,
            &meta.name,
            &meta.summary,
            &meta.author,
            meta.icon_url.as_deref(),
        )
        .await?;
        out.insert(meta.project_id.clone(), meta);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{SQLITE_DATETIME, is_stale};
    use chrono::{Duration, NaiveDateTime, Utc};

    fn age_str(days_ago: i64) -> String {
        (Utc::now().naive_utc() - Duration::days(days_ago))
            .format(SQLITE_DATETIME)
            .to_string()
    }

    #[test]
    fn rows_older_than_the_ttl_ask_the_provider_again() {
        assert!(!is_stale(Some(&age_str(0))));
        assert!(!is_stale(Some(&age_str(6))));
        assert!(is_stale(Some(&age_str(7))));
        assert!(is_stale(Some(&age_str(400))));
        assert!(
            is_stale(None),
            "a row without an age has no reason to be trusted"
        );
        assert!(
            is_stale(Some("not a date")),
            "an unparseable age says nothing about freshness"
        );
        // Sanity: the formatter agrees with what SQLite writes
        assert!(NaiveDateTime::parse_from_str("2026-11-28 14:00:00", SQLITE_DATETIME).is_ok());
    }
}
