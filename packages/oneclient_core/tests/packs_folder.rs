#![recursion_limit = "256"]

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::manifest;
use oneclient_core::clusters::{
    ClusterKind, CreateClusterOptions, DirTarget, ExportMode, ModpackSource,
    create_modpack_instance, export_cluster, install_modpack_instance, prepare_modpack,
};
use oneclient_core::game::{list_folder_packs, materialize_content};
use tokio::sync::Mutex;

static SHARED_DIR: Mutex<()> = Mutex::const_new(());

async fn cached_file(state: &oneclient_core::LauncherState, hash: &str) -> std::path::PathBuf {
    let row = oneclient_db::dao::artifact::get_artifact_by_hash(&state.services.db, hash)
        .await
        .unwrap()
        .unwrap();
    oneclient_content::packages::store::artifact_absolute_path(&row.path).unwrap()
}

fn pack(tag: &str) -> Vec<u8> {
    let mut bytes = b"PK\x05\x06".to_vec();
    bytes.extend([0; 16]);
    bytes.extend((tag.len() as u16).to_le_bytes());
    bytes.extend(tag.as_bytes());
    bytes
}

#[tokio::test]
async fn packs_survive_hand_edits_and_dedicated_clusters_keep_their_own() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let ctx = state.services.content();
    let create = |name: &'static str| {
        let global = global.clone();
        let state = state.clone();
        async move {
            state
                .clusters
                .create(
                    &global,
                    CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
                )
                .await
                .unwrap()
        }
    };
    let links = |cluster_id: i64| {
        let ctx = ctx.clone();
        async move {
            let mut links: Vec<(String, bool)> =
                PackageStore::list_linked_artifacts(cluster_id, &ctx)
                    .await
                    .unwrap()
                    .into_iter()
                    .filter(|link| link.content_type == ContentType::ResourcePack)
                    .map(|link| (link.cluster_file_name, link.enabled))
                    .collect();
            links.sort();
            links
        }
    };

    let import = |cluster_id: i64, dir: std::path::PathBuf, name: &'static str| {
        let ctx = ctx.clone();
        async move {
            let source = dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&source, pack(name)).unwrap();
            PackageStore::import_local_file(
                &source,
                None,
                ContentType::ResourcePack,
                cluster_id,
                &ctx,
            )
            .await
            .unwrap();
            std::fs::remove_file(&source).ok();
        }
    };
    let hash_of = |cluster_id: i64, name: &'static str| {
        let ctx = ctx.clone();
        async move {
            PackageStore::list_linked_artifacts(cluster_id, &ctx)
                .await
                .unwrap()
                .into_iter()
                .find(|link| link.cluster_file_name == name)
                .unwrap()
                .hash
        }
    };

    let shared = create("Shared").await;
    let shared_dir = paths::shared_minecraft_dir().unwrap();
    let source = shared.dir().unwrap().join("pack.zip");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, pack("one")).unwrap();
    PackageStore::import_local_file(&source, None, ContentType::ResourcePack, shared.id, &ctx)
        .await
        .unwrap();
    std::fs::remove_file(&source).unwrap();

    materialize_content(
        &state.services,
        &state.bundles,
        &shared,
        &shared_dir,
        false,
        false,
    )
    .await
    .unwrap();
    let placed = shared_dir.join("resourcepacks/pack.zip");
    assert_eq!(std::fs::read(&placed).unwrap(), pack("one"));

    std::fs::write(&placed, pack("edited by hand")).unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &shared,
        &shared_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(&placed).unwrap(),
        pack("edited by hand"),
        "the launch keeps the edit instead of restoring the cached original"
    );
    assert_eq!(
        links(shared.id).await,
        vec![
            ("pack.zip".to_owned(), false),
            ("pack.zip".to_owned(), true)
        ],
        "the original is switched off and the edit linked"
    );

    sqlx::query(
        "UPDATE cluster_artifacts SET bundle_name = 'bundle', package_id = 'package' WHERE cluster_id = ? AND enabled = 0",
    )
    .bind(shared.id)
    .execute(&state.services.db)
    .await
    .unwrap();

    let dedicated = create("Dedicated").await;
    state
        .clusters
        .set_dedicated_dir(dedicated.id, true, false)
        .await
        .unwrap();
    let dedicated = state.clusters.get(dedicated.id).await.unwrap();
    let own_dir = dedicated.dir().unwrap();
    import(dedicated.id, own_dir.join("incoming"), "solo.zip").await;
    std::fs::remove_dir_all(own_dir.join("resourcepacks")).ok();
    polyio::symlink_dir(
        shared_dir.join("resourcepacks"),
        own_dir.join("resourcepacks"),
    )
    .await
    .unwrap();

    oneclient_core::game::split_dedicated_packs(&state).await;
    assert!(
        links(shared.id)
            .await
            .contains(&("solo.zip".to_owned(), true)),
        "the startup split hands the shared cluster the pack only the dedicated one had"
    );

    materialize_content(
        &state.services,
        &state.bundles,
        &dedicated,
        &own_dir,
        false,
        false,
    )
    .await
    .unwrap();
    let own_packs = own_dir.join("resourcepacks");
    assert!(
        !std::fs::symlink_metadata(&own_packs)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the dedicated cluster gets a real pack folder back"
    );
    assert_eq!(
        links(dedicated.id).await,
        vec![
            ("pack.zip".to_owned(), false),
            ("pack.zip".to_owned(), true),
            ("solo.zip".to_owned(), true)
        ],
        "it keeps the packs it was playing with"
    );
    assert_eq!(
        links(shared.id).await,
        vec![
            ("pack.zip".to_owned(), false),
            ("pack.zip".to_owned(), true),
            ("solo.zip".to_owned(), true)
        ],
        "the shared cluster keeps the pack only the dedicated one had a row for"
    );
    let copied: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT bundle_name, package_id FROM cluster_artifacts WHERE cluster_id = ? AND enabled = 0",
    )
    .bind(dedicated.id)
    .fetch_one(&state.services.db)
    .await
    .unwrap();
    assert_eq!(
        copied,
        (Some("bundle".to_owned()), Some("package".to_owned())),
        "the copy stays bundle and package managed"
    );
    assert_eq!(
        std::fs::read(own_packs.join("pack.zip")).unwrap(),
        pack("edited by hand")
    );

    let edited = PackageStore::list_linked_artifacts(dedicated.id, &ctx)
        .await
        .unwrap()
        .into_iter()
        .find(|link| {
            link.content_type == ContentType::ResourcePack
                && link.enabled
                && link.cluster_file_name == "pack.zip"
        })
        .unwrap();
    PackageStore::set_artifact_enabled_to(dedicated.id, &edited.hash, false, &ctx)
        .await
        .unwrap();
    assert_eq!(
        links(shared.id).await,
        vec![
            ("pack.zip".to_owned(), false),
            ("pack.zip".to_owned(), true),
            ("solo.zip".to_owned(), true)
        ],
        "switching a pack off in the dedicated cluster leaves the shared ones alone"
    );

    let leaving = create("Leaving").await;
    import(leaving.id, leaving.dir().unwrap(), "leaving.zip").await;
    import(leaving.id, leaving.dir().unwrap(), "off.zip").await;
    PackageStore::set_artifact_enabled_to(
        leaving.id,
        &hash_of(leaving.id, "off.zip").await,
        false,
        &ctx,
    )
    .await
    .unwrap();
    state
        .clusters
        .set_dedicated_dir(leaving.id, true, false)
        .await
        .unwrap();
    let leaving = state.clusters.get(leaving.id).await.unwrap();
    let leaving_dir = leaving.dir().unwrap();
    oneclient_core::game::leave_shared_folder(&state.services, &leaving, &leaving_dir, None)
        .await
        .unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &leaving,
        &leaving_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(leaving_dir.join("resourcepacks/leaving.zip").exists());
    assert_eq!(
        links(leaving.id).await,
        vec![
            ("leaving.zip".to_owned(), true),
            ("off.zip".to_owned(), false),
            ("pack.zip".to_owned(), false),
            ("pack.zip".to_owned(), true),
            ("solo.zip".to_owned(), true)
        ],
        "the cluster turning dedicated takes the shared packs along"
    );
    let shared_links = links(shared.id).await;
    assert!(
        shared_links.contains(&("leaving.zip".to_owned(), true)),
        "the shared cluster keeps the pack installed through the one that left"
    );
    assert!(
        !shared_links.iter().any(|(name, _)| name == "off.zip"),
        "a pack the leaving cluster had off is not handed over"
    );

    materialize_content(
        &state.services,
        &state.bundles,
        &shared,
        &shared_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(shared_dir.join("resourcepacks/leaving.zip")).unwrap(),
        pack("leaving.zip"),
        "the shared folder does not drop it"
    );
    assert!(shared_dir.join("resourcepacks/solo.zip").exists());

    PackageStore::set_artifact_enabled_to(
        leaving.id,
        &hash_of(leaving.id, "solo.zip").await,
        false,
        &ctx,
    )
    .await
    .unwrap();
    PackageStore::set_artifact_enabled_to(
        shared.id,
        &hash_of(shared.id, "leaving.zip").await,
        false,
        &ctx,
    )
    .await
    .unwrap();
    assert!(
        links(leaving.id)
            .await
            .contains(&("leaving.zip".to_owned(), true))
    );

    let own_pack = leaving_dir.join("resourcepacks/pack.zip");
    std::fs::remove_file(&own_pack).unwrap();
    std::fs::write(&own_pack, pack("replaced while apart")).unwrap();

    state
        .clusters
        .set_dedicated_dir(leaving.id, false, false)
        .await
        .unwrap();
    let rejoined = state.clusters.get(leaving.id).await.unwrap();
    oneclient_core::game::join_shared_folder(&state.services, &rejoined).await;
    let rejoined = links(rejoined.id).await;
    assert_eq!(
        rejoined
            .iter()
            .filter(|link| **link == ("pack.zip".to_owned(), false))
            .count(),
        2,
        "the replacement is kept, switched off as the shared folder holds the original"
    );
    assert!(
        links(shared.id)
            .await
            .contains(&("pack.zip".to_owned(), true)),
        "a replacement made apart does not switch the shared cluster's pack off"
    );
    assert!(
        rejoined.contains(&("solo.zip".to_owned(), true)),
        "on in the shared folder, so on again in the cluster coming back"
    );
    assert!(
        rejoined.contains(&("leaving.zip".to_owned(), false)),
        "off in the shared folder, so off in the cluster coming back"
    );
    assert!(
        rejoined.contains(&("off.zip".to_owned(), false)),
        "a pack only it has keeps its state"
    );

    let rejoined = state.clusters.get(leaving.id).await.unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &rejoined,
        &shared_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(
        std::fs::symlink_metadata(shared_dir.join("resourcepacks/leaving.zip")).is_err(),
        "the copy it placed while dedicated does not follow it into the shared folder"
    );
    assert!(shared_dir.join("resourcepacks/solo.zip").exists());
    assert_eq!(
        std::fs::read(shared_dir.join("resourcepacks/pack.zip")).unwrap(),
        pack("edited by hand")
    );

    let source = create("Source").await;
    state
        .clusters
        .set_dedicated_dir(source.id, true, false)
        .await
        .unwrap();
    import(
        source.id,
        source.dir().unwrap().join("incoming"),
        "both.zip",
    )
    .await;
    import(
        shared.id,
        shared.dir().unwrap().join("incoming"),
        "both.zip",
    )
    .await;
    PackageStore::set_artifact_enabled_to(
        source.id,
        &hash_of(source.id, "both.zip").await,
        false,
        &ctx,
    )
    .await
    .unwrap();

    let scratch = polyio::testing::ScratchDir::new("packs-folder");
    let file = scratch.path().join("Source.mrpack");
    export_cluster(&state, source.id, &file, ExportMode::OneClient, None)
        .await
        .unwrap();
    let prepared = prepare_modpack(&state, &ModpackSource::File(file), None)
        .await
        .unwrap();
    let created = create_modpack_instance(&state, &prepared).await.unwrap();
    let imported = install_modpack_instance(&state, created.id, &prepared, None)
        .await
        .unwrap()
        .cluster;
    assert!(imported.uses_dedicated_dir());
    assert!(
        links(imported.id)
            .await
            .contains(&("both.zip".to_owned(), false)),
        "the pack the share has off stays off though a shared cluster has it on"
    );
    assert!(
        links(shared.id)
            .await
            .contains(&("both.zip".to_owned(), true)),
        "the shared cluster's pack is left alone"
    );
}

