mod common;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::packages::{
    PackageStore, VersionDetail, VersionFile, cached_project_detail,
};
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions};
use oneclient_db::dao::artifact as artifact_dao;

#[tokio::test]
async fn reinstalling_a_disabled_mod_switches_it_on() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let mut options = CreateClusterOptions::new("Reinstall", "1.21.1", GameLoader::Fabric)
        .kind(ClusterKind::Modded);
    options.mc_loader_version = Some("0.16.5".into());
    let cluster = state.clusters.create(&global, options).await.unwrap();
    let ctx = state.services.content();

    let bytes = b"PK\x05\x06reinstall".to_vec();
    let hash = polyio::sha1_bytes(&bytes);
    common::link_modrinth_cached_jar(&state, cluster.id, "Ver", &bytes, &hash).await;
    oneclient_content::bundles::set_artifact_enabled_to(cluster.id, &hash, false, &ctx)
        .await
        .unwrap();

    let project =
        cached_project_detail(&ctx, ProviderId::Modrinth, "NoSuchProj", ContentType::Mod).await;
    let version = VersionDetail {
        version_id: "Ver".into(),
        project_id: "NoSuchProj".into(),
        name: String::new(),
        version_number: "1.0".into(),
        changelog: None,
        game_versions: Vec::new(),
        loaders: Vec::new(),
        published: chrono::Utc::now(),
        downloads: 0,
        files: vec![VersionFile {
            sha1: hash.clone(),
            url: "https://example.invalid/reinstall.jar".into(),
            file_name: "reinstall.jar".into(),
            primary: true,
            size: bytes.len() as u64,
            fingerprint: None,
        }],
        dependencies: Vec::new(),
    };
    // Bundle installs already hold a read guard. A queued Undo must not block
    // the cached link by making it acquire a second read guard.
    let mutation = oneclient_content::packages::package_mutation_guard().await;
    let mut undo = Box::pin(oneclient_content::packages::exclusive_package_mutation_guard());
    assert!(futures_util::poll!(&mut undo).is_pending());
    let link = PackageStore::install_to_cluster(
        ProviderId::Modrinth,
        &project,
        &version,
        cluster.id,
        true,
        false,
        None,
        &ctx,
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), link)
        .await
        .expect("managed bundle linking blocked by queued Undo")
        .unwrap();
    drop(mutation);
    drop(undo.await);
    let (_, _, added_at) = PackageStore::install_to_cluster_recording_undo(
        ProviderId::Modrinth,
        &project,
        &version,
        cluster.id,
        true,
        false,
        None,
        &ctx,
    )
    .await
    .unwrap();
    assert!(
        added_at.is_none(),
        "Undo must not claim a pre-existing link"
    );

    oneclient_content::bundles::set_artifact_enabled_to(cluster.id, &hash, true, &ctx)
        .await
        .unwrap();

    let link = artifact_dao::get_cluster_artifact(&state.services.db, cluster.id, &hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.enabled, 1, "an explicit reinstall switches it back on");

    let newer_bytes = b"PK\x05\x06newer".to_vec();
    let newer = polyio::sha1_bytes(&newer_bytes);
    common::link_modrinth_cached_jar(&state, cluster.id, "Newer", &newer_bytes, &newer).await;
    artifact_dao::unlink_cluster_artifact(&state.services.db, cluster.id, &newer)
        .await
        .unwrap();
    let mut update = version;
    update.version_id = "Newer".into();
    update.files[0].sha1.clone_from(&newer);
    let (_, _, added_at) = PackageStore::install_to_cluster_recording_undo(
        ProviderId::Modrinth,
        &project,
        &update,
        cluster.id,
        true,
        false,
        None,
        &ctx,
    )
    .await
    .unwrap();
    assert!(
        added_at.is_none(),
        "undoing a replacement would leave neither version"
    );
    assert!(
        artifact_dao::get_cluster_artifact(&state.services.db, cluster.id, &hash)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn undo_waits_for_the_game_but_not_for_the_folder_it_leaves_behind() {
    use oneclient_content::packages::exclusive_package_mutation_guard;
    use oneclient_db::dao::game_session as session_dao;

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let options = CreateClusterOptions::new("Own folder", "1.21.1", GameLoader::Fabric);
    let cluster = state.clusters.create(&global, options).await.unwrap();
    state
        .clusters
        .set_dedicated_dir(cluster.id, true, false)
        .await
        .unwrap();
    let cluster = state.clusters.get(cluster.id).await.unwrap();
    assert!(!cluster.is_isolated() && cluster.uses_dedicated_dir());

    let ctx = state.services.content();
    let bytes = b"PK\x05\x06undo after a game";
    let hash = polyio::sha1_bytes(bytes);
    common::link_modrinth_cached_jar(&state, cluster.id, "UndoVer", bytes, &hash).await;
    let game_dir = cluster.dir().unwrap();
    oneclient_core::game::materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &game_dir,
        false,
        false,
    )
    .await
    .unwrap();

    let started = "2026-11-01T10:00:00+00:00";
    session_dao::insert_session(
        &ctx.db,
        &oneclient_db::models::NewGameSession {
            cluster_id: cluster.id,
            started_at: started,
            ram_allocated_mb: 4096,
            mods_enabled: 1,
            java_vendor: None,
            java_version: None,
        },
    )
    .await
    .unwrap();
    let link = artifact_dao::get_cluster_artifact(&ctx.db, cluster.id, &hash)
        .await
        .unwrap()
        .unwrap();
    let added_at = "2026-11-01T09:00:00+00:00";
    sqlx::query("UPDATE cluster_artifacts SET added_at = ? WHERE cluster_id = ?")
        .bind(added_at)
        .bind(cluster.id)
        .execute(&ctx.db)
        .await
        .unwrap();
    let added = [(hash.as_str(), added_at)];
    let _guard = exclusive_package_mutation_guard().await;
    assert!(
        oneclient_content::bundles::detach_undo_artifacts(cluster.id, &added, &ctx)
            .await
            .is_err(),
        "the running game still uses the mod"
    );

    session_dao::finish_session(&ctx.db, started, Some(0))
        .await
        .unwrap();
    let in_game = game_dir.join("mods").join(&link.cluster_file_name);
    for (contents, undone) in [(&b"put there by hand"[..], false), (&bytes[..], true)] {
        std::fs::remove_file(&in_game).unwrap();
        std::fs::write(&in_game, contents).unwrap();
        let result =
            oneclient_content::bundles::detach_undo_artifacts(cluster.id, &added, &ctx).await;
        assert_eq!(
            matches!(result, Ok(true)),
            undone,
            "only the installed file may go"
        );
        assert_eq!(in_game.exists(), !undone);
    }
}

