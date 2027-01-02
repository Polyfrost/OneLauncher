use std::collections::HashSet;

use serde_json::Value;

use crate::ctx::ContentCtx;
use crate::packages::dependencies::artifact_path;
use crate::packages::local_manifest::{JarModId, read_jar_mod_id};

pub const FABRIC_DEP_OVERRIDES: &str = "config/fabric_loader_dependencies.json";

#[derive(Debug, Default)]
pub struct MinecraftFit {
    mc_version: String,
    overridden: HashSet<String>,
}

impl MinecraftFit {
    pub async fn load(folder_name: &str, mc_version: &str) -> Self {
        let overridden = match oneclient_common::paths::clusters_dir() {
            Ok(clusters) => {
                let path = clusters.join(folder_name).join(FABRIC_DEP_OVERRIDES);
                polyio::read(&path)
                    .await
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .map(|json| overridden_mods(&json))
                    .unwrap_or_default()
            }
            Err(_) => HashSet::new(),
        };
        Self {
            mc_version: mc_version.to_owned(),
            overridden,
        }
    }

    #[must_use]
    pub fn allows(&self, id: &JarModId) -> bool {
        self.overridden.contains(&id.id) || id.runs_on(&self.mc_version)
    }

    pub(crate) async fn allows_artifact(&self, hash: &str, ctx: &ContentCtx) -> bool {
        let Some(jar) = artifact_path(hash, ctx).await else {
            return true;
        };
        read_jar_mod_id(&jar)
            .await
            .is_none_or(|id| self.allows(&id))
    }
}

fn overridden_mods(json: &Value) -> HashSet<String> {
    let Some(overrides) = json.get("overrides").and_then(Value::as_object) else {
        return HashSet::new();
    };
    overrides
        .iter()
        .filter(|(_, changes)| {
            changes.get("depends").is_some()
                || ["-depends", "+depends"].iter().any(|kind| {
                    changes
                        .get(kind)
                        .and_then(|depends| depends.get("minecraft"))
                        .is_some()
                })
        })
        .map(|(id, _)| id.clone())
        .collect()
}