#[tokio::test]
async fn a_renamed_pack_already_in_the_cache_keeps_its_name() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let ctx = state.services.content();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Renamed", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let incoming = cluster.dir().unwrap().join("incoming");
    std::fs::create_dir_all(&incoming).unwrap();
    let original = incoming.join("renamed.zip");
    std::fs::write(&original, pack("mine")).unwrap();
    oneclient_content::packages::store::cache_local_file(
        &original,
        ContentType::ResourcePack,
        &ctx,
    )
    .await
    .unwrap();

    let shared_dir = paths::shared_minecraft_dir().unwrap();
    let packs = shared_dir.join("resourcepacks");
    std::fs::create_dir_all(&packs).unwrap();
    std::fs::write(packs.join("renamed (2).zip"), pack("mine")).unwrap();

    materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &shared_dir,
        false,
        false,
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read(packs.join("renamed (2).zip")).unwrap(),
        pack("mine")
    );
    assert!(!packs.join("renamed.zip").exists());
}

#[tokio::test]
async fn a_dropped_copy_of_a_switched_off_pack_is_left_alone() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let ctx = state.services.content();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Dropped", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let incoming = cluster.dir().unwrap().join("incoming");
    std::fs::create_dir_all(&incoming).unwrap();
    let original = incoming.join("dropped.zip");
    std::fs::write(&original, pack("dropped")).unwrap();
    let row = PackageStore::import_local_file(
        &original,
        None,
        ContentType::ResourcePack,
        cluster.id,
        &ctx,
    )
    .await
    .unwrap();
    PackageStore::set_artifact_enabled_to(cluster.id, &row.hash, false, &ctx)
        .await
        .unwrap();

    let shared_dir = paths::shared_minecraft_dir().unwrap();
    let packs = shared_dir.join("resourcepacks");
    std::fs::create_dir_all(&packs).unwrap();
    std::fs::write(packs.join("dropped (2).zip"), pack("dropped")).unwrap();

    materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &shared_dir,
        false,
        false,
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read(packs.join("dropped (2).zip")).unwrap(),
        pack("dropped"),
        "the dropped pack is still in the folder"
    );
    let link = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap()
        .into_iter()
        .find(|link| link.hash == row.hash)
        .unwrap();
    assert_eq!(link.cluster_file_name, "dropped.zip");
    assert!(!link.enabled, "the switched-off pack stays off");

    let relative = manifest::entry_path("resourcepacks", "dropped (2).zip");
    let own = manifest::load(&shared_dir, manifest::MANIFEST_NAME).await;
    let global = manifest::load(
        &paths::cluster_shared_dir(&cluster.folder_name).unwrap(),
        manifest::GLOBAL_MANIFEST_NAME,
    )
    .await;
    assert!(
        ![own, global]
            .iter()
            .flatten()
            .any(|loaded| loaded.contains(&relative)),
        "the copy stays a plain file the launcher does not manage"
    );
    std::fs::remove_file(packs.join("dropped (2).zip")).unwrap();
}

