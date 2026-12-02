use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::{LinkedArtifactInfo, PackageStore};
use oneclient_content::packages::store::manifest::{self, MaterializedManifest};
use oneclient_cluster::Cluster;
use oneclient_core::LauncherState;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::game::{import_manual_content, list_folder_packs, sync_cluster_mods};

fn jar(tag: &str) -> Vec<u8> {
    let mut bytes = b"PK\x05\x06".to_vec();
    bytes.extend([0; 16]);
    bytes.extend((tag.len() as u16).to_le_bytes());
    bytes.extend(tag.as_bytes());
    bytes
}

#[tokio::test]
async fn hand_edits_to_the_mods_folder_reach_the_database() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Sync", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let cluster_dir = cluster.dir().unwrap();
    let mods = cluster_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    manifest::save(
        &cluster_dir,
        manifest::MODS_MANIFEST_NAME,
        &MaterializedManifest::new(cluster.id, Vec::new()),
    )
    .await;

    let ctx = state.services.content();
    let links = || async {
        let mut links: Vec<(String, bool)> = PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()
            .into_iter()
            .map(|link| (link.cluster_file_name, link.enabled))
            .collect();
        links.sort();
        links
    };

    std::fs::write(mods.join("a.jar"), jar("one")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(links().await, vec![("a.jar".to_owned(), true)]);
    assert!(
        !sync_cluster_mods(&state, cluster.id).await,
        "a second pass over an untouched folder changes nothing"
    );

    std::fs::rename(mods.join("a.jar"), mods.join("b.jar")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(links().await, vec![("b.jar".to_owned(), true)]);

    std::fs::write(mods.join("b.jar"), jar("two")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        links().await,
        vec![("b.jar".to_owned(), false), ("b.jar".to_owned(), true)],
        "the old build is switched off and the new one linked"
    );
    assert!(
        mods.join("b.jar").exists(),
        "switching the old build off must not take the new jar with it"
    );

    std::fs::remove_file(mods.join("b.jar")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        links().await,
        vec![("b.jar".to_owned(), false), ("b.jar".to_owned(), false)]
    );

    std::fs::write(mods.join("b.jar"), jar("two")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        links().await,
        vec![("b.jar".to_owned(), false), ("b.jar".to_owned(), true)],
        "a jar put back is switched on again"
    );
}

#[tokio::test]
async fn a_mod_removed_in_the_launcher_stays_removed_before_the_first_launch() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Unlaunched", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let mods = cluster.dir().unwrap().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let ctx = state.services.content();

    std::fs::write(mods.join("a.jar"), jar("unlaunched")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    let linked = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap();

    oneclient_content::bundles::remove_artifact_from_cluster(
        cluster.id,
        &linked[0].hash,
        false,
        &ctx,
    )
    .await
    .unwrap();

    assert!(!mods.join("a.jar").exists());
    assert!(!sync_cluster_mods(&state, cluster.id).await);
}

#[tokio::test]
async fn loose_packs_are_listed_until_the_launch_import_takes_them() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Packs", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    assert!(cluster.shares_content(ContentType::ResourcePack));

    let names = |content_type| {
        let (state, cluster) = (&state, &cluster);
        async move {
            list_folder_packs(&state.services, cluster, content_type)
                .await
                .into_iter()
                .map(|pack| pack.name)
                .collect::<Vec<_>>()
        }
    };

    let game_dir = cluster.game_dir().unwrap();
    let shared_packs = game_dir.join("resourcepacks");
    std::fs::create_dir_all(&shared_packs).unwrap();
    std::fs::write(shared_packs.join("a.zip"), jar("pack a")).unwrap();
    let own_shaders = cluster.dir().unwrap().join("shaderpacks");
    std::fs::create_dir_all(&own_shaders).unwrap();
    std::fs::write(own_shaders.join("b.zip"), jar("shader b")).unwrap();

    assert_eq!(names(ContentType::ResourcePack).await, vec!["a.zip"]);
    assert_eq!(names(ContentType::Shader).await, vec!["b.zip"]);

    import_manual_content(&state.services, &cluster, &game_dir).await;
    assert!(shared_packs.join("a.zip").exists());
    assert!(names(ContentType::ResourcePack).await.is_empty());
}

const LIBRARY_BUNDLE: &str = "Library Bundle";

