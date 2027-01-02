mod common;
use oneclient_cluster::Cluster;
use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::store::manifest::{self, ManifestEntry, MaterializedManifest};
use oneclient_content::packages::store::{
    artifact_absolute_path, cache_local_file, download_external,
};
use oneclient_content::packages::types::ExternalFile;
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
    let kept = manifest::load(&cluster_dir, manifest::MODS_MANIFEST_NAME)
        .await
        .unwrap();
    assert_eq!(kept.entries.len(), 1);
    assert!(kept.lists(&previous.entries[0]));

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
    let json = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"{version}"}}"#);
    common::write_archive(path, vec![("fabric.mod.json", json.into_bytes())]).await;
}

async fn swap_cluster(state: &LauncherState, name: &str) -> (Cluster, std::path::PathBuf) {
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
    (cluster, mods)
}

async fn cards(state: &LauncherState, cluster_id: i64) -> Vec<(String, bool)> {
    let mut cards: Vec<(String, bool)> =
        PackageStore::list_linked_artifacts(cluster_id, &state.services.content())
            .await
            .unwrap()
            .into_iter()
            .map(|link| (link.cluster_file_name, link.enabled))
            .collect();
    cards.sort();
    cards
}

fn card(name: &str, enabled: bool) -> (String, bool) {
    (name.to_owned(), enabled)
}

async fn cached_jar(state: &LauncherState, hash: &str) -> std::path::PathBuf {
    let row = oneclient_db::dao::artifact::get_artifact_by_hash(&state.services.db, hash)
        .await
        .unwrap()
        .unwrap();
    oneclient_content::packages::store::artifact_absolute_path(&row.path).unwrap()
}

fn files_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn swapping_builds_by_hand_leaves_one_card() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = swap_cluster(&state, "Swap").await;
    let mut builds = Vec::new();

    versioned_jar(&mods.join("other.jar"), "other", "1.0.0").await;
    versioned_jar(&mods.join("polydium-fse1.jar"), "polydium", "1.4.30-fse1").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    builds.push(linked(&state, cluster.id, "polydium-fse1.jar").await.hash);

    std::fs::remove_file(mods.join("other.jar")).unwrap();
    std::fs::remove_file(mods.join("polydium-fse1.jar")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("other.jar", false), card("polydium-fse1.jar", false)]
    );

    versioned_jar(&mods.join("polydium-fse2.jar"), "polydium", "1.4.30-fse2").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    builds.push(linked(&state, cluster.id, "polydium-fse2.jar").await.hash);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("other.jar", false), card("polydium-fse2.jar", true)]
    );

    std::fs::remove_file(mods.join("polydium-fse2.jar")).unwrap();
    versioned_jar(&mods.join("polydium-fse3.jar"), "polydium", "1.4.30-fse3").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    builds.push(linked(&state, cluster.id, "polydium-fse3.jar").await.hash);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("other.jar", false), card("polydium-fse3.jar", true)]
    );

    std::fs::remove_file(mods.join("polydium-fse3.jar")).unwrap();
    versioned_jar(&mods.join("polydium-fse3.jar"), "polydium", "1.4.30-fse4").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    builds.push(linked(&state, cluster.id, "polydium-fse3.jar").await.hash);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("other.jar", false), card("polydium-fse3.jar", true)]
    );

    std::fs::remove_file(mods.join("polydium-fse3.jar")).unwrap();
    versioned_jar(&mods.join("polydium-fse5.jar"), "polydium", "1.4.30-fse5").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    builds.push(linked(&state, cluster.id, "polydium-fse5.jar").await.hash);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("other.jar", false), card("polydium-fse5.jar", true)]
    );

    assert_eq!(builds.len(), 5);
    assert_eq!(
        builds
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
    for hash in &builds {
        assert!(
            cached_jar(&state, hash).await.exists(),
            "no cached build is deleted"
        );
    }
    assert_eq!(files_in(&mods), vec!["polydium-fse5.jar"]);
}

#[tokio::test]
async fn copying_the_new_build_in_before_deleting_the_old_one_leaves_one_card() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = swap_cluster(&state, "Copy First").await;

    versioned_jar(&mods.join("polydium-a.jar"), "polydium", "a").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    versioned_jar(&mods.join("polydium-b.jar"), "polydium", "b").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("polydium-a.jar", true), card("polydium-b.jar", true)]
    );

    std::fs::remove_file(mods.join("polydium-a.jar")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("polydium-b.jar", true)]
    );
    assert_eq!(files_in(&mods), vec!["polydium-b.jar"]);
}

#[tokio::test]
async fn a_build_switched_off_in_the_launcher_survives_a_new_build_added_by_hand() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = swap_cluster(&state, "Switched Off").await;
    let ctx = state.services.content();

    versioned_jar(&mods.join("polydium-a.jar"), "polydium", "a").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    let a = linked(&state, cluster.id, "polydium-a.jar").await.hash;
    PackageStore::set_artifact_enabled_to(cluster.id, &a, false, &ctx)
        .await
        .unwrap();
    assert!(!mods.join("polydium-a.jar").exists());

    versioned_jar(&mods.join("polydium-b.jar"), "polydium", "b").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("polydium-a.jar", false), card("polydium-b.jar", true)]
    );
    assert_eq!(files_in(&mods), vec!["polydium-b.jar"]);
}

