use std::collections::{HashMap, HashSet};
use std::fs::FileType;
use std::mem;
use std::path::{Path, PathBuf};

use oneclient_db::dao::applied_migration as migration_dao;
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::cluster as cluster_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;

use crate::LauncherResult;
use crate::clusters::Cluster;
use crate::game::GameError;
use crate::state::{LauncherServices, LauncherState};
use oneclient_cluster::remove_mods_link;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths;
use oneclient_content::bundles::{BundlesManager, hidden_bundle_hashes};
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::fabric_version;
use oneclient_content::packages::local_manifest::JarModId;
use oneclient_content::packages::store::manifest::{
    self, FileStamp, ManifestEntry, MaterializedManifest,
};
use oneclient_content::packages::store::{
    artifact_absolute_path, cache_local_file, link_or_copy, materialize_file, remove_entry,
    sweep_staging_files,
};

const REDIRECTED_DIRS: [&str; 2] = ["logs", "crash-reports"];

const GLOBAL_TYPES: [ContentType; 2] = [ContentType::ResourcePack, ContentType::Shader];

const SWAP_TYPES: [ContentType; 1] = [ContentType::Mod];

fn swap_types(mods_in_cluster: bool) -> &'static [ContentType] {
    if mods_in_cluster { &[] } else { &SWAP_TYPES }
}

const FABRIC_DEP_OVERRIDES: &str = "config/fabric_loader_dependencies.json";

struct Desired {
    content_type: ContentType,
    file_name: String,
    hash: String,
    /// Where it lives in the artifact cache
    src: std::path::PathBuf,
}

impl Desired {
    fn relative_path(&self) -> String {
        manifest::entry_path(self.content_type.folder_name(), &self.file_name)
    }
}

struct Unrestored {
    content_type: ContentType,
    file_name: String,
    hash: String,
}

impl Unrestored {
    fn relative_path(&self) -> String {
        manifest::entry_path(self.content_type.folder_name(), &self.file_name)
    }
}

#[tracing::instrument(skip(services, bundles, cluster), fields(cluster_id = cluster.id, game_dir = %game_dir.display()), level = "debug")]
pub async fn materialize_content(
    services: &LauncherServices,
    bundles: &BundlesManager,
    cluster: &Cluster,
    game_dir: &Path,
    mods_in_cluster: bool,
    copy_mod_files: bool,
) -> LauncherResult<()> {
    let _mutation = oneclient_content::packages::package_mutation_guard().await;
    let mods_sync = lock_mods_sync(cluster.id).await;

    let dedicated = cluster.uses_dedicated_dir();
    let cluster_dir = cluster.dir()?;
    let isolated = cluster.is_isolated();
    let own_packs = !cluster.shares_content(ContentType::ResourcePack);
    let global_root = if own_packs {
        cluster_dir.clone()
    } else {
        paths::cluster_shared_dir(&cluster.folder_name)?
    };

    polyio::create_dir_all(game_dir).await.ok();
    polyio::create_dir_all(&global_root).await.ok();

    if mods_in_cluster {
        polyio::create_dir_all(paths::cluster_mods_dir(&cluster.folder_name)?)
            .await
            .ok();
        if isolated {
            remove_mods_link(&cluster.folder_name).await;
        } else {
            ensure_mods_link(cluster).await;
        }
        prune_mods_links(services).await;
    } else {
        unwind_cluster_mods(cluster, &cluster_dir).await;
    }

    if !own_packs {
        adopt_into_global(&cluster_dir, &global_root).await;
        adopt_into_global(game_dir, &global_root).await;
        ensure_global_links(game_dir, &global_root).await;
    } else if !isolated {
        leave_global_folders(services, cluster, game_dir, None, false)
            .await
            .ok();
    }

    let mods_swapped = !dedicated && !mods_in_cluster;
    drop_stale_notes(&[game_dir, &cluster_dir, &global_root], mods_swapped).await;

    let repair_unlinked = mods_in_cluster && !cluster.user_created && !isolated;
    if repair_unlinked && manifest::mods_live_in_cluster(&cluster_dir).await {
        clear_unlinked_mods_once(
            services,
            cluster,
            &cluster_dir.join(ContentType::Mod.folder_name()),
        )
        .await;
    }

    let synced_folder = if mods_in_cluster {
        Some(ModsFolder::in_cluster(&cluster_dir))
    } else if dedicated {
        Some(ModsFolder::in_game_dir(game_dir))
    } else {
        None
    };
    if let Some(folder) = &synced_folder {
        sync_mods_folder(services, bundles, cluster, folder, true).await;
    }
    drop(mods_sync);
    let previous_mods = manifest::load(&cluster_dir, manifest::MODS_MANIFEST_NAME).await;

    // In the shared directory this often belongs to another cluster so every
    // use of it checks the id
    let loaded_previous = manifest::load(game_dir, manifest::MANIFEST_NAME).await;
    let mut previous = if own_packs {
        loaded_previous
    } else {
        loaded_previous.map(without_global_entries)
    };
    let mut previous_global = if own_packs {
        None
    } else {
        manifest::load(&global_root, manifest::GLOBAL_MANIFEST_NAME).await
    };

    crate::game::heal::clear_zeroed_files(game_dir).await;
    if mods_in_cluster {
        crate::game::heal::clear_zeroed_mods(&cluster_dir).await;
    }

    let linked = PackageStore::list_linked_artifacts(cluster.id, &services.content())
        .await
        .unwrap_or_default();

    if mods_in_cluster && previous_mods.is_none() && !dedicated {
        let from = game_dir.join(ContentType::Mod.folder_name());
        let into = cluster_dir.join(ContentType::Mod.folder_name());
        let ours = ours_in_folder(ContentType::Mod, &linked, previous.as_ref());

        tracing::info!(
            cluster_id = cluster.id,
            "moving mods out of the shared game directory"
        );
        stash_content_files(&from, &into, ContentType::Mod, &ours).await;
    }

    for content_type in GLOBAL_TYPES {
        let (seen, manifest_name) = if own_packs {
            (previous.as_mut(), manifest::MANIFEST_NAME)
        } else {
            (previous_global.as_mut(), manifest::GLOBAL_MANIFEST_NAME)
        };
        let Some(seen) = seen else {
            continue;
        };
        let disabled = disable_hand_removed(
            services,
            cluster,
            &global_root,
            manifest_name,
            content_type,
            seen,
        )
        .await;

        if !disabled.is_empty() {
            let (title, body) = removal_notice(&disabled, !own_packs);
            services.events.notify(title).body(body).send();
        }
    }

    let materialized_packs = if own_packs {
        previous.as_ref()
    } else {
        previous_global.as_ref()
    };
    let held_edits =
        adopt_hand_edited(services, cluster, &global_root, materialized_packs, &[]).await;

    if repair_unlinked {
        clear_unlinked_mods_once(
            services,
            cluster,
            &cluster_dir.join(ContentType::Mod.folder_name()),
        )
        .await;
    }

    let failed_imports =
        import_manual_content_with(services, cluster, game_dir, mods_in_cluster, true).await;

    if let Err(err) =
        oneclient_content::packages::reconcile_duplicate_activity(cluster.id, &services.content())
            .await
    {
        // Not worth blocking a launch the duplicates were already there
        tracing::warn!(cluster_id = cluster.id, %err, "failed to resolve duplicate package versions");
    }

    let active_mods_dir = if mods_in_cluster {
        cluster_dir.as_path()
    } else {
        game_dir
    }
    .join(ContentType::Mod.folder_name());
    let synced_manifest = match &synced_folder {
        Some(folder) if folder.is_in_cluster() => previous_mods.as_ref(),
        Some(_) => previous.as_ref(),
        None => None,
    }
    .filter(|manifest| manifest.cluster_id == cluster.id);
    let late_jars =
        clear_disabled_mod_files(services, cluster, &active_mods_dir, synced_manifest).await;

    let mut unrestored = Vec::new();
    let mut damaged = Vec::new();
    let wanted: &[ContentType] = if own_packs {
        &[
            ContentType::Mod,
            ContentType::ResourcePack,
            ContentType::Shader,
        ]
    } else {
        &[ContentType::Mod]
    };
    let (mods, mut rest): (Vec<Desired>, Vec<Desired>) = desired_linked(
        services,
        cluster,
        &mut unrestored,
        &mut damaged,
        wanted,
        mods_in_cluster
            .then(|| cluster_dir.join(ContentType::Mod.folder_name()))
            .as_deref(),
    )
    .await?
    .into_iter()
    .partition(|desired| mods_in_cluster && desired.content_type == ContentType::Mod);

    // read across every cluster rather than this one so a pack installed anywhere is present here too
    let mut packs = if own_packs {
        Vec::new()
    } else {
        desired_global(services, cluster, &mut unrestored, &mut damaged).await?
    };
    let held_edit_paths: HashSet<String> =
        held_edits.iter().map(|entry| entry.path.clone()).collect();
    rest.retain(|desired| !held_edit_paths.contains(&desired.relative_path()));
    packs.retain(|desired| !held_edit_paths.contains(&desired.relative_path()));

    if !unrestored.is_empty() {
        let names: Vec<String> = unrestored
            .iter()
            .map(|item| item.file_name.clone())
            .collect();
        let (title, body) = unrestored_notice(&names);
        services.events.notify(title).body(body).send();
    }

    if !damaged.is_empty() {
        let (title, body) = damaged_notice(&damaged);
        services.events.notify(title).body(body).send();
    }

    let shared_packs = if isolated {
        shared_packs_wanted(services, cluster).await
    } else {
        None
    };

    // Held from the database snapshot through the save so a package removed
    // mid-launch is not resurrected by our own write; the two calls above take
    // it themselves so it cannot be taken any earlier
    let _manifest = manifest::lock().await;

    let mods_root = if mods_in_cluster {
        &cluster_dir
    } else {
        game_dir
    };
    for content_type in SWAP_TYPES {
        sweep_staging_files(&mods_root.join(content_type.folder_name())).await;
    }
    for content_type in GLOBAL_TYPES {
        sweep_staging_files(&global_root.join(content_type.folder_name())).await;
    }

    let (held_mods, mut held_rest) = if isolated {
        held_in_place(&unrestored, &cluster_dir, game_dir, mods_in_cluster).await
    } else {
        (Vec::new(), Vec::new())
    };
    let held_packs = if own_packs {
        held_rest.retain(|entry| !held_edit_paths.contains(&entry.path));
        held_rest.extend(held_edits);
        Vec::new()
    } else {
        held_edits
    };

    // While the game is still closed this is what lands a package removed
    // mid-session and clears another cluster's content from the shared dir
    let mod_paths: HashSet<String> = mods
        .iter()
        .map(Desired::relative_path)
        .chain(held_mods.iter().map(|entry| entry.path.clone()))
        .collect();
    let rest_paths: HashSet<String> = rest
        .iter()
        .map(Desired::relative_path)
        .chain(held_rest.iter().map(|entry| entry.path.clone()))
        .collect();
    let pack_paths: HashSet<String> = packs
        .iter()
        .map(Desired::relative_path)
        .chain(held_packs.iter().map(|entry| entry.path.clone()))
        .collect();

    prune_previous(&cluster_dir, previous_mods.as_ref(), &mod_paths).await;
    prune_previous(game_dir, previous.as_ref(), &rest_paths).await;
    prune_previous(&global_root, previous_global.as_ref(), &pack_paths).await;

    if !dedicated {
        for content_type in swap_types(mods_in_cluster) {
            let dir = game_dir.join(content_type.folder_name());
            let stash = cluster_dir.join(content_type.folder_name());
            polyio::create_dir_all(&dir).await.ok();

            let ours = ours_in_folder(*content_type, &linked, previous.as_ref());
            stash_content_files(&dir, &stash, *content_type, &ours).await;
            ensure_note(&dir, *content_type).await;
            restore_stashed(&stash, &dir, *content_type, &ours).await;
        }
    }

    let mut failed = FailedMods::default();

    if mods_in_cluster {
        let mut mod_entries = link_desired(&cluster_dir, &mods, copy_mod_files, &mut failed).await;
        mods_placed(&failed)?;
        mod_entries.extend(held_mods);
        let mut spared = late_jars;
        if isolated {
            spared.extend(failed_imports);
        }
        drop_unmaterialized(
            &cluster_dir.join(ContentType::Mod.folder_name()),
            ContentType::Mod,
            &mod_entries,
            &spared,
        )
        .await;
        manifest::save(
            &cluster_dir,
            manifest::MODS_MANIFEST_NAME,
            &MaterializedManifest::new(cluster.id, mod_entries),
        )
        .await;
    }

    if !own_packs {
        let mut pack_entries = link_desired(&global_root, &packs, false, &mut failed).await;
        pack_entries.extend(held_packs);
        manifest::save(
            &global_root,
            manifest::GLOBAL_MANIFEST_NAME,
            &MaterializedManifest::new(cluster.id, pack_entries),
        )
        .await;
    }

    let mut entries = link_desired(game_dir, &rest, copy_mod_files, &mut failed).await;
    mods_placed(&failed)?;
    entries.extend(held_rest);
    if let Some(shared_packs) = shared_packs {
        link_shared_packs(cluster, game_dir, &entries, shared_packs).await;
    }
    manifest::save(
        game_dir,
        manifest::MANIFEST_NAME,
        &MaterializedManifest::new(cluster.id, entries),
    )
    .await;

    sync_fabric_dep_overrides(cluster, game_dir).await?;

    Ok(())
}

// every enabled pack across every cluster
async fn desired_global(
    services: &LauncherServices,
    cluster: &Cluster,
    unrestored: &mut Vec<Unrestored>,
    damaged: &mut Vec<String>,
) -> LauncherResult<Vec<Desired>> {
    let mut desired = Vec::new();
    let sharing = oneclient_content::packages::store::sharing_cluster_ids(
        &services.db,
        cluster.shared_group().as_deref(),
    )
    .await?;

    for content_type in GLOBAL_TYPES {
        for row in
            artifact_dao::list_global_artifacts(&services.db, content_type as i64, &sharing).await?
        {
            if row.enabled == 0 {
                continue;
            }

            let Some(artifact) =
                artifact_dao::get_artifact_by_hash(&services.db, &row.hash).await?
            else {
                continue;
            };

            let Some(src) = cached_file(
                services,
                &row.hash,
                &artifact.path,
                artifact.size_bytes,
                &row.file_name,
                damaged,
            )
            .await
            else {
                unrestored.push(Unrestored {
                    content_type,
                    file_name: row.file_name,
                    hash: row.hash,
                });
                continue;
            };

            desired.push(Desired {
                content_type,
                file_name: row.file_name,
                hash: row.hash,
                src,
            });
        }
    }

    Ok(desired)
}

struct SharedPacks {
    wanted: Vec<Desired>,
    unrestored: HashSet<String>,
    linked_paths: HashSet<String>,
    linked_hashes: HashSet<String>,
}

async fn shared_packs_wanted(
    services: &LauncherServices,
    cluster: &Cluster,
) -> Option<SharedPacks> {
    if !cluster.uses_shared_packs() {
        return Some(SharedPacks {
            wanted: Vec::new(),
            unrestored: HashSet::new(),
            linked_paths: HashSet::new(),
            linked_hashes: HashSet::new(),
        });
    }

    let linked = match PackageStore::list_linked_artifacts(cluster.id, &services.content()).await {
        Ok(linked) => linked,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list the instance's packs; leaving the shared packs as they are");
            return None;
        }
    };
    let mut unrestored = Vec::new();
    let mut damaged = Vec::new();
    let wanted = match desired_global(services, cluster, &mut unrestored, &mut damaged).await {
        Ok(desired) => desired,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list the shared packs; leaving them as they are");
            return None;
        }
    };

    let own = linked.iter().filter(|link| link.content_type.is_global());
    Some(SharedPacks {
        wanted,
        unrestored: unrestored.iter().map(Unrestored::relative_path).collect(),
        linked_paths: own
            .clone()
            .map(|link| {
                manifest::entry_path(link.content_type.folder_name(), &link.cluster_file_name)
            })
            .collect(),
        linked_hashes: own.map(|link| polyio::normalize_hash(&link.hash)).collect(),
    })
}

async fn link_shared_packs(
    cluster: &Cluster,
    game_dir: &Path,
    own: &[ManifestEntry],
    shared_packs: SharedPacks,
) {
    let SharedPacks {
        wanted,
        unrestored,
        mut linked_paths,
        mut linked_hashes,
    } = shared_packs;
    let placed: HashSet<String> = own.iter().map(|entry| entry.path.clone()).collect();
    linked_paths.extend(placed.iter().cloned());
    linked_hashes.extend(own.iter().map(|entry| polyio::normalize_hash(&entry.hash)));
    let wanted: Vec<Desired> = wanted
        .into_iter()
        .filter(|item| !linked_hashes.contains(&polyio::normalize_hash(&item.hash)))
        .collect();

    let previous = manifest::load(game_dir, manifest::SHARED_PACKS_MANIFEST_NAME).await;
    let entries = place_shared_packs(
        game_dir,
        &wanted,
        previous.as_ref(),
        &linked_paths,
        &placed,
        &unrestored,
    )
    .await;
    if entries.is_empty() {
        manifest::clear(game_dir, manifest::SHARED_PACKS_MANIFEST_NAME).await;
    } else {
        manifest::save(
            game_dir,
            manifest::SHARED_PACKS_MANIFEST_NAME,
            &MaterializedManifest::new(cluster.id, entries),
        )
        .await;
    }
}

async fn place_shared_packs(
    game_dir: &Path,
    wanted: &[Desired],
    previous: Option<&MaterializedManifest>,
    taken: &HashSet<String>,
    placed: &HashSet<String>,
    unrestored: &HashSet<String>,
) -> Vec<ManifestEntry> {
    let previous_entries = previous.into_iter().flat_map(|previous| &previous.entries);
    let mut seen = taken.clone();
    let mut entries = Vec::new();

    for item in wanted {
        let path = item.relative_path();
        if !seen.insert(path.clone()) {
            continue;
        }

        let dest = game_dir.join(&path);
        let ours = match previous_entries.clone().find(|entry| entry.path == path) {
            Some(entry) => shared_copy_stamp(&dest, entry)
                .await
                .map(|stamp| (&entry.hash, stamp)),
            None => None,
        };
        if ours.is_none() && polyio::symlink_metadata(&dest).await.is_ok() {
            continue;
        }

        if let Some((hash, stamp)) = ours
            && polyio::normalize_hash(hash) == polyio::normalize_hash(&item.hash)
        {
            entries.push(ManifestEntry {
                path,
                hash: item.hash.clone(),
                stamp,
            });
            continue;
        }

        match materialize_file(&item.src, &dest, true).await {
            Ok(()) => entries.push(ManifestEntry {
                path,
                hash: item.hash.clone(),
                stamp: polyio::symlink_metadata(&dest)
                    .await
                    .ok()
                    .and_then(|meta| FileStamp::of(&meta)),
            }),
            Err(err) => {
                tracing::warn!(
                    file = %item.file_name,
                    error = %err,
                    "failed to copy a shared pack into the instance"
                );
                if let Some((hash, stamp)) = ours {
                    entries.push(ManifestEntry {
                        path,
                        hash: hash.clone(),
                        stamp,
                    });
                }
            }
        }
    }

    for entry in previous_entries.clone() {
        if unrestored.contains(&entry.path) && !seen.contains(&entry.path) {
            let path = game_dir.join(&entry.path);
            if let Some(stamp) = shared_copy_stamp(&path, entry).await {
                entries.push(ManifestEntry {
                    stamp,
                    ..entry.clone()
                });
            }
        }
    }

    let kept: HashSet<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    let stale: Vec<&ManifestEntry> = previous_entries
        .filter(|entry| !kept.contains(entry.path.as_str()) && !placed.contains(&entry.path))
        .collect();
    for entry in stale {
        if !unlink_shared_pack(game_dir, entry).await {
            entries.push(entry.clone());
        }
    }

    entries
}

async fn unlink_shared_pack(game_dir: &Path, entry: &ManifestEntry) -> bool {
    let path = game_dir.join(&entry.path);
    if shared_copy_stamp(&path, entry).await.is_none() {
        return true;
    }
    if let Err(err) = remove_entry(&path).await {
        tracing::warn!(file = %entry.path, error = %err, "failed to clear a shared pack copy");
        return false;
    }
    true
}

async fn shared_copy_stamp(path: &Path, entry: &ManifestEntry) -> Option<Option<FileStamp>> {
    let meta = polyio::symlink_metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let stamp = FileStamp::of(&meta);
    if stamp.is_some() && stamp == entry.stamp {
        return Some(stamp);
    }
    if entry
        .stamp
        .is_some_and(|recorded| recorded.size != meta.len())
    {
        return None;
    }
    polyio::sha1_file(path)
        .await
        .is_ok_and(|disk| polyio::normalize_hash(&disk) == polyio::normalize_hash(&entry.hash))
        .then_some(stamp)
}

