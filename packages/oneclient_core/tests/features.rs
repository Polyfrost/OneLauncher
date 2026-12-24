#![recursion_limit = "256"]

use std::{collections::HashMap, path::Path, sync::Arc};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::bundles::{BundleFile, BundleFileKind, BundleFileType, BundleManifest};
use oneclient_content::modpacks::MODPACK_BUNDLE_NAME;
use oneclient_content::packages::types::{
    ExternalFile, InstalledPackage, Page, ProjectDetail, ProjectSummary, SearchFilters,
    VersionDetail, VersionFile, VersionLookup, VersionSummary,
};
use oneclient_content::packages::{FileIdentity, cached_project_detail, provider::PackageProvider};
use oneclient_content::{ContentCtx, ContentResult};
use oneclient_core::LauncherState;
use oneclient_core::clusters::features::{
    self, BundleSelection, FeatureSupport, UnsupportedReason,
};
use oneclient_core::clusters::{Cluster, ClusterUpdate, CreateClusterOptions};
use oneclient_db::dao::{
    artifact, cluster_bisect, cluster_bundle, cluster_feature, setting_profile,
};
use oneclient_db::models::ClusterKind;

const VERSION: &str = "1.21.1";
const BUNDLE: &str = "Features fixture";

// The launcher data-dir override is process-wide; each test writes the same catalog archive.
static FIXTURES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn instance(
    state: &LauncherState,
    name: &str,
    loader: GameLoader,
    kind: ClusterKind,
) -> Cluster {
    let global = state.settings.read().global_game_settings.clone();
    state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, VERSION, loader)
                .kind(kind)
                .user_created(true),
        )
        .await
        .unwrap()
}

async fn bundle(state: &LauncherState, files: Vec<BundleFile>) {
    named_bundle(state, BUNDLE, files).await;
}

async fn named_bundle(state: &LauncherState, name: &str, files: Vec<BundleFile>) {
    oneclient_core::dev::seed_bundle_archive(
        state,
        BundleManifest {
            name: name.into(),
            version_id: "1".into(),
            category: name.into(),
            mc_version: VERSION.into(),
            loader: GameLoader::Fabric,
            loader_version: "0.16.0".into(),
            enabled: true,
            java_version_override: None,
            files,
        },
    )
    .await
    .unwrap();

    let archive = oneclient_common::paths::data_dir()
        .unwrap()
        .join(format!("bundles/{name}.mrpack"));
    write_zip(
        &archive,
        &[
            ("overrides/config/edit.txt", b"original"),
            ("overrides/config/remove.txt", b"untouched"),
            ("overrides/config/identical.txt", b"already present"),
        ],
    )
    .await;
}

async fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    tokio::fs::create_dir_all(path.parent().unwrap())
        .await
        .unwrap();
    let output = tokio::fs::File::create(path).await.unwrap();
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(output);
    for (name, bytes) in entries {
        writer
            .write_entry_whole(
                async_zip::ZipEntryBuilder::new((*name).into(), async_zip::Compression::Stored),
                bytes,
            )
            .await
            .unwrap();
    }
    writer.close().await.unwrap();
}

async fn cached_mod(state: &LauncherState, name: &str, bytes: &[u8]) -> BundleFile {
    let hash = polyio::sha1_bytes(bytes);
    let relative = format!("artifacts/{name}");
    let path = oneclient_common::paths::data_dir().unwrap().join(&relative);
    tokio::fs::create_dir_all(path.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&path, bytes).await.unwrap();
    artifact::insert_artifact(
        &state.services.db,
        &hash,
        ContentType::Mod as i64,
        &relative,
        name,
        Some(bytes.len() as i64),
    )
    .await
    .unwrap();
    BundleFile {
        enabled: true,
        hidden: false,
        path: format!("mods/{name}"),
        size: bytes.len() as u64,
        file_type: BundleFileType::Normal,
        kind: BundleFileKind::External {
            file: ExternalFile {
                name: name.into(),
                url: "http://127.0.0.1:1/offline".into(),
                sha1: hash,
                size: bytes.len() as u64,
                content_type: ContentType::Mod,
            },
            id: None,
            meta: None,
        },
    }
}

