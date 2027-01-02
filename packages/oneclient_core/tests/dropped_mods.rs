use std::path::Path;

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::PackageStore;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::game::sync_cluster_mods;
use oneclient_db::models::ClusterKind;
use tokio::sync::Mutex;

static SHARED_DIR: Mutex<()> = Mutex::const_new(());

fn jar(tag: &str) -> Vec<u8> {
    let mut bytes = b"PK\x05\x06".to_vec();
    bytes.extend([0; 16]);
    bytes.extend((tag.len() as u16).to_le_bytes());
    bytes.extend(tag.as_bytes());
    bytes
}

#[tokio::test]
async fn a_jar_another_cluster_uses_survives_being_dropped_in() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let create = |name: &'static str| {
        let global = global.clone();
        let state = state.clone();
        async move {
            state
                .clusters
                .create(
                    &global,
                    CreateClusterOptions::new(name, "26.2", GameLoader::Fabric),
                )
                .await
                .unwrap()
        }
    };
    let launch = |cluster: oneclient_cluster::Cluster| {
        let state = state.clone();
        async move {
            let game_dir = oneclient_common::paths::cluster_game_dir(
                &cluster.folder_name,
                cluster.is_isolated(),
            )
            .unwrap();
            oneclient_core::game::materialize_content(
                &state.services,
                &state.bundles,
                &cluster,
                &game_dir,
                true,
                false,
            )
            .await
            .unwrap();
        }
    };
    let ctx = state.services.content();

    let first = create("First").await;
    let first_mods = first.dir().unwrap().join("mods");
    std::fs::create_dir_all(&first_mods).unwrap();
    std::fs::write(first_mods.join("own.jar"), jar("own")).unwrap();
    launch(first.clone()).await;

    let second = create("Second").await;
    let second_mods = second.dir().unwrap().join("mods");
    std::fs::create_dir_all(&second_mods).unwrap();
    std::fs::write(second_mods.join("own.jar"), jar("own")).unwrap();
    assert!(sync_cluster_mods(&state, second.id).await);
    assert!(second_mods.join("own.jar").exists(), "live sync deleted it");
    launch(second.clone()).await;
    assert!(
        second_mods.join("own.jar").exists(),
        "the launch deleted it"
    );

    let third = create("Third").await;
    let third_mods = third.dir().unwrap().join("mods");
    std::fs::create_dir_all(&third_mods).unwrap();
    let hash = PackageStore::list_linked_artifacts(first.id, &ctx)
        .await
        .unwrap()[0]
        .hash
        .clone();
    let row = oneclient_db::dao::artifact::get_artifact_by_hash(&state.services.db, &hash)
        .await
        .unwrap()
        .unwrap();
    std::fs::remove_file(
        oneclient_content::packages::store::artifact_absolute_path(&row.path).unwrap(),
    )
    .unwrap();
    std::fs::write(third_mods.join("own.jar"), jar("own")).unwrap();
    launch(third).await;
    assert!(
        third_mods.join("own.jar").exists(),
        "a relink to a missing cache file deleted it"
    );
}

