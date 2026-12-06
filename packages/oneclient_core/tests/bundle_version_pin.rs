#![recursion_limit = "256"]

use std::sync::Arc;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::bundles::{
    BundleFile, BundleFileKind, BundleFileType, BundleManifest, check_bundle_updates,
    hand_back_to_bundle, pin_bundle_package, pinned_owners, wanted_bundle_files,
};
use oneclient_core::LauncherState;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_db::dao::{artifact as artifact_dao, cluster_bundle as bundle_dao};
use oneclient_db::models::{ArtifactRow, OverrideType};

const BUNDLE: &str = "Test Bundle";
const MC_VERSION: &str = "1.21.1";
const PROJECT_ID: &str = "sodium";
const BUNDLED_VERSION: &str = "v1";
const BUNDLED_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PICKED_VERSION: &str = "v0";
const PICKED_HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const OTHER_HASH: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn sodium(version_id: &str, sha1: &str) -> BundleFile {
    BundleFile {
        enabled: true,
        hidden: false,
        path: "mods/sodium.jar".to_string(),
        size: 1,
        file_type: BundleFileType::Normal,
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: PROJECT_ID.to_string(),
            version_id: version_id.to_string(),
            sha1: sha1.to_string(),
        },
    }
}

fn manifest(files: Vec<BundleFile>) -> BundleManifest {
    BundleManifest {
        name: BUNDLE.to_string(),
        version_id: "1".to_string(),
        category: "test".to_string(),
        mc_version: MC_VERSION.to_string(),
        loader: GameLoader::Fabric,
        loader_version: "0.16.0".to_string(),
        enabled: true,
        java_version_override: None,
        files,
    }
}

async fn add_artifact(
    state: &LauncherState,
    hash: &str,
    project_id: &str,
    version_id: &str,
    file_name: &str,
) -> ArtifactRow {
    let db = &state.services.db;
    artifact_dao::insert_artifact(
        db,
        hash,
        ContentType::Mod as i64,
        &format!("artifacts/{file_name}"),
        file_name,
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::upsert_provider_release(
        db,
        ProviderId::Modrinth as i64,
        project_id,
        version_id,
        hash,
        project_id,
        version_id,
        None,
        MC_VERSION,
        "fabric",
    )
    .await
    .unwrap();
    artifact_dao::get_artifact_by_hash(db, hash)
        .await
        .unwrap()
        .unwrap()
}

async fn bundled_cluster(state: &Arc<LauncherState>) -> i64 {
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Pin Cluster", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap();
    let db = &state.services.db;

    add_artifact(
        state,
        BUNDLED_HASH,
        PROJECT_ID,
        BUNDLED_VERSION,
        "sodium.jar",
    )
    .await;
    artifact_dao::link_cluster_artifact(db, cluster.id, BUNDLED_HASH, "sodium.jar")
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(
        db,
        cluster.id,
        BUNDLED_HASH,
        BUNDLE,
        BUNDLED_VERSION,
        PROJECT_ID,
    )
    .await
    .unwrap();

    add_artifact(state, OTHER_HASH, "lithium", "l1", "lithium.jar").await;
    artifact_dao::link_cluster_artifact(db, cluster.id, OTHER_HASH, "lithium.jar")
        .await
        .unwrap();

    cluster.id
}

async fn linked(state: &LauncherState, cluster_id: i64, hash: &str) -> Option<(String, bool)> {
    artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, hash)
        .await
        .unwrap()
        .map(|link| (link.cluster_file_name, link.enabled != 0))
}

async fn override_for(state: &LauncherState, cluster_id: i64) -> Option<OverrideType> {
    bundle_dao::list_overrides(&state.services.db, cluster_id)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.bundle_name == BUNDLE && row.package_id == PROJECT_ID)
        .and_then(|row| OverrideType::parse(&row.override_type))
}