fn hash(file: &BundleFile) -> &str {
    match &file.kind {
        BundleFileKind::External { file, .. } => &file.sha1,
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn replacing_a_feature_jar_by_name_survives_disable_and_resync() {
    use oneclient_content::packages::store::manifest::{
        self, MODS_MANIFEST_NAME, ManifestEntry, MaterializedManifest,
    };

    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(
        &state,
        "Replacement",
        GameLoader::Fabric,
        ClusterKind::Modded,
    )
    .await;
    let shipped = cached_mod(&state, "added.jar", b"feature bytes").await;
    bundle(&state, vec![shipped.clone()]).await;
    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();

    let dir = cluster.dir().unwrap();
    let file = dir.join(&shipped.path);
    tokio::fs::create_dir_all(file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&file, b"feature bytes").await.unwrap();
    let entry = ManifestEntry {
        path: shipped.path.clone(),
        hash: hash(&shipped).to_owned(),
        stamp: None,
    };
    manifest::save(
        &dir,
        MODS_MANIFEST_NAME,
        &MaterializedManifest::new(cluster.id, vec![entry]),
    )
    .await;
    write_zip(
        &file,
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"replacement","version":"1.0.0"}"#,
        )],
    )
    .await;
    let replacement = tokio::fs::read(&file).await.unwrap();
    features::disable(&state, cluster.id).await.unwrap();
    assert_eq!(tokio::fs::read(&file).await.unwrap(), replacement);
    assert!(
        !manifest::load(&dir, MODS_MANIFEST_NAME)
            .await
            .unwrap()
            .contains(&shipped.path)
    );
    oneclient_core::game::sync_cluster_mods(&state, cluster.id).await;
    assert_eq!(tokio::fs::read(&file).await.unwrap(), replacement);
    let linked = artifact::get_cluster_artifact(
        &state.services.db,
        cluster.id,
        &polyio::sha1_bytes(&replacement),
    )
    .await
    .unwrap();
    assert!(linked.is_some());
}

