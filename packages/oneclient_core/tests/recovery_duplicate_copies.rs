#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths;
use oneclient_content::packages::store::{
    artifact_absolute_path, cache_file_path, remove_unreferenced_files,
};
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::{artifact as artifact_dao, cluster as cluster_dao};

const JAR: &[u8] = b"PK\x05\x06 one jar from two providers";

#[tokio::test]
async fn reconstruct_points_links_at_the_indexed_copy_and_cleanup_drops_only_the_other() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let global = state.settings.read().global_game_settings.clone();

    let modrinth = cached(ProviderId::Modrinth, "proj", "v1", "same.jar", JAR);
    let curseforge = cached(ProviderId::CurseForge, "123", "456", "same.jar", JAR);
    let hash = polyio::normalize_hash(&polyio::sha1_file(&modrinth).await.unwrap());

    let mut links = Vec::new();
    for (name, target) in [("One", &modrinth), ("Two", &curseforge)] {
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
        let link = mods.join("same.jar");
        std::os::unix::fs::symlink(target, &link).unwrap();
        assert!(cluster_dao::delete_by_id(db, cluster.id).await.unwrap());
        links.push(link);
    }

    let cache = paths::packages_cache_dir().unwrap();
    let before = snapshot(&cache);

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, 2);
    assert_eq!(report.relinked_files, 2);
    assert_eq!(snapshot(&cache), before, "recovery deletes no cache file");

    let row = artifact_dao::get_artifact_by_hash(db, &hash)
        .await
        .unwrap()
        .unwrap();
    let indexed = artifact_absolute_path(&row.path).unwrap();
    let other = if indexed == modrinth {
        curseforge.clone()
    } else {
        assert_eq!(indexed, curseforge);
        modrinth.clone()
    };

    let indexed_id = polyio::file_id(&indexed).await.unwrap();
    for link in &links {
        assert!(
            std::fs::symlink_metadata(link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            polyio::file_id(link).await.unwrap(),
            indexed_id,
            "{}",
            link.display()
        );
    }

    let gc = remove_unreferenced_files(&state.services.content())
        .await
        .unwrap();
    assert_eq!(gc.files_removed, 1);

    let mut expected = before;
    assert!(expected.remove(&other).is_some());
    assert_eq!(snapshot(&cache), expected, "only the unlinked copy goes");
    for link in &links {
        assert_eq!(std::fs::read(link).unwrap(), JAR, "{}", link.display());
    }
}

fn cached(provider: ProviderId, project: &str, version: &str, name: &str, bytes: &[u8]) -> PathBuf {
    let path = cache_file_path(ContentType::Mod, provider, project, version, name).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3 * 60 * 60))
        .unwrap();
    path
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
