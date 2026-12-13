use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use serde_json::Value;
use tokio::sync::OnceCell;

use oneclient_common::domain::ContentType;
use oneclient_common::paths;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::models::{ArtifactRow, BundleTrackedArtifactRow, ClusterRow};

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::PackageError;
use crate::packages::dependencies::artifact_path;
use crate::packages::fabric_version;
use crate::packages::local_manifest::{
    FabricDepends, JarModId, cached_jar_mod_id, dependency_map, known_jar_mod_id,
    read_fabric_depends,
};
use crate::packages::store::{PackageStore, artifact_absolute_path};

const DEPENDENCY_OVERRIDES: &str = "config/fabric_loader_dependencies.json";

const PLATFORM_IDS: [&str; 3] = ["minecraft", "fabricloader", "java"];

pub(crate) struct BundlePins<'a> {
    folder_name: String,
    hashes: Vec<String>,
    mods: OnceCell<Vec<JarModId>>,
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
            folder_name: cluster.folder_name.clone(),
            hashes: enabled_hashes(tracked).into_iter().collect(),
            mods: OnceCell::new(),
            overrides: OnceCell::new(),
            ctx,
        }
    }

    pub(crate) async fn load(cluster: &ClusterRow, ctx: &'a ContentCtx) -> ContentResult<Self> {
        let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster.id).await?;
        Ok(Self::new(cluster, &tracked, ctx))
    }

    pub(crate) async fn check_artifact(
        &self,
        name: &str,
        artifact: &ArtifactRow,
    ) -> ContentResult<()> {
        if artifact.content_type != ContentType::Mod as i64 || self.hashes.contains(&artifact.hash)
        {
            return Ok(());
        }
        self.check(name, &artifact_absolute_path(&artifact.path)?)
            .await
    }

    #[tracing::instrument(level = "debug", skip(self), fields(jar = %jar.display()))]
    pub(crate) async fn check(&self, name: &str, jar: &Path) -> ContentResult<()> {
        if self.hashes.is_empty() {
            return Ok(());
        }
        let Some(depends) = self.pinned_depends(jar).await else {
            return Ok(());
        };
        mismatch(name, &depends, self.bundled_mods().await)
    }

    async fn pinned_depends(&self, jar: &Path) -> Option<FabricDepends> {
        let (mod_id, mut depends) = read_fabric_depends(jar).await?;
        if let Some(overrides) = self.overrides().await {
            apply_overrides(overrides, &mod_id, &mut depends);
        }
        depends.retain(|id, predicates| {
            !PLATFORM_IDS.contains(&id.as_str())
                && !predicates.is_empty()
                && !predicates.iter().any(|predicate| predicate.trim() == "*")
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

    async fn bundled_mods(&self) -> &[JarModId] {
        self.mods
            .get_or_init(|| async {
                let mut mods = Vec::with_capacity(self.hashes.len());
                for hash in &self.hashes {
                    if let Some(id) = bundled_mod_id(hash, self.ctx).await {
                        mods.push(id);
                    }
                }
                mods
            })
            .await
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

async fn bundled_mod_id(hash: &str, ctx: &ContentCtx) -> Option<JarModId> {
    if let Some(known) = known_jar_mod_id(hash) {
        return known;
    }
    let jar = artifact_path(hash, ctx).await?;
    cached_jar_mod_id(hash, &jar).await
}

fn mismatch(name: &str, depends: &FabricDepends, bundled: &[JarModId]) -> ContentResult<()> {
    for bundled in bundled {
        let (Some(present), Some(predicates)) = (&bundled.version, depends.get(&bundled.id)) else {
            continue;
        };
        if !predicates
            .iter()
            .any(|predicate| fabric_version::satisfies(present, predicate))
        {
            return Err(PackageError::BundlePinMismatch {
                name: name.to_owned(),
                mod_id: bundled.id.clone(),
                wanted: predicates.join(" or "),
                present: present.clone(),
            }
            .into());
        }
    }
    Ok(())
}

#[tracing::instrument(level = "debug", skip(added, ctx), fields(added = added.len()))]
pub(crate) async fn pins_broken_by_bundle_files(
    cluster_id: i64,
    added: &[String],
    ctx: &ContentCtx,
) -> ContentResult<Vec<String>> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let pins = BundlePins::new(&cluster, &tracked, ctx);

    let mut changed = Vec::new();
    for hash in added.iter().filter(|hash| pins.hashes.contains(hash)) {
        if let Some(id) = bundled_mod_id(hash, ctx).await {
            changed.push(id);
        }
    }
    if changed.is_empty() {
        return Ok(Vec::new());
    }

    let bundle_hashes: HashSet<&str> = tracked.iter().map(|row| row.hash.as_str()).collect();
    let mut broken = Vec::new();
    for artifact in PackageStore::list_linked_artifacts(cluster_id, ctx).await? {
        if !artifact.enabled
            || artifact.content_type != ContentType::Mod
            || bundle_hashes.contains(artifact.hash.as_str())
        {
            continue;
        }
        let Some(jar) = artifact_path(&artifact.hash, ctx).await else {
            continue;
        };
        let Some(depends) = pins.pinned_depends(&jar).await else {
            continue;
        };
        let name = artifact
            .display_name
            .as_deref()
            .unwrap_or(&artifact.file_name);
        if let Err(err) = mismatch(name, &depends, &changed) {
            broken.push(err.to_string());
        }
    }
    Ok(broken)
}

fn apply_overrides(overrides: &Value, mod_id: &str, depends: &mut FabricDepends) {
    let Some(entry) = overrides
        .get("overrides")
        .and_then(|mods| mods.get(mod_id))
        .and_then(Value::as_object)
    else {
        return;
    };
    if let Some(replace) = entry.get("depends").and_then(Value::as_object) {
        *depends = dependency_map(replace);
    }
    if let Some(remove) = entry.get("-depends").and_then(Value::as_object) {
        for id in remove.keys() {
            depends.remove(id);
        }
    }
    if let Some(add) = entry.get("+depends").and_then(Value::as_object) {
        depends.extend(dependency_map(add));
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
        let pinned = || FabricDepends::from([("sodium".into(), vec!["=0.8.15".into()])]);

        let mut reeses = pinned();
        apply_overrides(&overrides, "reeses", &mut reeses);
        assert!(reeses.is_empty());

        let mut extra = pinned();
        apply_overrides(&overrides, "extra", &mut extra);
        assert_eq!(extra["sodium"], vec![">=0.8.14".to_string()]);

        let mut whole = pinned();
        apply_overrides(&overrides, "whole", &mut whole);
        assert!(!whole.contains_key("sodium"));

        let mut other = pinned();
        apply_overrides(&overrides, "other", &mut other);
        assert_eq!(other, pinned());
    }
}
