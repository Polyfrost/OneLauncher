// The install futures these tests await are deeper than the default layout limit
#![recursion_limit = "256"]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use oneclient_common::domain::{ContentType, GameLoader, PackageUpdateMode, ProviderId};
use oneclient_content::ContentCtx;
use oneclient_content::bundles::{
    BundleFile, BundleFileKind, BundleFileType, BundleManifest, MissingBundleMods, ReadJars,
    bundle_content_missing, bundle_content_missing_after_sync, check_bundle_updates,
    get_bundles_with_update_status, install_cluster_bundles, on_user_disable_artifact,
    on_user_enable_artifact, on_user_remove_artifact, remove_artifact_from_cluster,
    set_bundle_package_enabled, set_bundle_package_removed, wanted_bundle_files,
};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{
    ClusterKind, ClusterUpdate, CreateClusterOptions, DirTarget, set_loader_update_policy,
    set_loader_version,
};
use oneclient_db::dao::cluster::ClusterMigration;
use oneclient_db::dao::{
    artifact as artifact_dao, cluster as cluster_dao, cluster_bisect as bisect_dao,
    cluster_bundle as bundle_dao,
};
use oneclient_db::models::OverrideType;

const BUNDLE: &str = "Test Bundle";
const MC_VERSION: &str = "1.21.1";
const PROJECT_ID: &str = "sodium";
const VERSION_ID: &str = "v1";
const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHARED_BUNDLE: &str = "Shared Bundle";
const FABRIC_API_HASH: &str = "dddddddddddddddddddddddddddddddddddddddd";
const HIDDEN_DEP_HASH: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn managed_file(enabled: bool) -> BundleFile {
    BundleFile {
        enabled,
        hidden: false,
        path: "mods/sodium.jar".to_string(),
        size: 1,
        file_type: BundleFileType::Normal,
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: PROJECT_ID.to_string(),
            version_id: VERSION_ID.to_string(),
            sha1: HASH.to_string(),
        },
    }
}

/// Added by the catalog after the last sync untracked so it has no override
fn newly_shipped_file() -> BundleFile {
    BundleFile {
        enabled: true,
        hidden: false,
        path: "mods/newcomer.jar".to_string(),
        size: 1,
        file_type: BundleFileType::Normal,
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: "newcomer".to_string(),
            version_id: "v1".to_string(),
            sha1: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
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

async fn cluster_with_tracked_mod(state: &LauncherState) -> i64 {
    cluster_with_tracked_mod_on(state, GameLoader::Fabric).await
}

async fn cluster_with_tracked_mod_on(state: &LauncherState, loader: GameLoader) -> i64 {
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Bundle Cluster", MC_VERSION, loader),
        )
        .await
        .unwrap();

    artifact_dao::insert_artifact(
        &state.services.db,
        HASH,
        ContentType::Mod as i64,
        "artifacts/sodium.jar",
        "sodium.jar",
        Some(1),
    )
    .await
    .unwrap();

    artifact_dao::link_cluster_artifact(&state.services.db, cluster.id, HASH, "sodium.jar")
        .await
        .unwrap();

    artifact_dao::upsert_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        PROJECT_ID,
        VERSION_ID,
        HASH,
        "Sodium",
        "1.0.0",
        None,
        MC_VERSION,
        "fabric",
    )
    .await
    .unwrap();

    bundle_dao::track_bundle_artifact(
        &state.services.db,
        cluster.id,
        HASH,
        BUNDLE,
        VERSION_ID,
        PROJECT_ID,
    )
    .await
    .unwrap();

    cluster.id
}

#[tokio::test]
async fn mod_still_in_manifest_is_not_removed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![managed_file(true)]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.removals_available.is_empty(),
        "an unchanged tracked mod was flagged for removal: {:?}",
        check.removals_available
    );
    assert!(check.updates_available.is_empty());
}

#[tokio::test]
async fn mod_dropped_from_manifest_is_removed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(
        check.removals_available.len(),
        1,
        "a mod the bundle no longer ships should be removed"
    );
    assert_eq!(check.removals_available[0].package_id, PROJECT_ID);
}

#[tokio::test]
async fn disabled_mod_dropped_from_manifest_is_still_removed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(
        check.removals_available.len(),
        1,
        "a disabled mod the bundle no longer ships should still be removed"
    );
}

#[tokio::test]
async fn user_disabled_mod_is_not_treated_as_a_removal() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![managed_file(true)]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.removals_available.is_empty(),
        "a user-disabled mod is still shipped by the bundle and must not be removed: {:?}",
        check.removals_available
    );
}

#[tokio::test]
async fn deleted_bundled_mod_is_not_treated_as_a_removal() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![managed_file(true)]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Removed,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.removals_available.is_empty(),
        "a deleted mod is still shipped by the bundle and must not be removed: {:?}",
        check.removals_available
    );
    assert!(check.updates_available.is_empty());
}

#[tokio::test]
async fn deleting_a_bundled_mod_leaves_only_the_removal() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        "Old Bundle",
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    on_user_disable_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();
    on_user_remove_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();

    let overrides: Vec<(String, String)> =
        bundle_dao::list_overrides(&state.services.db, cluster_id)
            .await
            .unwrap()
            .into_iter()
            .filter(|o| o.package_id == PROJECT_ID)
            .map(|o| (o.bundle_name, o.override_type))
            .collect();
    assert_eq!(overrides, [(BUNDLE.to_string(), "removed".to_string())]);
    assert!(
        artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, HASH)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        artifact_dao::get_artifact_by_hash(&state.services.db, HASH)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn deleted_mod_is_not_re_added_by_another_bundle() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![managed_file(true)]))
        .await
        .unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest(
            SHARED_BUNDLE,
            vec![managed_file(true), newly_shipped_file()],
        ),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        SHARED_BUNDLE,
        "newcomer",
        OverrideType::Enabled,
    )
    .await
    .unwrap();
    let ctx = state.services.content();

    on_user_remove_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();

    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    let added: Vec<String> = check
        .additions_available
        .iter()
        .map(|a| a.new_file.kind.package_id())
        .collect();
    assert!(
        !added.iter().any(|id| id == PROJECT_ID),
        "a deleted mod must not come back through another bundle: {added:?}"
    );
}

#[tokio::test]
async fn user_disabled_mod_still_takes_updates() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut newer = managed_file(true);
    if let BundleFileKind::Managed {
        version_id, sha1, ..
    } = &mut newer.kind
    {
        *version_id = "v2".to_string();
        *sha1 = "cccccccccccccccccccccccccccccccccccccccc".to_string();
    }
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![newer]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(
        check
            .updates_available
            .iter()
            .map(|u| u.new_version_id.as_str())
            .collect::<Vec<_>>(),
        ["v2"],
        "a user-disabled mod must still be offered the newer version"
    );
    assert!(check.removals_available.is_empty());
    assert!(check.additions_available.is_empty());
}

#[tokio::test]
async fn live_bundle_takes_on_new_catalog_files() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(
        check.additions_available.len(),
        1,
        "a bundle the user still has enabled should pick up newly shipped files"
    );
    assert_eq!(
        check.additions_available[0].new_file.kind.package_id(),
        "newcomer"
    );
}

#[tokio::test]
async fn emptied_bundle_does_not_take_on_new_catalog_files() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    // Disabling everything is how you opt out
    // The newcomer lacks an override only
    // because it did not exist yet that absence must not read as consent
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.additions_available.is_empty(),
        "a bundle whose content the user disabled must not reinstate itself: {:?}",
        check
            .additions_available
            .iter()
            .map(|a| a.new_file.kind.package_id())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn removed_bundle_content_does_not_take_on_new_catalog_files() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    oneclient_content::bundles::remove_artifact_from_cluster(
        cluster_id,
        HASH,
        true,
        &state.services.content(),
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.additions_available.is_empty(),
        "a bundle the user emptied by removal must not reinstate itself: {:?}",
        check
            .additions_available
            .iter()
            .map(|a| a.new_file.kind.package_id())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn opting_a_single_file_in_keeps_the_bundle_live() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        "newcomer",
        OverrideType::Enabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(
        check.additions_available.len(),
        1,
        "an explicit opt-in is consent, even with the rest of the bundle disabled"
    );
}

async fn seed_delisted_bundle(state: &LauncherState) {
    oneclient_db::dao::bundle::upsert_bundle(
        &state.services.db,
        oneclient_db::models::NewBundle {
            remote_path: "bundles/delisted.mrpack",
            mc_version: MC_VERSION,
            mc_loader: GameLoader::Fabric as i64,
            file_name: "delisted.mrpack",
            name: Some(BUNDLE),
            version_id: Some("1"),
            category: Some("test"),
            loader_version: Some("0.16.0"),
            disk_path: "bundles/delisted.mrpack",
            hidden: true,
            etag: None,
            synced_at: None,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn delisted_bundle_content_is_removed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_delisted_bundle(&state).await;
    let mut sibling = manifest(vec![]);
    sibling.name = "Sibling Bundle".to_string();
    oneclient_core::dev::seed_bundle_archive(&state, sibling)
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(
        check.removals_available.len(),
        1,
        "content exclusive to a bundle the catalog dropped should be removed"
    );
    assert_eq!(check.removals_available[0].package_id, PROJECT_ID);
}

#[tokio::test]
async fn retired_version_keeps_its_bundle_content() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_delisted_bundle(&state).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.removals_available.is_empty(),
        "a catalog that dropped every bundle for the version must not strip the cluster: {:?}",
        check.removals_available
    );
}

#[tokio::test]
async fn delisted_bundle_content_another_bundle_still_ships_is_kept() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_delisted_bundle(&state).await;
    let mut successor = manifest(vec![managed_file(true)]);
    successor.name = "Successor Bundle".to_string();
    oneclient_core::dev::seed_bundle_archive(&state, successor)
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.removals_available.is_empty(),
        "a mod another live bundle still ships is not exclusive: {:?}",
        check.removals_available
    );
}

#[tokio::test]
async fn tracked_bundle_that_never_synced_is_not_removed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.removals_available.is_empty(),
        "an absent catalog is not a delisting and must not take content down: {:?}",
        check.removals_available
    );
}

fn resource_pack_file() -> BundleFile {
    BundleFile {
        enabled: true,
        hidden: false,
        file_type: BundleFileType::Normal,
        path: "resourcepacks/looks.zip".to_string(),
        size: 1,
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: "looks".to_string(),
            version_id: "v1".to_string(),
            sha1: "cccccccccccccccccccccccccccccccccccccccc".to_string(),
        },
    }
}

#[tokio::test]
async fn disabling_every_mod_stops_new_mods_while_a_resource_pack_stays_on() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        "looks",
        OverrideType::Enabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    let added: Vec<String> = check
        .additions_available
        .iter()
        .map(|a| a.new_file.kind.package_id())
        .collect();

    assert!(
        !added.iter().any(|id| id == "newcomer"),
        "mods were switched off for this bundle so a new mod must not arrive: {added:?}"
    );
    assert!(
        added.iter().any(|id| id == "looks"),
        "the resource pack side of the bundle is still live: {added:?}"
    );
    assert!(
        !check
            .optional_available
            .iter()
            .any(|o| o.package_id == "newcomer"),
        "mods were switched off for this bundle so a new mod must not be offered either"
    );

    let status = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let types = &status
        .iter()
        .find(|b| b.archive.manifest.name == BUNDLE)
        .unwrap()
        .opted_in_types;
    assert!(
        !types.contains(&ContentType::Mod) && types.contains(&ContentType::ResourcePack),
        "the package list must agree with the update path on which side is opted out: {types:?}"
    );
}

fn fabric_api_file() -> BundleFile {
    BundleFile {
        enabled: true,
        hidden: false,
        file_type: BundleFileType::Normal,
        path: "mods/fabric-api.jar".to_string(),
        size: 1,
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: "fabric-api".to_string(),
            version_id: "v1".to_string(),
            sha1: FABRIC_API_HASH.to_string(),
        },
    }
}

fn named_manifest(name: &str, files: Vec<BundleFile>) -> BundleManifest {
    let mut m = manifest(files);
    m.name = name.to_string();
    m
}

async fn install_fabric_api(state: &LauncherState, cluster_id: i64) {
    artifact_dao::insert_artifact(
        &state.services.db,
        FABRIC_API_HASH,
        ContentType::Mod as i64,
        "artifacts/fabric-api.jar",
        "fabric-api.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(
        &state.services.db,
        cluster_id,
        FABRIC_API_HASH,
        "fabric-api.jar",
    )
    .await
    .unwrap();
    artifact_dao::upsert_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        "fabric-api",
        "v1",
        FABRIC_API_HASH,
        "Fabric API",
        "1.0.0",
        None,
        MC_VERSION,
        "fabric",
    )
    .await
    .unwrap();
    bundle_dao::track_bundle_artifact(
        &state.services.db,
        cluster_id,
        FABRIC_API_HASH,
        SHARED_BUNDLE,
        "v1",
        "fabric-api",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_mod_every_bundle_ships_does_not_keep_a_disabled_bundle_taking_new_mods() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest(
            BUNDLE,
            vec![managed_file(true), newly_shipped_file(), fabric_api_file()],
        ),
    )
    .await
    .unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest(SHARED_BUNDLE, vec![fabric_api_file()]),
    )
    .await
    .unwrap();

    let cluster_id = cluster_with_tracked_mod(&state).await;
    install_fabric_api(&state, cluster_id).await;

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    let added: Vec<String> = check
        .additions_available
        .iter()
        .map(|a| a.new_file.kind.package_id())
        .collect();

    assert!(
        !added.iter().any(|id| id == "newcomer"),
        "a mod shared with another bundle must not hold this bundle open: {added:?}"
    );
}

fn hidden_dependency_file() -> BundleFile {
    BundleFile {
        enabled: true,
        hidden: true,
        file_type: BundleFileType::Normal,
        path: "mods/sodium-extra-lib.jar".to_string(),
        size: 1,
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: "sodium-extra-lib".to_string(),
            version_id: "v1".to_string(),
            sha1: HIDDEN_DEP_HASH.to_string(),
        },
    }
}

#[tokio::test]
async fn a_hidden_dependency_only_this_bundle_ships_does_not_hold_it_open() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            hidden_dependency_file(),
        ]),
    )
    .await
    .unwrap();

    let cluster_id = cluster_with_tracked_mod(&state).await;

    artifact_dao::insert_artifact(
        &state.services.db,
        HIDDEN_DEP_HASH,
        ContentType::Mod as i64,
        "artifacts/sodium-extra-lib.jar",
        "sodium-extra-lib.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(
        &state.services.db,
        cluster_id,
        HIDDEN_DEP_HASH,
        "sodium-extra-lib.jar",
    )
    .await
    .unwrap();
    artifact_dao::upsert_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        "sodium-extra-lib",
        "v1",
        HIDDEN_DEP_HASH,
        "Sodium Extra Lib",
        "1.0.0",
        None,
        MC_VERSION,
        "fabric",
    )
    .await
    .unwrap();
    bundle_dao::track_bundle_artifact(
        &state.services.db,
        cluster_id,
        HIDDEN_DEP_HASH,
        BUNDLE,
        "v1",
        "sodium-extra-lib",
    )
    .await
    .unwrap();

    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    let added: Vec<String> = check
        .additions_available
        .iter()
        .map(|a| a.new_file.kind.package_id())
        .collect();

    assert!(
        !added.iter().any(|id| id == "newcomer"),
        "a dependency the user was never shown must not read as wanting the bundle: {added:?}"
    );
}

#[tokio::test]
async fn an_unrelated_catalog_bundle_sharing_a_mod_does_not_undo_the_opt_out() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest(
            BUNDLE,
            vec![
                managed_file(true),
                newly_shipped_file(),
                resource_pack_file(),
            ],
        ),
    )
    .await
    .unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest("Unrelated Bundle", vec![managed_file(true)]),
    )
    .await
    .unwrap();

    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        "looks",
        OverrideType::Enabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    let added: Vec<String> = check
        .additions_available
        .iter()
        .map(|a| a.new_file.kind.package_id())
        .collect();

    assert!(
        !added.iter().any(|id| id == "newcomer"),
        "a bundle the user never installed must not speak for this one: {added:?}"
    );
}

async fn opted_in(state: &LauncherState, cluster_id: i64, name: &str) -> HashSet<ContentType> {
    get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap()
    .into_iter()
    .find(|b| b.archive.manifest.name == name)
    .unwrap_or_else(|| panic!("{name} missing from the package list"))
    .opted_in_types
}

#[tokio::test]
async fn a_bundle_not_installed_yet_counts_as_opted_in() {
    const NEW_BUNDLE: &str = "New Bundle";
    const DECLINED: &str = "Declined Bundle";
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let mut retained = manifest(vec![managed_file(true)]);
    let mut added = named_manifest(NEW_BUNDLE, vec![newly_shipped_file()]);
    let mut declined = named_manifest(DECLINED, vec![fabric_api_file()]);
    declined.enabled = false;
    for m in [&mut retained, &mut added, &mut declined] {
        m.mc_version = "26.3".to_string();
    }
    for m in [retained, added, declined] {
        oneclient_core::dev::seed_bundle_archive(&state, m)
            .await
            .unwrap();
    }
    let cluster_id = cluster_with_tracked_mod(&state).await;
    oneclient_content::bundles::set_bundle_choices(
        cluster_id,
        &[(DECLINED.to_string(), false)],
        &state.services.content(),
    )
    .await
    .unwrap();
    assert!(
        bundle_dao::list_bundle_choices(db, cluster_id)
            .await
            .unwrap()
            .contains(&(DECLINED.to_string(), false))
    );
    let source = cluster_dao::get_by_id(db, cluster_id)
        .await
        .unwrap()
        .unwrap();
    cluster_dao::migrate_version_if_unchanged(
        db,
        &source,
        ClusterMigration {
            mc_version: "26.3",
            mc_loader: source.mc_loader,
            mc_loader_version: source.mc_loader_version.as_deref(),
            stage: source.stage,
            name: None,
            folder_name: &source.folder_name,
        },
    )
    .await
    .unwrap()
    .unwrap();

    let bundles = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let opted_in = |name: &str| {
        &bundles
            .iter()
            .find(|b| b.archive.manifest.name == name)
            .unwrap_or_else(|| panic!("{name} missing from the package list"))
            .opted_in_types
    };

    assert!(opted_in(BUNDLE).contains(&ContentType::Mod));
    let new_bundle = bundles
        .iter()
        .find(|b| b.archive.manifest.name == NEW_BUNDLE)
        .unwrap();
    assert!(
        new_bundle.files.iter().any(|(file, _)| {
            file.kind.package_id() == "newcomer"
                && new_bundle.opted_in_types.contains(&file.content_type())
        }),
        "a bundle the migrated cluster has not installed yet still belongs in the All tab"
    );
    assert!(
        opted_in(DECLINED).is_empty(),
        "a declined bundle stays opted out"
    );
}

