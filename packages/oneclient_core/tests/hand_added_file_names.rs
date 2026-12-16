use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::manifest::{self, MaterializedManifest};
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::game::{materialize_content, sync_cluster_mods};

fn jar(tag: &str) -> Vec<u8> {
    let mut bytes = b"PK\x05\x06".to_vec();
    bytes.extend([0; 16]);
    bytes.extend((tag.len() as u16).to_le_bytes());
    bytes.extend(tag.as_bytes());
    bytes
}

#[tokio::test]
async fn a_mod_added_by_hand_keeps_its_name_when_the_cache_has_it_under_another() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Names", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let ctx = state.services.content();

    let elsewhere = cluster.dir().unwrap().join("incoming");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("mymod.jar"), jar("same bytes")).unwrap();
    oneclient_content::packages::store::cache_local_file(
        &elsewhere.join("mymod.jar"),
        ContentType::Mod,
        &ctx,
    )
    .await
    .unwrap();
    std::fs::remove_dir_all(&elsewhere).unwrap();

    let cluster_dir = cluster.dir().unwrap();
    let mods = cluster_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    manifest::save(
        &cluster_dir,
        manifest::MODS_MANIFEST_NAME,
        &MaterializedManifest::new(cluster.id, Vec::new()),
    )
    .await;
    std::fs::write(mods.join("MyMod.jar"), jar("same bytes")).unwrap();

    assert!(sync_cluster_mods(&state, cluster.id).await);
    let links: Vec<_> = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap()
        .into_iter()
        .map(|link| (link.cluster_file_name, link.enabled))
        .collect();
    assert_eq!(links, vec![("MyMod.jar".to_owned(), true)]);

    materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &cluster.game_dir().unwrap(),
        true,
        false,
    )
    .await
    .unwrap();
    let mut on_disk: Vec<_> = std::fs::read_dir(&mods)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with('.'))
        .collect();
    on_disk.sort();
    assert_eq!(on_disk, vec!["MyMod.jar"], "the launch must not rename it");
    assert_eq!(
        std::fs::read(mods.join("MyMod.jar")).unwrap(),
        jar("same bytes")
    );
}
