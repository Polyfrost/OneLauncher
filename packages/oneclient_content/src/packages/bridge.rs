use std::collections::{HashMap, HashSet};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::models::ClusterRow;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::dependencies::{artifact_path, base_game_version};
use crate::packages::local_manifest::{read_jar_mod_id, read_jarjar_mod_ids};
use crate::packages::store::PackageStore;
use crate::packages::types::LinkedArtifactInfo;

struct Bridge {
    projects: &'static [(ProviderId, &'static str)],
    file_prefix: &'static str,
    mod_ids: &'static [&'static str],
}

const KILT: Bridge = Bridge {
    projects: &[(ProviderId::Modrinth, "t87XZEqv")],
    file_prefix: "kilt-",
    mod_ids: &["kilt"],
};

const CONNECTOR: Bridge = Bridge {
    projects: &[
        (ProviderId::Modrinth, "u58R1TMW"),
        (ProviderId::CurseForge, "890127"),
    ],
    file_prefix: "connector-",
    mod_ids: &["connector", "connectormod"],
};

impl Bridge {
    fn is_project(
        &self,
        provider: Option<ProviderId>,
        project_id: Option<&str>,
        file: &str,
    ) -> bool {
        match (provider, project_id) {
            (Some(provider), Some(project_id)) if provider != ProviderId::Local => self
                .projects
                .iter()
                .any(|(known, id)| *known == provider && *id == project_id),
            _ => file.to_ascii_lowercase().starts_with(self.file_prefix),
        }
    }

    fn is_mod_id(&self, id: &str) -> bool {
        self.mod_ids
            .iter()
            .any(|known| known.eq_ignore_ascii_case(id))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Bridges {
    kilt: bool,
    connector: bool,
}

impl Bridges {
    #[must_use]
    pub fn from_linked(linked: &[LinkedArtifactInfo]) -> Self {
        let mut bridges = Self::default();
        for info in linked
            .iter()
            .filter(|info| info.enabled && info.content_type == ContentType::Mod)
        {
            let project_id = info.project_id.as_deref();
            bridges.kilt |= KILT.is_project(info.provider, project_id, &info.file_name);
            bridges.connector |= CONNECTOR.is_project(info.provider, project_id, &info.file_name);
        }
        bridges
    }

    #[must_use]
    pub fn with_mod_ids<'a>(mut self, ids: impl IntoIterator<Item = &'a str>) -> Self {
        for id in ids {
            self.kilt |= KILT.is_mod_id(id);
            self.connector |= CONNECTOR.is_mod_id(id);
        }
        self
    }

    pub async fn detect(linked: &[LinkedArtifactInfo], ctx: &ContentCtx) -> Self {
        let mut bridges = Self::from_linked(linked);
        if bridges.any() {
            return bridges;
        }

        let unidentified: Vec<String> = linked
            .iter()
            .filter(|info| {
                info.enabled
                    && info.content_type == ContentType::Mod
                    && info
                        .provider
                        .is_none_or(|provider| provider == ProviderId::Local)
            })
            .map(|info| info.hash.clone())
            .collect();
        for hash in unidentified {
            let Some(jar) = artifact_path(&hash, ctx).await else {
                continue;
            };
            let top = read_jar_mod_id(&jar).await;
            let nested = read_jarjar_mod_ids(&jar).await;
            bridges = bridges.with_mod_ids(top.iter().chain(&nested).map(|id| id.id.as_str()));
            if bridges.any() {
                break;
            }
        }
        bridges
    }

    #[must_use]
    pub fn any(self) -> bool {
        self.kilt || self.connector
    }

    fn carries(self, game: Game<'_>, build: GameLoader) -> bool {
        match game.loader {
            GameLoader::Fabric | GameLoader::Quilt => {
                self.kilt && matches!(build, GameLoader::Forge | GameLoader::NeoForge)
            }
            GameLoader::NeoForge => self.connector && build == GameLoader::Fabric,
            GameLoader::Forge => self.connector && build == GameLoader::Fabric && game.is_1_20_1(),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Game<'a> {
    pub loader: GameLoader,
    pub mc_version: &'a str,
}

impl<'a> Game<'a> {
    #[must_use]
    pub fn new(loader: GameLoader, mc_version: &'a str) -> Self {
        Self { loader, mc_version }
    }

    fn is_1_20_1(self) -> bool {
        base_game_version(self.mc_version) == "1.20.1"
    }
}

impl<'a> From<&'a ClusterRow> for Game<'a> {
    fn from(cluster: &'a ClusterRow) -> Self {
        Self::new(
            GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla),
            &cluster.mc_version,
        )
    }
}

#[must_use]
pub fn loads_on(game: Game<'_>, build: GameLoader) -> bool {
    game.loader.compatible_with(build)
        || (game.loader == GameLoader::NeoForge && build == GameLoader::Forge && game.is_1_20_1())
}

#[must_use]
pub fn may_need_bridge(content_type: ContentType, loaders: &[GameLoader], game: Game<'_>) -> bool {
    content_type == ContentType::Mod
        && game.loader.is_modded()
        && !loaders.is_empty()
        && !loaders.iter().any(|loader| loads_on(game, *loader))
}

#[must_use]
pub fn bridged_loader(
    content_type: ContentType,
    loaders: &[GameLoader],
    game: Game<'_>,
    bridges: Bridges,
) -> Option<GameLoader> {
    if !bridges.any() || !may_need_bridge(content_type, loaders, game) {
        return None;
    }
    loaders
        .iter()
        .copied()
        .find(|loader| bridges.carries(game, *loader))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PackageKey {
    id: String,
    bridged: bool,
}

impl PackageKey {
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        content_type: ContentType,
        loaders: &[GameLoader],
        game: Game<'_>,
        bridges: Bridges,
    ) -> Self {
        Self {
            id: id.into(),
            bridged: bridged_loader(content_type, loaders, game, bridges).is_some(),
        }
    }
}

#[must_use]
pub fn same_package(a: &PackageKey, b: &PackageKey) -> bool {
    a == b
}

pub struct LazyBridges<'a> {
    linked: &'a [LinkedArtifactInfo],
    game: Game<'a>,
    found: Option<Bridges>,
}

