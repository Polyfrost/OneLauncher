use std::collections::{HashMap, HashSet};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::models::ClusterRow;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::dependencies::base_game_version;
use crate::packages::types::LinkedArtifactInfo;

const KILT: &[(ProviderId, &str)] = &[(ProviderId::Modrinth, "t87XZEqv")];
const KILT_FILE_PREFIX: &str = "kilt-";

const CONNECTOR: &[(ProviderId, &str)] = &[
    (ProviderId::Modrinth, "u58R1TMW"),
    (ProviderId::CurseForge, "890127"),
];
const CONNECTOR_FILE_PREFIX: &str = "connector-";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bridges {
    kilt: bool,
    connector: bool,
}

impl Bridges {
    pub(crate) fn from_linked(linked: &[LinkedArtifactInfo]) -> Self {
        Self::detect(linked.iter().filter(|info| info.enabled).map(|info| {
            (
                info.content_type,
                info.provider,
                info.project_id.as_deref(),
                info.file_name.as_str(),
            )
        }))
    }

    pub(crate) async fn load(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<Self> {
        let rows = artifact_dao::list_cluster_artifacts_detailed(&ctx.db, cluster_id).await?;
        Ok(Self::detect(
            rows.iter().filter(|row| row.enabled != 0).map(|row| {
                (
                    ContentType::from_repr(row.content_type as u8).unwrap_or(ContentType::Mod),
                    row.provider.and_then(|p| ProviderId::from_repr(p as u8)),
                    row.project_id.as_deref(),
                    row.file_name.as_str(),
                )
            }),
        ))
    }

    fn detect<'a>(
        mods: impl Iterator<Item = (ContentType, Option<ProviderId>, Option<&'a str>, &'a str)>,
    ) -> Self {
        let mut bridges = Self::default();
        for (content_type, provider, project_id, file_name) in mods {
            if content_type != ContentType::Mod {
                continue;
            }
            bridges.kilt |= is_project(KILT, KILT_FILE_PREFIX, provider, project_id, file_name);
            bridges.connector |= is_project(
                CONNECTOR,
                CONNECTOR_FILE_PREFIX,
                provider,
                project_id,
                file_name,
            );
        }
        bridges
    }

    pub(crate) fn any(self) -> bool {
        self.kilt || self.connector
    }

    fn carries(self, cluster: &ClusterRow, build: GameLoader) -> bool {
        match cluster_loader(cluster) {
            GameLoader::Fabric | GameLoader::Quilt => {
                self.kilt && matches!(build, GameLoader::Forge | GameLoader::NeoForge)
            }
            GameLoader::NeoForge => self.connector && build == GameLoader::Fabric,
            _ => false,
        }
    }
}

fn is_project(
    ids: &[(ProviderId, &str)],
    file_prefix: &str,
    provider: Option<ProviderId>,
    project_id: Option<&str>,
    file_name: &str,
) -> bool {
    match (provider, project_id) {
        (Some(provider), Some(project_id)) if provider != ProviderId::Local => ids
            .iter()
            .any(|(id_provider, id)| *id_provider == provider && *id == project_id),
        _ => file_name.to_ascii_lowercase().starts_with(file_prefix),
    }
}

fn cluster_loader(cluster: &ClusterRow) -> GameLoader {
    GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla)
}

pub(crate) fn loads_on(cluster: &ClusterRow, build: GameLoader) -> bool {
    let loader = cluster_loader(cluster);
    loader.compatible_with(build)
        || (loader == GameLoader::NeoForge
            && build == GameLoader::Forge
            && base_game_version(&cluster.mc_version) == "1.20.1")
}

pub(crate) fn bridged_loader(
    content_type: ContentType,
    loaders: &[GameLoader],
    cluster: &ClusterRow,
    bridges: Bridges,
) -> Option<GameLoader> {
    if content_type != ContentType::Mod
        || !bridges.any()
        || loaders.iter().any(|loader| loads_on(cluster, *loader))
    {
        return None;
    }
    loaders
        .iter()
        .copied()
        .find(|loader| bridges.carries(cluster, *loader))
}