async fn fabric_jar(path: &std::path::Path, mod_id: &str, depends: &[&str]) {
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
    let file = tokio::fs::File::create(path).await.unwrap();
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
}

async fn library_cluster(
    state: &LauncherState,
    name: &str,
    jars: &[(&str, bool, &[&str])],
) -> Cluster {
    use oneclient_common::domain::ProviderId;
    use oneclient_content::bundles::{BundleFile, BundleFileKind, BundleFileType, BundleManifest};
    use oneclient_db::dao::cluster_bundle as bundle_dao;

    let files = jars
        .iter()
        .map(|(project, hidden, _)| BundleFile {
            enabled: true,
            hidden: *hidden,
            path: format!("mods/{project}.jar"),
            size: 1,
            file_type: BundleFileType::Normal,
            kind: BundleFileKind::Managed {
                provider: ProviderId::Modrinth,
                project_id: project.to_string(),
                version_id: "v1".to_string(),
                sha1: String::new(),
            },
        })
        .collect();
    oneclient_core::dev::seed_bundle_archive(
        state,
        BundleManifest {
            name: LIBRARY_BUNDLE.to_string(),
            version_id: "1".to_string(),
            category: "test".to_string(),
            mc_version: "1.21.1".to_string(),
            loader: GameLoader::Fabric,
            loader_version: "0.16.0".to_string(),
            enabled: true,
            java_version_override: None,
            files,
        },
    )
    .await
    .unwrap();

    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    let cluster_dir = cluster.dir().unwrap();
    std::fs::write(
        cluster_dir.join(oneclient_common::paths::SHARED_GROUP_MARKER),
        name,
    )
    .unwrap();
    let mods = cluster_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    manifest::save(
        &cluster_dir,
        manifest::MODS_MANIFEST_NAME,
        &MaterializedManifest::new(cluster.id, Vec::new()),
    )
    .await;

    for (project, _, depends) in jars {
        fabric_jar(&mods.join(format!("{project}.jar")), project, depends).await;
    }
    assert!(sync_cluster_mods(state, cluster.id).await);

    for (project, _, _) in jars {
        let link = linked(state, cluster.id, &format!("{project}.jar")).await;
        bundle_dao::track_bundle_artifact(
            &state.services.db,
            cluster.id,
            &link.hash,
            LIBRARY_BUNDLE,
            "v1",
            project,
        )
        .await
        .unwrap();
    }
    cluster
}

async fn linked(
    state: &LauncherState,
    cluster_id: i64,
    file_name: &str,
) -> LinkedArtifactInfo {
    PackageStore::list_linked_artifacts(cluster_id, &state.services.content())
        .await
        .unwrap()
        .into_iter()
        .find(|link| link.cluster_file_name == file_name)
        .unwrap()
}

async fn override_ids(state: &LauncherState, cluster_id: i64) -> Vec<String> {
    let mut ids: Vec<String> =
        oneclient_db::dao::cluster_bundle::list_overrides(&state.services.db, cluster_id)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.package_id)
            .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn a_hidden_library_missing_from_disk_comes_back_instead_of_being_switched_off() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = library_cluster(
        &state,
        "Missing Libraries",
        &[("library", true, &[]), ("feature", false, &[])],
    )
    .await;
    let mods = cluster.dir().unwrap().join("mods");

    std::fs::remove_file(mods.join("library.jar")).unwrap();
    std::fs::remove_file(mods.join("feature.jar")).unwrap();
    sync_cluster_mods(&state, cluster.id).await;

    assert!(
        linked(&state, cluster.id, "library.jar").await.enabled,
        "a library the mod list hides is not the user's to have removed"
    );
    assert!(
        !linked(&state, cluster.id, "feature.jar").await.enabled,
        "a visible bundle mod removed by hand stays off"
    );
    assert_eq!(override_ids(&state, cluster.id).await, vec!["feature".to_string()]);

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
    assert!(
        mods.join("library.jar").exists(),
        "the launch links it back in"
    );
    assert!(!mods.join("feature.jar").exists());
}

