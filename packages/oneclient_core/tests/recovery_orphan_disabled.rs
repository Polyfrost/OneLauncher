mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use oneclient_common::domain::ProviderId;
use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
#[cfg(unix)]
use oneclient_content::packages::store::cache_file_path;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::cluster as cluster_dao;
use oneclient_db::models::ClusterKind;

const FABRIC: &str = "fabric.mod.json";
const FORGE: &str = "META-INF/mods.toml";

#[tokio::test]
async fn orphan_instances_count_disabled_jars_but_enabled_ones_win() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;

    let disabled_only = orphan(
        "Disabled Only",
        &[
            ("Fabric Mod.jar.disabled", FABRIC),
            ("Other.JAR.disabled", FABRIC),
        ],
    )
    .await;
    let mixed = orphan(
        "Mixed",
        &[
            ("forge.jar", FORGE),
            ("a.jar.disabled", FABRIC),
            ("b.jar.disabled", FABRIC),
        ],
    )
    .await;

    let mods = |dir: &Path| dir.join(ContentType::Mod.folder_name());
    let mut watched = vec![mods(&disabled_only), mods(&mixed)];
    let mut expected_loaders = vec![
        ("Disabled Only", GameLoader::Fabric),
        ("Mixed", GameLoader::Forge),
    ];
    let mut expected_relinked = 5;

    #[cfg(unix)]
    {
        let cached = cache_file_path(
            ContentType::Mod,
            ProviderId::Modrinth,
            "proj",
            "v1",
            "linked.jar",
        )
        .unwrap();
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        common::write_archive(&cached, vec![(FABRIC, b"{}".to_vec())]).await;
        let old_target = Path::new("/nonexistent/old drive/OneClient")
            .join("metadata")
            .join("packages")
            .join(
                cached
                    .strip_prefix(paths::packages_cache_dir().unwrap())
                    .unwrap(),
            );

        for (folder, target) in [("Linked Off", cached.clone()), ("Moved Off", old_target)] {
            let dir = orphan(folder, &[]).await;
            std::os::unix::fs::symlink(&target, mods(&dir).join("linked.jar.disabled")).unwrap();
            watched.push(mods(&dir));
            expected_loaders.push((folder, GameLoader::Fabric));
            expected_relinked += 1;
        }
    }

    let mods_before: Vec<_> = watched.iter().map(|dir| snapshot(dir)).collect();
    let cache = paths::packages_cache_dir().unwrap();
    let cache_before = snapshot(&cache);

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, expected_loaders.len());
    assert_eq!(
        report.relinked_files, expected_relinked,
        "every jar must be accepted"
    );

    assert_eq!(
        watched.iter().map(|dir| snapshot(dir)).collect::<Vec<_>>(),
        mods_before,
        "recovery must not touch the instance's files"
    );
    let cache_after = snapshot(&cache);
    for (path, bytes) in &cache_before {
        assert_eq!(
            cache_after.get(path),
            Some(bytes),
            "{} changed",
            path.display()
        );
    }
    let mut added: Vec<_> = cache_after
        .iter()
        .filter(|(path, _)| !cache_before.contains_key(*path))
        .map(|(_, bytes)| bytes.clone())
        .collect();
    let mut expected: Vec<_> = mods_before[..2]
        .iter()
        .flat_map(|files| files.values().cloned())
        .collect();
    added.sort();
    expected.sort();
    assert_eq!(
        added, expected,
        "only the instance's jars may enter the cache"
    );

    for (folder, loader) in expected_loaders {
        let row = cluster_dao::get_by_folder_name(db, folder)
            .await
            .unwrap()
            .expect("the folder is adopted");
        assert_eq!(row.kind, ClusterKind::Modded.as_i64(), "{folder}");
        assert_eq!(
            GameLoader::from_repr(row.mc_loader as u8),
            Some(loader),
            "{folder}"
        );
    }
}

async fn orphan(folder: &str, jars: &[(&str, &str)]) -> PathBuf {
    let dir = paths::clusters_dir().unwrap().join(folder);
    let mods = dir.join(ContentType::Mod.folder_name());
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(dir.join(paths::DEDICATED_MARKER), b"").unwrap();
    for (name, manifest) in jars {
        common::write_archive(
            &mods.join(name),
            vec![
                (
                    *manifest,
                    br#"{"schemaVersion":1,"id":"m","version":"1"}"#.to_vec(),
                ),
                ("tag", format!("{folder}/{name}").into_bytes()),
            ],
        )
        .await;
    }
    dir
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
