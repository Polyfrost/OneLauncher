use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use futures_util::stream::{self, StreamExt};
use oneclient_common::{domain::ContentType, paths};
use oneclient_db::dao::artifact as artifacts;
use oneclient_db::models::{ClusterArtifactRow, ClusterRow};

use super::{PackageStore, artifact_absolute_path, manifest};
use crate::ctx::ContentCtx;
use crate::error::{ContentError, ContentResult};
use crate::packages::JarDependencies;
use crate::packages::local_manifest::verified_jar_dependencies;

const JAR_INSPECT_CONCURRENCY: usize = 8;
const MAX_JAR_DEPS_CACHE_ENTRIES: usize = 4096;

#[derive(Hash, PartialEq, Eq)]
struct JarDepsCacheKey {
    path: PathBuf,
    hash: String,
    len: u64,
    mtime_nanos: u128,
}

fn jar_deps_cache() -> &'static Mutex<HashMap<JarDepsCacheKey, JarDependencies>> {
    static CACHE: OnceLock<Mutex<HashMap<JarDepsCacheKey, JarDependencies>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn jar_cache_key(path: &Path, hash: &str) -> Option<JarDepsCacheKey> {
    let meta = polyio::stat(path).await.ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(JarDepsCacheKey {
        path: path.to_path_buf(),
        hash: hash.to_owned(),
        len: meta.len(),
        mtime_nanos,
    })
}

/// Read each jar once while Undo holds the mutation guard. The set of
/// removable mods can shrink as local and provider requirements are combined.
pub struct LocalModRequirements {
    survivors: LocalDependencyCheck,
    linked: HashMap<String, Option<JarDependencies>>,
}

impl LocalModRequirements {
    pub async fn load(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<Self> {
        let mut check = LocalDependencyCheck::default();
        let checked: HashSet<_> = artifacts::list_cluster_artifacts_detailed(&ctx.db, cluster_id)
            .await?
            .into_iter()
            .filter(|link| link.content_type == ContentType::Mod as i64)
            .map(|link| link.hash)
            .collect();
        let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
        let personal = paths::cluster_mods_dir(&cluster.folder_name)?;
        let game = paths::cluster_game_dir(&cluster.folder_name, cluster.is_isolated())?;
        scan_local_jars(&personal, &checked, &mut check, None).await?;
        let shared = game.join(ContentType::Mod.folder_name());
        if shared != personal {
            let other_session = manifest::load(&game, manifest::MANIFEST_NAME)
                .await
                .filter(|session| session.cluster_id != cluster_id);
            scan_local_jars(&shared, &checked, &mut check, other_session.as_ref()).await?;
        }
        let results = stream::iter(checked)
            .map(|hash| async move { (cached_jar_dependencies(&hash, ctx).await, hash) })
            .buffer_unordered(JAR_INSPECT_CONCURRENCY);
        futures_util::pin_mut!(results);
        let mut linked = HashMap::new();
        while let Some((metadata, hash)) = results.next().await {
            linked.insert(hash, metadata?);
        }
        Ok(Self {
            survivors: check,
            linked,
        })
    }

    pub fn required(&mut self, candidates: &HashSet<&str>) -> HashSet<String> {
        for (_, metadata) in self
            .linked
            .extract_if(|hash, _| !candidates.contains(hash.as_str()))
        {
            self.survivors.record(metadata);
        }
        self.linked
            .iter()
            .filter(|(_, metadata)| self.survivors.could_need(metadata.as_ref()))
            .map(|(hash, _)| hash.clone())
            .collect()
    }
}

async fn cached_jar_dependencies(
    hash: &str,
    ctx: &ContentCtx,
) -> ContentResult<Option<JarDependencies>> {
    let Some(row) = artifacts::get_artifact_by_hash(&ctx.db, hash).await? else {
        return Ok(None);
    };
    let path = artifact_absolute_path(&row.path)?;
    let cache_key = jar_cache_key(&path, hash).await;
    if let Some(key) = &cache_key
        && let Ok(cache) = jar_deps_cache().lock()
        && let Some(cached) = cache.get(key)
    {
        return Ok(Some(cached.clone()));
    }
    if !polyio::sha1_file(&path)
        .await
        .is_ok_and(|actual| polyio::normalize_hash(&actual) == hash)
    {
        return Ok(None);
    }
    let deps = verified_jar_dependencies(&path).await;
    if let (Some(deps), Some(key)) = (&deps, cache_key)
        && jar_cache_key(&path, hash).await.as_ref() == Some(&key)
        && let Ok(mut cache) = jar_deps_cache().lock()
    {
        if cache.len() >= MAX_JAR_DEPS_CACHE_ENTRIES {
            cache.clear();
        }
        cache.insert(key, deps.clone());
    }
    Ok(deps)
}

/// A jar that only wraps other mods has no ID of its own
fn has_mod_ids(metadata: &JarDependencies) -> bool {
    !metadata.provides.is_empty() || !metadata.bundled.is_empty()
}

#[derive(Default)]
struct LocalDependencyCheck {
    required: HashSet<String>,
    unknown: bool,
}

impl LocalDependencyCheck {
    fn record(&mut self, metadata: Option<JarDependencies>) {
        if let Some(metadata) = metadata.filter(has_mod_ids) {
            // A jar that ships a library can't lose it to the removal of another jar
            self.required
                .extend(metadata.requires.into_iter().filter(|id| {
                    metadata.provides.binary_search(id).is_err()
                        && metadata.bundled.binary_search(id).is_err()
                }));
        } else {
            self.unknown = true;
        }
    }