#[tokio::test]
async fn an_accepted_opt_in_bundle_not_installed_yet_counts_as_opted_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut opt_in = named_manifest("Opt In", vec![newly_shipped_file()]);
    opt_in.enabled = false;
    oneclient_core::dev::seed_bundle_archive(&state, opt_in)
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    oneclient_content::bundles::set_bundle_choices(
        cluster_id,
        &[("Opt In".to_string(), true)],
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        opted_in(&state, cluster_id, "Opt In")
            .await
            .contains(&ContentType::Mod)
    );
}

#[tokio::test]
async fn a_bundle_not_installed_yet_with_nothing_switched_on_is_not_opted_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut optional = newly_shipped_file();
    optional.enabled = false;
    let mut optional_pack = resource_pack_file();
    optional_pack.enabled = false;
    for m in [
        manifest(vec![managed_file(true)]),
        named_manifest("Optional Only", vec![optional]),
        named_manifest("Switched Off", vec![newly_shipped_file()]),
        named_manifest("Mixed", vec![newly_shipped_file(), optional_pack]),
    ] {
        oneclient_core::dev::seed_bundle_archive(&state, m)
            .await
            .unwrap();
    }
    let cluster_id = cluster_with_tracked_mod(&state).await;
    for bundle in ["Switched Off", "Mixed"] {
        bundle_dao::save_override(
            &state.services.db,
            cluster_id,
            bundle,
            "newcomer",
            OverrideType::Disabled,
        )
        .await
        .unwrap();
    }

    for name in ["Optional Only", "Switched Off", "Mixed"] {
        let types = opted_in(&state, cluster_id, name).await;
        assert!(types.is_empty(), "{name} has nothing to install: {types:?}");
    }
}

#[tokio::test]
async fn an_installed_bundle_does_not_lose_its_opt_out_to_one_not_installed_yet() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest("Unrelated Bundle", vec![managed_file(true)]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    for (package_id, choice) in [
        (PROJECT_ID, OverrideType::Disabled),
        ("looks", OverrideType::Enabled),
    ] {
        bundle_dao::save_override(&state.services.db, cluster_id, BUNDLE, package_id, choice)
            .await
            .unwrap();
    }

    let types = opted_in(&state, cluster_id, BUNDLE).await;
    assert!(
        !types.contains(&ContentType::Mod) && types.contains(&ContentType::ResourcePack),
        "the list must keep the opt-out the updater keeps: {types:?}"
    );
}

async fn cluster_with_every_copy_off(state: &LauncherState) -> i64 {
    oneclient_core::dev::seed_bundle_archive(
        state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(state).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    cluster_id
}

#[tokio::test]
async fn a_bundle_with_every_copy_switched_off_by_accident_counts_as_opted_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_every_copy_off(&state).await;

    let types = opted_in(&state, cluster_id, BUNDLE).await;
    assert!(
        types.contains(&ContentType::Mod),
        "launch switches these copies back on so the bundle is still live: {types:?}"
    );
    assert!(
        added_ids(&state, cluster_id)
            .await
            .contains(&"newcomer".to_string())
    );
}

async fn track_bundle_copy(state: &LauncherState, cluster_id: i64, file: &BundleFile) {
    let BundleFileKind::Managed {
        project_id,
        version_id,
        sha1,
        ..
    } = &file.kind
    else {
        unreachable!("only managed files are tracked here");
    };
    let db = &state.services.db;
    let file_name = file.path.rsplit('/').next().unwrap();
    artifact_dao::insert_artifact(
        db,
        sha1,
        file.content_type() as i64,
        &format!("artifacts/{file_name}"),
        file_name,
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, sha1, file_name)
        .await
        .unwrap();
    artifact_dao::upsert_provider_release(
        db,
        ProviderId::Modrinth as i64,
        project_id,
        version_id,
        sha1,
        file_name,
        "1.0.0",
        None,
        MC_VERSION,
        "fabric",
    )
    .await
    .unwrap();
    bundle_dao::track_bundle_artifact(db, cluster_id, sha1, BUNDLE, version_id, project_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_hidden_dependency_switched_off_by_accident_keeps_the_bundle_live() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![hidden_dependency_file(), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    track_bundle_copy(&state, cluster_id, &hidden_dependency_file()).await;
    let db = &state.services.db;
    for (hash, file_name) in [
        (HASH, "sodium.jar"),
        (HIDDEN_DEP_HASH, "sodium-extra-lib.jar"),
    ] {
        artifact_dao::update_cluster_artifact(db, cluster_id, hash, file_name, 0)
            .await
            .unwrap();
    }

    let types = opted_in(&state, cluster_id, BUNDLE).await;
    assert!(types.contains(&ContentType::Mod), "{types:?}");
    assert!(
        added_ids(&state, cluster_id)
            .await
            .contains(&"newcomer".to_string())
    );
    heal(&state, cluster_id).await;
    let restored = artifact_dao::get_cluster_artifact(db, cluster_id, HIDDEN_DEP_HASH)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(restored.enabled, 0);
}

#[tokio::test]
async fn a_bundle_with_every_copy_switched_off_on_purpose_stays_opted_out() {
    for (filed_under, choice) in [
        (BUNDLE, OverrideType::Disabled),
        (BUNDLE, OverrideType::Removed),
        ("Old Bundle", OverrideType::Disabled),
        ("Old Bundle", OverrideType::Removed),
    ] {
        let state = oneclient_core::dev::ephemeral_state().await.unwrap();
        let cluster_id = cluster_with_every_copy_off(&state).await;
        bundle_dao::save_override(
            &state.services.db,
            cluster_id,
            filed_under,
            PROJECT_ID,
            choice,
        )
        .await
        .unwrap();
        let case = format!("{filed_under} {choice:?}");

        assert_stays_opted_out(&state, cluster_id, &case).await;
        heal(&state, cluster_id).await;
        assert!(!cluster_mod_enabled(&state, cluster_id).await, "{case}");
    }
}

async fn assert_stays_opted_out(state: &LauncherState, cluster_id: i64, case: &str) {
    let types = opted_in(state, cluster_id, BUNDLE).await;
    assert!(types.is_empty(), "{case}: {types:?}");
    let added = added_ids(state, cluster_id).await;
    assert!(added.is_empty(), "{case}: {added:?}");
}

#[tokio::test]
async fn a_switched_off_copy_launch_leaves_off_keeps_the_bundle_opted_out() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![newly_shipped_file(), resource_pack_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    assert_stays_opted_out(&state, cluster_id, "no longer shipped").await;

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_every_copy_off(&state).await;
    bisect_dao::start(
        &state.services.db,
        cluster_id,
        &[("other".to_string(), "Other".to_string())],
        "{}",
    )
    .await
    .unwrap();
    assert_stays_opted_out(&state, cluster_id, "bisect running").await;

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_every_copy_off(&state).await;
    track_other_sodium_copy(&state, cluster_id, "Other Bundle").await;
    assert_stays_opted_out(&state, cluster_id, "another copy live").await;
}

const OTHER_COPY: &str = "ffffffffffffffffffffffffffffffffffffffff";

async fn track_other_sodium_copy(state: &LauncherState, cluster_id: i64, bundle: &str) {
    let db = &state.services.db;
    artifact_dao::insert_artifact(
        db,
        OTHER_COPY,
        ContentType::Mod as i64,
        "artifacts/sodium-other.jar",
        "sodium-other.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, OTHER_COPY, "sodium-other.jar")
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(db, cluster_id, OTHER_COPY, bundle, VERSION_ID, PROJECT_ID)
        .await
        .unwrap();
}

async fn reverse_unordered_selects(state: &LauncherState) {
    let db = &state.services.db;
    let mut held = Vec::new();
    for _ in 0..db.options().get_max_connections() {
        let mut conn = db.acquire().await.unwrap();
        sqlx::query("PRAGMA reverse_unordered_selects = ON")
            .execute(&mut *conn)
            .await
            .unwrap();
        held.push(conn);
    }
}

#[tokio::test]
async fn the_bundle_launch_heals_first_takes_a_shared_switched_off_mod() {
    // Tracked rows come back in bundle name order through an index, the same order launch visits archives, so the scan is reversed to catch a prediction that follows row order
    for other in ["A Bundle", "Z Bundle"] {
        let state = oneclient_core::dev::ephemeral_state().await.unwrap();
        reverse_unordered_selects(&state).await;
        for name in [BUNDLE, other] {
            seed_bundle_with_pack(&state, named_manifest(name, vec![managed_file(true)])).await;
        }
        let cluster_id = cluster_with_tracked_mod(&state).await;
        track_other_sodium_copy(&state, cluster_id, other).await;
        let db = &state.services.db;
        for (hash, file_name) in [(HASH, "sodium.jar"), (OTHER_COPY, "sodium-other.jar")] {
            artifact_dao::update_cluster_artifact(db, cluster_id, hash, file_name, 0)
                .await
                .unwrap();
        }

        let mut predicted = Vec::new();
        for name in [BUNDLE, other] {
            if opted_in(&state, cluster_id, name)
                .await
                .contains(&ContentType::Mod)
            {
                predicted.push(name.to_string());
            }
        }
        install_cluster_bundles(
            cluster_id,
            state.bundles.as_ref(),
            None,
            &state.services.content(),
            None,
        )
        .await
        .unwrap();
        let healed: Vec<String> = bundle_dao::list_bundle_tracked(db, cluster_id)
            .await
            .unwrap()
            .into_iter()
            .filter(|row| row.enabled != 0)
            .filter_map(|row| row.bundle_name)
            .collect();

        assert_eq!(healed, [BUNDLE.min(other)], "{other}");
        assert_eq!(predicted, healed, "{other}");
    }
}

#[tokio::test]
async fn a_bundle_on_a_cluster_with_nothing_installed_counts_as_opted_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![newly_shipped_file()]))
        .await
        .unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Fresh Cluster", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap();

    assert!(
        opted_in(&state, cluster.id, BUNDLE)
            .await
            .contains(&ContentType::Mod)
    );
}

/// Package ids launch installs, picked from the same choices and overrides launch reads
async fn launch_installs(state: &LauncherState, cluster_id: i64) -> Vec<String> {
    let db = &state.services.db;
    let bundles = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let accepted: HashSet<String> = bundle_dao::list_bundle_choices(db, cluster_id)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|(name, accepted)| accepted.then_some(name))
        .collect();
    let overrides = bundle_dao::list_overrides(db, cluster_id).await.unwrap();
    wanted_bundle_files(
        bundles.iter().map(|b| &b.archive.manifest),
        &accepted,
        |bundle, package| {
            overrides
                .iter()
                .find(|o| o.bundle_name == bundle && o.package_id == package)
                .and_then(|o| OverrideType::parse(&o.override_type))
        },
    )
    .into_iter()
    .map(|file| file.kind.package_id())
    .collect()
}

#[tokio::test]
async fn a_mod_unticked_at_onboarding_keeps_the_rest_of_the_bundle_opted_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Fresh Cluster", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap();
    oneclient_core::set_bundle_package_overrides(
        cluster.id,
        &[(
            BUNDLE.to_string(),
            "newcomer".to_string(),
            OverrideType::Removed,
        )],
        &state.services.content(),
    )
    .await
    .unwrap();

    let bundles = get_bundles_with_update_status(
        cluster.id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let bundle = bundles
        .iter()
        .find(|b| b.archive.manifest.name == BUNDLE)
        .unwrap();

    assert!(
        bundle.opted_in_types.contains(&ContentType::Mod),
        "launch still installs the mods left ticked: {:?}",
        bundle.opted_in_types
    );
    assert_eq!(
        launch_installs(&state, cluster.id).await,
        [PROJECT_ID, "looks"]
    );
}

#[tokio::test]
async fn every_mod_unticked_at_onboarding_keeps_the_bundle_out_of_mods() {
    let optional_mod = BundleFile {
        enabled: false,
        path: "mods/optional.jar".to_string(),
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: "optional".to_string(),
            version_id: "v1".to_string(),
            sha1: "ffffffffffffffffffffffffffffffffffffffff".to_string(),
        },
        ..newly_shipped_file()
    };
    for extra in [None, Some(optional_mod)] {
        let state = oneclient_core::dev::ephemeral_state().await.unwrap();
        let mut files = vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ];
        files.extend(extra.clone());
        oneclient_core::dev::seed_bundle_archive(&state, manifest(files))
            .await
            .unwrap();
        let global = state.settings.read().global_game_settings.clone();
        let cluster = state
            .clusters
            .create(
                &global,
                CreateClusterOptions::new("Fresh Cluster", MC_VERSION, GameLoader::Fabric),
            )
            .await
            .unwrap();
        let unticked: Vec<_> = [PROJECT_ID, "newcomer"]
            .map(|id| (BUNDLE.to_string(), id.to_string(), OverrideType::Removed))
            .into();
        oneclient_core::set_bundle_package_overrides(
            cluster.id,
            &unticked,
            &state.services.content(),
        )
        .await
        .unwrap();

        let types = opted_in(&state, cluster.id, BUNDLE).await;
        assert!(
            !types.contains(&ContentType::Mod) && types.contains(&ContentType::ResourcePack),
            "{extra:?}: {types:?}"
        );
        assert_eq!(
            launch_installs(&state, cluster.id).await,
            ["looks"],
            "{extra:?}"
        );
    }
}

#[tokio::test]
async fn a_mod_type_not_installed_yet_ignores_the_resource_pack_already_installed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Fresh Cluster", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap();
    oneclient_core::set_bundle_package_overrides(
        cluster.id,
        &[(
            BUNDLE.to_string(),
            PROJECT_ID.to_string(),
            OverrideType::Removed,
        )],
        &state.services.content(),
    )
    .await
    .unwrap();
    track_bundle_copy(&state, cluster.id, &resource_pack_file()).await;

    let types = opted_in(&state, cluster.id, BUNDLE).await;
    assert!(
        types.contains(&ContentType::Mod),
        "launch still installs the mod left ticked: {types:?}"
    );
    assert_eq!(
        launch_installs(&state, cluster.id).await,
        ["newcomer", "looks"]
    );
}

#[tokio::test]
async fn an_installed_bundle_opted_out_of_mods_stays_out_when_a_mod_is_shipped() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    for (package_id, choice) in [
        (PROJECT_ID, OverrideType::Disabled),
        ("looks", OverrideType::Enabled),
    ] {
        bundle_dao::save_override(&state.services.db, cluster_id, BUNDLE, package_id, choice)
            .await
            .unwrap();
    }

    let types = opted_in(&state, cluster_id, BUNDLE).await;
    assert!(
        !types.contains(&ContentType::Mod) && types.contains(&ContentType::ResourcePack),
        "{types:?}"
    );
    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    assert!(
        !check
            .additions_available
            .iter()
            .any(|a| a.new_file.kind.package_id() == "newcomer")
    );
}

#[tokio::test]
async fn untracked_older_install_counts_as_opted_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    bundle_dao::clear_bundle_tracking(&state.services.db, cluster_id, HASH)
        .await
        .unwrap();

    let bundles = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        bundles
            .iter()
            .all(|b| b.opted_in_types.contains(&ContentType::Mod)),
        "a bundle the updater infers from its installed mods must not have its files hidden from the All tab"
    );
}

#[tokio::test]
async fn package_list_and_updater_infer_the_same_bundle_through_overrides() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest(BUNDLE, vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest(SHARED_BUNDLE, vec![managed_file(true)]),
    )
    .await
    .unwrap();

    let cluster_id = cluster_with_tracked_mod(&state).await;
    bundle_dao::clear_bundle_tracking(&state.services.db, cluster_id, HASH)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        SHARED_BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    assert!(
        check
            .additions_available
            .iter()
            .any(|a| a.new_file.kind.package_id() == "newcomer"),
        "the updater infers this bundle from its uniquely installed mod"
    );

    let status = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let types = &status
        .iter()
        .find(|b| b.archive.manifest.name == BUNDLE)
        .unwrap()
        .opted_in_types;
    assert!(
        types.contains(&ContentType::Mod),
        "the package list must infer the same bundle the updater does: {types:?}"
    );
}

const GITHUB_MOD_ID: &str = "github-mod";
const GITHUB_OLD_HASH: &str = "1111111111111111111111111111111111111111";

/// The catalog has moved on to a newer release than the one installed
fn github_mod_file() -> BundleFile {
    BundleFile {
        enabled: true,
        hidden: false,
        file_type: BundleFileType::Normal,
        path: "mods/github-mod.jar".to_string(),
        size: 1,
        kind: BundleFileKind::External {
            file: oneclient_content::packages::types::ExternalFile {
                name: "github-mod.jar".to_string(),
                url: "https://github.com/example/github-mod/releases/download/v2/github-mod.jar"
                    .to_string(),
                sha1: "2222222222222222222222222222222222222222".to_string(),
                size: 1,
                content_type: ContentType::Mod,
            },
            id: Some(GITHUB_MOD_ID.to_string()),
            meta: None,
        },
    }
}

