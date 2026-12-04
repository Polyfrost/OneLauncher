mod common;

use std::time::{Duration, SystemTime};

use oneclient_common::domain::GameLoader;
use oneclient_content::packages::store::artifact_absolute_path;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_db::dao::artifact as artifact_dao;

fn backdate(path: &std::path::Path) {
    let stale = SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(stale))
        .unwrap();
}

#[tokio::test]
async fn a_deleted_clusters_mods_are_offered_and_cleared_without_a_restart() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();

    let kept = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Kept", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let deleted = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Deleted", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    common::link_modrinth_cached_jar(&state, kept.id, "kept-v1", b"kept jar", "kept-hash").await;
    common::link_modrinth_cached_jar(&state, deleted.id, "gone-v1", b"gone jar", "gone-hash").await;

    let path_of = async |hash: &str| {
        let row = artifact_dao::get_artifact_by_hash(&state.services.db, hash)
            .await
            .unwrap()
            .unwrap();
        artifact_absolute_path(&row.path).unwrap()
    };
    let kept_jar = path_of("kept-hash").await;
    let gone_jar = path_of("gone-hash").await;
    backdate(&kept_jar);
    backdate(&gone_jar);

    state.clusters.delete(deleted.id, true).await.unwrap();

    let report = oneclient_core::storage::storage_report(&state)
        .await
        .unwrap();
    assert_eq!(
        report.unreferenced_cache.files, 1,
        "the deleted cluster's mod is reclaimable straight away"
    );

    oneclient_core::storage::clean_unreferenced_cache(&state)
        .await
        .unwrap();

    assert!(!gone_jar.exists(), "the deleted cluster's mod is removed");
    assert!(kept_jar.exists(), "a mod another cluster uses is kept");
    assert!(
        artifact_dao::get_artifact_by_hash(&state.services.db, "kept-hash")
            .await
            .unwrap()
            .is_some()
    );
}