#[tokio::test]
async fn picking_a_version_replaces_only_the_bundled_copy() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![sodium(BUNDLED_VERSION, BUNDLED_HASH)]),
    )
    .await
    .unwrap();
    let cluster_id = bundled_cluster(&state).await;
    let picked = add_artifact(
        &state,
        PICKED_HASH,
        PROJECT_ID,
        PICKED_VERSION,
        "sodium-0.5.jar",
    )
    .await;
    let ctx = state.services.content();

    let hash = pin_bundle_package(
        cluster_id,
        BUNDLED_HASH,
        ProviderId::Modrinth,
        PROJECT_ID,
        &picked,
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(hash, PICKED_HASH);
    assert_eq!(linked(&state, cluster_id, BUNDLED_HASH).await, None);
    assert_eq!(
        linked(&state, cluster_id, PICKED_HASH).await,
        Some(("sodium-0.5.jar".to_string(), true))
    );
    assert_eq!(
        linked(&state, cluster_id, OTHER_HASH).await,
        Some(("lithium.jar".to_string(), true)),
        "an unrelated mod must be left alone"
    );
    assert_eq!(
        override_for(&state, cluster_id).await,
        Some(OverrideType::Pinned)
    );
}

#[tokio::test]
async fn a_pinned_version_survives_a_bundle_update() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![sodium(BUNDLED_VERSION, BUNDLED_HASH)]),
    )
    .await
    .unwrap();
    let cluster_id = bundled_cluster(&state).await;
    let picked = add_artifact(
        &state,
        PICKED_HASH,
        PROJECT_ID,
        PICKED_VERSION,
        "sodium-0.5.jar",
    )
    .await;
    let ctx = state.services.content();
    pin_bundle_package(
        cluster_id,
        BUNDLED_HASH,
        ProviderId::Modrinth,
        PROJECT_ID,
        &picked,
        &ctx,
    )
    .await
    .unwrap();

    let newer = manifest(vec![sodium(
        "v2",
        "dddddddddddddddddddddddddddddddddddddddd",
    )]);
    oneclient_core::dev::seed_bundle_archive(&state, newer.clone())
        .await
        .unwrap();

    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert!(
        !check
            .additions_available
            .iter()
            .any(|a| a.new_file.kind.package_id() == PROJECT_ID),
        "the bundle must not add its copy back"
    );
    assert!(
        !check
            .updates_available
            .iter()
            .any(|u| u.new_file.kind.package_id() == PROJECT_ID),
        "the bundle must not update the picked version"
    );

    let overrides = bundle_dao::list_overrides(&state.services.db, cluster_id)
        .await
        .unwrap();
    let wanted = wanted_bundle_files([&newer], &Default::default(), |bundle, package| {
        overrides
            .iter()
            .find(|row| row.bundle_name == bundle && row.package_id == package)
            .and_then(|row| OverrideType::parse(&row.override_type))
    });
    assert!(
        wanted.is_empty(),
        "a pinned file is not wanted from the bundle"
    );
    assert!(linked(&state, cluster_id, PICKED_HASH).await.is_some());
}

#[tokio::test]
async fn a_same_name_file_is_swapped_without_losing_the_new_one() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![sodium(BUNDLED_VERSION, BUNDLED_HASH)]),
    )
    .await
    .unwrap();
    let cluster_id = bundled_cluster(&state).await;
    let picked = add_artifact(
        &state,
        PICKED_HASH,
        PROJECT_ID,
        PICKED_VERSION,
        "Sodium.JAR",
    )
    .await;
    let ctx = state.services.content();

    pin_bundle_package(
        cluster_id,
        BUNDLED_HASH,
        ProviderId::Modrinth,
        PROJECT_ID,
        &picked,
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(linked(&state, cluster_id, BUNDLED_HASH).await, None);
    assert_eq!(
        linked(&state, cluster_id, PICKED_HASH).await,
        Some(("Sodium.JAR".to_string(), true))
    );
}

