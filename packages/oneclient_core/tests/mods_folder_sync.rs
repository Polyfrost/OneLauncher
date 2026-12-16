mod common;
use oneclient_cluster::Cluster;
use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::store::manifest::{self, ManifestEntry, MaterializedManifest};
use oneclient_content::packages::{LinkedArtifactInfo, PackageStore};
use oneclient_core::LauncherState;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::game::{
    dematerialize_content, import_manual_content, list_folder_packs, materialize_content,
    sync_cluster_mods,
};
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
async fn hand_edits_to_the_mods_folder_reach_the_database() {
    let _shared_dir = SHARED_DIR.lock().await;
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
    let _shared_dir = SHARED_DIR.lock().await;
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
    let _shared_dir = SHARED_DIR.lock().await;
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

#[tokio::test]
async fn a_disabled_mod_round_trips_through_its_dot_disabled_copy() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Toggles", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let game_dir = cluster.game_dir().unwrap();
    let mods = cluster.dir().unwrap().join("mods");
    let source = cluster.dir().unwrap().join("a.jar");
    std::fs::write(&source, jar("toggled")).unwrap();
    let ctx = state.services.content();
    let hash = PackageStore::import_local_file(&source, None, ContentType::Mod, cluster.id, &ctx)
        .await
        .unwrap()
        .hash;
    std::fs::remove_file(&source).unwrap();

    let launch = || async {
        materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            true,
            false,
        )
        .await
        .unwrap();
    };
    let enabled = || async {
        PackageStore::list_linked_artifacts(cluster.id, &ctx)
            .await
            .unwrap()
            .into_iter()
            .find(|link| link.hash == hash)
            .unwrap()
            .enabled
    };
    let placed = || {
        (
            mods.join("a.jar").exists(),
            mods.join("a.jar.disabled").exists(),
        )
    };

    launch().await;
    assert_eq!(placed(), (true, false));

    PackageStore::set_artifact_enabled_to(cluster.id, &hash, false, &ctx)
        .await
        .unwrap();
    launch().await;
    assert_eq!(
        placed(),
        (false, true),
        "a disabled mod stays visible in game"
    );
    assert!(
        !sync_cluster_mods(&state, cluster.id).await,
        "the launcher's own .disabled copy is not a hand edit"
    );
    assert_eq!(placed(), (false, true));
    assert!(
        manifest::load(&cluster.dir().unwrap(), manifest::MODS_MANIFEST_NAME)
            .await
            .unwrap()
            .contains("mods/a.jar.disabled"),
        "a folder sync keeps tracking the copy so the next launch can clear it"
    );

    std::fs::rename(mods.join("a.jar.disabled"), mods.join("a.jar")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert!(enabled().await, "switched on in game, switched on here");
    launch().await;
    assert_eq!(placed(), (true, false));

    std::fs::rename(mods.join("a.jar"), mods.join("a.jar.disabled")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert!(!enabled().await, "switched off in game, switched off here");
    assert!(
        manifest::load(&cluster.dir().unwrap(), manifest::MODS_MANIFEST_NAME)
            .await
            .unwrap()
            .contains("mods/a.jar.disabled"),
        "the copy renamed in game is tracked like one the launcher placed"
    );
    launch().await;
    assert_eq!(placed(), (false, true));

    PackageStore::set_artifact_enabled_to(cluster.id, &hash, true, &ctx)
        .await
        .unwrap();
    launch().await;
    assert_eq!(
        placed(),
        (true, false),
        "no leftover twin once it is back on"
    );
    dematerialize_content(&state.services, &cluster, &game_dir)
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_copy_leaves_an_unreadable_manual_mod_alone() {
    use std::os::unix::fs::PermissionsExt;

    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Copy failure", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
    assert!(!cluster.is_isolated());

    let game_dir = cluster.game_dir().unwrap();
    let cluster_dir = cluster.dir().unwrap();
    let mods = cluster_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let source = cluster_dir.join("a.jar");
    std::fs::write(&source, jar("wanted")).unwrap();
    let ctx = state.services.content();
    PackageStore::import_local_file(&source, None, ContentType::Mod, cluster.id, &ctx)
        .await
        .unwrap();
    std::fs::remove_file(&source).unwrap();
    let manual = mods.join("manual.jar");
    std::fs::write(&manual, jar("manual")).unwrap();
    std::fs::set_permissions(&manual, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::create_dir_all(mods.join(".a.jar.oneclient-tmp/held")).unwrap();

    let launched = materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &game_dir,
        true,
        true,
    )
    .await;

    let survived = manual.exists();
    if survived {
        std::fs::set_permissions(&manual, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert!(launched.is_err());
    assert!(survived);
    assert_eq!(std::fs::read(&manual).unwrap(), jar("manual"));
}

#[tokio::test]
async fn a_failed_placement_keeps_the_requested_mod_on() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Update", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let game_dir = cluster.game_dir().unwrap();
    let cluster_dir = cluster.dir().unwrap();
    let mods = cluster_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let source = cluster_dir.join("a.jar");
    std::fs::write(&source, jar("new")).unwrap();
    let ctx = state.services.content();
    let wanted = PackageStore::import_local_file(&source, None, ContentType::Mod, cluster.id, &ctx)
        .await
        .unwrap()
        .hash;
    std::fs::remove_file(&source).unwrap();
    let existing = mods.join("a.jar");
    std::fs::write(&existing, jar("old")).unwrap();
    let previous = MaterializedManifest::new(
        cluster.id,
        vec![ManifestEntry {
            path: "mods/a.jar".into(),
            hash: polyio::sha1_file(&existing).await.unwrap(),
            stamp: None,
        }],
    );
    manifest::save(&cluster_dir, manifest::MODS_MANIFEST_NAME, &previous).await;
    std::fs::create_dir_all(mods.join(".a.jar.oneclient-tmp/held")).unwrap();

    assert!(
        materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            true,
            false,
        )
        .await
        .is_err()
    );
    assert_eq!(std::fs::read(&existing).unwrap(), jar("old"));
    assert_eq!(
        manifest::load(&cluster_dir, manifest::MODS_MANIFEST_NAME)
            .await
            .unwrap()
            .entries,
        previous.entries
    );

    sync_cluster_mods(&state, cluster.id).await;
    let links = PackageStore::list_linked_artifacts(cluster.id, &ctx)
        .await
        .unwrap();
    assert!(links.iter().any(|link| link.hash == wanted && link.enabled));
    assert_eq!(links.len(), 1);
    assert_eq!(std::fs::read(&existing).unwrap(), jar("old"));
}

#[tokio::test]
async fn a_failed_placement_leaves_the_existing_mod_alone() {
    failed_placement_over_an_existing_mod(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_placement_leaves_an_unreadable_mod_alone() {
    failed_placement_over_an_existing_mod(true).await;
}

async fn failed_placement_over_an_existing_mod(unreadable: bool) {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Existing", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let game_dir = cluster.game_dir().unwrap();
    let cluster_dir = cluster.dir().unwrap();
    let mods = cluster_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    let source = cluster_dir.join("a.jar");
    std::fs::write(&source, jar("new")).unwrap();
    let ctx = state.services.content();
    let wanted = PackageStore::import_local_file(&source, None, ContentType::Mod, cluster.id, &ctx)
        .await
        .unwrap()
        .hash;
    std::fs::remove_file(&source).unwrap();
    let existing = mods.join("a.jar");
    std::fs::write(&existing, jar("old")).unwrap();
    std::fs::create_dir_all(mods.join(".a.jar.oneclient-tmp/held")).unwrap();
    #[cfg(unix)]
    if unreadable {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o000)).unwrap();
    }

    let launched = materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &game_dir,
        true,
        false,
    )
    .await;

    #[cfg(unix)]
    if unreadable {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert!(launched.is_err());
    assert_eq!(std::fs::read(&existing).unwrap(), jar("old"));
    assert!(
        !manifest::load(&cluster_dir, manifest::MODS_MANIFEST_NAME)
            .await
            .is_some_and(|manifest| manifest.contains("mods/a.jar"))
    );

    PackageStore::set_artifact_enabled_to(cluster.id, &wanted, false, &ctx)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&existing).unwrap(), jar("old"));
}

