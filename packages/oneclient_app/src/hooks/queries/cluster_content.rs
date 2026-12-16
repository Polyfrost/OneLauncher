use freya::prelude::{spawn, use_hook};
use freya::query::{QueriesStorage, Query, QueryCapability, UseQuery, use_query};
use notify::{Event, EventKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oneclient_content::packages::release_migration::{
    has_migratable_packages, has_packages_to_migrate,
};
use oneclient_content::packages::{ContentType, PackageStore, ProviderId};
use oneclient_core::game::{DuplicateMods, FolderPack, list_folder_packs};
use oneclient_core::{LauncherError, LinkedArtifactInfo};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::models::{ClusterId, ClusterReleaseIdentityRow};

use crate::launcher::off_ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterContentQuery {
    pub cluster_id: ClusterId,
    pub content_type: ContentType,
    pub listed_on: Option<ProviderId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterContentKeys {
    pub cluster_id: ClusterId,
    pub content_type: ContentType,
    pub listed_on: Option<ProviderId>,
}

impl QueryCapability for ClusterContentQuery {
    type Ok = Vec<LinkedArtifactInfo>;
    type Err = LauncherError;
    type Keys = ClusterContentKeys;

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let content = state.services.content();
        let mut all = PackageStore::list_linked_artifacts(self.cluster_id, &content).await?;
        if let Some(provider) = self.listed_on {
            let identities =
                artifact_dao::list_cluster_release_identities(&content.db, self.cluster_id).await?;
            prefer_provider(&mut all, &identities, provider);
        }
        Ok(all
            .into_iter()
            .filter(|item| item.content_type == self.content_type)
            .collect())
    }
}

fn prefer_provider(
    items: &mut [LinkedArtifactInfo],
    identities: &[ClusterReleaseIdentityRow],
    provider: ProviderId,
) {
    for item in items
        .iter_mut()
        .filter(|item| item.provider != Some(provider))
    {
        if let Some(identity) = identities
            .iter()
            .find(|identity| identity.hash == item.hash && identity.provider == provider as i64)
        {
            item.provider = Some(provider);
            item.project_id = Some(identity.project_id.clone());
            item.version_id = Some(identity.version_id.clone());
        }
    }
}

pub fn use_cluster_content(
    cluster_id: ClusterId,
    content_type: ContentType,
) -> UseQuery<ClusterContentQuery> {
    cluster_content_query(cluster_id, content_type, None)
}

pub fn use_cluster_content_listed_on(
    cluster_id: ClusterId,
    content_type: ContentType,
    provider: ProviderId,
) -> UseQuery<ClusterContentQuery> {
    cluster_content_query(cluster_id, content_type, Some(provider))
}

fn cluster_content_query(
    cluster_id: ClusterId,
    content_type: ContentType,
    listed_on: Option<ProviderId>,
) -> UseQuery<ClusterContentQuery> {
    use_query(Query::new(
        ClusterContentKeys {
            cluster_id,
            content_type,
            listed_on,
        },
        ClusterContentQuery {
            cluster_id,
            content_type,
            listed_on,
        },
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FolderPacksQuery;

impl QueryCapability for FolderPacksQuery {
    type Ok = Vec<FolderPack>;
    type Err = LauncherError;
    type Keys = (ClusterId, ContentType);

    async fn run(&self, (cluster_id, content_type): &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let cluster = state.clusters.get(*cluster_id).await?;
        let content_type = *content_type;
        Ok(
            off_ui(async move { list_folder_packs(&state.services, &cluster, content_type).await })
                .await,
        )
    }
}

pub fn use_folder_packs(cluster_id: ClusterId, content_type: ContentType) -> Vec<FolderPack> {
    let query = use_query(Query::new((cluster_id, content_type), FolderPacksQuery));
    super::state::settled_or_loading(&query).unwrap_or_default()
}

pub fn cluster_content_items(query: &UseQuery<ClusterContentQuery>) -> Vec<LinkedArtifactInfo> {
    super::state::settled_or_loading(query).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MigratableRoutesQuery;

impl QueryCapability for MigratableRoutesQuery {
    type Ok = Arc<HashSet<(ClusterId, ClusterId)>>;
    type Err = LauncherError;
    type Keys = Vec<(ClusterId, ClusterId)>;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let routes = keys.clone();
        off_ui(async move {
            let content = state.services.content();
            let mut migratable = HashSet::new();
            for (target, source) in routes {
                let found = if source == target {
                    has_migratable_packages(source, &content).await?
                } else {
                    has_packages_to_migrate(source, target, &state.bundles, &content).await?
                };
                if found {
                    migratable.insert((target, source));
                }
            }
            Ok(Arc::new(migratable))
        })
        .await
    }
}

pub fn use_migratable_routes(
    routes: Vec<(ClusterId, ClusterId)>,
) -> Arc<HashSet<(ClusterId, ClusterId)>> {
    let query = use_query(Query::new(routes, MigratableRoutesQuery));
    super::state::settled_or_loading(&query).unwrap_or_default()
}

pub fn use_is_migration_source(cluster_id: ClusterId) -> bool {
    use_migratable_routes(vec![(cluster_id, cluster_id)]).contains(&(cluster_id, cluster_id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShadowedModsQuery;

impl QueryCapability for ShadowedModsQuery {
    type Ok = Arc<DuplicateMods>;
    type Err = LauncherError;
    type Keys = ClusterId;

    async fn run(&self, cluster_id: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let cluster_id = *cluster_id;
        Ok(off_ui(async move {
            Arc::new(oneclient_core::game::shadowed_bundle_mods(&state, cluster_id).await)
        })
        .await)
    }
}

pub fn use_shadowed_mods(cluster_id: ClusterId) -> Arc<DuplicateMods> {
    let query = use_query(Query::new(cluster_id, ShadowedModsQuery));
    super::state::settled_or_loading(&query).unwrap_or_default()
}

pub fn use_mods_folder_sync(cluster_id: ClusterId, folder: Option<PathBuf>) {
    let sync = move || {
        spawn(async move {
            let changed = off_ui(async move {
                let Ok(state) = crate::launcher::state() else {
                    return false;
                };
                oneclient_core::game::sync_cluster_mods(&state, cluster_id).await
            })
            .await;

            if changed {
                super::mutations::invalidate_cluster_queries().await;
            }
        });
    };

    use_hook(sync);
    super::folder_watch::use_folder_watch(folder, false, touches_jar, sync);
}

pub fn use_packs_folder_watch(game_folder: Option<PathBuf>, cluster_folder: Option<PathBuf>) {
    let refresh = || {
        spawn(async {
            QueriesStorage::<FolderPacksQuery>::invalidate_all().await;
            QueriesStorage::<ClusterContentQuery>::invalidate_all().await;
        });
    };
    super::folder_watch::use_folder_watch(game_folder, true, touches_pack, refresh);
    super::folder_watch::use_folder_watch(cluster_folder, true, touches_pack, refresh);
}

fn touches_pack(_root: &Path, event: &Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }

    event.paths.iter().any(|path| {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        !name.starts_with('.')
            && (name == "pack.mcmeta"
                || name == "pack.png"
                || name.to_ascii_lowercase().ends_with(".zip")
                || !path.exists()
                || path.is_dir())
    })
}

fn touches_jar(_root: &Path, event: &Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }

    event.paths.iter().any(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name.ends_with(".jar") || name.ends_with(".disabled")
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_core::SeenStatus;

    fn identity(provider: ProviderId, project: &str, version: &str) -> ClusterReleaseIdentityRow {
        ClusterReleaseIdentityRow {
            hash: "shared".into(),
            provider: provider as i64,
            project_id: project.into(),
            version_id: version.into(),
        }
    }

    #[test]
    fn a_file_on_both_stores_is_listed_under_the_one_being_browsed() {
        let item = LinkedArtifactInfo {
            hash: "shared".into(),
            cluster_file_name: "modmenu.jar".into(),
            enabled: true,
            content_type: ContentType::Mod,
            file_name: "modmenu.jar".into(),
            size_bytes: None,
            project_id: Some("308702".into()),
            version_id: Some("10155875".into()),
            display_name: None,
            display_version: None,
            provider: Some(ProviderId::CurseForge),
            published_at: None,
            added_at: None,
            seen_status: SeenStatus::Seen,
        };
        let identities = [
            identity(ProviderId::CurseForge, "308702", "10155875"),
            identity(ProviderId::Modrinth, "mOgUt4GM", "hlDwy5VJ"),
        ];

        for (provider, project, version) in [
            (ProviderId::Modrinth, "mOgUt4GM", "hlDwy5VJ"),
            (ProviderId::CurseForge, "308702", "10155875"),
        ] {
            let mut items = [item.clone()];
            prefer_provider(&mut items, &identities, provider);
            assert_eq!(items[0].provider, Some(provider));
            assert_eq!(items[0].project_id.as_deref(), Some(project));
            assert_eq!(items[0].version_id.as_deref(), Some(version));
        }
    }
}