async fn track_old_github_mod(state: &LauncherState, cluster_id: i64) {
    let db = &state.services.db;
    artifact_dao::insert_artifact(
        db,
        GITHUB_OLD_HASH,
        ContentType::Mod as i64,
        "artifacts/github-mod.jar",
        "github-mod.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, GITHUB_OLD_HASH, "github-mod.jar")
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(
        db,
        cluster_id,
        GITHUB_OLD_HASH,
        BUNDLE,
        GITHUB_OLD_HASH,
        GITHUB_MOD_ID,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn an_outdated_github_mod_left_on_keeps_the_bundle_taking_mods() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            github_mod_file(),
            newly_shipped_file(),
        ]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let db = &state.services.db;
    artifact_dao::update_cluster_artifact(db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(db, cluster_id, BUNDLE, PROJECT_ID, OverrideType::Disabled)
        .await
        .unwrap();
    track_old_github_mod(&state, cluster_id).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    assert!(
        check
            .additions_available
            .iter()
            .any(|a| a.new_file.kind.package_id() == "newcomer"),
        "the GitHub mod is still on even though its installed release is older than the catalog's"
    );

    let status = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let types = &status
        .iter()
        .find(|b| b.archive.manifest.name == BUNDLE)
        .unwrap()
        .opted_in_types;
    assert!(types.contains(&ContentType::Mod), "{types:?}");
}

async fn cluster_with_mods_opted_out(state: &LauncherState, disabled_under: &str) -> i64 {
    let cluster_id = cluster_with_tracked_mod(state).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        disabled_under,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        "looks",
        OverrideType::Enabled,
    )
    .await
    .unwrap();
    cluster_id
}

async fn added_ids(state: &LauncherState, cluster_id: i64) -> Vec<String> {
    check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap()
    .additions_available
    .iter()
    .map(|a| a.new_file.kind.package_id())
    .collect()
}

#[tokio::test]
async fn a_disable_filed_under_another_bundle_still_opts_the_mods_out() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_mods_opted_out(&state, "Old Bundle").await;

    let added = added_ids(&state, cluster_id).await;
    assert!(
        !added.iter().any(|id| id == "newcomer"),
        "the user switched sodium off while it was filed under another bundle: {added:?}"
    );
}

#[tokio::test]
async fn the_catalog_dropping_every_switched_off_mod_keeps_the_opt_out() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), resource_pack_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_mods_opted_out(&state, BUNDLE).await;
    added_ids(&state, cluster_id).await;

    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![newly_shipped_file(), resource_pack_file()]),
    )
    .await
    .unwrap();

    let added = added_ids(&state, cluster_id).await;
    assert!(
        !added.iter().any(|id| id == "newcomer"),
        "mods stay opted out after the catalog replaces them: {added:?}"
    );
    let status = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let types = &status
        .iter()
        .find(|b| b.archive.manifest.name == BUNDLE)
        .unwrap()
        .opted_in_types;
    assert!(
        !types.contains(&ContentType::Mod),
        "the package list must remember the opt-out too: {types:?}"
    );

    set_bundle_package_enabled(
        cluster_id,
        BUNDLE,
        "looks",
        true,
        true,
        &state.services.content(),
    )
    .await
    .unwrap();
    let added = added_ids(&state, cluster_id).await;
    assert!(
        !added.iter().any(|id| id == "newcomer"),
        "switching a resource pack on must not opt the mods back in: {added:?}"
    );

    set_bundle_package_enabled(
        cluster_id,
        BUNDLE,
        "newcomer",
        true,
        true,
        &state.services.content(),
    )
    .await
    .unwrap();
    let added = added_ids(&state, cluster_id).await;
    assert!(
        added.iter().any(|id| id == "newcomer"),
        "switching a mod back on opts the mods back in: {added:?}"
    );
}

#[tokio::test]
async fn switching_a_new_mod_on_beside_switched_off_ones_installs_it() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![
            managed_file(true),
            newly_shipped_file(),
            resource_pack_file(),
        ]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_mods_opted_out(&state, BUNDLE).await;
    added_ids(&state, cluster_id).await;

    set_bundle_package_enabled(
        cluster_id,
        BUNDLE,
        "newcomer",
        true,
        true,
        &state.services.content(),
    )
    .await
    .unwrap();
    let added = added_ids(&state, cluster_id).await;
    assert!(
        added.iter().any(|id| id == "newcomer"),
        "sodium staying off must not swallow the user switching newcomer on: {added:?}"
    );
}

#[tokio::test]
async fn the_package_list_does_not_save_the_opt_out() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), resource_pack_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_mods_opted_out(&state, BUNDLE).await;

    let status = get_bundles_with_update_status(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    let types = &status
        .iter()
        .find(|b| b.archive.manifest.name == BUNDLE)
        .unwrap()
        .opted_in_types;
    assert!(!types.contains(&ContentType::Mod), "{types:?}");
    assert!(
        bundle_dao::list_type_opt_outs(&state.services.db, cluster_id)
            .await
            .unwrap()
            .is_empty(),
        "only the updater saves the opt-out"
    );

    added_ids(&state, cluster_id).await;
    assert!(
        !bundle_dao::list_type_opt_outs(&state.services.db, cluster_id)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn seed_opt_in_bundle(state: &LauncherState, name: &str) {
    let mut m = named_manifest(name, vec![managed_file(true)]);
    m.enabled = false;
    seed_bundle_with_pack(state, m).await;
}

async fn seed_bundle_with_pack(state: &LauncherState, m: BundleManifest) {
    let name = &m.name.clone();
    oneclient_core::dev::seed_bundle_archive(state, m)
        .await
        .unwrap();

    let dir = oneclient_common::paths::data_dir().unwrap().join("bundles");
    std::fs::create_dir_all(&dir).unwrap();
    let mut empty_zip = b"PK\x05\x06".to_vec();
    empty_zip.extend([0u8; 18]);
    std::fs::write(dir.join(format!("{name}.mrpack")), empty_zip).unwrap();
}

#[tokio::test]
async fn taking_a_bundle_at_the_prompt_records_the_choice() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, "Opt In").await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    let pending = || async {
        oneclient_content::bundles::pending_bundle_choices(cluster_id, state.bundles.as_ref(), &ctx)
            .await
            .unwrap()
            .into_iter()
            .map(|archive| archive.manifest.name)
            .collect::<Vec<_>>()
    };

    assert_eq!(pending().await, ["Opt In".to_string()]);

    oneclient_content::bundles::set_bundle_choices(
        cluster_id,
        &[("Opt In".to_string(), false)],
        &ctx,
    )
    .await
    .unwrap();
    assert!(pending().await.is_empty());
}

#[tokio::test]
async fn turning_a_bundle_down_removes_what_it_installed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, BUNDLE).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    oneclient_content::bundles::set_bundle_choices(cluster_id, &[(BUNDLE.to_string(), true)], &ctx)
        .await
        .unwrap();
    let tracked = bundle_dao::list_bundle_tracked(&state.services.db, cluster_id)
        .await
        .unwrap();
    assert_eq!(tracked.len(), 1, "taking the bundle keeps its mods");
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    oneclient_content::bundles::set_bundle_choices(
        cluster_id,
        &[(BUNDLE.to_string(), false)],
        &ctx,
    )
    .await
    .unwrap();
    let tracked = bundle_dao::list_bundle_tracked(&state.services.db, cluster_id)
        .await
        .unwrap();
    assert!(tracked.is_empty());
    let overrides = bundle_dao::list_overrides(&state.services.db, cluster_id)
        .await
        .unwrap();
    assert_eq!(overrides.len(), 1, "a mod the user switched off stays off");
}

#[tokio::test]
async fn skyblock_nobody_asked_for_is_taken_out_of_an_old_26_3_cluster_once() {
    const SKYBLOCK: &str = "Test [SkyBlock]";
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let mut m = named_manifest(SKYBLOCK, vec![managed_file(true)]);
    m.enabled = false;
    m.category = "SkyBlock".to_string();
    m.mc_version = "26.3".to_string();
    seed_bundle_with_pack(&state, m).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    let track = || {
        bundle_dao::track_bundle_artifact(db, cluster_id, HASH, SKYBLOCK, VERSION_ID, PROJECT_ID)
    };
    let apply = || {
        oneclient_content::bundles::apply_bundle_updates(
            cluster_id,
            state.bundles.as_ref(),
            &ctx,
            None,
        )
    };
    track().await.unwrap();
    bundle_dao::save_bundle_choices(db, cluster_id, &[(SKYBLOCK.to_string(), true)])
        .await
        .unwrap();

    sqlx::query("UPDATE clusters SET mc_version = '26.3' WHERE id = ?")
        .bind(cluster_id)
        .execute(db)
        .await
        .unwrap();
    apply().await.unwrap();
    assert_eq!(
        bundle_dao::list_bundle_tracked(db, cluster_id)
            .await
            .unwrap()
            .len(),
        1,
        "a cluster made after bundles started asking is left alone"
    );

    sqlx::query("DELETE FROM applied_migrations")
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE clusters SET created_at = '2020-01-01T00:00:00+00:00' WHERE id = ?")
        .bind(cluster_id)
        .execute(db)
        .await
        .unwrap();
    apply().await.unwrap();
    assert!(
        bundle_dao::list_bundle_tracked(db, cluster_id)
            .await
            .unwrap()
            .is_empty()
    );

    artifact_dao::insert_artifact(
        db,
        HASH,
        ContentType::Mod as i64,
        "artifacts/sodium.jar",
        "sodium.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, HASH, "sodium.jar")
        .await
        .unwrap();
    track().await.unwrap();
    apply().await.unwrap();
    assert_eq!(
        bundle_dao::list_bundle_tracked(db, cluster_id)
            .await
            .unwrap()
            .len(),
        1,
        "taking SkyBlock again later is not undone"
    );
}

#[tokio::test]
async fn an_opt_in_bundle_switched_off_by_accident_is_repaired_at_install() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, BUNDLE).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();

    install_cluster_bundles(
        cluster_id,
        state.bundles.as_ref(),
        None,
        &state.services.content(),
        None,
    )
    .await
    .unwrap();

    let tracked = bundle_dao::list_bundle_tracked(&state.services.db, cluster_id)
        .await
        .unwrap();
    assert!(
        tracked.iter().all(|row| row.enabled != 0),
        "nothing recorded the disable so the install should undo it"
    );
}

async fn cluster_mod_enabled(state: &LauncherState, cluster_id: i64) -> bool {
    artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, HASH)
        .await
        .unwrap()
        .unwrap()
        .enabled
        != 0
}

async fn heal(state: &LauncherState, cluster_id: i64) {
    let ctx = state.services.content();
    let archives = state
        .bundles
        .archives_for(&ctx, MC_VERSION, GameLoader::Fabric)
        .await
        .unwrap();
    oneclient_content::bundles::heal_bundle_activity(cluster_id, &archives, &ctx)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_mod_left_out_of_a_running_search_is_not_switched_back_on() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, BUNDLE).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;

    artifact_dao::update_cluster_artifact(db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bisect_dao::start(
        db,
        cluster_id,
        &[("other".to_string(), "Other".to_string())],
        "{}",
    )
    .await
    .unwrap();

    heal(&state, cluster_id).await;

    assert!(
        !cluster_mod_enabled(&state, cluster_id).await,
        "turning it on would add a mod the search never tested"
    );
}

#[tokio::test]
async fn a_mod_held_from_a_declined_bundle_stays_off_once_the_user_switches_it_off() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, BUNDLE).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;

    artifact_dao::update_cluster_artifact(db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(db, cluster_id, BUNDLE, PROJECT_ID, OverrideType::Disabled)
        .await
        .unwrap();

    for _ in 0..2 {
        oneclient_content::bundles::apply_bundle_updates(
            cluster_id,
            state.bundles.as_ref(),
            &state.services.content(),
            None,
        )
        .await
        .unwrap();
        assert!(
            !cluster_mod_enabled(&state, cluster_id).await,
            "the launch must not switch the mod back on"
        );
    }

    let overrides = bundle_dao::list_overrides(db, cluster_id).await.unwrap();
    assert_eq!(overrides.len(), 1, "the user's choice is kept");
}

#[tokio::test]
async fn a_removal_filed_by_declining_a_bundle_does_not_hold_a_held_mod_off() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, BUNDLE).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;

    artifact_dao::update_cluster_artifact(db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(db, cluster_id, BUNDLE, PROJECT_ID, OverrideType::Removed)
        .await
        .unwrap();

    heal(&state, cluster_id).await;

    assert!(
        cluster_mod_enabled(&state, cluster_id).await,
        "declining the bundle is not a choice about a mod the user holds"
    );
}

#[tokio::test]
async fn a_disable_left_on_a_mod_that_came_back_on_is_cleared_once() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, BUNDLE).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;

    bundle_dao::save_override(db, cluster_id, BUNDLE, PROJECT_ID, OverrideType::Disabled)
        .await
        .unwrap();

    heal(&state, cluster_id).await;
    assert!(
        cluster_mod_enabled(&state, cluster_id).await,
        "the mod stays on the way the user last saw it"
    );
    assert!(
        bundle_dao::list_overrides(db, cluster_id)
            .await
            .unwrap()
            .is_empty(),
        "the leftover choice is cleared so a later update cannot switch it off"
    );

    artifact_dao::update_cluster_artifact(db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(db, cluster_id, BUNDLE, PROJECT_ID, OverrideType::Disabled)
        .await
        .unwrap();

    heal(&state, cluster_id).await;
    assert!(
        !cluster_mod_enabled(&state, cluster_id).await,
        "a choice made after the cleanup is honoured"
    );
    assert_eq!(
        bundle_dao::list_overrides(db, cluster_id)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn an_opt_in_bundle_counts_as_taken_only_on_a_recorded_choice() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, "Opt In").await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    let taken = || async {
        let archives = state
            .bundles
            .archives_for(&ctx, MC_VERSION, GameLoader::Fabric)
            .await
            .unwrap();
        oneclient_content::bundles::taken_bundle_names(cluster_id, &archives, &ctx)
            .await
            .unwrap()
    };

    assert!(!taken().await.contains("Opt In"));

    oneclient_content::bundles::set_bundle_choices(
        cluster_id,
        &[("Opt In".to_string(), true)],
        &ctx,
    )
    .await
    .unwrap();
    assert!(taken().await.contains("Opt In"));
}

#[tokio::test]
async fn holding_one_mod_of_an_opt_in_bundle_does_not_bring_the_rest() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut m = named_manifest("Opt In", vec![managed_file(true), fabric_api_file()]);
    m.enabled = false;
    seed_bundle_with_pack(&state, m).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.additions_available.is_empty(),
        "an opt-in bundle nobody took should add nothing"
    );
}

/// Offline, or any other failed download, must leave the cluster exactly as it
/// was so it still launches: applying the removal while the new mod is missing
/// is the half-updated set that stops a game loading
#[tokio::test]
async fn a_failed_download_applies_nothing() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut unreachable = github_mod_file();
    if let BundleFileKind::External { file, .. } = &mut unreachable.kind {
        file.url = "unsupported://example.invalid/github-mod.jar".to_string();
    }
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![unreachable]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert_eq!(check.removals_available.len(), 1);
    assert_eq!(check.additions_available.len(), 1);

    let result = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
        None,
    )
    .await
    .unwrap();

    assert!(
        result.stopped_early,
        "an unfinished batch must not count as settled"
    );
    assert_eq!(
        result.failures().count(),
        0,
        "nothing was applied so there is nothing to block a launch over"
    );
    assert_eq!(result.downloads_failed.len(), 1);
    assert!(result.removals_applied.is_empty());
    assert!(
        artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, HASH)
            .await
            .unwrap()
            .is_some(),
        "the mod due for removal stays until the whole batch can be applied"
    );
}

#[tokio::test]
async fn updates_for_the_last_played_instance_download_before_launch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 199) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let (url, connections) = serve_jar(body, None).await;

    let served = github_mod_served(&url, &sha1, 64 * 1024);
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![served]))
        .await
        .unwrap();
    clusters_numbered_from(&state, 11000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;

    oneclient_core::game::prefetch_bundle_updates_for_last_played(&state).await;
    assert_eq!(
        connections.load(Ordering::SeqCst),
        0,
        "an instance that was never played is not downloaded ahead"
    );

    cluster_dao::touch_last_played(&state.services.db, cluster_id)
        .await
        .unwrap();
    oneclient_core::game::prefetch_bundle_updates_for_last_played(&state).await;
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert!(
        !linked(&state, cluster_id, &sha1).await,
        "downloading ahead must not change the instance"
    );

    let result = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
        None,
    )
    .await
    .unwrap();
    assert!(!result.stopped_early, "{:?}", result.downloads_failed);
    assert!(linked(&state, cluster_id, &sha1).await);
    assert_eq!(
        connections.load(Ordering::SeqCst),
        1,
        "the launch uses the file already downloaded"
    );
}

async fn cache_lithium(state: &LauncherState, version_id: &str, published_at: &str) -> String {
    cache_lithium_as(state, ContentType::Mod, version_id, published_at).await
}

async fn cache_lithium_as(
    state: &LauncherState,
    content_type: ContentType,
    version_id: &str,
    published_at: &str,
) -> String {
    use oneclient_content::packages::store::{cache_file_path, relative_cache_path};

    // The tests run together and share one cache folder
    static COPIES: AtomicUsize = AtomicUsize::new(0);
    let copy = COPIES.fetch_add(1, Ordering::SeqCst);
    let file_name = format!("lithium-{version_id}-{copy}.jar");
    let path = cache_file_path(
        content_type,
        ProviderId::Modrinth,
        "lithium",
        version_id,
        &file_name,
    )
    .unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &file_name).unwrap();
    let hash = polyio::sha1_bytes(file_name.as_bytes());

    artifact_dao::insert_artifact(
        &state.services.db,
        &hash,
        content_type as i64,
        &relative_cache_path(&path).unwrap(),
        &file_name,
        Some(file_name.len() as i64),
    )
    .await
    .unwrap();
    artifact_dao::upsert_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        "lithium",
        version_id,
        &hash,
        "Lithium",
        version_id,
        Some(published_at),
        "[]",
        "[]",
    )
    .await
    .unwrap();
    hash
}

fn lithium_file(version_id: &str, sha1: &str) -> BundleFile {
    let mut file = managed_file(true);
    file.path = "mods/lithium.jar".to_string();
    file.kind = BundleFileKind::Managed {
        provider: ProviderId::Modrinth,
        project_id: "lithium".to_string(),
        version_id: version_id.to_string(),
        sha1: sha1.to_string(),
    };
    file
}

async fn link_lithium(state: &LauncherState, cluster_id: i64, hash: &str) {
    artifact_dao::link_cluster_artifact(&state.services.db, cluster_id, hash, "lithium.jar")
        .await
        .unwrap();
}

async fn enabled_link(state: &LauncherState, cluster_id: i64, hash: &str) -> Option<bool> {
    artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, hash)
        .await
        .unwrap()
        .map(|link| link.enabled != 0)
}

async fn apply_and_install(state: &LauncherState, cluster_id: i64) {
    let ctx = state.services.content();
    oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
        None,
    )
    .await
    .unwrap();
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn replacing_a_shared_pack_switches_the_old_one_off_everywhere() {
    assert_eq!(replace_shared_pack(13000, false).await, Some(false));
}