impl<'a> LazyBridges<'a> {
    #[must_use]
    pub fn new(linked: &'a [LinkedArtifactInfo], game: Game<'a>) -> Self {
        Self {
            linked,
            game,
            found: None,
        }
    }

    pub async fn key(
        &mut self,
        id: &str,
        content_type: ContentType,
        loaders: &[GameLoader],
        ctx: &ContentCtx,
    ) -> PackageKey {
        let bridges = if may_need_bridge(content_type, loaders, self.game) {
            match self.found {
                Some(found) => found,
                None => {
                    let found = Bridges::detect(self.linked, ctx).await;
                    self.found = Some(found);
                    found
                }
            }
        } else {
            Bridges::default()
        };
        PackageKey::new(id, content_type, loaders, self.game, bridges)
    }
}

pub struct Packages<'a> {
    game: Game<'a>,
    bridges: Bridges,
    loaders: HashMap<String, Vec<GameLoader>>,
}

impl<'a> Packages<'a> {
    #[must_use]
    pub fn unbridged(game: Game<'a>) -> Self {
        Self::new(game, Bridges::default(), HashMap::new())
    }

    #[must_use]
    pub fn new(
        game: Game<'a>,
        bridges: Bridges,
        loaders: HashMap<String, Vec<GameLoader>>,
    ) -> Self {
        Self {
            game,
            bridges,
            loaders,
        }
    }

    pub async fn load(
        game: Game<'a>,
        linked: &[LinkedArtifactInfo],
        hashes: Vec<String>,
        ctx: &ContentCtx,
    ) -> Self {
        let loaders = recorded_loaders_of(hashes, ctx).await;
        let candidate = linked.iter().any(|info| {
            loaders
                .get(&info.hash)
                .is_some_and(|loaders| may_need_bridge(info.content_type, loaders, game))
        });
        let bridges = if candidate {
            Bridges::detect(linked, ctx).await
        } else {
            Bridges::default()
        };
        Self::new(game, bridges, loaders)
    }