#[tokio::test]
async fn a_jar_removed_in_the_launcher_survives_being_dropped_back_in() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Readded", "26.2", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let game_dir = cluster.game_dir().unwrap();
    let ctx = state.services.content();
    let mods = cluster.dir().unwrap().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let launch = || {
        oneclient_core::game::materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            true,
            false,
        )
    };

    std::fs::write(mods.join("own.jar"), jar("readded")).unwrap();
    launch().await.unwrap();
    let hash = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap()[0]
        .hash
        .clone();
    oneclient_content::bundles::remove_artifact_from_cluster(cluster.id, &hash, false, &ctx)
        .await
        .unwrap();
    launch().await.unwrap();
    assert!(
        PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()
            .is_empty()
    );
    let _ = std::fs::remove_file(mods.join("own.jar"));

    std::fs::write(mods.join("own.jar"), jar("readded")).unwrap();
    launch().await.unwrap();
    assert!(mods.join("own.jar").exists(), "the launch deleted it");
    assert_eq!(
        PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_duplicate_jar_does_not_rename_the_linked_mod() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Duplicate", "26.2", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let game_dir =
        oneclient_common::paths::cluster_game_dir(&cluster.folder_name, cluster.is_isolated())
            .unwrap();
    let launch = || {
        oneclient_core::game::materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            true,
            false,
        )
    };
    let mods = cluster.dir().unwrap().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    std::fs::write(mods.join("original.jar"), jar("dup")).unwrap();
    launch().await.unwrap();
    std::fs::write(mods.join("duplicate.jar"), jar("dup")).unwrap();
    launch().await.unwrap();

    let linked = PackageStore::list_linked_artifacts(cluster.id, &state.services.content())
        .await
        .unwrap();
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].cluster_file_name, "original.jar");
    assert!(mods.join("original.jar").exists());
    assert!(!mods.join("duplicate.jar").exists());
}

async fn drop_over_damaged_cache(tag: &str, kind: ClusterKind, damage: impl Fn(&Path, &[u8])) {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let mut mods = Vec::new();
    for name in ["Holder", "Dropper"] {
        let cluster = state
            .clusters
            .create(
                &global,
                CreateClusterOptions {
                    kind: if name == "Dropper" {
                        kind
                    } else {
                        ClusterKind::OneClient
                    },
                    ..CreateClusterOptions::new(format!("{name} {tag}"), "26.2", GameLoader::Fabric)
                },
            )
            .await
            .unwrap();
        let dir = cluster.dir().unwrap().join("mods");
        std::fs::create_dir_all(&dir).unwrap();
        mods.push((cluster, dir.join("own.jar")));
    }
    let launch = |cluster: oneclient_cluster::Cluster| {
        let state = state.clone();
        async move {
            let game_dir = cluster.game_dir().unwrap();
            oneclient_core::game::materialize_content(
                &state.services,
                &state.bundles,
                &cluster,
                &game_dir,
                true,
                false,
            )
            .await
            .unwrap();
        }
    };
    let (holder, held) = &mods[0];
    let (dropper, dropped) = &mods[1];
    let good = jar(tag);

    std::fs::write(held, &good).unwrap();
    launch(holder.clone()).await;
    let hash = PackageStore::list_linked_artifacts(holder.id, &state.services.content())
        .await
        .unwrap()[0]
        .hash
        .clone();
    let row = oneclient_db::dao::artifact::get_artifact_by_hash(&state.services.db, &hash)
        .await
        .unwrap()
        .unwrap();
    let cached = oneclient_content::packages::store::artifact_absolute_path(&row.path).unwrap();

    damage(&cached, &good);
    let damaged = std::fs::read(&cached).ok();

    std::fs::write(dropped, &good).unwrap();
    sync_cluster_mods(&state, dropper.id).await;
    assert_eq!(std::fs::read(dropped).ok(), Some(good.clone()), "live sync");
    for pass in ["first launch", "second launch"] {
        launch(dropper.clone()).await;
        assert_eq!(std::fs::read(dropped).ok(), Some(good.clone()), "{pass}");
    }
    assert!(!sync_cluster_mods(&state, dropper.id).await);
    assert_eq!(std::fs::read(dropped).ok(), Some(good), "later live sync");

    assert_eq!(std::fs::read(&cached).ok(), damaged);
    assert!(
        PackageStore::list_linked_artifacts(dropper.id, &state.services.content())
            .await
            .unwrap()
            .is_empty()
    );
}

fn truncate(cached: &Path, good: &[u8]) {
    std::fs::write(cached, &good[..4]).unwrap();
}

fn flip_last_byte(cached: &Path, good: &[u8]) {
    let mut bad = good.to_vec();
    *bad.last_mut().unwrap() ^= 1;
    std::fs::write(cached, bad).unwrap();
}