#[tokio::test]
async fn a_build_put_back_by_hand_then_switched_off_in_the_launcher_is_kept() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = swap_cluster(&state, "Put Back").await;
    let ctx = state.services.content();

    versioned_jar(&mods.join("polydium-a.jar"), "polydium", "a").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    let a = linked(&state, cluster.id, "polydium-a.jar").await.hash;
    let kept = std::fs::read(mods.join("polydium-a.jar")).unwrap();

    std::fs::remove_file(mods.join("polydium-a.jar")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    std::fs::write(mods.join("polydium-a.jar"), &kept).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert!(linked(&state, cluster.id, "polydium-a.jar").await.enabled);

    PackageStore::set_artifact_enabled_to(cluster.id, &a, false, &ctx)
        .await
        .unwrap();
    assert!(!mods.join("polydium-a.jar").exists());
    versioned_jar(&mods.join("polydium-b.jar"), "polydium", "b").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("polydium-a.jar", false), card("polydium-b.jar", true)]
    );
}

#[tokio::test]
async fn a_different_mod_added_by_hand_keeps_the_removed_card() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = swap_cluster(&state, "Different Mod").await;

    versioned_jar(&mods.join("polydium.jar"), "polydium", "a").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    std::fs::remove_file(mods.join("polydium.jar")).unwrap();
    versioned_jar(&mods.join("sodium.jar"), "sodium", "a").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("polydium.jar", false), card("sodium.jar", true)]
    );
}

#[tokio::test]
async fn a_bundle_build_removed_by_hand_survives_a_new_build_added_by_hand() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = library_cluster(&state, "Bundle Swap", &[("polydium", false, &[])]).await;
    let mods = cluster.dir().unwrap().join("mods");

    std::fs::remove_file(mods.join("polydium.jar")).unwrap();
    versioned_jar(&mods.join("polydium-fse.jar"), "polydium", "1.4.30-fse").await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(
        cards(&state, cluster.id).await,
        vec![card("polydium-fse.jar", true), card("polydium.jar", false)]
    );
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
async fn a_mod_deleted_by_hand_is_not_parked_back_when_linked() {
    deleted_mod_is_not_parked_back(false).await;
}

#[tokio::test]
async fn a_mod_deleted_by_hand_is_not_parked_back_when_copied() {
    deleted_mod_is_not_parked_back(true).await;
}

async fn deleted_mod_is_not_parked_back(copy_mod_files: bool) {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = library_cluster(
        &state,
        if copy_mod_files {
            "Deleted Copies"
        } else {
            "Deleted Links"
        },
        &[("deleted", false, &[]), ("renamed", false, &[])],
    )
    .await;
    let game_dir = cluster.game_dir().unwrap();
    let mods = cluster.dir().unwrap().join("mods");
    let launch = || async {
        materialize_content(
            &state.services,
            &state.bundles,
            &cluster,
            &game_dir,
            true,
            copy_mod_files,
        )
        .await
        .unwrap();
    };
    launch().await;

    std::fs::remove_file(mods.join("deleted.jar")).unwrap();
    std::fs::rename(mods.join("renamed.jar"), mods.join("renamed.jar.disabled")).unwrap();

    for _ in 0..2 {
        launch().await;
        assert!(!mods.join("deleted.jar").exists());
        assert!(
            !mods.join("deleted.jar.disabled").exists(),
            "a mod deleted by hand is not parked back"
        );
        assert!(!mods.join("renamed.jar").exists());
        assert!(mods.join("renamed.jar.disabled").exists());
    }
    assert!(
        !linked(&state, cluster.id, "deleted.jar").await.enabled,
        "a mod deleted by hand keeps its card"
    );

    let hash = linked(&state, cluster.id, "deleted.jar").await.hash;
    PackageStore::set_artifact_enabled_to(cluster.id, &hash, true, &state.services.content())
        .await
        .unwrap();
    launch().await;
    assert!(
        mods.join("deleted.jar").exists(),
        "switching it back on in the launcher restores it"
    );
    dematerialize_content(&state.services, &cluster, &game_dir)
        .await
        .unwrap();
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

#[tokio::test]
async fn importing_a_file_again_replaces_a_damaged_cached_copy() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();

    let scratch = polyio::tempdir().await.unwrap();
    let source = scratch.dir_path().join("pack.zip");
    std::fs::write(&source, jar("modpack")).unwrap();

    let row = cache_local_file(&source, ContentType::Modpack, &ctx)
        .await
        .unwrap();
    let cached = artifact_absolute_path(&row.path).unwrap();
    std::fs::write(&cached, b"PK").unwrap();

    let again = cache_local_file(&source, ContentType::Modpack, &ctx)
        .await
        .unwrap();
    assert_eq!(again.hash, row.hash);
    assert_eq!(
        std::fs::read(artifact_absolute_path(&again.path).unwrap()).unwrap(),
        jar("modpack")
    );
}

#[tokio::test]
async fn importing_a_file_again_under_another_name_removes_the_damaged_copy() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();

    let scratch = polyio::tempdir().await.unwrap();
    let source = scratch.dir_path().join("pack.zip");
    std::fs::write(&source, jar("modpack")).unwrap();
    let row = cache_local_file(&source, ContentType::Modpack, &ctx)
        .await
        .unwrap();
    let damaged = artifact_absolute_path(&row.path).unwrap();
    std::fs::write(&damaged, b"PK").unwrap();

    let renamed = scratch.dir_path().join("renamed.zip");
    std::fs::write(&renamed, jar("modpack")).unwrap();
    let again = cache_local_file(&renamed, ContentType::Modpack, &ctx)
        .await
        .unwrap();

    let replacement = artifact_absolute_path(&again.path).unwrap();
    assert_ne!(replacement, damaged);
    assert!(!damaged.exists());
    assert_eq!(std::fs::read(replacement).unwrap(), jar("modpack"));
}

