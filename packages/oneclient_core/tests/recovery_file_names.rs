use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths;
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::cache_file_path;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::cluster as cluster_dao;

#[tokio::test]
async fn recovered_files_keep_the_name_they_have_in_the_cluster() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let global = state.settings.read().global_game_settings.clone();

    let jar = b"PK\x05\x06 a mod that is already cached".to_vec();
    let cached = cache_file_path(
        ContentType::Mod,
        ProviderId::Modrinth,
        "proj",
        "v1",
        "original.jar",
    )
    .unwrap();
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    std::fs::write(&cached, &jar).unwrap();

    let foreign = paths::data_dir().unwrap().join("outside.jar");
    std::fs::write(&foreign, b"PK\x05\x06 a mod kept outside the cache").unwrap();

    let mut adopted = Vec::new();
    for (name, on_disk, expected) in [
        ("Renamed", "renamed.jar", ("renamed.jar", true)),
        ("Case", "ORIGINAL.jar", ("ORIGINAL.jar", true)),
        (
            "Off",
            "Renamed Off.jar.disabled",
            ("Renamed Off.jar", false),
        ),
    ] {
        let cluster = state
            .clusters
            .create(
                &global,
                CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
            )
            .await
            .unwrap();
        let mods = cluster.dir().unwrap().join(ContentType::Mod.folder_name());
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join(on_disk), &jar).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&foreign, mods.join("linked.jar")).unwrap();

        assert!(cluster_dao::delete_by_id(db, cluster.id).await.unwrap());
        adopted.push((cluster.folder_name.clone(), mods, expected));
    }

    let cache = paths::packages_cache_dir().unwrap();
    let cache_before = snapshot(&cache);
    let mods_before: Vec<_> = adopted.iter().map(|(_, mods, _)| snapshot(mods)).collect();

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, 3);
    assert_eq!(report.relinked_files, 3);

    assert_eq!(snapshot(&cache), cache_before, "the cache must not change");
    let mods_after: Vec<_> = adopted.iter().map(|(_, mods, _)| snapshot(mods)).collect();
    assert_eq!(mods_after, mods_before, "the cluster files must not change");

    for (folder, _, (name, enabled)) in &adopted {
        let row = cluster_dao::get_by_folder_name(db, folder)
            .await
            .unwrap()
            .expect("the folder is adopted");
        let linked: Vec<_> = PackageStore::list_linked_artifacts(row.id, &state.services.content())
            .await
            .unwrap()
            .into_iter()
            .map(|link| (link.cluster_file_name, link.enabled))
            .collect();
        assert_eq!(linked, [(name.to_string(), *enabled)], "{folder}");
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_type = entry.file_type().unwrap();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                files.insert(path, target.into_os_string().into_encoded_bytes());
            } else {
                files.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    files
}
