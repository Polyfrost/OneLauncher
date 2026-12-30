use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use oneclient_db::dao::cluster_bisect as bisect_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use oneclient_db::models::{BundleTrackedArtifactRow, OverrideType};
use polyio::normalize_hash;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::bundles::install::{detach_artifact, taken_bundle_names};
use crate::bundles::types::{BundleArchive, BundleFile, BundleFileKind, BundleUpdateCheckResult};
use crate::bundles::updates::{past, time_left};
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::modpacks::{MODPACK_BUNDLE_NAME, is_imported_bundle};
use crate::packages::dependencies::artifact_path;
use crate::packages::mod_meta::{ModMeta, Ranges, read_mod};
use crate::packages::store::PackageStore;
use crate::packages::types::LinkedArtifactInfo;
use oneclient_common::domain::ContentType;

static RECORD: Mutex<()> = Mutex::const_new(());

const PIN_CHECK_BUDGET: Duration = Duration::from_secs(15);

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PackSwaps {
    pub(crate) swapped: BTreeSet<String>,
    pub(crate) kept: BTreeSet<(String, String)>,
    clashes: Clashes,
    unfit: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Clashes {
    seen: u64,
    copies: BTreeSet<(String, String)>,
}

impl PackSwaps {
    pub(crate) async fn load(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<Self> {
        let saved = flag_dao::get(&ctx.db, cluster_id, ClusterFlag::PackSwaps).await?;
        Ok(saved
            .and_then(|saved| serde_json::from_str(&saved).ok())
            .unwrap_or_default())
    }

    pub(crate) async fn update(
        cluster_id: i64,
        ctx: &ContentCtx,
        change: impl FnOnce(&mut Self),
    ) -> ContentResult<()> {
        let _record = RECORD.lock().await;
        let before = Self::load(cluster_id, ctx).await?;
        let mut after = before.clone();
        change(&mut after);
        if after != before {
            let value = serde_json::to_string(&after).unwrap_or_default();
            flag_dao::set(&ctx.db, cluster_id, ClusterFlag::PackSwaps, Some(&value)).await?;
        }
        Ok(())
    }

    pub(crate) async fn load_current(
        cluster_id: i64,
        archives: &[BundleArchive],
        ctx: &ContentCtx,
    ) -> ContentResult<Self> {
        let mut record = Self::load(cluster_id, ctx).await?;
        if !record.clashes.copies.is_empty()
            && record.clashes.seen != seen(cluster_id, archives, ctx).await?
        {
            record.clashes = Clashes::default();
        }
        Ok(record)
    }

    pub(crate) fn keeps(&self, hash: &str, version_id: &str) -> bool {
        let copy = (hash.to_string(), version_id.to_string());
        self.kept.contains(&copy) || self.clashes.copies.contains(&copy)
    }
}

pub(crate) async fn replaceable_again(
    cluster_id: i64,
    record: &PackSwaps,
    ctx: &ContentCtx,
) -> ContentResult<Vec<String>> {
    if record.swapped.is_empty() {
        return Ok(Vec::new());
    }
    let (pack, bundled): (Vec<_>, Vec<_>) = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
        .await?
        .into_iter()
        .partition(|row| is_pack_bundle(row.bundle_name.as_deref()));
    Ok(pack
        .into_iter()
        .filter(|row| {
            row.enabled == 0
                && row
                    .package_id
                    .as_ref()
                    .is_some_and(|id| record.swapped.contains(id))
                && !bundled
                    .iter()
                    .any(|other| other.package_id == row.package_id)
                && !record
                    .clashes
                    .copies
                    .iter()
                    .any(|(hash, _)| *hash == row.hash)
        })
        .map(|row| row.hash)
        .collect())
}

pub(crate) async fn is_replaced(
    cluster_id: i64,
    package_id: &str,
    ctx: &ContentCtx,
) -> ContentResult<bool> {
    let record = PackSwaps::load(cluster_id, ctx).await?;
    if !record.swapped.contains(package_id) {
        return Ok(false);
    }
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    Ok(tracked.iter().any(|row| {
        row.package_id.as_deref() == Some(package_id) && !is_pack_bundle(row.bundle_name.as_deref())
    }))
}

async fn seen(cluster_id: i64, archives: &[BundleArchive], ctx: &ContentCtx) -> ContentResult<u64> {
    let mut on: Vec<String> = PackageStore::list_linked_artifacts(cluster_id, ctx)
        .await?
        .into_iter()
        .filter(|info| info.enabled)
        .map(|info| info.hash)
        .collect();
    on.sort_unstable();
    let taken: BTreeSet<String> = taken_bundle_names(cluster_id, archives, ctx)
        .await?
        .into_iter()
        .collect();
    let shipped: BTreeSet<(String, String)> = archives
        .iter()
        .flat_map(|archive| &archive.manifest.files)
        .map(|file| (file.kind.package_id(), file.kind.bundle_version_id()))
        .collect();
    let mut hasher = DefaultHasher::new();
    (on, taken, shipped).hash(&mut hasher);
    Ok(hasher.finish())
}

pub(crate) fn is_pack_bundle(bundle_name: Option<&str>) -> bool {
    bundle_name.is_some_and(|name| name == MODPACK_BUNDLE_NAME || is_imported_bundle(name))
}

struct Swap {
    project_id: String,
    old: Vec<ModMeta>,
    new: Option<ModMeta>,
}

pub(crate) async fn drop_clashing_swaps(
    cluster_id: i64,
    check: &mut BundleUpdateCheckResult,
    outdated: &HashSet<String>,
    archives: &[BundleArchive],
    deadline: Option<Instant>,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let pack: HashSet<String> = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
        .await?
        .into_iter()
        .filter(|row| is_pack_bundle(row.bundle_name.as_deref()) && outdated.contains(&row.hash))
        .map(|row| row.hash)
        .collect();
    if pack.is_empty() {
        return Ok(());
    }
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let mut replaced: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for addition in &check.additions_available {
        let BundleFileKind::Managed {
            project_id,
            version_id,
            ..
        } = &addition.new_file.kind
        else {
            continue;
        };
        for copy in linked.iter().filter(|info| pack.contains(&info.hash)) {
            if copy.project_id.as_ref() == Some(project_id) {
                replaced
                    .entry(project_id.clone())
                    .or_default()
                    .push((copy.hash.clone(), version_id.clone()));
            }
        }
    }
    if replaced.is_empty() {
        return Ok(());
    }

    let clashing = if past(deadline) {
        None
    } else {
        let reading = clashing_swaps(check, &linked, outdated, &replaced, ctx);
        let budget = deadline.map_or(Duration::MAX, |_| PIN_CHECK_BUDGET);
        tokio::time::timeout(time_left(deadline).min(budget), reading)
            .await
            .ok()
    };
    let held_back = |project_id: &str| {
        replaced.contains_key(project_id)
            && clashing
                .as_ref()
                .is_none_or(|clashing| clashing.contains(project_id))
    };
    check
        .additions_available
        .retain(|addition| !held_back(&addition.new_file.kind.package_id()));
    let Some(clashing) = clashing else {
        tracing::warn!(
            cluster_id,
            "ran out of time checking bundle builds against the pack's mods, keeping the pack's copies"
        );
        return Ok(());
    };
    tracing::info!(
        cluster_id,
        ?clashing,
        "checked which of the pack's copies the bundles can replace"
    );
    let copies: Vec<(String, String)> = replaced
        .into_iter()
        .filter(|(project_id, _)| clashing.contains(project_id))
        .flat_map(|(_, copies)| copies)
        .collect();
    if copies.is_empty() {
        return Ok(());
    }
    let seen = seen(cluster_id, archives, ctx).await?;
    PackSwaps::update(cluster_id, ctx, |record| {
        if record.clashes.seen != seen {
            record.clashes = Clashes::default();
        }
        record.clashes.seen = seen;
        record.clashes.copies.extend(copies);
    })
    .await
}

async fn clashing_swaps(
    check: &BundleUpdateCheckResult,
    linked: &[LinkedArtifactInfo],
    outdated: &HashSet<String>,
    replaced: &HashMap<String, Vec<(String, String)>>,
    ctx: &ContentCtx,
) -> HashSet<String> {
    let enabled = |hash: &str| linked.iter().any(|info| info.enabled && info.hash == hash);
    let mut leaving: HashSet<&str> = HashSet::new();
    let mut staying = Vec::new();
    let mut swaps = Vec::new();
    for update in &check.updates_available {
        leaving.insert(&update.installed_hash);
        if enabled(&update.installed_hash) {
            staying.extend(read_file(&update.new_file, ctx).await);
        }
    }
    for addition in &check.additions_available {
        let project_id = addition.new_file.kind.package_id();
        let mut old = Vec::new();
        for copy in linked {
            if outdated.contains(&copy.hash) && copy.project_id.as_ref() == Some(&project_id) {
                leaving.insert(&copy.hash);
                if copy.enabled {
                    old.extend(read_hash(&copy.hash, ctx).await);
                }
            }
        }
        let new = read_file(&addition.new_file, ctx).await;
        if replaced.contains_key(&project_id) {
            swaps.push(Swap {
                project_id,
                old,
                new,
            });
        } else {
            staying.extend(new);
        }
    }
    for info in linked {
        if info.enabled
            && info.content_type == ContentType::Mod
            && !leaving.contains(info.hash.as_str())
        {
            staying.extend(read_hash(&info.hash, ctx).await);
        }
    }

    settle_clashes(swaps, staying)
}

fn settle_clashes(mut swaps: Vec<Swap>, mut staying: Vec<ModMeta>) -> HashSet<String> {
    let mut clashing = HashSet::new();
    while let Some(index) = first_clash(&swaps, &staying) {
        let swap = swaps.swap_remove(index);
        staying.extend(swap.old);
        clashing.insert(swap.project_id);
    }
    clashing
}

fn first_clash(swaps: &[Swap], staying: &[ModMeta]) -> Option<usize> {
    swaps.iter().enumerate().position(|(index, swap)| {
        let Some(new) = &swap.new else {
            return true;
        };
        let others = swaps
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .filter_map(|(_, other)| other.new.as_ref());
        staying
            .iter()
            .chain(others)
            .any(|other| rejects(new, other) || rejects(other, new))
    })
}

fn rejects(meta: &ModMeta, other: &ModMeta) -> bool {
    std::iter::once(&other.id).chain(&other.provides).any(|id| {
        let matches = |ranges: &Ranges| {
            ranges
                .get(id)
                .map(|any_of| any_of.iter().any(|range| range.test(&other.version)))
        };
        matches(&meta.depends) == Some(false) || matches(&meta.breaks) == Some(true)
    })
}

async fn read_file(file: &BundleFile, ctx: &ContentCtx) -> Option<ModMeta> {
    let sha1 = match &file.kind {
        BundleFileKind::Managed { sha1, .. } => sha1,
        BundleFileKind::External { file, .. } => &file.sha1,
    };
    read_hash(&normalize_hash(sha1), ctx).await
}

async fn read_hash(hash: &str, ctx: &ContentCtx) -> Option<ModMeta> {
    read_mod(&artifact_path(hash, ctx).await?, hash).await
}

pub(crate) async fn keep_one_copy(
    cluster_id: i64,
    package_id: &str,
    from_pack: bool,
    turned_down: Vec<String>,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    if bisect_dao::is_active(&ctx.db, cluster_id).await? {
        return Ok(());
    }
    let others: Vec<BundleTrackedArtifactRow> =
        bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
            .await?
            .into_iter()
            .filter(|row| {
                row.package_id.as_deref() == Some(package_id)
                    && is_pack_bundle(row.bundle_name.as_deref()) != from_pack
            })
            .collect();
    if others.is_empty() && !from_pack {
        return Ok(());
    }
    for other in others.iter().filter(|other| other.enabled != 0) {
        PackageStore::set_artifact_enabled_to(cluster_id, &other.hash, false, ctx).await?;
    }
    if from_pack {
        let installed = others.into_iter().filter_map(|other| other.bundle_name);
        for name in installed.chain(turned_down) {
            let off = OverrideType::Disabled;
            bundle_dao::save_override(&ctx.db, cluster_id, &name, package_id, off).await?;
        }
    }
    PackSwaps::update(cluster_id, ctx, |record| {
        if from_pack {
            record.swapped.remove(package_id);
        } else {
            record.swapped.insert(package_id.to_string());
        }
    })
    .await
}

pub(crate) async fn restore_pack_copies(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<()> {
    let record = PackSwaps::load(cluster_id, ctx).await?;
    if record.swapped.is_empty() || bisect_dao::is_active(&ctx.db, cluster_id).await? {
        return Ok(());
    }

    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let (pack, bundled): (Vec<_>, Vec<_>) = tracked
        .iter()
        .partition(|row| is_pack_bundle(row.bundle_name.as_deref()));
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let mut done = Vec::new();
    let mut returning = HashMap::new();
    for project_id in &record.swapped {
        let is_project =
            |row: &&&BundleTrackedArtifactRow| row.package_id.as_ref() == Some(project_id);
        let unwanted = overrides.iter().any(|row| {
            row.package_id == *project_id
                && matches!(
                    OverrideType::parse(&row.override_type),
                    Some(OverrideType::Disabled | OverrideType::Removed)
                )
        });
        if unwanted || bundled.iter().any(|row| is_project(&row)) {
            continue;
        }
        done.push(project_id);
        let on = linked
            .iter()
            .any(|info| info.enabled && info.project_id.as_ref() == Some(project_id));
        let newest = pack
            .iter()
            .filter(is_project)
            .filter_map(|row| linked.iter().find(|info| info.hash == row.hash))
            .max_by_key(|info| &info.published_at);
        if let Some(copy) = newest.filter(|_| !on) {
            returning.insert(project_id.clone(), copy.hash.clone());
        }
    }

    let mut on: BTreeSet<&String> = linked
        .iter()
        .filter(|info| info.enabled)
        .map(|info| &info.hash)
        .collect();
    let mut unfit = 0;
    if !returning.is_empty() {
        if fingerprint(&on, returning.values()) == record.unfit {
            return Ok(());
        }
        let reading = async {
            let mut staying = Vec::new();
            for info in &linked {
                if info.enabled && info.content_type == ContentType::Mod {
                    staying.extend(read_hash(&info.hash, ctx).await);
                }
            }
            let mut swaps = Vec::new();
            for (project_id, hash) in &returning {
                swaps.push(Swap {
                    project_id: project_id.clone(),
                    old: Vec::new(),
                    new: read_hash(hash, ctx).await,
                });
            }
            settle_clashes(swaps, staying)
        };
        let Ok(clashing) = tokio::time::timeout(PIN_CHECK_BUDGET, reading).await else {
            tracing::warn!(cluster_id, "ran out of time checking the pack's copies");
            return Ok(());
        };
        let mut waiting = Vec::new();
        for (project_id, hash) in &returning {
            if clashing.contains(project_id) {
                waiting.push(hash);
                continue;
            }
            PackageStore::set_artifact_enabled_to(cluster_id, hash, true, ctx).await?;
            on.insert(hash);
        }
        done.retain(|project_id| !clashing.contains(*project_id));
        if !waiting.is_empty() {
            unfit = fingerprint(&on, waiting.into_iter());
        }
    }
    PackSwaps::update(cluster_id, ctx, |record| {
        record.unfit = unfit;
        for project_id in done {
            record.swapped.remove(project_id);
        }
    })
    .await
}

fn fingerprint<'a>(on: &BTreeSet<&String>, returning: impl Iterator<Item = &'a String>) -> u64 {
    let mut hasher = DefaultHasher::new();
    (on, returning.collect::<BTreeSet<_>>()).hash(&mut hasher);
    hasher.finish()
}

pub(crate) async fn undo_swaps(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<()> {
    let record = PackSwaps::load(cluster_id, ctx).await?;
    if record == PackSwaps::default() {
        return Ok(());
    }
    let (pack, bundled): (Vec<_>, Vec<_>) = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
        .await?
        .into_iter()
        .partition(|row| is_pack_bundle(row.bundle_name.as_deref()));
    let mut undone = Vec::new();
    for row in bundled.iter().filter(|row| row.enabled != 0) {
        let Some(project_id) = row
            .package_id
            .as_ref()
            .filter(|id| record.swapped.contains(*id))
        else {
            continue;
        };
        detach_artifact(cluster_id, &row.hash, ctx).await?;
        for copy in pack
            .iter()
            .filter(|copy| copy.package_id.as_ref() == Some(project_id))
        {
            PackageStore::set_artifact_enabled_to(cluster_id, &copy.hash, true, ctx).await?;
        }
        undone.push(project_id);
    }
    PackSwaps::update(cluster_id, ctx, |record| {
        record.kept.clear();
        record.clashes = Clashes::default();
        for project_id in undone {
            record.swapped.remove(project_id);
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundles::types::{BundleFileType, BundlePackageAddition};
    use crate::packages::PackageProviderRegistry;
    use oneclient_common::domain::{GameLoader, ProviderId};
    use oneclient_db::dao::{artifact as artifact_dao, cluster as cluster_dao};
    use oneclient_db::models::NewCluster;

    fn addition(cluster_id: i64, project_id: &str) -> BundlePackageAddition {
        BundlePackageAddition {
            cluster_id,
            bundle_name: "Bundle".to_string(),
            new_file: BundleFile {
                enabled: true,
                hidden: false,
                path: format!("mods/{project_id}.jar"),
                size: 1,
                file_type: BundleFileType::Normal,
                kind: BundleFileKind::Managed {
                    provider: ProviderId::Modrinth,
                    project_id: project_id.to_string(),
                    version_id: "new".to_string(),
                    sha1: "b".repeat(40),
                },
            },
        }
    }

    #[tokio::test]
    async fn a_pin_check_out_of_time_keeps_the_pack_copy_and_decides_nothing() {
        let dir = polyio::tempdir().await.unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = ContentCtx::new(
            oneclient_db::connect(dir.dir_path().join("test.db"))
                .await
                .unwrap(),
            oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
            oneclient_events::EventBus::new(tx),
            PackageProviderRegistry::new(),
            Default::default(),
        );
        let cluster = NewCluster {
            name: "Pack",
            folder_name: "pack",
            mc_version: "1.21.1",
            mc_loader: GameLoader::Fabric as i64,
            mc_loader_version: None,
            setting_profile_name: None,
            stage: 0,
            kind: 0,
            user_created: 1,
            description: None,
            tags: "[]",
            cover_path: None,
        };
        let id = cluster_dao::insert(&ctx.db, &cluster).await.unwrap().id;
        let hash = "a".repeat(40);
        let provider = ProviderId::Modrinth as i64;
        artifact_dao::insert_artifact(&ctx.db, &hash, 0, "sodium.jar", "sodium.jar", Some(1))
            .await
            .unwrap();
        artifact_dao::upsert_provider_release(
            &ctx.db, provider, "sodium", "old", &hash, "Sodium", "1", None, "[]", "[]",
        )
        .await
        .unwrap();
        artifact_dao::link_cluster_artifact(&ctx.db, id, &hash, "sodium.jar")
            .await
            .unwrap();
        bundle_dao::track_bundle_artifact(&ctx.db, id, &hash, MODPACK_BUNDLE_NAME, "old", "sodium")
            .await
            .unwrap();
        let mut check = BundleUpdateCheckResult {
            cluster_id: id,
            additions_available: vec![addition(id, "sodium"), addition(id, "polydium")],
            ..Default::default()
        };

        drop_clashing_swaps(
            id,
            &mut check,
            &[hash].into(),
            &[],
            Some(Instant::now()),
            &ctx,
        )
        .await
        .unwrap();

        let left: Vec<String> = check
            .additions_available
            .iter()
            .map(|addition| addition.new_file.kind.package_id())
            .collect();
        assert_eq!(left, ["polydium"]);
        assert_eq!(
            PackSwaps::load(id, &ctx).await.unwrap(),
            PackSwaps::default()
        );
    }
}
