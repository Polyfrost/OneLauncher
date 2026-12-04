use std::collections::HashMap;
use std::sync::Arc;

use freya::query::{Query, QueryCapability, QueryStateData, UseQuery, use_query};
use oneclient_common::domain::GameLoader;
use oneclient_core::{GameVersionKind, LauncherError, VersionArts, VersionMetadata};
use oneclient_db::models::ClusterId;

use crate::launcher::off_ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VersionsMetadataQuery;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VersionsMetadataKeys;

impl QueryCapability for VersionsMetadataQuery {
    type Ok = Vec<VersionMetadata>;
    type Err = LauncherError;
    type Keys = VersionsMetadataKeys;

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        off_ui(async move {
            let metadata = state
                .versions
                .metadata(&state.services.requester.config().meta_url_base)
                .await;
            if !metadata.is_empty() {
                return Ok(metadata);
            }
            state.versions.sync(&state.services).await?;
            Ok(state
                .versions
                .metadata(&state.services.requester.config().meta_url_base)
                .await)
        })
        .await
    }
}

pub fn use_versions() -> UseQuery<VersionsMetadataQuery> {
    use_query(Query::new(VersionsMetadataKeys, VersionsMetadataQuery))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VersionArtsQuery;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VersionArtsKeys;

impl QueryCapability for VersionArtsQuery {
    type Ok = Arc<VersionArts>;
    type Err = LauncherError;
    type Keys = VersionArtsKeys;

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let arts = state
            .versions
            .arts(&state.services.requester.config().meta_url_base)
            .await;
        if !arts.is_empty() {
            return Ok(Arc::new(arts));
        }
        state.versions.sync(&state.services).await?;
        Ok(Arc::new(
            state
                .versions
                .arts(&state.services.requester.config().meta_url_base)
                .await,
        ))
    }
}

pub fn use_version_arts() -> UseQuery<VersionArtsQuery> {
    use_query(Query::new(VersionArtsKeys, VersionArtsQuery))
}