    #[must_use]
    pub fn key(&self, id: &str, hash: &str, content_type: ContentType) -> PackageKey {
        let loaders = self
            .loaders
            .get(hash)
            .map(Vec::as_slice)
            .unwrap_or_default();
        self.key_for(id, content_type, loaders)
    }

    #[must_use]
    pub fn key_for(
        &self,
        id: &str,
        content_type: ContentType,
        loaders: &[GameLoader],
    ) -> PackageKey {
        PackageKey::new(id, content_type, loaders, self.game, self.bridges)
    }

    #[must_use]
    pub fn bridged_loader(
        &self,
        content_type: ContentType,
        loaders: &[GameLoader],
    ) -> Option<GameLoader> {
        bridged_loader(content_type, loaders, self.game, self.bridges)
    }

    #[must_use]
    pub fn bridged_loader_of(&self, hash: &str, content_type: ContentType) -> Option<GameLoader> {
        let loaders = self
            .loaders
            .get(hash)
            .map(Vec::as_slice)
            .unwrap_or_default();
        self.bridged_loader(content_type, loaders)
    }

    #[must_use]
    pub fn bridges(&self) -> Bridges {
        self.bridges
    }
}

pub(crate) async fn other_packages(
    cluster_id: i64,
    project_id: &str,
    keep_hash: &str,
    others: &[String],
    ctx: &ContentCtx,
) -> ContentResult<HashSet<String>> {
    if others.is_empty() {
        return Ok(HashSet::new());
    }
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let content_type = linked
        .iter()
        .find(|info| info.hash == keep_hash)
        .map_or(ContentType::Mod, |info| info.content_type);
    let hashes = std::iter::once(keep_hash.to_owned())
        .chain(others.iter().cloned())
        .collect();
    let packages = Packages::load(Game::from(&cluster), &linked, hashes, ctx).await;
    Ok(split_packages(
        project_id,
        content_type,
        keep_hash,
        others,
        &packages,
    ))
}

pub(crate) fn split_packages(
    project_id: &str,
    content_type: ContentType,
    keep_hash: &str,
    others: &[String],
    packages: &Packages<'_>,
) -> HashSet<String> {
    let keep = packages.key(project_id, keep_hash, content_type);
    others
        .iter()
        .filter(|hash| !same_package(&keep, &packages.key(project_id, hash, content_type)))
        .cloned()
        .collect()
}

pub(crate) fn as_loader(cluster: &ClusterRow, loader: GameLoader) -> ClusterRow {
    ClusterRow {
        mc_loader: loader as i64,
        ..cluster.clone()
    }
}

pub async fn recorded_loaders(hash: &str, ctx: &ContentCtx) -> Vec<GameLoader> {
    artifact_dao::get_release_by_hash(&ctx.db, hash)
        .await
        .ok()
        .flatten()
        .and_then(|release| serde_json::from_str(&release.mc_loaders).ok())
        .unwrap_or_default()
}

pub async fn recorded_loaders_of(
    hashes: Vec<String>,
    ctx: &ContentCtx,
) -> HashMap<String, Vec<GameLoader>> {
    let mut out = HashMap::new();
    for hash in hashes {
        let loaders = recorded_loaders(&hash, ctx).await;
        out.insert(hash, loaders);
    }
    out
}