#[tokio::test]
async fn custom_instances_can_use_the_shared_packs() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let ctx = state.services.content();
    let own_links = |cluster_id: i64| {
        let ctx = ctx.clone();
        async move {
            let mut names: Vec<String> = PackageStore::list_linked_artifacts(cluster_id, &ctx)
                .await
                .unwrap()
                .into_iter()
                .filter(|link| link.content_type == ContentType::ResourcePack)
                .map(|link| link.cluster_file_name)
                .collect();
            names.sort();
            names
        }
    };

    let shared = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Shared", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let source = shared.dir().unwrap().join("shared.zip");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, pack("shared")).unwrap();
    PackageStore::import_local_file(&source, None, ContentType::ResourcePack, shared.id, &ctx)
        .await
        .unwrap();
    std::fs::remove_file(&source).unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &shared,
        &paths::shared_minecraft_dir().unwrap(),
        false,
        false,
    )
    .await
    .unwrap();

    let custom = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Custom", "1.21.1", GameLoader::Fabric)
                .kind(ClusterKind::Modded),
        )
        .await
        .unwrap();
    let game_dir = custom.game_dir().unwrap();
    let packs = game_dir.join("resourcepacks");
    std::fs::create_dir_all(&packs).unwrap();
    std::fs::write(packs.join("mine.zip"), pack("mine")).unwrap();

    materialize_content(
        &state.services,
        &state.bundles,
        &custom,
        &game_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(
        std::fs::symlink_metadata(packs.join("shared.zip")).is_err(),
        "nothing is shared until the instance opts in"
    );

    state
        .clusters
        .set_shared_packs(custom.id, true)
        .await
        .unwrap();
    let custom = state.clusters.get(custom.id).await.unwrap();
    assert!(custom.uses_shared_packs());
    materialize_content(
        &state.services,
        &state.bundles,
        &custom,
        &game_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(packs.join("shared.zip")).unwrap(),
        pack("shared")
    );
    assert_eq!(std::fs::read(packs.join("mine.zip")).unwrap(), pack("mine"));

    oneclient_core::game::import_manual_content(&state.services, &custom, &game_dir).await;
    assert_eq!(
        own_links(custom.id).await,
        vec!["mine.zip".to_owned()],
        "the shared pack is not adopted as the instance's own"
    );
    let listed: Vec<String> =
        list_folder_packs(&state.services, &custom, ContentType::ResourcePack)
            .await
            .into_iter()
            .map(|pack| pack.name)
            .collect();
    assert!(!listed.contains(&"shared.zip".to_owned()));

    state
        .clusters
        .set_shared_packs(custom.id, false)
        .await
        .unwrap();
    let custom = state.clusters.get(custom.id).await.unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &custom,
        &game_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(std::fs::symlink_metadata(packs.join("shared.zip")).is_err());
    assert_eq!(std::fs::read(packs.join("mine.zip")).unwrap(), pack("mine"));
    assert!(
        manifest::load(&game_dir, manifest::SHARED_PACKS_MANIFEST_NAME)
            .await
            .is_none()
    );

    state
        .clusters
        .set_shared_packs(custom.id, true)
        .await
        .unwrap();
    let custom = state.clusters.get(custom.id).await.unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &custom,
        &game_dir,
        false,
        false,
    )
    .await
    .unwrap();
    std::fs::write(packs.join("shared.zip"), pack("edited copy")).unwrap();
    oneclient_core::game::import_manual_content(&state.services, &custom, &game_dir).await;
    assert_eq!(
        own_links(custom.id).await,
        vec!["mine.zip".to_owned(), "shared.zip".to_owned()],
        "an edited shared copy is adopted as the instance's own"
    );
    materialize_content(
        &state.services,
        &state.bundles,
        &custom,
        &game_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(packs.join("shared.zip")).unwrap(),
        pack("edited copy")
    );

    let edited = PackageStore::list_linked_artifacts(custom.id, &ctx)
        .await
        .unwrap()
        .into_iter()
        .find(|link| link.cluster_file_name == "shared.zip")
        .unwrap();
    oneclient_db::dao::artifact::unlink_cluster_artifact(
        &state.services.db,
        custom.id,
        &edited.hash,
    )
    .await
    .unwrap();
    let old = ["one.zip", "two.zip", "three.zip"];
    std::fs::remove_file(packs.join("shared.zip")).unwrap();
    std::fs::remove_file(packs.join("mine.zip")).unwrap();
    for name in old {
        std::fs::write(packs.join(name), pack(name)).unwrap();
    }
    let launch = || async {
        materialize_content(
            &state.services,
            &state.bundles,
            &custom,
            &game_dir,
            false,
            false,
        )
        .await
        .unwrap();
    };
    launch().await;
    assert_eq!(
        std::fs::read(packs.join("shared.zip")).unwrap(),
        pack("shared")
    );
    for name in old {
        std::fs::remove_file(packs.join(name)).unwrap();
    }
    std::fs::write(packs.join("shared.zip"), pack("replaced copy")).unwrap();
    for _ in 0..2 {
        launch().await;
        assert!(
            old.iter().all(|name| !packs.join(name).exists()),
            "a replaced shared copy counts as the user's own pack"
        );
        assert_eq!(
            std::fs::read(packs.join("shared.zip")).unwrap(),
            pack("replaced copy")
        );
    }
}