#[tokio::test]
async fn a_modpack_leaves_the_packs_of_other_instances_alone() {
    assert_eq!(replace_shared_pack(19000, true).await, Some(true));
}

#[tokio::test]
async fn updating_a_switched_off_bundle_mod_keeps_the_users_own_version() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mine = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let shipped = cache_lithium(&state, "shippedlithium", "2022-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let file = lithium_file("newlithium", &new);
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), file])).await;
    clusters_numbered_from(&state, 21000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;
    link_lithium(&state, cluster_id, &mine).await;
    link_lithium(&state, cluster_id, &shipped).await;
    bundle_dao::track_bundle_artifact(
        db,
        cluster_id,
        &shipped,
        BUNDLE,
        "shippedlithium",
        "lithium",
    )
    .await
    .unwrap();
    artifact_dao::update_cluster_artifact(db, cluster_id, &shipped, "lithium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(db, cluster_id, BUNDLE, "lithium", OverrideType::Disabled)
        .await
        .unwrap();

    apply_and_install(&state, cluster_id).await;

    assert_eq!(enabled_link(&state, cluster_id, &mine).await, Some(true));
    assert_eq!(enabled_link(&state, cluster_id, &new).await, Some(false));
    assert_eq!(enabled_link(&state, cluster_id, &shipped).await, None);
}

#[tokio::test]
async fn adding_an_older_pack_leaves_a_newer_one_on_in_other_instances() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let shader = ContentType::Shader;
    let shipped = cache_lithium_as(&state, shader, "oldshader", "2020-01-01T00:00:00Z").await;
    let newer = cache_lithium_as(&state, shader, "newshader", "2024-01-01T00:00:00Z").await;
    let mut file = lithium_file("oldshader", &shipped);
    file.path = "shaderpacks/lithium.zip".to_string();
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), file])).await;
    clusters_numbered_from(&state, 22000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let global = state.settings.read().global_game_settings.clone();
    let sibling = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Sibling", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap()
        .id;
    let db = &state.services.db;
    link_lithium(&state, cluster_id, &newer).await;
    artifact_dao::update_cluster_artifact(db, cluster_id, &newer, "lithium.jar", 0)
        .await
        .unwrap();
    link_lithium(&state, sibling, &newer).await;

    apply_and_install(&state, cluster_id).await;

    assert_eq!(enabled_link(&state, sibling, &newer).await, Some(true));
}

#[tokio::test]
async fn an_outdated_copy_still_counts_as_the_same_file_listed_by_link() {
    replace_a_copy_also_listed_by_link(23000, false).await;
    replace_a_copy_also_listed_by_link(24000, true).await;
}

async fn replace_a_copy_also_listed_by_link(first_cluster: i64, at_launch: bool) {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let by_link = github_mod_served("http://127.0.0.1:9/lithium.jar", &old, 1);
    let files = vec![
        managed_file(true),
        by_link,
        lithium_file("newlithium", &new),
    ];
    seed_bundle_with_pack(&state, manifest(files)).await;
    clusters_numbered_from(&state, first_cluster).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &old).await;

    let ctx = state.services.content();
    if at_launch {
        apply_and_install(&state, cluster_id).await;
    } else {
        install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
            .await
            .unwrap();
    }

    assert_eq!(enabled_link(&state, cluster_id, &new).await, Some(true));
    assert_eq!(enabled_link(&state, cluster_id, &old).await, None);
}

#[tokio::test]
async fn a_file_the_user_already_has_joins_the_bundle_that_lists_it_by_link() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mine = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let by_link = github_mod_served("http://127.0.0.1:9/lithium.jar", &mine, 1);
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), by_link])).await;
    clusters_numbered_from(&state, 25000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &mine).await;

    let ctx = state.services.content();
    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();

    assert_eq!(check.additions_available.len(), 1);
}

#[tokio::test]
async fn every_older_copy_the_user_has_is_replaced() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let oldest = cache_lithium(&state, "oldestlithium", "2019-01-01T00:00:00Z").await;
    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let file = lithium_file("newlithium", &new);
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), file])).await;
    clusters_numbered_from(&state, 26000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &oldest).await;
    link_lithium(&state, cluster_id, &old).await;

    apply_and_install(&state, cluster_id).await;

    assert_eq!(enabled_link(&state, cluster_id, &new).await, Some(true));
    assert_eq!(enabled_link(&state, cluster_id, &oldest).await, None);
    assert_eq!(enabled_link(&state, cluster_id, &old).await, None);
}

#[tokio::test]
async fn a_file_listed_by_link_is_offered_when_its_replacement_is_not() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let by_link = github_mod_served("http://127.0.0.1:9/lithium.jar", &old, 1);
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), by_link])).await;
    let mut hidden = lithium_file("newlithium", &new);
    hidden.hidden = true;
    seed_bundle_with_pack(&state, named_manifest("Unfollowed Bundle", vec![hidden])).await;
    clusters_numbered_from(&state, 27000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &old).await;

    let ctx = state.services.content();
    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();

    let [addition] = check.additions_available.as_slice() else {
        panic!("{:?}", check.additions_available);
    };
    assert!(matches!(
        addition.new_file.kind,
        BundleFileKind::External { .. }
    ));
}

#[tokio::test]
async fn a_replacement_enabled_in_its_bundle_stays_on_when_another_disables_it() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let file = lithium_file("newlithium", &new);
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), file])).await;
    clusters_numbered_from(&state, 20000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &old).await;
    for (bundle, choice) in [
        (BUNDLE, OverrideType::Enabled),
        ("Other Bundle", OverrideType::Disabled),
    ] {
        bundle_dao::save_override(&state.services.db, cluster_id, bundle, "lithium", choice)
            .await
            .unwrap();
    }

    apply_and_install(&state, cluster_id).await;

    assert_eq!(enabled_link(&state, cluster_id, &new).await, Some(true));
    assert_eq!(enabled_link(&state, cluster_id, &old).await, None);
}

async fn replace_shared_pack(first_cluster: i64, modpack: bool) -> Option<bool> {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let shader = ContentType::Shader;
    let old = cache_lithium_as(&state, shader, "oldshader", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium_as(&state, shader, "newshader", "2024-01-01T00:00:00Z").await;
    let mut file = lithium_file("newshader", &new);
    file.path = "shaderpacks/lithium.zip".to_string();
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), file.clone()])).await;
    clusters_numbered_from(&state, first_cluster).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let global = state.settings.read().global_game_settings.clone();
    let sibling = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Sibling", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap()
        .id;
    link_lithium(&state, cluster_id, &old).await;
    link_lithium(&state, sibling, &old).await;

    if modpack {
        oneclient_content::bundles::install_package_from_bundle(
            &file,
            cluster_id,
            oneclient_content::modpacks::MODPACK_BUNDLE_NAME,
            true,
            oneclient_content::packages::store::OldVersions::Drop,
            None,
            None,
            &state.services.content(),
        )
        .await
        .unwrap();
    } else {
        apply_and_install(&state, cluster_id).await;
    }

    assert_eq!(enabled_link(&state, cluster_id, &new).await, Some(true));
    assert_eq!(enabled_link(&state, cluster_id, &old).await, None);
    enabled_link(&state, sibling, &old).await
}

#[tokio::test]
async fn an_outdated_copy_still_shows_which_bundle_the_cluster_follows() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 191) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let (url, connections) = serve_jar(body, None).await;
    let files = vec![
        lithium_file("newlithium", &new),
        managed_file(true),
        github_mod_served(&url, &sha1, 64 * 1024),
    ];
    seed_bundle_with_pack(&state, manifest(files)).await;
    clusters_numbered_from(&state, 16000).await;
    let global = state.settings.read().global_game_settings.clone();
    let cluster_id = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Untracked", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap()
        .id;
    link_lithium(&state, cluster_id, &old).await;

    let ctx = state.services.content();
    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert_eq!(check.additions_available.len(), 3);

    oneclient_content::bundles::prefetch_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert_eq!(enabled_link(&state, cluster_id, &old).await, Some(true));
}

#[tokio::test]
async fn installing_an_unchosen_bundle_replaces_the_users_older_copy() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let mut opt_in = manifest(vec![lithium_file("newlithium", &new)]);
    opt_in.enabled = false;
    seed_bundle_with_pack(&state, opt_in).await;
    clusters_numbered_from(&state, 17000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &old).await;

    let ctx = state.services.content();
    oneclient_content::bundles::install_bundle(
        cluster_id,
        BUNDLE,
        true,
        state.bundles.as_ref(),
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(enabled_link(&state, cluster_id, &new).await, Some(true));
    assert_eq!(enabled_link(&state, cluster_id, &old).await, None);
}

#[tokio::test]
async fn the_users_copy_stays_when_they_switched_the_newer_one_off() {
    keeps_the_older_copy_on(14000, None).await;
}

#[tokio::test]
async fn a_switched_off_release_counts_whichever_of_its_files_the_bundle_names() {
    keeps_the_older_copy_on(18000, Some(&"ab".repeat(20))).await;
}

async fn keeps_the_older_copy_on(first_cluster: i64, shipped_sha1: Option<&str>) {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let file = lithium_file("newlithium", shipped_sha1.unwrap_or(&new));
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), file])).await;
    clusters_numbered_from(&state, first_cluster).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &old).await;
    link_lithium(&state, cluster_id, &new).await;
    artifact_dao::update_cluster_artifact(&state.services.db, cluster_id, &new, "lithium.jar", 0)
        .await
        .unwrap();

    apply_and_install(&state, cluster_id).await;

    assert_eq!(enabled_link(&state, cluster_id, &old).await, Some(true));
}

#[tokio::test]
async fn an_older_version_in_another_bundle_never_replaces_the_users_copy() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let oldest = cache_lithium(&state, "oldestlithium", "2019-01-01T00:00:00Z").await;
    let mine = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let newest = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let older = lithium_file("oldestlithium", &oldest);
    let newer = lithium_file("newlithium", &newest);
    seed_bundle_with_pack(&state, manifest(vec![managed_file(true), older])).await;
    seed_bundle_with_pack(
        &state,
        named_manifest(SHARED_BUNDLE, vec![managed_file(true), newer]),
    )
    .await;
    clusters_numbered_from(&state, 15000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    link_lithium(&state, cluster_id, &mine).await;

    apply_and_install(&state, cluster_id).await;

    assert_eq!(enabled_link(&state, cluster_id, &oldest).await, None);
    assert_eq!(enabled_link(&state, cluster_id, &newest).await, Some(true));
    assert_eq!(enabled_link(&state, cluster_id, &mine).await, None);
}

#[tokio::test]
async fn the_users_older_copy_stays_on_until_its_replacement_is_linked() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 197) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let (url, _) = serve_jar(body, Some(std::time::Duration::from_millis(1500))).await;

    let old = cache_lithium(&state, "oldlithium", "2020-01-01T00:00:00Z").await;
    let new = cache_lithium(&state, "newlithium", "2024-01-01T00:00:00Z").await;
    let lithium = lithium_file("newlithium", &new);
    seed_bundle_with_pack(
        &state,
        manifest(vec![
            managed_file(true),
            lithium,
            github_mod_served(&url, &sha1, 64 * 1024),
        ]),
    )
    .await;
    clusters_numbered_from(&state, 12000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::link_cluster_artifact(&state.services.db, cluster_id, &old, "lithium.jar")
        .await
        .unwrap();
    let ctx = state.services.content();
    let soon = || Some(std::time::Instant::now() + std::time::Duration::from_millis(300));

    let late = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
        soon(),
    )
    .await
    .unwrap();
    assert!(late.timed_out);
    let pending = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert_eq!(pending.additions_available.len(), 2);
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, soon())
        .await
        .unwrap();
    let kept = artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, &old)
        .await
        .unwrap()
        .expect("the user's copy is still installed");
    assert_eq!(kept.enabled, 1, "nothing replaced it yet");
    assert!(!linked(&state, cluster_id, &new).await);

    let applied = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
        None,
    )
    .await
    .unwrap();
    assert!(applied.settled(), "{applied:?}");
    let replacement = artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, &new)
        .await
        .unwrap()
        .expect("the bundle's version is installed");
    assert_eq!(replacement.enabled, 1);
    assert!(!linked(&state, cluster_id, &old).await);
}

#[tokio::test]
async fn the_deadline_bounds_downloads_already_running() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 251) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let (url, connections) = serve_jar(body, Some(std::time::Duration::from_millis(1500))).await;

    let stalled = github_mod_served(&url, &sha1, 64 * 1024);
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![stalled]))
        .await
        .unwrap();
    clusters_numbered_from(&state, 7000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    for _ in 0..2 {
        let started = std::time::Instant::now();
        let result = oneclient_content::bundles::apply_bundle_updates(
            cluster_id,
            state.bundles.as_ref(),
            &ctx,
            Some(started + std::time::Duration::from_millis(300)),
        )
        .await
        .unwrap();

        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "took {:?}",
            started.elapsed()
        );
        assert!(result.stopped_early);
        assert_eq!(result.downloads_failed.len(), 1);
        assert!(result.downloads_failed[0].contains("ran out of time"));
        assert!(result.timed_out);
    }

    let result = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
        None,
    )
    .await
    .unwrap();
    assert!(
        result.downloads_failed.is_empty(),
        "{:?}",
        result.downloads_failed
    );
    assert_eq!(
        connections.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "later launches join the download already running"
    );
    assert!(
        artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, &sha1)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn downloads_left_running_still_count_against_the_limit() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let served = Arc::new(AtomicUsize::new(0));
    let mut files = Vec::new();
    for i in 0..12u8 {
        let body: Vec<u8> = (0..4096).map(|b| (b as u8) ^ i).collect();
        let sha1 = polyio::sha1_bytes(&body);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mod-{i}.jar", listener.local_addr().unwrap());
        let (in_flight, most, served) = (in_flight.clone(), most.clone(), served.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (body, in_flight, most, served) = (
                    body.clone(),
                    in_flight.clone(),
                    most.clone(),
                    served.clone(),
                );
                tokio::spawn(async move {
                    let mut request = [0u8; 1024];
                    let _ = stream.read(&mut request).await;
                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                    let _ = stream.write_all(head.as_bytes()).await;
                    let (first, rest) = body.split_at(body.len() / 2);
                    let _ = stream.write_all(first).await;
                    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                    let _ = stream.write_all(rest).await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    served.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        let mut file = github_mod_served(&url, &sha1, 4096);
        file.path = format!("mods/mod-{i}.jar");
        if let BundleFileKind::External { file: ext, id, .. } = &mut file.kind {
            ext.name = format!("mod-{i}.jar");
            *id = Some(format!("mod-{i}"));
        }
        files.push(file);
    }
    let later = files.split_off(6);
    clusters_numbered_from(&state, 8000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    for (shipped, deadline) in [
        (files, Some(std::time::Duration::from_millis(300))),
        (later, None),
    ] {
        oneclient_core::dev::seed_bundle_archive(&state, manifest(shipped))
            .await
            .unwrap();
        oneclient_content::bundles::apply_bundle_updates(
            cluster_id,
            state.bundles.as_ref(),
            &ctx,
            deadline.map(|budget| std::time::Instant::now() + budget),
        )
        .await
        .unwrap();
    }
    let started = std::time::Instant::now();
    while served.load(Ordering::SeqCst) < 12
        && started.elapsed() < std::time::Duration::from_secs(10)
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    assert_eq!(served.load(Ordering::SeqCst), 12);
    assert!(
        most.load(Ordering::SeqCst) <= 6,
        "{} downloads ran at once",
        most.load(Ordering::SeqCst)
    );
}

async fn clusters_numbered_from(state: &LauncherState, first: i64) {
    sqlx::query("INSERT INTO sqlite_sequence (name, seq) VALUES ('clusters', ?)")
        .bind(first - 1)
        .execute(&state.services.db)
        .await
        .unwrap();
}

async fn serve_jar(
    body: Vec<u8>,
    stall: Option<std::time::Duration>,
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn({
        let connections = connections.clone();
        async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                connections.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let body = body.clone();
                tokio::spawn(async move {
                    let mut request = [0u8; 1024];
                    let _ = stream.read(&mut request).await;
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                    let _ = stream.write_all(head.as_bytes()).await;
                    let (first, rest) = body.split_at(body.len() / 2);
                    let _ = stream.write_all(first).await;
                    if let Some(stall) = stall {
                        tokio::time::sleep(stall).await;
                    }
                    let _ = stream.write_all(rest).await;
                });
            }
        }
    });
    (format!("http://{addr}/github-mod.jar"), connections)
}

fn github_mod_served(url: &str, sha1: &str, size: u64) -> BundleFile {
    let mut file = github_mod_file();
    file.size = size;
    if let BundleFileKind::External { file: ext, .. } = &mut file.kind {
        ext.url = url.to_string();
        ext.sha1 = sha1.to_string();
        ext.size = size;
    }
    file
}

async fn linked(state: &LauncherState, cluster_id: i64, hash: &str) -> bool {
    artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, hash)
        .await
        .unwrap()
        .is_some()
}

#[tokio::test]
async fn launch_does_not_reinstall_a_mod_deleted_while_another_bundle_ships_it() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 233) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, None).await;
    for name in [BUNDLE, SHARED_BUNDLE] {
        seed_bundle_with_pack(
            &state,
            named_manifest(name, vec![github_mod_served(&url, &sha1, size)]),
        )
        .await;
    }
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    assert!(linked(&state, cluster_id, &sha1).await);

    on_user_remove_artifact(cluster_id, &sha1, &ctx)
        .await
        .unwrap();
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();

    assert!(!linked(&state, cluster_id, &sha1).await);
}

#[tokio::test]
async fn launch_install_stops_waiting_at_the_deadline() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 239) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, connections) = serve_jar(body, Some(std::time::Duration::from_millis(1500))).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let fresh = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    let started = std::time::Instant::now();
    let deadline = Some(started + std::time::Duration::from_millis(300));
    install_cluster_bundles(fresh, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "took {:?}",
        started.elapsed()
    );
    assert!(!linked(&state, fresh, &sha1).await);

    install_cluster_bundles(fresh, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();

    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(linked(&state, fresh, &sha1).await);
}

