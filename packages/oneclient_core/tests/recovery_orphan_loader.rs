#![cfg(unix)]

mod common;

use std::time::{Duration, SystemTime};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths;
use oneclient_content::packages::store::{cache_file_path, collect_unused_artifacts};
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::cluster as cluster_dao;

#[tokio::test]
async fn an_instance_without_its_file_takes_its_loader_from_moved_mod_links() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;

    let cached = cache_file_path(
        ContentType::Mod,
        ProviderId::Modrinth,
        "proj",
        "v1",
        "mod.jar",
    )
    .unwrap();
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    common::write_archive(
        &cached,
        vec![(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"moved","version":"1.0.0"}"#.to_vec(),
        )],
    )
    .await;
    age(&cached);
    let jar = std::fs::read(&cached).unwrap();

    let folder = "My Fabric Instance";
    let dir = paths::clusters_dir().unwrap().join(folder);
    let mods = dir.join(ContentType::Mod.folder_name());
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(dir.join(paths::DEDICATED_MARKER), b"").unwrap();
    let old_target = std::path::Path::new("/nonexistent/old drive/OneClient")
        .join("metadata")
        .join("packages")
        .join(
            cached
                .strip_prefix(paths::packages_cache_dir().unwrap())
                .unwrap(),
        );
    let placed = mods.join("mod.jar");
    std::os::unix::fs::symlink(&old_target, &placed).unwrap();

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, 1);
    assert_eq!(report.relinked_files, 1);

    let adopted = cluster_dao::get_by_folder_name(db, folder)
        .await
        .unwrap()
        .expect("the folder is adopted");
    assert_eq!(
        GameLoader::from_repr(adopted.mc_loader as u8),
        Some(GameLoader::Fabric)
    );

    let gc = collect_unused_artifacts(&state.services.content())
        .await
        .unwrap();
    assert_eq!(gc.artifacts_removed, 0);
    assert_eq!(std::fs::read(&placed).unwrap(), jar);
}

fn age(path: &std::path::Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3 * 60 * 60))
        .unwrap();
}