#[tokio::test]
async fn turning_features_offline_off_preserves_preexisting_links_and_edited_files() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(
        &state,
        "Player instance",
        GameLoader::Fabric,
        ClusterKind::Modded,
    )
    .await;
    let db = &state.services.db;
    let original = cached_mod(&state, "same.jar", b"player bytes").await;
    let shipped = cached_mod(&state, "added.jar", b"feature bytes").await;
    let pack = cached_mod(&state, "pack.jar", b"pack bytes").await;
    artifact::link_cluster_artifact(db, cluster.id, hash(&original), "players-name.jar")
        .await
        .unwrap();
    oneclient_content::packages::PackageStore::set_artifact_enabled_to(
        cluster.id,
        hash(&original),
        false,
        &state.services.content(),
    )
    .await
    .unwrap();
    artifact::link_cluster_artifact(db, cluster.id, hash(&pack), "pack.jar")
        .await
        .unwrap();
    cluster_bundle::track_bundle_artifact(
        db,
        cluster.id,
        hash(&pack),
        MODPACK_BUNDLE_NAME,
        "1",
        "pack-mod",
    )
    .await
    .unwrap();

    bundle(&state, vec![original.clone(), shipped.clone()]).await;
    let config = cluster.dir().unwrap().join("config");
    tokio::fs::create_dir_all(&config).await.unwrap();
    tokio::fs::write(config.join("identical.txt"), b"already present")
        .await
        .unwrap();

    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();
    assert!(state.clusters.get(cluster.id).await.unwrap().takes_bundles);
    assert!(
        artifact::get_cluster_artifact(db, cluster.id, hash(&shipped))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        cluster_bundle::get_bundle_tracked(db, cluster.id, hash(&original))
            .await
            .unwrap()
            .is_none()
    );
    tokio::fs::write(config.join("edit.txt"), b"player edit")
        .await
        .unwrap();

    // Remove the whole catalog to prove disable does not need archives or a provider.
    tokio::fs::remove_file(
        oneclient_common::paths::data_dir()
            .unwrap()
            .join(format!("bundles/{BUNDLE}.mrpack")),
    )
    .await
    .unwrap();
    sqlx::query("DELETE FROM bundles")
        .execute(db)
        .await
        .unwrap();
    features::disable(&state, cluster.id).await.unwrap();

    let mut links = artifact::list_cluster_artifacts_detailed(db, cluster.id)
        .await
        .unwrap();
    links.sort_by(|a, b| a.cluster_file_name.cmp(&b.cluster_file_name));
    assert_eq!(
        links
            .iter()
            .map(|link| (link.cluster_file_name.as_str(), link.enabled))
            .collect::<Vec<_>>(),
        [("pack.jar", 1), ("players-name.jar", 0)]
    );
    assert!(
        artifact::get_artifact_by_hash(db, hash(&shipped))
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        tokio::fs::read(config.join("edit.txt")).await.unwrap(),
        b"player edit"
    );
    assert_eq!(
        tokio::fs::read(config.join("identical.txt")).await.unwrap(),
        b"already present"
    );
    assert!(!config.join("remove.txt").exists());
    assert!(!state.clusters.get(cluster.id).await.unwrap().takes_bundles);
    assert!(
        !oneclient_cluster::identity::read(&cluster.dir().unwrap())
            .await
            .unwrap()
            .takes_bundles
    );
}

#[tokio::test]
async fn installing_one_bundle_keeps_player_mods_and_owns_only_new_links() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(&state, "Mine", GameLoader::Fabric, ClusterKind::Modded).await;
    let db = &state.services.db;
    let ctx = state.services.content();
    let mine = cached_mod(&state, "mine.jar", b"player bytes").await;
    artifact::link_cluster_artifact(db, cluster.id, hash(&mine), "mine.jar")
        .await
        .unwrap();
    bundle(&state, vec![mine.clone()]).await;
    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();

    let install = || {
        oneclient_content::bundles::install_bundle(cluster.id, BUNDLE, true, &state.bundles, &ctx)
    };
    assert!(install().await.unwrap().is_empty());
    let tracked = || cluster_bundle::get_bundle_tracked(db, cluster.id, hash(&mine));
    assert!(tracked().await.unwrap().is_none(), "still the player's");

    // Deleted by the player and brought back by the bundle: OneClient's now
    artifact::unlink_cluster_artifact(db, cluster.id, hash(&mine))
        .await
        .unwrap();
    assert_eq!(install().await.unwrap(), [hash(&mine).to_string()]);
    assert!(tracked().await.unwrap().is_some());
    features::disable(&state, cluster.id).await.unwrap();
    assert!(
        artifact::get_cluster_artifact(db, cluster.id, hash(&mine))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_failed_download_links_none_of_the_new_files() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(&state, "Partial", GameLoader::Fabric, ClusterKind::Modded).await;
    bundle(&state, vec![]).await;
    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();

    let ready = cached_mod(&state, "ready.jar", b"ready bytes").await;
    let mut missing = ready.clone();
    missing.path = "mods/library.jar".into();
    if let BundleFileKind::External { file, .. } = &mut missing.kind {
        file.name = "library.jar".into();
        file.sha1 = polyio::sha1_bytes(b"never served");
    }
    bundle(&state, vec![missing]).await;
    named_bundle(&state, "Arrived", vec![ready.clone()]).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let missing = oneclient_content::bundles::install_cluster_bundles(
        cluster.id,
        &state.bundles,
        None,
        &state.services.content(),
        Some(deadline),
    )
    .await
    .unwrap();
    // The one that arrived is left out too, so it is named as well
    assert_eq!(missing.names().count(), 2, "{missing:?}");
    assert!(
        artifact::get_cluster_artifact(&state.services.db, cluster.id, hash(&ready))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_second_bundles_copy_of_a_mod_is_not_needed() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(&state, "Twice", GameLoader::Fabric, ClusterKind::Modded).await;
    let with_id = |mut file: BundleFile| {
        if let BundleFileKind::External { id, .. } = &mut file.kind {
            *id = Some("shared-mod".into());
        }
        file
    };
    let first = with_id(cached_mod(&state, "first.jar", b"first bytes").await);
    let mut second = first.clone();
    if let BundleFileKind::External { file, .. } = &mut second.kind {
        file.name = "second.jar".into();
        file.sha1 = polyio::sha1_bytes(b"gone from the server");
    }
    bundle(&state, vec![first.clone()]).await;
    named_bundle(&state, "Second fixture", vec![second]).await;
    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();
    let linked = artifact::list_cluster_artifacts_detailed(&state.services.db, cluster.id)
        .await
        .unwrap();
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].hash, hash(&first));
}