#[tokio::test]
async fn a_switched_off_mod_stays_off_after_a_switch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![sodium(BUNDLED_VERSION, BUNDLED_HASH)]),
    )
    .await
    .unwrap();
    let cluster_id = bundled_cluster(&state).await;
    artifact_dao::set_enabled_for_hash(&state.services.db, BUNDLED_HASH, 0, &[cluster_id])
        .await
        .unwrap();
    let picked = add_artifact(
        &state,
        PICKED_HASH,
        PROJECT_ID,
        PICKED_VERSION,
        "sodium-0.5.jar",
    )
    .await;
    let ctx = state.services.content();

    pin_bundle_package(
        cluster_id,
        BUNDLED_HASH,
        ProviderId::Modrinth,
        PROJECT_ID,
        &picked,
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(
        linked(&state, cluster_id, PICKED_HASH).await,
        Some(("sodium-0.5.jar".to_string(), false))
    );
}

#[tokio::test]
async fn a_user_mod_is_not_pinned() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = bundled_cluster(&state).await;
    let picked = add_artifact(&state, PICKED_HASH, "lithium", "l0", "lithium-0.1.jar").await;
    let ctx = state.services.content();

    let result = pin_bundle_package(
        cluster_id,
        OTHER_HASH,
        ProviderId::Modrinth,
        "lithium",
        &picked,
        &ctx,
    )
    .await;

    assert!(result.is_err());
    assert!(linked(&state, cluster_id, OTHER_HASH).await.is_some());
    assert_eq!(linked(&state, cluster_id, PICKED_HASH).await, None);
}

#[tokio::test]
async fn picking_the_bundled_version_again_hands_the_mod_back() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![sodium(BUNDLED_VERSION, BUNDLED_HASH)]),
    )
    .await
    .unwrap();
    let cluster_id = bundled_cluster(&state).await;
    let picked = add_artifact(
        &state,
        PICKED_HASH,
        PROJECT_ID,
        PICKED_VERSION,
        "sodium-0.5.jar",
    )
    .await;
    let ctx = state.services.content();
    pin_bundle_package(
        cluster_id,
        BUNDLED_HASH,
        ProviderId::Modrinth,
        PROJECT_ID,
        &picked,
        &ctx,
    )
    .await
    .unwrap();

    let overrides = bundle_dao::list_overrides(&state.services.db, cluster_id)
        .await
        .unwrap();
    let owners = pinned_owners(&overrides, PROJECT_ID);
    assert_eq!(owners, vec![BUNDLE.to_string()]);
    let bundled = add_artifact(
        &state,
        BUNDLED_HASH,
        PROJECT_ID,
        BUNDLED_VERSION,
        "sodium.jar",
    )
    .await;
    let file = sodium(BUNDLED_VERSION, BUNDLED_HASH);

    let hash = hand_back_to_bundle(cluster_id, BUNDLE, &file, &owners, &bundled, &ctx)
        .await
        .unwrap();

    assert_eq!(hash, BUNDLED_HASH);
    assert_eq!(
        linked(&state, cluster_id, PICKED_HASH).await,
        None,
        "the picked copy is gone"
    );
    assert_eq!(
        linked(&state, cluster_id, BUNDLED_HASH).await,
        Some(("sodium.jar".to_string(), true))
    );
    assert_eq!(
        linked(&state, cluster_id, OTHER_HASH).await,
        Some(("lithium.jar".to_string(), true))
    );
    assert_eq!(
        override_for(&state, cluster_id).await,
        None,
        "the pin is cleared"
    );
    let tracked = bundle_dao::get_bundle_tracked(&state.services.db, cluster_id, BUNDLED_HASH)
        .await
        .unwrap()
        .expect("the bundle owns its copy again");
    assert_eq!(tracked.bundle_name.as_deref(), Some(BUNDLE));

    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert!(check.updates_available.is_empty());
    assert!(
        !check
            .additions_available
            .iter()
            .any(|a| a.new_file.kind.package_id() == PROJECT_ID)
    );
}