#[tokio::test]
async fn launch_install_starts_every_bundle_download_before_the_deadline_cuts_the_wait() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let stall = Some(std::time::Duration::from_millis(1500));
    let mut servers = Vec::new();
    for (name, modulo) in [("Bundle A", 233u32), ("Bundle B", 241)] {
        let body: Vec<u8> = (0..64 * 1024).map(|i| (i % modulo) as u8).collect();
        let sha1 = polyio::sha1_bytes(&body);
        let size = body.len() as u64;
        let (url, connections) = serve_jar(body, stall).await;
        let mut file = github_mod_served(&url, &sha1, size);
        file.path = format!("mods/{name}.jar");
        if let BundleFileKind::External { file: ext, id, .. } = &mut file.kind {
            ext.name = format!("{name}.jar");
            *id = Some(format!("{GITHUB_MOD_ID}-{modulo}"));
        }
        seed_bundle_with_pack(&state, named_manifest(name, vec![file])).await;
        servers.push(connections);
    }
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    let started = std::time::Instant::now();
    let deadline = Some(started + std::time::Duration::from_millis(300));
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "took {:?}",
        started.elapsed()
    );

    let requested = || servers.iter().all(|c| c.load(Ordering::SeqCst) == 1);
    let wait_until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !requested() && std::time::Instant::now() < wait_until {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        requested(),
        "a bundle reached after the deadline must still start its download"
    );
}

#[tokio::test]
async fn first_launch_install_waits_past_the_deadline() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 193) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, connections) = serve_jar(body, Some(std::time::Duration::from_millis(1000))).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let global = state.settings.read().global_game_settings.clone();
    let untouched = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Untouched", MC_VERSION, GameLoader::Fabric),
        )
        .await
        .unwrap()
        .id;
    let ctx = state.services.content();

    let deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(300));
    install_cluster_bundles(untouched, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert!(
        linked(&state, untouched, &sha1).await,
        "an instance with no bundle content yet must not launch without it"
    );
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn launch_install_waits_when_only_switched_off_bundle_content_is_tracked() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 181) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, Some(std::time::Duration::from_millis(1000))).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    oneclient_content::bundles::set_artifact_enabled_to(cluster_id, HASH, false, &ctx)
        .await
        .unwrap();

    let deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(300));
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert!(
        linked(&state, cluster_id, &sha1).await,
        "nothing live means the launch would start an empty mods folder"
    );
    assert!(
        !bundle_content_missing(cluster_id, state.bundles.as_ref(), &ctx)
            .await
            .unwrap()
            .blocks_launch
    );
}

async fn untouched_cluster(state: &LauncherState) -> i64 {
    named_cluster(state, "Untouched", ClusterKind::OneClient).await
}

async fn named_cluster(state: &LauncherState, name: &str, kind: ClusterKind) -> i64 {
    let global = state.settings.read().global_game_settings.clone();
    state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, MC_VERSION, GameLoader::Fabric).kind(kind),
        )
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn a_first_install_that_downloads_nothing_leaves_bundle_content_missing() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 151) as u8).collect();
    let wrong_sha1 = polyio::sha1_bytes(b"cut off mid download");
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![github_mod_served(&url, &wrong_sha1, size)]),
    )
    .await;
    let untouched = untouched_cluster(&state).await;
    let ctx = state.services.content();

    let deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(30));
    install_cluster_bundles(untouched, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert!(!linked(&state, untouched, &wrong_sha1).await);
    assert!(
        bundle_content_missing(untouched, state.bundles.as_ref(), &ctx)
            .await
            .unwrap()
            .blocks_launch,
        "a launch now would start Fabric with an empty mods folder"
    );
}

#[tokio::test]
async fn a_mod_search_round_with_every_mod_off_can_launch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 157) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, None).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let untouched = untouched_cluster(&state).await;
    let ctx = state.services.content();
    bisect_dao::start(
        &state.services.db,
        untouched,
        &[("other".to_string(), "Other".to_string())],
        "{}",
    )
    .await
    .unwrap();

    assert!(
        !bundle_content_missing(untouched, state.bundles.as_ref(), &ctx)
            .await
            .unwrap()
            .blocks_launch
    );
}

#[tokio::test]
async fn bundle_content_is_not_missing_once_installed() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 163) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, None).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let untouched = untouched_cluster(&state).await;
    let ctx = state.services.content();

    assert!(
        bundle_content_missing(untouched, state.bundles.as_ref(), &ctx)
            .await
            .unwrap()
            .blocks_launch
    );
    install_cluster_bundles(untouched, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();

    assert!(linked(&state, untouched, &sha1).await);
    assert!(
        !bundle_content_missing(untouched, state.bundles.as_ref(), &ctx)
            .await
            .unwrap()
            .blocks_launch
    );
}

#[tokio::test]
async fn bundle_content_removed_by_the_user_is_not_missing() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 167) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, None).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let untouched = untouched_cluster(&state).await;
    let ctx = state.services.content();

    set_bundle_package_removed(untouched, BUNDLE, GITHUB_MOD_ID, None, true, &ctx)
        .await
        .unwrap();

    assert!(
        !bundle_content_missing(untouched, state.bundles.as_ref(), &ctx)
            .await
            .unwrap()
            .blocks_launch
    );
}

#[tokio::test]
async fn an_installed_resource_pack_alone_leaves_bundle_mods_missing() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), resource_pack_file()]),
    )
    .await
    .unwrap();
    let cluster_id = untouched_cluster(&state).await;
    let hash = "cccccccccccccccccccccccccccccccccccccccc";
    artifact_dao::insert_artifact(
        &state.services.db,
        hash,
        ContentType::ResourcePack as i64,
        "artifacts/looks.zip",
        "looks.zip",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(&state.services.db, cluster_id, hash, "looks.zip")
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(&state.services.db, cluster_id, hash, BUNDLE, "v1", "looks")
        .await
        .unwrap();

    assert!(
        bundle_content_missing(
            cluster_id,
            state.bundles.as_ref(),
            &state.services.content()
        )
        .await
        .unwrap()
        .blocks_launch
    );
}

#[tokio::test]
async fn a_plain_copy_of_a_bundle_mod_keeps_bundle_content_from_missing() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    bundle_dao::clear_bundle_tracking(&state.services.db, cluster_id, HASH)
        .await
        .unwrap();

    assert!(
        !bundle_content_missing(
            cluster_id,
            state.bundles.as_ref(),
            &state.services.content()
        )
        .await
        .unwrap()
        .blocks_launch
    );
}

async fn link_other_provider_copy(state: &LauncherState, cluster_id: i64) {
    let hash = "dddddddddddddddddddddddddddddddddddddddd";
    artifact_dao::insert_artifact(
        &state.services.db,
        hash,
        ContentType::Mod as i64,
        "artifacts/sodium-cf.jar",
        "sodium-cf.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(&state.services.db, cluster_id, hash, "sodium-cf.jar")
        .await
        .unwrap();
    artifact_dao::upsert_provider_release(
        &state.services.db,
        ProviderId::CurseForge as i64,
        "394468",
        "1",
        hash,
        "Sodium",
        "1.0.0",
        None,
        MC_VERSION,
        "fabric",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_copy_from_another_provider_keeps_bundle_content_from_missing() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![managed_file(true)]))
        .await
        .unwrap();
    let cluster_id = untouched_cluster(&state).await;
    link_other_provider_copy(&state, cluster_id).await;

    assert!(
        !bundle_content_missing(
            cluster_id,
            state.bundles.as_ref(),
            &state.services.content()
        )
        .await
        .unwrap()
        .blocks_launch
    );
}

async fn fabric_jar(mod_id: &str, depends: &[&str]) -> Vec<u8> {
    let depends: serde_json::Map<String, serde_json::Value> = depends
        .iter()
        .map(|id| (id.to_string(), serde_json::Value::from("*")))
        .collect();
    let metadata = serde_json::json!({
        "schemaVersion": 1,
        "id": mod_id,
        "version": "1.0.0",
        "depends": depends,
    });
    let scratch = polyio::testing::ScratchDir::new("bundle_fabric_jar");
    let path = scratch.path().join(format!("{mod_id}.jar"));
    let file = tokio::fs::File::create(&path).await.unwrap();
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
    let entry = async_zip::ZipEntryBuilder::new(
        "fabric.mod.json".to_string().into(),
        async_zip::Compression::Stored,
    );
    writer
        .write_entry_whole(entry, &serde_json::to_vec(&metadata).unwrap())
        .await
        .unwrap();
    writer.close().await.unwrap();
    tokio::fs::read(&path).await.unwrap()
}

async fn served_mod(
    mod_id: &str,
    depends: &[&str],
    stall: Option<std::time::Duration>,
) -> (BundleFile, String) {
    let body = fabric_jar(mod_id, depends).await;
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, stall).await;
    let mut file = github_mod_served(&url, &sha1, size);
    file.path = format!("mods/{mod_id}.jar");
    if let BundleFileKind::External { file: ext, id, .. } = &mut file.kind {
        ext.name = format!("{mod_id}.jar");
        *id = Some(mod_id.to_string());
    }
    (file, sha1)
}

fn library(mut file: BundleFile) -> BundleFile {
    file.hidden = true;
    file
}

fn failing(mut file: BundleFile) -> BundleFile {
    if let BundleFileKind::External { file: ext, .. } = &mut file.kind {
        ext.sha1 = polyio::sha1_bytes(b"cut off mid download");
    }
    file
}

async fn content_missing(state: &LauncherState, cluster_id: i64) -> bool {
    bundle_content_missing(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap()
    .blocks_launch
}

async fn launch_blocked(state: &LauncherState, cluster_id: i64, budget_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(budget_ms);
    install_cluster_bundles(
        cluster_id,
        state.bundles.as_ref(),
        None,
        &state.services.content(),
        Some(deadline),
    )
    .await
    .unwrap();
    content_missing(state, cluster_id).await
}

async fn cluster_in_own_shared_folder(state: &LauncherState, name: &str) -> i64 {
    let cluster_id = named_cluster(state, name, ClusterKind::OneClient).await;
    let group = state.clusters.create_shared_group(name).await.unwrap();
    state
        .clusters
        .set_dir_target(cluster_id, &DirTarget::Shared(Some(group)), false)
        .await
        .unwrap();
    cluster_id
}

async fn sync_mods(
    state: &LauncherState,
    cluster_id: i64,
    copy_mod_files: bool,
) -> MissingBundleMods {
    let cluster = state.clusters.get(cluster_id).await.unwrap();
    let uncached = oneclient_core::game::materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &cluster.game_dir().unwrap(),
        true,
        copy_mod_files,
    )
    .await
    .unwrap();
    bundle_content_missing_after_sync(
        cluster_id,
        state.bundles.as_ref(),
        ReadJars::default(),
        &uncached,
        &state.services.content(),
    )
    .await
    .unwrap()
}

async fn delete_cached_file(state: &LauncherState, hash: &str) {
    let row = artifact_dao::get_artifact_by_hash(&state.services.db, hash)
        .await
        .unwrap()
        .unwrap();
    let path = oneclient_content::packages::store::artifact_absolute_path(&row.path).unwrap();
    tokio::fs::remove_file(path).await.unwrap();
}

#[tokio::test]
async fn a_failed_library_the_player_put_in_the_mods_folder_does_not_block_the_launch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, _) = served_mod("handtext", &["handlib"], None).await;
    let (lib, _) = served_mod("handlib", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![autotext, failing(library(lib))])).await;
    let cluster_id = cluster_in_own_shared_folder(&state, "Hand added library").await;
    assert!(launch_blocked(&state, cluster_id, 30_000).await);
    assert!(sync_mods(&state, cluster_id, false).await.blocks_launch);

    let cluster = state.clusters.get(cluster_id).await.unwrap();
    let mods = cluster.dir().unwrap().join("mods");
    std::fs::write(mods.join("my-lib.jar"), fabric_jar("handlib", &[]).await).unwrap();

    assert!(!sync_mods(&state, cluster_id, false).await.blocks_launch);
}

#[tokio::test]
async fn an_installed_library_whose_cached_file_is_gone_blocks_the_launch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, _) = served_mod("losttext", &["lostlib"], None).await;
    let (lib, lib_sha1) = served_mod("lostlib", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![autotext, library(lib)])).await;
    let cluster_id = cluster_in_own_shared_folder(&state, "Lost library").await;
    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    assert!(!sync_mods(&state, cluster_id, false).await.blocks_launch);

    delete_cached_file(&state, &lib_sha1).await;

    let missing = sync_mods(&state, cluster_id, false).await;
    assert!(missing.blocks_launch);
    assert_eq!(missing.required, ["lostlib"]);
    assert_eq!(missing.lost, ["lostlib.jar"]);
    assert!(missing.names.is_empty());
}

#[tokio::test]
async fn a_copy_still_in_the_mods_folder_stands_in_for_a_lost_cached_file() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, _) = served_mod("kepttext", &["keptlib"], None).await;
    let (lib, lib_sha1) = served_mod("keptlib", &[], None).await;
    let (extra, _) = served_mod("keptextra", &[], None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![autotext, library(lib), failing(library(extra))]),
    )
    .await;
    let cluster_id = named_cluster(&state, "Kept library", ClusterKind::Modded).await;
    cluster_dao::set_takes_bundles(&state.services.db, cluster_id)
        .await
        .unwrap();
    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    assert!(!sync_mods(&state, cluster_id, true).await.blocks_launch);

    delete_cached_file(&state, &lib_sha1).await;

    let missing = sync_mods(&state, cluster_id, true).await;
    assert!(!missing.blocks_launch);
    assert!(missing.lost.is_empty());
}

#[tokio::test]
async fn a_switched_off_duplicate_does_not_stand_in_for_a_lost_cached_file() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, _) = served_mod("iris", &["sodium"], None).await;
    let (sodium, old_sha1) = served_mod("sodium", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![iris, sodium])).await;
    let cluster_id = untouched_cluster(&state).await;
    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    let ctx = state.services.content();
    let new_sha1 = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    artifact_dao::insert_artifact(
        &state.services.db,
        new_sha1,
        ContentType::Mod as i64,
        "artifacts/sodium-new.jar",
        "sodium-new.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(&state.services.db, cluster_id, new_sha1, "sodium-new.jar")
        .await
        .unwrap();
    for (version, hash, published) in [
        ("1", old_sha1.as_str(), "2026-01-01T00:00:00Z"),
        ("2", new_sha1, "2026-02-01T00:00:00Z"),
    ] {
        artifact_dao::upsert_provider_release(
            &state.services.db,
            ProviderId::CurseForge as i64,
            "394468",
            version,
            hash,
            "Sodium",
            version,
            Some(published),
            MC_VERSION,
            "fabric",
        )
        .await
        .unwrap();
    }
    let switched_off = oneclient_content::packages::reconcile_duplicate_activity(cluster_id, &ctx)
        .await
        .unwrap();
    assert_eq!(switched_off, [old_sha1]);

    let missing = bundle_content_missing_after_sync(
        cluster_id,
        state.bundles.as_ref(),
        ReadJars::default(),
        &std::collections::HashMap::from([(new_sha1.to_string(), None)]),
        &ctx,
    )
    .await
    .unwrap();

    assert!(missing.blocks_launch);
    assert_eq!(missing.required, ["sodium"]);
}

#[tokio::test]
async fn a_switched_off_user_copy_does_not_stand_in_for_a_failed_download() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, _) = served_mod("iris", &["sodium"], None).await;
    let (own_sodium, own_sha1) = served_mod("sodium", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![iris.clone(), own_sodium])).await;
    let cluster_id = untouched_cluster(&state).await;
    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    let ctx = state.services.content();
    bundle_dao::clear_bundle_tracking(&state.services.db, cluster_id, &own_sha1)
        .await
        .unwrap();
    artifact_dao::upsert_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        PROJECT_ID,
        "own",
        &own_sha1,
        "Sodium",
        "1.0.0",
        None,
        MC_VERSION,
        "fabric",
    )
    .await
    .unwrap();
    oneclient_content::bundles::set_artifact_enabled_to(cluster_id, &own_sha1, false, &ctx)
        .await
        .unwrap();
    seed_bundle_with_pack(&state, manifest(vec![iris, managed_file(true)])).await;

    let missing = bundle_content_missing(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();

    assert!(missing.blocks_launch);
    assert_eq!(missing.required, ["sodium"]);
}

#[tokio::test]
async fn a_switched_off_mod_does_not_excuse_losing_the_last_enabled_one() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, iris_sha1) = served_mod("iris", &[], None).await;
    let (zoom, zoom_sha1) = served_mod("zoom", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![iris, zoom])).await;
    let cluster_id = untouched_cluster(&state).await;
    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    let ctx = state.services.content();
    oneclient_content::bundles::set_artifact_enabled_to(cluster_id, &zoom_sha1, false, &ctx)
        .await
        .unwrap();

    let missing = bundle_content_missing_after_sync(
        cluster_id,
        state.bundles.as_ref(),
        ReadJars::default(),
        &HashMap::from([(iris_sha1, None)]),
        &ctx,
    )
    .await
    .unwrap();

    assert!(missing.blocks_launch);
    assert_eq!(missing.lost, ["iris.jar"]);
}

#[tokio::test]
async fn a_bundle_mod_whose_dependency_failed_to_download_keeps_the_game_from_starting() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, autotext_sha1) =
        served_mod("autotext", &["oneconfigv1", "minecraft"], None).await;
    let (oneconfig, _) = served_mod("oneconfigv1", &[], None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![autotext, failing(library(oneconfig))]),
    )
    .await;
    let cluster_id = untouched_cluster(&state).await;

    install_cluster_bundles(
        cluster_id,
        state.bundles.as_ref(),
        None,
        &state.services.content(),
        None,
    )
    .await
    .unwrap();

    assert!(linked(&state, cluster_id, &autotext_sha1).await);
    assert!(content_missing(&state, cluster_id).await);
}

#[tokio::test]
async fn a_failed_download_no_installed_mod_needs_does_not_block_the_launch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, autotext_sha1) =
        served_mod("autotext", &["minecraft", "fabricloader", "java"], None).await;
    let (extra, _) = served_mod("extra", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![autotext, failing(library(extra))])).await;
    let cluster_id = untouched_cluster(&state).await;

    install_cluster_bundles(
        cluster_id,
        state.bundles.as_ref(),
        None,
        &state.services.content(),
        None,
    )
    .await
    .unwrap();

    assert!(linked(&state, cluster_id, &autotext_sha1).await);
    assert!(!content_missing(&state, cluster_id).await);
}