#[tokio::test]
async fn identical_shaders_under_different_names_all_survive_launches() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let ctx = state.services.content();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Identical", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let shared_dir = paths::shared_minecraft_dir().unwrap();
    let shaders = shared_dir.join("shaderpacks");
    std::fs::create_dir_all(&shaders).unwrap();
    let names = ["BSL_v10.1.8.zip", "(Day).zip", "(Night).zip"];
    for name in names {
        std::fs::write(shaders.join(name), pack("bsl")).unwrap();
    }

    for _ in 0..2 {
        materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &shared_dir,
            false,
            false,
        )
        .await
        .unwrap();

        for name in names {
            assert_eq!(
                std::fs::read(shaders.join(name)).unwrap(),
                pack("bsl"),
                "{name} is still in the folder"
            );
        }
        let links = PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap();
        assert_eq!(links.len(), 1, "one artifact backs every copy");
        assert!(names.contains(&links[0].cluster_file_name.as_str()));
    }

    let hash = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap()[0]
        .hash
        .clone();
    std::fs::remove_file(cached_file(&state, &hash).await).unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &shared_dir,
        false,
        false,
    )
    .await
    .unwrap();
    assert!(
        cached_file(&state, &hash).await.exists(),
        "a copy in the folder restores the lost cache"
    );

    for name in names {
        std::fs::remove_file(shaders.join(name)).ok();
    }
}

