use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::PackageStore;
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions};

#[tokio::test]
async fn files_of_the_wrong_type_are_refused() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let mut options = CreateClusterOptions::new("Picky Import", "1.21.1", GameLoader::Fabric)
        .kind(ClusterKind::Modded)
        .user_created(true);
    options.mc_loader_version = Some("0.16.5".into());
    let cluster = state.clusters.create(&global, options).await.unwrap();

    let scratch = polyio::testing::ScratchDir::new("local-import-types");
    let file = |name: &str| {
        let path = scratch.path().join(name);
        std::fs::write(&path, name).unwrap();
        path
    };
    let report = PackageStore::import_picked_files(
        vec![
            (file("good.jar"), ContentType::Mod),
            (file("notes.txt"), ContentType::Mod),
            (file("pack.rar"), ContentType::ResourcePack),
        ],
        cluster.id,
        &state.services.content(),
    )
    .await
    .unwrap();
    assert_eq!(report.imported.len(), 1);
    assert_eq!(report.imported[0].file_name, "good.jar");
    let reasons: Vec<String> = report.failed.iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(reasons.len(), 2);
    assert!(reasons[0].contains("notes.txt is not a .jar file"));
    assert!(reasons[1].contains("pack.rar is not a .zip file"));

    let world = cluster.game_dir().unwrap().join("saves").join("World");
    std::fs::create_dir_all(&world).unwrap();
    std::fs::write(world.join(oneclient_core::LEVEL_DAT), b"").unwrap();
    let mixed = [file("terrain.zip"), file("readme.txt")];
    assert!(
        oneclient_core::add_world_datapacks(&cluster, "World", &mixed)
            .await
            .is_err()
    );
    assert!(!world.join("datapacks").exists());
    oneclient_core::add_world_datapacks(&cluster, "World", &mixed[..1])
        .await
        .unwrap();
    assert!(world.join("datapacks/terrain.zip").is_file());
}
