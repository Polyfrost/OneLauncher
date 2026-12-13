use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use serde_json::Value;
use tokio::sync::OnceCell;

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
use oneclient_db::dao::{artifact as artifact_dao, cluster_bundle as bundle_dao};
use oneclient_db::models::{ArtifactRow, BundleTrackedArtifactRow, ClusterRow};

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::PackageError;
use crate::packages::dependencies::artifact_path;
use crate::packages::duplicate_mods::{ModCopy, shadowed_bundle_copies};
use crate::packages::local_manifest::{JarModId, cached_jar_mod_id, known_jar_mod_id};
use crate::packages::mod_meta::version::Version;
use crate::packages::mod_meta::{Ranges, fabric_ranges, read_mod_without_nested};
use crate::packages::store::{PackageStore, artifact_absolute_path};

const DEPENDENCY_OVERRIDES: &str = "config/fabric_loader_dependencies.json";

const PLATFORM_IDS: [&str; 3] = ["minecraft", "fabricloader", "java"];

type Depends = Option<(String, Ranges)>;

static DEPENDS: Mutex<BTreeMap<String, Depends>> = Mutex::new(BTreeMap::new());

fn known_depends(hash: &str) -> Option<Depends> {
    DEPENDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(hash)
        .cloned()
}

async fn cached_depends(hash: &str, jar: &Path) -> Depends {
    if let Some(known) = known_depends(hash) {
        return known;
    }
    let read = read_mod_without_nested(jar, "")
        .await
        .filter(|meta| !meta.id.starts_with("library-"))
        .map(|meta| (meta.id, meta.depends));
    if read.is_some() || polyio::try_exists(jar).await.unwrap_or(false) {
        DEPENDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(hash.to_owned(), read.clone());
    }
    read
}

pub(crate) struct BundlePins<'a> {
    cluster_id: i64,
    folder_name: String,
    loader_picks_newer: bool,
    hashes: Vec<String>,
    owned: HashSet<String>,
    bundled: OnceCell<Vec<ModCopy>>,
    users: OnceCell<Vec<ModCopy>>,
    overrides: OnceCell<Option<Value>>,
    ctx: &'a ContentCtx,
}

impl<'a> BundlePins<'a> {
    #[must_use]
    pub(crate) fn new(
        cluster: &ClusterRow,
        tracked: &[BundleTrackedArtifactRow],
        ctx: &'a ContentCtx,
    ) -> Self {
        Self {
            cluster_id: cluster.id,
            folder_name: cluster.folder_name.clone(),
            loader_picks_newer: GameLoader::from_repr(cluster.mc_loader as u8)
                .is_some_and(|loader| matches!(loader, GameLoader::Fabric | GameLoader::Ornithe)),
            hashes: enabled_hashes(tracked).into_iter().collect(),
            owned: tracked.iter().map(|row| row.hash.clone()).collect(),
            bundled: OnceCell::new(),
            users: OnceCell::new(),
            overrides: OnceCell::new(),
            ctx,
        }
    }

