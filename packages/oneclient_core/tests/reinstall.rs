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
    let link = PackageStore::install_to_cluster_recording_link(
        ProviderId::Modrinth,
        &project,
        &version,
        cluster.id,
        true,
        false,
        None,
        None,
        &ctx,
    );
    let (_, _, added_at) = tokio::time::timeout(std::time::Duration::from_secs(5), link)
        .await
        .expect("managed bundle linking blocked by queued Undo")
        .unwrap();
    drop(mutation);
    drop(undo.await);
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