/// The shared pack copies in this folder the user has not replaced
async fn unchanged_shared_packs(game_dir: &Path) -> Option<MaterializedManifest> {
    let mut shared_packs = manifest::load(game_dir, manifest::SHARED_PACKS_MANIFEST_NAME).await?;
    let mut unchanged = Vec::with_capacity(shared_packs.entries.len());
    for entry in mem::take(&mut shared_packs.entries) {
        if shared_copy_stamp(&game_dir.join(&entry.path), &entry)
            .await
            .is_some()
        {
            unchanged.push(entry);
        }
    }
    shared_packs.entries = unchanged;
    Some(shared_packs)
}

pub(crate) async fn unlink_shared_packs(game_dir: &Path) {
    let Some(previous) = manifest::load(game_dir, manifest::SHARED_PACKS_MANIFEST_NAME).await
    else {
        return;
    };
    let mut left = Vec::new();
    for entry in &previous.entries {
        if !unlink_shared_pack(game_dir, entry).await {
            left.push(entry.clone());
        }
    }
    if left.is_empty() {
        manifest::clear(game_dir, manifest::SHARED_PACKS_MANIFEST_NAME).await;
    } else {
        manifest::save(
            game_dir,
            manifest::SHARED_PACKS_MANIFEST_NAME,
            &MaterializedManifest::new(previous.cluster_id, left),
        )
        .await;
    }
}

fn without_global_entries(mut manifest: MaterializedManifest) -> MaterializedManifest {
    let prefixes: Vec<String> = GLOBAL_TYPES
        .iter()
        .map(|content_type| format!("{}/", content_type.folder_name()))
        .collect();

    manifest
        .entries
        .retain(|entry| !prefixes.iter().any(|prefix| entry.path.starts_with(prefix)));

    manifest
}

// moves a cluster's own pack folders into the shared one before [`ensure_global_links`] replaces them with links
async fn adopt_into_global(own_root: &Path, global_root: &Path) {
    if own_root == global_root {
        return;
    }

    let folders = GLOBAL_TYPES
        .map(ContentType::folder_name)
        .into_iter()
        .chain(super::folder_packs::STASH_DIRS);
    for folder in folders {
        let own = own_root.join(folder);
        let shared = global_root.join(folder);

        match polyio::symlink_metadata(&own).await {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            _ => continue,
        }

        polyio::create_dir_all(&shared).await.ok();

        let Ok(mut entries) = polyio::read_dir(&own).await else {
            continue;
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            if entry.file_type().await.is_ok_and(|t| t.is_symlink())
                && polyio::symlink_metadata(shared.join(&name)).await.is_ok()
            {
                if polyio::remove_file(entry.path()).await.is_err() {
                    polyio::remove_symlink_dir(entry.path()).await.ok();
                }
                continue;
            }
            if same_file(&entry.path(), &shared.join(&name)).await
                || is_note(&name.to_string_lossy())
            {
                polyio::remove_file(entry.path()).await.ok();
                continue;
            }
            let dest = free_name(&shared, &name).await;

            if let Err(err) = move_entry(&entry.path(), &dest).await {
                tracing::warn!(
                    file = %name.to_string_lossy(),
                    error = %err,
                    "failed to move content into the shared folder; leaving it in place"
                );
            }
        }
    }
}

async fn same_file(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (
        tokio::fs::canonicalize(a).await,
        tokio::fs::canonicalize(b).await,
    ) && ca == cb
    {
        return false;
    }
    let same_size = match (tokio::fs::metadata(a).await, tokio::fs::metadata(b).await) {
        (Ok(ma), Ok(mb)) => ma.is_file() && mb.is_file() && ma.len() == mb.len(),
        _ => false,
    };
    if !same_size {
        return false;
    }
    match (polyio::sha1_file(a).await, polyio::sha1_file(b).await) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

async fn free_name(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = dir.join(name);
    if polyio::symlink_metadata(&first).await.is_err() {
        return first;
    }
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or(name).to_string_lossy();
    let ext = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    let mut n = 2;
    loop {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if polyio::symlink_metadata(&candidate).await.is_err() {
            return candidate;
        }
        n += 1;
    }
}

// points a cluster's pack folders at the shared ones
async fn ensure_global_links(game_dir: &Path, global_root: &Path) {
    if game_dir == global_root {
        return;
    }

    for content_type in GLOBAL_TYPES {
        let link = game_dir.join(content_type.folder_name());
        let target = global_root.join(content_type.folder_name());
        polyio::create_dir_all(&target).await.ok();

        match polyio::symlink_metadata(&link).await {
            Ok(meta) if meta.file_type().is_symlink() => {
                let aimed_right = matches!(
                    (polyio::canonicalize(&link), polyio::canonicalize(&target)),
                    (Ok(from), Ok(to)) if from == to
                );
                if aimed_right {
                    continue;
                }

                polyio::remove_symlink_dir(&link).await.ok();
            }

            Ok(meta) if meta.is_dir() => {
                if polyio::remove_dir(&link).await.is_err() {
                    tracing::warn!(
                        dir = %link.display(),
                        "cannot clear the cluster's own pack folder; leaving it unlinked"
                    );
                    continue;
                }
            }

            Ok(_) => continue,
            Err(_) => {}
        }

        if let Err(err) = polyio::symlink_dir(&target, &link).await {
            tracing::warn!(
                dir = %link.display(),
                error = %err,
                "failed to link the shared pack folder into the game directory"
            );
        }
    }
}

/// Switches a cluster between its own game folder and the shared one, taking
/// its resource packs and shaders along. A failed split puts it back in the
/// shared folder
pub async fn switch_game_folder(
    state: &LauncherState,
    cluster_id: i64,
    target: oneclient_cluster::DirTarget,
    create: bool,
) -> LauncherResult<()> {
    use oneclient_cluster::{ClusterError, DirTarget};

    let previous = state
        .clusters
        .get(cluster_id)
        .await
        .ok()
        .map(|cluster| cluster.dir_target);
    let mut target = target;
    if create && state.games.is_active(cluster_id) {
        return Err(ClusterError::AlreadyRunning(cluster_id).into());
    }
    if let DirTarget::Shared(Some(name)) = &target {
        let resolved = if create {
            state.clusters.create_shared_group(name).await.map(Some)?
        } else {
            state.clusters.find_shared_group(name).await?
        };
        match resolved {
            Some(group) => target = DirTarget::Shared(Some(group)),
            None => return Err(ClusterError::SharedGroupMissing(name.clone()).into()),
        }
    }
    let switching = previous.as_ref().is_some_and(|from| *from != target);
    state
        .clusters
        .set_dir_target(cluster_id, &target, state.games.is_active(cluster_id))
        .await?;
    if !switching {
        return Ok(());
    }

    let cluster = state.clusters.get(cluster_id).await?;
    if let Some(DirTarget::Shared(from)) = &previous
        && let Ok(dir) = cluster.dir()
        && let Err(err) =
            leave_shared_folder(&state.services, &cluster, &dir, from.as_deref()).await
    {
        if let Some(previous) = &previous {
            state
                .clusters
                .set_dir_target(cluster_id, previous, false)
                .await
                .ok();
        }
        return Err(err);
    } else if matches!(target, DirTarget::Shared(_)) {
        join_shared_folder(&state.services, &cluster).await;
    }
    Ok(())
}

pub async fn leave_shared_folder(
    services: &LauncherServices,
    cluster: &Cluster,
    game_dir: &Path,
    group: Option<&str>,
) -> LauncherResult<()> {
    let _mods_sync = lock_mods_sync(cluster.id).await;
    leave_global_folders(services, cluster, game_dir, group, true).await
}

async fn leave_global_folders(
    services: &LauncherServices,
    cluster: &Cluster,
    game_dir: &Path,
    group: Option<&str>,
    every_type: bool,
) -> LauncherResult<()> {
    let sharing = match oneclient_content::packages::store::sharing_cluster_ids(&services.db, group)
        .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list the shared clusters; keeping the pack links");
            return Err(err.into());
        }
    };
    let mut outcome = Ok(());

    for content_type in GLOBAL_TYPES {
        let link = game_dir.join(content_type.folder_name());
        let is_link = polyio::symlink_metadata(&link)
            .await
            .is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_link && !every_type {
            continue;
        }

        if let Err(err) = split_packs(services, cluster.id, content_type as i64, &sharing).await {
            tracing::warn!(error = %err, ?content_type, "cannot split the shared packs; keeping the link");
            outcome = Err(err);
            continue;
        }
        if !is_link {
            continue;
        }

        if let Err(err) = polyio::remove_symlink_dir(&link).await {
            tracing::warn!(dir = %link.display(), error = %err, "cannot drop the link to the shared pack folder");
            continue;
        }
        polyio::create_dir_all(&link).await.ok();
    }

    outcome
}

pub async fn join_shared_folder(services: &LauncherServices, cluster: &Cluster) {
    let _mods_sync = lock_mods_sync(cluster.id).await;
    let sharing = match oneclient_content::packages::store::sharing_cluster_ids(
        &services.db,
        cluster.shared_group().as_deref(),
    )
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list the shared clusters; leaving the packs as they are");
            return;
        }
    };

    for content_type in GLOBAL_TYPES {
        if let Err(err) = artifact_dao::align_global_enabled(
            &services.db,
            cluster.id,
            content_type as i64,
            &sharing,
        )
        .await
        {
            tracing::warn!(error = %err, ?content_type, "cannot match the packs to the shared folder");
        }
    }

    if let Ok(dir) = cluster.dir() {
        let others: Vec<i64> = sharing.into_iter().filter(|id| *id != cluster.id).collect();
        clear_own_pack_links(services, cluster, &dir, &others).await;
    }
}

async fn clear_own_pack_links(
    services: &LauncherServices,
    cluster: &Cluster,
    dir: &Path,
    others: &[i64],
) {
    let Some(own) = manifest::load(dir, manifest::MANIFEST_NAME).await else {
        return;
    };
    let unkept = adopt_hand_edited(services, cluster, dir, Some(&own), others).await;

    let _manifest = manifest::lock().await;
    let Some(own) = manifest::load(dir, manifest::MANIFEST_NAME).await else {
        return;
    };
    let rest = without_global_entries(own.clone());
    if rest.entries.len() == own.entries.len() {
        return;
    }

    let keep: HashSet<String> = rest
        .entries
        .iter()
        .map(|entry| entry.path.clone())
        .chain(unkept.into_iter().map(|entry| entry.path))
        .collect();
    prune_previous(dir, Some(&own), &keep).await;
    manifest::save(dir, manifest::MANIFEST_NAME, &rest).await;
}

pub async fn split_dedicated_packs(state: &LauncherState) {
    let clusters = match state.clusters.list().await {
        Ok(clusters) => clusters,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list clusters; their packs split at their next launch");
            return;
        }
    };

    for cluster in clusters {
        if cluster.is_isolated()
            || !cluster.uses_dedicated_dir()
            || state.games.is_active(cluster.id)
        {
            continue;
        }
        let Ok(dir) = cluster.dir() else {
            continue;
        };
        let _mods_sync = lock_mods_sync(cluster.id).await;
        leave_global_folders(&state.services, &cluster, &dir, None, false)
            .await
            .ok();
    }
}

async fn split_packs(
    services: &LauncherServices,
    cluster_id: i64,
    content_type: i64,
    sharing: &[i64],
) -> LauncherResult<()> {
    artifact_dao::give_global_links(&services.db, cluster_id, content_type, sharing).await?;
    artifact_dao::copy_global_links(&services.db, cluster_id, content_type, sharing).await?;
    Ok(())
}

async fn adopt_hand_edited(
    services: &LauncherServices,
    cluster: &Cluster,
    root: &Path,
    previous: Option<&MaterializedManifest>,
    others: &[i64],
) -> Vec<ManifestEntry> {
    let mut held = Vec::new();
    let Some(previous) = previous else {
        return held;
    };
    let ctx = services.content();

    for content_type in GLOBAL_TYPES {
        let prefix = format!("{}/", content_type.folder_name());
        for entry in &previous.entries {
            let Some(name) = entry.path.strip_prefix(&prefix) else {
                continue;
            };
            let path = root.join(&entry.path);
            if !edited_by_hand(services, &path, &entry.hash).await {
                continue;
            }

            let imported =
                PackageStore::import_local_file(&path, None, content_type, cluster.id, &ctx).await;
            let through_link = detach_overwritten_link(services, &path, &entry.hash).await;

            let edit = match imported {
                Ok(row) if row.hash != entry.hash => row.hash,
                Ok(_) => continue,
                Err(err) => {
                    tracing::warn!(file = name, error = %err, "failed to import a pack edited by hand; leaving it in place");
                    held.push(entry.clone());
                    continue;
                }
            };

            if !through_link && held_elsewhere(services, content_type, &entry.hash, others).await {
                if let Err(err) = disable_globally(cluster, &edit, &ctx).await {
                    tracing::warn!(file = name, error = %err, "failed to switch off an edit the shared folder cannot hold");
                }
                tracing::info!(
                    file = name,
                    ?content_type,
                    "pack edited by hand; kept switched off as the shared folder holds the original"
                );
                continue;
            }

            tracing::info!(
                file = name,
                ?content_type,
                "pack edited by hand; keeping the edit"
            );
            disable_removed(
                services,
                cluster,
                content_type,
                vec![(name.to_owned(), entry.hash.clone())],
            )
            .await;
        }
    }

    held
}

async fn held_elsewhere(
    services: &LauncherServices,
    content_type: ContentType,
    hash: &str,
    others: &[i64],
) -> bool {
    if others.is_empty() {
        return false;
    }
    artifact_dao::list_global_artifacts(&services.db, content_type as i64, others)
        .await
        .is_ok_and(|rows| rows.iter().any(|row| row.hash == hash && row.enabled != 0))
}

async fn edited_by_hand(services: &LauncherServices, path: &Path, hash: &str) -> bool {
    let Ok(meta) = polyio::stat(path).await else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }

    let size = artifact_dao::get_artifact_by_hash(&services.db, hash)
        .await
        .ok()
        .flatten()
        .and_then(|artifact| artifact.size_bytes);
    if size.is_some_and(|size| size as u64 == meta.len()) {
        return false;
    }

    polyio::sha1_file(path)
        .await
        .is_ok_and(|disk| polyio::normalize_hash(&disk) != hash)
        && polyio::read_zip_file_entries(path, |_| false).await.is_ok()
}

const MASS_REMOVAL_FLOOR: usize = 3;

#[cfg(test)]
async fn hand_removed_content(
    dir: &Path,
    content_type: ContentType,
    previous: Option<&MaterializedManifest>,
    user_added: bool,
) -> Vec<(String, String)> {
    let HandRemoved {
        mut removed,
        renamed,
        ..
    } = hand_removed_or_renamed(dir, content_type, previous, user_added).await;
    removed.extend(renamed);
    removed
}

#[derive(Default)]
struct HandRemoved {
    removed: Vec<(String, String)>,
    renamed: Vec<(String, String)>,
    vanished: Vec<ManifestEntry>,
}

// names in a manifest whose file is no longer on disk paired with the hash that identifies the row to disable
async fn hand_removed_or_renamed(
    dir: &Path,
    content_type: ContentType,
    previous: Option<&MaterializedManifest>,
    user_added: bool,
) -> HandRemoved {
    let Some(previous) = previous else {
        return Default::default();
    };

    let Some(names) = file_names(dir).await else {
        return Default::default();
    };

    let prefix = format!("{}/", content_type.folder_name());
    let mut considered = 0usize;
    let mut renamed = Vec::new();
    let mut removed = Vec::new();

    for entry in &previous.entries {
        let Some(name) = entry.path.strip_prefix(&prefix) else {
            continue;
        };
        considered += 1;

        if still_in_folder(dir, &names, name, &entry.hash).await {
            continue;
        }

        if hash_matches(&dir.join(format!("{name}.disabled")), &entry.hash).await {
            renamed.push((name.to_owned(), entry.hash.clone()));
        } else {
            removed.push((name.to_owned(), entry.hash.clone()));
        }
    }

    if !user_added
        && renamed.is_empty()
        && removed.len() == considered
        && considered >= MASS_REMOVAL_FLOOR
    {
        tracing::warn!(
            count = considered,
            dir = %dir.display(),
            "everything materialized here is missing; reading that as a folder problem, not as deletions"
        );
        return HandRemoved {
            vanished: previous.entries.clone(),
            ..Default::default()
        };
    }

    HandRemoved {
        removed,
        renamed,
        vanished: Vec::new(),
    }
}

async fn file_names(dir: &Path) -> Option<HashSet<String>> {
    let listed = async {
        let mut entries = polyio::read_dir(dir).await?;
        let mut names = HashSet::new();
        while let Some(entry) = entries.next_entry().await? {
            names.insert(entry.file_name().to_string_lossy().into_owned());
        }
        LauncherResult::Ok(names)
    }
    .await;

    listed
        .inspect_err(|err| {
            tracing::warn!(
                dir = %dir.display(),
                error = %err,
                "cannot read the content folder; leaving activity alone"
            );
        })
        .ok()
}

/// Windows and macOS also find a file whose name differs only by case, which is
/// the user's own unless the content matches
async fn still_in_folder(dir: &Path, names: &HashSet<String>, name: &str, hash: &str) -> bool {
    names.contains(name) || hash_matches(&dir.join(name), hash).await
}

/// Whether a pack landed in the folder since the last launch.
/// Imports leave switched-off packs and renamed copies unlisted, so those don't count
async fn has_added_pack(
    services: &LauncherServices,
    cluster: &Cluster,
    root: &Path,
    content_type: ContentType,
    previous: &MaterializedManifest,
) -> LauncherResult<bool> {
    let sharing = if cluster.shares_content(content_type) {
        oneclient_content::packages::store::sharing_cluster_ids(
            &services.db,
            cluster.shared_group().as_deref(),
        )
        .await?
    } else {
        vec![cluster.id]
    };
    let linked =
        artifact_dao::list_global_artifacts(&services.db, content_type as i64, &sharing).await?;
    let shared_packs = unchanged_shared_packs(root).await;
    let mut ours = ours_in_folder(content_type, &[], Some(previous));
    ours.extend(ours_in_folder(content_type, &[], shared_packs.as_ref()));

    let dir = root.join(content_type.folder_name());
    for name in file_names(&dir).await.unwrap_or_default() {
        if name.starts_with('.')
            || !has_content_extension(content_type, &name)
            || ours.contains(&name)
        {
            continue;
        }
        let path = dir.join(&name);
        if !polyio::symlink_metadata(&path)
            .await
            .is_ok_and(|meta| meta.is_file())
        {
            continue;
        }
        let Ok(hash) = polyio::sha1_file(&path).await else {
            continue;
        };
        let hash = polyio::normalize_hash(&hash);
        let new_here = linked
            .iter()
            .find(|link| link.hash == hash)
            .is_none_or(|link| link.enabled != 0 && link.file_name == name);
        if new_here && is_pack_archive(&path, content_type).await {
            return Ok(true);
        }
    }

    Ok(false)
}

/// Shader packs may sit one folder deep, which shader loaders accept
async fn is_pack_archive(path: &Path, content_type: ContentType) -> bool {
    polyio::zip_entry_names(path).await.is_ok_and(|names| {
        names.iter().any(|name| match content_type {
            ContentType::Shader => name.split('/').take(2).any(|part| part == "shaders"),
            _ => name == "pack.mcmeta",
        })
    })
}

// turns hand-removed content off so the next launch stops putting it back
async fn disable_hand_removed(
    services: &LauncherServices,
    cluster: &Cluster,
    root: &Path,
    manifest_name: &str,
    content_type: ContentType,
    previous: &mut MaterializedManifest,
) -> Vec<String> {
    let dir = root.join(content_type.folder_name());
    let mut found = hand_removed_or_renamed(&dir, content_type, Some(previous), false).await;
    if !found.vanished.is_empty() {
        match has_added_pack(services, cluster, root, content_type, previous).await {
            Ok(true) => {
                found = hand_removed_or_renamed(&dir, content_type, Some(previous), true).await;
            }
            Ok(false) => {}
            Err(err) => tracing::warn!(
                cluster_id = cluster.id,
                error = %err,
                "cannot list the linked packs; leaving the missing ones on"
            ),
        }
    }
    let mut removed = found.removed;
    removed.extend(found.renamed);
    forget_removed_entries(root, manifest_name, content_type, &removed).await;
    previous.entries.retain(|entry| {
        !removed
            .iter()
            .any(|(name, _)| entry.path == manifest::entry_path(content_type.folder_name(), name))
    });
    disable_removed(services, cluster, content_type, removed).await
}

