#![cfg(unix)]

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::{artifact as artifact_dao, cluster as cluster_dao};

#[tokio::test]
async fn reconstruct_leaves_links_outside_the_cache_alone() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let global = state.settings.read().global_game_settings.clone();

    let mut links = Vec::new();
    for (name, bytes) in [("External", b"external mod"), ("Legacy", b"legacy mod!!")] {
        let cluster = state
            .clusters
            .create(
                &global,
                CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
            )
            .await
            .unwrap();
        let target = paths::data_dir().unwrap().join(format!("{name}.jar"));
        std::fs::write(&target, bytes).unwrap();
        let mods = cluster.dir().unwrap().join(ContentType::Mod.folder_name());
        std::fs::create_dir_all(&mods).unwrap();
        let link = mods.join(format!("{name}.jar"));
        std::os::unix::fs::symlink(&target, &link).unwrap();

        if name == "Legacy" {
            let hash = polyio::sha1_file(&link).await.unwrap();
            artifact_dao::insert_artifact(
                db,
                &hash,
                ContentType::Mod as i64,
                link.to_str().unwrap(),
                "Legacy.jar",
                Some(bytes.len() as i64),
            )
            .await
            .unwrap();
        }

        assert!(cluster_dao::delete_by_id(db, cluster.id).await.unwrap());
        links.push((link, target));
    }

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.relinked_files, 2);

    for (link, target) in &links {
        assert_eq!(
            &std::fs::read_link(link).unwrap(),
            target,
            "{} moved",
            link.display()
        );
        assert!(std::fs::read(link).is_ok(), "{} unreadable", link.display());
    }
}
