use std::collections::HashMap;
use std::path::{Path, PathBuf};

use oneclient_db::DbPool;
use oneclient_db::dao::{
    artifact as artifact_dao, cluster as cluster_dao, cluster_bundle as cluster_bundle_dao,
};
use oneclient_db::models::{ClusterKind, NewCluster};
use strum::IntoEnumIterator;

use crate::LauncherResult;
use crate::clusters::ClusterStage;
use crate::state::LauncherState;
use oneclient_cluster::encode_tags;
use oneclient_cluster::profiles::create_profile_from_global;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths;
use oneclient_common::version::parse_mc_version;
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::inside_cache;
use polyio::{normalize_hash, sha1_file};

const FILE_CONTENT_TYPES: [ContentType; 4] = [
    ContentType::Mod,
    ContentType::ResourcePack,
    ContentType::Shader,
    ContentType::DataPack,
];

#[derive(Debug, Default, Clone, Copy)]
pub struct RecoveryReport {
    pub adopted_clusters: usize,
    pub indexed_artifacts: usize,
    pub relinked_files: usize,
}

impl RecoveryReport {
    pub fn did_recover(&self) -> bool {
        self.adopted_clusters > 0
    }
}

type CacheIndex = HashMap<String, Vec<CachedFile>>;

struct CachedFile {
    content_type: ContentType,
    provider: ProviderId,
    project_id: String,
    version_id: String,
    path: PathBuf,
}

#[tracing::instrument(skip(state))]
pub async fn reconstruct_from_disk(state: &LauncherState) -> LauncherResult<RecoveryReport> {
    let mut report = RecoveryReport::default();

    // Held across the whole scan+adopt so a concurrent cluster create (folder
    // written before its DB row commits) isn't misclassified as an orphan
    let _guard = state.clusters.provisioning_guard().await;

    let clusters_dir = paths::clusters_dir()?;
    let orphans = orphan_cluster_folders(&state.services.db, &clusters_dir).await?;
    if orphans.is_empty() {
        return Ok(report);
    }

    tracing::info!(
        orphan_folders = orphans.len(),
        "user_data.db appears reset; reconstructing from disk"
    );

    if let Err(err) = state.java.rescan().await {
        tracing::warn!("java rescan during recovery failed: {err:#}");
    }

    let cache = scan_artifact_cache().await?;
    report.indexed_artifacts = cache.values().map(Vec::len).sum();

    for folder in orphans {
        match adopt_cluster(state, &folder, &cache, &mut report).await {
            Ok(()) => {}
            Err(err) => {
                tracing::warn!(folder = %folder, "failed to adopt cluster folder: {err:#}");
            }
        }
    }

    tracing::info!(
        adopted = report.adopted_clusters,
        artifacts = report.indexed_artifacts,
        files = report.relinked_files,
        "database reconstruction complete"
    );

    Ok(report)
}

#[tracing::instrument(level = "debug", skip(pool))]
async fn orphan_cluster_folders(pool: &DbPool, clusters_dir: &Path) -> LauncherResult<Vec<String>> {
    let mut orphans = Vec::new();
    for name in list_dir_names(clusters_dir).await? {
        if cluster_dao::get_by_folder_name(pool, &name)
            .await?
            .is_none()
        {
            orphans.push(name);
        }
    }
    Ok(orphans)
}