async fn disable_removed(
    services: &LauncherServices,
    cluster: &Cluster,
    content_type: ContentType,
    removed: Vec<(String, String)>,
) -> Vec<String> {
    let ctx = services.content();
    let mut disabled = Vec::new();

    for (name, hash) in removed {
        let outcome = if cluster.shares_content(content_type) {
            disable_globally(cluster, &hash, &ctx).await
        } else {
            oneclient_content::bundles::set_artifact_enabled_to(cluster.id, &hash, false, &ctx)
                .await
                .map(|_| ())
                .map_err(Into::into)
        };

        match outcome {
            Ok(()) => {
                tracing::info!(
                    cluster_id = cluster.id,
                    file = %name,
                    ?content_type,
                    "removed by hand; disabling it instead of restoring it"
                );
                disabled.push(name);
            }
            Err(err) => tracing::warn!(
                cluster_id = cluster.id,
                file = %name,
                error = %err,
                "failed to disable hand-removed content; it will be restored"
            ),
        }
    }

    disabled
}

async fn spare_hidden_libraries(
    services: &LauncherServices,
    bundles: &BundlesManager,
    cluster: &Cluster,
    dir: &Path,
    removed: Vec<(String, String)>,
) -> Vec<(String, String)> {
    if removed.is_empty() {
        return removed;
    }

    let hidden = match hidden_bundle_hashes(cluster.id, bundles, &services.content()).await {
        Ok(hidden) => hidden,
        Err(err) => {
            tracing::warn!(cluster_id = cluster.id, error = %err, "cannot list the bundle files, so none are kept on");
            return removed;
        }
    };

    let mut kept = Vec::new();
    for (name, hash) in removed {
        let renamed_off = polyio::try_exists(&dir.join(format!("{name}.disabled")))
            .await
            .unwrap_or(false);
        if hidden.contains(&hash) && !renamed_off {
            tracing::info!(
                cluster_id = cluster.id,
                file = %name,
                "a hidden bundle library is gone from the mods folder, restoring it on launch"
            );
        } else {
            kept.push((name, hash));
        }
    }
    kept
}

pub(crate) async fn lock_mods_sync(cluster_id: i64) -> tokio::sync::OwnedMutexGuard<()> {
    static LOCKS: std::sync::Mutex<
        std::collections::BTreeMap<i64, std::sync::Arc<tokio::sync::Mutex<()>>>,
    > = std::sync::Mutex::new(std::collections::BTreeMap::new());

    let lock = {
        let mut locks = LOCKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| std::sync::Arc::strong_count(lock) > 1);
        locks.entry(cluster_id).or_default().clone()
    };
    lock.lock_owned().await
}

pub async fn sync_cluster_mods(state: &LauncherState, cluster_id: i64) -> bool {
    let _mutation = oneclient_content::packages::package_mutation_guard().await;
    let _sync = lock_mods_sync(cluster_id).await;
    if state.games.is_active(cluster_id) {
        return false;
    }
    let Ok(cluster) = state.clusters.get(cluster_id).await else {
        return false;
    };
    let Ok(cluster_dir) = cluster.dir() else {
        return false;
    };

    let in_cluster = launch_uses_cluster_mods(state, &cluster).await;
    if !in_cluster && !cluster.uses_dedicated_dir() {
        return false;
    }
    if in_cluster
        && !cluster.user_created
        && !cluster.is_isolated()
        && !unlinked_mods_cleared(&state.services, cluster_id).await
    {
        return false;
    }

    let synced_folder = if manifest::mods_live_in_cluster(&cluster_dir).await {
        Some(ModsFolder::in_cluster(&cluster_dir))
    } else if !in_cluster
        && manifest::load(&cluster_dir, manifest::MANIFEST_NAME)
            .await
            .is_some_and(|loaded| loaded.cluster_id == cluster_id)
    {
        Some(ModsFolder::in_game_dir(&cluster_dir))
    } else {
        None
    };
    if let Some(folder) = synced_folder {
        return sync_mods_folder(&state.services, &state.bundles, &cluster, &folder, false).await;
    }

    let dir = cluster_dir.join(ContentType::Mod.folder_name());
    let Some(linked) = linked_mods(&cluster, &state.services.content()).await else {
        return false;
    };
    let Some(on_disk) = jars_on_disk(&state.services, &dir, &linked, None).await else {
        return false;
    };
    let added: Vec<&str> = on_disk
        .iter()
        .filter(|jar| {
            !linked
                .iter()
                .any(|link| link.hash == jar.hash || link.cluster_file_name == jar.name)
        })
        .map(|jar| jar.name.as_str())
        .collect();

    let changed = import_added(&state.services, &cluster, &dir, &added, true).await;
    !forget_replaced_builds(&state.services, &cluster)
        .await
        .is_empty()
        || changed
}

async fn launch_uses_cluster_mods(state: &LauncherState, cluster: &Cluster) -> bool {
    let global = state.settings.read().global_game_settings.clone();
    let custom_args = state
        .clusters
        .resolve_settings(&global, cluster)
        .await
        .ok()
        .and_then(|profile| profile.launch_args)
        .unwrap_or_default();
    let loader_version = cluster.mc_loader_version.as_deref().unwrap_or("999.0.0");

    super::fabric::uses_cluster_mods_folder(cluster.mc_loader, Some(loader_version), &custom_args)
}

async fn import_added(
    services: &LauncherServices,
    cluster: &Cluster,
    dir: &Path,
    added: &[&str],
    discard_stale: bool,
) -> bool {
    let mut changed = false;
    for name in added {
        let Some(Ok(_)) = adopt_file(
            services,
            cluster,
            &dir.join(name),
            None,
            ContentType::Mod,
            discard_stale,
        )
        .await
        else {
            continue;
        };
        tracing::info!(file = %name, "registered a mod added by hand");
        changed = true;
    }

    changed
}

async fn mark_removed_by_hand(
    services: &LauncherServices,
    cluster: &Cluster,
    name: &str,
    hash: &str,
) {
    if let Err(err) = artifact_dao::mark_removed_by_hand(&services.db, cluster.id, hash).await {
        tracing::warn!(file = %name, error = %err, "failed to record a mod as removed by hand");
    }
}

async fn forget_replaced_builds(services: &LauncherServices, cluster: &Cluster) -> Vec<String> {
    let flagged = match artifact_dao::list_removed_by_hand(&services.db, cluster.id).await {
        Ok(flagged) => flagged,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list mods removed by hand; keeping their cards");
            return Vec::new();
        }
    };
    if flagged.is_empty() {
        return Vec::new();
    }
    let Some(linked) = linked_mods(cluster, &services.content()).await else {
        return Vec::new();
    };

    let mut ids = HashSet::new();
    for link in linked.iter().filter(|link| link.enabled) {
        if let Some(id) = jar_mod_id(services, &link.hash).await {
            ids.insert(id.id);
        }
    }

    let mut forgotten = Vec::new();
    for hash in flagged {
        let Some(link) = linked.iter().find(|link| link.hash == hash) else {
            continue;
        };
        let Some(id) = jar_mod_id(services, &hash).await else {
            continue;
        };
        if !ids.contains(&id.id) {
            continue;
        }

        match artifact_dao::forget_removed_by_hand(&services.db, cluster.id, &hash).await {
            Ok(true) => {
                tracing::info!(
                    file = %link.cluster_file_name,
                    mod_id = %id.id,
                    "a build removed by hand was replaced by a new one; dropping its card"
                );
                forgotten.push(hash);
            }
            Ok(false) => {}
            Err(err) => tracing::warn!(
                file = %link.cluster_file_name,
                error = %err,
                "failed to drop the card of a replaced build"
            ),
        }
    }

    forgotten
}

fn merge_live_writes(
    mut current: MaterializedManifest,
    previous: &MaterializedManifest,
    fresh: &MaterializedManifest,
) -> MaterializedManifest {
    current
        .entries
        .retain(|entry| !previous.lists(entry) || fresh.lists(entry));

    for entry in &fresh.entries {
        if !previous.lists(entry) && !current.contains(&entry.path) {
            current.entries.push(entry.clone());
        }
    }

    current
}

/// A folder this instance alone keeps its mods in, and the manifest that lists them
struct ModsFolder {
    root: PathBuf,
    manifest_name: &'static str,
}

impl ModsFolder {
    fn in_cluster(cluster_dir: &Path) -> Self {
        Self {
            root: cluster_dir.to_path_buf(),
            manifest_name: manifest::MODS_MANIFEST_NAME,
        }
    }

    /// Loaders that can't be pointed at another folder, like Forge. The manifest covers packs too
    fn in_game_dir(game_dir: &Path) -> Self {
        Self {
            root: game_dir.to_path_buf(),
            manifest_name: manifest::MANIFEST_NAME,
        }
    }

    fn is_in_cluster(&self) -> bool {
        self.manifest_name == manifest::MODS_MANIFEST_NAME
    }
}

async fn sync_mods_folder(
    services: &LauncherServices,
    bundles: &BundlesManager,
    cluster: &Cluster,
    folder: &ModsFolder,
    launching: bool,
) -> bool {
    let root = &folder.root;
    let Some(previous) = manifest::load(root, folder.manifest_name)
        .await
        .filter(|loaded| loaded.cluster_id == cluster.id)
    else {
        return false;
    };
    let dir = root.join(ContentType::Mod.folder_name());
    let ctx = services.content();

    let Some(linked) = linked_mods(cluster, &ctx).await else {
        return false;
    };
    let Some(on_disk) = jars_on_disk(services, &dir, &linked, Some(&previous)).await else {
        return false;
    };
    let mut changed = false;
    let mut unexplained = Vec::new();
    let mut added = Vec::new();
    let mut replaced: Vec<(String, String, String)> = Vec::new();

    for DiskJar { name, hash, .. } in &on_disk {
        let relative = manifest::entry_path(ContentType::Mod.folder_name(), name);
        let materialized = previous
            .entries
            .iter()
            .any(|entry| entry.path == relative && entry.hash == *hash);

        if materialized {
            continue;
        }
        unexplained.push(hash);

        replaced.extend(
            linked
                .iter()
                .filter(|link| {
                    link.enabled && link.cluster_file_name == *name && link.hash != *hash
                })
                .map(|link| (name.clone(), link.hash.clone(), hash.clone())),
        );

        if let Some(link) = linked.iter().find(|link| &link.hash == hash) {
            if link.cluster_file_name != *name
                && !on_disk
                    .iter()
                    .any(|jar| jar.name == link.cluster_file_name && jar.hash == *hash)
            {
                tracing::info!(from = %link.cluster_file_name, to = %name, "mod renamed by hand");
                match artifact_dao::link_cluster_artifact(&services.db, cluster.id, hash, name)
                    .await
                {
                    Ok(_) => changed = true,
                    Err(err) => {
                        tracing::warn!(file = %name, error = %err, "failed to follow a renamed mod")
                    }
                }
            }

            if !link.enabled {
                tracing::info!(file = %name, "mod put back by hand; switching it on");
                match oneclient_content::bundles::set_artifact_enabled_to(
                    cluster.id, hash, true, &ctx,
                )
                .await
                {
                    Ok(_) => changed = true,
                    Err(err) => {
                        tracing::warn!(file = %name, error = %err, "failed to switch a restored mod on")
                    }
                }
            }
            continue;
        }

        added.push(name.as_str());
    }

    changed |= import_added(services, cluster, &dir, &added, false).await;

    let Some(linked) = linked_mods(cluster, &ctx).await else {
        return changed;
    };
    let user_added = unexplained
        .iter()
        .any(|hash| linked.iter().any(|link| link.hash == **hash));

    for (name, old_hash, new_hash) in &replaced {
        if !linked.iter().any(|link| link.hash == *new_hash) {
            continue;
        }
        detach_overwritten_link(services, &dir.join(name), old_hash).await;
        let relative = manifest::entry_path(ContentType::Mod.folder_name(), name);
        forget_manifest_entries(root, folder.manifest_name, &[relative]).await;
        if let Some(DiskJar { name: moved_to, .. }) =
            on_disk.iter().find(|jar| jar.hash == *old_hash)
        {
            // Writing over a linked jar damages the cached copy, and this may be the only good one left
            if let Err(err) = cache_local_file(&dir.join(moved_to), ContentType::Mod, &ctx).await {
                tracing::warn!(file = %moved_to, error = %err, "failed to cache a renamed mod");
            }
            continue;
        }
        tracing::info!(file = %name, "mod replaced by hand; switching the old copy off");
        match PackageStore::set_artifact_enabled_to(cluster.id, old_hash, false, &ctx).await {
            Ok(_) => {
                changed = true;
                mark_removed_by_hand(services, cluster, name, old_hash).await;
            }
            Err(err) => {
                tracing::warn!(file = %name, error = %err, "failed to switch the replaced mod off")
            }
        }
    }

    let HandRemoved {
        mut removed,
        mut renamed,
        mut vanished,
    } = {
        let _guard = manifest::lock().await;
        match manifest::load(root, folder.manifest_name).await {
            Some(fresh) => {
                let mut live = live_mod_entries(&previous, &linked);
                live.entries.retain(|entry| fresh.lists(entry));
                hand_removed_or_renamed(&dir, ContentType::Mod, Some(&live), user_added).await
            }
            None => Default::default(),
        }
    };
    let earlier = MaterializedManifest::new(cluster.id, previous.vanished.clone());
    let names = file_names(&dir).await;
    for entry in live_mod_entries(&earlier, &linked).entries {
        let Some((_, name)) = entry.path.split_once('/') else {
            continue;
        };
        if let Some(names) = &names
            && still_in_folder(&dir, names, name, &entry.hash).await
        {
            continue;
        }
        if hash_matches(&dir.join(format!("{name}.disabled")), &entry.hash).await {
            renamed.push((name.to_owned(), entry.hash));
        } else if user_added && names.is_some() {
            removed.push((name.to_owned(), entry.hash));
        } else {
            vanished.push(entry);
        }
    }
    let removed = spare_hidden_libraries(services, bundles, cluster, &dir, removed).await;
    let off: Vec<(String, String)> = removed.iter().chain(&renamed).cloned().collect();
    forget_removed_entries(root, folder.manifest_name, ContentType::Mod, &off).await;
    let disabled = disable_removed(services, cluster, ContentType::Mod, off).await;
    changed |= !disabled.is_empty();
    for (name, hash) in &removed {
        if disabled.contains(name) {
            mark_removed_by_hand(services, cluster, name, hash).await;
        }
    }
    let forgotten = forget_replaced_builds(services, cluster).await;
    changed |= !forgotten.is_empty();
    let parked: Vec<ManifestEntry> = renamed
        .into_iter()
        .filter(|(name, _)| folder.is_in_cluster() && disabled.contains(name))
        .map(|(name, hash)| ManifestEntry {
            path: manifest::entry_path(ContentType::Mod.folder_name(), &format!("{name}.disabled")),
            hash,
            stamp: None,
        })
        .collect();
    let gone: Vec<String> = removed
        .into_iter()
        .filter(|(name, hash)| disabled.contains(name) && !forgotten.contains(hash))
        .map(|(name, _)| name)
        .collect();
    if !gone.is_empty() {
        let (title, body) = removal_notice(&gone, cluster.shares_content(ContentType::Mod));
        services.events.notify(title).body(body).send();
    }

    let Some(linked) = linked_mods(cluster, &ctx).await else {
        return changed;
    };
    let mut current = next_mods_manifest(&previous, on_disk, &linked);
    if !launching {
        current.vanished = vanished;
    }
    for entry in parked {
        if !current.contains(&entry.path) {
            current.entries.push(entry);
        }
    }
    let mods_prefix = format!("{}/", ContentType::Mod.folder_name());
    for entry in &previous.entries {
        if !entry.path.starts_with(&mods_prefix) {
            current.entries.push(entry.clone());
            continue;
        }
        let path = root.join(&entry.path);
        let kept = if !has_content_extension(ContentType::Mod, &entry.path) {
            let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
            let linked_hash = cache_link_hash(services, &path, name, &linked).await;
            linked_hash.as_ref() == Some(&entry.hash) || still_parked(&path, &entry.hash).await
        } else {
            polyio::symlink_metadata(&path).await.is_ok()
                && !polyio::try_exists(&path).await.unwrap_or(true)
        };
        if kept && !current.contains(&entry.path) {
            current.entries.push(entry.clone());
        }
    }
    {
        let _guard = manifest::lock().await;
        let current = match manifest::load(root, folder.manifest_name).await {
            Some(fresh) => merge_live_writes(current, &previous, &fresh),
            None => current,
        };
        manifest::save(root, folder.manifest_name, &current).await;
    }

    changed
}

fn next_mods_manifest(
    previous: &MaterializedManifest,
    on_disk: Vec<DiskJar>,
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
) -> MaterializedManifest {
    let on_disk = MaterializedManifest::new(
        previous.cluster_id,
        on_disk
            .into_iter()
            .map(|jar| ManifestEntry {
                path: manifest::entry_path(ContentType::Mod.folder_name(), &jar.name),
                hash: jar.hash,
                stamp: jar.stamp,
            })
            .collect(),
    );
    let live = live_mod_entries(&on_disk, linked);

    let entries = on_disk
        .entries
        .into_iter()
        .filter(|entry| live.lists(entry) || previous.lists(entry))
        .collect();

    MaterializedManifest::new(previous.cluster_id, entries)
}

async fn linked_mods(
    cluster: &Cluster,
    ctx: &oneclient_content::ContentCtx,
) -> Option<Vec<oneclient_content::packages::LinkedArtifactInfo>> {
    match PackageStore::list_linked_artifacts(cluster.id, ctx).await {
        Ok(linked) => Some(
            linked
                .into_iter()
                .filter(|link| link.content_type == ContentType::Mod)
                .collect(),
        ),
        Err(err) => {
            tracing::warn!(error = %err, "cannot list links; leaving the mods folder alone");
            None
        }
    }
}

struct DiskJar {
    name: String,
    hash: String,
    stamp: Option<FileStamp>,
}

async fn jars_on_disk(
    services: &LauncherServices,
    dir: &Path,
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
    previous: Option<&MaterializedManifest>,
) -> Option<Vec<DiskJar>> {
    let mut entries = match polyio::read_dir(dir).await {
        Ok(entries) => entries,
        Err(err) => {
            tracing::warn!(dir = %dir.display(), error = %err, "cannot read the mods folder");
            return None;
        }
    };

    let mut out = Vec::new();
    loop {
        let entry = match entries.next_entry().await {
            Ok(Some(entry)) => entry,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(dir = %dir.display(), error = %err, "cannot list the mods folder");
                return None;
            }
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') || !has_content_extension(ContentType::Mod, &name) {
            continue;
        }

        if let Some(hash) = cache_link_hash(services, &path, &name, linked).await {
            out.push(DiskJar {
                name,
                hash,
                stamp: None,
            });
            continue;
        }

        let mut stamp = None;
        let hash = match polyio::stat(&path).await {
            Ok(meta) if !meta.is_file() || meta.len() == 0 => continue,
            Ok(meta) => {
                stamp = FileStamp::of(&meta);
                match stamped_hash(previous, &name, stamp) {
                    Some(hash) => Ok(hash),
                    None => polyio::sha1_file(&path).await,
                }
            }
            Err(err) => Err(err),
        };
        let hash = match hash {
            Ok(hash) => polyio::normalize_hash(&hash),
            Err(_) if !polyio::try_exists(&path).await.unwrap_or(true) => continue,
            Err(err) => {
                tracing::warn!(file = %name, error = %err, "cannot read a jar in the mods folder");
                return None;
            }
        };

        if !linked.iter().any(|link| link.hash == hash)
            && let Err(err) = polyio::read_zip_file_entries(&path, |_| false).await
        {
            tracing::debug!(file = %name, error = %err, "not a whole jar yet; leaving it for a later pass");
            continue;
        }
        out.push(DiskJar { name, hash, stamp });
    }

    Some(out)
}

fn stamped_hash(
    previous: Option<&MaterializedManifest>,
    name: &str,
    stamp: Option<FileStamp>,
) -> Option<String> {
    let stamp = stamp?;
    let relative = manifest::entry_path(ContentType::Mod.folder_name(), name);
    previous?
        .entries
        .iter()
        .find(|entry| entry.path == relative && entry.stamp == Some(stamp))
        .map(|entry| entry.hash.clone())
}

async fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = polyio::symlink_metadata(path).await.ok()?;
    meta.is_file().then(|| FileStamp::of(&meta)).flatten()
}