#[tokio::test]
async fn a_feature_mod_an_added_pack_relies_on_stays_with_the_pack() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(&state, "Packed", GameLoader::Fabric, ClusterKind::Modded).await;
    let library = cached_mod(&state, "library.jar", b"library bytes").await;
    bundle(&state, vec![library.clone()]).await;
    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();

    let pack = "modpack:file:pack";
    let list = serde_json::json!([{
        "bundle_name": pack,
        "name": "Pack",
        "version": "1",
        "wanted": [{ "sha1": hash(&library), "package_id": "library", "version_id": "1" }],
    }]);
    let data = cluster.dir().unwrap().join(".oneclient");
    tokio::fs::create_dir_all(&data).await.unwrap();
    tokio::fs::write(data.join("modpacks.json"), list.to_string())
        .await
        .unwrap();
    // Which files the packs rely on can't be read: nothing may go
    tokio::fs::write(data.join("modpacks.json"), "{damaged")
        .await
        .unwrap();
    assert!(features::disable(&state, cluster.id).await.is_err());
    let left = cluster_feature::get(&state.services.db, cluster.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(left.phase, "active", "still plays as before");
    tokio::fs::write(data.join("modpacks.json"), list.to_string())
        .await
        .unwrap();
    features::disable(&state, cluster.id).await.unwrap();
    let kept = cluster_bundle::get_bundle_tracked(&state.services.db, cluster.id, hash(&library))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.bundle_name.as_deref(), Some(pack));
}