#[tracing::instrument(level = "debug")]
async fn scan_artifact_cache() -> LauncherResult<CacheIndex> {
    let mut cache = CacheIndex::new();
    let cache_root = paths::packages_cache_dir()?;
    if !cache_root.exists() {
        return Ok(cache);
    }

    for content_name in list_dir_names(&cache_root).await? {
        let Some(content_type) = ContentType::from_folder_name(&content_name) else {
            continue;
        };
        let content_dir = cache_root.join(&content_name);

        for provider_name in list_dir_names(&content_dir).await? {
            let Some(provider) = provider_from_dir_name(&provider_name) else {
                continue;
            };
            let provider_dir = content_dir.join(&provider_name);

            for project_id in list_dir_names(&provider_dir).await? {
                let project_dir = provider_dir.join(&project_id);

                for version_id in list_dir_names(&project_dir).await? {
                    let version_dir = project_dir.join(&version_id);

                    for path in list_files(&version_dir, false).await? {
                        let hash = match sha1_file(&path).await {
                            Ok(hash) => normalize_hash(&hash),
                            Err(err) => {
                                tracing::warn!(path = %path.display(), "failed to index cached file: {err:#}");
                                continue;
                            }
                        };
                        cache.entry(hash).or_default().push(CachedFile {
                            content_type,
                            provider,
                            project_id: project_id.clone(),
                            version_id: version_id.clone(),
                            path,
                        });
                    }
                }
            }
        }
    }

    Ok(cache)
}

#[tracing::instrument(level = "debug", skip(pool, file))]
async fn index_cache_file(pool: &DbPool, hash: &str, file: &CachedFile) -> LauncherResult<()> {
    let stored_path = relative_launcher_path(paths::data_dir()?, &file.path);
    let file_name = file
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let size = polyio::stat(&file.path).await.ok().map(|m| m.len() as i64);

    artifact_dao::insert_artifact(
        pool,
        hash,
        file.content_type as i64,
        &stored_path,
        &file_name,
        size,
    )
    .await?;

    if matches!(file.provider, ProviderId::Modrinth | ProviderId::CurseForge) {
        artifact_dao::upsert_provider_release(
            pool,
            file.provider as i64,
            &file.project_id,
            &file.version_id,
            hash,
            &file_name,
            &file.version_id,
            None,
            "[]",
            "[]",
        )
        .await?;
    }

    Ok(())
}

#[tracing::instrument(level = "debug", skip(state, cache, report))]
async fn adopt_cluster(
    state: &LauncherState,
    folder_name: &str,
    cache: &CacheIndex,
    report: &mut RecoveryReport,
) -> LauncherResult<()> {
    let recorded = match oneclient_common::paths::cluster_dir(folder_name) {
        Ok(dir) => oneclient_cluster::identity::read(&dir).await,
        Err(_) => None,
    };

    let (name, mc_version, parsed_loader) = match &recorded {
        Some(identity) => (
            identity.name.clone(),
            identity.mc_version.clone(),
            identity.mc_loader,
        ),
        None => parse_folder_identity(folder_name),
    };

    let guessed = match &recorded {
        Some(_) => None,
        None => orphan_instance_kind(folder_name).await,
    };
    let guessed_kind = guessed.map(|(kind, _)| kind);
    let loader = guessed.map_or(parsed_loader, |(_, loader)| loader);
    if let Some(kind) = guessed_kind {
        tracing::info!(
            folder = folder_name,
            ?kind,
            ?loader,
            "orphan folder has no instance file but is marked as its own instance; adopting it as one"
        );
    }

    let global = state.settings.read().global_game_settings.clone();
    let profile =
        create_profile_from_global(&state.services.db, &global, folder_name, None, None).await?;

    let tags = recorded
        .as_ref()
        .map_or_else(|| "[]".to_string(), |identity| encode_tags(&identity.tags));

    let mut row = cluster_dao::insert(
        &state.services.db,
        &NewCluster {
            name: &name,
            folder_name,
            mc_version: &mc_version,
            mc_loader: loader as i64,
            mc_loader_version: recorded
                .as_ref()
                .and_then(|identity| identity.mc_loader_version.as_deref()),
            setting_profile_name: Some(&profile.name),
            stage: ClusterStage::NotReady as i64,
            kind: recorded.as_ref().map_or_else(
                || guessed_kind.map_or(0, ClusterKind::as_i64),
                |identity| identity.kind.as_i64(),
            ),
            user_created: recorded.as_ref().map_or_else(
                || i64::from(guessed_kind.is_some()),
                |identity| i64::from(identity.user_created),
            ),
            description: recorded
                .as_ref()
                .and_then(|identity| identity.description.as_deref()),
            tags: &tags,
            cover_path: recorded
                .as_ref()
                .and_then(|identity| identity.cover_path.as_deref()),
        },
    )
    .await?;
    if recorded
        .as_ref()
        .is_some_and(|identity| identity.takes_bundles)
    {
        cluster_dao::set_takes_bundles(&state.services.db, row.id).await?;
        row.takes_bundles = 1;
    }

    report.adopted_clusters += 1;
    tracing::info!(
        cluster_id = row.id,
        folder = folder_name,
        mc_version = %mc_version,
        loader = %loader,
        "adopted cluster folder from disk"
    );

    if let Ok(cluster) = oneclient_cluster::Cluster::try_from_row(row.clone()) {
        state.clusters.ensure_dedicated_marker(&cluster).await.ok();
    }

    relink_cluster_files(state, row.id, folder_name, cache, report).await?;
    Ok(())
}

