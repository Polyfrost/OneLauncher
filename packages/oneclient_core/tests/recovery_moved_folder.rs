#![cfg(unix)]

use std::time::{Duration, SystemTime};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths;
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::{cache_file_path, collect_unused_artifacts};
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::cluster as cluster_dao;

#[tokio::test]
async fn dangling_links_from_a_moved_data_folder_are_repointed_and_kept_through_gc() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Moved", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let jar = b"PK\x05\x06 a mod from before the folder moved".to_vec();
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

    let packages = paths::packages_cache_dir().unwrap();
    let old_root = std::path::Path::new("/nonexistent/old drive/OneClient");
    let old_target = old_root
        .join("metadata")
        .join("packages")
        .join(cached.strip_prefix(&packages).unwrap());
    let stray_target = old_root.join("elsewhere").join("other.jar");

    let mods = cluster.dir().unwrap().join(ContentType::Mod.folder_name());
    std::fs::create_dir_all(&mods).unwrap();
    let placed = mods.join("mod.jar");
    let stray = mods.join("other.jar");
    std::os::unix::fs::symlink(&old_target, &placed).unwrap();
    std::os::unix::fs::symlink(&stray_target, &stray).unwrap();
    assert!(std::fs::metadata(&placed).is_err(), "the link must dangle");

    assert!(cluster_dao::delete_by_id(db, cluster.id).await.unwrap());

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, 1);
    assert_eq!(
        report.relinked_files, 1,
        "the dangling link must be repointed and relinked"
    );

    let gc = collect_unused_artifacts(&state.services.content())
        .await
        .unwrap();
    assert_eq!(
        gc.artifacts_removed, 0,
        "GC evicted a package a moved cluster uses"
    );
    assert_eq!(std::fs::read(&cached).unwrap(), jar);
    assert_eq!(std::fs::read(&placed).unwrap(), jar);
    assert_eq!(
        std::fs::read_link(&stray).unwrap(),
        stray_target,
        "a link outside the packages folder must be left alone"
    );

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