#[tokio::test]
async fn vanilla_loader_round_trips_and_built_in_is_always_on() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let shipped = cached_mod(&state, "parked.jar", b"parked bytes").await;
    bundle(&state, vec![shipped.clone()]).await;
    let vanilla = instance(
        &state,
        "Vanilla instance",
        GameLoader::Vanilla,
        ClusterKind::Vanilla,
    )
    .await;
    assert_eq!(
        features::cluster_support(&state, vanilla.id).await.unwrap(),
        FeatureSupport::SupportedWithLoaderSwitch(GameLoader::Fabric)
    );
    assert_eq!(
        features::support_for(&state, VERSION, GameLoader::Vanilla, true).await,
        FeatureSupport::Unsupported(UnsupportedReason::WrongLoader {
            supported: GameLoader::Fabric
        })
    );
    features::enable(&state, vanilla.id, BundleSelection::Defaults)
        .await
        .unwrap();
    assert_eq!(
        state.clusters.get(vanilla.id).await.unwrap().mc_loader,
        GameLoader::Fabric
    );
    // Mod diagnostics own the mods and the loader until they finish
    let db = &state.services.db;
    cluster_bisect::start(db, vanilla.id, &[], "")
        .await
        .unwrap();
    assert!(features::disable(&state, vanilla.id).await.is_err());
    assert_eq!(
        state.clusters.get(vanilla.id).await.unwrap().mc_loader,
        GameLoader::Fabric
    );
    cluster_bisect::end(db, vanilla.id).await.unwrap();
    // A feature mod the player switched off, as a launch leaves it
    oneclient_content::packages::PackageStore::set_artifact_enabled_to(
        vanilla.id,
        hash(&shipped),
        false,
        &state.services.content(),
    )
    .await
    .unwrap();
    let mods = vanilla.game_dir().unwrap().join("mods");
    polyio::create_dir_all(&mods).await.unwrap();
    let parked = mods.join("parked.jar.disabled");
    polyio::write(&parked, b"parked bytes").await.unwrap();
    features::disable(&state, vanilla.id).await.unwrap();
    assert!(!parked.exists());
    assert_eq!(
        state.clusters.get(vanilla.id).await.unwrap().mc_loader,
        GameLoader::Vanilla
    );

    // A mod put in the version's own folder since still needs the loader
    features::enable(&state, vanilla.id, BundleSelection::Defaults)
        .await
        .unwrap();
    let folder = vanilla.game_dir().unwrap().join("mods").join(VERSION);
    polyio::create_dir_all(&folder).await.unwrap();
    polyio::write(folder.join("mine.jar"), b"mod")
        .await
        .unwrap();
    features::disable(&state, vanilla.id).await.unwrap();
    assert_eq!(
        state.clusters.get(vanilla.id).await.unwrap().mc_loader,
        GameLoader::Fabric
    );

    let builtin = instance(
        &state,
        "Built in",
        GameLoader::Fabric,
        ClusterKind::OneClient,
    )
    .await;
    assert_eq!(
        features::cluster_support(&state, builtin.id).await.unwrap(),
        FeatureSupport::BuiltIn
    );
    assert!(features::disable(&state, builtin.id).await.is_err());
    assert!(state.clusters.get(builtin.id).await.unwrap().uses_bundles());
}

#[tokio::test]
async fn java_is_restored_only_when_it_still_matches_the_applied_path() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    bundle(&state, vec![]).await;
    let db = &state.services.db;
    for path in ["original-java", "bundle-java", "player-java"] {
        oneclient_db::dao::java::insert(db, path, 21, "21", "fixture", "x86_64", false, 1)
            .await
            .unwrap();
    }
    for (name, current, expected) in [
        ("Unchanged", "bundle-java", "original-java"),
        ("Edited", "player-java", "player-java"),
    ] {
        let cluster = instance(&state, name, GameLoader::Fabric, ClusterKind::Modded).await;
        let profile = cluster.setting_profile_name.as_deref().unwrap();
        sqlx::query("UPDATE setting_profiles SET java_path = 'original-java' WHERE name = ?")
            .bind(profile)
            .execute(db)
            .await
            .unwrap();
        features::enable(&state, cluster.id, BundleSelection::Defaults)
            .await
            .unwrap();
        cluster_feature::record_java(db, cluster.id, "bundle-java")
            .await
            .unwrap();
        setting_profile::restore_java_if_unchanged(db, profile, "original-java", Some(current))
            .await
            .unwrap();
        features::disable(&state, cluster.id).await.unwrap();
        assert_eq!(
            setting_profile::get_by_name(db, profile)
                .await
                .unwrap()
                .unwrap()
                .java_path
                .as_deref(),
            Some(expected)
        );
    }
}