    fn could_need(&self, candidate: Option<&JarDependencies>) -> bool {
        if self.unknown {
            return true;
        }
        if let Some(m) = candidate.filter(|m| has_mod_ids(m)) {
            return m
                .provides
                .iter()
                .chain(&m.bundled)
                .any(|id| self.required.contains(id));
        }
        self.required.iter().any(|id| {
            !matches!(
                id.as_str(),
                "java" | "minecraft" | "fabricloader" | "quilt_loader" | "forge" | "neoforge"
            )
        })
    }
}

async fn scan_local_jars(
    root: &Path,
    checked: &HashSet<String>,
    check: &mut LocalDependencyCheck,
    other_session: Option<&manifest::MaterializedManifest>,
) -> ContentResult<()> {
    let mut directories = vec![root.to_path_buf()];
    while let Some(dir) = directories.pop() {
        if !polyio::try_exists(&dir).await? {
            continue;
        }
        let mut entries = polyio::read_dir(&dir).await?;
        while let Some(entry) = entries.next_entry().await.map_err(polyio::IOError::from)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }

            let path = entry.path();
            let kind = entry.file_type().await.map_err(polyio::IOError::from)?;
            if kind.is_dir() {
                directories.push(path);
                continue;
            }
            let name = name.to_ascii_lowercase();
            if !name.ends_with(".jar") && !name.ends_with(".jar.disabled") {
                continue;
            }

            let hash = polyio::normalize_hash(&polyio::sha1_file(&path).await?);
            if checked.contains(&hash) {
                continue;
            }
            let relative = path.strip_prefix(root).ok().map(|path| {
                manifest::entry_path(
                    ContentType::Mod.folder_name(),
                    &path.to_string_lossy().replace('\\', "/"),
                )
            });
            if other_session.is_some_and(|session| {
                session.entries.iter().any(|entry| {
                    Some(entry.path.as_str()) == relative.as_deref() && entry.hash == hash
                })
            }) {
                continue;
            }
            check.record(verified_jar_dependencies(&path).await);
        }
    }
    Ok(())
}

type DeployedPackageHashes = HashMap<PathBuf, String>;