/// Files are taken into the artifact cache not indexed in place the cache is
/// the only place content is materialized from so in-place rows break on tidy-up
#[tracing::instrument(level = "debug", skip(state, cache, report))]
async fn relink_cluster_files(
    state: &LauncherState,
    cluster_id: i64,
    folder_name: &str,
    cache: &CacheIndex,
    report: &mut RecoveryReport,
) -> LauncherResult<()> {
    let pool = &state.services.db;
    let content = state.services.content();
    let cluster_root = paths::cluster_dir(folder_name)?;

    for content_type in FILE_CONTENT_TYPES {
        let dir = cluster_root.join(content_type.folder_name());

        if polyio::symlink_metadata(&dir)
            .await
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            continue;
        }

        let moved = dangling_link_sources(&dir).await;

        let files = match list_files(&dir, true).await {
            Ok(files) => files,
            Err(_) => continue,
        };

        let sources = files
            .into_iter()
            .map(|file| (file.clone(), file))
            .chain(moved);
        for (file, source) in sources {
            if is_link(&file).await && !inside_cache(&source) {
                continue;
            }
            let file_name = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let enabled = !file_name.ends_with(".disabled");
            let base_name = file_name.trim_end_matches(".disabled").to_string();

            let hash = match sha1_file(&source).await {
                Ok(hash) => normalize_hash(&hash),
                Err(err) => {
                    tracing::warn!(path = %file.display(), "failed to adopt cluster file: {err:#}");
                    continue;
                }
            };
            for cached in cache.get(&hash).into_iter().flatten() {
                if let Err(err) = index_cache_file(pool, &hash, cached).await {
                    tracing::warn!(path = %cached.path.display(), "failed to index cached file: {err:#}");
                }
            }

            let row = match PackageStore::import_local_file(
                &source,
                Some(&hash),
                content_type,
                cluster_id,
                &content,
            )
            .await
            {
                Ok(row) => row,
                Err(err) => {
                    tracing::warn!(path = %file.display(), "failed to adopt cluster file: {err:#}");
                    artifact_dao::delete_artifact_if_unused(pool, &hash).await?;
                    continue;
                }
            };

            // `import_local_file` links under the artifact's own name which is
            // the `.disabled` spelling for a file the user had switched off
            if !enabled {
                artifact_dao::update_cluster_artifact(pool, cluster_id, &row.hash, &base_name, 0)
                    .await?;
            }

            report.relinked_files += 1;
        }
    }

    Ok(())
}