#[tokio::test]
async fn swapping_every_shared_pack_sticks_for_each_instance() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let ctx = state.services.content();
    let group = state
        .clusters
        .create_shared_group("Swapped Packs")
        .await
        .unwrap();
    let mut clusters = Vec::new();
    for name in ["Swap One", "Swap Two"] {
        let cluster = state
            .clusters
            .create(
                &global,
                CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
            )
            .await
            .unwrap();
        state
            .clusters
            .set_dir_target(cluster.id, &DirTarget::Shared(Some(group.clone())), false)
            .await
            .unwrap();
        clusters.push(state.clusters.get(cluster.id).await.unwrap());
    }
    let (first, second) = (&clusters[0], &clusters[1]);
    let game_dir = first.game_dir().unwrap();
    assert_eq!(second.game_dir().unwrap(), game_dir);

    let launch = |cluster| {
        let (state, game_dir) = (&state, &game_dir);
        async move {
            materialize_content(
                &state.services,
                &state.bundles,
                cluster,
                game_dir,
                false,
                false,
            )
            .await
            .unwrap();
        }
    };
    let enabled = |cluster_id: i64| {
        let ctx = &ctx;
        async move {
            let mut names: Vec<String> = PackageStore::list_linked_artifacts(cluster_id, ctx)
                .await
                .unwrap()
                .into_iter()
                .filter(|link| link.enabled)
                .map(|link| link.cluster_file_name)
                .collect();
            names.sort();
            names
        }
    };

    for (folder, content_type) in [
        ("resourcepacks", ContentType::ResourcePack),
        ("shaderpacks", ContentType::Shader),
    ] {
        assert!(first.shares_content(content_type));
        let packs = game_dir.join(folder);
        let old = ["one.zip", "two.zip", "three.zip"].map(|name| format!("{folder}-{name}"));
        let mine = format!("{folder}-mine.zip");
        let on_disk = || old.iter().filter(|name| packs.join(name).exists()).count();
        let delete_old = || {
            for name in &old {
                std::fs::remove_file(packs.join(name)).unwrap();
            }
        };

        std::fs::create_dir_all(&packs).unwrap();
        std::fs::write(packs.join(&old[0]), pack(&old[0])).unwrap();
        std::fs::write(packs.join(&old[1]), pack(&old[1])).unwrap();
        launch(first).await;
        std::fs::write(packs.join(&old[2]), pack(&old[2])).unwrap();
        launch(second).await;
        assert_eq!(on_disk(), 3);
        assert!(enabled(second.id).await.contains(&old[2]));
        assert!(!enabled(first.id).await.contains(&old[2]));

        delete_old();
        let copy = packs.join("copy.zip");
        std::fs::write(&copy, pack(&old[2])).unwrap();
        launch(first).await;
        assert_eq!(
            on_disk(),
            3,
            "a copy of the other instance's pack is not new"
        );
        std::fs::remove_file(&copy).unwrap();

        delete_old();
        std::fs::write(packs.join(&mine), pack(&mine)).unwrap();
        for cluster in [first, second, first] {
            launch(cluster).await;
            assert_eq!(on_disk(), 0, "the deleted {folder} stay deleted");
            assert_eq!(std::fs::read(packs.join(&mine)).unwrap(), pack(&mine));
        }
        for cluster in [first, second] {
            let enabled = enabled(cluster.id).await;
            assert!(old.iter().all(|name| !enabled.contains(name)));
        }
        assert!(enabled(first.id).await.contains(&mine));
    }
}
