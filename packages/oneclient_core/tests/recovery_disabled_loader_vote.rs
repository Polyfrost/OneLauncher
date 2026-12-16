mod common;

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
use oneclient_core::recovery::reconstruct_from_disk;
use oneclient_db::dao::cluster as cluster_dao;

#[tokio::test]
async fn enabled_mods_pick_the_loader_over_disabled_ones() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();

    let folder = "Mostly Off Instance";
    let dir = paths::clusters_dir().unwrap().join(folder);
    let mods = dir.join(ContentType::Mod.folder_name());
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(dir.join(paths::DEDICATED_MARKER), b"").unwrap();

    common::write_archive(
        &mods.join("forge.jar"),
        vec![("META-INF/mods.toml", b"modLoader=\"javafml\"".to_vec())],
    )
    .await;
    for id in ["first", "second"] {
        common::write_archive(
            &mods.join(format!("{id}.jar.disabled")),
            vec![(
                "fabric.mod.json",
                format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1.0.0"}}"#).into_bytes(),
            )],
        )
        .await;
    }

    let report = reconstruct_from_disk(&state).await.unwrap();
    assert_eq!(report.adopted_clusters, 1);

    let adopted = cluster_dao::get_by_folder_name(&state.services.db, folder)
        .await
        .unwrap()
        .expect("the folder is adopted");
    assert_eq!(
        GameLoader::from_repr(adopted.mc_loader as u8),
        Some(GameLoader::Forge)
    );
}