async fn cache_link_hash(
    services: &LauncherServices,
    path: &Path,
    name: &str,
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
) -> Option<String> {
    // A hard link (Windows) keeps its file id when it is overwritten in place, so it is hashed instead
    let target = polyio::read_link(path).await.ok()?;

    for link in linked.iter().filter(|link| link.cluster_file_name == name) {
        let Some(artifact) = artifact_dao::get_artifact_by_hash(&services.db, &link.hash)
            .await
            .ok()
            .flatten()
        else {
            continue;
        };
        if artifact_absolute_path(&artifact.path).is_ok_and(|cached| cached == target) {
            return cache_intact(&target, &link.hash, artifact.size_bytes, false)
                .await
                .then(|| link.hash.clone());
        }
    }

    None
}

async fn detach_overwritten_link(services: &LauncherServices, path: &Path, old_hash: &str) -> bool {
    let cached = artifact_dao::get_artifact_by_hash(&services.db, old_hash)
        .await
        .ok()
        .flatten()
        .and_then(|artifact| artifact_absolute_path(&artifact.path).ok());
    let Ok(target) = polyio::read_link(path).await else {
        if let Some(cached) = cached
            && cached.is_file()
            && polyio::sha1_file(&cached)
                .await
                .is_ok_and(|disk| polyio::normalize_hash(&disk) != old_hash)
            && let Err(err) = polyio::remove_file(&cached).await
        {
            tracing::warn!(file = %path.display(), error = %err, "failed to drop an overwritten mod from the cache");
        }
        return false;
    };
    if cached.as_deref() != Some(target.as_path()) {
        return false;
    }

    if let Err(err) = move_entry(&target, path).await {
        tracing::warn!(file = %path.display(), error = %err, "failed to move a replaced mod out of the cache");
    }
    true
}

async fn forget_manifest_entries(root: &Path, manifest_name: &str, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let _guard = manifest::lock().await;
    if let Some(mut loaded) = manifest::load(root, manifest_name).await {
        loaded.entries.retain(|entry| !paths.contains(&entry.path));
        manifest::save(root, manifest_name, &loaded).await;
    }
}

/// Switching content off deletes the file its manifest entry names, and that can
/// be the user's own file when the two names differ only by case
async fn forget_removed_entries(
    root: &Path,
    manifest_name: &str,
    content_type: ContentType,
    removed: &[(String, String)],
) {
    let paths: Vec<String> = removed
        .iter()
        .map(|(name, _)| manifest::entry_path(content_type.folder_name(), name))
        .collect();
    forget_manifest_entries(root, manifest_name, &paths).await;
}

fn live_mod_entries(
    previous: &MaterializedManifest,
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
) -> MaterializedManifest {
    let live: HashSet<(String, &str)> = linked
        .iter()
        .filter(|link| link.content_type == ContentType::Mod && link.enabled)
        .map(|link| {
            (
                manifest::entry_path(ContentType::Mod.folder_name(), &link.cluster_file_name),
                link.hash.as_str(),
            )
        })
        .collect();

    let entries = previous
        .entries
        .iter()
        .filter(|entry| live.contains(&(entry.path.clone(), entry.hash.as_str())))
        .cloned()
        .collect();

    MaterializedManifest::new(previous.cluster_id, entries)
}

// switches a globally installed artifact off for every cluster that has it
async fn disable_globally(
    cluster: &Cluster,
    hash: &str,
    ctx: &oneclient_content::ContentCtx,
) -> LauncherResult<()> {
    let sharing = oneclient_content::packages::store::sharing_cluster_ids(
        &ctx.db,
        cluster.shared_group().as_deref(),
    )
    .await?;
    artifact_dao::set_enabled_for_hash(&ctx.db, hash, 0, &sharing).await?;
    oneclient_content::bundles::on_user_disable_artifact(cluster.id, hash, ctx).await?;
    Ok(())
}

// at most three names
fn removal_summary(disabled: &[String]) -> String {
    const SHOWN: usize = 3;

    let names = disabled
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");

    match disabled.len().saturating_sub(SHOWN) {
        0 => names,
        rest => format!("{names} and {rest} more"),
    }
}

fn removal_notice(disabled: &[String], shared: bool) -> (&'static str, String) {
    let names = removal_summary(disabled);
    let where_from = if shared {
        "your shared folder"
    } else {
        "this instance"
    };
    let scope = if shared { " on every cluster" } else { "" };

    if disabled.len() == 1 {
        return (
            "Content disabled",
            format!(
                "{names} is gone from {where_from}, so it has been switched off{scope}. Turn it back on in OneClient to restore it."
            ),
        );
    }

    (
        "Content disabled",
        format!(
            "{names} are gone from {where_from}, so they have been switched off{scope}. Turn them back on in OneClient to restore them."
        ),
    )
}

fn unrestored_notice(unrestored: &[String]) -> (&'static str, String) {
    let names = removal_summary(unrestored);

    if unrestored.len() == 1 {
        return (
            "Missing from the game",
            format!(
                "{names} could not be downloaded again, so the game starts without it. \
                Reinstall it in OneClient once you are back online."
            ),
        );
    }

    (
        "Missing from the game",
        format!(
            "{names} could not be downloaded again, so the game starts without them. \
            Reinstall them in OneClient once you are back online."
        ),
    )
}

fn damaged_notice(damaged: &[String]) -> (&'static str, String) {
    let names = removal_summary(damaged);
    let (is, it) = if damaged.len() == 1 {
        ("is", "it")
    } else {
        ("are", "them")
    };

    (
        "Damaged files",
        format!(
            "{names} {is} damaged and could not be downloaded again, so the game will likely fail to start. \
            Connect to the internet and launch again to repair {it}."
        ),
    )
}

// puts a cluster back on the old layout after its loader stopped supporting `fabric.modsFolder` (a downgrade or a switch away from Fabric 0.15.0)
async fn unwind_cluster_mods(cluster: &Cluster, cluster_dir: &Path) {
    remove_mods_link(&cluster.folder_name).await;

    let Some(previous) = manifest::load(cluster_dir, manifest::MODS_MANIFEST_NAME).await else {
        return;
    };

    tracing::info!(
        cluster_id = cluster.id,
        "loader cannot be redirected; returning mods to the game directory"
    );

    prune_previous(cluster_dir, Some(&previous), &HashSet::new()).await;
    manifest::clear(cluster_dir, manifest::MODS_MANIFEST_NAME).await;
}

#[tracing::instrument(skip(services, cluster), fields(cluster_id = cluster.id), level = "debug")]
pub async fn dematerialize_content(
    services: &LauncherServices,
    cluster: &Cluster,
    game_dir: &Path,
) -> LauncherResult<()> {
    // Runs first so anything dropped in during the session is a tracked artifact
    // by now and gets dropped rather than stashed as a loose file
    // It loads the manifest itself so the lock comes after it
    import_manual_content(services, cluster, game_dir).await;

    let _manifest = manifest::lock().await;
    let cluster_dir = cluster.dir()?;
    let current = manifest::load(game_dir, manifest::MANIFEST_NAME).await;
    let linked = PackageStore::list_linked_artifacts(cluster.id, &services.content())
        .await
        .unwrap_or_default();

    let mods_in_cluster = manifest::mods_live_in_cluster(&cluster_dir).await;

    for content_type in swap_types(mods_in_cluster) {
        let dir = game_dir.join(content_type.folder_name());
        let stash = cluster_dir.join(content_type.folder_name());
        polyio::create_dir_all(&dir).await.ok();

        let ours = ours_in_folder(*content_type, &linked, current.as_ref());
        stash_content_files(&dir, &stash, *content_type, &ours).await;
        sweep_staging_files(&dir).await;
        ensure_note(&dir, *content_type).await;
    }

    manifest::clear(game_dir, manifest::MANIFEST_NAME).await;
    Ok(())
}

async fn desired_linked(
    services: &LauncherServices,
    cluster: &Cluster,
    unrestored: &mut Vec<Unrestored>,
    damaged: &mut Vec<String>,
    wanted: &[ContentType],
    parked_in: Option<&Path>,
) -> LauncherResult<Vec<Desired>> {
    let (linked, disabled): (Vec<_>, Vec<_>) =
        PackageStore::list_linked_artifacts(cluster.id, &services.content())
            .await?
            .into_iter()
            .partition(|link| link.enabled);
    let live_projects: HashSet<String> = linked
        .iter()
        .filter(|link| link.content_type == ContentType::Mod)
        .filter_map(|link| link.project_id.clone())
        .collect();
    let mut desired = Vec::with_capacity(linked.len());

    for link in linked {
        if !wanted.contains(&link.content_type) {
            continue;
        }

        let Some(artifact) = artifact_dao::get_artifact_by_hash(&services.db, &link.hash).await?
        else {
            continue;
        };

        let Some(src) = cached_file(
            services,
            &link.hash,
            &artifact.path,
            artifact.size_bytes,
            &link.cluster_file_name,
            damaged,
        )
        .await
        else {
            unrestored.push(Unrestored {
                content_type: link.content_type,
                file_name: link.cluster_file_name,
                hash: link.hash,
            });
            continue;
        };

        desired.push(Desired {
            content_type: link.content_type,
            file_name: link.cluster_file_name,
            hash: link.hash,
            src,
        });
    }

    let mut desired = skip_shadowed_bundle_mods(services, cluster, desired).await;
    if let Some(mods_dir) = parked_in
        && wanted.contains(&ContentType::Mod)
    {
        let sharing = if cluster.shares_content(ContentType::Mod) {
            oneclient_content::packages::store::sharing_cluster_ids(
                &services.db,
                cluster.shared_group().as_deref(),
            )
            .await?
        } else {
            vec![cluster.id]
        };
        let removed_by_hand: HashSet<String> =
            artifact_dao::removed_by_hand_in(&services.db, &sharing)
                .await?
                .into_iter()
                .collect();
        let disabled = disabled
            .into_iter()
            .filter(|link| !removed_by_hand.contains(&link.hash))
            .collect();
        let parked = parked_mods(services, mods_dir, disabled, live_projects, &desired).await?;
        desired.extend(parked);
    }
    Ok(desired)
}

async fn parked_mods(
    services: &LauncherServices,
    mods_dir: &Path,
    disabled: Vec<oneclient_content::packages::LinkedArtifactInfo>,
    mut projects: HashSet<String>,
    live: &[Desired],
) -> LauncherResult<Vec<Desired>> {
    let live = live
        .iter()
        .filter(|item| item.content_type == ContentType::Mod);
    let mut names: HashSet<String> = live.clone().map(|item| item.file_name.clone()).collect();
    let mut ids: HashSet<String> =
        futures_util::future::join_all(live.map(|item| cached_mod_id(&item.hash, &item.src)))
            .await
            .into_iter()
            .flatten()
            .map(|id| id.id)
            .collect();
    let mut parked = Vec::new();

    for link in disabled {
        if link.content_type != ContentType::Mod
            || names.contains(&link.cluster_file_name)
            || link
                .project_id
                .as_ref()
                .is_some_and(|project| projects.contains(project))
        {
            continue;
        }
        let Some(artifact) = artifact_dao::get_artifact_by_hash(&services.db, &link.hash).await?
        else {
            continue;
        };
        let Ok(src) = artifact_absolute_path(&artifact.path) else {
            continue;
        };
        let file_name = format!("{}.disabled", link.cluster_file_name);
        if !cache_intact(&src, &link.hash, artifact.size_bytes, true).await
            || !ours_or_free(&mods_dir.join(&file_name), &src, &link.hash).await
        {
            continue;
        }
        let id = cached_mod_id(&link.hash, &src).await.map(|id| id.id);
        if id.as_ref().is_some_and(|id| ids.contains(id)) {
            continue;
        }

        names.insert(link.cluster_file_name.clone());
        projects.extend(link.project_id);
        ids.extend(id);
        parked.push(Desired {
            content_type: ContentType::Mod,
            file_name,
            hash: link.hash,
            src,
        });
    }

    Ok(parked)
}

async fn still_parked(path: &Path, hash: &str) -> bool {
    hash_matches(path, hash).await
        || (polyio::read_link(path).await.is_ok()
            && !polyio::try_exists(path).await.unwrap_or(true))
}

async fn hash_matches(path: &Path, hash: &str) -> bool {
    polyio::sha1_file(path)
        .await
        .is_ok_and(|disk| polyio::normalize_hash(&disk) == hash)
}

async fn ours_or_free(dest: &Path, src: &Path, hash: &str) -> bool {
    if polyio::read_link(dest)
        .await
        .is_ok_and(|target| target == src)
    {
        return true;
    }
    match polyio::sha1_file(dest).await {
        Ok(disk) => polyio::normalize_hash(&disk) == hash,
        Err(_) => polyio::symlink_metadata(dest).await.is_err(),
    }
}

async fn skip_shadowed_bundle_mods(
    services: &LauncherServices,
    cluster: &Cluster,
    mut desired: Vec<Desired>,
) -> Vec<Desired> {
    let mods: Vec<(String, PathBuf)> = desired
        .iter()
        .filter(|item| item.content_type == ContentType::Mod)
        .map(|item| (item.hash.clone(), item.src.clone()))
        .collect();
    let shadowed = shadowed_bundle_hashes(
        &bundle_hashes(services, cluster.id).await,
        matches!(cluster.mc_loader, GameLoader::Fabric | GameLoader::Ornithe),
        &mods,
    )
    .await
    .shadowed;
    if shadowed.is_empty() {
        return desired;
    }

    static SAID: std::sync::Mutex<std::collections::BTreeSet<(i64, String)>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());

    let mut newly_skipped = Vec::new();
    if let Ok(cluster_dir) = cluster.dir() {
        let in_cluster = manifest::mods_live_in_cluster(&cluster_dir).await;
        for item in desired.iter().filter(|item| shadowed.contains(&item.hash)) {
            let newly = if in_cluster {
                polyio::symlink_metadata(cluster_dir.join(item.relative_path()))
                    .await
                    .is_ok()
            } else {
                SAID.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert((cluster.id, item.hash.clone()))
            };
            if newly {
                newly_skipped.push(item.file_name.clone());
            }
        }
    }
    if !newly_skipped.is_empty() {
        services
            .events
            .notify("Bundle mod skipped")
            .body(format!(
                "Your own copy of {} is used instead of the bundle's. Remove yours to get the bundle's back.",
                removal_summary(&newly_skipped)
            ))
            .send();
    }

    desired.retain(|item| {
        let skip = shadowed.contains(&item.hash);
        if skip {
            tracing::info!(
                cluster_id = cluster.id,
                file = %item.file_name,
                "skipping a bundle mod the user added their own copy of"
            );
        }
        !skip
    });

    desired
}

pub(crate) struct LinkedMod {
    pub hash: String,
    pub enabled: bool,
    pub name: Option<String>,
    pub version: Option<String>,
}

pub(crate) async fn cluster_mods(services: &LauncherServices, cluster_id: i64) -> Vec<LinkedMod> {
    let Ok(linked) = PackageStore::list_linked_artifacts(cluster_id, &services.content()).await
    else {
        return Vec::new();
    };

    linked
        .into_iter()
        .filter(|link| link.content_type == ContentType::Mod)
        .map(|link| LinkedMod {
            hash: link.hash,
            enabled: link.enabled,
            name: link.display_name,
            version: link.display_version,
        })
        .collect()
}

async fn mod_jar_path(services: &LauncherServices, hash: &str) -> Option<PathBuf> {
    let artifact = artifact_dao::get_artifact_by_hash(&services.db, hash)
        .await
        .ok()
        .flatten()?;

    artifact_absolute_path(&artifact.path).ok()
}

pub(crate) async fn jar_mod_id(services: &LauncherServices, hash: &str) -> Option<JarModId> {
    cached_mod_id(hash, &mod_jar_path(services, hash).await?).await
}

pub(crate) async fn jar_bundled_mod_ids(services: &LauncherServices, hash: &str) -> Vec<JarModId> {
    static BUNDLED: std::sync::Mutex<std::collections::BTreeMap<String, Vec<JarModId>>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());

    if let Some(ids) = BUNDLED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(hash)
    {
        return ids.clone();
    }

    let Some(jar) = mod_jar_path(services, hash).await else {
        return Vec::new();
    };

    let ids = oneclient_content::packages::read_jar_bundled_mod_ids(&jar).await;
    if polyio::try_exists(&jar).await.unwrap_or(false) {
        BUNDLED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(hash.to_owned(), ids.clone());
    }
    ids
}

pub async fn shadowed_bundle_mods(state: &LauncherState, cluster_id: i64) -> DuplicateMods {
    let services = &state.services;
    let Ok(linked) = PackageStore::list_linked_artifacts(cluster_id, &services.content()).await
    else {
        return DuplicateMods::default();
    };
    // Without bundle mods there is nothing to compare, so don't look up every jar first
    let bundled = bundle_hashes(services, cluster_id).await;
    if bundled.is_empty() {
        return DuplicateMods::default();
    }

    let mut mods = Vec::new();
    for link in linked
        .iter()
        .filter(|link| link.content_type == ContentType::Mod && link.enabled)
    {
        if let Ok(Some(artifact)) =
            artifact_dao::get_artifact_by_hash(&services.db, &link.hash).await
            && let Ok(path) = artifact_absolute_path(&artifact.path)
        {
            mods.push((link.hash.clone(), path));
        }
    }

    let loader_picks_newer = cluster_dao::get_by_id(&services.db, cluster_id)
        .await
        .ok()
        .flatten()
        .and_then(|row| GameLoader::from_repr(row.mc_loader as u8))
        .is_some_and(|loader| matches!(loader, GameLoader::Fabric | GameLoader::Ornithe));

    shadowed_bundle_hashes(&bundled, loader_picks_newer, &mods).await
}

async fn bundle_hashes(services: &LauncherServices, cluster_id: i64) -> HashSet<String> {
    match bundle_dao::list_bundle_tracked(&services.db, cluster_id).await {
        Ok(rows) => rows.into_iter().map(|row| row.hash).collect(),
        Err(err) => {
            tracing::warn!(error = %err, "cannot list bundle mods; not checking for duplicates");
            HashSet::new()
        }
    }
}

async fn shadowed_bundle_hashes(
    bundled: &HashSet<String>,
    loader_picks_newer: bool,
    mods: &[(String, PathBuf)],
) -> DuplicateMods {
    if bundled.is_empty() {
        return DuplicateMods::default();
    }

    let mut copies = Vec::new();
    for bundle_pass in [false, true] {
        let pass = mods
            .iter()
            .filter(|(hash, _)| bundled.contains(hash) == bundle_pass);
        copies.extend(
            futures_util::future::join_all(pass.map(async |(hash, jar)| ModCopy {
                hash: hash.clone(),
                bundled: bundle_pass,
                mod_id: cached_mod_id(hash, jar).await,
            }))
            .await,
        );

        if !bundle_pass && copies.iter().all(|copy| copy.mod_id.is_none()) {
            return DuplicateMods::default();
        }
    }

    shadowed_bundle_copies(&copies, loader_picks_newer)
}

async fn cached_mod_id(hash: &str, jar: &Path) -> Option<JarModId> {
    static IDS: std::sync::Mutex<std::collections::BTreeMap<String, Option<JarModId>>> =
        std::sync::Mutex::new(std::collections::BTreeMap::new());

    if let Some(id) = IDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(hash)
    {
        return id.clone();
    }

    static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);
    let id = {
        let _permit = READS.acquire().await;
        oneclient_content::packages::local_manifest::read_jar_mod_id(jar).await
    };
    if id.is_some() || polyio::try_exists(jar).await.unwrap_or(false) {
        IDS.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(hash.to_owned(), id.clone());
    }
    id
}

