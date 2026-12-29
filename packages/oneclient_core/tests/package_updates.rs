use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_db::dao::{artifact as artifact_dao, browser_package_update as update_dao};

const KEPT: [&str; 2] = [
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "cccccccccccccccccccccccccccccccccccccccc",
];
const CHECKED: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[tokio::test]
async fn checking_one_package_keeps_the_other_packages_updates() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Updates Cluster", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let db = &state.services.db;

    for hash in KEPT {
        let file = format!("{hash}.jar");
        artifact_dao::insert_artifact(db, hash, ContentType::Mod as i64, &file, &file, Some(1))
            .await
            .unwrap();
        artifact_dao::link_cluster_artifact(db, cluster.id, hash, &file)
            .await
            .unwrap();
        update_dao::upsert(
            db,
            cluster.id,
            hash,
            ProviderId::Modrinth as i64,
            "project",
            "v1",
            "1.0",
            "v2",
            "2.0",
            "Mod",
        )
        .await
        .unwrap();
    }

    let check = oneclient_core::refresh_browser_package_updates_for(
        cluster.id,
        &[CHECKED.to_string()],
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(check.unchecked, vec![CHECKED]);
    let mut left: Vec<String> = update_dao::list_for_cluster(db, cluster.id)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.hash)
        .collect();
    left.sort();
    assert_eq!(left, KEPT);
}

#[tokio::test]
async fn a_linked_mod_reports_the_game_its_release_targets() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Wrong Version Cluster", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let db = &state.services.db;

    let hash = KEPT[0];
    let file = format!("{hash}.jar");
    artifact_dao::insert_artifact(db, hash, ContentType::Mod as i64, &file, &file, Some(1))
        .await
        .unwrap();
    artifact_dao::upsert_provider_release(
        db,
        ProviderId::Modrinth as i64,
        "project",
        "v1",
        hash,
        "Mod",
        "1.0",
        None,
        r#"["1.21.4"]"#,
        r#"["Fabric"]"#,
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster.id, hash, &file)
        .await
        .unwrap();

    let linked = oneclient_content::packages::PackageStore::list_linked_artifacts(
        cluster.id,
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(linked[0].targets.len(), 1);
    assert_eq!(linked[0].targets[0].mc_versions, vec!["1.21.4"]);
    assert_eq!(linked[0].targets[0].mc_loaders, vec![GameLoader::Fabric]);
    assert!(!linked[0].fits_game("1.21.1", GameLoader::Fabric));
    assert!(linked[0].fits_game("1.21.4", GameLoader::Fabric));

    artifact_dao::refresh_provider_release_targets(
        db,
        ProviderId::Modrinth as i64,
        "project",
        "v1",
        "2025-01-01T00:00:00+00:00",
        r#"["1.21.1","1.21.4"]"#,
        r#"["Fabric"]"#,
    )
    .await
    .unwrap();
    let linked = oneclient_content::packages::PackageStore::list_linked_artifacts(
        cluster.id,
        &state.services.content(),
    )
    .await
    .unwrap();
    assert!(linked[0].fits_game("1.21.1", GameLoader::Fabric));
    assert_eq!(
        linked[0].published_at.as_deref(),
        Some("2025-01-01T00:00:00+00:00")
    );
}
