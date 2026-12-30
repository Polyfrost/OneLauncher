//! Older copies of bundled mods that a modpack brought. A bundle's newer build
//! goes in next to the pack's copy, which is only ever switched off, so it can
//! take over again once the bundle's build is gone.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use oneclient_db::dao::cluster_bisect as bisect_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use oneclient_db::models::{BundleTrackedArtifactRow, OverrideType};
use polyio::normalize_hash;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::bundles::install::detach_artifact;
use crate::bundles::types::{BundleFile, BundleFileKind, BundleUpdateCheckResult};
use crate::bundles::updates::{past, time_left};
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::modpacks::{MODPACK_BUNDLE_NAME, is_imported_bundle};
use crate::packages::dependencies::artifact_path;
use crate::packages::mod_meta::{ModMeta, Ranges, read_mod};
use crate::packages::store::PackageStore;
use crate::packages::types::LinkedArtifactInfo;
use oneclient_common::domain::ContentType;

/// Launches, checks and the user can all change the record at the same time
static RECORD: Mutex<()> = Mutex::const_new(());

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PackSwaps {
    /// Projects whose pack copy gives way to a bundle's build
    pub(crate) swapped: BTreeSet<String>,
    /// Pack copies that stay, each with the bundle version it was compared to
    pub(crate) kept: BTreeSet<(String, String)>,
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

    pub(crate) fn keeps(&self, hash: &str, version_id: &str) -> bool {
        self.kept
            .contains(&(hash.to_string(), version_id.to_string()))
    }
}

pub(crate) fn is_pack_bundle(bundle_name: Option<&str>) -> bool {
    bundle_name.is_some_and(|name| name == MODPACK_BUNDLE_NAME || is_imported_bundle(name))
}

struct Swap {
    project_id: String,
    old: Vec<ModMeta>,
    new: Option<ModMeta>,
}

/// Takes the additions out of `check` that would replace a pack's copy but do
/// not fit the other mods, or all of those when `deadline` comes first. The
/// files must be in the package cache already.
pub(crate) async fn drop_clashing_swaps(
    cluster_id: i64,
    check: &mut BundleUpdateCheckResult,
    outdated: &HashSet<String>,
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
    // The pack copies each addition would replace, with its version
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
        tokio::time::timeout(time_left(deadline), reading)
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
    PackSwaps::update(cluster_id, ctx, |record| {
        for (project_id, copies) in replaced {
            if clashing.contains(&project_id) {
                record.kept.extend(copies);
            } else {
                record.swapped.insert(project_id);
            }
        }
    })
    .await
}

/// Every bundle is looked at together, so mods that pin each other move together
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
                old.extend(read_hash(&copy.hash, ctx).await);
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

/// Whether `meta` declares that it cannot run next to `other`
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

/// Keeps one copy of every swapped mod on: the bundle's build while it is
/// installed, else the pack's. A mod the user switched off stays off.
pub(crate) async fn settle_pack_copies(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<()> {
    let record = PackSwaps::load(cluster_id, ctx).await?;
    if record.swapped.is_empty() || bisect_dao::is_active(&ctx.db, cluster_id).await? {
        return Ok(());
    }

    let from_pack: HashMap<String, bool> = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
        .await?
        .into_iter()
        .map(|row| (row.hash, is_pack_bundle(row.bundle_name.as_deref())))
        .collect();
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    for project_id in &record.swapped {
        let (pack, others): (Vec<_>, Vec<_>) = linked
            .iter()
            .filter(|info| info.project_id.as_ref() == Some(project_id))
            .partition(|info| from_pack.get(&info.hash) == Some(&true));
        if others.iter().any(|info| info.enabled) {
            for copy in pack.iter().filter(|info| info.enabled) {
                PackageStore::set_artifact_enabled_to(cluster_id, &copy.hash, false, ctx).await?;
            }
            continue;
        }
        let switched_off = overrides.iter().any(|row| {
            row.package_id == *project_id
                && OverrideType::parse(&row.override_type) == Some(OverrideType::Disabled)
        });
        if !switched_off
            && !others.iter().any(|info| from_pack.contains_key(&info.hash))
            && !pack.iter().any(|info| info.enabled)
            && let Some(copy) = pack.iter().max_by_key(|info| &info.published_at)
        {
            PackageStore::set_artifact_enabled_to(cluster_id, &copy.hash, true, ctx).await?;
        }
    }
    Ok(())
}

/// Leaves the pack copy on that the user switched on next to the bundle's build
pub(crate) async fn forget_swap(
    cluster_id: i64,
    project_id: &str,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let bundled_is_on = bundled_copies(cluster_id, ctx)
        .await?
        .iter()
        .any(|row| row.enabled != 0 && row.package_id.as_deref() == Some(project_id));
    if !bundled_is_on {
        return Ok(());
    }
    PackSwaps::update(cluster_id, ctx, |record| {
        record.swapped.remove(project_id);
    })
    .await
}

/// Puts the pack's own copies back before its files change. The next bundle
/// update decides again with the new files. A mod the user switched off keeps
/// its record.
pub(crate) async fn undo_swaps(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<()> {
    let record = PackSwaps::load(cluster_id, ctx).await?;
    if record == PackSwaps::default() {
        return Ok(());
    }
    let mut off = HashSet::new();
    for row in bundled_copies(cluster_id, ctx).await? {
        let Some(project_id) = row.package_id.filter(|id| record.swapped.contains(id)) else {
            continue;
        };
        if row.enabled != 0 {
            detach_artifact(cluster_id, &row.hash, ctx).await?;
        } else {
            off.insert(project_id);
        }
    }
    PackSwaps::update(cluster_id, ctx, |record| {
        record.kept.clear();
        record.swapped.retain(|id| off.contains(id));
    })
    .await
}

async fn bundled_copies(
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<Vec<BundleTrackedArtifactRow>> {
    let mut rows = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    rows.retain(|row| !is_pack_bundle(row.bundle_name.as_deref()));
    Ok(rows)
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

        drop_clashing_swaps(id, &mut check, &[hash].into(), Some(Instant::now()), &ctx)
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