struct ModCopy {
    hash: String,
    bundled: bool,
    mod_id: Option<JarModId>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DuplicateMods {
    pub shadowed: HashSet<String>,
    pub outranked: HashSet<String>,
    /// Hash of the copy the loader uses, to the copies it ignores
    pub copies: HashMap<String, Vec<String>>,
}

fn shadowed_bundle_copies(mods: &[ModCopy], loader_picks_newer: bool) -> DuplicateMods {
    let mut duplicates = DuplicateMods::default();

    for copy in mods.iter().filter(|copy| copy.bundled) {
        let Some(bundle) = &copy.mod_id else {
            continue;
        };
        let users: Vec<(&str, &JarModId)> = mods
            .iter()
            .filter(|copy| !copy.bundled)
            .filter_map(|copy| Some((copy.hash.as_str(), copy.mod_id.as_ref()?)))
            .filter(|(_, user)| user.id == bundle.id)
            .collect();
        if users.is_empty() {
            continue;
        }

        let user_hashes = users.iter().map(|(hash, _)| (*hash).to_owned());
        if loader_picks_newer && users.iter().all(|(_, user)| is_older(user, bundle)) {
            duplicates.outranked.extend(user_hashes.clone());
            duplicates
                .copies
                .entry(copy.hash.clone())
                .or_default()
                .extend(user_hashes);
        } else {
            duplicates.shadowed.insert(copy.hash.clone());
            let mut user_hashes = user_hashes;
            let used = user_hashes.next().unwrap_or_default();
            let ignored = duplicates.copies.entry(used).or_default();
            ignored.push(copy.hash.clone());
            ignored.extend(user_hashes);
        }
    }

    duplicates
}

fn is_older(user: &JarModId, bundle: &JarModId) -> bool {
    match (&user.version, &bundle.version) {
        (Some(user), Some(bundle)) => fabric_version::compare(user, bundle).is_lt(),
        _ => false,
    }
}

async fn cached_file(
    services: &LauncherServices,
    hash: &str,
    stored_path: &str,
    size_bytes: Option<i64>,
    file_name: &str,
    damaged: &mut Vec<String>,
) -> Option<PathBuf> {
    let src = artifact_absolute_path(stored_path).ok()?;
    if cache_intact(&src, hash, size_bytes, true).await {
        return Some(src);
    }

    if oneclient_net::status::current().online
        && let Some(restored) = restored_file(services, hash).await
    {
        return Some(restored);
    }

    let fallback = cache_intact(&src, hash, size_bytes, false)
        .await
        .then_some(src)?;
    damaged.push(file_name.to_string());
    Some(fallback)
}

async fn restored_file(services: &LauncherServices, hash: &str) -> Option<PathBuf> {
    let release = artifact_dao::get_release_by_hash(&services.db, hash)
        .await
        .ok()
        .flatten()?;
    let provider = ProviderId::from_repr(release.provider as u8)?;

    tracing::info!(
        hash,
        "cached package file is missing or damaged; fetching it again"
    );

    let restored = PackageStore::resolve_or_download(
        provider,
        &release.project_id,
        &release.version_id,
        None,
        None,
        &services.content(),
    )
    .await
    .inspect_err(|err| tracing::warn!(hash, error = %err, "could not restore a cached package"))
    .ok()
    .filter(|artifact| artifact.hash == hash)?;

    let path = artifact_absolute_path(&restored.path).ok()?;
    polyio::try_exists(&path)
        .await
        .unwrap_or(false)
        .then_some(path)
}

async fn cache_intact(
    src: &Path,
    hash: &str,
    size_bytes: Option<i64>,
    check_zip_end: bool,
) -> bool {
    let Ok(meta) = polyio::stat(src).await else {
        return false;
    };

    let len = meta.len();
    let suspect = len == 0
        || size_bytes.is_some_and(|expected| expected as u64 != len)
        || (check_zip_end && is_archive(src) && !polyio::has_zip_end(src).await);
    if !suspect {
        return true;
    }

    let intact = hash_matches(src, hash).await;
    if !intact {
        tracing::warn!(
            hash,
            file = %src.display(),
            size = len,
            expected = ?size_bytes,
            "cached package file is damaged; treating it as missing"
        );
    }

    intact
}

fn is_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jar") || ext.eq_ignore_ascii_case("zip"))
}

async fn held_in_place(
    unrestored: &[Unrestored],
    cluster_dir: &Path,
    game_dir: &Path,
    mods_in_cluster: bool,
) -> (Vec<ManifestEntry>, Vec<ManifestEntry>) {
    let mut mods = Vec::new();
    let mut rest = Vec::new();

    for item in unrestored {
        let in_cluster = mods_in_cluster && item.content_type == ContentType::Mod;
        let root = if in_cluster { cluster_dir } else { game_dir };
        let path = item.relative_path();

        if !polyio::symlink_metadata(root.join(&path))
            .await
            .is_ok_and(|meta| meta.file_type().is_file())
        {
            continue;
        }

        tracing::info!(
            file = %item.file_name,
            "keeping the instance's own copy of content the cache could not restore"
        );
        let entry = ManifestEntry {
            path,
            hash: item.hash.clone(),
            stamp: None,
        };
        if in_cluster {
            mods.push(entry);
        } else {
            rest.push(entry);
        }
    }

    (mods, rest)
}

#[derive(Debug, Default)]
struct FailedMods {
    copied: Vec<String>,
    linked: Vec<String>,
}

/// The game would start without these mods.
/// Called before the cleanup and manifest save, so the previous file stays and
/// the previous manifest still describes it
fn mods_placed(failed: &FailedMods) -> LauncherResult<()> {
    if !failed.copied.is_empty() {
        return Err(GameError::ModCopyFailed(removal_summary(&failed.copied)).into());
    }
    if !failed.linked.is_empty() {
        return Err(GameError::ModLinkFailed(removal_summary(&failed.linked)).into());
    }
    Ok(())
}

/// Enabled mods that couldn't be placed are added to `failed`
async fn link_desired(
    root: &Path,
    desired: &[Desired],
    copy_mod_files: bool,
    failed: &mut FailedMods,
) -> Vec<ManifestEntry> {
    let mut entries = Vec::with_capacity(desired.len());

    for item in desired {
        let dest = root
            .join(item.content_type.folder_name())
            .join(&item.file_name);

        let copy = copy_mod_files
            && item.content_type == ContentType::Mod
            && !item.file_name.ends_with(".disabled");
        let placed = if copy && copy_in_place(item, &dest).await {
            Ok(())
        } else {
            materialize_file(&item.src, &dest, copy).await
        };

        let err = match placed {
            Ok(()) => {
                entries.push(ManifestEntry {
                    path: item.relative_path(),
                    hash: item.hash.clone(),
                    stamp: file_stamp(&dest).await,
                });
                continue;
            }
            Err(err) => err,
        };
        tracing::warn!(
            file = %item.file_name,
            error = %err,
            "failed to materialize content into the game directory"
        );

        if copy {
            failed.copied.push(item.file_name.clone());
            continue;
        }
        let identical = polyio::sha1_file(&dest)
            .await
            .is_ok_and(|disk| polyio::normalize_hash(&disk) == polyio::normalize_hash(&item.hash));
        if identical {
            entries.push(ManifestEntry {
                path: item.relative_path(),
                hash: item.hash.clone(),
                stamp: file_stamp(&dest).await,
            });
        } else if item.content_type == ContentType::Mod && !item.file_name.ends_with(".disabled") {
            failed.linked.push(item.file_name.clone());
        }
    }

    entries
}

/// A copy the last launch made is kept instead of rewriting every mod on every
/// launch. A hard link into the cache (Windows) doesn't count as a copy
async fn copy_in_place(item: &Desired, dest: &Path) -> bool {
    let (Ok(placed), Ok(cached)) = (
        polyio::symlink_metadata(dest).await,
        polyio::stat(&item.src).await,
    ) else {
        return false;
    };
    if !placed.is_file() || placed.len() != cached.len() {
        return false;
    }

    let same_file = matches!(
        (polyio::file_id(dest).await, polyio::file_id(&item.src).await),
        (Ok(placed), Ok(cached)) if placed == cached
    );
    !same_file && hash_matches(dest, &polyio::normalize_hash(&item.hash)).await
}

#[tracing::instrument(skip(services, cluster), fields(cluster_id = cluster.id), level = "debug")]
async fn clear_unlinked_mods_once(services: &LauncherServices, cluster: &Cluster, mods_dir: &Path) {
    let id = oneclient_cluster::unlinked_mods_repair_id(cluster.id);
    match migration_dao::is_applied(&services.db, &id).await {
        Ok(true) => return,
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(error = %err, "cannot read the repair log; leaving the mods folder alone");
            return;
        }
    }

    let linked = match PackageStore::list_linked_artifacts(cluster.id, &services.content()).await {
        Ok(linked) => linked,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list links; leaving the mods folder alone");
            return;
        }
    };

    let ours = names_linked_here(&linked, ContentType::Mod);
    let Ok(mut entries) = polyio::read_dir(mods_dir).await else {
        mark_repair_applied(services, &id).await;
        return;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with('.')
            || is_note(name)
            || !has_content_extension(ContentType::Mod, name)
            || ours.contains(name)
        {
            continue;
        }

        tracing::info!(file = name, "clearing a mod this cluster never linked");
        if let Err(err) = remove_entry(&path).await {
            tracing::warn!(file = name, error = %err, "failed to clear an unlinked mod");
        }
    }

    mark_repair_applied(services, &id).await;
}

async fn unlinked_mods_cleared(services: &LauncherServices, cluster_id: i64) -> bool {
    let id = oneclient_cluster::unlinked_mods_repair_id(cluster_id);
    migration_dao::is_applied(&services.db, &id)
        .await
        .unwrap_or(false)
}

async fn mark_repair_applied(services: &LauncherServices, id: &str) {
    if let Err(err) = migration_dao::mark_applied(&services.db, id).await {
        tracing::warn!(repair = id, error = %err, "failed to record a one-time repair");
    }
}

async fn drop_unmaterialized(
    dir: &Path,
    content_type: ContentType,
    entries: &[ManifestEntry],
    spared: &HashSet<String>,
) {
    let kept: HashSet<&str> = entries
        .iter()
        .filter_map(|entry| entry.path.rsplit('/').next())
        .collect();

    let Ok(mut read) = polyio::read_dir(dir).await else {
        return;
    };

    while let Ok(Some(entry)) = read.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with('.') || is_note(name) || !has_content_extension(content_type, name) {
            continue;
        }
        if kept.contains(name) || spared.contains(name) {
            continue;
        }

        tracing::info!(
            file = name,
            dir = %dir.display(),
            "clearing content the launcher no longer lists for this cluster"
        );
        if let Err(err) = remove_entry(&path).await {
            tracing::warn!(file = name, error = %err, "failed to clear stale content");
        }
    }
}

/// Entries are keyed by path so a package whose file name is unchanged is left
/// in place rather than being deleted and relinked on every launch
async fn prune_previous(
    root: &Path,
    previous: Option<&MaterializedManifest>,
    keep: &HashSet<String>,
) {
    let Some(previous) = previous else {
        return;
    };

    for entry in &previous.entries {
        if keep.contains(&entry.path) {
            continue;
        }

        let path = root.join(&entry.path);
        if entry.path.ends_with(".disabled") && !still_parked(&path, &entry.hash).await {
            continue;
        }
        if let Err(err) = remove_entry(&path).await {
            tracing::warn!(
                file = %entry.path,
                error = %err,
                "failed to clear stale materialized content"
            );
        }
    }
}

#[tracing::instrument(skip(services, cluster), fields(cluster_id = cluster.id), level = "debug")]
async fn clear_disabled_mod_files(
    services: &LauncherServices,
    cluster: &Cluster,
    mods_dir: &Path,
    synced: Option<&MaterializedManifest>,
) -> HashSet<String> {
    let mut late = HashSet::new();
    let linked = match PackageStore::list_linked_artifacts(cluster.id, &services.content()).await {
        Ok(linked) => linked,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list links; leaving the mods folder alone");
            return late;
        }
    };

    for name in disabled_mod_names(&linked) {
        let path = mods_dir.join(&name);
        if polyio::symlink_metadata(&path).await.is_err() {
            continue;
        }
        // the sync before this lists every jar it saw, so this one landed after it and is the user's
        let relative = manifest::entry_path(ContentType::Mod.folder_name(), &name);
        if synced.is_some_and(|manifest| !manifest.contains(&relative)) {
            tracing::info!(file = %name, "a jar landed during the launch; leaving it for the next sync");
            late.insert(name);
            continue;
        }

        match remove_entry(&path).await {
            Ok(()) => tracing::info!(file = %name, "cleared a switched-off mod from the folder"),
            Err(err) => {
                tracing::warn!(file = %name, error = %err, "failed to clear a switched-off mod")
            }
        }
    }

    for link in linked
        .iter()
        .filter(|link| link.enabled && link.content_type == ContentType::Mod)
    {
        let path = mods_dir.join(format!("{}.disabled", link.cluster_file_name));
        let Ok(disk) = polyio::sha1_file(&path).await else {
            continue;
        };
        let disk = polyio::normalize_hash(&disk);
        if linked
            .iter()
            .any(|other| other.cluster_file_name == link.cluster_file_name && other.hash == disk)
            && let Err(err) = remove_entry(&path).await
        {
            tracing::warn!(file = %path.display(), error = %err, "failed to clear a live mod's disabled twin");
        }
    }

    late
}

fn disabled_mod_names(
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
) -> HashSet<String> {
    let mods = || {
        linked
            .iter()
            .filter(|link| link.content_type == ContentType::Mod)
    };

    let live: HashSet<&str> = mods()
        .filter(|link| link.enabled)
        .map(|link| link.cluster_file_name.as_str())
        .collect();

    mods()
        .filter(|link| !link.enabled)
        .map(|link| link.cluster_file_name.as_str())
        .filter(|name| !live.contains(name))
        .map(str::to_owned)
        .collect()
}

/// Names in one folder that are the launcher's not the user's what we
/// materialized last plus what the database tracks (covering files just
/// adopted by [`import_manual_content`])
fn ours_in_folder(
    content_type: ContentType,
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
    manifest: Option<&MaterializedManifest>,
) -> HashSet<String> {
    let mut names: HashSet<String> = linked
        .iter()
        .filter(|link| link.content_type == content_type)
        .map(|link| link.cluster_file_name.clone())
        .collect();

    let folder = content_type.folder_name();
    if let Some(manifest) = manifest {
        names.extend(
            manifest
                .entries
                .iter()
                .filter_map(|entry| entry.path.strip_prefix(&format!("{folder}/")))
                .map(str::to_owned),
        );
    }

    names
}

#[tracing::instrument(skip(services, cluster), fields(cluster_id = cluster.id), level = "debug")]
pub async fn import_manual_content(
    services: &LauncherServices,
    cluster: &Cluster,
    game_dir: &Path,
) {
    let _mutation = oneclient_content::packages::package_mutation_guard().await;
    let _sync = lock_mods_sync(cluster.id).await;
    let mods_in_cluster = match cluster.dir() {
        Ok(dir) => manifest::mods_live_in_cluster(&dir).await,
        Err(_) => false,
    };

    import_manual_content_with(services, cluster, game_dir, mods_in_cluster, false).await;
}

async fn import_manual_content_with(
    services: &LauncherServices,
    cluster: &Cluster,
    game_dir: &Path,
    mods_in_cluster: bool,
    discard_originals: bool,
) -> HashSet<String> {
    let linked = match PackageStore::list_linked_artifacts(cluster.id, &services.content()).await {
        Ok(linked) => linked,
        Err(err) => {
            tracing::warn!(error = %err, "failed to list links; skipping manual-content import");
            return HashSet::new();
        }
    };

    // Not held across the import loop below, which is long and does not need it
    let (manifest, shared_packs) = {
        let _guard = manifest::lock().await;
        (
            manifest::load(game_dir, manifest::MANIFEST_NAME).await,
            unchanged_shared_packs(game_dir).await,
        )
    };

    // under the old layout mods sit in the game directory and are matched
    // against its manifest exactly like resource packs and shaders
    let cluster_dir = cluster.dir().ok();
    let mods_manifest = match cluster_dir.as_deref() {
        Some(dir) if mods_in_cluster => manifest::load(dir, manifest::MODS_MANIFEST_NAME).await,
        _ => None,
    };

    let (mods_dir, mods_manifest) = match cluster_dir.as_deref() {
        Some(dir) if mods_in_cluster => (
            dir.join(ContentType::Mod.folder_name()),
            mods_manifest.as_ref(),
        ),
        _ => (
            game_dir.join(ContentType::Mod.folder_name()),
            manifest.as_ref(),
        ),
    };

    let failed_mods = import_from_dir(
        services,
        cluster,
        &mods_dir,
        ContentType::Mod,
        &names_linked_here(&linked, ContentType::Mod),
        HashSet::new(),
        mods_manifest,
        discard_originals,
    )
    .await;

    let own_packs = !cluster.shares_content(ContentType::ResourcePack);
    let global_root = if own_packs {
        let Ok(dir) = cluster.dir() else {
            return failed_mods;
        };
        dir
    } else {
        let Ok(dir) = paths::cluster_shared_dir(&cluster.folder_name) else {
            return failed_mods;
        };
        dir
    };
    let global_manifest = if own_packs {
        manifest.clone()
    } else {
        manifest::load(&global_root, manifest::GLOBAL_MANIFEST_NAME).await
    };
    let sharing = if own_packs {
        Vec::new()
    } else {
        match oneclient_content::packages::store::sharing_cluster_ids(
            &services.db,
            cluster.shared_group().as_deref(),
        )
        .await
        {
            Ok(ids) => ids,
            Err(err) => {
                tracing::warn!(error = %err, "cannot list the shared clusters; skipping the pack import");
                return failed_mods;
            }
        }
    };

    for content_type in GLOBAL_TYPES {
        let dir = global_root.join(content_type.folder_name());
        let (known, linked_hashes) = if own_packs {
            let mut names = names_linked_here(&linked, content_type);
            names.extend(ours_in_folder(content_type, &[], shared_packs.as_ref()));
            (names, hashes_linked_here(&linked, content_type))
        } else {
            match artifact_dao::list_global_artifacts(&services.db, content_type as i64, &sharing)
                .await
            {
                Ok(rows) => {
                    let hashes = rows
                        .iter()
                        .filter(|row| row.enabled != 0)
                        .map(|row| row.hash.clone())
                        .collect();
                    (rows.into_iter().map(|row| row.file_name).collect(), hashes)
                }
                Err(err) => {
                    tracing::warn!(error = %err, "cannot list global content; skipping its import");
                    continue;
                }
            }
        };

        import_from_dir(
            services,
            cluster,
            &dir,
            content_type,
            &known,
            linked_hashes,
            global_manifest.as_ref(),
            discard_originals,
        )
        .await;
    }

    failed_mods
}

pub(super) async fn managed_pack_names(
    services: &LauncherServices,
    cluster: &Cluster,
    content_type: ContentType,
) -> Option<HashSet<String>> {
    if !cluster.shares_content(content_type) {
        let linked = PackageStore::list_linked_artifacts(cluster.id, &services.content())
            .await
            .ok()?;
        let game_dir = cluster.game_dir().ok()?;
        let (manifest, shared_packs) = {
            let _guard = manifest::lock().await;
            (
                manifest::load(&game_dir, manifest::MANIFEST_NAME).await,
                manifest::load(&game_dir, manifest::SHARED_PACKS_MANIFEST_NAME).await,
            )
        };
        let mut names = ours_in_folder(content_type, &linked, manifest.as_ref());
        names.extend(ours_in_folder(content_type, &[], shared_packs.as_ref()));
        return Some(names);
    }

    let sharing = oneclient_content::packages::store::sharing_cluster_ids(
        &services.db,
        cluster.shared_group().as_deref(),
    )
    .await
    .ok()?;
    let global = artifact_dao::list_global_artifacts(&services.db, content_type as i64, &sharing)
        .await
        .ok()?;
    let root = paths::cluster_shared_dir(&cluster.folder_name).ok()?;
    let manifest = manifest::load(&root, manifest::GLOBAL_MANIFEST_NAME).await;
    let mut names = ours_in_folder(content_type, &[], manifest.as_ref());
    names.extend(global.into_iter().map(|row| row.file_name));
    Some(names)
}

fn names_linked_here(
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
    content_type: ContentType,
) -> HashSet<String> {
    linked
        .iter()
        .filter(|link| link.content_type == content_type)
        .map(|link| link.cluster_file_name.clone())
        .collect()
}

fn hashes_linked_here(
    linked: &[oneclient_content::packages::LinkedArtifactInfo],
    content_type: ContentType,
) -> HashSet<String> {
    linked
        .iter()
        .filter(|link| link.content_type == content_type && link.enabled)
        .map(|link| link.hash.clone())
        .collect()
}

async fn import_from_dir(
    services: &LauncherServices,
    cluster: &Cluster,
    dir: &Path,
    content_type: ContentType,
    known: &HashSet<String>,
    mut linked_hashes: HashSet<String>,
    manifest: Option<&MaterializedManifest>,
    discard_originals: bool,
) -> HashSet<String> {
    let mut failed = HashSet::new();
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return failed;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }

        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !has_content_extension(content_type, name) {
            continue;
        }
        if known.contains(name) {
            continue;
        }

        let relative = manifest::entry_path(content_type.folder_name(), name);
        if manifest.is_some_and(|m| m.contains(&relative)) {
            continue;
        }
        let mut hash = None;
        if content_type != ContentType::Mod {
            let Ok(sha1) = polyio::sha1_file(&path).await else {
                failed.insert(name.to_owned());
                continue;
            };
            let sha1 = polyio::normalize_hash(&sha1);
            if matches_disabled_link(services, cluster, &path, &sha1).await {
                continue;
            }
            if linked_hashes.contains(&sha1)
                && mod_jar_path(services, &sha1)
                    .await
                    .is_some_and(|cached| cached.exists())
            {
                tracing::debug!(
                    file = name,
                    "leaving a renamed copy of linked content in place"
                );
                continue;
            }
            hash = Some(sha1);
        }

        let stamp = file_stamp(&path).await;
        match adopt_file(
            services,
            cluster,
            &path,
            hash.as_deref(),
            content_type,
            true,
        )
        .await
        {
            Some(Ok(row)) => {
                tracing::debug!(file = name, "registered manually-added content");
                linked_hashes.insert(row.hash.clone());
                if discard_originals {
                    discard_adopted_original(&row, &path, name).await;
                } else if content_type == ContentType::Mod
                    && let Some(root) = dir.parent()
                    // left unlisted, a switched-off mod put back by hand is switched on by the next sync
                    && !matches_disabled_link(services, cluster, &path, &row.hash).await
                {
                    let entry = ManifestEntry {
                        path: relative,
                        hash: row.hash,
                        stamp,
                    };
                    list_adopted_mod(cluster, root, entry).await;
                }
            }
            Some(Err(_)) => {
                failed.insert(name.to_owned());
            }
            None => {}
        }
    }

    failed
}

