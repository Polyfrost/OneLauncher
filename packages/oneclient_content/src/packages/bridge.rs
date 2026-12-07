use std::path::Path;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::models::ClusterRow;

use crate::ctx::ContentCtx;
use crate::packages::dependencies::base_game_version;
use crate::packages::local_manifest::{JarManifest, read_jarjar_mods};
use crate::packages::types::LinkedArtifactInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bridge {
    Kilt,
    Connector,
}

impl Bridge {
    #[must_use]
    pub const fn bit(self) -> i64 {
        match self {
            Self::Kilt => 1,
            Self::Connector => 2,
        }
    }

    #[must_use]
    pub const fn carrying(loader: GameLoader) -> Option<Self> {
        match loader {
            GameLoader::Forge | GameLoader::NeoForge => Some(Self::Kilt),
            GameLoader::Fabric => Some(Self::Connector),
            _ => None,
        }
    }

    /// The projects seeded into the `bridge_projects` table
    #[must_use]
    pub fn of_project(provider: ProviderId, project_id: &str) -> Option<Self> {
        match (provider, project_id) {
            (ProviderId::Modrinth, "t87XZEqv") => Some(Self::Kilt),
            (ProviderId::Modrinth, "u58R1TMW") | (ProviderId::CurseForge, "890127") => {
                Some(Self::Connector)
            }
            _ => None,
        }
    }

    fn of_mod(id: &str, manifest_text: Option<&str>) -> Option<Self> {
        match id.to_ascii_lowercase().as_str() {
            "kilt" => Some(Self::Kilt),
            "connectormod" => Some(Self::Connector),
            "connector" if manifest_text.is_some_and(is_sinytra) => Some(Self::Connector),
            _ => None,
        }
    }
}

fn is_sinytra(manifest_text: &str) -> bool {
    manifest_text
        .to_ascii_lowercase()
        .contains("github.com/sinytra/connector")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bridging {
    loader: GameLoader,
    legacy_forge: bool,
    bridges: i64,
}

impl Bridging {
    #[must_use]
    pub fn new(loader: GameLoader, mc_version: &str, bridges: i64) -> Self {
        Self {
            loader,
            legacy_forge: base_game_version(mc_version) == "1.20.1",
            bridges,
        }
    }

    #[must_use]
    pub fn none() -> Self {
        Self {
            loader: GameLoader::Vanilla,
            legacy_forge: false,
            bridges: 0,
        }
    }

    #[must_use]
    pub fn of(cluster: &ClusterRow) -> Self {
        Self::new(
            GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla),
            &cluster.mc_version,
            cluster.bridges,
        )
    }

    #[must_use]
    pub fn any(&self) -> bool {
        self.bridges != 0
    }

    #[must_use]
    pub fn with(mut self, bridge: Bridge) -> Self {
        self.bridges |= bridge.bit();
        self
    }

    fn has(&self, bridge: Bridge) -> bool {
        self.bridges & bridge.bit() != 0
    }

    pub(crate) fn loads_natively(&self, build: GameLoader) -> bool {
        self.loader.compatible_with(build)
            || (self.loader == GameLoader::NeoForge
                && build == GameLoader::Forge
                && self.legacy_forge)
    }

    pub(crate) fn carries(&self, build: GameLoader) -> bool {
        match self.loader {
            GameLoader::Fabric | GameLoader::Quilt => {
                self.has(Bridge::Kilt) && matches!(build, GameLoader::Forge | GameLoader::NeoForge)
            }
            GameLoader::NeoForge => self.has(Bridge::Connector) && build == GameLoader::Fabric,
            GameLoader::Forge => {
                self.has(Bridge::Connector) && build == GameLoader::Fabric && self.legacy_forge
            }
            _ => false,
        }
    }

    #[must_use]
    pub fn bridged_loader(
        &self,
        content_type: ContentType,
        loaders: &[GameLoader],
    ) -> Option<GameLoader> {
        if !self.any()
            || content_type != ContentType::Mod
            || loaders.iter().any(|loader| self.loads_natively(*loader))
        {
            return None;
        }
        loaders.iter().copied().find(|loader| self.carries(*loader))
    }

    #[must_use]
    pub fn bridged_loader_of(
        &self,
        content_type: ContentType,
        mc_loaders: Option<&str>,
    ) -> Option<GameLoader> {
        if !self.any() {
            return None;
        }
        let loaders: Vec<GameLoader> = mc_loaders
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default();
        self.bridged_loader(content_type, &loaders)
    }
}

