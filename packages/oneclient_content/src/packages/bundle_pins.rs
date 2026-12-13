use std::path::Path;

use polyio::normalize_hash;
use serde_json::Value;
use tokio::sync::OnceCell;

use oneclient_common::domain::ContentType;
use oneclient_common::paths;
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::models::{ArtifactRow, BundleTrackedArtifactRow, ClusterRow};

use crate::ctx::ContentCtx;
use crate::error::{ContentError, ContentResult};
use crate::packages::PackageError;
use crate::packages::fabric_version;
use crate::packages::local_manifest::{
    FabricDepends, JarModId, dependency_map, read_fabric_depends, read_jar_mod_id,
};
use crate::packages::provider::PackageProvider;
use crate::packages::store::{PackageStore, artifact_absolute_path};

const DEPENDENCY_OVERRIDES: &str = "config/fabric_loader_dependencies.json";

pub struct BundlePins<'a> {
    folder_name: String,
    hashes: Vec<String>,
    mods: OnceCell<Vec<JarModId>>,
    overrides: OnceCell<Option<Value>>,
    ctx: &'a ContentCtx,
}

impl<'a> BundlePins<'a> {
    #[must_use]
    pub fn new(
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

    pub async fn load(cluster_id: i64, ctx: &'a ContentCtx) -> ContentResult<Self> {
        let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
        let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
        Ok(Self::new(&cluster, &tracked, ctx))
    }

    pub async fn fits(
        &self,
        provider: &dyn PackageProvider,
        project_id: &str,
        version_id: &str,
    ) -> ContentResult<bool> {
        if self.hashes.is_empty() {
            return Ok(true);
        }
        let project = provider.get_project(project_id, self.ctx).await?;
        if project.content_type != ContentType::Mod {
            return Ok(true);
        }
        let version = provider
            .get_version(project_id, version_id, self.ctx)
            .await?;
        let file = version.primary_file().ok_or(PackageError::NoPrimaryFile)?;
        let cached = artifact_dao::get_artifact_by_hash(&self.ctx.db, &normalize_hash(&file.sha1))
            .await?
            .filter(|row| artifact_absolute_path(&row.path).is_ok_and(|path| path.exists()));
        let artifact = match cached {
            Some(row) => row,
            None => {
                PackageStore::download_and_cache(
                    provider.id(),
                    &project,
                    &version,
                    false,
                    None,
                    self.ctx,
                )
                .await?
            }
        };
        match self.check_artifact(&project.name, &artifact).await {
            Ok(()) => Ok(true),
            Err(ContentError::Package(PackageError::BundlePinMismatch { .. })) => {
                tracing::debug!(
                    project_id,
                    version_id,
                    "version pins another build of a bundled mod"
                );
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    pub async fn check_artifact(&self, name: &str, artifact: &ArtifactRow) -> ContentResult<()> {
        if artifact.content_type != ContentType::Mod as i64 || self.hashes.is_empty() {
            return Ok(());
        }
        self.check(name, &artifact_absolute_path(&artifact.path)?)
            .await
    }

    #[tracing::instrument(level = "debug", skip(self), fields(jar = %jar.display()))]
    pub async fn check(&self, name: &str, jar: &Path) -> ContentResult<()> {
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
                    let cached = match PackageStore::cached_artifact(hash, self.ctx).await {
                        Ok(Some(cached)) => cached,
                        Ok(None) => continue,
                        Err(err) => {
                            tracing::debug!(%err, hash, "bundle artifact unreadable for pin check");
                            continue;
                        }
                    };
                    if let Some(jar) = read_jar_mod_id(&cached.path).await {
                        mods.push(jar);
                    }
                }
                mods
            })
            .await
    }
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