async fn adopt_file(
    services: &LauncherServices,
    cluster: &Cluster,
    path: &Path,
    hash: Option<&str>,
    content_type: ContentType,
    discard_stale: bool,
) -> Option<oneclient_content::ContentResult<oneclient_db::models::ArtifactRow>> {
    // Packs are never discarded: a hand-dropped pack can share a hash with a cached
    // artifact (another instance's copy, or one removed in the launcher) and
    // deleting it here loses the user's file without relinking it
    if discard_stale
        && content_type == ContentType::Mod
        && !cluster.is_isolated()
        && is_stale_launcher_content(services, path).await
    {
        tracing::debug!(
            file = %path.display(),
            "discarding stale launcher content; the cache still holds it"
        );
        if let Err(err) = polyio::remove_file(path).await {
            tracing::warn!(file = %path.display(), error = %err, "failed to discard stale content");
        }
        return None;
    }

    let imported =
        PackageStore::import_local_file(path, hash, content_type, cluster.id, &services.content())
            .await;
    match &imported {
        Ok(row) => {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && row.file_name != name
                && let Err(err) =
                    artifact_dao::link_cluster_artifact(&services.db, cluster.id, &row.hash, name)
                        .await
            {
                tracing::warn!(file = name, error = %err, "failed to keep the added file's name");
            }
        }
        Err(err) => tracing::warn!(
            file = %path.display(),
            error = %err,
            "failed to register manually-added content"
        ),
    }
    Some(imported)
}

/// An unlisted jar reads as added since, so the next sync would switch it back
/// on after the user switched it off
async fn list_adopted_mod(cluster: &Cluster, root: &Path, entry: ManifestEntry) {
    let manifest_name = if manifest::mods_live_in_cluster(root).await {
        manifest::MODS_MANIFEST_NAME
    } else {
        manifest::MANIFEST_NAME
    };
    let _guard = manifest::lock().await;
    if let Some(mut loaded) = manifest::load(root, manifest_name).await
        && loaded.cluster_id == cluster.id
        && !loaded.contains(&entry.path)
    {
        loaded.entries.push(entry);
        manifest::save(root, manifest_name, &loaded).await;
    }
}

async fn discard_adopted_original(
    row: &oneclient_db::models::ArtifactRow,
    path: &Path,
    name: &str,
) {
    match artifact_absolute_path(&row.path) {
        Ok(cached) if polyio::try_exists(&cached).await.unwrap_or(false) => {}
        _ => {
            tracing::warn!(
                file = name,
                "adopted content is not in the cache; leaving the original"
            );
            return;
        }
    }

    if let Err(err) = polyio::remove_file(path).await {
        tracing::warn!(file = name, error = %err, "failed to clear the adopted original");
    }
}

async fn matches_disabled_link(
    services: &LauncherServices,
    cluster: &Cluster,
    path: &Path,
    hash: &str,
) -> bool {
    match artifact_dao::get_cluster_artifact(&services.db, cluster.id, hash).await {
        Ok(link) => link.is_some_and(|link| link.enabled == 0),
        Err(err) => {
            tracing::warn!(file = %path.display(), error = %err, "failed to look up the dropped file, leaving it");
            true
        }
    }
}

async fn is_stale_launcher_content(services: &LauncherServices, path: &Path) -> bool {
    let Ok(hash) = polyio::sha1_file(path).await else {
        return false;
    };
    let hash = polyio::normalize_hash(&hash);

    artifact_dao::is_launcher_owned(&services.db, &hash)
        .await
        .unwrap_or(false)
}

fn has_content_extension(content_type: ContentType, name: &str) -> bool {
    let lower = name.to_lowercase();
    match content_type {
        ContentType::Mod => lower.ends_with(".jar"),
        ContentType::ResourcePack | ContentType::Shader => lower.ends_with(".zip"),
        _ => false,
    }
}

// puts this cluster's mods folder into the shared `mods` directory
#[tracing::instrument(skip(cluster), fields(cluster_id = cluster.id), level = "debug")]
async fn ensure_mods_link(cluster: &Cluster) {
    let (Ok(link), Ok(target)) = (
        paths::shared_mods_link(&cluster.folder_name),
        paths::cluster_mods_dir(&cluster.folder_name),
    ) else {
        return;
    };

    match polyio::symlink_metadata(&link).await {
        Ok(meta) if meta.file_type().is_symlink() => {
            let aimed_right = matches!(
                (polyio::canonicalize(&link), polyio::canonicalize(&target)),
                (Ok(from), Ok(to)) if from == to
            );
            if aimed_right {
                return;
            }

            polyio::remove_symlink_dir(&link).await.ok();
        }

        Ok(_) => {
            tracing::warn!(
                folder = %cluster.folder_name,
                "shared mods folder holds a real entry under this name; not linking"
            );
            return;
        }

        Err(_) => {}
    }

    if let Some(parent) = link.parent() {
        polyio::create_dir_all(parent).await.ok();
        ensure_links_note(parent).await;
    }
    polyio::create_dir_all(&target).await.ok();

    if let Err(err) = polyio::symlink_dir(&target, &link).await {
        tracing::warn!(
            folder = %cluster.folder_name,
            error = %err,
            "failed to link cluster mods into the shared minecraft folder"
        );
    }
}

async fn points_into_clusters_dir(path: &Path) -> bool {
    let (Ok(target), Ok(root)) = (polyio::read_link(path).await, paths::clusters_dir()) else {
        return false;
    };

    target.starts_with(root)
}

// drops links a deleted or moved cluster left behind
#[tracing::instrument(skip(services), level = "debug")]
async fn prune_mods_links(services: &LauncherServices) {
    let rows = match cluster_dao::list_all(&services.db).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "cannot list clusters; leaving shared mods links alone");
            return;
        }
    };
    let known: HashSet<PathBuf> = rows
        .iter()
        .filter_map(|row| paths::shared_mods_link(&row.folder_name).ok())
        .collect();

    let mut groups: Vec<Option<String>> = vec![None];
    if let Ok(dir) = paths::shared_groups_dir()
        && let Ok(mut entries) = polyio::read_dir(&dir).await
    {
        while let Ok(Some(entry)) = entries.next_entry().await {
            groups.push(Some(entry.file_name().to_string_lossy().into_owned()));
        }
    }

    for group in groups {
        let Ok(root) = paths::shared_mods_dir(group.as_deref()) else {
            continue;
        };
        prune_mods_links_in(&root, &known).await;
    }
}

async fn prune_mods_links_in(root: &Path, known: &HashSet<PathBuf>) {
    let Ok(mut entries) = polyio::read_dir(root).await else {
        return;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        if !file_type.is_symlink() {
            continue;
        }

        let name = entry.file_name().to_string_lossy().into_owned();
        if known.contains(&entry.path()) {
            continue;
        }

        if !points_into_clusters_dir(&entry.path()).await {
            continue;
        }

        match polyio::remove_symlink_dir(entry.path()).await {
            Ok(()) => tracing::debug!(link = %name, "cleared a stale cluster mods link"),
            Err(err) => {
                tracing::warn!(link = %name, error = %err, "failed to clear stale cluster mods link")
            }
        }
    }
}

const ALLOWED_SYMLINKS_NAME: &str = "allowed_symlinks.txt";

#[tracing::instrument(level = "debug")]
pub async fn write_allowed_symlinks(game_dir: &Path) -> LauncherResult<()> {
    let root = oneclient_common::paths::data_dir()?;

    // Distributions that keep the home directory behind a symlink resolve to a
    // different prefix than the one the launcher hands the game (Fedora Atomic
    // and its derivatives put /home behind /var/home), and a prefix the game
    // does not recognise makes it refuse every linked pack, so allow both
    let mut roots = vec![root.to_path_buf()];
    if let Ok(canonical) = polyio::canonicalize(root)
        && canonical != root
    {
        roots.push(canonical);
    }

    polyio::write(
        game_dir.join(ALLOWED_SYMLINKS_NAME),
        allowed_symlinks_body(&roots),
    )
    .await?;
    Ok(())
}

fn allowed_symlinks_body(roots: &[PathBuf]) -> String {
    let sep = std::path::MAIN_SEPARATOR;

    roots
        .iter()
        .map(|root| format!("[prefix]{}{}", root.to_string_lossy(), sep))
        .collect::<Vec<_>>()
        .join("\n")
}

const EMPTY_NOTE_NAME: &str = "WHY_NOTHING_HERE.txt";
const LINKS_NOTE_NAME: &str = "EACH_FOLDER_IS_A_CLUSTER.txt";

fn is_note(name: &str) -> bool {
    name == EMPTY_NOTE_NAME || name == LINKS_NOTE_NAME
}

async fn ensure_links_note(dir: &Path) {
    let note = dir.join(LINKS_NOTE_NAME);

    if polyio::try_exists(&note).await.unwrap_or(false) {
        return;
    }

    let noun = ContentType::Mod.folder_name();

    polyio::write(
        &note,
        format!(
            "PLEASE READ CAREFULLY!!!!\n\
            \n\
            OneClient SPLITS your {noun} folder per version/cluster, so that you can have \
            separate {noun} in each.\n\
            \n\
            Add / remove {noun} IN THESE FOLDERS!!!\n\
            \n\
            Also... you can drag your {noun} and stuff straight into the launcher as well...\n"
        ),
    )
    .await
    .ok();
}

async fn stash_content_files(
    dir: &Path,
    stash: &Path,
    content_type: ContentType,
    ours: &HashSet<String>,
) {
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if is_note(&name) || name.starts_with('.') {
            continue;
        }

        let Ok(file_type) = entry.file_type().await else {
            continue;
        };

        if file_type.is_symlink() {
            if points_into_clusters_dir(&path).await {
                continue;
            }

            remove_dir_or_file(&path, file_type).await;
            continue;
        }

        if ours.contains(&name) {
            remove_dir_or_file(&path, file_type).await;
            continue;
        }

        if file_type.is_file() && has_content_extension(content_type, &name) {
            tracing::debug!(
                file = %name,
                dir = %dir.display(),
                "leaving unrecognised content where it is rather than stashing it"
            );
            continue;
        }

        let dest = stash.join(&name);
        if let Err(err) = move_entry(&path, &dest).await {
            tracing::warn!(
                file = %name,
                error = %err,
                "failed to stash content into cluster; leaving it in place"
            );
        }
    }
}

async fn restore_stashed(
    stash: &Path,
    dir: &Path,
    content_type: ContentType,
    ours: &HashSet<String>,
) {
    let Ok(mut entries) = polyio::read_dir(stash).await else {
        return;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if is_note(&name) || name.starts_with('.') || ours.contains(&name) {
            continue;
        }

        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        // A link into the artifact cache managed content is materialized from
        // the database not from here
        if file_type.is_symlink() {
            continue;
        }

        // A bare jar in the stash is a leftover from the old scheme often with
        // its package already removed restoring it would put a deleted mod back
        // every launch
        // Left on disk for the Storage settings page to clear
        if file_type.is_file() && has_content_extension(content_type, &name) {
            tracing::debug!(
                file = %name,
                "ignoring stray content in cluster folder; use the Storage settings page to clear it"
            );
            continue;
        }

        let dest = dir.join(&name);
        let result = if file_type.is_dir() {
            polyio::symlink_dir(&path, &dest).await.map_err(Into::into)
        } else {
            link_or_copy(&path, &dest).await
        };

        if let Err(err) = result {
            tracing::warn!(
                file = %name,
                error = %err,
                "failed to restore stashed content into game dir"
            );
        }
    }
}

async fn remove_dir_or_file(path: &Path, file_type: FileType) {
    if file_type.is_dir() {
        polyio::remove_dir_all(path).await.ok();
    } else if polyio::remove_file(path).await.is_err() {
        // A Windows junction has to go through `remove_dir`
        polyio::remove_symlink_dir(path).await.ok();
    }
}

async fn move_entry(src: &Path, dest: &Path) -> LauncherResult<()> {
    if let Some(parent) = dest.parent() {
        polyio::create_dir_all(parent).await.ok();
    }

    // A stash from an earlier session is older than what the game just wrote
    // so it loses
    if let Ok(meta) = polyio::symlink_metadata(dest).await {
        remove_dir_or_file(dest, meta.file_type()).await;
    }

    if polyio::rename(src, dest).await.is_ok() {
        return Ok(());
    }

    // `rename` cannot cross devices fall back to a copy for plain files
    polyio::copy(src, dest).await?;
    polyio::remove_file(src).await.ok();
    Ok(())
}

async fn drop_stale_notes(roots: &[&Path], mods_swapped: bool) {
    let mut swept: Vec<&Path> = Vec::new();

    for root in roots {
        // The shared game directory *is* the global root for a cluster without
        // a dedicated directory, and both are the cluster folder for one with
        // it visiting a root twice would only walk the same folders again
        if swept.contains(root) {
            continue;
        }
        swept.push(*root);

        for content_type in GLOBAL_TYPES {
            drop_note(&root.join(content_type.folder_name())).await;
        }

        if !mods_swapped {
            drop_note(&root.join(ContentType::Mod.folder_name())).await;
        }
    }
}

async fn drop_note(dir: &Path) {
    let note = dir.join(EMPTY_NOTE_NAME);
    if polyio::symlink_metadata(&note).await.is_err() {
        return;
    }

    match polyio::remove_file(&note).await {
        Ok(()) => tracing::debug!(dir = %dir.display(), "removed a stale empty-folder note"),
        // Nothing downstream reads it the next launch tries again
        Err(err) => tracing::debug!(
            dir = %dir.display(),
            error = %err,
            "could not remove the stale empty-folder note"
        ),
    }
}

async fn ensure_note(dir: &Path, content_type: ContentType) {
    let note = dir.join(EMPTY_NOTE_NAME);

    if polyio::try_exists(&note).await.unwrap_or(false) {
        return;
    }

    polyio::write(&note, {
        let noun = content_type.folder_name();

        format!(
            "It's empty here, but nothing is broken!\n\
        \n\
        OneClient keeps your {noun} safe somewhere else (specifically in the global launcher cache)\
		and only puts them here while you play. When you close the game, it tidies them away again.\n\
        \n\
        Want to add {noun}? The best way is to do it right inside OneClient. Or you can drop \
        files in this folder, and OneClient will pick them up the next time you play.\n"
        )
    })
    .await
    .ok();
}

#[tracing::instrument(skip(cluster), fields(cluster_id = cluster.id), level = "debug")]
pub async fn link_cluster_logs(cluster: &Cluster, game_dir: &Path) {
    let cluster_dir = match cluster.dir() {
        Ok(dir) => dir,
        Err(err) => {
            tracing::warn!(error = %err, "cannot resolve cluster dir; skipping log redirect");
            return;
        }
    };

    for name in REDIRECTED_DIRS {
        let target = cluster_dir.join(name);
        let shared = game_dir.join(name);

        if let Err(err) = redirect_dir(&shared, &target).await {
            tracing::warn!(
                dir = name,
                error = %err,
                "failed to redirect shared game dir into cluster; logs may pool in shared dir"
            );
        }
    }
}

async fn redirect_dir(shared: &Path, target: &Path) -> LauncherResult<()> {
    polyio::create_dir_all(target).await.ok();

    match polyio::symlink_metadata(shared).await {
        Ok(meta) if meta.file_type().is_symlink() => {
            polyio::remove_symlink_dir(shared).await?;
        }

        // A real directory likely the user's so salvage its contents into the
        // cluster folder instead of deleting it
        Ok(meta) if meta.is_dir() => {
            move_dir_contents(shared, target).await;
            polyio::remove_dir_all(shared).await.ok();
        }

        Ok(_) => {
            polyio::remove_file(shared).await.ok();
        }

        Err(_) => {}
    }

    if let Some(parent) = shared.parent() {
        polyio::create_dir_all(parent).await.ok();
    }
    polyio::symlink_dir(target, shared).await?;
    Ok(())
}

#[tracing::instrument(level = "debug")]
pub async fn unlink_cluster_logs(game_dir: &Path) {
    for name in REDIRECTED_DIRS {
        let shared = game_dir.join(name);

        match polyio::symlink_metadata(&shared).await {
            Ok(meta) if meta.file_type().is_symlink() => {
                if let Err(err) = polyio::remove_symlink_dir(&shared).await {
                    tracing::warn!(dir = name, error = %err, "failed to unlink shared log dir");
                }
            }
            Ok(_) => {
                tracing::warn!(
                    dir = name,
                    "shared log dir is not our link; leaving as-is (next launch will salvage it)"
                );
            }
            Err(_) => {}
        }
    }
}

async fn move_dir_contents(from: &Path, to: &Path) {
    let Ok(mut entries) = polyio::read_dir(from).await else {
        return;
    };

    while let Ok(Some(entry)) = entries.next_entry().await {
        let src = entry.path();
        let Some(name) = src.file_name() else {
            continue;
        };

        let dest = to.join(name);

        if polyio::rename(&src, &dest).await.is_err() {
            tracing::warn!(file = %src.display(), "failed to salvage leaked log file");
        }
    }
}

