use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::Value;
use tokio::sync::OnceCell;

use oneclient_common::domain::ContentType;
use oneclient_common::paths;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::models::{ArtifactRow, BundleTrackedArtifactRow, ClusterRow};

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::PackageError;
use crate::packages::fabric_version;
use crate::packages::local_manifest::{
    FabricDepends, JarModId, dependency_map, read_fabric_depends, read_jar_mod_id,
};
use crate::packages::store::{PackageStore, artifact_absolute_path};

const DEPENDENCY_OVERRIDES: &str = "config/fabric_loader_dependencies.json";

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
            hashes: tracked
                .iter()
                .filter(|row| row.enabled != 0)
                .map(|row| row.hash.clone())
                .collect(),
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
        let Some((mod_id, mut depends)) = read_fabric_depends(jar).await else {
            return Ok(());
        };
        if let Some(overrides) = self.overrides().await {
            apply_overrides(overrides, &mod_id, &mut depends);
        }
        if depends.is_empty() {
            return Ok(());
        }

        for bundled in self.bundled_mods().await {
            let (Some(present), Some(predicates)) = (&bundled.version, depends.get(&bundled.id))
            else {
                continue;
            };
            if !predicates.is_empty()
                && !predicates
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
                    if let Some(jar) = bundled_mod_id(hash, self.ctx).await {
                        mods.push(jar);
                    }
                }
                mods
            })
            .await
    }
}

static MOD_IDS: LazyLock<Mutex<HashMap<String, Option<JarModId>>>> = LazyLock::new(Mutex::default);

async fn bundled_mod_id(hash: &str, ctx: &ContentCtx) -> Option<JarModId> {
    if let Some(known) = MOD_IDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(hash)
    {
        return known.clone();
    }
    let cached = match PackageStore::cached_artifact(hash, ctx).await {
        Ok(Some(cached)) => cached,
        Ok(None) => return None,
        Err(err) => {
            tracing::debug!(%err, hash, "bundle artifact unreadable for pin check");
            return None;
        }
    };
    let jar = read_jar_mod_id(&cached.path).await;
    MOD_IDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(hash.to_owned(), jar.clone());
    jar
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