/// Checks every filename the relevant content scanners or game may load.
async fn deployed_package_hashes(
    location: &Path,
    content_type: ContentType,
) -> ContentResult<DeployedPackageHashes> {
    let mut files = HashMap::new();
    let mut directories = vec![location.join(content_type.folder_name())];
    while let Some(dir) = directories.pop() {
        if !polyio::try_exists(&dir).await? {
            continue;
        }
        let mut entries = polyio::read_dir(&dir).await?;
        while let Some(entry) = entries.next_entry().await.map_err(polyio::IOError::from)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type().await.map_err(polyio::IOError::from)?;
            if kind.is_dir() {
                if content_type == ContentType::Mod {
                    directories.push(path);
                }
                continue;
            }
            let name = name.to_ascii_lowercase();
            let recognized = match content_type {
                ContentType::Mod => name.ends_with(".jar") || name.ends_with(".jar.disabled"),
                ContentType::ResourcePack | ContentType::Shader => name.ends_with(".zip"),
                _ => false,
            };
            if recognized {
                let hash = polyio::normalize_hash(&polyio::sha1_file(&path).await?);
                files.insert(path, hash);
            }
        }
    }
    Ok(files)
}

fn recorded_link(
    value: Option<&manifest::MaterializedManifest>,
    relative: &str,
    hash: &str,
) -> Option<i64> {
    value
        .filter(|value| {
            value
                .entries
                .iter()
                .any(|entry| entry.path == relative && entry.hash == hash)
        })
        .map(|value| value.cluster_id)
}

fn has_unexpected_copy(
    files: &DeployedPackageHashes,
    original: &Path,
    hash: &str,
    location: &Path,
    another_session: Option<&manifest::MaterializedManifest>,
) -> bool {
    files.iter().any(|(path, found_hash)| {
        if found_hash != hash || path == original {
            return false;
        }
        let relative = path
            .strip_prefix(location)
            .ok()
            .map(|path| path.to_string_lossy().replace('\\', "/"));
        relative.is_none_or(|relative| recorded_link(another_session, &relative, hash).is_none())
    })
}

const UNDO_SUFFIX: &str = ".oneclient-undo";

/// `.<name>.oneclient-undo` so a forced exit leaves a name recovery can reverse
fn staging_path(original: &Path) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(original.file_name().unwrap_or_default());
    name.push(UNDO_SUFFIX);
    original.with_file_name(name)
}

/// An exit between staging and cleanup strands staged files. A file whose link
/// survived goes back, the rest belong to an Undo the database already committed.
pub async fn recover_staged_undo_files(ctx: &ContentCtx) -> ContentResult<()> {
    let _mutation = crate::packages::exclusive_package_mutation_guard().await;
    let _manifest = manifest::lock().await;
    // Scan even empty folders: the last link may have been removed before the crash.
    let mut dirs: HashMap<PathBuf, HashSet<(String, String)>> = HashMap::new();
    for cluster in oneclient_db::dao::cluster::list_all(&ctx.db).await? {
        let linked = artifacts::list_cluster_artifacts_detailed(&ctx.db, cluster.id).await?;
        let name = &cluster.folder_name;
        let locations = HashSet::from([
            paths::cluster_dir(name)?,
            paths::cluster_game_dir(name, cluster.is_isolated())?,
        ]);
        for location in locations {
            for content_type in [
                ContentType::Mod,
                ContentType::ResourcePack,
                ContentType::Shader,
                ContentType::DataPack,
            ] {
                let files = dirs
                    .entry(location.join(content_type.folder_name()))
                    .or_default();
                files.extend(
                    linked
                        .iter()
                        .filter(|link| link.content_type == content_type as i64)
                        .map(|link| (link.cluster_file_name.clone(), link.hash.clone())),
                );
            }
        }
    }
    for (dir, linked) in dirs {
        recover_staged_in(&dir, &linked).await;
    }
    Ok(())
}