pub(crate) async fn compatibility_target(
    content_type: ContentType,
    loaders: &[GameLoader],
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<ClusterRow> {
    if !may_need_bridge(content_type, loaders, cluster.into()) {
        return Ok(cluster.clone());
    }
    let linked = PackageStore::list_linked_artifacts(cluster.id, ctx).await?;
    let bridges = Bridges::detect(&linked, ctx).await;
    Ok(
        match bridged_loader(content_type, loaders, cluster.into(), bridges) {
            Some(loader) => as_loader(cluster, loader),
            None => cluster.clone(),
        },
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use oneclient_db::models::SeenStatus;

    pub(crate) fn cluster(loader: GameLoader, mc_version: &str) -> ClusterRow {
        ClusterRow {
            id: 1,
            name: "c".into(),
            folder_name: "c".into(),
            setting_profile_name: None,
            mc_version: mc_version.into(),
            mc_loader: loader as i64,
            stage: 0,
            mc_loader_version: None,
            created_at: None,
            last_played: None,
            overall_played: None,
            linked_modpack_hash: None,
            kind: 0,
            user_created: 0,
            description: None,
            tags: "[]".into(),
            cover_path: None,
            takes_bundles: 0,
        }
    }

    pub(crate) fn kilt() -> Bridges {
        Bridges {
            kilt: true,
            connector: false,
        }
    }

    pub(crate) fn connector() -> Bridges {
        Bridges {
            kilt: false,
            connector: true,
        }
    }

    fn linked(
        provider: Option<ProviderId>,
        project_id: Option<&str>,
        file: &str,
    ) -> LinkedArtifactInfo {
        LinkedArtifactInfo {
            hash: file.into(),
            cluster_file_name: file.into(),
            enabled: true,
            content_type: ContentType::Mod,
            file_name: file.into(),
            size_bytes: None,
            project_id: project_id.map(Into::into),
            version_id: None,
            display_name: None,
            display_version: None,
            provider,
            published_at: None,
            added_at: None,
            seen_status: SeenStatus::Seen,
        }
    }

    #[test]
    fn kilt_and_connector_are_found_by_project_or_file_name() {
        let found = Bridges::from_linked(&[linked(
            Some(ProviderId::Modrinth),
            Some("t87XZEqv"),
            "whatever.jar",
        )]);
        assert_eq!(found, kilt());

        let found = Bridges::from_linked(&[linked(None, None, "Kilt-21.1.21.jar")]);
        assert_eq!(found, kilt());

        let found = Bridges::from_linked(&[linked(
            Some(ProviderId::CurseForge),
            Some("890127"),
            "x.jar",
        )]);
        assert_eq!(found, connector());

        let found = Bridges::from_linked(&[linked(
            Some(ProviderId::Modrinth),
            Some("AANobbMI"),
            "kilt-lookalike.jar",
        )]);
        assert!(!found.any());
    }

    #[test]
    fn kilt_and_connector_are_found_by_mod_id() {
        assert_eq!(Bridges::default().with_mod_ids(["kilt"]), kilt());
        assert_eq!(Bridges::default().with_mod_ids(["connector"]), connector());
        assert_eq!(
            Bridges::default().with_mod_ids(["ConnectorMod"]),
            connector()
        );
        assert!(!Bridges::default().with_mod_ids(["resourcefullib"]).any());
    }

    #[test]
    fn a_switched_off_bridge_bridges_nothing() {
        let mut off = linked(None, None, "Kilt-21.1.21.jar");
        off.enabled = false;
        assert!(!Bridges::from_linked(&[off]).any());
    }

    #[test]
    fn a_neoforge_build_is_bridged_on_fabric_only_with_kilt() {
        let fabric = cluster(GameLoader::Fabric, "1.21.1");
        let game = Game::from(&fabric);
        let neo = [GameLoader::NeoForge];

        assert_eq!(
            bridged_loader(ContentType::Mod, &neo, game, kilt()),
            Some(GameLoader::NeoForge)
        );
        assert_eq!(
            bridged_loader(ContentType::Mod, &neo, game, Bridges::default()),
            None
        );
        assert_eq!(
            bridged_loader(ContentType::Mod, &neo, game, connector()),
            None
        );
        assert_eq!(
            bridged_loader(ContentType::Mod, &[GameLoader::Fabric], game, kilt()),
            None
        );
        assert_eq!(
            bridged_loader(
                ContentType::Mod,
                &[GameLoader::NeoForge, GameLoader::Fabric],
                game,
                kilt()
            ),
            None
        );
        assert_eq!(
            bridged_loader(ContentType::ResourcePack, &neo, game, kilt()),
            None
        );
    }

    #[test]
    fn connector_bridges_fabric_on_neoforge_and_on_forge_1_20_1() {
        let fabric = [GameLoader::Fabric];
        for (loader, mc_version, bridged) in [
            (GameLoader::NeoForge, "1.21.1", true),
            (GameLoader::NeoForge, "1.20.1", true),
            (GameLoader::Forge, "1.20.1", true),
            (GameLoader::Forge, "1.19.2", false),
        ] {
            let row = cluster(loader, mc_version);
            assert_eq!(
                bridged_loader(ContentType::Mod, &fabric, Game::from(&row), connector()).is_some(),
                bridged,
                "{loader:?} {mc_version}"
            );
        }
        let neoforge = cluster(GameLoader::NeoForge, "1.21.1");
        assert_eq!(
            bridged_loader(ContentType::Mod, &fabric, Game::from(&neoforge), kilt()),
            None
        );
    }

    #[test]
    fn forge_builds_load_on_neoforge_1_20_1() {
        let game = |loader, version| cluster(loader, version);
        assert!(loads_on(
            Game::from(&game(GameLoader::NeoForge, "1.20.1")),
            GameLoader::Forge
        ));
        assert!(!loads_on(
            Game::from(&game(GameLoader::NeoForge, "1.21.1")),
            GameLoader::Forge
        ));
        assert!(!loads_on(
            Game::from(&game(GameLoader::Forge, "1.20.1")),
            GameLoader::NeoForge
        ));
    }

    #[test]
    fn the_package_check_splits_only_bridged_builds() {
        let fabric = cluster(GameLoader::Fabric, "1.21.1");
        let game = Game::from(&fabric);
        let key = |loaders: &[GameLoader], bridges| {
            PackageKey::new("resourcefullib", ContentType::Mod, loaders, game, bridges)
        };

        assert!(!same_package(
            &key(&[GameLoader::Fabric], kilt()),
            &key(&[GameLoader::NeoForge], kilt())
        ));
        assert!(same_package(
            &key(&[GameLoader::Fabric], Bridges::default()),
            &key(&[GameLoader::NeoForge], Bridges::default())
        ));
        assert!(same_package(
            &key(&[GameLoader::NeoForge], kilt()),
            &key(&[GameLoader::Forge], kilt())
        ));
    }

    #[test]
    fn forge_and_neoforge_copies_on_neoforge_1_20_1_are_one_package() {
        let neoforge = cluster(GameLoader::NeoForge, "1.20.1");
        let game = Game::from(&neoforge);
        let key = |loaders: &[GameLoader]| {
            PackageKey::new("jei", ContentType::Mod, loaders, game, connector())
        };

        assert!(same_package(
            &key(&[GameLoader::Forge]),
            &key(&[GameLoader::NeoForge])
        ));
    }

    fn split(
        game: Game<'static>,
        bridges: Bridges,
        keep: &str,
        others: &[&str],
    ) -> HashSet<String> {
        let loaders = [
            ("fabric", GameLoader::Fabric),
            ("fabric-new", GameLoader::Fabric),
            ("neo", GameLoader::NeoForge),
            ("neo-new", GameLoader::NeoForge),
            ("forge", GameLoader::Forge),
        ]
        .into_iter()
        .map(|(hash, loader)| (hash.to_string(), vec![loader]))
        .collect();
        let others: Vec<String> = others.iter().map(|hash| (*hash).to_string()).collect();
        split_packages(
            "resourcefullib",
            ContentType::Mod,
            keep,
            &others,
            &Packages::new(game, bridges, loaders),
        )
    }

    #[test]
    fn with_kilt_installing_one_loader_keeps_the_other_loaders_copy() {
        let game = Game::new(GameLoader::Fabric, "1.21.1");

        assert_eq!(
            split(game, kilt(), "fabric-new", &["neo", "fabric"]),
            HashSet::from(["neo".to_string()]),
            "a Fabric install replaces only the Fabric copy"
        );
        assert_eq!(
            split(game, kilt(), "neo-new", &["neo", "fabric"]),
            HashSet::from(["fabric".to_string()]),
            "a NeoForge install replaces only the NeoForge copy"
        );
    }

    #[test]
    fn without_a_bridge_every_copy_is_replaced() {
        let game = Game::new(GameLoader::Fabric, "1.21.1");

        assert!(split(game, Bridges::default(), "neo", &["fabric"]).is_empty());
    }

    #[test]
    fn a_forge_copy_on_neoforge_1_20_1_is_replaced_by_a_neoforge_install() {
        let game = Game::new(GameLoader::NeoForge, "1.20.1");

        assert!(split(game, connector(), "neo", &["forge"]).is_empty());
    }
}
