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
async fn an_update_for_a_mod_removed_since_the_check_does_not_bring_it_back() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Undone Cluster", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let db = &state.services.db;
    let file = format!("{CHECKED}.jar");
    artifact_dao::insert_artifact(db, CHECKED, ContentType::Mod as i64, &file, &file, Some(1))
        .await
        .unwrap();
    update_dao::upsert(
        db,
        cluster.id,
        CHECKED,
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

    let update = oneclient_core::BrowserPackageUpdate {
        cluster_id: cluster.id,
        hash: CHECKED.into(),
        provider: ProviderId::Modrinth,
        project_id: "project".into(),
        installed_version_id: "v1".into(),
        installed_version_name: "1.0".into(),
        latest_version_id: "v2".into(),
        latest_version_name: "2.0".into(),
        display_name: "Mod".into(),
        skipped: false,
    };
    let refused =
        oneclient_core::apply_browser_package_update(&update, None, &state.services.content())
            .await
            .unwrap_err();

    assert!(refused.to_string().contains("no longer installed"));
    assert!(
        update_dao::list_for_cluster(db, cluster.id)
            .await
            .unwrap()
            .is_empty()
    );
}