/// A failed fetch reads as an empty list rather than `None` so callers that
/// block on this don't wait forever when the network is down
pub fn versions_metadata(query: &UseQuery<VersionsMetadataQuery>) -> Option<Vec<VersionMetadata>> {
    let reader = query.read();
    let state = reader.state();
    match &*state {
        QueryStateData::Settled { res: Err(_), .. } => Some(Vec::new()),
        other => other.ok().cloned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LoaderVersionsQuery;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LoaderVersionsKeys {
    pub mc_version: String,
    pub loader: GameLoader,
}

impl QueryCapability for LoaderVersionsQuery {
    type Ok = Arc<[String]>;
    type Err = LauncherError;
    type Keys = LoaderVersionsKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let keys = keys.clone();
        Ok(off_ui(async move {
            let mut metadata = state.metadata.lock().await;
            oneclient_core::get_loader_versions(
                &mut metadata,
                &state.services.mc(),
                &keys.mc_version,
                keys.loader,
            )
            .await
        })
        .await?
        .into())
    }
}

pub fn use_loader_versions(
    mc_version: String,
    loader: GameLoader,
) -> UseQuery<LoaderVersionsQuery> {
    use_query(Query::new(
        LoaderVersionsKeys { mc_version, loader },
        LoaderVersionsQuery,
    ))
}

pub fn loader_versions(query: &UseQuery<LoaderVersionsQuery>) -> Arc<[String]> {
    super::state::settled_or_loading(query).unwrap_or_else(|| Arc::from([]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterLoaderVersionsQuery;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ClusterLoaderVersionsKeys {
    pub cluster_id: ClusterId,
    pub mc_version: String,
    pub loader: GameLoader,
}

impl QueryCapability for ClusterLoaderVersionsQuery {
    type Ok = Arc<[String]>;
    type Err = LauncherError;
    type Keys = ClusterLoaderVersionsKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let cluster_id = keys.cluster_id;
        Ok(off_ui(async move {
            let cluster = state.clusters.get(cluster_id).await?;
            oneclient_core::clusters::selectable_loader_versions(&state, &cluster).await
        })
        .await?
        .into())
    }
}

pub fn use_cluster_loader_versions(
    cluster_id: ClusterId,
    mc_version: String,
    loader: GameLoader,
) -> UseQuery<ClusterLoaderVersionsQuery> {
    use_query(Query::new(
        ClusterLoaderVersionsKeys {
            cluster_id,
            mc_version,
            loader,
        },
        ClusterLoaderVersionsQuery,
    ))
}

pub fn cluster_loader_versions(query: &UseQuery<ClusterLoaderVersionsQuery>) -> Arc<[String]> {
    super::state::settled_or_loading(query).unwrap_or_else(|| Arc::from([]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GameVersionsQuery;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GameVersionsKeys;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameVersion {
    pub id: String,
    pub kind: GameVersionKind,
    pub released: String,
}

impl QueryCapability for GameVersionsQuery {
    type Ok = Arc<[GameVersion]>;
    type Err = LauncherError;
    type Keys = GameVersionsKeys;

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;

        tokio::spawn(async move {
            let raw = {
                let mut metadata = state.metadata.lock().await;
                oneclient_core::get_version_ids(&mut metadata, &state.services.mc()).await?
            };

            let prepared: Arc<[GameVersion]> = raw
                .into_iter()
                .map(|info| GameVersion {
                    id: info.id,
                    kind: info.kind,
                    released: info.released.format("%d %b %Y").to_string(),
                })
                .collect();

            Ok(prepared)
        })
        .await
        .map_err(|err| LauncherError::Minecraft(err.to_string()))?
    }
}

pub fn use_game_versions() -> UseQuery<GameVersionsQuery> {
    use_query(Query::new(GameVersionsKeys, GameVersionsQuery))
}

pub fn game_versions(query: &UseQuery<GameVersionsQuery>) -> Option<Arc<[GameVersion]>> {
    super::state::settled_or_loading(query)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VersionLoadersQuery;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VersionLoadersKeys {
    pub mc_version: String,
}

impl QueryCapability for VersionLoadersQuery {
    type Ok = Vec<GameLoader>;
    type Err = LauncherError;
    type Keys = VersionLoadersKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let mut metadata = state.metadata.lock().await;
        Ok(oneclient_core::get_loaders_for_version(
            &mut metadata,
            &state.services.mc(),
            &keys.mc_version,
        )
        .await?)
    }
}

pub fn use_version_loaders(mc_version: String) -> UseQuery<VersionLoadersQuery> {
    use_query(Query::new(
        VersionLoadersKeys { mc_version },
        VersionLoadersQuery,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JavaMajorsQuery;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct JavaMajorsKeys {
    /// Each version with the loader it launches on. A loader's version info can
    /// ask for a different Java than vanilla does: OneClient's 1.8.9 runs on 25,
    /// where vanilla 1.8.9 says 8
    pub versions: Vec<(String, GameLoader)>,
}

impl QueryCapability for JavaMajorsQuery {
    type Ok = HashMap<String, u32>;
    type Err = LauncherError;
    type Keys = JavaMajorsKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        if keys.versions.is_empty() {
            return Ok(HashMap::new());
        }

        let state = crate::launcher::state()?;
        let wanted = keys.versions.clone();

        tokio::spawn(async move {
            let mc = state.services.mc();

            let resolved = {
                let mut metadata = state.metadata.lock().await;
                let mut resolved = Vec::with_capacity(wanted.len());
                for (id, loader) in &wanted {
                    let Ok((version, _, _)) =
                        oneclient_core::game::resolve_minecraft_version(&mut metadata, &mc, id)
                            .await
                    else {
                        continue;
                    };
                    // The same loader version a new cluster would get, so the
                    // Java shown is the one it will launch with
                    let loader_version = oneclient_core::game::get_loader_version(
                        &mut metadata,
                        &mc,
                        id,
                        *loader,
                        None,
                    )
                    .await
                    .ok()
                    .flatten();
                    resolved.push((id.clone(), version, *loader, loader_version));
                }
                resolved
            };

            let lookups = resolved.into_iter().map(|(id, version, loader, loader_version)| {
                let mc = mc.clone();
                async move {
                    let info = oneclient_core::game::download_version_info(
                        &mc,
                        None,
                        &version,
                        loader,
                        loader_version.as_ref(),
                        false,
                    )
                    .await
                    .ok()?;
                    Some((id, info.java_version?.major_version))
                }
            });

            let majors = futures_util::future::join_all(lookups)
                .await
                .into_iter()
                .flatten()
                .collect();

            Ok(majors)
        })
        .await
        .map_err(|err| LauncherError::Minecraft(err.to_string()))?
    }
}

pub fn use_java_majors(versions: Vec<(String, GameLoader)>) -> UseQuery<JavaMajorsQuery> {
    use_query(Query::new(JavaMajorsKeys { versions }, JavaMajorsQuery))
}

pub fn java_majors(query: &UseQuery<JavaMajorsQuery>) -> HashMap<String, u32> {
    super::state::settled_or_loading(query).unwrap_or_default()
}
