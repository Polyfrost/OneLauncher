use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::package_metadata as meta_dao;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::ProviderId;
use crate::packages::store::{artifact_absolute_path, describe_local_packs};
use crate::packages::types::{
    DependencyKind, PackageBody, ProjectDetail, VersionDependency, VersionDetail, VersionFile,
};
use oneclient_common::domain::{ContentType, GameLoader};

const REFRESH_AFTER_DAYS: i64 = 7;
const REFRESH_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedPackageMeta {
    pub provider: ProviderId,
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

    let dependencies = artifact_dao::list_release_dependencies(
        &ctx.db,
        provider as i64,
        project_id,
        version_id,
    )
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
    let cutoff = (Utc::now() - chrono::Duration::days(REFRESH_AFTER_DAYS))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let mut stale: HashSet<String> = HashSet::new();

    for row in meta_dao::get_package_metadata_batch(&ctx.db, provider_repr, project_ids).await? {
        if row.updated_at < cutoff {
            stale.insert(row.project_id.clone());
        }
        out.insert(
            row.project_id.clone(),
            CachedPackageMeta {
                provider,
                project_id: row.project_id,
                name: row.name,
                summary: row.summary,
                author: row.author,
                icon_url: row.icon_url,
            },
        );
    }

    if provider == ProviderId::Local {
        let undescribed: Vec<String> = project_ids
            .iter()
            .filter(|id| !out.contains_key(*id))
            .cloned()
            .collect();
        if !undescribed.is_empty() {
            describe_local_packs(&undescribed, ctx).await;
            out.extend(read_cached_package_meta(ctx, provider, &undescribed).await);
        }
        return Ok(out);
    }

    let missing: Vec<String> = project_ids
        .iter()
        .filter(|id| out.get(*id).is_none_or(|m| m.author.is_empty()))
        .cloned()
        .collect();
    if missing.is_empty() && stale.is_empty() {
        return Ok(out);
    }

    tracing::debug!(
        missing = missing.len(),
        stale = stale.len(),
        "fetching package metadata from provider"
    );

    let mut wanted = missing.clone();
    wanted.extend(stale.iter().filter(|id| !missing.contains(id)).cloned());
    let fetch = async {
        ctx.providers
            .get(provider)?
            .get_projects(&wanted, ctx)
            .await
    };
    let details = if missing.is_empty() {
        match tokio::time::timeout(REFRESH_BUDGET, fetch).await {
            Ok(Ok(details)) => details,
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "could not refresh package metadata, keeping the saved one");
                return Ok(out);
            }
            Err(_) => {
                tracing::debug!("refreshing package metadata took too long, keeping the saved one");
                return Ok(out);
            }
        }
    } else {
        fetch.await?
    };

    for mut detail in details {
        stale.remove(&detail.id);
        if detail.author.is_empty()
            && let Some(known) = out.get(&detail.id)
        {
            detail.author.clone_from(&known.author);
        }
        let meta = CachedPackageMeta {
            provider,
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
    for project_id in &stale {
        meta_dao::touch_package_metadata(&ctx.db, provider_repr, project_id).await?;
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::packages::{
        FileIdentity, InstalledPackage, PackageProvider, PackageProviderRegistry, Page,
        ProjectSummary, SearchFilters, VersionLookup, VersionSummary,
    };

    struct Renamed(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl PackageProvider for Renamed {
        fn id(&self) -> ProviderId {
            ProviderId::Modrinth
        }
        async fn search(
            &self,
            _: &SearchFilters,
            _: &ContentCtx,
        ) -> ContentResult<Page<ProjectSummary>> {
            unreachable!()
        }
        async fn get_project(&self, _: &str, _: &ContentCtx) -> ContentResult<ProjectDetail> {
            unreachable!()
        }
        async fn get_projects(
            &self,
            ids: &[String],
            ctx: &ContentCtx,
        ) -> ContentResult<Vec<ProjectDetail>> {
            if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                return Err(crate::error::ContentError::InvalidData {
                    reason: "unavailable".to_string(),
                });
            }
            let mut details = Vec::new();
            for id in ids.iter().filter(|id| *id != "gone") {
                let mut detail =
                    cached_project_detail(ctx, ProviderId::Modrinth, id, ContentType::Mod).await;
                detail.name = "New name".to_string();
                detail.author = String::new();
                details.push(detail);
            }
            Ok(details)
        }
        async fn list_versions(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<GameLoader>,
            _: usize,
            _: usize,
            _: &ContentCtx,
        ) -> ContentResult<Page<VersionSummary>> {
            unreachable!()
        }
        async fn get_version(
            &self,
            _: &str,
            _: &str,
            _: &ContentCtx,
        ) -> ContentResult<VersionDetail> {
            unreachable!()
        }
        async fn get_versions(
            &self,
            _: &[String],
            _: &ContentCtx,
        ) -> ContentResult<Vec<VersionDetail>> {
            unreachable!()
        }
        async fn lookup_versions(
            &self,
            _: &[FileIdentity],
            _: &ContentCtx,
        ) -> ContentResult<VersionLookup> {
            unreachable!()
        }
        async fn latest_for_game_version(
            &self,
            _: &[InstalledPackage],
            _: &str,
            _: GameLoader,
            _: &ContentCtx,
        ) -> ContentResult<HashMap<String, VersionDetail>> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn old_package_details_are_refreshed_once() {
        let dir = polyio::tempdir().await.unwrap();
        let db = oneclient_db::connect(dir.dir_path().join("test.db"))
            .await
            .unwrap();
        let provider = ProviderId::Modrinth;
        for id in ["fresh", "old", "gone"] {
            meta_dao::upsert_package_metadata(
                &db,
                provider as i64,
                id,
                "Old name",
                "",
                "Author",
                None,
            )
            .await
            .unwrap();
        }
        sqlx::query(
            "UPDATE package_metadata SET updated_at = datetime('now', '-8 days') \
             WHERE project_id != 'fresh'",
        )
        .execute(&db)
        .await
        .unwrap();
        let ids = ["fresh", "old", "gone"].map(str::to_string);

        let requests = Arc::new(AtomicUsize::new(0));
        let mut providers = PackageProviderRegistry::new();
        providers.register(Arc::new(Renamed(Arc::clone(&requests))));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = ContentCtx::new(
            db,
            oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
            oneclient_events::EventBus::new(tx),
            providers,
            Default::default(),
        );

        let meta = fetch_package_meta(&ctx, provider, &ids).await.unwrap();
        assert_eq!(meta["old"].name, "Old name", "a failed refresh keeps it");
        for _ in 0..2 {
            let meta = fetch_package_meta(&ctx, provider, &ids).await.unwrap();
            assert_eq!(meta["fresh"].name, "Old name");
            assert_eq!(meta["old"].name, "New name");
            assert_eq!(meta["old"].author, "Author");
            assert_eq!(meta["gone"].name, "Old name");
        }
        assert_eq!(requests.load(Ordering::Relaxed), 2);
    }
}