#[tracing::instrument(skip(state))]
pub async fn restore_bundle_tracking(state: &LauncherState) -> LauncherResult<()> {
    let clusters = state.clusters.list().await?;

    for cluster in clusters {
        if !cluster.uses_bundles() {
            continue;
        }

        let archives = match state
            .bundles
            .archives_for(
                &state.services.content(),
                &cluster.mc_version,
                cluster.mc_loader,
            )
            .await
        {
            Ok(archives) => archives,
            Err(err) => {
                tracing::warn!(
                    cluster_id = cluster.id,
                    "failed to load bundle archives during recovery: {err:#}"
                );
                continue;
            }
        };

        for archive in archives {
            let bundle_name = &archive.manifest.name;
            for file in &archive.manifest.files {
                use oneclient_content::bundles::BundleFileKind;
                let BundleFileKind::Managed {
                    provider,
                    project_id,
                    version_id,
                    ..
                } = &file.kind
                else {
                    continue;
                };

                let Some(release) = artifact_dao::get_provider_release(
                    &state.services.db,
                    *provider as i64,
                    project_id,
                    version_id,
                )
                .await?
                else {
                    continue;
                };

                if artifact_dao::is_cluster_linked(&state.services.db, cluster.id, &release.hash)
                    .await?
                {
                    cluster_bundle_dao::track_bundle_artifact(
                        &state.services.db,
                        cluster.id,
                        &release.hash,
                        bundle_name,
                        version_id,
                        project_id,
                    )
                    .await?;
                }
            }
        }
    }

    Ok(())
}

async fn orphan_instance_kind(folder_name: &str) -> Option<(ClusterKind, GameLoader)> {
    if !paths::cluster_uses_dedicated_dir(folder_name) || looks_provisioned(folder_name) {
        return None;
    }

    let mods = paths::cluster_dir(folder_name)
        .ok()?
        .join(ContentType::Mod.folder_name());
    let moved = dangling_link_sources(&mods).await;
    let files = list_files(&mods, true)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|file| (file.clone(), file))
        .chain(moved);

    let mut enabled = Vec::new();
    let mut disabled = Vec::new();
    for (file, source) in files {
        let Some(name) = file.file_name() else {
            continue;
        };
        let Some(is_enabled) = jar_enabled(&name.to_string_lossy()) else {
            continue;
        };
        let Some(loader) = oneclient_content::packages::read_jar_loader(&source).await else {
            continue;
        };
        if is_enabled {
            enabled.push(loader);
        } else {
            disabled.push(loader);
        }
    }

    Some(
        match loader_from_votes(&enabled).or_else(|| loader_from_votes(&disabled)) {
            Some(loader) => (ClusterKind::Modded, loader),
            None => (ClusterKind::Vanilla, GameLoader::Vanilla),
        },
    )
}

fn jar_enabled(name: &str) -> Option<bool> {
    let (enabled, name) = match name.strip_suffix(".disabled") {
        Some(stem) => (false, stem),
        None => (true, name),
    };
    let split = name
        .len()
        .checked_sub(".jar".len())
        .filter(|&split| split > 0)?;
    name.get(split..)?
        .eq_ignore_ascii_case(".jar")
        .then_some(enabled)
}

fn loader_from_votes(found: &[GameLoader]) -> Option<GameLoader> {
    let count = |loaders: &[GameLoader]| found.iter().filter(|l| loaders.contains(l)).count();
    let fabric_family = count(&[GameLoader::Fabric, GameLoader::Quilt]);
    let forge_family = count(&[GameLoader::Forge, GameLoader::NeoForge]);

    if fabric_family == 0 && forge_family == 0 {
        None
    } else if fabric_family >= forge_family {
        Some(if found.contains(&GameLoader::Quilt) {
            GameLoader::Quilt
        } else {
            GameLoader::Fabric
        })
    } else {
        Some(if found.contains(&GameLoader::NeoForge) {
            GameLoader::NeoForge
        } else {
            GameLoader::Forge
        })
    }
}