fn make_unreadable(cached: &Path, _: &[u8]) {
    std::fs::remove_file(cached).unwrap();
    std::fs::create_dir(cached).unwrap();
}

#[tokio::test]
async fn a_truncated_cache_file_leaves_the_dropped_jar_alone() {
    drop_over_damaged_cache("dropped-truncated", ClusterKind::OneClient, truncate).await;
}

#[tokio::test]
async fn a_same_size_damaged_cache_file_leaves_the_dropped_jar_alone() {
    drop_over_damaged_cache("dropped-same-size", ClusterKind::OneClient, flip_last_byte).await;
}

#[tokio::test]
async fn an_unreadable_cache_file_leaves_the_dropped_jar_alone() {
    drop_over_damaged_cache(
        "dropped-unreadable",
        ClusterKind::OneClient,
        make_unreadable,
    )
    .await;
}

#[tokio::test]
async fn an_isolated_cluster_keeps_a_jar_whose_cache_file_is_damaged() {
    drop_over_damaged_cache("dropped-isolated", ClusterKind::Modded, flip_last_byte).await;
}

#[tokio::test]
async fn an_unlinked_launcher_copy_is_not_taken_back_as_a_user_mod() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions {
                kind: ClusterKind::Modded,
                ..CreateClusterOptions::new("Old layout", "26.2", GameLoader::Fabric)
            },
        )
        .await
        .unwrap();
    let game_dir = cluster.game_dir().unwrap();
    let ctx = state.services.content();
    let mods = game_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let launch = || {
        oneclient_core::game::materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            false,
            false,
        )
    };

    std::fs::write(mods.join("bundled.jar"), jar("bundled")).unwrap();
    launch().await.unwrap();
    let linked = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap();
    assert_eq!(linked.len(), 1);
    assert!(mods.join("bundled.jar").exists());

    oneclient_db::dao::artifact::unlink_cluster_artifact(
        &state.services.db,
        cluster.id,
        &linked[0].hash,
    )
    .await
    .unwrap();

    assert!(!sync_cluster_mods(&state, cluster.id).await);
    assert!(
        PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()
            .is_empty(),
        "live sync took it back"
    );

    launch().await.unwrap();
    assert!(
        PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()
            .is_empty(),
        "the launch took it back"
    );
    assert!(!mods.join("bundled.jar").exists(), "the launch kept it");
}

#[tokio::test]
async fn a_switched_off_mod_dropped_back_in_is_switched_on() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Switched Off", "26.2", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let game_dir = cluster.game_dir().unwrap();
    let ctx = state.services.content();
    let mods = cluster.dir().unwrap().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let launch = || {
        oneclient_core::game::materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            true,
            false,
        )
    };

    std::fs::write(mods.join("own.jar"), jar("switched-off")).unwrap();
    launch().await.unwrap();
    let hash = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap()[0]
        .hash
        .clone();
    PackageStore::set_artifact_enabled_to(cluster.id, &hash, false, &ctx)
        .await
        .unwrap();
    let _ = std::fs::remove_file(mods.join("own.jar"));
    std::fs::remove_file(
        cluster
            .dir()
            .unwrap()
            .join(oneclient_content::packages::store::manifest::MODS_MANIFEST_NAME),
    )
    .unwrap();

    std::fs::write(mods.join("again.jar"), jar("switched-off")).unwrap();
    launch().await.unwrap();

    let linked = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap();
    assert_eq!(linked.len(), 1);
    assert!(linked[0].enabled, "the dropped mod stayed off");
    assert_eq!(linked[0].cluster_file_name, "again.jar");
    assert!(mods.join("again.jar").exists(), "the launch deleted it");
}