#[tokio::test]
async fn importing_a_file_again_with_only_its_case_changed_keeps_the_new_copy() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();

    let scratch = polyio::tempdir().await.unwrap();
    let source = scratch.dir_path().join("pack.zip");
    std::fs::write(&source, jar("modpack")).unwrap();
    let row = cache_local_file(&source, ContentType::Modpack, &ctx)
        .await
        .unwrap();
    std::fs::write(artifact_absolute_path(&row.path).unwrap(), b"PK").unwrap();

    let other = polyio::tempdir().await.unwrap();
    let recased = other.dir_path().join("Pack.zip");
    std::fs::write(&recased, jar("modpack")).unwrap();
    let again = cache_local_file(&recased, ContentType::Modpack, &ctx)
        .await
        .unwrap();

    assert_eq!(again.hash, row.hash);
    assert_eq!(
        std::fs::read(artifact_absolute_path(&again.path).unwrap()).unwrap(),
        jar("modpack")
    );
}

#[tokio::test]
async fn downloading_an_external_file_replaces_a_damaged_cached_copy() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();

    let scratch = polyio::tempdir().await.unwrap();
    let source = scratch.dir_path().join("extra.jar");
    std::fs::write(&source, jar("extra")).unwrap();
    let row = cache_local_file(&source, ContentType::Mod, &ctx)
        .await
        .unwrap();
    let damaged = artifact_absolute_path(&row.path).unwrap();
    std::fs::write(&damaged, b"PK").unwrap();

    let file = ExternalFile {
        name: "extra.jar".into(),
        url: common::serve(jar("extra"), jar("extra").len()).await,
        sha1: row.hash.clone(),
        size: jar("extra").len() as u64,
        content_type: ContentType::Mod,
    };
    let downloaded = download_external(&file, false, None, None, &ctx)
        .await
        .unwrap();

    let replacement = artifact_absolute_path(&downloaded.path).unwrap();
    assert_eq!(downloaded.hash, row.hash);
    assert_ne!(replacement, damaged);
    assert!(!damaged.exists());
    assert_eq!(std::fs::read(replacement).unwrap(), jar("extra"));
}

const OLD_MODS: [&str; 4] = ["alpha", "beta", "gamma", "delta"];

async fn old_mods_cluster(state: &LauncherState, name: &str) -> (Cluster, std::path::PathBuf) {
    let cluster = library_cluster(
        state,
        name,
        &[
            ("alpha", false, &[]),
            ("beta", false, &[]),
            ("gamma", false, &[]),
            ("delta", false, &[]),
            ("library", true, &[]),
        ],
    )
    .await;
    let mods = cluster.dir().unwrap().join("mods");
    (cluster, mods)
}

fn delete_all_jars(mods: &std::path::Path) {
    for entry in std::fs::read_dir(mods).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "jar") {
            std::fs::remove_file(path).unwrap();
        }
    }
}

async fn launch(state: &LauncherState, cluster: &Cluster, copy_mod_files: bool) -> bool {
    materialize_content(
        &state.services,
        &state.bundles,
        cluster,
        &cluster.game_dir().unwrap(),
        true,
        copy_mod_files,
    )
    .await
    .is_ok()
}

async fn assert_old_mods(
    state: &LauncherState,
    cluster: &Cluster,
    mods: &std::path::Path,
    on: bool,
) {
    for name in OLD_MODS {
        let file = format!("{name}.jar");
        assert_eq!(linked(state, cluster.id, &file).await.enabled, on, "{file}");
        assert_eq!(mods.join(&file).exists(), on, "{file} on disk");
        assert!(
            !mods.join(format!("{file}.disabled")).exists(),
            "{file} is not parked"
        );
    }
}

async fn swapping_every_mod_while_closed(name: &str, copy_mod_files: bool) {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = old_mods_cluster(&state, name).await;
    assert!(launch(&state, &cluster, copy_mod_files).await);
    assert_old_mods(&state, &cluster, &mods, true).await;

    delete_all_jars(&mods);
    fabric_jar(&mods.join("mine.jar"), "mine", &[]).await;

    for _ in 0..2 {
        assert!(launch(&state, &cluster, copy_mod_files).await);
        assert_old_mods(&state, &cluster, &mods, false).await;
        assert!(mods.join("mine.jar").exists());
        assert!(linked(&state, cluster.id, "mine.jar").await.enabled);
        assert!(
            mods.join("library.jar").exists(),
            "a hidden bundle library still comes back"
        );
    }
}

#[tokio::test]
async fn swapping_every_linked_mod_while_the_launcher_is_closed_sticks() {
    swapping_every_mod_while_closed("Swap Links", false).await;
}

#[tokio::test]
async fn swapping_every_copied_mod_while_the_launcher_is_closed_sticks() {
    swapping_every_mod_while_closed("Swap Copies", true).await;
}