async fn recover_staged_in(dir: &Path, linked: &HashSet<(String, String)>) {
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let file_name = entry.file_name();
        let Some(name) = file_name
            .to_str()
            .and_then(|name| name.strip_prefix('.')?.strip_suffix(UNDO_SUFFIX))
        else {
            continue;
        };
        let staged = entry.path();
        let original = dir.join(name);
        // Different instances can use the same file name for different versions.
        let hash = match polyio::sha1_file(&staged).await {
            Ok(hash) => polyio::normalize_hash(&hash),
            Err(err) => {
                tracing::warn!(path = %staged.display(), %err, "could not verify a staged Undo file");
                continue;
            }
        };
        let link = name.strip_suffix(".disabled").unwrap_or(name);
        let survives = linked.contains(&(link.to_owned(), hash));
        let result = match (survives, polyio::try_exists(&original).await) {
            (true, Ok(false)) => polyio::rename(&staged, &original).await,
            // Rollback keeps these on purpose when the original path was taken
            (true, _) | (_, Err(_)) => continue,
            // The cache keeps its own copy, so a committed Undo's leftover is disposable
            (false, Ok(_)) => polyio::remove_file(&staged).await,
        };
        if let Err(err) = result {
            tracing::warn!(path = %staged.display(), %err, "could not recover a staged Undo file");
        }
    }
}

struct StagedFile {
    original: PathBuf,
    staged: PathBuf,
    hash: String,
    location: MaterializedFile,
}

struct MaterializedFile {
    root: PathBuf,
    manifest: &'static str,
    relative: String,
}

/// Holds moves until the database has removed the entire group. Staging names
/// are hidden and have no package extension, so a retained file can't be
/// imported by a folder scan after a commit.
#[derive(Default)]
pub(crate) struct StagedUndoFiles {
    files: Vec<StagedFile>,
    deployed: HashMap<(PathBuf, ContentType), DeployedPackageHashes>,
}

impl StagedUndoFiles {
    pub(crate) async fn stage(
        &mut self,
        cluster: &ClusterRow,
        link: &ClusterArtifactRow,
        content_type: ContentType,
        ctx: &ContentCtx,
    ) -> ContentResult<()> {
        use super::link::{materialized_root, session_owns, shares_content};

        if !oneclient_common::paths::is_shared_group_name(&link.cluster_file_name) {
            return Err(ContentError::InvalidData {
                reason: "The package file name is not a single path component".into(),
            });
        }
        let personal = paths::cluster_dir(&cluster.folder_name)?;
        let game = paths::cluster_game_dir(&cluster.folder_name, cluster.is_isolated())?;
        let (root, manifest_name) =
            materialized_root(cluster, content_type)
                .await
                .ok_or_else(|| ContentError::InvalidData {
                    reason: "Could not locate the instance's content folder".into(),
                })?;
        let relative = manifest::entry_path(content_type.folder_name(), &link.cluster_file_name);
        let active = !content_type.reloads_in_game() && session_owns(cluster, &ctx.db).await;

        let shared_game = (personal != game).then(|| game.clone());
        let globally_shared = shares_content(cluster, content_type);
        let mut seen_locations = HashSet::new();
        for (location, manifest_name) in [
            (root.clone(), manifest_name),
            (personal, manifest::MODS_MANIFEST_NAME),
            (game, manifest::MANIFEST_NAME),
        ] {
            if !seen_locations.insert(location.clone()) {
                continue;
            }
            let owner = manifest::load(&location, manifest_name).await;
            let mut relative = relative.clone();
            let mut original = location.join(&relative);
            // A launch leaves a mod that is turned off in the folder under this name
            let parked = format!("{relative}.disabled");
            if content_type == ContentType::Mod
                && recorded_link(owner.as_ref(), &parked, &link.hash) == Some(cluster.id)
                && !polyio::try_exists(&original).await?
            {
                original = location.join(&parked);
                relative = parked;
            }
            let another_session = owner.as_ref().filter(|value| {
                !globally_shared
                    && manifest_name == manifest::MANIFEST_NAME
                    && shared_game.as_deref() == Some(location.as_path())
                    && value.cluster_id != cluster.id
            });

            let key = (location.clone(), content_type);
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.deployed.entry(key.clone())
            {
                entry.insert(deployed_package_hashes(&location, content_type).await?);
            }
            if has_unexpected_copy(
                &self.deployed[&key],
                &original,
                &link.hash,
                &location,
                another_session,
            ) {
                return Err(ContentError::InvalidData {
                    reason: format!(
                        "A copy of {} was found at another file name",
                        link.cluster_file_name
                    ),
                });
            }

            if polyio::symlink_metadata(&original).await.is_err() {
                // A permission error must fail the Undo. Only an absent entry is safe to skip.
                if !polyio::try_exists(&original).await? {
                    continue;
                }
            }
            let owned = recorded_link(owner.as_ref(), &relative, &link.hash)
                .is_some_and(|id| id == cluster.id || (location == root && globally_shared));
            let file = polyio::stat(&original).await?;
            if !file.is_file()
                || polyio::normalize_hash(&polyio::sha1_file(&original).await?) != link.hash
            {
                // The next launch clears every recorded file nothing links to, whatever it holds
                if owned {
                    return Err(ContentError::InvalidData {
                        reason: format!(
                            "{} was replaced in the game folder since it was installed",
                            link.cluster_file_name
                        ),
                    });
                }
                continue;
            }
            if recorded_link(another_session, &relative, &link.hash).is_some() {
                continue;
            }

            if active || !owned {
                return Err(ContentError::InvalidData {
                    reason: format!(
                        "{} is in use or its file ownership could not be verified",
                        link.cluster_file_name
                    ),
                });
            }

            self.stage_file(
                original,
                link.hash.clone(),
                MaterializedFile {
                    root: location,
                    manifest: manifest_name,
                    relative,
                },
            )
            .await?;
        }

        Ok(())
    }

