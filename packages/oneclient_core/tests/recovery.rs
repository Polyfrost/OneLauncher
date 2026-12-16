use std::time::{Duration, SystemTime};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::{cache_file_path, collect_unused_artifacts, link_or_copy};
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::cluster as cluster_dao;

#[tokio::test]
async fn adopted_clusters_keep_their_packages_through_reconstruct_and_gc() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Reset", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let jar = b"PK\x05\x06 a mod the user had installed".to_vec();
    let cached = cache_file_path(
        ContentType::Mod,
        ProviderId::Modrinth,
        "proj",
        "v1",
        "mod.jar",
    )
    .unwrap();
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    std::fs::write(&cached, &jar).unwrap();
    age(&cached);

    let mods = cluster.dir().unwrap().join(ContentType::Mod.folder_name());
    let placed = mods.join("mod.jar");
    link_or_copy(&cached, &placed).await.unwrap();

    assert!(cluster_dao::delete_by_id(db, cluster.id).await.unwrap());

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, 1);
    assert_eq!(
        report.relinked_files, 1,
        "the cluster's mod must be relinked"
    );

    let gc = collect_unused_artifacts(&state.services.content())
        .await
        .unwrap();
    assert_eq!(
        gc.artifacts_removed, 0,
        "GC evicted a package an adopted cluster uses"
    );
    assert_eq!(std::fs::read(&cached).unwrap(), jar);
    assert_eq!(std::fs::read(&placed).unwrap(), jar);

    let adopted = cluster_dao::get_by_folder_name(db, &cluster.folder_name)
        .await
        .unwrap()
        .expect("the folder is adopted");
    let linked: Vec<String> =
        PackageStore::list_linked_artifacts(adopted.id, &state.services.content())
            .await
            .unwrap()
            .into_iter()
            .map(|link| link.cluster_file_name)
            .collect();
    assert_eq!(linked, ["mod.jar"]);
}

fn age(path: &std::path::Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3 * 60 * 60))
        .unwrap();
}
