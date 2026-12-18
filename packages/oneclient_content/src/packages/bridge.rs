use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::models::ClusterRow;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::dependencies::base_game_version;
use crate::packages::types::LinkedArtifactInfo;

const KILT_PROJECTS: [(ProviderId, &str); 2] = [
    (ProviderId::Modrinth, "t87XZEqv"),
    (ProviderId::CurseForge, "1295823"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bridge {
    Kilt,
}

impl Bridge {
    #[must_use]
    pub fn of_project(provider: ProviderId, project_id: &str) -> Option<Self> {
        KILT_PROJECTS
            .contains(&(provider, project_id))
            .then_some(Self::Kilt)
    }

    #[must_use]
    pub const fn carrying(loader: GameLoader) -> Option<Self> {
        match loader {
            GameLoader::Forge | GameLoader::NeoForge => Some(Self::Kilt),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bridging {
    loader: GameLoader,
    legacy_forge: bool,
    kilt: bool,
}

impl Bridging {
    #[must_use]
    pub fn new(loader: GameLoader, mc_version: &str, kilt: bool) -> Self {
        Self {
            loader,
            legacy_forge: base_game_version(mc_version) == "1.20.1",
            kilt,
        }
    }

    #[must_use]
    pub fn none() -> Self {
        Self::new(GameLoader::Vanilla, "", false)
    }

    #[must_use]
    pub fn of(cluster: &ClusterRow, kilt: bool) -> Self {
        Self::new(
            GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla),
            &cluster.mc_version,
            kilt,
        )
    }

    pub async fn load(cluster: &ClusterRow, ctx: &ContentCtx) -> ContentResult<Self> {
        let mut kilt = false;
        for (provider, project_id) in KILT_PROJECTS {
            if artifact_dao::cluster_links_project(&ctx.db, cluster.id, provider as i64, project_id)
                .await?
            {
                kilt = true;
                break;
            }
        }
        Ok(Self::of(cluster, kilt))
    }

    #[must_use]
    pub fn with_bridges(mut self, bridges: impl IntoIterator<Item = Bridge>) -> Self {
        self.kilt |= bridges.into_iter().any(|bridge| bridge == Bridge::Kilt);
        self
    }

    #[must_use]
    pub fn any(&self) -> bool {
        self.kilt
    }

    pub(crate) fn loads_natively(&self, build: GameLoader) -> bool {
        self.loader.compatible_with(build)
            || (self.loader == GameLoader::NeoForge
                && build == GameLoader::Forge
                && self.legacy_forge)
    }

    #[must_use]
    pub fn carries(&self, build: GameLoader) -> bool {
        match self.loader {
            GameLoader::Fabric => {
                self.kilt && matches!(build, GameLoader::Forge | GameLoader::NeoForge)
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn kilt_on_fabric() -> Bridging {
        Bridging::new(GameLoader::Fabric, "1.21.1", true)
    }

    #[test]
    fn kilt_carries_forge_and_neoforge_builds_on_fabric_only() {
        let kilt = kilt_on_fabric();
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
        let quilt = Bridging::new(GameLoader::Quilt, "1.21.1", true);
        assert_eq!(
            quilt.bridged_loader(ContentType::Mod, &[GameLoader::NeoForge]),
            None
        );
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
    fn forge_builds_on_neoforge_1_20_1_are_native() {
        let neoforge = Bridging::new(GameLoader::NeoForge, "1.20.1", false);
        assert!(neoforge.loads_natively(GameLoader::Forge));
        assert!(
            !Bridging::new(GameLoader::NeoForge, "1.21.1", false).loads_natively(GameLoader::Forge)
        );
    }

    #[test]
    fn nothing_is_bridged_without_a_bridge_or_for_other_content() {
        let plain = Bridging::new(GameLoader::Fabric, "1.21.1", false);
        assert_eq!(
            plain.bridged_loader(ContentType::Mod, &[GameLoader::NeoForge]),
            None
        );
        assert_eq!(
            kilt_on_fabric().bridged_loader(ContentType::ResourcePack, &[GameLoader::NeoForge]),
            None
        );
        assert_eq!(kilt_on_fabric().bridged_loader(ContentType::Mod, &[]), None);
        let kilt_on_neoforge = Bridging::new(GameLoader::NeoForge, "1.21.1", true);
        assert_eq!(
            kilt_on_neoforge.bridged_loader(ContentType::Mod, &[GameLoader::Fabric]),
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
}