#[must_use]
pub fn resolve_as(cluster: &ClusterRow, bridged: Option<GameLoader>) -> ClusterRow {
    match bridged {
        Some(loader) => ClusterRow {
            mc_loader: loader as i64,
            ..cluster.clone()
        },
        None => cluster.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackageKey {
    provider: Option<ProviderId>,
    id: String,
    bridge: Option<Bridge>,
}

impl PackageKey {
    #[must_use]
    pub fn new(provider: ProviderId, id: impl Into<String>, bridged: Option<GameLoader>) -> Self {
        Self {
            provider: Some(provider),
            id: id.into(),
            bridge: bridged.and_then(Bridge::carrying),
        }
    }

    #[must_use]
    pub fn native(provider: ProviderId, id: impl Into<String>) -> Self {
        Self::new(provider, id, None)
    }

    #[must_use]
    pub fn of(info: &LinkedArtifactInfo) -> Option<Self> {
        Some(Self::new(
            info.provider?,
            info.project_id.clone()?,
            info.bridged,
        ))
    }

    #[must_use]
    pub fn of_mod(id: &str, bridged: Option<GameLoader>) -> Self {
        Self {
            provider: None,
            id: id.to_lowercase(),
            bridge: bridged.and_then(Bridge::carrying),
        }
    }

    #[must_use]
    pub fn bridge(&self) -> Option<Bridge> {
        self.bridge
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

pub async fn jar_bridge(jar: &Path, manifest: &JarManifest) -> Option<Bridge> {
    match manifest.mod_id.as_deref() {
        Some(id) if manifest.loaders.contains(&GameLoader::Fabric) => {
            Bridge::of_mod(id, None).filter(|bridge| *bridge == Bridge::Kilt)
        }
        Some(id) => Bridge::of_mod(id, None).filter(|bridge| *bridge == Bridge::Connector),
        None => read_jarjar_mods(jar)
            .await
            .iter()
            .find_map(|(id, text)| Bridge::of_mod(&id.id, Some(text))),
    }
}

pub(crate) async fn record_jar_bridge(
    hash: &str,
    jar: &Path,
    manifest: &JarManifest,
    ctx: &ContentCtx,
) {
    let Some(bridge) = jar_bridge(jar, manifest).await else {
        return;
    };
    tracing::info!(hash, ?bridge, "recognised a mod loader bridge by its jar");
    if let Err(err) = artifact_dao::record_bridge_artifact(&ctx.db, hash, bridge.bit()).await {
        tracing::warn!(hash, %err, "could not record a mod loader bridge");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn kilt_on_fabric() -> Bridging {
        Bridging::new(GameLoader::Fabric, "1.21.1", 0).with(Bridge::Kilt)
    }

    #[test]
    fn kilt_carries_forge_and_neoforge_builds_on_fabric_and_quilt() {
        for loader in [GameLoader::Fabric, GameLoader::Quilt] {
            let kilt = Bridging::new(loader, "1.21.1", Bridge::Kilt.bit());
            assert_eq!(
                kilt.bridged_loader(ContentType::Mod, &[GameLoader::NeoForge]),
                Some(GameLoader::NeoForge)
            );
            assert_eq!(
                kilt.bridged_loader(ContentType::Mod, &[GameLoader::Forge]),
                Some(GameLoader::Forge)
            );
            assert_eq!(
                kilt.bridged_loader(ContentType::Mod, &[GameLoader::Fabric]),
                None
            );
        }
    }

    #[test]
    fn a_build_that_also_runs_natively_is_not_bridged() {
        assert_eq!(
            kilt_on_fabric().bridged_loader(
                ContentType::Mod,
                &[GameLoader::Fabric, GameLoader::NeoForge]
            ),
            None
        );
    }

    #[test]
    fn connector_carries_fabric_builds_on_neoforge_and_on_forge_only_for_1_20_1() {
        let neoforge = Bridging::new(GameLoader::NeoForge, "1.21.1", Bridge::Connector.bit());
        assert_eq!(
            neoforge.bridged_loader(ContentType::Mod, &[GameLoader::Fabric]),
            Some(GameLoader::Fabric)
        );
        let forge_1_20_1 = Bridging::new(GameLoader::Forge, "1.20.1", Bridge::Connector.bit());
        assert_eq!(
            forge_1_20_1.bridged_loader(ContentType::Mod, &[GameLoader::Fabric]),
            Some(GameLoader::Fabric)
        );
        let forge_1_19 = Bridging::new(GameLoader::Forge, "1.19.2", Bridge::Connector.bit());
        assert_eq!(
            forge_1_19.bridged_loader(ContentType::Mod, &[GameLoader::Fabric]),
            None
        );
    }

    #[test]
    fn forge_builds_on_neoforge_1_20_1_are_native() {
        let connector = Bridging::new(GameLoader::NeoForge, "1.20.1", Bridge::Connector.bit());
        assert_eq!(
            connector.bridged_loader(ContentType::Mod, &[GameLoader::Forge]),
            None
        );
    }

    #[test]
    fn nothing_is_bridged_without_a_bridge_or_for_other_content() {
        let plain = Bridging::new(GameLoader::Fabric, "1.21.1", 0);
        assert_eq!(
            plain.bridged_loader(ContentType::Mod, &[GameLoader::NeoForge]),
            None
        );
        assert_eq!(
            kilt_on_fabric().bridged_loader(ContentType::ResourcePack, &[GameLoader::NeoForge]),
            None
        );
        assert_eq!(kilt_on_fabric().bridged_loader(ContentType::Mod, &[]), None);
        let wrong_bridge = Bridging::new(GameLoader::Fabric, "1.21.1", Bridge::Connector.bit());
        assert_eq!(
            wrong_bridge.bridged_loader(ContentType::Mod, &[GameLoader::NeoForge]),
            None
        );
    }

    #[test]
    fn recorded_loaders_are_only_parsed_with_a_bridge() {
        assert_eq!(
            kilt_on_fabric().bridged_loader_of(ContentType::Mod, Some(r#"["NeoForge"]"#)),
            Some(GameLoader::NeoForge)
        );
        assert_eq!(
            Bridging::none().bridged_loader_of(ContentType::Mod, Some(r#"["NeoForge"]"#)),
            None
        );
        assert_eq!(
            kilt_on_fabric().bridged_loader_of(ContentType::Mod, Some("not json")),
            None
        );
    }

    #[test]
    fn forge_and_neoforge_builds_under_kilt_are_one_package() {
        assert_eq!(
            PackageKey::new(ProviderId::Modrinth, "rl", Some(GameLoader::Forge)),
            PackageKey::new(ProviderId::Modrinth, "rl", Some(GameLoader::NeoForge))
        );
        assert_ne!(
            PackageKey::new(ProviderId::Modrinth, "rl", Some(GameLoader::NeoForge)),
            PackageKey::native(ProviderId::Modrinth, "rl")
        );
        assert_ne!(
            PackageKey::native(ProviderId::Modrinth, "rl"),
            PackageKey::native(ProviderId::CurseForge, "rl")
        );
        assert_eq!(
            PackageKey::of_mod("ResourcefulLib", None),
            PackageKey::of_mod("resourcefullib", None)
        );
    }

    #[test]
    fn bridge_mod_ids_are_matched_exactly() {
        assert_eq!(Bridge::of_mod("kilt", None), Some(Bridge::Kilt));
        assert_eq!(
            Bridge::of_mod("connectormod", None),
            Some(Bridge::Connector)
        );
        assert_eq!(
            Bridge::of_mod(
                "connector",
                Some(r#"issueTrackerURL="https://github.com/Sinytra/Connector/issues""#)
            ),
            Some(Bridge::Connector)
        );
        assert_eq!(
            Bridge::of_mod("connector", Some(r#"displayName="Some Connector""#)),
            None
        );
        assert_eq!(Bridge::of_mod("connector", None), None);
        assert_eq!(Bridge::of_mod("kiltlib", None), None);
    }
}