#[tokio::test]
async fn a_removed_jar_in_a_legacy_stash_is_not_reimported() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Legacy Stash", "26.2", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let game_dir = cluster.game_dir().unwrap();
    let ctx = state.services.content();
    let mods = cluster.dir().unwrap().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    let stashed = mods.join("old.jar");
    std::fs::write(&stashed, jar("legacy-stash")).unwrap();
    let row = PackageStore::import_local_file(&stashed, None, ContentType::Mod, cluster.id, &ctx)
        .await
        .unwrap();
    oneclient_db::dao::artifact::unlink_cluster_artifact(&state.services.db, cluster.id, &row.hash)
        .await
        .unwrap();
    oneclient_db::dao::applied_migration::forget(
        &state.services.db,
        &oneclient_cluster::unlinked_mods_repair_id(cluster.id),
    )
    .await
    .unwrap();

    assert!(!sync_cluster_mods(&state, cluster.id).await);
    oneclient_core::game::materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &game_dir,
        true,
        false,
    )
    .await
    .unwrap();

    assert!(
        PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()
            .is_empty(),
        "the removed mod came back"
    );
    assert!(!stashed.exists(), "the stale jar stayed in the mods folder");
}

#[tokio::test]
async fn an_old_layout_mod_put_back_under_its_name_is_switched_on() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions {
                kind: ClusterKind::Modded,
                ..CreateClusterOptions::new("Old Restore", "26.2", GameLoader::Fabric)
            },
        )
        .await
        .unwrap();
    let game_dir = cluster.game_dir().unwrap();
    let ctx = state.services.content();
    let mods = game_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let launch = || {
        oneclient_core::game::materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            false,
            false,
        )
    };

    std::fs::write(mods.join("own.jar"), jar("old-restore")).unwrap();
    launch().await.unwrap();
    let hash = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap()[0]
        .hash
        .clone();
    PackageStore::set_artifact_enabled_to(cluster.id, &hash, false, &ctx)
        .await
        .unwrap();
    launch().await.unwrap();
    assert!(
        !mods.join("own.jar").exists(),
        "the switched-off mod stayed"
    );
    assert!(
        !PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()[0]
            .enabled,
        "the launch switched it back on"
    );

    std::fs::write(mods.join("own.jar"), jar("old-restore")).unwrap();
    launch().await.unwrap();

    let linked = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap();
    assert_eq!(linked.len(), 1);
    assert!(linked[0].enabled, "the put-back mod stayed off");
    assert!(mods.join("own.jar").exists(), "the launch deleted it");
}

#[tokio::test]
async fn a_switched_off_mod_put_back_over_a_damaged_cache_file_is_kept() {
    let _dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions {
                kind: ClusterKind::Modded,
                ..CreateClusterOptions::new("Damaged Restore", "26.2", GameLoader::Fabric)
            },
        )
        .await
        .unwrap();
    let game_dir = cluster.game_dir().unwrap();
    let ctx = state.services.content();
    let mods = game_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let launch = || {
        oneclient_core::game::materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            false,
            false,
        )
    };
    let good = jar("damaged-restore");

    std::fs::write(mods.join("own.jar"), &good).unwrap();
    launch().await.unwrap();
    let hash = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap()[0]
        .hash
        .clone();
    PackageStore::set_artifact_enabled_to(cluster.id, &hash, false, &ctx)
        .await
        .unwrap();
    launch().await.unwrap();
    assert!(
        !mods.join("own.jar").exists(),
        "the switched-off mod stayed"
    );

    let row = oneclient_db::dao::artifact::get_artifact_by_hash(&state.services.db, &hash)
        .await
        .unwrap()
        .unwrap();
    flip_last_byte(
        &oneclient_content::packages::store::artifact_absolute_path(&row.path).unwrap(),
        &good,
    );

    std::fs::write(mods.join("own.jar"), &good).unwrap();
    for pass in ["first launch", "second launch"] {
        launch().await.unwrap();
        assert_eq!(
            std::fs::read(mods.join("own.jar")).ok(),
            Some(good.clone()),
            "{pass}"
        );
    }
}