#[tokio::test]
async fn launch_install_waits_for_a_dependency_an_installed_bundle_mod_needs() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, _) = served_mod("autotext", &["oneconfigv1"], None).await;
    let stall = Some(std::time::Duration::from_millis(1000));
    let (oneconfig, oneconfig_sha1) = served_mod("oneconfigv1", &[], stall).await;
    let ctx = state.services.content();
    seed_bundle_with_pack(&state, manifest(vec![autotext.clone()])).await;
    let cluster_id = untouched_cluster(&state).await;
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    seed_bundle_with_pack(&state, manifest(vec![autotext, library(oneconfig)])).await;
    assert!(content_missing(&state, cluster_id).await);

    let deadline = Some(std::time::Instant::now());
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert!(linked(&state, cluster_id, &oneconfig_sha1).await);
    assert!(!content_missing(&state, cluster_id).await);
}

#[tokio::test]
async fn a_dependency_the_user_switched_off_does_not_count_as_a_missing_download() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, _) = served_mod("autotext", &["oneconfigv1"], None).await;
    let (oneconfig, oneconfig_sha1) = served_mod("oneconfigv1", &[], None).await;
    let (extra, _) = served_mod("extra", &[], None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![autotext, library(oneconfig), failing(library(extra))]),
    )
    .await;
    let cluster_id = untouched_cluster(&state).await;
    let ctx = state.services.content();
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    oneclient_content::bundles::set_artifact_enabled_to(cluster_id, &oneconfig_sha1, false, &ctx)
        .await
        .unwrap();

    assert!(!content_missing(&state, cluster_id).await);
}

#[tokio::test]
async fn a_first_install_beside_a_user_mod_waits_for_the_bundle() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 223) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, Some(std::time::Duration::from_millis(1000))).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let cluster_id = untouched_cluster(&state).await;
    link_other_provider_copy(&state, cluster_id).await;
    let ctx = state.services.content();

    let deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(300));
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert!(linked(&state, cluster_id, &sha1).await);
}

#[tokio::test]
async fn a_player_who_switched_every_mod_off_can_launch_despite_a_failed_download() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, iris_sha1) = served_mod("iris", &[], None).await;
    let (extra, _) = served_mod("extra", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![iris, failing(extra)])).await;
    let cluster_id = untouched_cluster(&state).await;
    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    let ctx = state.services.content();
    on_user_disable_artifact(cluster_id, &iris_sha1, &ctx)
        .await
        .unwrap();
    oneclient_content::bundles::set_artifact_enabled_to(cluster_id, &iris_sha1, false, &ctx)
        .await
        .unwrap();

    assert_eq!(
        enabled_link(&state, cluster_id, &iris_sha1).await,
        Some(false)
    );
    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
}

#[tokio::test]
async fn a_failed_first_install_beside_a_user_mod_still_launches() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, _) = served_mod("autotext", &["oneconfigv1"], None).await;
    seed_bundle_with_pack(&state, manifest(vec![failing(autotext)])).await;
    let cluster_id = untouched_cluster(&state).await;
    link_other_provider_copy(&state, cluster_id).await;

    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
}

#[tokio::test]
async fn a_visible_dependency_that_failed_to_download_keeps_the_game_from_starting() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, iris_sha1) = served_mod("iris", &["sodium"], None).await;
    let (sodium, _) = served_mod("sodium", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![iris, failing(sodium)])).await;
    let cluster_id = untouched_cluster(&state).await;

    assert!(launch_blocked(&state, cluster_id, 30_000).await);
    assert!(linked(&state, cluster_id, &iris_sha1).await);
}

#[tokio::test]
async fn a_missing_mod_nothing_needs_keeps_the_launch_deadline() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, _) = served_mod("iris", &["minecraft"], None).await;
    let stall = Some(std::time::Duration::from_millis(1000));
    let (extra, extra_sha1) = served_mod("extra", &[], stall).await;
    let ctx = state.services.content();
    seed_bundle_with_pack(&state, manifest(vec![iris.clone()])).await;
    let cluster_id = untouched_cluster(&state).await;
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    seed_bundle_with_pack(&state, manifest(vec![iris, extra])).await;

    assert!(!launch_blocked(&state, cluster_id, 300).await);
    assert!(!linked(&state, cluster_id, &extra_sha1).await);
}

#[tokio::test]
async fn an_unrelated_removed_mod_does_not_hide_a_failed_hidden_library() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (autotext, autotext_sha1) = served_mod("autotext", &["oneconfigv1"], None).await;
    let (oneconfig, _) = served_mod("oneconfigv1", &[], None).await;
    let (zoom, _) = served_mod("zoom", &[], None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![autotext, failing(library(oneconfig)), zoom]),
    )
    .await;
    let cluster_id = untouched_cluster(&state).await;
    let ctx = state.services.content();
    set_bundle_package_removed(cluster_id, BUNDLE, "zoom", None, true, &ctx)
        .await
        .unwrap();

    assert!(launch_blocked(&state, cluster_id, 30_000).await);
    assert!(linked(&state, cluster_id, &autotext_sha1).await);
    let missing = bundle_content_missing(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert_eq!(missing.names, ["oneconfigv1.jar"]);
    assert_eq!(missing.required, ["oneconfigv1"]);
}

#[tokio::test]
async fn a_user_mod_that_needs_a_failed_hidden_library_blocks_the_launch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, _) = served_mod("iris", &[], None).await;
    let (addon, addon_sha1) = served_mod("addon", &["oneconfigv1"], None).await;
    let (oneconfig, _) = served_mod("oneconfigv1", &[], None).await;
    let ctx = state.services.content();
    seed_bundle_with_pack(&state, manifest(vec![iris.clone(), addon])).await;
    let cluster_id = untouched_cluster(&state).await;
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    bundle_dao::clear_bundle_tracking(&state.services.db, cluster_id, &addon_sha1)
        .await
        .unwrap();
    seed_bundle_with_pack(&state, manifest(vec![iris, failing(library(oneconfig))])).await;

    assert!(launch_blocked(&state, cluster_id, 30_000).await);
}

#[tokio::test]
async fn a_launch_without_a_failed_mod_reports_its_name() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, _) = served_mod("iris", &[], None).await;
    let (extra, _) = served_mod("extra", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![iris, failing(extra)])).await;
    let cluster_id = untouched_cluster(&state).await;

    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    let missing = bundle_content_missing(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(missing.names, ["extra.jar"]);
}

#[tokio::test]
async fn a_dependency_the_user_removed_is_not_blamed_on_another_failed_download() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (iris, iris_sha1) = served_mod("iris", &["sodium"], None).await;
    let (sodium, _) = served_mod("sodium", &[], None).await;
    let (extra, _) = served_mod("extra", &[], None).await;
    seed_bundle_with_pack(&state, manifest(vec![iris, sodium, failing(extra)])).await;
    let cluster_id = untouched_cluster(&state).await;
    let ctx = state.services.content();
    set_bundle_package_removed(cluster_id, BUNDLE, "sodium", None, true, &ctx)
        .await
        .unwrap();

    assert!(!launch_blocked(&state, cluster_id, 30_000).await);
    assert!(linked(&state, cluster_id, &iris_sha1).await);
}

#[tokio::test]
async fn launch_install_links_nothing_while_part_of_the_bundle_is_downloading() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let fast_body: Vec<u8> = (0..64 * 1024).map(|i| (i % 227) as u8).collect();
    let slow_body: Vec<u8> = (0..64 * 1024).map(|i| (i % 229) as u8).collect();
    let fast_sha1 = polyio::sha1_bytes(&fast_body);
    let slow_sha1 = polyio::sha1_bytes(&slow_body);
    let size = fast_body.len() as u64;
    let (fast_url, _) = serve_jar(fast_body, None).await;
    let (slow_url, slow_connections) =
        serve_jar(slow_body, Some(std::time::Duration::from_millis(1500))).await;
    let fast = github_mod_served(&fast_url, &fast_sha1, size);
    let mut slow = github_mod_served(&slow_url, &slow_sha1, size);
    slow.path = "mods/slow-mod.jar".to_string();
    if let BundleFileKind::External { file: ext, id, .. } = &mut slow.kind {
        ext.name = "slow-mod.jar".to_string();
        *id = Some("slow-mod".to_string());
    }
    seed_bundle_with_pack(&state, manifest(vec![fast, slow])).await;
    let fresh = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    let deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(300));
    install_cluster_bundles(fresh, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert!(!linked(&state, fresh, &fast_sha1).await);
    assert!(!linked(&state, fresh, &slow_sha1).await);

    install_cluster_bundles(fresh, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();

    assert_eq!(
        slow_connections.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(linked(&state, fresh, &fast_sha1).await);
    assert!(linked(&state, fresh, &slow_sha1).await);
}

#[tokio::test]
async fn launch_install_does_not_retry_a_failed_download() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 233) as u8).collect();
    let wrong_sha1 = polyio::sha1_bytes(b"not the served body");
    let size = body.len() as u64;
    let (url, connections) = serve_jar(body, None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![github_mod_served(&url, &wrong_sha1, size)]),
    )
    .await;
    let fresh = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    let deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(30));
    install_cluster_bundles(fresh, state.bundles.as_ref(), None, &ctx, deadline)
        .await
        .unwrap();

    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(!linked(&state, fresh, &wrong_sha1).await);
}

#[tokio::test]
async fn install_without_a_deadline_retries_a_failed_download() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 239) as u8).collect();
    let wrong_sha1 = polyio::sha1_bytes(b"not the served body either");
    let size = body.len() as u64;
    let (url, connections) = serve_jar(body, None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![github_mod_served(&url, &wrong_sha1, size)]),
    )
    .await;
    let fresh = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    install_cluster_bundles(fresh, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();

    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 6);
    assert!(!linked(&state, fresh, &wrong_sha1).await);
}

#[tokio::test]
async fn launch_install_joins_a_download_left_running() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 241) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, connections) = serve_jar(body, Some(std::time::Duration::from_millis(1500))).await;
    clusters_numbered_from(&state, 9000).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let fresh = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    let result = oneclient_content::bundles::apply_bundle_updates(
        fresh,
        state.bundles.as_ref(),
        &ctx,
        Some(std::time::Instant::now() + std::time::Duration::from_millis(300)),
    )
    .await
    .unwrap();
    assert!(result.stopped_early);

    install_cluster_bundles(fresh, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();

    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(linked(&state, fresh, &sha1).await);
}

fn pinned_to(version_id: &str) -> BundleFile {
    BundleFile {
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: PROJECT_ID.to_string(),
            version_id: version_id.to_string(),
            sha1: "cccccccccccccccccccccccccccccccccccccccc".to_string(),
        },
        ..managed_file(true)
    }
}

async fn mrpack(scratch: &str) -> Vec<u8> {
    let scratch = polyio::testing::ScratchDir::new(scratch);
    let path = scratch.path().join("served.mrpack");
    let index = serde_json::json!({
        "category": "test",
        "enabled": true,
        "versionId": "1",
        "name": "Served",
        "dependencies": { "minecraft": MC_VERSION, "fabric-loader": "0.16.0" },
    });

    let file = tokio::fs::File::create(&path).await.unwrap();
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
    let entry = async_zip::ZipEntryBuilder::new(
        "modrinth.index.json".to_string().into(),
        async_zip::Compression::Stored,
    );
    writer
        .write_entry_whole(entry, &serde_json::to_vec(&index).unwrap())
        .await
        .unwrap();
    writer.close().await.unwrap();

    tokio::fs::read(&path).await.unwrap()
}

async fn content_serving(
    state: &LauncherState,
    entries: Vec<(&'static str, &'static str, Vec<u8>)>,
) -> ContentCtx {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let mut loaders: HashMap<&str, Vec<serde_json::Value>> = HashMap::new();
    for (loader, path, archive) in &entries {
        loaders.entry(loader).or_default().push(serde_json::json!({
            "path": path,
            "sha1": polyio::sha1_bytes(archive),
        }));
    }
    let catalog = serde_json::json!({ "versions": { MC_VERSION: loaders } })
        .to_string()
        .into_bytes();

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0u8; 1024];
            let read = stream.read(&mut request).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]).to_string();
            let body = entries
                .iter()
                .find(|(_, path, _)| request.starts_with(&format!("GET {path} ")))
                .map_or(&catalog, |(_, _, archive)| archive);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }
    });

    let mut content = state.services.content();
    content.net = oneclient_net::RequestClient::new(oneclient_net::NetConfig {
        meta_url_base: format!("http://127.0.0.1:{port}"),
        ..oneclient_net::NetConfig::default()
    })
    .unwrap();
    content
}

async fn listed_bundles(state: &LauncherState, content: &ContentCtx) -> Vec<String> {
    state
        .bundles
        .list_for(content, MC_VERSION, GameLoader::Fabric)
        .await
        .unwrap()
        .into_iter()
        .map(|bundle| bundle.name)
        .collect()
}

#[tokio::test]
async fn an_archive_that_fails_to_stage_keeps_the_previous_catalog() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![pinned_to("v2")]))
        .await
        .unwrap();
    let content = content_serving(
        &state,
        vec![
            ("fabric", "/stages-fine.mrpack", mrpack("stages-fine").await),
            ("fabric", "/not-a-zip.mrpack", b"junk".to_vec()),
        ],
    )
    .await;

    let before = state.bundles.catalog_revision();
    assert!(!state.bundles.sync(&content).await.unwrap());
    assert!(state.bundles.is_incomplete());

    let root = oneclient_common::paths::bundles_dir().unwrap();
    assert_eq!(state.bundles.catalog_revision(), before);
    assert_eq!(listed_bundles(&state, &content).await, [BUNDLE]);
    assert!(!root.join("bundles/stages-fine.mrpack").exists());
}

#[tokio::test]
async fn an_offline_sync_stays_incomplete_until_the_server_answers() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut content = content_serving(
        &state,
        vec![(
            "fabric",
            "/reachable-once.mrpack",
            mrpack("reachable-once").await,
        )],
    )
    .await;
    assert!(state.bundles.sync(&content).await.unwrap());
    assert!(!state.bundles.is_incomplete());

    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    content.net = oneclient_net::RequestClient::new(oneclient_net::NetConfig {
        meta_url_base: format!("http://127.0.0.1:{port}"),
        ..oneclient_net::NetConfig::default()
    })
    .unwrap();

    assert!(!state.bundles.sync(&content).await.unwrap());
    assert!(state.bundles.is_incomplete());
}

#[tokio::test]
async fn an_unknown_loader_does_not_hold_the_catalog_back() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let content = content_serving(
        &state,
        vec![
            ("fabric", "/runnable.mrpack", mrpack("runnable").await),
            ("loader-from-the-future", "/future.mrpack", b"junk".to_vec()),
        ],
    )
    .await;

    assert!(state.bundles.sync(&content).await.unwrap());
    assert_eq!(listed_bundles(&state, &content).await, ["Served"]);
}

#[tokio::test]
async fn entries_named_alike_publish_their_own_archives() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let archive = mrpack("named-alike").await;
    let content = content_serving(
        &state,
        vec![
            ("fabric", "/a/named-alike.mrpack", archive.clone()),
            ("fabric", "/b/named-alike.mrpack", archive),
        ],
    )
    .await;

    assert!(state.bundles.sync(&content).await.unwrap());

    let bundles = state
        .bundles
        .list_for(&content, MC_VERSION, GameLoader::Fabric)
        .await
        .unwrap();
    assert_eq!(bundles.len(), 2);
    assert_ne!(bundles[0].path, bundles[1].path);
    assert!(bundles.iter().all(|bundle| bundle.path.exists()));
}

async fn serve_catalog(
    arrived: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let archive = mrpack("revision").await;
    let catalog = serde_json::json!({ "versions": { MC_VERSION: { "fabric": [{
        "path": "/archive.mrpack",
        "sha1": polyio::sha1_bytes(&archive),
    }]}}})
    .to_string()
    .into_bytes();

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (archive, catalog) = (archive.clone(), catalog.clone());
            let (arrived, release) = (arrived.clone(), release.clone());
            tokio::spawn(async move {
                let mut request = [0u8; 1024];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let is_archive =
                    String::from_utf8_lossy(&request[..read]).starts_with("GET /archive.mrpack");
                let body = if is_archive {
                    arrived.notify_one();
                    release.notified().await;
                    archive
                } else {
                    catalog
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            });
        }
    });

    format!("http://127.0.0.1:{port}")
}

#[tokio::test]
async fn a_revision_moves_only_once_the_archives_are_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let arrived = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let meta_url_base = serve_catalog(arrived.clone(), release.clone()).await;

    let mut content = state.services.content();
    content.net = oneclient_net::RequestClient::new(oneclient_net::NetConfig {
        meta_url_base,
        ..oneclient_net::NetConfig::default()
    })
    .unwrap();

    let before = state.bundles.catalog_revision();
    let (synced, ()) = tokio::join!(state.bundles.sync(&content), async {
        arrived.notified().await;
        assert_eq!(
            state.bundles.catalog_revision(),
            before,
            "a check now would read the old archives"
        );
        release.notify_one();
    });

    assert!(synced.unwrap());
    assert_eq!(state.bundles.catalog_revision(), before + 1);
}

async fn serve_stalling_catalog() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let archive = b"archive".to_vec();
    let catalog = serde_json::json!({ "versions": { MC_VERSION: { "fabric": [
        { "path": "/first-of-two.mrpack", "sha1": polyio::sha1_bytes(&archive) },
        { "path": "/stalled.mrpack", "sha1": polyio::sha1_bytes(b"never sent") },
    ]}}})
    .to_string()
    .into_bytes();

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (archive, catalog) = (archive.clone(), catalog.clone());
            tokio::spawn(async move {
                let mut request = [0u8; 1024];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_string();
                if request.starts_with("GET /stalled.mrpack") {
                    std::future::pending::<()>().await;
                }
                let body = if request.starts_with("GET /first-of-two.mrpack") {
                    archive
                } else {
                    catalog
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            });
        }
    });

    format!("http://127.0.0.1:{port}")
}

