use std::future::Future;
use std::path::{Path, PathBuf};

use freya::prelude::{spawn_global, spawn_in_window};
use freya::query::{QueriesStorage, Query, QueryCapability, UseQuery, use_query};
use notify::{Event, EventKind};
use oneclient_core::{ClusterError, DataPackInfo, LEVEL_DAT, LauncherError, WORLD_ICON, WorldInfo};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterWorldsKeys {
    pub cluster_id: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterWorldsQuery;

impl QueryCapability for ClusterWorldsQuery {
    type Ok = Vec<WorldInfo>;
    type Err = LauncherError;
    type Keys = ClusterWorldsKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let cluster = state.clusters.get(keys.cluster_id).await?;
        run_blocking(move || oneclient_core::list_cluster_worlds(&cluster)).await
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorldSizeKeys {
    pub cluster_id: i64,
    pub world: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorldSizeQuery(WorldSizeKeys);

impl QueryCapability for WorldSizeQuery {
    type Ok = u64;
    type Err = LauncherError;
    type Keys = WorldSizeKeys;

    fn matches(&self, keys: &Self::Keys) -> bool {
        self.0 == *keys
    }

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let cluster = state.clusters.get(keys.cluster_id).await?;
        let world = keys.world.clone();
        run_blocking(move || oneclient_core::world_size(&cluster, &world)).await
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorldDataPacksKeys {
    pub cluster_id: i64,
    pub world: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorldDataPacksQuery;

impl QueryCapability for WorldDataPacksQuery {
    type Ok = Vec<DataPackInfo>;
    type Err = LauncherError;
    type Keys = WorldDataPacksKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        if keys.world.is_empty() {
            return Ok(Vec::new());
        }
        let state = crate::launcher::state()?;
        let cluster = state.clusters.get(keys.cluster_id).await?;
        let world = keys.world.clone();
        Ok(tokio::spawn(
            async move { oneclient_core::list_world_datapacks(&cluster, &world).await },
        )
        .await
        .map_err(std::io::Error::other)??)
    }
}

pub fn use_cluster_worlds(cluster_id: i64) -> UseQuery<ClusterWorldsQuery> {
    use_query(Query::new(
        ClusterWorldsKeys { cluster_id },
        ClusterWorldsQuery,
    ))
}

pub fn use_world_size(cluster_id: i64, world: String) -> UseQuery<WorldSizeQuery> {
    let keys = WorldSizeKeys { cluster_id, world };
    use_query(Query::new(keys.clone(), WorldSizeQuery(keys)))
}

pub fn try_world_size(query: &UseQuery<WorldSizeQuery>) -> Option<u64> {
    super::state::settled_or_loading(query)
}

pub fn use_world_datapacks(cluster_id: i64, world: String) -> UseQuery<WorldDataPacksQuery> {
    use_query(Query::new(
        WorldDataPacksKeys { cluster_id, world },
        WorldDataPacksQuery,
    ))
}

pub fn use_saves_folder_watch(folder: Option<PathBuf>, query: UseQuery<ClusterWorldsQuery>) {
    super::folder_watch::use_folder_watch(folder, true, touches_world_list, move || {
        query.invalidate()
    });
}

fn touches_world_list(saves: &Path, event: &Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }

    event.paths.iter().any(|path| {
        let parent = path.parent();
        parent == Some(saves)
            || (parent.and_then(Path::parent) == Some(saves)
                && path
                    .file_name()
                    .is_some_and(|name| name == LEVEL_DAT || name == WORLD_ICON))
    })
}

pub fn try_cluster_worlds(query: &UseQuery<ClusterWorldsQuery>) -> Option<Vec<WorldInfo>> {
    super::state::settled_or_loading(query)
}

pub fn try_world_datapacks(query: &UseQuery<WorldDataPacksQuery>) -> Option<Vec<DataPackInfo>> {
    super::state::settled_or_loading(query)
}

pub fn spawn_world_task(
    dispatch: crate::Actions,
    failure_title: &'static str,
    task: impl Future<Output = Result<(), LauncherError>> + 'static,
) {
    spawn_in_window(async move {
        if let Err(err) = task.await {
            dispatch
                .notify(failure_title)
                .body(err.to_string())
                .error()
                .send();
        }
    });
}

pub fn spawn_world_imports(dispatch: crate::Actions, cluster_id: i64, zips: Vec<PathBuf>) {
    spawn_global(async move {
        dispatch
            .notify(crate::i18n::t("oneclient.cluster.worlds.import.busy"))
            .toast_only()
            .send();
        for zip in zips {
            match import_world_zip(cluster_id, zip).await {
                Ok(name) => dispatch
                    .notify(crate::i18n::t("oneclient.cluster.worlds.import.done"))
                    .body(name)
                    .toast_only()
                    .send(),
                Err(err) => dispatch
                    .notify(crate::i18n::t("oneclient.cluster.worlds.import.failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        }
    });
}

pub async fn invalidate_world_contents(cluster_id: i64, world: String) {
    QueriesStorage::<WorldDataPacksQuery>::invalidate_all().await;
    QueriesStorage::<WorldSizeQuery>::invalidate_matching(WorldSizeKeys { cluster_id, world })
        .await;
}

async fn run_blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, ClusterError> + Send + 'static,
) -> Result<T, LauncherError> {
    Ok(tokio::task::spawn_blocking(task)
        .await
        .map_err(std::io::Error::other)??)
}

pub async fn add_world_datapacks(
    cluster_id: i64,
    world: String,
    files: Vec<PathBuf>,
) -> Result<(), LauncherError> {
    let state = crate::launcher::state()?;
    let cluster = state.clusters.get(cluster_id).await?;
    let result = oneclient_core::add_world_datapacks(&cluster, &world, &files).await;
    invalidate_world_contents(cluster_id, world).await;
    Ok(result?)
}

pub async fn import_world_zip(cluster_id: i64, zip: PathBuf) -> Result<String, LauncherError> {
    let _write = oneclient_core::busy::ClusterWrite::take(cluster_id);
    let state = crate::launcher::state()?;
    let cluster = state.clusters.get(cluster_id).await?;
    if let Some(busy) = oneclient_core::busy::cluster_write_block(&state.games, cluster_id) {
        return Err(oneclient_content::ContentError::InvalidData {
            reason: format!("{}: {busy}", cluster.name),
        }
        .into());
    }
    let result =
        tokio::spawn(async move { oneclient_core::import_world_zip(&cluster, &zip).await })
            .await
            .map_err(std::io::Error::other)?;
    QueriesStorage::<ClusterWorldsQuery>::invalidate_all().await;
    Ok(result?)
}

pub async fn delete_world(cluster_id: i64, world: String) -> Result<(), LauncherError> {
    let state = crate::launcher::state()?;
    let cluster = state.clusters.get(cluster_id).await?;
    let result = run_blocking(move || oneclient_core::delete_world(&cluster, &world)).await;
    QueriesStorage::<ClusterWorldsQuery>::invalidate_all().await;
    result
}

pub async fn invalidate_cluster_worlds() {
    QueriesStorage::<ClusterWorldsQuery>::invalidate_all().await;
}

/// Everything about worlds, for a change the app did not make itself such as
/// a CLI command
pub async fn invalidate_all_world_queries() {
    QueriesStorage::<ClusterWorldsQuery>::invalidate_all().await;
    QueriesStorage::<WorldDataPacksQuery>::invalidate_all().await;
    QueriesStorage::<WorldSizeQuery>::invalidate_all().await;
}

pub async fn delete_world_datapack(
    cluster_id: i64,
    world: String,
    file_name: String,
) -> Result<(), LauncherError> {
    let state = crate::launcher::state()?;
    let cluster = state.clusters.get(cluster_id).await?;
    let target = world.clone();
    let result =
        run_blocking(move || oneclient_core::delete_world_datapack(&cluster, &target, &file_name))
            .await;
    invalidate_world_contents(cluster_id, world).await;
    result
}