#[tokio::test]
async fn swapping_every_mod_sticks_when_a_sync_sees_the_folder_empty() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = old_mods_cluster(&state, "Swap Open").await;

    delete_all_jars(&mods);
    for _ in 0..2 {
        assert!(!sync_cluster_mods(&state, cluster.id).await);
        for name in OLD_MODS {
            assert!(
                linked(&state, cluster.id, &format!("{name}.jar"))
                    .await
                    .enabled,
                "an empty folder alone switches nothing off"
            );
        }
    }

    fabric_jar(&mods.join("mine.jar"), "mine", &[]).await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert_old_mods(&state, &cluster, &mods, false).await;

    assert!(launch(&state, &cluster, false).await);
    assert_old_mods(&state, &cluster, &mods, false).await;
    assert!(mods.join("mine.jar").exists());
}

#[tokio::test]
async fn an_emptied_folder_that_gets_its_own_mods_back_ends_with_all_of_them_on() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = old_mods_cluster(&state, "Restored").await;
    let backup: Vec<(std::path::PathBuf, Vec<u8>)> = OLD_MODS
        .iter()
        .map(|name| mods.join(format!("{name}.jar")))
        .map(|path| (path.clone(), std::fs::read(&path).unwrap()))
        .collect();

    delete_all_jars(&mods);
    sync_cluster_mods(&state, cluster.id).await;
    for (path, bytes) in backup {
        std::fs::write(path, bytes).unwrap();
        sync_cluster_mods(&state, cluster.id).await;
    }

    assert_old_mods(&state, &cluster, &mods, true).await;
}

#[tokio::test]
async fn a_hard_linked_jar_overwritten_in_place_with_the_same_size_is_a_new_mod() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = swap_cluster(&state, "Hard Link").await;
    let placed = mods.join("linked.jar");
    std::fs::write(&placed, jar("old")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);

    let old = linked(&state, cluster.id, "linked.jar").await.hash;
    std::fs::remove_file(&placed).unwrap();
    std::fs::hard_link(cached_jar(&state, &old).await, &placed).unwrap();
    assert!(!sync_cluster_mods(&state, cluster.id).await);

    std::fs::write(&placed, jar("new")).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    let links = PackageStore::list_linked_artifacts(cluster.id, &state.services.content())
        .await
        .unwrap();
    let on: Vec<_> = links
        .iter()
        .filter(|link| link.enabled && link.cluster_file_name == "linked.jar")
        .collect();
    assert_eq!(on.len(), 1);
    assert_ne!(on[0].hash, old);
    assert_eq!(std::fs::read(&placed).unwrap(), jar("new"));
}

fn swap_content_behind_the_stamp(path: &std::path::Path) {
    let modified = std::fs::metadata(path).unwrap().modified().unwrap();
    let mut bytes = std::fs::read(path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(path, bytes).unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
}

#[tokio::test]
async fn an_unchanged_copied_jar_is_not_hashed_again() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = forge_instance(&state, "Stamped Copies").await;
    assert!(forge_launch(&state, &cluster, true).await);
    let old = linked(&state, cluster.id, "alpha.jar").await.hash;

    let placed = mods.join("alpha.jar");
    swap_content_behind_the_stamp(&placed);
    assert!(!sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(linked(&state, cluster.id, "alpha.jar").await.hash, old);

    let edited = std::fs::read(&placed).unwrap();
    std::fs::remove_file(&placed).unwrap();
    std::fs::write(&placed, edited).unwrap();
    assert!(sync_cluster_mods(&state, cluster.id).await);
    let links = PackageStore::list_linked_artifacts(cluster.id, &state.services.content())
        .await
        .unwrap();
    assert!(
        links
            .iter()
            .any(|link| link.enabled && link.cluster_file_name == "alpha.jar" && link.hash != old),
        "a new date makes the jar count as changed"
    );
}

#[tokio::test]
async fn an_unchanged_hard_linked_jar_is_not_hashed_again() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = forge_instance(&state, "Stamped Links").await;
    let old = linked(&state, cluster.id, "alpha.jar").await.hash;
    let placed = mods.join("alpha.jar");
    std::fs::remove_file(&placed).unwrap();
    std::fs::hard_link(cached_jar(&state, &old).await, &placed).unwrap();
    assert!(!sync_cluster_mods(&state, cluster.id).await);

    swap_content_behind_the_stamp(&placed);
    assert!(!sync_cluster_mods(&state, cluster.id).await);
    assert_eq!(linked(&state, cluster.id, "alpha.jar").await.hash, old);
}

#[tokio::test]
async fn a_mod_put_back_as_disabled_after_the_folder_was_seen_empty_stays_off() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = old_mods_cluster(&state, "Back Disabled").await;
    let alpha = std::fs::read(mods.join("alpha.jar")).unwrap();

    delete_all_jars(&mods);
    sync_cluster_mods(&state, cluster.id).await;
    std::fs::write(mods.join("alpha.jar.disabled"), &alpha).unwrap();

    for _ in 0..2 {
        assert!(launch(&state, &cluster, false).await);
        assert!(!linked(&state, cluster.id, "alpha.jar").await.enabled);
        assert!(!mods.join("alpha.jar").exists());
        assert_eq!(
            std::fs::read(mods.join("alpha.jar.disabled")).unwrap(),
            alpha
        );
        assert!(linked(&state, cluster.id, "beta.jar").await.enabled);
        assert!(mods.join("beta.jar").exists());
    }
}

#[tokio::test]
async fn an_emptied_folder_is_filled_again_on_launch_when_nothing_was_added() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = old_mods_cluster(&state, "Emptied").await;

    delete_all_jars(&mods);
    sync_cluster_mods(&state, cluster.id).await;
    assert!(launch(&state, &cluster, false).await);
    assert_old_mods(&state, &cluster, &mods, true).await;

    std::fs::remove_dir_all(&mods).unwrap();
    assert!(!sync_cluster_mods(&state, cluster.id).await);
    assert!(launch(&state, &cluster, false).await);
    assert_old_mods(&state, &cluster, &mods, true).await;
}

