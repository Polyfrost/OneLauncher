mod common;

use std::sync::Arc;

use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::ContentError;
use oneclient_content::packages::store::{cache_file_path, relative_cache_path};
use oneclient_content::packages::{BundlePins, PackageError, PackageStore};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions};
use oneclient_core::dev::ephemeral_state;
use oneclient_db::dao::{artifact as artifact_dao, cluster_bundle as bundle_dao};
use oneclient_db::models::ArtifactRow;
use polyio::sha1_bytes;

const SODIUM: &str = r#"{"id":"sodium","version":"0.8.14+mc1.21.11"}"#;
const PINS_NEW: &str = r#"{"id":"reeses-sodium-options","depends":{"sodium":"=0.8.15+mc1.21.11"}}"#;
const PINS_OLD: &str = r#"{"id":"reeses-sodium-options","depends":{"sodium":"=0.8.14+mc1.21.11"}}"#;

async fn jar_bytes(fabric_mod_json: &str) -> Vec<u8> {
    let mut writer = ZipFileWriter::new(Vec::new());
    writer
        .write_entry_whole(
            ZipEntryBuilder::new("fabric.mod.json".into(), Compression::Stored),
            fabric_mod_json.as_bytes(),
        )
        .await
        .unwrap();
    writer.close().await.unwrap()
}

async fn cache_jar(
    state: &Arc<LauncherState>,
    provider: ProviderId,
    project_id: &str,
    version_id: &str,
    fabric_mod_json: &str,
) -> ArtifactRow {
    let file_name = format!("{project_id}-{version_id}.jar");
    let cached = cache_file_path(
        ContentType::Mod,
        provider,
        project_id,
        version_id,
        &file_name,
    )
    .unwrap();
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    let bytes = jar_bytes(fabric_mod_json).await;
    std::fs::write(&cached, &bytes).unwrap();
    artifact_dao::insert_artifact(
        &state.services.db,
        &sha1_bytes(&bytes),
        ContentType::Mod as i64,
        &relative_cache_path(&cached).unwrap(),
        &file_name,
        Some(bytes.len() as i64),
    )
    .await
    .unwrap()
}

async fn cluster_with_bundle_sodium(state: &Arc<LauncherState>, package_id: Option<&str>) -> i64 {
    let global = state.settings.read().global_game_settings.clone();
    let options =
        CreateClusterOptions::new("Pins", "1.21.11", GameLoader::Fabric).kind(ClusterKind::Modded);
    let cluster = state.clusters.create(&global, options).await.unwrap();
    let db = &state.services.db;

    let sodium = cache_jar(
        state,
        ProviderId::Modrinth,
        "AANobbMI",
        "sodium-0.8.14",
        SODIUM,
    )
    .await;
    artifact_dao::link_cluster_artifact(db, cluster.id, &sodium.hash, &sodium.file_name)
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(
        db,
        cluster.id,
        &sodium.hash,
        "Performance",
        "sodium-0.8.14",
        package_id.unwrap_or(&sodium.hash),
    )
    .await
    .unwrap();
    cluster.id
}

fn is_sodium_mismatch(err: &ContentError) -> bool {
    matches!(
        err,
        ContentError::Package(PackageError::BundlePinMismatch { mod_id, present, .. })
            if mod_id == "sodium" && present == "0.8.14+mc1.21.11"
    )
}

#[tokio::test]
async fn a_curseforge_mod_pinned_to_another_modrinth_bundle_sodium_is_refused() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let pins = BundlePins::load(cluster_id, &ctx).await.unwrap();

    let pinned_new = cache_jar(&state, ProviderId::CurseForge, "448465", "2.2.7", PINS_NEW).await;
    let refused = pins.check_artifact("Reese's 2.2.7", &pinned_new).await;
    assert!(
        refused.as_ref().is_err_and(is_sodium_mismatch),
        "{refused:?}"
    );

    let pinned_old = cache_jar(&state, ProviderId::CurseForge, "448465", "2.2.4", PINS_OLD).await;
    pins.check_artifact("Reese's 2.2.4", &pinned_old)
        .await
        .expect("a pin the bundle meets passes");
}

#[tokio::test]
async fn an_external_bundle_row_is_matched_by_mod_id() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, None).await;
    let pins = BundlePins::load(cluster_id, &ctx).await.unwrap();

    let pinned_new = cache_jar(&state, ProviderId::Modrinth, "reeses", "2.2.7", PINS_NEW).await;
    let refused = pins.check_artifact("Reese's 2.2.7", &pinned_new).await;
    assert!(
        refused.as_ref().is_err_and(is_sodium_mismatch),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_local_jar_with_no_provider_metadata_is_refused_on_import() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;

    let scratch = polyio::tempdir().await.unwrap();
    let pinned_new = scratch.dir_path().join("reeses-2.2.7.jar");
    std::fs::write(&pinned_new, jar_bytes(PINS_NEW).await).unwrap();
    let pinned_old = scratch.dir_path().join("reeses-2.2.4.jar");
    std::fs::write(&pinned_old, jar_bytes(PINS_OLD).await).unwrap();

    let report = PackageStore::import_local_files(
        &[
            (pinned_new.clone(), ContentType::Mod),
            (pinned_old, ContentType::Mod),
        ],
        cluster_id,
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(report.imported.len(), 1, "the matching jar is imported");
    let [(path, err)] = report.failed.as_slice() else {
        panic!("one refusal expected: {:?}", report.failed);
    };
    assert_eq!(path, &pinned_new);
    assert!(is_sodium_mismatch(err), "{err:?}");

    let links = artifact_dao::list_cluster_artifacts_detailed(&state.services.db, cluster_id)
        .await
        .unwrap();
    assert_eq!(links.len(), 2, "bundle sodium and the matching jar only");
}