async fn versioned_jar(path: &std::path::Path, id: &str, version: &str) {
    let file = tokio::fs::File::create(path).await.unwrap();
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
    let entry = async_zip::ZipEntryBuilder::new(
        "fabric.mod.json".to_string().into(),
        async_zip::Compression::Stored,
    );
    let json = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"{version}"}}"#);
    writer
        .write_entry_whole(entry, json.as_bytes())
        .await
        .unwrap();
    writer.close().await.unwrap();
}

#[tokio::test]
async fn only_mods_that_could_be_switched_on_alone_are_parked() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Parked", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let game_dir = cluster.game_dir().unwrap();
    let cluster_dir = cluster.dir().unwrap();
    let mods = cluster_dir.join("mods");
    let ctx = state.services.content();
    let import = async |name: &str, id: &str, version: &str| {
        let source = cluster_dir.join(name);
        versioned_jar(&source, id, version).await;
        let hash =
            PackageStore::import_local_file(&source, None, ContentType::Mod, cluster.id, &ctx)
                .await
                .unwrap()
                .hash;
        std::fs::remove_file(&source).unwrap();
        hash
    };

    import("sodium-2.jar", "sodium", "2.0.0").await;
    let old = import("sodium-1.jar", "sodium", "1.0.0").await;
    let other = import("other.jar", "other", "1.0.0").await;
    for hash in [&old, &other] {
        PackageStore::set_artifact_enabled_to(cluster.id, hash, false, &ctx)
            .await
            .unwrap();
    }

    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("other.jar.disabled"), jar("not ours")).unwrap();
    std::fs::write(mods.join("sodium-2.jar.disabled"), jar("users own")).unwrap();

    materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &game_dir,
        true,
        false,
    )
    .await
    .unwrap();

    assert!(mods.join("sodium-2.jar").exists());
    assert!(
        !mods.join("sodium-1.jar.disabled").exists(),
        "an old copy of a live mod would load it twice once switched on"
    );
    assert_eq!(
        std::fs::read(mods.join("other.jar.disabled")).unwrap(),
        jar("not ours"),
        "a jar of the user's under the parked name is never written over"
    );
    std::fs::remove_file(mods.join("other.jar.disabled")).unwrap();
    materialize_content(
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
        mods.join("other.jar.disabled").exists(),
        "a mod nothing else provides is parked"
    );

    std::fs::remove_file(mods.join("other.jar.disabled")).unwrap();
    std::fs::write(mods.join("other.jar.disabled"), jar("swapped in")).unwrap();
    sync_cluster_mods(&state, cluster.id).await;
    materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &game_dir,
        true,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(mods.join("other.jar.disabled")).unwrap(),
        jar("swapped in"),
        "a jar swapped in under a parked name is not pruned"
    );
    assert_eq!(
        std::fs::read(mods.join("sodium-2.jar.disabled")).unwrap(),
        jar("users own"),
        "a jar that is not ours is never cleared"
    );
    dematerialize_content(&state.services, &cluster, &game_dir)
        .await
        .unwrap();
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
    common::write_archive(
        path,
        vec![("fabric.mod.json", serde_json::to_vec(&metadata).unwrap())],
    )
    .await;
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