#[tokio::test]
async fn a_hidden_library_renamed_to_disabled_by_hand_stays_off() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = library_cluster(
        &state,
        "Renamed Library",
        &[("library", true, &[]), ("feature", false, &[])],
    )
    .await;
    let mods = cluster.dir().unwrap().join("mods");

    std::fs::rename(mods.join("library.jar"), mods.join("library.jar.disabled")).unwrap();
    sync_cluster_mods(&state, cluster.id).await;

    assert!(!linked(&state, cluster.id, "library.jar").await.enabled);
    assert_eq!(
        override_ids(&state, cluster.id).await,
        vec!["library".to_string()]
    );
}

#[tokio::test]
async fn bundle_files_stay_on_when_the_bundle_catalog_cannot_be_read() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = library_cluster(
        &state,
        "Unreadable Catalog",
        &[("library", true, &[]), ("feature", false, &[])],
    )
    .await;
    oneclient_db::dao::bundle::upsert_bundle(
        &state.services.db,
        oneclient_db::models::NewBundle {
            remote_path: "bundles/Unreadable.mrpack",
            mc_version: "1.21.1",
            mc_loader: GameLoader::Fabric as i64,
            file_name: "Unreadable.mrpack",
            name: Some("Unreadable"),
            version_id: Some("1"),
            category: Some("test"),
            loader_version: Some("0.16.0"),
            disk_path: "bundles/Unreadable.mrpack",
            hidden: false,
            etag: None,
            synced_at: None,
        },
    )
    .await
    .unwrap();
    let mods = cluster.dir().unwrap().join("mods");

    std::fs::remove_file(mods.join("library.jar")).unwrap();
    std::fs::remove_file(mods.join("feature.jar")).unwrap();
    sync_cluster_mods(&state, cluster.id).await;

    assert!(linked(&state, cluster.id, "library.jar").await.enabled);
    assert!(linked(&state, cluster.id, "feature.jar").await.enabled);
    assert!(override_ids(&state, cluster.id).await.is_empty());
}

#[tokio::test]
async fn hidden_libraries_switched_off_by_a_missing_file_come_back_when_a_mod_needs_them() {
    use oneclient_db::dao::cluster_bundle as bundle_dao;
    use oneclient_db::models::OverrideType;

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = library_cluster(
        &state,
        "Needed Libraries",
        &[
            ("base", true, &[]),
            ("library", true, &["base"]),
            ("orphan", true, &[]),
            ("feature", false, &["library"]),
            ("late", false, &["orphan"]),
        ],
    )
    .await;
    oneclient_db::dao::applied_migration::mark_applied(
        &state.services.db,
        &format!("repair-hidden-duplicate-disables:{}", cluster.id),
    )
    .await
    .unwrap();
    let ctx = state.services.content();
    for project in ["base", "library", "orphan", "late"] {
        let link = linked(&state, cluster.id, &format!("{project}.jar")).await;
        PackageStore::set_artifact_enabled_to(cluster.id, &link.hash, false, &ctx)
            .await
            .unwrap();
        bundle_dao::save_override(
            &state.services.db,
            cluster.id,
            LIBRARY_BUNDLE,
            project,
            OverrideType::Disabled,
        )
        .await
        .unwrap();
    }

    let archives = state
        .bundles
        .archives_for(&ctx, "1.21.1", GameLoader::Fabric)
        .await
        .unwrap();
    oneclient_content::bundles::heal_bundle_activity(cluster.id, &archives, &ctx)
        .await
        .unwrap();

    assert!(
        linked(&state, cluster.id, "library.jar").await.enabled,
        "an enabled mod requires it"
    );
    assert!(
        linked(&state, cluster.id, "base.jar").await.enabled,
        "the library it brought back requires it"
    );
    assert!(
        !linked(&state, cluster.id, "orphan.jar").await.enabled,
        "nothing enabled needs it, so the disable may have been the user's"
    );
    assert_eq!(override_ids(&state, cluster.id).await, vec!["late", "orphan"]);

    bundle_dao::clear_disabled_overrides(&state.services.db, cluster.id, "late")
        .await
        .unwrap();
    let late = linked(&state, cluster.id, "late.jar").await;
    PackageStore::set_artifact_enabled_to(cluster.id, &late.hash, true, &ctx)
        .await
        .unwrap();
    oneclient_content::bundles::heal_bundle_activity(cluster.id, &archives, &ctx)
        .await
        .unwrap();

    assert!(
        linked(&state, cluster.id, "orphan.jar").await.enabled,
        "a mod switched on later needs it"
    );
    assert!(override_ids(&state, cluster.id).await.is_empty());
}
