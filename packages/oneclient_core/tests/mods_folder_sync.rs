use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::manifest::{self, MaterializedManifest};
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
        materialize_content(&state.services, &cluster, &game_dir, true, false)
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

async fn fabric_jar(path: &std::path::Path, id: &str, version: &str) {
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
        fabric_jar(&source, id, version).await;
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

    materialize_content(&state.services, &cluster, &game_dir, true, false)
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
    materialize_content(&state.services, &cluster, &game_dir, true, false)
        .await
        .unwrap();
    assert!(
        mods.join("other.jar.disabled").exists(),
        "a mod nothing else provides is parked"
    );

    std::fs::remove_file(mods.join("other.jar.disabled")).unwrap();
    std::fs::write(mods.join("other.jar.disabled"), jar("swapped in")).unwrap();
    sync_cluster_mods(&state, cluster.id).await;
    materialize_content(&state.services, &cluster, &game_dir, true, false)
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