#[tokio::test]
async fn a_timed_out_sync_publishes_no_archive() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut content = state.services.content();
    content.net = oneclient_net::RequestClient::new(oneclient_net::NetConfig {
        meta_url_base: serve_stalling_catalog().await,
        ..oneclient_net::NetConfig::default()
    })
    .unwrap();

    let before = state.bundles.catalog_revision();
    let budget = std::time::Duration::from_millis(500);
    tokio::time::timeout(budget, state.bundles.sync(&content))
        .await
        .expect_err("the second archive never arrives");

    let root = oneclient_common::paths::bundles_dir().unwrap();
    assert_eq!(state.bundles.catalog_revision(), before);
    assert!(!root.join("bundles/first-of-two.mrpack").exists());
    assert!(
        root.join("bundles/first-of-two.mrpack.staged").exists(),
        "the next sync resumes from it"
    );
}

#[tokio::test]
async fn removal_from_a_declined_bundle_that_became_default_still_suppresses() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let now_default = "Previously optional";
    oneclient_core::dev::seed_bundle_archive(
        &state,
        named_manifest(now_default, vec![newly_shipped_file()]),
    )
    .await
    .unwrap();
    oneclient_core::dev::seed_bundle_archive(
        &state,
        manifest(vec![managed_file(true), newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    bundle_dao::save_bundle_choices(
        &state.services.db,
        cluster_id,
        &[(now_default.to_string(), false)],
    )
    .await
    .unwrap();
    set_bundle_package_removed(cluster_id, now_default, "newcomer", None, true, &ctx)
        .await
        .unwrap();

    let additions = added_ids(&state, cluster_id).await;
    assert!(
        !additions.contains(&"newcomer".to_string()),
        "deleted mod offered again: {additions:?}"
    );
}

#[tokio::test]
async fn restoring_a_deleted_optional_mod_keeps_it_opted_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    bundle_dao::save_override(
        &state.services.db,
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        OverrideType::Enabled,
    )
    .await
    .unwrap();

    on_user_remove_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();
    set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, Some(HASH), false, &ctx)
        .await
        .unwrap();

    let overrides: Vec<(String, String)> =
        bundle_dao::list_overrides(&state.services.db, cluster_id)
            .await
            .unwrap()
            .into_iter()
            .filter(|o| o.package_id == PROJECT_ID)
            .map(|o| (o.bundle_name, o.override_type))
            .collect();
    assert_eq!(overrides, [(BUNDLE.to_string(), "enabled".to_string())]);
}

#[tokio::test]
async fn deleting_a_row_without_a_hash_still_unlinks_the_installed_copy() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, None, true, &ctx)
        .await
        .unwrap();

    assert!(!linked(&state, cluster_id, HASH).await);
}

#[tokio::test]
async fn deleting_from_a_taken_bundle_survives_heal_when_a_declined_bundle_owns_the_copy() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_opt_in_bundle(&state, BUNDLE).await;
    let mut other = manifest(vec![managed_file(true)]);
    other.name = "Default Bundle".into();
    seed_bundle_with_pack(&state, other).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    set_bundle_package_removed(cluster_id, "Default Bundle", PROJECT_ID, None, true, &ctx)
        .await
        .unwrap();
    heal(&state, cluster_id).await;

    assert!(!linked(&state, cluster_id, HASH).await);
}

#[tokio::test]
async fn a_mod_deleted_under_another_bundle_takes_no_updates() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut newer = managed_file(true);
    if let BundleFileKind::Managed {
        version_id, sha1, ..
    } = &mut newer.kind
    {
        *version_id = "v2".to_string();
        *sha1 = "cccccccccccccccccccccccccccccccccccccccc".to_string();
    }
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![newer]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    set_bundle_package_removed(cluster_id, "Other Bundle", PROJECT_ID, None, true, &ctx)
        .await
        .unwrap();

    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert!(
        check.updates_available.is_empty(),
        "deleted mod offered an update: {:?}",
        check.updates_available
    );
}

#[tokio::test]
async fn restoring_a_mod_whose_copies_were_deleted_opts_back_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    track_other_sodium_copy(&state, cluster_id, BUNDLE).await;
    let ctx = state.services.content();

    set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, None, true, &ctx)
        .await
        .unwrap();
    for hash in [HASH, OTHER_COPY] {
        assert!(!linked(&state, cluster_id, hash).await, "{hash} kept");
    }
    set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, None, false, &ctx)
        .await
        .unwrap();

    let overrides: Vec<(String, String)> =
        bundle_dao::list_overrides(&state.services.db, cluster_id)
            .await
            .unwrap()
            .into_iter()
            .filter(|o| o.package_id == PROJECT_ID)
            .map(|o| (o.bundle_name, o.override_type))
            .collect();
    assert_eq!(overrides, [(BUNDLE.to_string(), "enabled".to_string())]);
}

#[tokio::test]
async fn restoring_a_mod_still_linked_switches_on_the_chosen_copy() {
    for chosen in [HASH, OTHER_COPY] {
        let state = oneclient_core::dev::ephemeral_state().await.unwrap();
        let cluster_id = cluster_with_tracked_mod(&state).await;
        track_other_sodium_copy(&state, cluster_id, BUNDLE).await;
        let ctx = state.services.content();
        // A removal from before deleting dropped the files only switched them off
        for hash in [HASH, OTHER_COPY] {
            oneclient_content::bundles::set_artifact_enabled_to(cluster_id, hash, false, &ctx)
                .await
                .unwrap();
        }
        bundle_dao::save_override(
            &state.services.db,
            cluster_id,
            BUNDLE,
            PROJECT_ID,
            OverrideType::Removed,
        )
        .await
        .unwrap();

        set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, Some(chosen), false, &ctx)
            .await
            .unwrap();

        for hash in [HASH, OTHER_COPY] {
            let artifact = artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, hash)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                artifact.enabled != 0,
                hash == chosen,
                "chose {chosen}, {hash}"
            );
        }
    }
}

#[tokio::test]
async fn deleting_a_mod_unlinks_a_chosen_untracked_copy() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;
    artifact_dao::insert_artifact(
        db,
        OTHER_COPY,
        ContentType::Mod as i64,
        "artifacts/sodium-other.jar",
        "sodium-other.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, OTHER_COPY, "sodium-other.jar")
        .await
        .unwrap();
    let ctx = state.services.content();

    set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, Some(OTHER_COPY), true, &ctx)
        .await
        .unwrap();

    for hash in [HASH, OTHER_COPY] {
        assert!(!linked(&state, cluster_id, hash).await, "{hash} kept");
    }
}

#[tokio::test]
async fn deleting_a_bundled_mod_removes_its_file_and_restoring_reinstalls_it() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = (0..64 * 1024).map(|i| (i % 211) as u8).collect();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body, None).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    let cluster = state.clusters.get(cluster_id).await.unwrap();
    let game_dir =
        oneclient_common::paths::cluster_game_dir(&cluster.folder_name, cluster.is_isolated())
            .unwrap();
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
    let name = artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, &sha1)
        .await
        .unwrap()
        .unwrap()
        .cluster_file_name;
    let jar = game_dir.join("mods").join(&name);
    assert!(jar.exists(), "{} not materialized", jar.display());

    set_bundle_package_removed(cluster_id, BUNDLE, GITHUB_MOD_ID, Some(&sha1), true, &ctx)
        .await
        .unwrap();
    assert!(!linked(&state, cluster_id, &sha1).await);
    // The shared folder is last claimed by this cluster so the jar goes at the next launch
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
    assert!(!jar.exists(), "{} left behind", jar.display());
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    assert!(
        !linked(&state, cluster_id, &sha1).await,
        "launch reinstalled it"
    );

    set_bundle_package_removed(cluster_id, BUNDLE, GITHUB_MOD_ID, Some(&sha1), false, &ctx)
        .await
        .unwrap();
    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();
    assert!(
        linked(&state, cluster_id, &sha1).await,
        "restore did not reinstall"
    );
}

#[tokio::test]
async fn restoring_a_deleted_mod_keeps_its_opt_in_to_a_declined_bundle() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;
    let ctx = state.services.content();
    bundle_dao::save_bundle_choices(db, cluster_id, &[("Declined".to_string(), false)])
        .await
        .unwrap();
    bundle_dao::save_override(
        db,
        cluster_id,
        "Declined",
        PROJECT_ID,
        OverrideType::Enabled,
    )
    .await
    .unwrap();

    for removed in [true, false] {
        set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, Some(HASH), removed, &ctx)
            .await
            .unwrap();
    }

    let rows = bundle_dao::list_overrides(db, cluster_id).await.unwrap();
    assert!(
        rows.iter().any(|o| o.bundle_name == "Declined"
            && o.package_id == PROJECT_ID
            && o.override_type == "enabled"),
        "opt-in lost: {rows:?}"
    );
}

#[tokio::test]
async fn re_enabling_a_disabled_mod_opts_into_nothing() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;
    let ctx = state.services.content();
    bundle_dao::save_bundle_choices(db, cluster_id, &[(BUNDLE.to_string(), false)])
        .await
        .unwrap();
    bundle_dao::save_override(db, cluster_id, "Other", PROJECT_ID, OverrideType::Removed)
        .await
        .unwrap();

    on_user_disable_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();
    on_user_enable_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();

    let rows = bundle_dao::list_overrides(db, cluster_id).await.unwrap();
    assert!(
        !rows.iter().any(|o| o.override_type == "enabled"),
        "enable wrote an opt-in: {rows:?}"
    );
}

#[tokio::test]
async fn a_mod_deleted_under_another_bundle_is_not_detached() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![managed_file(false)]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();

    set_bundle_package_removed(cluster_id, "Other Bundle", PROJECT_ID, None, true, &ctx)
        .await
        .unwrap();

    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert!(
        check.removals_available.is_empty(),
        "deleted copy will be detached: {:?}",
        check.removals_available
    );
}

#[tokio::test]
async fn deleting_copies_from_several_bundles_keeps_their_opt_ins() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    track_other_sodium_copy(&state, cluster_id, "Other Bundle").await;
    let ctx = state.services.content();
    for bundle in [BUNDLE, "Other Bundle"] {
        bundle_dao::save_override(
            &state.services.db,
            cluster_id,
            bundle,
            PROJECT_ID,
            OverrideType::Enabled,
        )
        .await
        .unwrap();
    }

    set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, None, true, &ctx)
        .await
        .unwrap();

    let mut overrides: Vec<(String, String)> =
        bundle_dao::list_overrides(&state.services.db, cluster_id)
            .await
            .unwrap()
            .into_iter()
            .filter(|o| o.package_id == PROJECT_ID)
            .map(|o| (o.bundle_name, o.override_type))
            .collect();
    overrides.sort();
    assert_eq!(
        overrides,
        [
            ("Other Bundle".to_string(), "removed".to_string()),
            (BUNDLE.to_string(), "removed".to_string()),
        ]
    );
}

#[tokio::test]
async fn restoring_a_deleted_mod_keeps_every_bundles_opt_in() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let ctx = state.services.content();
    for bundle in [BUNDLE, "Other Bundle"] {
        bundle_dao::save_override(
            &state.services.db,
            cluster_id,
            bundle,
            PROJECT_ID,
            OverrideType::Enabled,
        )
        .await
        .unwrap();
    }

    on_user_remove_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();
    set_bundle_package_removed(cluster_id, BUNDLE, PROJECT_ID, Some(HASH), false, &ctx)
        .await
        .unwrap();

    let mut overrides: Vec<(String, String)> =
        bundle_dao::list_overrides(&state.services.db, cluster_id)
            .await
            .unwrap()
            .into_iter()
            .filter(|o| o.package_id == PROJECT_ID)
            .map(|o| (o.bundle_name, o.override_type))
            .collect();
    overrides.sort();
    assert_eq!(
        overrides,
        [
            ("Other Bundle".to_string(), "enabled".to_string()),
            (BUNDLE.to_string(), "enabled".to_string()),
        ]
    );
}

#[tokio::test]
async fn deleting_an_untracked_copy_unlinks_it() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    bundle_dao::clear_bundle_tracking(&state.services.db, cluster_id, HASH)
        .await
        .unwrap();

    set_bundle_package_removed(
        cluster_id,
        BUNDLE,
        PROJECT_ID,
        Some(HASH),
        true,
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(!linked(&state, cluster_id, HASH).await);
}

#[tokio::test]
async fn deleting_under_a_declined_bundle_survives_heal() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut hidden = managed_file(true);
    hidden.hidden = true;
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![hidden]))
        .await
        .unwrap();
    let mut declined = named_manifest("Declined", vec![managed_file(true)]);
    declined.enabled = false;
    oneclient_core::dev::seed_bundle_archive(&state, declined)
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;

    set_bundle_package_removed(
        cluster_id,
        "Declined",
        PROJECT_ID,
        Some(HASH),
        true,
        &state.services.content(),
    )
    .await
    .unwrap();
    heal(&state, cluster_id).await;

    assert!(!linked(&state, cluster_id, HASH).await);
}

#[tokio::test]
async fn turning_a_mod_back_on_does_not_opt_into_a_declined_bundle() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;
    let ctx = state.services.content();
    bundle_dao::save_bundle_choices(db, cluster_id, &[("Declined".to_string(), false)])
        .await
        .unwrap();
    bundle_dao::save_override(
        db,
        cluster_id,
        "Declined",
        PROJECT_ID,
        OverrideType::Removed,
    )
    .await
    .unwrap();

    on_user_disable_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();
    on_user_enable_artifact(cluster_id, HASH, &ctx)
        .await
        .unwrap();

    let opted_in = bundle_dao::list_overrides(db, cluster_id)
        .await
        .unwrap()
        .into_iter()
        .any(|o| o.bundle_name == "Declined" && o.override_type == "enabled");
    assert!(!opted_in);
}

async fn update_switched_off_github_mod(
    case: &str,
    user_runs_new_file: bool,
    other_bundle_drops_it: bool,
) -> (bool, bool) {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let body: Vec<u8> = format!("github-mod v2 {case}").into_bytes();
    let sha1 = polyio::sha1_bytes(&body);
    let size = body.len() as u64;
    let (url, _) = serve_jar(body.clone(), None).await;
    seed_bundle_with_pack(&state, manifest(vec![github_mod_served(&url, &sha1, size)])).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;

    artifact_dao::insert_artifact(
        db,
        GITHUB_OLD_HASH,
        ContentType::Mod as i64,
        "artifacts/github-mod.jar",
        "github-mod.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, GITHUB_OLD_HASH, "github-mod.jar")
        .await
        .unwrap();
    artifact_dao::update_cluster_artifact(db, cluster_id, GITHUB_OLD_HASH, "github-mod.jar", 0)
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(
        db,
        cluster_id,
        GITHUB_OLD_HASH,
        BUNDLE,
        GITHUB_OLD_HASH,
        GITHUB_MOD_ID,
    )
    .await
    .unwrap();
    bundle_dao::save_override(
        db,
        cluster_id,
        BUNDLE,
        GITHUB_MOD_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    if user_runs_new_file {
        let relative = format!("artifacts/own-github-mod-{case}.jar");
        let path = oneclient_common::paths::data_dir().unwrap().join(&relative);
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, &body).await.unwrap();
        artifact_dao::insert_artifact(
            db,
            &sha1,
            ContentType::Mod as i64,
            &relative,
            "github-mod-v2.jar",
            Some(size as i64),
        )
        .await
        .unwrap();
        artifact_dao::link_cluster_artifact(db, cluster_id, &sha1, "github-mod-v2.jar")
            .await
            .unwrap();
    }

    if other_bundle_drops_it {
        let mut other = manifest(vec![]);
        other.name = "Other Bundle".to_string();
        seed_bundle_with_pack(&state, other).await;
        bundle_dao::track_bundle_artifact(
            db,
            cluster_id,
            &sha1,
            "Other Bundle",
            &sha1,
            "old-alias",
        )
        .await
        .unwrap();
    }

    let result = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.updates_applied.len(), 1, "{case}: {result:?}");

    let enabled = artifact_dao::get_cluster_artifact(db, cluster_id, &sha1)
        .await
        .unwrap()
        .expect("the bundle's new file is linked")
        .enabled
        != 0;
    let opt_out_kept = bundle_dao::list_overrides(db, cluster_id)
        .await
        .unwrap()
        .into_iter()
        .any(|o| o.package_id == GITHUB_MOD_ID && o.override_type == "disabled");
    (enabled, opt_out_kept)
}

#[tokio::test]
async fn a_bundle_update_keeps_the_copy_the_user_already_runs_on() {
    assert_eq!(
        update_switched_off_github_mod("own-copy", true, false).await,
        (true, true)
    );
}

#[tokio::test]
async fn a_bundle_update_of_a_switched_off_mod_arrives_off() {
    assert_eq!(
        update_switched_off_github_mod("no-copy", false, false).await,
        (false, true)
    );
}

#[tokio::test]
async fn a_bundle_update_keeps_the_running_copy_another_bundle_drops() {
    assert_eq!(
        update_switched_off_github_mod("dropped-copy", true, true).await,
        (true, true)
    );
}

#[tokio::test]
async fn the_running_copy_stays_on_through_a_second_bundle_update() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let v2: Vec<u8> = b"github-mod v2 twice".to_vec();
    let v2_sha1 = polyio::sha1_bytes(&v2);
    let (v2_url, _) = serve_jar(v2.clone(), None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![github_mod_served(&v2_url, &v2_sha1, v2.len() as u64)]),
    )
    .await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let db = &state.services.db;

    artifact_dao::insert_artifact(
        db,
        GITHUB_OLD_HASH,
        ContentType::Mod as i64,
        "artifacts/github-mod.jar",
        "github-mod.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, GITHUB_OLD_HASH, "github-mod.jar")
        .await
        .unwrap();
    artifact_dao::update_cluster_artifact(db, cluster_id, GITHUB_OLD_HASH, "github-mod.jar", 0)
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(
        db,
        cluster_id,
        GITHUB_OLD_HASH,
        BUNDLE,
        GITHUB_OLD_HASH,
        GITHUB_MOD_ID,
    )
    .await
    .unwrap();
    bundle_dao::save_override(
        db,
        cluster_id,
        BUNDLE,
        GITHUB_MOD_ID,
        OverrideType::Disabled,
    )
    .await
    .unwrap();

    let relative = "artifacts/own-github-mod-twice.jar";
    let path = oneclient_common::paths::data_dir().unwrap().join(relative);
    tokio::fs::create_dir_all(path.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&path, &v2).await.unwrap();
    artifact_dao::insert_artifact(
        db,
        &v2_sha1,
        ContentType::Mod as i64,
        relative,
        "github-mod-v2.jar",
        Some(v2.len() as i64),
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, &v2_sha1, "github-mod-v2.jar")
        .await
        .unwrap();

    let ctx = state.services.content();
    let first = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
        None,
    )
    .await
    .unwrap();
    assert_eq!(first.updates_applied.len(), 1, "{first:?}");

    let v3: Vec<u8> = b"github-mod v3 twice".to_vec();
    let v3_sha1 = polyio::sha1_bytes(&v3);
    let (v3_url, _) = serve_jar(v3.clone(), None).await;
    seed_bundle_with_pack(
        &state,
        manifest(vec![github_mod_served(&v3_url, &v3_sha1, v3.len() as u64)]),
    )
    .await;
    let second = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
        None,
    )
    .await
    .unwrap();
    assert_eq!(second.updates_applied.len(), 1, "{second:?}");

    let v3_enabled = artifact_dao::get_cluster_artifact(db, cluster_id, &v3_sha1)
        .await
        .unwrap()
        .expect("the second update is linked")
        .enabled
        != 0;
    assert!(v3_enabled);
}