async fn linked(state: &LauncherState, cluster_id: i64, file_name: &str) -> LinkedArtifactInfo {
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
    let _shared_dir = SHARED_DIR.lock().await;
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
    assert_eq!(
        override_ids(&state, cluster.id).await,
        vec!["feature".to_string()]
    );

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
    let _shared_dir = SHARED_DIR.lock().await;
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
    let _shared_dir = SHARED_DIR.lock().await;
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
async fn bundle_files_removed_by_hand_stay_off_when_no_bundle_is_offered() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = library_cluster(
        &state,
        "No Bundles Offered",
        &[("library", true, &[]), ("feature", false, &[])],
    )
    .await;
    oneclient_db::dao::bundle::hide_bundles_not_in(
        &state.services.db,
        &["bundles/elsewhere.mrpack".to_string()],
    )
    .await
    .unwrap();
    let mods = cluster.dir().unwrap().join("mods");

    std::fs::remove_file(mods.join("library.jar")).unwrap();
    std::fs::remove_file(mods.join("feature.jar")).unwrap();
    sync_cluster_mods(&state, cluster.id).await;

    assert!(!linked(&state, cluster.id, "library.jar").await.enabled);
    assert!(!linked(&state, cluster.id, "feature.jar").await.enabled);
}

#[tokio::test]
async fn hidden_libraries_switched_off_by_a_missing_file_come_back_when_a_mod_needs_them() {
    let _shared_dir = SHARED_DIR.lock().await;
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
    for project in ["base", "library", "orphan"] {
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
    assert_eq!(override_ids(&state, cluster.id).await, vec!["orphan"]);
}

struct PublishedVersions(Vec<(&'static str, &'static str, String)>);

impl PublishedVersions {
    fn detail(
        &self,
        project_id: &str,
        version_id: &str,
    ) -> Option<oneclient_content::packages::VersionDetail> {
        let (_, published, sha1) = self.0.iter().find(|(id, _, _)| *id == version_id)?;
        Some(oneclient_content::packages::VersionDetail {
            version_id: version_id.to_string(),
            project_id: project_id.to_string(),
            name: version_id.to_string(),
            version_number: version_id.to_string(),
            changelog: None,
            game_versions: vec!["1.21.1".to_string()],
            loaders: vec![GameLoader::Fabric],
            published: chrono::DateTime::parse_from_rfc3339(published)
                .unwrap()
                .to_utc(),
            downloads: 0,
            files: vec![oneclient_content::packages::VersionFile {
                sha1: sha1.clone(),
                url: "https://example.invalid/mod.jar".to_string(),
                file_name: format!("{version_id}.jar"),
                primary: true,
                size: 1,
                fingerprint: None,
            }],
            dependencies: Vec::new(),
        })
    }
}

#[async_trait::async_trait]
impl oneclient_content::packages::PackageProvider for PublishedVersions {
    fn id(&self) -> oneclient_common::domain::ProviderId {
        oneclient_common::domain::ProviderId::Modrinth
    }
    async fn search(
        &self,
        _: &oneclient_content::packages::SearchFilters,
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<
        oneclient_content::packages::Page<oneclient_content::packages::ProjectSummary>,
    > {
        unreachable!()
    }
    async fn get_project(
        &self,
        _: &str,
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<oneclient_content::packages::ProjectDetail> {
        unreachable!()
    }
    async fn get_projects(
        &self,
        _: &[String],
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<Vec<oneclient_content::packages::ProjectDetail>> {
        unreachable!()
    }
    async fn list_versions(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<GameLoader>,
        _: usize,
        _: usize,
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<
        oneclient_content::packages::Page<oneclient_content::packages::VersionSummary>,
    > {
        unreachable!()
    }
    async fn get_version(
        &self,
        project_id: &str,
        version_id: &str,
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<oneclient_content::packages::VersionDetail> {
        self.detail(project_id, version_id).ok_or_else(|| {
            oneclient_content::packages::PackageError::ProviderNotRegistered(
                oneclient_common::domain::ProviderId::Modrinth,
            )
            .into()
        })
    }
    async fn get_versions(
        &self,
        _: &[String],
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<Vec<oneclient_content::packages::VersionDetail>> {
        unreachable!()
    }
    async fn lookup_versions(
        &self,
        identities: &[oneclient_content::packages::FileIdentity],
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<oneclient_content::packages::VersionLookup> {
        Ok(identities
            .iter()
            .filter_map(|identity| {
                let (version_id, _, _) = self
                    .0
                    .iter()
                    .find(|(_, _, sha1)| sha1.eq_ignore_ascii_case(&identity.sha1))?;
                Some((
                    identity.sha1.clone(),
                    self.detail("polycompose", version_id)?,
                ))
            })
            .collect())
    }
    async fn latest_for_game_version(
        &self,
        _: &[oneclient_content::packages::InstalledPackage],
        _: &str,
        _: GameLoader,
        _: &oneclient_content::ContentCtx,
    ) -> oneclient_content::ContentResult<
        std::collections::HashMap<String, oneclient_content::packages::VersionDetail>,
    > {
        unreachable!()
    }
}

const COMPOSE_BUNDLE: &str = "Compose Bundle";

async fn cluster_with_recovered_copy(
    state: &LauncherState,
    name: &str,
    copy_version: &'static str,
    copy_published: &'static str,
) -> (Cluster, oneclient_content::ContentCtx, String) {
    use oneclient_common::domain::ProviderId;
    use oneclient_content::bundles::{BundleFile, BundleFileKind, BundleFileType, BundleManifest};

    oneclient_core::dev::seed_bundle_archive(
        state,
        BundleManifest {
            name: COMPOSE_BUNDLE.to_string(),
            version_id: "2".to_string(),
            category: "test".to_string(),
            mc_version: "1.21.1".to_string(),
            loader: GameLoader::Fabric,
            loader_version: "0.16.0".to_string(),
            enabled: true,
            java_version_override: None,
            files: vec![
                BundleFile {
                    enabled: true,
                    hidden: false,
                    path: "mods/hud.jar".to_string(),
                    size: 1,
                    file_type: BundleFileType::Normal,
                    kind: BundleFileKind::Managed {
                        provider: ProviderId::Modrinth,
                        project_id: "hud".to_string(),
                        version_id: "v1".to_string(),
                        sha1: String::new(),
                    },
                },
                BundleFile {
                    enabled: true,
                    hidden: true,
                    path: "mods/polycompose-3.2.1.jar".to_string(),
                    size: 1,
                    file_type: BundleFileType::Normal,
                    kind: BundleFileKind::Managed {
                        provider: ProviderId::Modrinth,
                        project_id: "polycompose".to_string(),
                        version_id: "shipped".to_string(),
                        sha1: "ffffffffffffffffffffffffffffffffffffffff".to_string(),
                    },
                },
            ],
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
    let mods = cluster_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    manifest::save(
        &cluster_dir,
        manifest::MODS_MANIFEST_NAME,
        &MaterializedManifest::new(cluster.id, Vec::new()),
    )
    .await;
    fabric_jar(&mods.join("polycompose-3.1.6.jar"), "polycompose", &[]).await;
    fabric_jar(&mods.join("mine.jar"), "mine", &[]).await;
    fabric_jar(&mods.join("hud.jar"), "hud", &[]).await;
    assert!(sync_cluster_mods(state, cluster.id).await);
    let hud = linked(state, cluster.id, "hud.jar").await;
    oneclient_db::dao::cluster_bundle::track_bundle_artifact(
        &state.services.db,
        cluster.id,
        &hud.hash,
        COMPOSE_BUNDLE,
        "v1",
        "hud",
    )
    .await
    .unwrap();

    let copy = linked(state, cluster.id, "polycompose-3.1.6.jar").await;
    oneclient_db::dao::artifact::upsert_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        "polycompose",
        copy_version,
        &copy.hash,
        "polycompose-3.1.6.jar",
        copy_version,
        None,
        "[]",
        "[]",
    )
    .await
    .unwrap();

    let mut ctx = state.services.content();
    let mut providers = oneclient_content::packages::PackageProviderRegistry::new();
    let mut published = vec![(
        "shipped",
        "2026-12-14T00:00:00Z",
        "ffffffffffffffffffffffffffffffffffffffff".to_string(),
    )];
    if copy_version == "recovered" {
        published.push(("recovered", copy_published, copy.hash.to_uppercase()));
    }
    providers.register(std::sync::Arc::new(PublishedVersions(published)));
    ctx.providers = providers;
    (cluster, ctx, copy.hash)
}

async fn mods_folder(cluster: &Cluster) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(cluster.dir().unwrap().join("mods"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

async fn heal_with(state: &LauncherState, cluster: &Cluster, ctx: &oneclient_content::ContentCtx) {
    oneclient_content::packages::store::backfill_release_dates(ctx).await;
    let archives = state
        .bundles
        .archives_for(ctx, "1.21.1", GameLoader::Fabric)
        .await
        .unwrap();
    oneclient_content::bundles::heal_bundle_activity(cluster.id, &archives, ctx)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_older_copy_with_no_release_date_gives_way_to_the_bundle() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, ctx, hash) = cluster_with_recovered_copy(
        &state,
        "Recovered Copy",
        "recovered",
        "2026-12-01T00:00:00Z",
    )
    .await;
    let before = mods_folder(&cluster).await;

    heal_with(&state, &cluster, &ctx).await;

    let copy = linked(&state, cluster.id, "polycompose-3.1.6.jar").await;
    assert!(!copy.enabled);
    assert!(linked(&state, cluster.id, "mine.jar").await.enabled);
    assert_eq!(before, ["hud.jar", "mine.jar", "polycompose-3.1.6.jar"]);
    assert_eq!(mods_folder(&cluster).await, ["hud.jar", "mine.jar"]);
    let stored = oneclient_db::dao::artifact::get_artifact_by_hash(&state.services.db, &copy.hash)
        .await
        .unwrap()
        .unwrap();
    assert!(
        oneclient_content::packages::store::artifact_absolute_path(&stored.path)
            .unwrap()
            .exists()
    );
    assert_eq!(
        linked(&state, cluster.id, "polycompose-3.1.6.jar")
            .await
            .published_at
            .as_deref(),
        Some("2026-12-01T00:00:00+00:00")
    );
    assert_eq!(
        linked(&state, cluster.id, "polycompose-3.1.6.jar")
            .await
            .hash,
        hash
    );

    let check = oneclient_content::bundles::check_bundle_updates(cluster.id, &state.bundles, &ctx)
        .await
        .unwrap();
    assert!(
        check.additions_available.iter().any(|addition| matches!(
            &addition.new_file.kind,
            oneclient_content::bundles::BundleFileKind::Managed { project_id, .. } if project_id == "polycompose"
        )),
        "{check:?}"
    );
}

#[tokio::test]
async fn a_newer_copy_with_no_release_date_stays_on() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, ctx, _) =
        cluster_with_recovered_copy(&state, "Newer Copy", "recovered", "2026-12-15T00:00:00Z")
            .await;
    let before = mods_folder(&cluster).await;

    heal_with(&state, &cluster, &ctx).await;

    assert!(
        linked(&state, cluster.id, "polycompose-3.1.6.jar")
            .await
            .enabled
    );
    assert!(linked(&state, cluster.id, "mine.jar").await.enabled);
    assert_eq!(mods_folder(&cluster).await, before);
}

#[tokio::test]
async fn a_copy_whose_release_cannot_be_read_stays_on() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, ctx, _) =
        cluster_with_recovered_copy(&state, "Unknown Copy", "unlisted", "2026-12-01T00:00:00Z")
            .await;
    let before = mods_folder(&cluster).await;

    heal_with(&state, &cluster, &ctx).await;

    assert!(
        linked(&state, cluster.id, "polycompose-3.1.6.jar")
            .await
            .enabled
    );
    assert_eq!(
        linked(&state, cluster.id, "polycompose-3.1.6.jar")
            .await
            .published_at,
        None
    );
    assert_eq!(mods_folder(&cluster).await, before);
}

async fn undated_shipped_release(state: &LauncherState) {
    use oneclient_common::domain::ProviderId;
    use oneclient_content::packages::store::{cache_file_path, relative_cache_path};

    let shipped_sha1 = "ffffffffffffffffffffffffffffffffffffffff";
    let cached = cache_file_path(
        ContentType::Mod,
        ProviderId::Modrinth,
        "polycompose",
        "shipped",
        "polycompose-3.2.1.jar",
    )
    .unwrap();
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    std::fs::write(&cached, b"shipped").unwrap();
    oneclient_db::dao::artifact::insert_artifact(
        &state.services.db,
        shipped_sha1,
        ContentType::Mod as i64,
        &relative_cache_path(&cached).unwrap(),
        "polycompose-3.2.1.jar",
        Some(7),
    )
    .await
    .unwrap();
    oneclient_db::dao::artifact::upsert_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        "polycompose",
        "shipped",
        shipped_sha1,
        "polycompose-3.2.1.jar",
        "shipped",
        None,
        "[]",
        "[]",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_newer_copy_stays_on_when_the_shipped_release_has_no_date() {
    use oneclient_common::domain::ProviderId;

    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, ctx, _) = cluster_with_recovered_copy(
        &state,
        "Undated Shipped",
        "recovered",
        "2026-12-15T00:00:00Z",
    )
    .await;
    undated_shipped_release(&state).await;

    heal_with(&state, &cluster, &ctx).await;

    assert!(
        linked(&state, cluster.id, "polycompose-3.1.6.jar")
            .await
            .enabled
    );
    let shipped = oneclient_db::dao::artifact::get_provider_release(
        &state.services.db,
        ProviderId::Modrinth as i64,
        "polycompose",
        "shipped",
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        shipped.published_at.as_deref(),
        Some("2026-12-14T00:00:00+00:00")
    );
}

#[tokio::test]
async fn a_newer_copy_stays_on_when_the_shipped_release_is_not_found() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mut ctx, hash) = cluster_with_recovered_copy(
        &state,
        "Unlisted Shipped",
        "recovered",
        "2026-12-15T00:00:00Z",
    )
    .await;
    undated_shipped_release(&state).await;
    let mut providers = oneclient_content::packages::PackageProviderRegistry::new();
    providers.register(std::sync::Arc::new(PublishedVersions(vec![(
        "recovered",
        "2026-12-15T00:00:00Z",
        hash,
    )])));
    ctx.providers = providers;

    heal_with(&state, &cluster, &ctx).await;

    let copy = linked(&state, cluster.id, "polycompose-3.1.6.jar").await;
    assert!(copy.enabled);
    assert_eq!(copy.published_at, None);
}