#[tokio::test]
async fn undo_removes_a_mod_that_was_turned_off_and_launched_without() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let options = CreateClusterOptions::new("Turned off", "1.21.1", GameLoader::Fabric)
        .kind(ClusterKind::Modded);
    let cluster = state.clusters.create(&global, options).await.unwrap();
    let ctx = state.services.content();
    let bytes = b"PK\x05\x06undo while off";
    let hash = polyio::sha1_bytes(bytes);
    common::link_modrinth_cached_jar(&state, cluster.id, "OffVer", bytes, &hash).await;
    PackageStore::set_artifact_enabled_to(cluster.id, &hash, false, &ctx)
        .await
        .unwrap();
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
    let link = artifact_dao::get_cluster_artifact(&ctx.db, cluster.id, &hash)
        .await
        .unwrap()
        .unwrap();
    let off = cluster
        .dir()
        .unwrap()
        .join("mods")
        .join(format!("{}.disabled", link.cluster_file_name));
    assert!(off.exists());

    let added_at: String =
        sqlx::query_scalar("SELECT added_at FROM cluster_artifacts WHERE cluster_id = ?")
            .bind(cluster.id)
            .fetch_one(&ctx.db)
            .await
            .unwrap();
    let added = [(hash.as_str(), added_at.as_str())];
    let _guard = oneclient_content::packages::exclusive_package_mutation_guard().await;
    assert!(
        oneclient_content::bundles::detach_undo_artifacts(cluster.id, &added, &ctx)
            .await
            .unwrap()
    );
    assert!(!off.exists());
}

#[tokio::test]
async fn waitlist_leaves_a_running_instance_alone_after_waiting_for_an_install() {
    use oneclient_content::packages::{
        instance_package_guard, release_migration::process_waitlist,
    };
    use oneclient_db::dao::release_migration_waitlist as waitlist;

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let options = CreateClusterOptions::new("Waitlist", "1.21.1", GameLoader::Fabric)
        .kind(ClusterKind::Modded);
    let cluster = state.clusters.create(&global, options).await.unwrap();
    let ctx = state.services.content();
    let bytes = b"PK\x05\x06waitlist";
    let hash = polyio::sha1_bytes(bytes);
    common::link_modrinth_cached_jar(&state, cluster.id, "WaitlistVer", bytes, &hash).await;
    waitlist::upsert(
        &ctx.db,
        cluster.id,
        ProviderId::Modrinth as i64,
        "NoSuchProj",
        ContentType::Mod as i64,
        &hash,
        "Waitlisted mod",
        "2020-01-01T00:00:00Z",
        "2999-01-01T00:00:00Z",
        true,
    )
    .await
    .unwrap();

    let install = instance_package_guard(cluster.id).await;
    let checked = tokio::sync::Notify::new();
    let running = std::cell::Cell::new(false);
    let mut pass = std::pin::pin!(process_waitlist(
        &state.bundles,
        |_| {
            checked.notify_one();
            running.get()
        },
        &ctx,
    ));
    tokio::select! {
        () = checked.notified() => {}
        result = &mut pass => panic!("waitlist did not wait for the install: {result:?}"),
    }
    running.set(true);
    drop(install);
    pass.await.unwrap();
    assert_eq!(waitlist::list_all(&ctx.db).await.unwrap().len(), 1);
}
