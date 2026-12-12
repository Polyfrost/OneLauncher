use std::path::Path;

use tokio::sync::OnceCell;

use oneclient_common::domain::ContentType;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::models::ArtifactRow;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::PackageError;
use crate::packages::fabric_version;
use crate::packages::local_manifest::{JarModId, read_fabric_depends, read_jar_mod_id};
use crate::packages::store::{PackageStore, artifact_absolute_path};

pub struct BundlePins<'a> {
    hashes: Vec<String>,
    mods: OnceCell<Vec<JarModId>>,
    ctx: &'a ContentCtx,
}

impl<'a> BundlePins<'a> {
    pub async fn load(cluster_id: i64, ctx: &'a ContentCtx) -> ContentResult<Self> {
        let hashes = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
            .await?
            .into_iter()
            .filter(|row| row.enabled != 0)
            .map(|row| row.hash)
            .collect();
        Ok(Self {
            hashes,
            mods: OnceCell::new(),
            ctx,
        })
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
        let depends = read_fabric_depends(jar).await;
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