    pub(crate) async fn load(cluster: &ClusterRow, ctx: &'a ContentCtx) -> ContentResult<Self> {
        let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster.id).await?;
        Ok(Self::new(cluster, &tracked, ctx))
    }

    #[tracing::instrument(level = "debug", skip(self, artifact), fields(hash = %artifact.hash))]
    pub(crate) async fn check_artifact(
        &self,
        name: &str,
        artifact: &ArtifactRow,
    ) -> ContentResult<()> {
        if self.hashes.is_empty()
            || artifact.content_type != ContentType::Mod as i64
            || self.owned.contains(&artifact.hash)
        {
            return Ok(());
        }
        let jar = artifact_absolute_path(&artifact.path)?;
        let Some(depends) = self.pinned_depends(&artifact.hash, &jar).await else {
            return Ok(());
        };
        let ids: HashSet<&str> = self
            .bundled()
            .await
            .iter()
            .filter_map(|copy| Some(copy.mod_id.as_ref()?.id.as_str()))
            .filter(|id| depends.contains_key(*id))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        mismatch(name, &depends, &self.used_at_launch(&ids, &artifact.hash).await)
    }

    async fn pinned_depends(&self, hash: &str, jar: &Path) -> Option<Ranges> {
        let (mod_id, mut depends) = cached_depends(hash, jar).await?;
        if let Some(overrides) = self.overrides().await {
            apply_overrides(overrides, &mod_id, &mut depends);
        }
        depends.retain(|id, predicates| {
            !PLATFORM_IDS.contains(&id.as_str())
                && !predicates.is_empty()
                && !predicates.iter().any(|predicate| predicate.is_any())
        });
        (!depends.is_empty()).then_some(depends)
    }

    async fn overrides(&self) -> Option<&Value> {
        self.overrides
            .get_or_init(|| async {
                let path = paths::cluster_dir(&self.folder_name)
                    .ok()?
                    .join(DEPENDENCY_OVERRIDES);
                let bytes = polyio::read(&path).await.ok()?;
                serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).ok()
            })
            .await
            .as_ref()
    }

    async fn bundled(&self) -> &[ModCopy] {
        self.bundled
            .get_or_init(|| async {
                let mut copies = Vec::with_capacity(self.hashes.len());
                for hash in &self.hashes {
                    copies.push(ModCopy {
                        hash: hash.clone(),
                        bundled: true,
                        mod_id: mod_id_of(hash, self.ctx).await,
                    });
                }
                copies
            })
            .await
    }

    async fn users(&self) -> &[ModCopy] {
        self.users
            .get_or_init(|| async {
                let Ok(linked) = PackageStore::list_linked_artifacts(self.cluster_id, self.ctx).await
                else {
                    return Vec::new();
                };
                let mut copies = Vec::new();
                for link in linked.into_iter().filter(|link| {
                    link.enabled
                        && link.content_type == ContentType::Mod
                        && !self.owned.contains(&link.hash)
                }) {
                    let mod_id = mod_id_of(&link.hash, self.ctx).await;
                    copies.push(ModCopy { hash: link.hash, bundled: false, mod_id });
                }
                copies
            })
            .await
    }

    async fn used_at_launch(&self, ids: &HashSet<&str>, checking: &str) -> Vec<JarModId> {
        let of_ids = |copy: &&ModCopy| {
            copy.mod_id
                .as_ref()
                .is_some_and(|id| ids.contains(id.id.as_str()))
        };
        let copies: Vec<ModCopy> = self
            .bundled()
            .await
            .iter()
            .chain(self.users().await.iter().filter(|copy| copy.hash != checking))
            .filter(of_ids)
            .map(|copy| ModCopy {
                hash: copy.hash.clone(),
                bundled: copy.bundled,
                mod_id: copy.mod_id.clone(),
            })
            .collect();
        let duplicates = shadowed_bundle_copies(&copies, self.loader_picks_newer);
        let mut seen = HashSet::new();
        copies
            .into_iter()
            .filter(|copy| {
                !duplicates.shadowed.contains(&copy.hash)
                    && !duplicates.outranked.contains(&copy.hash)
            })
            .filter_map(|copy| copy.mod_id)
            .filter(|id| seen.insert(id.id.clone()))
            .collect()
    }
}

fn enabled_hashes(tracked: &[BundleTrackedArtifactRow]) -> BTreeSet<String> {
    tracked
        .iter()
        .filter(|row| row.enabled != 0)
        .map(|row| row.hash.clone())
        .collect()
}

pub(crate) fn tracked_set_key(tracked: &[BundleTrackedArtifactRow]) -> String {
    let hashes: Vec<String> = enabled_hashes(tracked).into_iter().collect();
    polyio::sha1_bytes(hashes.join("\n").as_bytes())
}

async fn mod_id_of(hash: &str, ctx: &ContentCtx) -> Option<JarModId> {
    let id = match known_jar_mod_id(hash) {
        Some(known) => known,
        None => cached_jar_mod_id(hash, &artifact_path(hash, ctx).await?).await,
    };
    id.map(|id| JarModId { id: id.id.to_ascii_lowercase(), version: id.version })
}

fn mismatch(name: &str, depends: &Ranges, used: &[JarModId]) -> ContentResult<()> {
    for used in used {
        let (Some(present), Some(predicates)) = (&used.version, depends.get(&used.id)) else {
            continue;
        };
        let version = Version::parse(present);
        if !predicates.iter().any(|predicate| predicate.test(&version)) {
            return Err(PackageError::BundlePinMismatch {
                name: name.to_owned(),
                mod_id: used.id.clone(),
                wanted: predicates
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" or "),
                present: present.clone(),
            }
            .into());
        }
    }
    Ok(())
}