    async fn stage_file(
        &mut self,
        original: PathBuf,
        hash: String,
        location: MaterializedFile,
    ) -> ContentResult<()> {
        let staged = staging_path(&original);
        // A previous rollback can leave a backup here when the original
        // path was taken. A plain rename would silently replace that backup.
        match polyio::symlink_metadata(&staged).await {
            Ok(_) => {
                return Err(ContentError::InvalidData {
                    reason: format!("An Undo backup already exists for {}", location.relative),
                });
            }
            Err(polyio::IOError::PathIOError { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        polyio::rename(&original, &staged).await?;
        self.files.push(StagedFile {
            original,
            staged,
            hash,
            location,
        });
        Ok(())
    }

    /// The database is still unchanged. Keep the cached copy and try to put
    /// every file back even if one location has since been taken externally.
    pub(crate) async fn rollback(self) {
        for file in self.files.into_iter().rev() {
            match polyio::try_exists(&file.original).await {
                Ok(false) => {
                    if let Err(err) = polyio::rename(&file.staged, &file.original).await {
                        tracing::warn!(path = %file.staged.display(), %err, "could not restore a staged Undo file");
                    }
                }
                _ => {
                    tracing::warn!(path = %file.staged.display(), "kept the staged Undo file because its original path is unavailable")
                }
            }
        }
    }

    /// The original package paths are already gone. This only clears stale
    /// manifest records and disposable copies, neither of which can reimport.
    pub(crate) async fn commit(self) {
        let mut by_manifest: HashMap<(PathBuf, &'static str), Vec<(String, String)>> =
            HashMap::new();
        let mut staged_paths = Vec::with_capacity(self.files.len());
        for file in self.files {
            staged_paths.push(file.staged);
            by_manifest
                .entry((file.location.root, file.location.manifest))
                .or_default()
                .push((file.location.relative, file.hash));
        }

        for ((root, manifest_name), removed) in by_manifest {
            if let Some(mut current) = manifest::load(&root, manifest_name).await {
                let removed_set: HashSet<(String, String)> = removed.into_iter().collect();
                current.entries.retain(|entry| {
                    !removed_set.contains(&(entry.path.clone(), entry.hash.clone()))
                });
                manifest::save(&root, manifest_name, &current).await;
            }
        }

        for staged in staged_paths {
            if let Err(err) = polyio::remove_file(&staged).await {
                tracing::warn!(path = %staged.display(), %err, "could not clean up a staged Undo file");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn undo_rejects_an_untracked_nested_jar_but_accepts_known_content() {
        let dir = polyio::testing::ScratchDir::new("undo_local_mods");
        let version = dir.path().join("1.21.1");
        polyio::create_dir_all(&version).await.unwrap();
        let jar = version.join("local.jar");
        polyio::write(&jar, b"local").await.unwrap();

        let mut check = LocalDependencyCheck::default();
        let hash = polyio::normalize_hash(&polyio::sha1_file(&jar).await.unwrap());
        scan_local_jars(dir.path(), &HashSet::from([hash]), &mut check, None)
            .await
            .unwrap();
        assert!(!check.unknown);
        scan_local_jars(dir.path(), &HashSet::new(), &mut check, None)
            .await
            .unwrap();
        assert!(check.unknown);
    }

    #[tokio::test]
    async fn remote_mods_can_require_an_undo_candidate_in_their_jar() {
        check_linked_mod_requirements(false, true).await;
    }

    #[tokio::test]
    async fn unrelated_nested_library_allows_undo() {
        check_linked_mod_requirements(true, false).await;
    }

    #[tokio::test]
    async fn nested_library_requirement_blocks_undo() {
        check_linked_mod_requirements(true, true).await;
    }

    async fn jar_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = async_zip::base::write::ZipFileWriter::new(Vec::new());
        for &(name, contents) in entries {
            let entry =
                async_zip::ZipEntryBuilder::new(name.into(), async_zip::Compression::Stored);
            zip.write_entry_whole(entry, contents).await.unwrap();
        }
        zip.close().await.unwrap()
    }

    async fn check_linked_mod_requirements(nested: bool, requires_candidate: bool) {
        use oneclient_common::domain::{GameLoader, ProviderId};
        use oneclient_db::models::{ClusterKind, NewCluster};

        let dir = polyio::tempdir().await.unwrap();
        let db = oneclient_db::connect(dir.dir_path().join("test.db"))
            .await
            .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = ContentCtx::new(
            db,
            oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
            oneclient_events::EventBus::new(tx),
            crate::packages::PackageProviderRegistry::new(),
            Default::default(),
        );
        let cluster = oneclient_db::dao::cluster::insert(
            &ctx.db,
            &NewCluster {
                name: "Undo manifest test",
                folder_name: dir.dir_path().file_name().unwrap().to_str().unwrap(),
                mc_version: "1.21.1",
                mc_loader: GameLoader::Fabric as i64,
                mc_loader_version: None,
                setting_profile_name: None,
                stage: 0,
                kind: ClusterKind::Modded as i64,
                user_created: 1,
                description: None,
                tags: "[]",
                cover_path: None,
            },
        )
        .await
        .unwrap();
        let dependent_manifest: &[u8] = if requires_candidate {
            br#"{"id":"dependent","depends":{"library":"*"}}"#
        } else {
            br#"{"id":"dependent","depends":{"minecraft":"*"}}"#
        };
        let dependent = jar_bytes(&[("fabric.mod.json", dependent_manifest)]).await;
        let dependent = if nested {
            let wrapper = jar_bytes(&[
                (
                    "fabric.mod.json",
                    br#"{"id":"wrapper","jars":[{"file":"META-INF/jars/dependent.jar"}]}"#,
                ),
                ("META-INF/jars/dependent.jar", &dependent),
            ])
            .await;
            jar_bytes(&[
                (
                    "fabric.mod.json",
                    br#"{"id":"outer","jars":[{"file":"vendor/wrapper.jar"}]}"#,
                ),
                ("vendor/wrapper.jar", &wrapper),
            ])
            .await
        } else {
            dependent
        };
        let mut hashes = Vec::new();
        for (id, bytes) in [
            (
                "library",
                jar_bytes(&[("fabric.mod.json", br#"{"id":"library"}"#)]).await,
            ),
            ("dependent", dependent),
            (
                "target",
                jar_bytes(&[("fabric.mod.json", br#"{"id":"target"}"#)]).await,
            ),
        ] {
            let file_name = format!("{id}.jar");
            let path = dir.dir_path().join(&file_name);
            tokio::fs::write(&path, bytes).await.unwrap();
            let hash = polyio::normalize_hash(&polyio::sha1_file(&path).await.unwrap());
            artifacts::insert_artifact(
                &ctx.db,
                &hash,
                ContentType::Mod as i64,
                path.to_str().unwrap(),
                &file_name,
                None,
            )
            .await
            .unwrap();
            artifacts::upsert_provider_release(
                &ctx.db,
                ProviderId::Modrinth as i64,
                id,
                "v1",
                &hash,
                "",
                "",
                None,
                "[]",
                "[]",
            )
            .await
            .unwrap();
            artifacts::link_cluster_artifact(&ctx.db, cluster.id, &hash, &file_name)
                .await
                .unwrap();
            hashes.push(hash);
        }

        let candidates = HashSet::from([hashes[0].as_str()]);
        assert!(
            crate::packages::dependents::removal_blockers(cluster.id, &candidates, &ctx)
                .await
                .unwrap()
                .is_empty()
        );
        let group = HashSet::from([hashes[2].as_str(), hashes[0].as_str()]);
        let needed = LocalModRequirements::load(cluster.id, &ctx)
            .await
            .unwrap()
            .required(&group);
        assert_eq!(
            needed,
            if requires_candidate {
                HashSet::from([hashes[0].clone()])
            } else {
                HashSet::new()
            }
        );

        // If the cached dependency manifest can't be read, Undo must also keep the library.
        tokio::fs::remove_file(dir.dir_path().join("dependent.jar"))
            .await
            .unwrap();
        assert!(
            LocalModRequirements::load(cluster.id, &ctx)
                .await
                .unwrap()
                .required(&candidates)
                .contains(&hashes[0])
        );
    }

    #[test]
    fn local_manifests_allow_undo_of_an_unrelated_known_mod() {
        let mut check = LocalDependencyCheck::default();
        let candidate = JarDependencies {
            provides: vec!["sodium".into()],
            ..Default::default()
        };
        check.required.insert("fabric-api".into());
        assert!(!check.could_need(Some(&candidate)));
        assert!(check.could_need(None));
        check.required.insert("sodium".into());
        assert!(check.could_need(Some(&candidate)));
        check.record(None);
        assert!(check.could_need(Some(&JarDependencies::default())));
    }

    #[test]
    fn a_library_both_mods_bundle_does_not_block_undo() {
        let bundling = |id: &str| JarDependencies {
            provides: vec![id.into()],
            bundled: vec!["fabric-api-base".into()],
            requires: vec!["fabric-api-base".into()],
        };
        let mut check = LocalDependencyCheck::default();
        check.record(Some(bundling("fabric-api")));
        assert!(!check.could_need(Some(&bundling("sodium"))));
        check.record(Some(JarDependencies {
            provides: vec!["addon".into()],
            requires: vec!["fabric-api-base".into()],
            ..Default::default()
        }));
        assert!(check.could_need(Some(&bundling("sodium"))));
    }

    #[tokio::test]
    async fn a_renamed_copy_blocks_staging_unless_owned_by_the_other_session() {
        let dir = polyio::testing::ScratchDir::new("undo_renamed_copy");
        let mods = dir.path().join("mods");
        polyio::create_dir_all(&mods).await.unwrap();
        let renamed = mods.join("renamed.jar");
        polyio::write(&renamed, b"same package").await.unwrap();
        let original = mods.join("original.jar");
        let hash = polyio::normalize_hash(&polyio::sha1_file(&renamed).await.unwrap());
        let files = deployed_package_hashes(dir.path(), ContentType::Mod)
            .await
            .unwrap();

        assert!(has_unexpected_copy(
            &files,
            &original,
            &hash,
            dir.path(),
            None
        ));
        assert!(!has_unexpected_copy(
            &files,
            &renamed,
            &hash,
            dir.path(),
            None
        ));

        let other_session = manifest::MaterializedManifest::new(
            2,
            vec![manifest::ManifestEntry {
                path: "mods/renamed.jar".into(),
                hash: hash.clone(),
                stamp: None,
            }],
        );
        assert!(!has_unexpected_copy(
            &files,
            &original,
            &hash,
            dir.path(),
            Some(&other_session),
        ));
        assert_eq!(
            recorded_link(Some(&other_session), "mods/renamed.jar", &hash),
            Some(2)
        );
        assert_eq!(
            recorded_link(Some(&other_session), "mods/renamed.jar", "different"),
            None
        );
        assert!(polyio::try_exists(&renamed).await.unwrap());
    }

    #[tokio::test]
    async fn undo_collision_preserves_a_previous_rollback_and_the_new_install() {
        let dir = polyio::testing::ScratchDir::new("undo_collision");
        polyio::create_dir_all(dir.path()).await.unwrap();
        let original = dir.path().join("same.jar");
        let staged = staging_path(&original);
        polyio::write(&original, b"current").await.unwrap();
        polyio::write(&staged, b"previous").await.unwrap();

        let mut files = StagedUndoFiles::default();
        let result = files
            .stage_file(
                original.clone(),
                "hash".into(),
                MaterializedFile {
                    root: dir.path().to_path_buf(),
                    manifest: manifest::MODS_MANIFEST_NAME,
                    relative: "same.jar".into(),
                },
            )
            .await;

        assert!(result.is_err());
        assert_eq!(tokio::fs::read(original).await.unwrap(), b"current");
        assert_eq!(tokio::fs::read(staged).await.unwrap(), b"previous");
    }

    #[tokio::test]
    async fn staging_hides_the_package_and_rollback_restores_the_original() {
        let dir = polyio::testing::ScratchDir::new("undo_staged_files");
        let original = dir.path().join("original.jar");
        polyio::create_dir_all(dir.path()).await.unwrap();
        polyio::write(&original, b"installed package")
            .await
            .unwrap();
        let mut files = StagedUndoFiles::default();
        files
            .stage_file(
                original.clone(),
                "hash".into(),
                MaterializedFile {
                    root: dir.path().to_path_buf(),
                    manifest: manifest::MODS_MANIFEST_NAME,
                    relative: "original.jar".into(),
                },
            )
            .await
            .unwrap();

        assert!(!polyio::try_exists(&original).await.unwrap());
        let staged = files.files[0].staged.clone();
        let staging_name = staged.file_name().unwrap().to_string_lossy();
        assert!(staging_name.starts_with('.'));
        assert!(!staging_name.ends_with(".jar"));

        files.rollback().await;
        assert!(polyio::try_exists(&original).await.unwrap());
        assert!(!polyio::try_exists(&staged).await.unwrap());
    }

    #[tokio::test]
    async fn recovery_restores_linked_leftovers_and_drops_committed_ones() {
        let dir = polyio::testing::ScratchDir::new("undo_recovery");
        polyio::create_dir_all(dir.path()).await.unwrap();
        let kept = dir.path().join("kept.jar");
        let undone = dir.path().join("undone.jar");
        let taken = dir.path().join("taken.jar");
        let parked = dir.path().join("kept.jar.disabled");
        for path in [&kept, &undone, &taken, &parked] {
            polyio::write(staging_path(path), b"package").await.unwrap();
        }
        polyio::write(&taken, b"other").await.unwrap();

        let hash = polyio::normalize_hash(&polyio::sha1_file(staging_path(&kept)).await.unwrap());
        let linked = HashSet::from([
            ("kept.jar".into(), hash.clone()),
            ("taken.jar".into(), hash),
            ("undone.jar".into(), "another-version".into()),
        ]);
        recover_staged_in(dir.path(), &linked).await;

        assert!(polyio::try_exists(staging_path(&taken)).await.unwrap());
        assert!(polyio::try_exists(&kept).await.unwrap());
        assert!(polyio::try_exists(&parked).await.unwrap());
        assert!(!polyio::try_exists(&undone).await.unwrap());
        assert!(!polyio::try_exists(staging_path(&kept)).await.unwrap());
        assert!(!polyio::try_exists(staging_path(&undone)).await.unwrap());
    }
}
