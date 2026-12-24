#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths;
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::cache_file_path;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::{artifact as artifact_dao, cluster as cluster_dao};

#[tokio::test]
async fn reconstruct_leaves_links_outside_the_cache_alone() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let global = state.settings.read().global_game_settings.clone();

    let cached = cache_file_path(
        ContentType::Mod,
        ProviderId::Modrinth,
        "proj",
        "v1",
        "cached.jar",
    )
    .unwrap();
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    std::fs::write(&cached, b"cached mod!!").unwrap();
    let packages = paths::packages_cache_dir().unwrap();
    let upper = packages
        .with_file_name("PACKAGES")
        .join(cached.strip_prefix(&packages).unwrap());
    let cached_spelling = if upper.exists() {
        upper
    } else {
        cached.clone()
    };

    let mut clusters = Vec::new();
    for name in ["External", "Legacy", "Cached"] {
        let cluster = state
            .clusters
            .create(
                &global,
                CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
            )
            .await
            .unwrap();
        let target = if name == "Cached" {
            cached_spelling.clone()
        } else {
            let target = paths::data_dir().unwrap().join(format!("{name}.jar"));
            std::fs::write(&target, format!("{name} mod")).unwrap();
            target
        };
        let mods = cluster.dir().unwrap().join(ContentType::Mod.folder_name());
        std::fs::create_dir_all(&mods).unwrap();
        let link = mods.join(format!("{}.jar", name.to_lowercase()));
        std::os::unix::fs::symlink(&target, &link).unwrap();

        if name == "Legacy" {
            let hash = polyio::sha1_file(&link).await.unwrap();
            artifact_dao::insert_artifact(
                db,
                &hash,
                ContentType::Mod as i64,
                link.to_str().unwrap(),
                "Legacy.jar",
                Some(10),
            )
            .await
            .unwrap();
        }

        assert!(cluster_dao::delete_by_id(db, cluster.id).await.unwrap());
        clusters.push((cluster.folder_name.clone(), mods));
    }

    let cache = paths::packages_cache_dir().unwrap();
    let watched: Vec<PathBuf> = std::iter::once(cache)
        .chain(clusters.iter().map(|(_, mods)| mods.clone()))
        .collect();
    let before: Vec<_> = watched.iter().map(|dir| snapshot(dir)).collect();

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, 3);
    assert_eq!(
        report.relinked_files, 1,
        "only the link into the cache is relinked"
    );

    let after: Vec<_> = watched.iter().map(|dir| snapshot(dir)).collect();
    assert_eq!(after, before, "no link or cache file may change");

    for ((folder, _), expected) in clusters.iter().zip([&[][..], &[][..], &["cached.jar"][..]]) {
        let row = cluster_dao::get_by_folder_name(db, folder)
            .await
            .unwrap()
            .expect("the folder is adopted");
        let linked: Vec<String> =
            PackageStore::list_linked_artifacts(row.id, &state.services.content())
                .await
                .unwrap()
                .into_iter()
                .map(|link| link.cluster_file_name)
                .collect();
        assert_eq!(linked, expected, "{folder}");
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
