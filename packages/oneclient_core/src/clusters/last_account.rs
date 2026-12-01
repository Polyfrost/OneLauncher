use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use uuid::Uuid;

use crate::LauncherResult;
use crate::state::LauncherState;

pub async fn last_account(state: &LauncherState, cluster_id: i64) -> LauncherResult<Option<Uuid>> {
    let id = flag_dao::get(&state.services.db, cluster_id, ClusterFlag::LastAccount).await?;
    Ok(id.and_then(|id| Uuid::parse_str(&id).ok()))
}

pub async fn set_last_account(
    state: &LauncherState,
    cluster_id: i64,
    account: Uuid,
) -> LauncherResult<()> {
    let id = account.to_string();
    Ok(flag_dao::set(
        &state.services.db,
        cluster_id,
        ClusterFlag::LastAccount,
        Some(&id),
    )
    .await?)
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use oneclient_common::domain::GameLoader;

    use super::*;
    use crate::clusters::CreateClusterOptions;

    #[tokio::test]
    async fn each_cluster_remembers_only_its_own_latest_account() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let global = state.settings.read().global_game_settings.clone();
        let mut ids = Vec::new();
        for version in ["26.1", "26.1.2"] {
            let options = CreateClusterOptions::new(version, version, GameLoader::Fabric);
            let cluster = state.clusters.create_provisioned(&global, options).await;
            ids.push(cluster.unwrap().unwrap().id);
        }
        let (first, second) = (Uuid::from_u128(1), Uuid::from_u128(2));

        set_last_account(&state, ids[0], first).await.unwrap();
        set_last_account(&state, ids[0], second).await.unwrap();

        assert_eq!(last_account(&state, ids[0]).await.unwrap(), Some(second));
        assert_eq!(last_account(&state, ids[1]).await.unwrap(), None);
    }
}
