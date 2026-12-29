use std::path::{Path, PathBuf};

use freya::query::{Query, QueryCapability, UseQuery, use_query};
use notify::{Event, EventKind};
use oneclient_core::{LauncherError, SchematicInfo};

use crate::launcher::off_ui_blocking;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterSchematicsQuery;

impl QueryCapability for ClusterSchematicsQuery {
    type Ok = Vec<SchematicInfo>;
    type Err = LauncherError;
    type Keys = i64;

    async fn run(&self, cluster_id: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let cluster = state.clusters.get(*cluster_id).await?;
        Ok(off_ui_blocking(move || oneclient_core::list_cluster_schematics(&cluster)).await?)
    }
}

pub fn use_cluster_schematics(cluster_id: i64) -> UseQuery<ClusterSchematicsQuery> {
    use_query(Query::new(cluster_id, ClusterSchematicsQuery))
}

pub fn try_cluster_schematics(
    query: &UseQuery<ClusterSchematicsQuery>,
) -> Option<Vec<SchematicInfo>> {
    super::state::settled_or_loading(query)
}

pub fn use_schematic_folder_watch(
    folder: Option<PathBuf>,
    query: UseQuery<ClusterSchematicsQuery>,
) {
    super::folder_watch::use_recursive_folder_watch(folder, touches_schematic, move || {
        query.invalidate()
    });
}

fn touches_schematic(_root: &Path, event: &Event) -> bool {
    !matches!(event.kind, EventKind::Access(_))
}
