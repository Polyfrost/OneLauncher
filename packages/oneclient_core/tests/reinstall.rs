mod common;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::packages::{
    PackageStore, VersionDetail, VersionFile, cached_project_detail,
};
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions};
use oneclient_db::dao::artifact as artifact_dao;
use tokio::sync::Mutex;

static SHARED_DIR: Mutex<()> = Mutex::const_new(());

#[tokio::test]
async fn reinstalling_a_disabled_mod_switches_it_on() {
    let _guard = SHARED_DIR.lock().await;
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
async fn installing_a_newer_version_drops_the_disabled_old_one() {
    let _guard = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let mut options = CreateClusterOptions::new("Newer", "1.21.1", GameLoader::Fabric)
        .kind(ClusterKind::Modded);
    options.mc_loader_version = Some("0.16.5".into());
    let cluster = state.clusters.create(&global, options).await.unwrap();
    let ctx = state.services.content();

    let old_bytes = b"PK\x05\x06old".to_vec();
    let old_hash = polyio::sha1_bytes(&old_bytes);
    common::link_modrinth_cached_jar(&state, cluster.id, "OldVer", &old_bytes, &old_hash).await;
    let bytes = b"PK\x05\x06new".to_vec();
    let hash = polyio::sha1_bytes(&bytes);
    common::link_modrinth_cached_jar(&state, cluster.id, "Ver", &bytes, &hash).await;
    for hash in [&old_hash, &hash] {
        oneclient_content::bundles::set_artifact_enabled_to(cluster.id, hash, false, &ctx)
            .await
            .unwrap();
    }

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
    PackageStore::install_to_cluster(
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
    oneclient_content::bundles::set_artifact_enabled_to(cluster.id, &hash, true, &ctx)
        .await
        .unwrap();

    let links = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap();
    let left: Vec<_> = links
        .iter()
        .map(|link| (link.hash.as_str(), link.enabled))
        .collect();
    assert_eq!(left, vec![(hash.as_str(), true)]);
}