#[tokio::test]
async fn jars_from_a_launch_that_failed_halfway_do_not_switch_the_rest_off() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = old_mods_cluster(&state, "Half Placed").await;

    delete_all_jars(&mods);
    sync_cluster_mods(&state, cluster.id).await;
    let blocker = mods.join(".delta.jar.oneclient-tmp");
    std::fs::create_dir_all(blocker.join("held")).unwrap();
    assert!(!launch(&state, &cluster, false).await);
    assert!(
        OLD_MODS
            .iter()
            .any(|name| mods.join(format!("{name}.jar")).exists()),
        "the launch got part of the way"
    );

    sync_cluster_mods(&state, cluster.id).await;
    std::fs::remove_dir_all(blocker).unwrap();
    assert!(launch(&state, &cluster, false).await);
    assert_old_mods(&state, &cluster, &mods, true).await;
}

async fn forge_instance(state: &LauncherState, name: &str) -> (Cluster, std::path::PathBuf) {
    let global = state.settings.read().global_game_settings.clone();
    let mut options = CreateClusterOptions::new(name, "1.20.1", GameLoader::Forge);
    options.kind = oneclient_db::models::ClusterKind::Modded;
    let cluster = state.clusters.create(&global, options).await.unwrap();
    assert!(cluster.is_isolated());

    let game_dir = cluster.game_dir().unwrap();
    let mods = game_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::create_dir_all(game_dir.join("resourcepacks")).unwrap();
    std::fs::write(game_dir.join("resourcepacks/pack.zip"), jar("pack")).unwrap();
    for id in OLD_MODS {
        fabric_jar(&mods.join(format!("{id}.jar")), id, &[]).await;
    }
    assert!(forge_launch(state, &cluster, false).await);
    assert_old_mods(state, &cluster, &mods, true).await;
    (cluster, mods)
}

async fn forge_launch(state: &LauncherState, cluster: &Cluster, copy_mod_files: bool) -> bool {
    let game_dir = cluster.game_dir().unwrap();
    let launched = materialize_content(
        &state.services,
        &state.bundles,
        cluster,
        &game_dir,
        false,
        copy_mod_files,
    )
    .await
    .is_ok();
    assert!(
        game_dir.join("resourcepacks/pack.zip").exists()
            && manifest::load(&game_dir, manifest::MANIFEST_NAME)
                .await
                .unwrap()
                .contains("resourcepacks/pack.zip"),
        "packs share the manifest and stay in it"
    );
    launched
}

#[tokio::test]
async fn a_mod_deleted_from_a_forge_instance_stays_deleted() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = forge_instance(&state, "Forge Delete").await;

    std::fs::remove_file(mods.join("alpha.jar")).unwrap();
    for _ in 0..2 {
        assert!(forge_launch(&state, &cluster, false).await);
        assert!(!mods.join("alpha.jar").exists());
        assert!(!mods.join("alpha.jar.disabled").exists());
        assert!(!linked(&state, cluster.id, "alpha.jar").await.enabled);
        for id in &OLD_MODS[1..] {
            assert!(mods.join(format!("{id}.jar")).exists(), "{id} is untouched");
        }
    }

    fabric_jar(&mods.join("alpha.jar"), "alpha", &[]).await;
    assert!(sync_cluster_mods(&state, cluster.id).await);
    assert!(forge_launch(&state, &cluster, false).await);
    assert_old_mods(&state, &cluster, &mods, true).await;
}

async fn swapping_every_forge_mod(name: &str, copy_mod_files: bool, launcher_open: bool) {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = forge_instance(&state, name).await;
    assert!(forge_launch(&state, &cluster, copy_mod_files).await);

    delete_all_jars(&mods);
    if launcher_open {
        assert!(!sync_cluster_mods(&state, cluster.id).await);
    }
    fabric_jar(&mods.join("mine.jar"), "mine", &[]).await;
    if launcher_open {
        assert!(sync_cluster_mods(&state, cluster.id).await);
        assert_old_mods(&state, &cluster, &mods, false).await;
    }

    for _ in 0..2 {
        assert!(forge_launch(&state, &cluster, copy_mod_files).await);
        assert_old_mods(&state, &cluster, &mods, false).await;
        assert!(mods.join("mine.jar").exists());
        assert!(linked(&state, cluster.id, "mine.jar").await.enabled);
    }
}

#[tokio::test]
async fn swapping_every_linked_mod_of_a_forge_instance_sticks() {
    swapping_every_forge_mod("Forge Links", false, false).await;
}

#[tokio::test]
async fn swapping_every_copied_mod_of_a_forge_instance_sticks() {
    swapping_every_forge_mod("Forge Copies", true, false).await;
}

#[tokio::test]
async fn swapping_every_mod_of_a_forge_instance_with_the_launcher_open_sticks() {
    swapping_every_forge_mod("Forge Open", false, true).await;
}

#[tokio::test]
async fn an_emptied_forge_folder_is_filled_again_on_launch() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = forge_instance(&state, "Forge Emptied").await;

    delete_all_jars(&mods);
    assert!(forge_launch(&state, &cluster, false).await);
    assert_old_mods(&state, &cluster, &mods, true).await;
}