async fn sync_fabric_dep_overrides(cluster: &Cluster, game_dir: &Path) -> LauncherResult<()> {
    let src = cluster.dir()?.join(FABRIC_DEP_OVERRIDES);
    let dest = game_dir.join(FABRIC_DEP_OVERRIDES);

    let body = polyio::read(&src)
        .await
        .ok()
        .filter(|bytes| bytes.iter().any(|b| !b.is_ascii_whitespace() && *b != 0));

    match body {
        Some(body) if src != dest => polyio::write_atomic(&dest, body).await?,
        Some(_) => {}
        None if polyio::try_exists(&dest).await.unwrap_or(false) => {
            polyio::remove_file(&dest).await.ok();
        }
        None => {}
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_jar_that_lands_after_the_sync_is_not_cleared() {
        use super::*;
        use crate::clusters::CreateClusterOptions;
        use oneclient_common::domain::GameLoader;

        let state = crate::dev::ephemeral_state().await.unwrap();
        let global = state.settings.read().global_game_settings.clone();
        let cluster = state
            .clusters
            .create(
                &global,
                CreateClusterOptions::new("Late Jar", "1.21.1", GameLoader::Fabric),
            )
            .await
            .unwrap();
        let mods = cluster.dir().unwrap().join("mods");
        polyio::create_dir_all(&mods).await.unwrap();
        let ctx = state.services.content();
        let mut entries = Vec::new();
        for name in ["seen.jar", "late.jar"] {
            let path = mods.join(name);
            polyio::write(&path, name.as_bytes()).await.unwrap();
            let row =
                PackageStore::import_local_file(&path, None, ContentType::Mod, cluster.id, &ctx)
                    .await
                    .unwrap();
            PackageStore::set_artifact_enabled_to(cluster.id, &row.hash, false, &ctx)
                .await
                .unwrap();
            polyio::write(&path, name.as_bytes()).await.unwrap();
            entries.push(ManifestEntry {
                path: manifest::entry_path("mods", name),
                hash: row.hash,
                stamp: None,
            });
        }
        entries.truncate(1);
        let synced = MaterializedManifest::new(cluster.id, entries);

        let late = clear_disabled_mod_files(&state.services, &cluster, &mods, Some(&synced)).await;

        assert_eq!(late, HashSet::from(["late.jar".to_owned()]));
        assert!(mods.join("late.jar").exists());
        assert!(!mods.join("seen.jar").exists());
    }

    #[tokio::test]
    async fn a_cached_jar_with_a_zeroed_tail_is_damaged_despite_its_size() {
        use super::*;

        let root = polyio::testing::ScratchDir::new("zeroed_tail");
        let src = root.join("polyplus.jar");
        let mut whole = vec![0x42u8; 4096];
        whole.extend_from_slice(b"PK\x05\x06");
        whole.extend_from_slice(&[0u8; 18]);
        polyio::write(&src, whole.clone()).await.unwrap();
        let hash = polyio::normalize_hash(&polyio::sha1_file(&src).await.unwrap());
        let size = Some(whole.len() as i64);

        assert!(cache_intact(&src, &hash, size, true).await);

        let mut zeroed = whole;
        let tail = zeroed.len() - 512;
        zeroed[tail..].fill(0);
        polyio::write(&src, zeroed).await.unwrap();

        assert!(!cache_intact(&src, &hash, size, true).await);
        assert!(cache_intact(&src, &hash, size, false).await);
    }

    #[tokio::test]
    async fn copy_mode_copies_only_mods_and_keeps_an_unchanged_copy() {
        use super::*;

        let root = polyio::testing::ScratchDir::new("materialize_mod_copies");
        let src = root.join("cache.jar");
        polyio::write(&src, b"content".as_slice()).await.unwrap();
        let hash = polyio::sha1_file(&src).await.unwrap();
        let desired = vec![
            Desired {
                content_type: ContentType::Mod,
                file_name: "mod.jar".into(),
                hash: hash.clone(),
                src: src.clone(),
            },
            Desired {
                content_type: ContentType::ResourcePack,
                file_name: "pack.zip".into(),
                hash,
                src: src.clone(),
            },
        ];
        let game_dir = root.join("game");
        let mod_jar = game_dir.join("mods/mod.jar");
        let cached = polyio::file_id(&src).await.unwrap();
        let mut failed = FailedMods::default();

        link_desired(&game_dir, &desired, true, &mut failed).await;
        let copied = polyio::file_id(&mod_jar).await.unwrap();
        assert_ne!(copied, cached);
        assert_eq!(
            polyio::file_id(game_dir.join("resourcepacks/pack.zip"))
                .await
                .unwrap(),
            cached
        );

        link_desired(&game_dir, &desired, true, &mut failed).await;
        assert_eq!(polyio::file_id(&mod_jar).await.unwrap(), copied);

        // same size, different bytes
        polyio::write(&mod_jar, b"CONTENT".as_slice())
            .await
            .unwrap();
        link_desired(&game_dir, &desired, true, &mut failed).await;
        assert_eq!(polyio::read(&mod_jar).await.unwrap(), b"content");

        link_desired(&game_dir, &desired, false, &mut failed).await;
        assert_eq!(polyio::file_id(&mod_jar).await.unwrap(), cached);
        assert!(failed.copied.is_empty() && failed.linked.is_empty());
    }

    #[tokio::test]
    async fn a_linked_mod_that_cannot_be_placed_stops_the_launch() {
        use super::*;

        let root = polyio::testing::ScratchDir::new("materialize_link_fails");
        let src = root.join("cache.jar");
        polyio::write(&src, b"content".as_slice()).await.unwrap();
        let hash = polyio::sha1_file(&src).await.unwrap();
        let desired = ["mod.jar", "off.jar.disabled"]
            .into_iter()
            .map(|name| Desired {
                content_type: ContentType::Mod,
                file_name: name.into(),
                hash: hash.clone(),
                src: src.clone(),
            })
            .chain([Desired {
                content_type: ContentType::ResourcePack,
                file_name: "pack.zip".into(),
                hash: hash.clone(),
                src: src.clone(),
            }])
            .collect::<Vec<_>>();
        let game_dir = root.join("game");
        polyio::create_dir_all(&game_dir).await.unwrap();
        polyio::write(game_dir.join("mods"), b"not a folder".as_slice())
            .await
            .unwrap();
        let mut failed = FailedMods::default();

        let entries = link_desired(&game_dir, &desired, false, &mut failed).await;

        assert_eq!(entries.len(), 1);
        assert_eq!(failed.linked, vec!["mod.jar".to_string()]);
        assert!(failed.copied.is_empty());
        assert!(matches!(
            mods_placed(&failed),
            Err(crate::LauncherError::GameError(GameError::ModLinkFailed(_)))
        ));
    }

    #[tokio::test]
    async fn an_identical_mod_already_in_place_survives_a_failed_relink() {
        use super::*;

        let root = polyio::testing::ScratchDir::new("materialize_relink_fails");
        let src = root.join("cache.jar");
        polyio::write(&src, b"content".as_slice()).await.unwrap();
        let hash = polyio::sha1_file(&src).await.unwrap();
        let desired = ["kept.jar", "stale.jar"]
            .into_iter()
            .map(|name| Desired {
                content_type: ContentType::Mod,
                file_name: name.into(),
                hash: hash.clone(),
                src: src.clone(),
            })
            .collect::<Vec<_>>();
        let game_dir = root.join("game");
        let mods = game_dir.join("mods");
        polyio::create_dir_all(&mods).await.unwrap();
        polyio::write(mods.join("kept.jar"), b"content".as_slice())
            .await
            .unwrap();
        polyio::write(mods.join("stale.jar"), b"old".as_slice())
            .await
            .unwrap();
        for name in ["kept.jar", "stale.jar"] {
            polyio::create_dir_all(mods.join(format!(".{name}.oneclient-tmp/held")))
                .await
                .unwrap();
        }
        let mut failed = FailedMods::default();

        let entries = link_desired(&game_dir, &desired, false, &mut failed).await;

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, desired[0].relative_path());
        assert_eq!(entries[0].hash, hash);
        assert_eq!(failed.linked, vec!["stale.jar".to_string()]);
        assert_eq!(polyio::read(mods.join("stale.jar")).await.unwrap(), b"old");
        assert_eq!(
            polyio::read(mods.join("kept.jar")).await.unwrap(),
            b"content"
        );
    }

    #[test]
    fn a_symlinked_home_gets_both_prefixes() {
        let body = allowed_symlinks_body(&[
            PathBuf::from("/home/alex/.local/share/OneClient"),
            PathBuf::from("/var/home/alex/.local/share/OneClient"),
        ]);

        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("[prefix]/home/alex/"));
        assert!(lines[1].starts_with("[prefix]/var/home/alex/"));
        assert!(
            lines
                .iter()
                .all(|line| line.ends_with(std::path::MAIN_SEPARATOR))
        );
    }

    #[test]
    fn an_ordinary_home_gets_one_prefix() {
        let body = allowed_symlinks_body(&[PathBuf::from("/home/alex/.local/share/OneClient")]);

        assert_eq!(body.lines().count(), 1);
    }

    use super::*;

    fn link(file_name: &str, enabled: bool) -> oneclient_content::packages::LinkedArtifactInfo {
        oneclient_content::packages::LinkedArtifactInfo {
            hash: format!("{file_name}-hash"),
            cluster_file_name: file_name.into(),
            enabled,
            content_type: ContentType::Mod,
            file_name: file_name.into(),
            size_bytes: None,
            project_id: None,
            version_id: None,
            display_name: None,
            display_version: None,
            provider: None,
            published_at: None,
            added_at: None,
            seen_status: oneclient_db::models::SeenStatus::Seen,
        }
    }

    #[test]
    fn a_switched_off_jar_goes_unless_a_live_copy_shares_its_name() {
        let names = disabled_mod_names(&[
            link("NBTac-FABRIC-26.2-2.0.1.jar", true),
            link("NBTac-FABRIC-26.1-1.3.15.jar", false),
            link("shared.jar", true),
            link("shared.jar", false),
        ]);

        assert!(
            names.contains("NBTac-FABRIC-26.1-1.3.15.jar"),
            "the jar the old stash stranded has to go"
        );
        assert!(
            !names.contains("NBTac-FABRIC-26.2-2.0.1.jar"),
            "a mod that is on is never cleared"
        );
        assert!(
            !names.contains("shared.jar"),
            "a name another copy still has switched on must survive"
        );
    }

    #[test]
    fn other_content_types_are_left_to_their_own_folders() {
        let mut pack = link("pack.zip", false);
        pack.content_type = ContentType::ResourcePack;

        assert!(disabled_mod_names(&[pack]).is_empty());
    }

    fn names(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| (*n).to_string()).collect()
    }

    fn manifest_of(cluster_id: i64, paths: &[&str]) -> MaterializedManifest {
        MaterializedManifest::new(
            cluster_id,
            paths
                .iter()
                .map(|p| ManifestEntry {
                    path: (*p).to_string(),
                    hash: "hash".into(),
                    stamp: None,
                })
                .collect(),
        )
    }

    #[tokio::test]
    async fn shared_copy_stamp_skips_hashing_an_unchanged_copy() {
        use super::*;

        let root = polyio::testing::ScratchDir::new("shared_packs_stamp");
        let file = root.join("pack.zip");
        polyio::write(&file, b"pack".as_slice()).await.unwrap();
        let stamp = FileStamp::of(&polyio::symlink_metadata(&file).await.unwrap());
        let entry = |hash: &str, stamp| ManifestEntry {
            path: "resourcepacks/pack.zip".into(),
            hash: hash.into(),
            stamp,
        };

        assert_eq!(
            shared_copy_stamp(&file, &entry("not-the-hash", stamp)).await,
            Some(stamp),
            "a matching stamp is trusted without reading the file"
        );

        let real = polyio::sha1_file(&file).await.unwrap();
        assert_eq!(
            shared_copy_stamp(&file, &entry(&real, None)).await,
            Some(stamp),
            "an entry from an older manifest falls back to the hash"
        );

        let grown = stamp.map(|s| FileStamp {
            size: s.size + 1,
            ..s
        });
        assert_eq!(
            shared_copy_stamp(&file, &entry(&real, grown)).await,
            None,
            "a size change means the file was replaced"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn shared_packs_never_take_over_the_instance_files() {
        use super::*;

        let root = polyio::testing::ScratchDir::new("shared_packs_link");
        let cache = root.join("cache");
        let game_dir = root.join("game");
        let packs = game_dir.join("resourcepacks");
        polyio::create_dir_all(&packs).await.unwrap();
        polyio::create_dir_all(&cache).await.unwrap();

        let mut wanted = Vec::new();
        for name in ["shared.zip", "clash.zip", "own.zip"] {
            let src = cache.join(name);
            polyio::write(&src, name.as_bytes()).await.unwrap();
            wanted.push(Desired {
                content_type: ContentType::ResourcePack,
                file_name: name.into(),
                hash: polyio::sha1_file(&src).await.unwrap(),
                src,
            });
        }
        polyio::write(packs.join("clash.zip"), b"mine".as_slice())
            .await
            .unwrap();
        let own_paths = HashSet::from(["resourcepacks/own.zip".to_owned()]);

        let none = HashSet::new();
        let entries =
            place_shared_packs(&game_dir, &wanted, None, &own_paths, &own_paths, &none).await;
        let placed: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(placed, ["resourcepacks/shared.zip"]);
        assert_eq!(
            polyio::read(packs.join("shared.zip")).await.unwrap(),
            b"shared.zip"
        );
        assert!(
            !polyio::symlink_metadata(packs.join("shared.zip"))
                .await
                .unwrap()
                .file_type()
                .is_symlink(),
            "an edit in the instance never reaches the cache"
        );
        assert_eq!(
            polyio::read(packs.join("clash.zip")).await.unwrap(),
            b"mine"
        );
        assert!(!packs.join("own.zip").exists());

        let previous = MaterializedManifest::new(1, entries);
        let again = place_shared_packs(
            &game_dir,
            &wanted,
            Some(&previous),
            &own_paths,
            &own_paths,
            &none,
        )
        .await;
        assert_eq!(again.len(), 1, "its own copy is kept in place");

        let unrestored = HashSet::from(["resourcepacks/shared.zip".to_owned()]);
        let held = place_shared_packs(
            &game_dir,
            &[],
            Some(&previous),
            &own_paths,
            &own_paths,
            &unrestored,
        )
        .await;
        assert_eq!(held.len(), 1, "a pack the cache cannot restore stays");
        assert!(packs.join("shared.zip").exists());

        let disabled_twin = place_shared_packs(
            &game_dir,
            &[],
            Some(&previous),
            &HashSet::from(["resourcepacks/shared.zip".to_owned()]),
            &none,
            &none,
        )
        .await;
        assert!(disabled_twin.is_empty());
        assert!(
            !packs.join("shared.zip").exists(),
            "an unplaced instance pack of the same name does not keep the stale copy"
        );
        let entries =
            place_shared_packs(&game_dir, &wanted, None, &own_paths, &own_paths, &none).await;
        let previous = MaterializedManifest::new(1, entries);

        let gone = place_shared_packs(
            &game_dir,
            &[],
            Some(&previous),
            &own_paths,
            &own_paths,
            &none,
        )
        .await;
        assert!(gone.is_empty());
        assert!(
            polyio::symlink_metadata(packs.join("shared.zip"))
                .await
                .is_err()
        );

        polyio::write(packs.join("shared.zip"), b"replaced".as_slice())
            .await
            .unwrap();
        let kept = place_shared_packs(
            &game_dir,
            &wanted,
            Some(&previous),
            &own_paths,
            &own_paths,
            &none,
        )
        .await;
        assert!(kept.is_empty());
        place_shared_packs(
            &game_dir,
            &[],
            Some(&previous),
            &own_paths,
            &own_paths,
            &none,
        )
        .await;
        assert_eq!(
            polyio::read(packs.join("shared.zip")).await.unwrap(),
            b"replaced",
            "a file the user put in place of the link is theirs"
        );

        let elsewhere = root.join("elsewhere.zip");
        polyio::write(&elsewhere, b"elsewhere".as_slice())
            .await
            .unwrap();
        polyio::remove_file(packs.join("shared.zip")).await.unwrap();
        polyio::symlink_file(&elsewhere, packs.join("shared.zip"))
            .await
            .unwrap();
        place_shared_packs(
            &game_dir,
            &[],
            Some(&previous),
            &own_paths,
            &own_paths,
            &none,
        )
        .await;
        assert!(
            polyio::symlink_metadata(packs.join("shared.zip"))
                .await
                .is_ok(),
            "a link the user made is theirs"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }

    /// A shaderpack's settings sidecar has to survive a launch/exit cycle and
    /// end up in the cluster rather than the shared dir
    #[tokio::test]
    async fn shader_settings_survive_a_session() {
        let root = polyio::testing::ScratchDir::new("shader_settings");
        let shared = root.join("shared").join("shaderpacks");
        let stash = root.join("cluster").join("shaderpacks");
        polyio::create_dir_all(&shared).await.unwrap();

        let ours = names(&["bsl.zip"]);

        polyio::write(shared.join("bsl.zip"), b"pack".as_slice())
            .await
            .unwrap();
        polyio::write(shared.join("bsl.zip.txt"), b"BLOOM=off".as_slice())
            .await
            .unwrap();

        stash_content_files(&shared, &stash, ContentType::Shader, &ours).await;
        assert!(!shared.join("bsl.zip").exists(), "managed pack left behind");
        assert!(!shared.join("bsl.zip.txt").exists(), "sidecar left behind");
        assert_eq!(
            polyio::read_to_string(stash.join("bsl.zip.txt"))
                .await
                .unwrap(),
            "BLOOM=off"
        );

        restore_stashed(&stash, &shared, ContentType::Shader, &ours).await;
        assert_eq!(
            polyio::read_to_string(shared.join("bsl.zip.txt"))
                .await
                .unwrap(),
            "BLOOM=off"
        );

        polyio::write(stash.join("bsl.zip.txt"), b"BLOOM=on".as_slice())
            .await
            .unwrap();
        assert_eq!(
            polyio::read_to_string(shared.join("bsl.zip.txt"))
                .await
                .unwrap(),
            "BLOOM=on"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn unpacked_dirs_move_into_the_cluster() {
        let root = polyio::testing::ScratchDir::new("unpacked");
        let shared = root.join("shared").join("shaderpacks");
        let stash = root.join("cluster").join("shaderpacks");
        polyio::create_dir_all(shared.join("Loose/shaders"))
            .await
            .unwrap();
        polyio::write(
            shared.join("Loose/shaders/final.fsh"),
            b"void main".as_slice(),
        )
        .await
        .unwrap();

        stash_content_files(&shared, &stash, ContentType::Shader, &HashSet::new()).await;
        assert!(!shared.join("Loose").exists());
        assert!(stash.join("Loose/shaders/final.fsh").exists());

        restore_stashed(&stash, &shared, ContentType::Shader, &HashSet::new()).await;
        assert!(shared.join("Loose/shaders/final.fsh").exists());

        // Only the link goes never the stashed original
        stash_content_files(&shared, &stash, ContentType::Shader, &HashSet::new()).await;
        assert!(!shared.join("Loose").exists());
        assert!(stash.join("Loose/shaders/final.fsh").exists());

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn note_is_never_stashed() {
        let root = polyio::testing::ScratchDir::new("note");
        let shared = root.join("shared").join("mods");
        let stash = root.join("cluster").join("mods");
        polyio::create_dir_all(&shared).await.unwrap();
        polyio::write(shared.join(EMPTY_NOTE_NAME), b"hi".as_slice())
            .await
            .unwrap();

        stash_content_files(&shared, &stash, ContentType::Mod, &HashSet::new()).await;
        assert!(shared.join(EMPTY_NOTE_NAME).exists());
        assert!(!stash.join(EMPTY_NOTE_NAME).exists());

        std::fs::remove_dir_all(root.path()).ok();
    }

    /// The reported bug a package removed while the game held it open stays in
    /// the folder so the next launch must clear it
    /// An ordinary file is used
    /// because that is what a managed file looks like on Windows
    #[tokio::test]
    async fn removed_package_is_pruned_at_the_next_launch() {
        let root = polyio::testing::ScratchDir::new("prune_removed");
        let game_dir = root.path();
        polyio::create_dir_all(game_dir.join("mods")).await.unwrap();

        let jar = game_dir.join("mods").join("removed.jar");
        polyio::write(&jar, b"jar".as_slice()).await.unwrap();

        let previous = manifest_of(1, &["mods/removed.jar", "mods/kept.jar"]);
        let keep: HashSet<String> = ["mods/kept.jar".to_string()].into_iter().collect();

        prune_previous(game_dir, Some(&previous), &keep).await;

        assert!(
            polyio::symlink_metadata(&jar).await.is_err(),
            "a removed package must not survive into the next session"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }

    #[tokio::test]
    async fn a_jar_the_user_put_under_a_parked_name_survives_a_prune() {
        let root = polyio::testing::ScratchDir::new("prune_replaced_parked");
        polyio::create_dir_all(root.join("mods")).await.unwrap();
        let parked = root.join("mods").join("a.jar.disabled");
        polyio::write(&parked, b"theirs".as_slice()).await.unwrap();

        prune_previous(
            root.path(),
            Some(&manifest_of(1, &["mods/a.jar.disabled"])),
            &HashSet::new(),
        )
        .await;

        assert!(polyio::symlink_metadata(&parked).await.is_ok());

        std::fs::remove_dir_all(root.path()).ok();
    }

    /// Whatever a previous cluster materialized in the shared dir is ours to
    /// clear not the user's to keep
    #[tokio::test]
    async fn another_clusters_content_is_cleared_not_stashed() {
        let root = polyio::testing::ScratchDir::new("cross_cluster");
        let game_dir = root.path();
        polyio::create_dir_all(game_dir.join("mods")).await.unwrap();

        let jar = game_dir.join("mods").join("theirs.jar");
        polyio::write(&jar, b"jar".as_slice()).await.unwrap();

        prune_previous(
            game_dir,
            Some(&manifest_of(1, &["mods/theirs.jar"])),
            &HashSet::new(),
        )
        .await;

        assert!(polyio::symlink_metadata(&jar).await.is_err());

        std::fs::remove_dir_all(root.path()).ok();
    }

    /// A hand-dropped file is in no manifest so it is stashed into the cluster
    /// rather than deleted
    #[tokio::test]
    async fn user_files_are_never_pruned() {
        let root = polyio::testing::ScratchDir::new("user_file");
        let game_dir = root.path();
        polyio::create_dir_all(game_dir.join("mods")).await.unwrap();

        let mine = game_dir.join("mods").join("handmade.jar");
        polyio::write(&mine, b"jar".as_slice()).await.unwrap();

        prune_previous(
            game_dir,
            Some(&manifest_of(1, &["mods/ours.jar"])),
            &HashSet::new(),
        )
        .await;

        assert!(
            mine.exists(),
            "a file we never materialized is not ours to delete"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }

    /// A jar left in a cluster folder by an older launcher whose package has
    /// since been removed must not be linked back into the game
    #[tokio::test]
    async fn stray_content_in_the_stash_is_not_restored() {
        let root = polyio::testing::ScratchDir::new("stray_content");
        let shared = root.join("shared").join("mods");
        let stash = root.join("cluster").join("mods");
        polyio::create_dir_all(&shared).await.unwrap();
        polyio::create_dir_all(&stash).await.unwrap();

        // A leftover from the old scheme an ordinary file (which is what a
        // Windows hard link looks like) with no database row to explain it
        polyio::write(stash.join("removed.jar"), b"jar".as_slice())
            .await
            .unwrap();
        polyio::write(stash.join("options.txt"), b"k=v".as_slice())
            .await
            .unwrap();

        restore_stashed(&stash, &shared, ContentType::Mod, &HashSet::new()).await;

        assert!(
            !shared.join("removed.jar").exists(),
            "a removed package must not be restored into the game"
        );
        assert!(
            stash.join("removed.jar").exists(),
            "and it must not be silently deleted either"
        );
        assert!(
            shared.join("options.txt").exists(),
            "sidecars still restore"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }
    /// Pinned because the halves are easy to swap `stash` reads the game dir
    /// and writes the cluster `restore` the reverse and both take two
    /// same-typed `&Path`s a swap would quietly delete a user's files
    #[tokio::test]
    async fn a_session_never_removes_anything_from_the_cluster_folder() {
        let root = polyio::testing::ScratchDir::new("stash_is_sacred");
        let shared = root.join("shared").join("mods");
        let stash = root.join("cluster").join("mods");
        polyio::create_dir_all(&shared).await.unwrap();
        polyio::create_dir_all(&stash).await.unwrap();

        polyio::write(stash.join("options.txt"), b"k=v".as_slice())
            .await
            .unwrap();
        polyio::write(stash.join("leftover.jar"), b"jar".as_slice())
            .await
            .unwrap();
        polyio::create_dir_all(stash.join("unpacked"))
            .await
            .unwrap();
        polyio::write(stash.join("unpacked").join("inner.txt"), b"x".as_slice())
            .await
            .unwrap();

        polyio::write(shared.join("managed.jar"), b"jar".as_slice())
            .await
            .unwrap();

        let ours = names(&["managed.jar"]);

        let before = dir_entries(&stash).await;

        stash_content_files(&shared, &stash, ContentType::Mod, &ours).await;
        restore_stashed(&stash, &shared, ContentType::Mod, &ours).await;
        stash_content_files(&shared, &stash, ContentType::Mod, &ours).await;
        restore_stashed(&stash, &shared, ContentType::Mod, &ours).await;

        let after = dir_entries(&stash).await;

        assert_eq!(
            before, after,
            "a session must not add to or remove from the cluster folder"
        );
        assert!(
            stash.join("unpacked").join("inner.txt").exists(),
            "the contents of a stashed directory survive too"
        );

        std::fs::remove_dir_all(root.path()).ok();
    }

    async fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names = Vec::new();
        let Ok(mut entries) = polyio::read_dir(dir).await else {
            return names;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        names
    }

    #[test]
    fn mods_are_swapped_only_while_they_still_live_in_the_game_dir() {
        assert!(
            !swap_types(true).contains(&ContentType::Mod),
            "redirected mods are not the game dir's to swap"
        );
        assert!(
            swap_types(false).contains(&ContentType::Mod),
            "un-redirected mods still have to leave the shared dir on exit"
        );
    }

    #[test]
    fn global_content_is_never_swapped() {
        for types in [swap_types(true), swap_types(false)] {
            for content_type in GLOBAL_TYPES {
                assert!(
                    !types.contains(&content_type),
                    "{content_type:?} is shared and must survive a session"
                );
            }
        }

        for content_type in GLOBAL_TYPES {
            assert!(content_type.is_global());
        }
        assert!(!ContentType::Mod.is_global());
    }

    #[test]
    fn the_game_dir_manifest_stops_claiming_packs() {
        let manifest = manifest_of(
            1,
            &[
                "mods/sodium.jar",
                "resourcepacks/faithful.zip",
                "shaderpacks/bsl.zip",
            ],
        );

        let stripped = without_global_entries(manifest);
        let paths = stripped.paths();

        assert!(paths.contains("mods/sodium.jar"));
        assert!(!paths.contains("resourcepacks/faithful.zip"));
        assert!(!paths.contains("shaderpacks/bsl.zip"));
    }

    #[test]
    fn the_global_notice_owns_up_to_its_reach() {
        let (_, body) = removal_notice(&["bsl.zip".into()], true);

        assert!(body.contains("every cluster"), "{body}");
        assert!(!body.contains("'s folder"), "{body}");
    }

    async fn mods_scratch(name: &str, present: &[&str]) -> polyio::testing::ScratchDir {
        let root = polyio::testing::ScratchDir::new(name);
        polyio::create_dir_all(root.path()).await.unwrap();

        for file in present {
            polyio::write(root.join(file), b"jar".as_slice())
                .await
                .unwrap();
        }

        root
    }

    fn mods_manifest(files: &[&str]) -> MaterializedManifest {
        MaterializedManifest::new(
            1,
            files
                .iter()
                .map(|name| ManifestEntry {
                    path: manifest::entry_path(ContentType::Mod.folder_name(), name),
                    hash: format!("hash-{name}"),
                    stamp: None,
                })
                .collect(),
        )
    }

    #[test]
    fn a_bundle_mod_the_user_added_their_own_copy_of_is_skipped() {
        let versioned = |hash: &str, bundled: bool, id: &str, version: Option<&str>| ModCopy {
            hash: hash.into(),
            bundled,
            mod_id: Some(JarModId {
                id: id.into(),
                version: version.map(Into::into),
            }),
        };
        let copy = |hash: &str, bundled: bool, mod_id: Option<&str>| match mod_id {
            Some(id) => versioned(hash, bundled, id, None),
            None => ModCopy {
                hash: hash.into(),
                bundled,
                mod_id: None,
            },
        };

        let duplicates = shadowed_bundle_copies(
            &[
                copy("bundle-argentum", true, Some("argentum")),
                copy("user-argentum", false, Some("argentum")),
                copy("bundle-sodium", true, Some("sodium")),
                copy("bundle-unreadable", true, None),
                copy("user-unreadable", false, None),
            ],
            true,
        );

        assert_eq!(
            duplicates.shadowed,
            HashSet::from(["bundle-argentum".to_owned()])
        );
        assert!(duplicates.outranked.is_empty());

        let versioned_copies = [
            versioned("bundle-api", true, "fabric-api", Some("0.141.6+1.21.11")),
            versioned("user-api", false, "fabric-api", Some("0.141.4+1.21.11")),
            versioned("bundle-sodium", true, "sodium", Some("0.8.3")),
            versioned("user-sodium", false, "sodium", Some("0.8.5")),
            versioned("bundle-iris", true, "iris", Some("1.9.0")),
            versioned("user-iris", false, "iris", Some("1.9.0")),
        ];
        let duplicates = shadowed_bundle_copies(&versioned_copies, true);

        assert_eq!(
            duplicates.shadowed,
            HashSet::from(["bundle-sodium".to_owned(), "bundle-iris".to_owned()])
        );
        assert_eq!(duplicates.outranked, HashSet::from(["user-api".to_owned()]));

        let duplicates = shadowed_bundle_copies(&versioned_copies, false);

        assert_eq!(
            duplicates.shadowed,
            HashSet::from([
                "bundle-api".to_owned(),
                "bundle-sodium".to_owned(),
                "bundle-iris".to_owned()
            ])
        );
        assert!(duplicates.outranked.is_empty());
    }

    #[test]
    fn the_next_manifest_keeps_live_jars_and_the_launchers_leftovers() {
        let previous = mods_manifest(&["leftover.jar"]);
        let on_disk = [
            ("leftover.jar", "hash-leftover.jar"),
            ("live.jar", "live.jar-hash"),
            ("off.jar", "off.jar-hash"),
            ("unregistered.jar", "unregistered-hash"),
        ]
        .map(|(name, hash)| DiskJar {
            name: name.to_owned(),
            hash: hash.to_owned(),
            stamp: Some(FileStamp {
                size: 1,
                modified: std::time::SystemTime::UNIX_EPOCH,
            }),
        })
        .into();

        let next = next_mods_manifest(
            &previous,
            on_disk,
            &[link("live.jar", true), link("off.jar", false)],
        );

        let paths: Vec<&str> = next.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                manifest::entry_path("mods", "leftover.jar").as_str(),
                manifest::entry_path("mods", "live.jar").as_str(),
            ],
            "a switched-off jar on disk must stay out so putting it back reads as the user's doing"
        );
    }

    #[test]
    fn a_live_install_or_removal_during_a_pass_survives_its_save() {
        let previous = mods_manifest(&["kept.jar", "removed.jar"]);
        let fresh = mods_manifest(&["kept.jar", "installed.jar"]);
        let current = mods_manifest(&["kept.jar", "removed.jar", "dropped-in.jar"]);

        let merged = merge_live_writes(current, &previous, &fresh);

        let paths: Vec<&str> = merged.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                manifest::entry_path("mods", "kept.jar").as_str(),
                manifest::entry_path("mods", "dropped-in.jar").as_str(),
                manifest::entry_path("mods", "installed.jar").as_str(),
            ]
        );
    }

    #[test]
    fn only_enabled_links_under_the_same_name_and_hash_can_be_hand_removed() {
        let manifest = mods_manifest(&["live.jar", "off.jar", "replaced.jar", "renamed.jar"]);
        let mut live = link("live.jar", true);
        live.hash = "hash-live.jar".into();
        let mut off = link("off.jar", false);
        off.hash = "hash-off.jar".into();
        let mut updated = link("replaced.jar", true);
        updated.hash = "hash-new".into();
        let mut renamed = link("renamed-2.jar", true);
        renamed.hash = "hash-renamed.jar".into();

        let kept = live_mod_entries(&manifest, &[live, off, updated, renamed]);

        let paths: Vec<&str> = kept.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![manifest::entry_path("mods", "live.jar").as_str()]
        );
    }

    #[tokio::test]
    async fn a_jar_the_user_deleted_is_reported_with_its_hash() {
        let dir = mods_scratch("hand_removed", &["kept.jar", "also_kept.jar"]).await;
        let manifest = mods_manifest(&["kept.jar", "gone.jar", "also_kept.jar"]);

        let removed =
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false).await;

        assert_eq!(removed, vec![("gone.jar".into(), "hash-gone.jar".into())]);

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[tokio::test]
    async fn renaming_a_jar_out_of_the_way_counts_as_removing_it() {
        let dir = mods_scratch("renamed_away", &["sodium.jar.disabled", "other.jar"]).await;
        let manifest = mods_manifest(&["sodium.jar", "other.jar"]);

        let removed =
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false).await;

        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].0, "sodium.jar");

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[tokio::test]
    async fn switching_every_mod_off_in_game_is_not_a_folder_problem() {
        let dir = mods_scratch(
            "all_switched_off",
            &["a.jar.disabled", "b.jar.disabled", "c.jar.disabled"],
        )
        .await;
        let jar_hash =
            polyio::normalize_hash(&polyio::sha1_file(dir.join("a.jar.disabled")).await.unwrap());
        let mut manifest = mods_manifest(&["a.jar", "b.jar", "c.jar"]);
        for entry in &mut manifest.entries {
            entry.hash.clone_from(&jar_hash);
        }

        let removed =
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false).await;
        assert_eq!(removed.len(), 3);

        polyio::remove_file(dir.join("b.jar.disabled"))
            .await
            .unwrap();
        polyio::remove_file(dir.join("c.jar.disabled"))
            .await
            .unwrap();
        let removed =
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false).await;
        let names: Vec<&str> = removed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["b.jar", "c.jar", "a.jar"]);

        polyio::write(dir.join("a.jar.disabled"), b"other".as_slice())
            .await
            .unwrap();
        let removed =
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false).await;
        assert!(removed.is_empty());

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[tokio::test]
    async fn an_unreadable_folder_disables_nothing() {
        let manifest = mods_manifest(&["a.jar", "b.jar"]);
        let missing = Path::new("definitely-not-a-directory-ю");

        assert!(
            hand_removed_content(missing, ContentType::Mod, Some(&manifest), false)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_wholesale_disappearance_reads_as_a_folder_problem() {
        let dir = mods_scratch("all_gone", &[]).await;
        let manifest = mods_manifest(&["a.jar", "b.jar", "c.jar", "d.jar"]);

        assert!(
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false)
                .await
                .is_empty(),
            "an empty folder where everything was is not four deliberate deletions"
        );

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[tokio::test]
    async fn a_wholesale_disappearance_next_to_an_added_jar_reads_as_deletions() {
        let dir = mods_scratch("all_swapped", &["mine.jar"]).await;
        let manifest = mods_manifest(&["a.jar", "b.jar", "c.jar", "d.jar"]);

        let swapped =
            hand_removed_or_renamed(dir.path(), ContentType::Mod, Some(&manifest), true).await;
        assert_eq!(swapped.removed.len(), 4);
        assert!(swapped.vanished.is_empty());

        let unexplained =
            hand_removed_or_renamed(dir.path(), ContentType::Mod, Some(&manifest), false).await;
        assert!(unexplained.removed.is_empty());
        assert_eq!(unexplained.vanished, manifest.entries);

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[tokio::test]
    async fn a_jar_whose_name_differs_only_by_case_does_not_stand_in_for_the_old_one() {
        let dir = mods_scratch("case_only", &["Sodium.jar"]).await;
        let mut manifest = mods_manifest(&["sodium.jar"]);

        assert_eq!(
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false)
                .await
                .len(),
            1
        );

        if std::fs::exists(dir.path().join("sodium.jar")).unwrap() {
            manifest.entries[0].hash = polyio::normalize_hash(
                &polyio::sha1_file(dir.path().join("Sodium.jar"))
                    .await
                    .unwrap(),
            );
            assert!(
                hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false)
                    .await
                    .is_empty(),
                "the same file under another case is still there"
            );
        }

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[tokio::test]
    async fn clearing_a_short_list_is_still_taken_at_face_value() {
        let dir = mods_scratch("small_clear", &[]).await;
        let manifest = mods_manifest(&["a.jar", "b.jar"]);

        assert_eq!(
            hand_removed_content(dir.path(), ContentType::Mod, Some(&manifest), false)
                .await
                .len(),
            2
        );

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[tokio::test]
    async fn a_first_launch_concludes_nothing() {
        let dir = mods_scratch("no_manifest", &[]).await;

        assert!(
            hand_removed_content(dir.path(), ContentType::Mod, None, false)
                .await
                .is_empty()
        );

        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn notes_are_never_user_content() {
        assert!(is_note(EMPTY_NOTE_NAME));
        assert!(is_note(LINKS_NOTE_NAME));
        assert!(!is_note("sodium.jar"));
    }

    #[tokio::test]
    async fn joining_the_shared_folder_brings_switched_off_folder_packs() {
        let root = polyio::testing::ScratchDir::new("adopt_stash");
        let (own, global) = (root.path().join("own"), root.path().join("global"));
        let stashed = own
            .join(super::super::folder_packs::STASH_DIR)
            .join("Faithful");
        polyio::create_dir_all(&stashed).await.unwrap();
        polyio::write(stashed.join("pack.mcmeta"), b"{}".as_slice())
            .await
            .unwrap();

        adopt_into_global(&own, &global).await;

        assert!(
            global
                .join(super::super::folder_packs::STASH_DIR)
                .join("Faithful")
                .join("pack.mcmeta")
                .is_file()
        );
        assert!(!stashed.exists());
    }

    #[tokio::test]
    async fn a_same_named_pack_is_kept_beside_the_shared_one() {
        let root = polyio::testing::ScratchDir::new("adopt_clash");
        let (own, global) = (root.path().join("own"), root.path().join("global"));
        polyio::create_dir_all(own.join("resourcepacks"))
            .await
            .unwrap();
        polyio::create_dir_all(global.join("resourcepacks"))
            .await
            .unwrap();
        polyio::write(own.join("resourcepacks/pack.zip"), b"mine".as_slice())
            .await
            .unwrap();
        polyio::write(global.join("resourcepacks/pack.zip"), b"ours".as_slice())
            .await
            .unwrap();

        adopt_into_global(&own, &global).await;

        assert_eq!(
            std::fs::read(global.join("resourcepacks/pack (2).zip")).unwrap(),
            b"mine"
        );
        assert_eq!(
            std::fs::read(global.join("resourcepacks/pack.zip")).unwrap(),
            b"ours"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_same_named_pack_link_is_dropped() {
        let root = polyio::testing::ScratchDir::new("adopt_link_clash");
        let (own, global) = (root.path().join("own"), root.path().join("global"));
        polyio::create_dir_all(own.join("resourcepacks"))
            .await
            .unwrap();
        polyio::create_dir_all(global.join("resourcepacks"))
            .await
            .unwrap();
        let cached = root.path().join("cached.zip");
        polyio::write(&cached, b"mine".as_slice()).await.unwrap();
        std::os::unix::fs::symlink(&cached, own.join("resourcepacks/pack.zip")).unwrap();
        polyio::write(global.join("resourcepacks/pack.zip"), b"ours".as_slice())
            .await
            .unwrap();

        adopt_into_global(&own, &global).await;

        assert!(!global.join("resourcepacks/pack (2).zip").exists());
        assert!(
            own.join("resourcepacks/pack.zip")
                .symlink_metadata()
                .is_err()
        );
        assert!(cached.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_copy_of_a_linked_shared_pack_is_dropped() {
        let root = polyio::testing::ScratchDir::new("adopt_linked_copy");
        let (own, global) = (root.path().join("own"), root.path().join("global"));
        polyio::create_dir_all(own.join("resourcepacks"))
            .await
            .unwrap();
        polyio::create_dir_all(global.join("resourcepacks"))
            .await
            .unwrap();
        let cached = root.path().join("cached.zip");
        polyio::write(&cached, b"mine".as_slice()).await.unwrap();
        std::os::unix::fs::symlink(&cached, global.join("resourcepacks/pack.zip")).unwrap();
        polyio::write(own.join("resourcepacks/pack.zip"), b"mine".as_slice())
            .await
            .unwrap();

        adopt_into_global(&own, &global).await;

        assert!(!global.join("resourcepacks/pack (2).zip").exists());
        assert!(!own.join("resourcepacks/pack.zip").exists());
        assert!(cached.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pack_the_shared_link_points_at_is_kept() {
        let root = polyio::testing::ScratchDir::new("adopt_link_to_own");
        let (own, global) = (root.path().join("own"), root.path().join("global"));
        polyio::create_dir_all(own.join("resourcepacks"))
            .await
            .unwrap();
        polyio::create_dir_all(global.join("resourcepacks"))
            .await
            .unwrap();
        let mine = own.join("resourcepacks/pack.zip");
        polyio::write(&mine, b"mine".as_slice()).await.unwrap();
        std::os::unix::fs::symlink(&mine, global.join("resourcepacks/pack.zip")).unwrap();

        adopt_into_global(&own, &global).await;

        assert_eq!(
            std::fs::read(global.join("resourcepacks/pack (2).zip")).unwrap(),
            b"mine"
        );
    }

    #[tokio::test]
    async fn stale_notes_go_but_the_folder_is_left_alone() {
        let root = polyio::testing::ScratchDir::new("stale_notes");
        let dir = root.path();

        for folder in ["mods", "resourcepacks", "shaderpacks"] {
            let sub = dir.join(folder);
            polyio::create_dir_all(&sub).await.unwrap();
            polyio::write(sub.join(EMPTY_NOTE_NAME), b"stale".as_slice())
                .await
                .unwrap();
            polyio::write(sub.join("keep.jar"), b"jar".as_slice())
                .await
                .unwrap();
        }

        drop_stale_notes(&[dir], false).await;

        for folder in ["mods", "resourcepacks", "shaderpacks"] {
            let sub = dir.join(folder);
            assert!(!sub.join(EMPTY_NOTE_NAME).exists(), "{folder}");
            assert!(sub.join("keep.jar").exists(), "{folder}");
        }

        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn a_swapped_mods_folder_keeps_its_note() {
        let root = polyio::testing::ScratchDir::new("swapped_note");
        let dir = root.path();

        let mods = dir.join("mods");
        let packs = dir.join("resourcepacks");
        polyio::create_dir_all(&mods).await.unwrap();
        polyio::create_dir_all(&packs).await.unwrap();
        polyio::write(mods.join(EMPTY_NOTE_NAME), b"stale".as_slice())
            .await
            .unwrap();
        polyio::write(packs.join(EMPTY_NOTE_NAME), b"stale".as_slice())
            .await
            .unwrap();

        drop_stale_notes(&[dir], true).await;

        assert!(mods.join(EMPTY_NOTE_NAME).exists());
        assert!(!packs.join(EMPTY_NOTE_NAME).exists());

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn ownership_spans_the_manifest_and_the_database() {
        let manifest = manifest_of(1, &["mods/from_manifest.jar", "shaderpacks/bsl.zip"]);
        let linked = Vec::new();

        let ours = ours_in_folder(ContentType::Mod, &linked, Some(&manifest));

        assert!(ours.contains("from_manifest.jar"));
        assert!(!ours.contains("bsl.zip"));
    }
}