pub(crate) async fn check_enabling(
    cluster_id: i64,
    hash: &str,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let Some(artifact) = artifact_dao::get_artifact_by_hash(&ctx.db, hash).await? else {
        return Ok(());
    };
    if artifact.content_type != ContentType::Mod as i64 {
        return Ok(());
    }
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let name = artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, hash)
        .await?
        .map_or_else(|| artifact.file_name.clone(), |link| link.cluster_file_name);
    BundlePins::load(&cluster, ctx)
        .await?
        .check_artifact(&name, &artifact)
        .await
}

#[tracing::instrument(level = "debug", skip(added, ctx), fields(added = added.len()))]
pub(crate) async fn disable_mods_broken_by_bundle_files(
    cluster_id: i64,
    added: &[String],
    deadline: Option<Instant>,
    ctx: &ContentCtx,
) -> ContentResult<Vec<String>> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let pins = BundlePins::new(&cluster, &tracked, ctx);

    let mut changed = HashSet::new();
    for hash in added.iter().filter(|hash| pins.hashes.contains(hash)) {
        if let Some(id) = mod_id_of(hash, ctx).await {
            changed.insert(id.id);
        }
    }
    if changed.is_empty() {
        return Ok(Vec::new());
    }

    let mut broken = Vec::new();
    let mut unchecked = 0usize;
    for artifact in PackageStore::list_linked_artifacts(cluster_id, ctx).await? {
        if !artifact.enabled
            || artifact.content_type != ContentType::Mod
            || pins.owned.contains(&artifact.hash)
        {
            continue;
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline)
            && known_depends(&artifact.hash).is_none()
        {
            unchecked += 1;
            continue;
        }
        let Some(jar) = artifact_path(&artifact.hash, ctx).await else {
            continue;
        };
        let Some(depends) = pins.pinned_depends(&artifact.hash, &jar).await else {
            continue;
        };
        let name = artifact
            .display_name
            .as_deref()
            .unwrap_or(&artifact.file_name);
        let ids: HashSet<&str> = changed
            .iter()
            .map(String::as_str)
            .filter(|id| depends.contains_key(*id))
            .collect();
        if ids.is_empty() {
            continue;
        }
        let used = pins.used_at_launch(&ids, &artifact.hash).await;
        let Err(err) = mismatch(name, &depends, &used) else {
            continue;
        };
        match PackageStore::set_artifact_enabled_to(cluster_id, &artifact.hash, false, ctx).await {
            Ok(_) => broken.push(err.to_string()),
            Err(disable_err) => tracing::warn!(
                cluster_id,
                hash = %artifact.hash,
                error = %disable_err,
                "could not switch off a mod the bundle update broke"
            ),
        }
    }
    if unchecked > 0 {
        tracing::warn!(
            cluster_id,
            unchecked,
            "ran out of time checking mods against the updated bundle"
        );
    }
    Ok(broken)
}

fn apply_overrides(overrides: &Value, mod_id: &str, depends: &mut Ranges) {
    let Some(entry) = overrides
        .get("overrides")
        .and_then(|mods| mods.get(mod_id))
        .and_then(Value::as_object)
    else {
        return;
    };
    if let Some(replace) = entry.get("depends") {
        *depends = fabric_ranges(Some(replace));
    }
    if let Some(remove) = entry.get("-depends").and_then(Value::as_object) {
        for id in remove.keys() {
            depends.remove(&id.to_ascii_lowercase());
        }
    }
    if let Some(add) = entry.get("+depends") {
        depends.extend(fabric_ranges(Some(add)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_overrides_replace_remove_and_add() {
        let overrides: Value = serde_json::from_str(
            r#"{"version":1,"overrides":{
                "reeses":{"-depends":{"sodium":"*"}},
                "extra":{"+depends":{"sodium":">=0.8.14"}},
                "whole":{"depends":{"fabricloader":"*"}}
            }}"#,
        )
        .unwrap();
        let pinned = || fabric_ranges(Some(&serde_json::json!({"sodium": "=0.8.15"})));

        let mut reeses = pinned();
        apply_overrides(&overrides, "reeses", &mut reeses);
        assert!(reeses.is_empty());

        let mut extra = pinned();
        apply_overrides(&overrides, "extra", &mut extra);
        assert_eq!(extra["sodium"][0].to_string(), fabric_ranges(Some(&serde_json::json!({"sodium": ">=0.8.14"})))["sodium"][0].to_string());

        let mut whole = pinned();
        apply_overrides(&overrides, "whole", &mut whole);
        assert!(!whole.contains_key("sodium"));

        let mut other = pinned();
        apply_overrides(&overrides, "other", &mut other);
        assert_eq!(other, pinned());
    }
}