#[tokio::test]
async fn a_forge_mod_renamed_to_disabled_keeps_the_users_file() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = forge_instance(&state, "Forge Renamed").await;

    let parked = mods.join("alpha.jar.disabled");
    std::fs::rename(mods.join("alpha.jar"), &parked).unwrap();
    for _ in 0..2 {
        assert!(forge_launch(&state, &cluster, false).await);
        assert!(parked.exists());
        assert!(!mods.join("alpha.jar").exists());
        assert!(!linked(&state, cluster.id, "alpha.jar").await.enabled);
    }

    std::fs::rename(&parked, mods.join("alpha.jar")).unwrap();
    assert!(forge_launch(&state, &cluster, false).await);
    assert_old_mods(&state, &cluster, &mods, true).await;
}

#[tokio::test]
async fn a_forge_mod_replaced_under_the_same_name_keeps_the_users_build() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = forge_instance(&state, "Forge Replaced").await;

    let path = mods.join("alpha.jar");
    std::fs::remove_file(&path).unwrap();
    versioned_jar(&path, "alpha", "2.0.0").await;
    let mine = std::fs::read(&path).unwrap();

    for _ in 0..2 {
        assert!(forge_launch(&state, &cluster, false).await);
        assert_eq!(std::fs::read(&path).unwrap(), mine);
    }
}

async fn dedicated_forge_launch(state: &LauncherState, cluster: &Cluster) {
    materialize_content(
        &state.services,
        &state.bundles,
        cluster,
        &cluster.game_dir().unwrap(),
        false,
        false,
    )
    .await
    .unwrap();
}

async fn dedicated_forge_instance(
    state: &LauncherState,
    name: &str,
) -> (Cluster, std::path::PathBuf) {
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, "1.20.1", GameLoader::Forge),
        )
        .await
        .unwrap();
    state
        .clusters
        .set_dedicated_dir(cluster.id, true, false)
        .await
        .unwrap();
    assert!(cluster.uses_dedicated_dir() && !cluster.is_isolated());

    let mods = cluster.game_dir().unwrap().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    for id in OLD_MODS {
        fabric_jar(&mods.join(format!("{id}.jar")), id, &[]).await;
    }
    dedicated_forge_launch(state, &cluster).await;
    assert_old_mods(state, &cluster, &mods, true).await;
    (cluster, mods)
}

async fn mod_of_another_instance(state: &LauncherState, jar: &std::path::Path) -> (i64, String) {
    let (other, _) = swap_cluster(state, "Other Instance").await;
    let row = PackageStore::import_local_file(
        jar,
        None,
        ContentType::Mod,
        other.id,
        &state.services.content(),
    )
    .await
    .unwrap();
    (other.id, row.hash)
}

async fn swapping_in_a_cached_jar(name: &str, other_instance_keeps_it: bool) {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = dedicated_forge_instance(&state, name).await;

    delete_all_jars(&mods);
    let mine = mods.join("mine.jar");
    fabric_jar(&mine, "mine", &[]).await;
    let (other, hash) = mod_of_another_instance(&state, &mine).await;
    if !other_instance_keeps_it {
        oneclient_db::dao::artifact::unlink_cluster_artifact(&state.services.db, other, &hash)
            .await
            .unwrap();
    }
    assert!(mine.exists());

    for _ in 0..2 {
        dedicated_forge_launch(&state, &cluster).await;
        assert!(mine.exists());
        assert!(linked(&state, cluster.id, "mine.jar").await.enabled);
        assert_old_mods(&state, &cluster, &mods, false).await;
    }
}

#[tokio::test]
async fn a_dedicated_forge_folder_keeps_a_pasted_jar_that_is_still_cached() {
    swapping_in_a_cached_jar("Forge Cached", false).await;
}

#[tokio::test]
async fn a_dedicated_forge_folder_keeps_a_pasted_jar_another_instance_uses() {
    swapping_in_a_cached_jar("Forge Shared Jar", true).await;
}

#[tokio::test]
async fn swapping_the_mods_of_a_dedicated_forge_folder_back_and_forth_sticks() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = dedicated_forge_instance(&state, "Forge Back And Forth").await;

    delete_all_jars(&mods);
    for id in ["one", "two", "three"] {
        fabric_jar(&mods.join(format!("{id}.jar")), id, &[]).await;
    }
    dedicated_forge_launch(&state, &cluster).await;
    assert_old_mods(&state, &cluster, &mods, false).await;
    assert_eq!(files_in(&mods), ["one.jar", "three.jar", "two.jar"]);

    delete_all_jars(&mods);
    for id in OLD_MODS {
        fabric_jar(&mods.join(format!("{id}.jar")), id, &[]).await;
    }
    for _ in 0..2 {
        dedicated_forge_launch(&state, &cluster).await;
        assert_old_mods(&state, &cluster, &mods, true).await;
        assert_eq!(
            files_in(&mods),
            ["alpha.jar", "beta.jar", "delta.jar", "gamma.jar"]
        );
    }
}