fn looks_provisioned(folder_name: &str) -> bool {
    let without_copy_suffix = folder_name
        .rsplit_once(" (")
        .filter(|(_, tail)| {
            tail.strip_suffix(')')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|(stem, _)| stem);

    parse_provisioned_name(folder_name).is_some()
        || without_copy_suffix.is_some_and(|stem| parse_provisioned_name(stem).is_some())
}

fn parse_provisioned_name(folder_name: &str) -> Option<(String, GameLoader)> {
    let tokens: Vec<&str> = folder_name.split_whitespace().collect();

    for take in [2usize, 1] {
        if tokens.len() > take {
            let split = tokens.len() - take;
            let loader_str = tokens[split..].join(" ");
            if let Ok(loader) = loader_str.parse::<GameLoader>() {
                let version = tokens[..split].join(" ");
                if parse_mc_version(&version).is_some() {
                    return Some((version, loader));
                }
            }
        }
    }

    None
}

fn parse_folder_identity(folder_name: &str) -> (String, String, GameLoader) {
    if let Some((version, loader)) = parse_provisioned_name(folder_name) {
        return (folder_name.to_string(), version, loader);
    }

    let mc_version = parse_mc_version(folder_name)
        .map(|_| folder_name.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    (folder_name.to_string(), mc_version, GameLoader::Vanilla)
}

fn provider_from_dir_name(name: &str) -> Option<ProviderId> {
    ProviderId::iter().find(|p| p.dir_name() == name)
}

fn relative_launcher_path(launcher_dir: &Path, abs: &Path) -> String {
    abs.strip_prefix(launcher_dir)
        .unwrap_or(abs)
        .to_string_lossy()
        .replace('\\', "/")
}

async fn list_dir_names(dir: &Path) -> LauncherResult<Vec<String>> {
    let mut names = Vec::new();
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return Ok(names);
    };
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

/// Dangling cluster links whose old target had the same layout under `metadata/packages`,
/// paired with the file that now holds those bytes
async fn dangling_link_sources(dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut moved = Vec::new();
    if polyio::symlink_metadata(dir)
        .await
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return moved;
    }
    let Ok(packages) = paths::packages_cache_dir() else {
        return moved;
    };
    let Some(tail) = paths::data_dir()
        .ok()
        .and_then(|data| packages.strip_prefix(data).ok())
        .map(Path::to_path_buf)
    else {
        return moved;
    };
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return moved;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let link = entry.path();
        if !entry.file_type().await.is_ok_and(|t| t.is_symlink())
            || polyio::stat(&link).await.is_ok()
        {
            continue;
        }
        let Ok(target) = polyio::read_link(&link).await else {
            continue;
        };
        let Some(rebased) = rebase_onto(&target, &tail, &packages) else {
            continue;
        };
        if !polyio::stat(&rebased)
            .await
            .is_ok_and(|meta| meta.is_file())
        {
            continue;
        }

        moved.push((link, rebased));
    }
    moved
}

fn rebase_onto(target: &Path, tail: &Path, packages: &Path) -> Option<PathBuf> {
    use std::path::Component;

    let tail: Vec<_> = tail.components().collect();
    let parts: Vec<_> = target.components().collect();
    if tail.is_empty() || parts.len() <= tail.len() {
        return None;
    }
    let at = parts
        .windows(tail.len())
        .rposition(|window| window == tail.as_slice())?;
    let rest = &parts[at + tail.len()..];
    let names: Vec<_> = rest
        .iter()
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let [content, provider, _, _, _] = names.as_slice() else {
        return None;
    };
    ContentType::from_folder_name(content)?;
    provider_from_dir_name(provider)?;
    Some(
        rest.iter()
            .fold(packages.to_path_buf(), |path, part| path.join(part)),
    )
}

async fn is_link(path: &Path) -> bool {
    polyio::symlink_metadata(path)
        .await
        .is_ok_and(|meta| meta.file_type().is_symlink())
}

async fn list_files(dir: &Path, follow_links: bool) -> LauncherResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return Ok(files);
    };
    while let Some(entry) = entries.next_entry().await? {
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        let is_file = file_type.is_file()
            || (follow_links
                && file_type.is_symlink()
                && polyio::stat(entry.path())
                    .await
                    .is_ok_and(|meta| meta.is_file()));
        if is_file {
            files.push(entry.path());
        }
    }
    Ok(files)
}