#[tokio::test]
async fn a_failed_enable_rolls_back_the_loader_and_new_override_files() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut file = cached_mod(&state, "invalid.jar", b"not used").await;
    let BundleFileKind::External {
        file: ref mut external,
        ..
    } = file.kind
    else {
        unreachable!()
    };
    external.sha1 = "invalid".into();
    bundle(&state, vec![file]).await;
    let cluster = instance(
        &state,
        "Failed setup",
        GameLoader::Vanilla,
        ClusterKind::Vanilla,
    )
    .await;
    assert!(
        features::enable(&state, cluster.id, BundleSelection::Defaults)
            .await
            .is_err()
    );
    let after = state.clusters.get(cluster.id).await.unwrap();
    assert!(!after.takes_bundles);
    assert_eq!(after.mc_loader, GameLoader::Vanilla);
    assert!(!after.dir().unwrap().join("config/remove.txt").exists());
    assert!(
        cluster_feature::get(&state.services.db, cluster.id)
            .await
            .unwrap()
            .is_none()
    );
}

struct PackProvider(VersionDetail);

#[async_trait::async_trait]
impl PackageProvider for PackProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Modrinth
    }

    async fn get_project(&self, id: &str, ctx: &ContentCtx) -> ContentResult<ProjectDetail> {
        Ok(cached_project_detail(ctx, self.id(), id, ContentType::Modpack).await)
    }

    async fn get_version(
        &self,
        project: &str,
        version: &str,
        _: &ContentCtx,
    ) -> ContentResult<VersionDetail> {
        assert_eq!(project, self.0.project_id);
        assert_eq!(version, self.0.version_id);
        Ok(self.0.clone())
    }

    async fn search(
        &self,
        _: &SearchFilters,
        _: &ContentCtx,
    ) -> ContentResult<Page<ProjectSummary>> {
        unreachable!()
    }

    async fn get_projects(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<ProjectDetail>> {
        unreachable!()
    }

    async fn list_versions(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<GameLoader>,
        _: usize,
        _: usize,
        _: &ContentCtx,
    ) -> ContentResult<Page<VersionSummary>> {
        unreachable!()
    }

    async fn get_versions(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<VersionDetail>> {
        unreachable!()
    }

    async fn lookup_versions(
        &self,
        _: &[FileIdentity],
        _: &ContentCtx,
    ) -> ContentResult<VersionLookup> {
        unreachable!()
    }

    async fn latest_for_game_version(
        &self,
        _: &[InstalledPackage],
        _: &str,
        _: GameLoader,
        _: &ContentCtx,
    ) -> ContentResult<HashMap<String, VersionDetail>> {
        unreachable!()
    }
}

#[tokio::test]
async fn updating_a_linked_modpack_keeps_features_enabled() {
    let _fixtures = FIXTURES.lock().await;
    let mut state = oneclient_core::dev::ephemeral_state().await.unwrap();
    bundle(&state, vec![]).await;
    let cluster = instance(
        &state,
        "Linked pack",
        GameLoader::Fabric,
        ClusterKind::Modded,
    )
    .await;
    let db = &state.services.db;
    let mut previous = None;
    let mut next = None;
    for version in ["v1", "v2"] {
        let relative = format!("artifacts/{version}.mrpack");
        let path = oneclient_common::paths::data_dir().unwrap().join(&relative);
        let index = serde_json::to_vec(&serde_json::json!({
            "formatVersion": 1,
            "game": "minecraft",
            "versionId": version,
            "name": "Test linked pack",
            "files": [],
            "dependencies": { "minecraft": VERSION, "fabric-loader": "0.16.0" }
        }))
        .unwrap();
        write_zip(&path, &[("modrinth.index.json", &index)]).await;
        let hash = polyio::sha1_file(&path).await.unwrap();
        artifact::insert_artifact(
            db,
            &hash,
            ContentType::Modpack as i64,
            &relative,
            &format!("{version}.mrpack"),
            None,
        )
        .await
        .unwrap();
        artifact::upsert_provider_release(
            db,
            ProviderId::Modrinth as i64,
            "test-pack",
            version,
            &hash,
            "Linked pack",
            version,
            None,
            VERSION,
            "fabric",
        )
        .await
        .unwrap();
        if version == "v1" {
            previous = Some(hash);
        } else {
            next = Some(VersionDetail {
                version_id: version.into(),
                project_id: "test-pack".into(),
                name: "Test linked pack".into(),
                version_number: version.into(),
                changelog: None,
                game_versions: vec![VERSION.into()],
                loaders: vec![GameLoader::Fabric],
                published: chrono::Utc::now(),
                downloads: 0,
                files: vec![VersionFile {
                    sha1: hash,
                    url: "http://127.0.0.1:1/offline".into(),
                    file_name: format!("{version}.mrpack"),
                    primary: true,
                    size: tokio::fs::metadata(&path).await.unwrap().len(),
                    fingerprint: None,
                }],
                dependencies: vec![],
            });
        }
    }
    Arc::get_mut(&mut state)
        .unwrap()
        .services
        .packages
        .register(Arc::new(PackProvider(next.unwrap())));
    state
        .clusters
        .update(
            cluster.id,
            ClusterUpdate {
                linked_modpack_hash: oneclient_common::Patch::Set(previous.unwrap()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let linked = state.clusters.get(cluster.id).await.unwrap();
    if let Some(icon) = linked.modpack_icon_file() {
        tokio::fs::create_dir_all(icon.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(icon, b"fixture").await.unwrap();
    }

    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();
    let updated = oneclient_core::clusters::update_modpack_cluster(&state, cluster.id, "v2", None)
        .await
        .unwrap();
    assert!(updated.cluster.takes_bundles);
}

#[tokio::test]
async fn re_enabling_with_defaults_restores_a_previous_selection() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(
        &state,
        "Pick bundles",
        GameLoader::Fabric,
        ClusterKind::Modded,
    )
    .await;
    let chosen = cached_mod(&state, "chosen.jar", b"chosen content").await;
    let skipped = cached_mod(&state, "skipped.jar", b"skipped content").await;
    bundle(&state, vec![chosen.clone(), skipped.clone()]).await;
    let selection = features::pkg_key(
        features::UNCREATED_CLUSTER,
        BUNDLE,
        &chosen.kind.package_id(),
    );
    features::enable(&state, cluster.id, BundleSelection::Picked(vec![selection]))
        .await
        .unwrap();
    features::disable(&state, cluster.id).await.unwrap();
    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();

    let db = &state.services.db;
    assert!(
        artifact::get_cluster_artifact(db, cluster.id, hash(&chosen))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        artifact::get_cluster_artifact(db, cluster.id, hash(&skipped))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_mod_set_aside_for_the_players_copy_comes_back_after_a_version_change() {
    let _fixtures = FIXTURES.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = instance(&state, "Moved", GameLoader::Fabric, ClusterKind::Modded).await;
    let db = &state.services.db;
    bundle(&state, Vec::new()).await;
    features::enable(&state, cluster.id, BundleSelection::Defaults)
        .await
        .unwrap();
    cluster_feature::record_bundle(db, cluster.id, "Old version")
        .await
        .unwrap();
    for package in ["shipped-again", "gone"] {
        cluster_feature::displace_package(db, cluster.id, "Old version", package)
            .await
            .unwrap();
    }

    cluster_bundle::move_to_bundles(
        db,
        cluster.id,
        &[("Old version".into(), "shipped-again".into(), "New version".into())],
        &HashMap::from([("Old version".into(), "New version".into())]),
        ContentType::Mod as i64,
    )
    .await
    .unwrap();
    // Switching off only takes out mods of the bundles recorded here
    let owners = cluster_feature::bundle_names(db, cluster.id).await.unwrap();
    assert!(owners.iter().any(|name| name == "New version"), "{owners:?}");
    features::disable(&state, cluster.id).await.unwrap();

    let left = cluster_bundle::list_overrides(db, cluster.id)
        .await
        .unwrap();
    assert!(left.is_empty(), "{} left disabled", left.len());
}