#[tokio::test]
async fn a_cached_build_pasted_over_a_mod_of_a_dedicated_forge_folder_is_kept() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, mods) = dedicated_forge_instance(&state, "Forge Cached Build").await;

    let path = mods.join("alpha.jar");
    std::fs::remove_file(&path).unwrap();
    versioned_jar(&path, "alpha", "2.0.0").await;
    let mine = std::fs::read(&path).unwrap();
    let (_, hash) = mod_of_another_instance(&state, &path).await;

    for _ in 0..2 {
        dedicated_forge_launch(&state, &cluster).await;
        assert_eq!(std::fs::read(&path).unwrap(), mine);
        let on: Vec<_> = PackageStore::list_linked_artifacts(cluster.id, &state.services.content())
            .await
            .unwrap()
            .into_iter()
            .filter(|link| link.cluster_file_name == "alpha.jar" && link.enabled)
            .map(|link| link.hash)
            .collect();
        assert_eq!(on, [hash.as_str()]);
        for id in &OLD_MODS[1..] {
            assert!(mods.join(format!("{id}.jar")).exists(), "{id} is untouched");
        }
    }
}

const OLD_PACKS: [&str; 3] = ["one.zip", "two.zip", "three.zip"];

async fn dedicated_pack_instance(
    state: &LauncherState,
    name: &str,
    folder: &str,
) -> (Cluster, std::path::PathBuf) {
    let (cluster, _) = dedicated_forge_instance(state, name).await;
    let packs = cluster.game_dir().unwrap().join(folder);
    std::fs::create_dir_all(&packs).unwrap();
    for pack in OLD_PACKS {
        std::fs::write(packs.join(pack), jar(&format!("{folder}/{pack}"))).unwrap();
    }
    dedicated_forge_launch(state, &cluster).await;
    assert_old_packs(state, &cluster, &packs, true).await;
    (cluster, packs)
}

async fn assert_old_packs(
    state: &LauncherState,
    cluster: &Cluster,
    packs: &std::path::Path,
    on: bool,
) {
    for pack in OLD_PACKS {
        assert_eq!(linked(state, cluster.id, pack).await.enabled, on, "{pack}");
        assert_eq!(packs.join(pack).exists(), on, "{pack} on disk");
    }
}

fn delete_old_packs(packs: &std::path::Path) {
    for pack in OLD_PACKS {
        std::fs::remove_file(packs.join(pack)).unwrap();
    }
}

#[tokio::test]
async fn swapping_every_pack_of_an_instance_with_its_own_folder_sticks() {
    let _shared_dir = SHARED_DIR.lock().await;
    for folder in ["resourcepacks", "shaderpacks"] {
        let state = oneclient_core::dev::ephemeral_state().await.unwrap();
        let (cluster, packs) = dedicated_pack_instance(&state, folder, folder).await;

        delete_old_packs(&packs);
        let mine = common::real_pack(&packs.join("mine.zip"), folder).await;
        for _ in 0..2 {
            dedicated_forge_launch(&state, &cluster).await;
            assert_old_packs(&state, &cluster, &packs, false).await;
            assert_eq!(std::fs::read(packs.join("mine.zip")).unwrap(), mine);
            assert!(linked(&state, cluster.id, "mine.zip").await.enabled);
        }
    }
}

#[tokio::test]
async fn an_emptied_pack_folder_is_filled_again_when_no_pack_was_added() {
    let _shared_dir = SHARED_DIR.lock().await;
    for folder in ["resourcepacks", "shaderpacks"] {
        let state = oneclient_core::dev::ephemeral_state().await.unwrap();
        let (cluster, packs) = dedicated_pack_instance(&state, folder, folder).await;

        delete_old_packs(&packs);
        std::fs::write(packs.join("half.zip"), b"not a zip").unwrap();
        std::fs::write(packs.join("two (1).zip"), jar(&format!("{folder}/two.zip"))).unwrap();
        common::write_archive(
            &packs.join("backup.zip"),
            vec![
                ("old/pack.mcmeta", b"{}".to_vec()),
                ("old/assets/minecraft/shaders/a.fsh", folder.into()),
            ],
        )
        .await;
        dedicated_forge_launch(&state, &cluster).await;
        assert_old_packs(&state, &cluster, &packs, true).await;
        assert!(packs.join("backup.zip").exists());
    }
}

#[tokio::test]
async fn a_pack_replaced_under_a_name_in_another_case_keeps_the_users_file() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster, packs) = dedicated_pack_instance(&state, "Packs Case", "resourcepacks").await;

    std::fs::remove_file(packs.join("one.zip")).unwrap();
    std::fs::write(packs.join("One.zip"), jar("mine")).unwrap();
    for _ in 0..2 {
        dedicated_forge_launch(&state, &cluster).await;
        assert!(!linked(&state, cluster.id, "one.zip").await.enabled);
        assert!(linked(&state, cluster.id, "One.zip").await.enabled);
        assert!(files_in(&packs).contains(&"One.zip".to_owned()));
        assert_eq!(std::fs::read(packs.join("One.zip")).unwrap(), jar("mine"));
    }
}

async fn assert_replaced_in_another_case(
    state: &LauncherState,
    cluster: &Cluster,
    mods: &std::path::Path,
    mine: &[u8],
) {
    assert!(!linked(state, cluster.id, "alpha.jar").await.enabled);
    assert!(linked(state, cluster.id, "Alpha.jar").await.enabled);
    assert!(files_in(mods).contains(&"Alpha.jar".to_owned()));
    assert_eq!(std::fs::read(mods.join("Alpha.jar")).unwrap(), mine);
}