async fn loader_after_bundle_apply(
    policy: Option<PackageUpdateMode>,
    picked: bool,
) -> Option<String> {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, manifest(vec![managed_file(true)]))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    if picked {
        set_loader_version(&state, cluster_id, "0.15.0".to_string())
            .await
            .unwrap();
    } else {
        state
            .clusters
            .update(
                cluster_id,
                ClusterUpdate::default().loader_version("0.15.0"),
            )
            .await
            .unwrap();
    }
    if let Some(policy) = policy {
        set_loader_update_policy(&state, cluster_id, policy)
            .await
            .unwrap();
    }
    loader_after_apply(&state, cluster_id).await
}

async fn loader_after_apply(state: &LauncherState, cluster_id: i64) -> Option<String> {
    let result = oneclient_content::bundles::apply_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.failures().count(), 0);

    state
        .clusters
        .get(cluster_id)
        .await
        .unwrap()
        .mc_loader_version
}

fn forge_manifest(version_id: &str, loader_version: &str) -> BundleManifest {
    BundleManifest {
        version_id: version_id.to_string(),
        loader: GameLoader::Forge,
        loader_version: loader_version.to_string(),
        ..manifest(vec![managed_file(true)])
    }
}

#[tokio::test]
async fn a_picked_older_loader_survives_a_bundle_apply() {
    assert_eq!(
        loader_after_bundle_apply(None, true).await.as_deref(),
        Some("0.15.0")
    );
}

#[tokio::test]
async fn a_picked_loader_survives_a_bundle_apply_under_a_prompt_policy() {
    assert_eq!(
        loader_after_bundle_apply(Some(PackageUpdateMode::Prompt), true)
            .await
            .as_deref(),
        Some("0.15.0")
    );
}

#[tokio::test]
async fn an_unpicked_loader_is_raised_to_the_bundle_loader_under_any_policy() {
    for policy in [
        None,
        Some(PackageUpdateMode::Prompt),
        Some(PackageUpdateMode::Skip),
    ] {
        assert_eq!(
            loader_after_bundle_apply(policy, false).await.as_deref(),
            Some("0.16.0")
        );
    }
}

#[tokio::test]
async fn a_picked_forge_loader_survives_a_bundle_apply() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, forge_manifest("1", "47.3.0"))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod_on(&state, GameLoader::Forge).await;
    set_loader_version(&state, cluster_id, "47.2.0".to_string())
        .await
        .unwrap();

    assert_eq!(
        loader_after_apply(&state, cluster_id).await.as_deref(),
        Some("47.2.0")
    );
}

#[tokio::test]
async fn picking_the_bundle_loader_lets_it_follow_later_bundles() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    oneclient_core::dev::seed_bundle_archive(&state, forge_manifest("1", "47.3.0"))
        .await
        .unwrap();
    let cluster_id = cluster_with_tracked_mod_on(&state, GameLoader::Forge).await;
    set_loader_version(&state, cluster_id, "47.3.0".to_string())
        .await
        .unwrap();
    assert_eq!(
        loader_after_apply(&state, cluster_id).await.as_deref(),
        Some("47.3.0")
    );

    oneclient_core::dev::seed_bundle_archive(&state, forge_manifest("2", "47.4.0"))
        .await
        .unwrap();
    assert_eq!(
        loader_after_apply(&state, cluster_id).await.as_deref(),
        Some("47.4.0")
    );
}

const RENAMED: &str = "Test Bundle 26.4.1";

async fn move_to_26_4_1(state: &LauncherState, cluster_id: i64) {
    let db = &state.services.db;
    let source = cluster_dao::get_by_id(db, cluster_id)
        .await
        .unwrap()
        .unwrap();
    cluster_dao::migrate_version_if_unchanged(
        db,
        &source,
        ClusterMigration {
            mc_version: "26.4.1",
            mc_loader: source.mc_loader,
            mc_loader_version: source.mc_loader_version.as_deref(),
            stage: source.stage,
            name: None,
            folder_name: &source.folder_name,
        },
    )
    .await
    .unwrap()
    .unwrap();
}

fn renamed_manifest(name: &str, category: &str, files: Vec<BundleFile>) -> BundleManifest {
    let mut m = named_manifest(name, files);
    m.mc_version = "26.4.1".to_string();
    m.category = category.to_string();
    m
}

async fn sorted_overrides(state: &LauncherState, cluster_id: i64) -> Vec<(String, String, String)> {
    let mut rows: Vec<_> = bundle_dao::list_overrides(&state.services.db, cluster_id)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.bundle_name, row.package_id, row.override_type))
        .collect();
    rows.sort();
    rows
}

#[tokio::test]
async fn an_opted_in_mod_follows_its_new_bundle_and_dropped_mods_leave() {
    const MOVED: &str = "Other Bundle 26.4.1";
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    seed_delisted_bundle(&state).await;
    clusters_numbered_from(&state, 12000).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    track_old_github_mod(&state, cluster_id).await;
    bundle_dao::save_override(db, cluster_id, BUNDLE, GITHUB_MOD_ID, OverrideType::Enabled)
        .await
        .unwrap();

    let body = vec![7u8; 4096];
    let sha1 = polyio::sha1_bytes(&body);
    let (url, _) = serve_jar(body, None).await;
    let mut newer = github_mod_served(&url, &sha1, 4096);
    newer.enabled = false;
    seed_bundle_with_pack(
        &state,
        renamed_manifest(RENAMED, "test", vec![resource_pack_file()]),
    )
    .await;
    seed_bundle_with_pack(&state, renamed_manifest(MOVED, "other", vec![newer])).await;
    bundle_dao::save_override(db, cluster_id, RENAMED, "looks", OverrideType::Removed)
        .await
        .unwrap();
    move_to_26_4_1(&state, cluster_id).await;

    apply_and_install(&state, cluster_id).await;

    assert_eq!(enabled_link(&state, cluster_id, &sha1).await, Some(true));
    assert!(!linked(&state, cluster_id, HASH).await);
    assert!(!linked(&state, cluster_id, GITHUB_OLD_HASH).await);
    assert_eq!(
        sorted_overrides(&state, cluster_id).await,
        [
            (
                MOVED.to_string(),
                GITHUB_MOD_ID.to_string(),
                "enabled".to_string()
            ),
            (
                RENAMED.to_string(),
                "looks".to_string(),
                "removed".to_string()
            ),
        ]
    );

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();
    assert!(check.updates_available.is_empty());
    assert!(check.removals_available.is_empty());
}

#[tokio::test]
async fn a_mod_tracked_by_its_hash_follows_the_bundle_that_gave_it_an_id() {
    const MOVED: &str = "Other Bundle 26.4.1";
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    seed_delisted_bundle(&state).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    track_old_github_mod(&state, cluster_id).await;
    bundle_dao::track_bundle_artifact(
        db,
        cluster_id,
        GITHUB_OLD_HASH,
        BUNDLE,
        GITHUB_OLD_HASH,
        GITHUB_OLD_HASH,
    )
    .await
    .unwrap();
    bundle_dao::save_override(
        db,
        cluster_id,
        BUNDLE,
        GITHUB_OLD_HASH,
        OverrideType::Enabled,
    )
    .await
    .unwrap();

    let mut same = github_mod_file();
    same.enabled = false;
    if let BundleFileKind::External { file, .. } = &mut same.kind {
        file.sha1 = GITHUB_OLD_HASH.to_string();
    }
    for renamed in [
        renamed_manifest(RENAMED, "test", vec![managed_file(true)]),
        renamed_manifest(MOVED, "other", vec![same]),
    ] {
        oneclient_core::dev::seed_bundle_archive(&state, renamed)
            .await
            .unwrap();
    }
    move_to_26_4_1(&state, cluster_id).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(
        check.removals_available.is_empty(),
        "{:?}",
        check.removals_available
    );
    assert_eq!(
        sorted_overrides(&state, cluster_id).await,
        [(
            MOVED.to_string(),
            GITHUB_MOD_ID.to_string(),
            "enabled".to_string()
        )]
    );
    let tracked = bundle_dao::get_bundle_tracked(db, cluster_id, GITHUB_OLD_HASH)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tracked.bundle_name.as_deref(), Some(MOVED));
}

#[tokio::test]
async fn mods_turned_off_or_deleted_stay_that_way_after_a_version_move() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    seed_delisted_bundle(&state).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::update_cluster_artifact(db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    for (bundle, package_id, choice) in [
        (BUNDLE, PROJECT_ID, OverrideType::Disabled),
        (BUNDLE, "newcomer", OverrideType::Removed),
        (BUNDLE, "looks", OverrideType::Enabled),
        (RENAMED, "looks", OverrideType::Disabled),
    ] {
        bundle_dao::save_override(db, cluster_id, bundle, package_id, choice)
            .await
            .unwrap();
    }
    bundle_dao::save_bundle_choices(db, cluster_id, &[(BUNDLE.to_string(), true)])
        .await
        .unwrap();
    bundle_dao::set_type_opt_out(db, cluster_id, BUNDLE, ContentType::Shader as i64, true)
        .await
        .unwrap();

    let mut newer = managed_file(true);
    if let BundleFileKind::Managed { version_id, .. } = &mut newer.kind {
        *version_id = "v2".to_string();
    }
    oneclient_core::dev::seed_bundle_archive(
        &state,
        renamed_manifest(
            RENAMED,
            "test",
            vec![newer, newly_shipped_file(), resource_pack_file()],
        ),
    )
    .await
    .unwrap();
    move_to_26_4_1(&state, cluster_id).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(check.updates_available.len(), 1);
    assert_eq!(check.updates_available[0].new_version_id, "v2");
    assert!(check.additions_available.is_empty());
    assert!(check.removals_available.is_empty());
    assert_eq!(
        sorted_overrides(&state, cluster_id).await,
        [
            ("looks", "disabled"),
            ("newcomer", "removed"),
            (PROJECT_ID, "disabled")
        ]
        .map(|(package, choice)| (
            RENAMED.to_string(),
            package.to_string(),
            choice.to_string()
        ))
    );
    assert_eq!(
        bundle_dao::list_bundle_choices(db, cluster_id)
            .await
            .unwrap(),
        [(RENAMED.to_string(), true)]
    );
    assert_eq!(
        bundle_dao::list_type_opt_outs(db, cluster_id)
            .await
            .unwrap(),
        [(RENAMED.to_string(), ContentType::Shader as i64)]
    );
}

#[tokio::test]
async fn mods_wait_for_their_bundle_to_reach_the_new_version() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let ctx = state.services.content();
    seed_delisted_bundle(&state).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;
    artifact_dao::update_cluster_artifact(db, cluster_id, HASH, "sodium.jar", 0)
        .await
        .unwrap();
    bundle_dao::save_override(db, cluster_id, BUNDLE, PROJECT_ID, OverrideType::Disabled)
        .await
        .unwrap();
    bundle_dao::save_bundle_choices(db, cluster_id, &[(BUNDLE.to_string(), true)])
        .await
        .unwrap();
    let off = |bundle: &str| {
        [(
            bundle.to_string(),
            PROJECT_ID.to_string(),
            "disabled".to_string(),
        )]
    };

    let other = |files| renamed_manifest("Other Bundle 26.4.1", "other", files);
    seed_bundle_with_pack(&state, other(vec![managed_file(false)])).await;
    move_to_26_4_1(&state, cluster_id).await;
    apply_and_install(&state, cluster_id).await;
    assert!(linked(&state, cluster_id, HASH).await);
    assert_eq!(sorted_overrides(&state, cluster_id).await, off(BUNDLE));

    seed_bundle_with_pack(&state, other(vec![])).await;
    let mut opt_in = renamed_manifest(RENAMED, "test", vec![]);
    opt_in.enabled = false;
    seed_bundle_with_pack(&state, opt_in).await;
    let pending = oneclient_content::bundles::pending_bundle_choices(
        cluster_id,
        state.bundles.as_ref(),
        &ctx,
    )
    .await
    .unwrap();
    assert!(
        pending.is_empty(),
        "an accepted bundle must not ask again after a version move"
    );
    apply_and_install(&state, cluster_id).await;
    assert!(!linked(&state, cluster_id, HASH).await);
    assert_eq!(sorted_overrides(&state, cluster_id).await, off(RENAMED));
}

#[tokio::test]
async fn a_pack_shared_from_another_version_is_not_a_version_move() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    seed_delisted_bundle(&state).await;
    oneclient_core::dev::seed_bundle_archive(
        &state,
        renamed_manifest(RENAMED, "test", vec![newly_shipped_file()]),
    )
    .await
    .unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    remove_artifact_from_cluster(cluster_id, HASH, false, &state.services.content())
        .await
        .unwrap();
    track_bundle_copy(&state, cluster_id, &resource_pack_file()).await;
    let choices = [(BUNDLE.to_string(), true)];
    bundle_dao::save_bundle_choices(db, cluster_id, &choices)
        .await
        .unwrap();
    move_to_26_4_1(&state, cluster_id).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert!(check.removals_available.is_empty());
    assert_eq!(
        bundle_dao::list_bundle_choices(db, cluster_id)
            .await
            .unwrap(),
        choices
    );
}

#[tokio::test]
async fn migrated_cluster_updates_from_the_renamed_bundle() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    seed_delisted_bundle(&state).await;
    let cluster_id = cluster_with_tracked_mod(&state).await;

    let mut newer = managed_file(true);
    if let BundleFileKind::Managed { version_id, .. } = &mut newer.kind {
        *version_id = "v2".to_string();
    }
    let mut renamed = named_manifest(RENAMED, vec![newer]);
    renamed.mc_version = "26.4.1".to_string();
    oneclient_core::dev::seed_bundle_archive(&state, renamed)
        .await
        .unwrap();

    move_to_26_4_1(&state, cluster_id).await;

    let check = check_bundle_updates(
        cluster_id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .unwrap();

    assert_eq!(check.updates_available.len(), 1);
    assert_eq!(check.updates_available[0].bundle_name, RENAMED);
    assert_eq!(check.updates_available[0].new_version_id, "v2");
    assert!(check.removals_available.is_empty());
}

#[tokio::test]
async fn bundles_never_update_mods_from_an_imported_modpack() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_tracked_mod(&state).await;
    let mut newer = managed_file(true);
    if let BundleFileKind::Managed { version_id, .. } = &mut newer.kind {
        *version_id = "v2".to_string();
    }
    oneclient_core::dev::seed_bundle_archive(&state, named_manifest("Sibling Bundle", vec![newer]))
        .await
        .unwrap();

    for (tracked_under, updates) in [
        (BUNDLE, 1),
        ("modpack", 0),
        ("modpack:modrinth:pack", 0),
        ("modpack:file:pack", 0),
    ] {
        sqlx::query("UPDATE cluster_artifacts SET bundle_name = ? WHERE cluster_id = ?")
            .bind(tracked_under)
            .bind(cluster_id)
            .execute(&state.services.db)
            .await
            .unwrap();
        let check = check_bundle_updates(
            cluster_id,
            state.bundles.as_ref(),
            &state.services.content(),
        )
        .await
        .unwrap();
        assert_eq!(check.updates_available.len(), updates, "{tracked_under}");
        assert!(check.removals_available.is_empty(), "{tracked_under}");
    }
}

#[tokio::test]
async fn launch_refills_a_retired_version_from_its_last_bundles() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let ctx = state.services.content();
    let mut hashes = Vec::new();
    for (name, id, synced_at) in [
        (BUNDLE, "kept", "2026-12-17T04:46:04.845330+00:00"),
        (SHARED_BUNDLE, "removed", "2026-12-17T04:46:04.845853+00:00"),
        (
            "Dropped Earlier",
            "stale",
            "2026-12-09T21:15:02.948638+00:00",
        ),
    ] {
        let body = id.repeat(64).into_bytes();
        let sha1 = polyio::sha1_bytes(&body);
        let size = body.len() as u64;
        let (url, _) = serve_jar(body, None).await;
        let mut file = github_mod_served(&url, &sha1, size);
        file.path = format!("mods/{id}.jar");
        if let BundleFileKind::External {
            file: ext, id: key, ..
        } = &mut file.kind
        {
            ext.name = format!("{id}.jar");
            *key = Some(id.to_string());
        }
        seed_bundle_with_pack(&state, named_manifest(name, vec![file])).await;
        sqlx::query("UPDATE bundles SET hidden = 1, synced_at = ? WHERE name = ?")
            .bind(synced_at)
            .bind(name)
            .execute(db)
            .await
            .unwrap();
        hashes.push(sha1);
    }
    let cluster_id = cluster_with_tracked_mod(&state).await;
    remove_artifact_from_cluster(cluster_id, HASH, false, &ctx)
        .await
        .unwrap();
    bundle_dao::save_override(
        db,
        cluster_id,
        SHARED_BUNDLE,
        "removed",
        OverrideType::Removed,
    )
    .await
    .unwrap();

    install_cluster_bundles(cluster_id, state.bundles.as_ref(), None, &ctx, None)
        .await
        .unwrap();

    assert!(linked(&state, cluster_id, &hashes[0]).await);
    assert!(!linked(&state, cluster_id, &hashes[1]).await);
    assert!(!linked(&state, cluster_id, &hashes[2]).await);

    let check = check_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx)
        .await
        .unwrap();
    assert!(check.removals_available.is_empty());
}