pub(crate) fn as_loader(cluster: &ClusterRow, loader: GameLoader) -> ClusterRow {
    ClusterRow {
        mc_loader: loader as i64,
        ..cluster.clone()
    }
}

pub(crate) async fn recorded_loaders(hash: &str, ctx: &ContentCtx) -> Vec<GameLoader> {
    artifact_dao::get_release_by_hash(&ctx.db, hash)
        .await
        .ok()
        .flatten()
        .and_then(|release| serde_json::from_str(&release.mc_loaders).ok())
        .unwrap_or_default()
}

pub(crate) async fn recorded_bridged_loader(
    hash: &str,
    content_type: ContentType,
    cluster: &ClusterRow,
    bridges: Bridges,
    ctx: &ContentCtx,
) -> Option<GameLoader> {
    if content_type != ContentType::Mod || !bridges.any() {
        return None;
    }
    bridged_loader(
        content_type,
        &recorded_loaders(hash, ctx).await,
        cluster,
        bridges,
    )
}

pub(crate) async fn compatibility_target(
    content_type: ContentType,
    loaders: &[GameLoader],
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<ClusterRow> {
    if content_type != ContentType::Mod
        || loaders.is_empty()
        || loaders.iter().any(|loader| loads_on(cluster, *loader))
    {
        return Ok(cluster.clone());
    }
    let bridges = Bridges::load(cluster.id, ctx).await?;
    Ok(
        match bridged_loader(content_type, loaders, cluster, bridges) {
            Some(loader) => as_loader(cluster, loader),
            None => cluster.clone(),
        },
    )
}

pub(crate) async fn other_side_copies(
    cluster: &ClusterRow,
    content_type: ContentType,
    keep_hash: &str,
    others: &[String],
    ctx: &ContentCtx,
) -> ContentResult<HashSet<String>> {
    if others.is_empty() {
        return Ok(HashSet::new());
    }
    let bridges = Bridges::load(cluster.id, ctx).await?;
    if !bridges.any() {
        return Ok(HashSet::new());
    }
    let mut loaders = HashMap::new();
    for hash in std::iter::once(keep_hash).chain(others.iter().map(String::as_str)) {
        loaders.insert(hash.to_string(), recorded_loaders(hash, ctx).await);
    }
    Ok(split_from(
        content_type,
        keep_hash,
        others,
        &loaders,
        cluster,
        bridges,
    ))
}

pub(crate) fn split_from(
    content_type: ContentType,
    keep_hash: &str,
    others: &[String],
    loaders: &HashMap<String, Vec<GameLoader>>,
    cluster: &ClusterRow,
    bridges: Bridges,
) -> HashSet<String> {
    let bridged = |hash: &str| {
        let loaders = loaders.get(hash).map(Vec::as_slice).unwrap_or_default();
        bridged_loader(content_type, loaders, cluster, bridges).is_some()
    };
    let keep_bridged = bridged(keep_hash);
    others
        .iter()
        .filter(|hash| bridged(hash) != keep_bridged)
        .cloned()
        .collect()
}

pub(crate) fn bridged_hashes(
    linked: &[LinkedArtifactInfo],
    loaders: &HashMap<String, Vec<GameLoader>>,
    cluster: &ClusterRow,
    bridges: Bridges,
) -> HashSet<String> {
    linked
        .iter()
        .filter(|info| {
            let loaders = loaders
                .get(&info.hash)
                .map(Vec::as_slice)
                .unwrap_or_default();
            bridged_loader(info.content_type, loaders, cluster, bridges).is_some()
        })
        .map(|info| info.hash.clone())
        .collect()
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

    fn loaders(pairs: &[(&str, &[GameLoader])]) -> HashMap<String, Vec<GameLoader>> {
        pairs
            .iter()
            .map(|(hash, loaders)| ((*hash).to_string(), loaders.to_vec()))
            .collect()
    }

    fn hashes(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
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
    fn a_switched_off_bridge_bridges_nothing() {
        let mut off = linked(None, None, "Kilt-21.1.21.jar");
        off.enabled = false;
        assert!(!Bridges::from_linked(&[off]).any());
    }

    #[test]
    fn a_neoforge_build_is_bridged_on_fabric_only_with_kilt() {
        let fabric = cluster(GameLoader::Fabric, "1.21.1");
        let neo = [GameLoader::NeoForge];

        assert_eq!(
            bridged_loader(ContentType::Mod, &neo, &fabric, kilt()),
            Some(GameLoader::NeoForge)
        );
        assert_eq!(
            bridged_loader(ContentType::Mod, &neo, &fabric, Bridges::default()),
            None
        );
        assert_eq!(
            bridged_loader(ContentType::Mod, &neo, &fabric, connector()),
            None
        );
        assert_eq!(
            bridged_loader(ContentType::Mod, &[GameLoader::Fabric], &fabric, kilt()),
            None
        );
        assert_eq!(
            bridged_loader(
                ContentType::Mod,
                &[GameLoader::NeoForge, GameLoader::Fabric],
                &fabric,
                kilt()
            ),
            None
        );
        assert_eq!(
            bridged_loader(ContentType::ResourcePack, &neo, &fabric, kilt()),
            None
        );
    }

    #[test]
    fn a_fabric_build_is_bridged_on_neoforge_with_connector() {
        let neoforge = cluster(GameLoader::NeoForge, "1.21.1");

        assert_eq!(
            bridged_loader(
                ContentType::Mod,
                &[GameLoader::Fabric],
                &neoforge,
                connector()
            ),
            Some(GameLoader::Fabric)
        );
        assert_eq!(
            bridged_loader(ContentType::Mod, &[GameLoader::Fabric], &neoforge, kilt()),
            None
        );
    }

    #[test]
    fn forge_builds_load_on_neoforge_1_20_1() {
        assert!(loads_on(
            &cluster(GameLoader::NeoForge, "1.20.1"),
            GameLoader::Forge
        ));
        assert!(!loads_on(
            &cluster(GameLoader::NeoForge, "1.21.1"),
            GameLoader::Forge
        ));
        assert!(!loads_on(
            &cluster(GameLoader::Forge, "1.20.1"),
            GameLoader::NeoForge
        ));
    }

    #[test]
    fn with_kilt_installing_one_loader_keeps_the_other_loaders_copy() {
        let fabric = cluster(GameLoader::Fabric, "1.21.1");
        let known = loaders(&[
            ("fabric", &[GameLoader::Fabric]),
            ("fabric-new", &[GameLoader::Fabric]),
            ("neo", &[GameLoader::NeoForge]),
            ("neo-new", &[GameLoader::NeoForge]),
        ]);

        assert_eq!(
            split_from(
                ContentType::Mod,
                "fabric-new",
                &hashes(&["neo", "fabric"]),
                &known,
                &fabric,
                kilt()
            ),
            HashSet::from(["neo".to_string()]),
            "a Fabric install supersedes only the Fabric copy"
        );
        assert_eq!(
            split_from(
                ContentType::Mod,
                "neo-new",
                &hashes(&["neo", "fabric"]),
                &known,
                &fabric,
                kilt()
            ),
            HashSet::from(["fabric".to_string()]),
            "a NeoForge install supersedes only the NeoForge copy"
        );
    }

    #[test]
    fn without_a_bridge_every_copy_is_replaced() {
        let fabric = cluster(GameLoader::Fabric, "1.21.1");
        let known = loaders(&[
            ("fabric", &[GameLoader::Fabric]),
            ("neo", &[GameLoader::NeoForge]),
        ]);

        assert!(
            split_from(
                ContentType::Mod,
                "neo",
                &hashes(&["fabric"]),
                &known,
                &fabric,
                Bridges::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn forge_and_neoforge_copies_on_neoforge_1_20_1_are_one_package() {
        let neoforge = cluster(GameLoader::NeoForge, "1.20.1");
        let known = loaders(&[
            ("forge", &[GameLoader::Forge]),
            ("neo", &[GameLoader::NeoForge]),
        ]);

        assert!(
            split_from(
                ContentType::Mod,
                "neo",
                &hashes(&["forge"]),
                &known,
                &neoforge,
                connector()
            )
            .is_empty(),
            "a Forge-tagged file is the cluster's own build on NeoForge 1.20.1"
        );
    }
}