#[tokio::test]
async fn a_mod_replaced_under_a_name_in_another_case_switches_the_old_one_off() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (isolated, isolated_mods) = forge_instance(&state, "Isolated Case").await;
    let (dedicated, dedicated_mods) = dedicated_forge_instance(&state, "Dedicated Case").await;
    let (fabric, fabric_mods) = old_mods_cluster(&state, "Fabric Case").await;
    assert!(launch(&state, &fabric, false).await);

    for (cluster, mods) in [
        (&isolated, &isolated_mods),
        (&dedicated, &dedicated_mods),
        (&fabric, &fabric_mods),
    ] {
        std::fs::remove_file(mods.join("alpha.jar")).unwrap();
        fabric_jar(&mods.join("Alpha.jar"), "mine", &[]).await;
        let mine = std::fs::read(mods.join("Alpha.jar")).unwrap();

        assert!(sync_cluster_mods(&state, cluster.id).await);
        assert_replaced_in_another_case(&state, cluster, mods, &mine).await;
        for _ in 0..2 {
            if cluster.id == fabric.id {
                assert!(launch(&state, cluster, false).await);
            } else {
                dedicated_forge_launch(&state, cluster).await;
            }
            assert_replaced_in_another_case(&state, cluster, mods, &mine).await;
        }
    }
}

#[tokio::test]
async fn a_jar_pasted_during_a_session_then_switched_off_stays_off() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (forge, forge_mods) = forge_instance(&state, "Forge Session").await;
    let (fabric, fabric_mods) = old_mods_cluster(&state, "Fabric Session").await;
    assert!(launch(&state, &fabric, false).await);

    for (cluster, mods) in [(&forge, &forge_mods), (&fabric, &fabric_mods)] {
        fabric_jar(&mods.join("mine.jar"), "mine", &[]).await;
        import_manual_content(&state.services, cluster, &cluster.game_dir().unwrap()).await;
        let mine = linked(&state, cluster.id, "mine.jar").await;
        assert!(mine.enabled);

        PackageStore::set_artifact_enabled_to(
            cluster.id,
            &mine.hash,
            false,
            &state.services.content(),
        )
        .await
        .unwrap();
        sync_cluster_mods(&state, cluster.id).await;
        assert!(!linked(&state, cluster.id, "mine.jar").await.enabled);
        assert_old_mods(&state, cluster, mods, true).await;
    }
}

#[tokio::test]
async fn a_mod_renamed_into_the_name_of_another_renamed_mod_keeps_both_on() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (forge, forge_mods) = dedicated_forge_instance(&state, "Forge Renames").await;
    let (fabric, fabric_mods) = old_mods_cluster(&state, "Fabric Renames").await;
    let start = |cluster: Cluster| {
        let (state, fabric) = (&state, &fabric);
        async move {
            if cluster.id == fabric.id {
                assert!(launch(state, &cluster, false).await);
            } else {
                dedicated_forge_launch(state, &cluster).await;
            }
        }
    };

    for (cluster, mods) in [(&forge, &forge_mods), (&fabric, &fabric_mods)] {
        start(cluster.clone()).await;
        let read = |name: &str| std::fs::read(mods.join(name)).unwrap();
        let (alpha, gamma) = (read("alpha.jar"), read("gamma.jar"));
        let (beta, delta) = (read("beta.jar"), read("delta.jar"));
        std::fs::rename(mods.join("gamma.jar"), mods.join("backup.jar")).unwrap();
        std::fs::rename(mods.join("alpha.jar"), mods.join("gamma.jar")).unwrap();
        assert_ne!(beta.len(), delta.len());
        // copies write through a link into the cache
        std::fs::write(mods.join("beta-old.jar"), &beta).unwrap();
        std::fs::write(mods.join("beta.jar"), &delta).unwrap();
        std::fs::remove_file(mods.join("delta.jar")).unwrap();

        assert!(sync_cluster_mods(&state, cluster.id).await);
        for _ in 0..2 {
            start(cluster.clone()).await;
            for (name, bytes) in [
                ("gamma.jar", &alpha),
                ("backup.jar", &gamma),
                ("beta-old.jar", &beta),
                ("beta.jar", &delta),
            ] {
                assert!(linked(&state, cluster.id, name).await.enabled, "{name}");
                assert_eq!(&read(name), bytes, "{name}");
            }
        }
    }
}

#[tokio::test]
async fn a_switched_off_mod_renamed_back_during_a_session_comes_on() {
    let _shared_dir = SHARED_DIR.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let mut options = CreateClusterOptions::new("Renamed Back", "1.21.1", GameLoader::Fabric);
    options.kind = oneclient_db::models::ClusterKind::Modded;
    let cluster = state.clusters.create(&global, options).await.unwrap();
    let mods = cluster.dir().unwrap().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    fabric_jar(&mods.join("example.jar"), "example", &[]).await;
    assert!(launch(&state, &cluster, false).await);
    let hash = linked(&state, cluster.id, "example.jar").await.hash;
    PackageStore::set_artifact_enabled_to(cluster.id, &hash, false, &state.services.content())
        .await
        .unwrap();
    assert!(launch(&state, &cluster, false).await);

    std::fs::rename(mods.join("example.jar.disabled"), mods.join("restored.jar")).unwrap();
    // a copy, as the exit import skips links
    let bytes = std::fs::read(mods.join("restored.jar")).unwrap();
    std::fs::remove_file(mods.join("restored.jar")).unwrap();
    std::fs::write(mods.join("restored.jar"), &bytes).unwrap();
    import_manual_content(&state.services, &cluster, &cluster.game_dir().unwrap()).await;

    for _ in 0..2 {
        assert!(launch(&state, &cluster, false).await);
        assert!(linked(&state, cluster.id, "restored.jar").await.enabled);
        assert_eq!(std::fs::read(mods.join("restored.jar")).unwrap(), bytes);
    }
}
