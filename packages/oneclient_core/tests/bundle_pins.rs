use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use chrono::{TimeDelta, Utc};
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::paths::cluster_dir;
use oneclient_content::bundles::{
    BundleFile, BundleFileKind, BundleFileType, BundleManifest, apply_bundle_updates,
    set_artifact_enabled_to,
};
use oneclient_content::packages::provider::PackageProvider;
use oneclient_content::packages::release_migration::{
    ReleaseMigrationDependency, apply_release_migration_dependency,
};
use oneclient_content::packages::store::{cache_file_path, relative_cache_path};
use oneclient_content::packages::types::ExternalFile;
use oneclient_content::packages::types::{
    InstalledPackage, PackageBody, Page, ProjectDetail, ProjectSummary, ReleaseType, SearchFilters,
    VersionDetail, VersionFile, VersionLookup, VersionSummary,
};
use oneclient_content::packages::{FileIdentity, PackageError, PackageStore};
use oneclient_content::{ContentCtx, ContentError, ContentResult};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions};
use oneclient_core::dev::{ephemeral_state, seed_bundle_archive};
use oneclient_core::{
    apply_automatic_package_update, cached_browser_package_updates, refresh_browser_package_updates,
};
use oneclient_db::dao::{artifact as artifact_dao, cluster_bundle as bundle_dao};
use oneclient_db::models::ArtifactRow;
use polyio::sha1_bytes;

const SODIUM: &str = r#"{"id":"sodium","version":"0.8.14+mc1.21.11"}"#;
const SODIUM_NEW: &str = r#"{"id":"sodium","version":"0.8.15+mc1.21.11"}"#;
const REESES: &str = "reeses";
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
    let staged = cached.with_extension(format!("{}.part", uuid::Uuid::new_v4()));
    std::fs::write(&staged, &bytes).unwrap();
    std::fs::rename(&staged, &cached).unwrap();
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
    cluster_of_kind_with_bundle_sodium(state, package_id, ClusterKind::Modded).await
}

async fn cluster_of_kind_with_bundle_sodium(
    state: &Arc<LauncherState>,
    package_id: Option<&str>,
    kind: ClusterKind,
) -> i64 {
    let global = state.settings.read().global_game_settings.clone();
    let name = format!("Pins {}", uuid::Uuid::new_v4().simple());
    let options = CreateClusterOptions::new(&name, "1.21.11", GameLoader::Fabric).kind(kind);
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

fn project(id: &str) -> ProjectDetail {
    ProjectDetail {
        id: id.into(),
        slug: id.into(),
        provider: ProviderId::Modrinth,
        content_type: ContentType::Mod,
        name: "Reese's Sodium Options".into(),
        summary: String::new(),
        author: String::new(),
        members: Vec::new(),
        gallery: Vec::new(),
        body: PackageBody::Raw(String::new()),
        license: None,
        links: Vec::new(),
        version_ids: Vec::new(),
        game_versions: vec!["1.21.11".into()],
        loaders: vec![GameLoader::Fabric],
        icon_url: None,
        created: Utc::now(),
        updated: Utc::now(),
        downloads: 0,
    }
}

fn summary(version: &VersionDetail) -> VersionSummary {
    VersionSummary {
        version_id: version.version_id.clone(),
        project_id: version.project_id.clone(),
        name: version.name.clone(),
        version_number: version.version_number.clone(),
        published: version.published,
        release_type: ReleaseType::Release,
        game_versions: version.game_versions.clone(),
        loaders: version.loaders.clone(),
        downloads: 0,
        file_size: 0,
        dependencies: Vec::new(),
        blocked: false,
    }
}

fn version(project_id: &str, version_id: &str, jar: &ArtifactRow) -> VersionDetail {
    VersionDetail {
        version_id: version_id.into(),
        project_id: project_id.into(),
        name: version_id.into(),
        version_number: version_id.into(),
        changelog: None,
        game_versions: vec!["1.21.11".into()],
        loaders: vec![GameLoader::Fabric],
        published: Utc::now(),
        downloads: 0,
        files: vec![VersionFile {
            sha1: jar.hash.clone(),
            url: "https://invalid.example/never-fetched.jar".into(),
            file_name: jar.file_name.clone(),
            primary: true,
            size: jar.size_bytes.unwrap_or(0) as u64,
            fingerprint: None,
        }],
        dependencies: Vec::new(),
    }
}

struct CachedProvider {
    versions: HashMap<String, VersionDetail>,
}

fn unsupported<T>() -> ContentResult<T> {
    Err(ContentError::InvalidData {
        reason: "not served by the test provider".into(),
    })
}

#[async_trait::async_trait]
impl PackageProvider for CachedProvider {
    fn id(&self) -> ProviderId {
        ProviderId::Modrinth
    }

    async fn search(
        &self,
        _: &SearchFilters,
        _: &ContentCtx,
    ) -> ContentResult<Page<ProjectSummary>> {
        unsupported()
    }

    async fn get_project(&self, project_id: &str, _: &ContentCtx) -> ContentResult<ProjectDetail> {
        Ok(project(project_id))
    }

    async fn get_projects(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<ProjectDetail>> {
        unsupported()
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
        let items: Vec<VersionSummary> = self.versions.values().map(summary).collect();
        Ok(Page {
            offset: 0,
            limit: items.len(),
            total: items.len(),
            items,
        })
    }

    async fn get_version(
        &self,
        _: &str,
        version_id: &str,
        _: &ContentCtx,
    ) -> ContentResult<VersionDetail> {
        self.versions
            .get(version_id)
            .cloned()
            .map_or_else(unsupported, Ok)
    }

    async fn get_versions(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<VersionDetail>> {
        unsupported()
    }

    async fn lookup_versions(
        &self,
        _: &[FileIdentity],
        _: &ContentCtx,
    ) -> ContentResult<VersionLookup> {
        unsupported()
    }

    async fn latest_for_game_version(
        &self,
        _: &[InstalledPackage],
        _: &str,
        _: GameLoader,
        _: &ContentCtx,
    ) -> ContentResult<HashMap<String, VersionDetail>> {
        unsupported()
    }
}

async fn linked(state: &Arc<LauncherState>, cluster_id: i64) -> BTreeSet<String> {
    artifact_dao::list_cluster_artifacts_detailed(&state.services.db, cluster_id)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.hash)
        .collect()
}

async fn install_reeses_224(state: &Arc<LauncherState>, cluster_id: i64) -> ArtifactRow {
    let db = &state.services.db;
    let installed = cache_jar(state, ProviderId::Modrinth, REESES, "2.2.4", PINS_OLD).await;
    artifact_dao::link_cluster_artifact(db, cluster_id, &installed.hash, &installed.file_name)
        .await
        .unwrap();
    artifact_dao::upsert_provider_release(
        db,
        ProviderId::Modrinth as i64,
        REESES,
        "2.2.4",
        &installed.hash,
        "2.2.4",
        "2.2.4",
        None,
        "[]",
        "[]",
    )
    .await
    .unwrap();
    installed
}

async fn released(
    state: &Arc<LauncherState>,
    version_id: &str,
    json: &str,
    age: i64,
) -> VersionDetail {
    let jar = cache_jar(state, ProviderId::Modrinth, REESES, version_id, json).await;
    let mut version = version(REESES, version_id, &jar);
    version.published = Utc::now() - TimeDelta::days(age);
    version
}

async fn install(
    state: &Arc<LauncherState>,
    provider: ProviderId,
    cluster_id: i64,
    jar: &ArtifactRow,
    version_id: &str,
) -> ContentResult<ArtifactRow> {
    install_allowing(state, provider, cluster_id, jar, version_id, false).await
}

async fn install_allowing(
    state: &Arc<LauncherState>,
    provider: ProviderId,
    cluster_id: i64,
    jar: &ArtifactRow,
    version_id: &str,
    skip_compatibility: bool,
) -> ContentResult<ArtifactRow> {
    let mut project = project(REESES);
    project.provider = provider;
    PackageStore::install_to_cluster(
        provider,
        &project,
        &version(REESES, version_id, jar),
        cluster_id,
        skip_compatibility,
        false,
        None,
        &state.services.content(),
    )
    .await
    .map(|(artifact, _)| artifact)
}

async fn move_bundle_sodium_to_0815(state: &Arc<LauncherState>, cluster_id: i64) -> ArtifactRow {
    let db = &state.services.db;
    let sodium = cache_jar(
        state,
        ProviderId::Modrinth,
        "AANobbMI",
        "sodium-0.8.15",
        SODIUM_NEW,
    )
    .await;
    let old_sodium = bundle_dao::list_bundle_tracked(db, cluster_id)
        .await
        .unwrap()[0]
        .hash
        .clone();
    artifact_dao::link_cluster_artifact(db, cluster_id, &sodium.hash, &sodium.file_name)
        .await
        .unwrap();
    bundle_dao::track_bundle_artifact(
        db,
        cluster_id,
        &sodium.hash,
        "Performance",
        "sodium-0.8.15",
        "AANobbMI",
    )
    .await
    .unwrap();
    artifact_dao::unlink_cluster_artifact(db, cluster_id, &old_sodium)
        .await
        .unwrap();
    sodium
}

#[tokio::test]
async fn a_curseforge_mod_pinned_to_another_modrinth_bundle_sodium_is_refused() {
    let state = ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let before = linked(&state, cluster_id).await;

    let pinned_new = cache_jar(&state, ProviderId::CurseForge, "448465", "2.2.7", PINS_NEW).await;
    let refused = install(
        &state,
        ProviderId::CurseForge,
        cluster_id,
        &pinned_new,
        "2.2.7",
    )
    .await;
    assert!(
        refused.as_ref().is_err_and(is_sodium_mismatch),
        "{refused:?}"
    );
    assert_eq!(linked(&state, cluster_id).await, before);

    let pinned_old = cache_jar(&state, ProviderId::CurseForge, "448465", "2.2.4", PINS_OLD).await;
    install(
        &state,
        ProviderId::CurseForge,
        cluster_id,
        &pinned_old,
        "2.2.4",
    )
    .await
    .expect("a pin the bundle meets passes");
}

#[tokio::test]
async fn an_external_bundle_row_is_matched_by_mod_id() {
    let state = ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_bundle_sodium(&state, None).await;

    let pinned_new = cache_jar(&state, ProviderId::Modrinth, REESES, "2.2.7", PINS_NEW).await;
    let refused = install(
        &state,
        ProviderId::Modrinth,
        cluster_id,
        &pinned_new,
        "2.2.7",
    )
    .await;
    assert!(
        refused.as_ref().is_err_and(is_sodium_mismatch),
        "{refused:?}"
    );
}

#[tokio::test]
async fn the_clusters_dependency_overrides_are_applied_before_judging_a_pin() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let cluster = PackageStore::get_cluster(cluster_id, &ctx).await.unwrap();
    let config = cluster_dir(&cluster.folder_name).unwrap().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("fabric_loader_dependencies.json"),
        r#"{"version":1,"overrides":{"reeses-sodium-options":{"-depends":{"sodium":"*"}}}}"#,
    )
    .unwrap();

    let pinned_new = cache_jar(&state, ProviderId::Modrinth, REESES, "2.2.7", PINS_NEW).await;
    install(
        &state,
        ProviderId::Modrinth,
        cluster_id,
        &pinned_new,
        "2.2.7",
    )
    .await
    .expect("the override drops the pin");
}

#[tokio::test]
async fn a_cluster_without_bundle_mods_installs_a_pinned_mod() {
    let state = ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let name = format!("Plain {}", uuid::Uuid::new_v4().simple());
    let options =
        CreateClusterOptions::new(&name, "1.21.11", GameLoader::Fabric).kind(ClusterKind::Modded);
    let cluster = state.clusters.create(&global, options).await.unwrap();

    let pinned_new = cache_jar(&state, ProviderId::Modrinth, REESES, "2.2.7", PINS_NEW).await;
    install(
        &state,
        ProviderId::Modrinth,
        cluster.id,
        &pinned_new,
        "2.2.7",
    )
    .await
    .expect("no bundle, nothing to hold it to");
}

#[tokio::test]
async fn a_refused_automatic_update_is_held_until_the_bundle_moves() {
    let state = ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    install_reeses_224(&state, cluster_id).await;

    let newest = released(&state, "2.2.7", PINS_NEW, 0).await;
    let mut ctx = state.services.content();
    ctx.providers.register(Arc::new(CachedProvider {
        versions: HashMap::from([("2.2.7".into(), newest.clone())]),
    }));

    let check = refresh_browser_package_updates(cluster_id, &ctx)
        .await
        .unwrap();
    let [update] = check.updates.as_slice() else {
        panic!("one update expected: {:?}", check.updates);
    };
    assert_eq!(update.latest_version_id, "2.2.7");
    let before = linked(&state, cluster_id).await;

    let refused = apply_automatic_package_update(update, None, &ctx).await;
    assert!(
        refused.as_ref().is_err_and(is_sodium_mismatch),
        "{refused:?}"
    );
    assert_eq!(linked(&state, cluster_id).await, before);

    let check = refresh_browser_package_updates(cluster_id, &ctx)
        .await
        .unwrap();
    assert!(check.pending().is_empty(), "held, not retried each launch");
    assert!(check.updates[0].held && !check.updates[0].skipped);
    assert!(
        cached_browser_package_updates(cluster_id, &ctx)
            .await
            .unwrap()[0]
            .held
    );

    let sodium = move_bundle_sodium_to_0815(&state, cluster_id).await;
    assert!(
        !cached_browser_package_updates(cluster_id, &ctx)
            .await
            .unwrap()[0]
            .held,
        "the bundle moved, so the hold is gone"
    );
    let check = refresh_browser_package_updates(cluster_id, &ctx)
        .await
        .unwrap();
    let [update] = check.pending().try_into().unwrap();
    apply_automatic_package_update(&update, None, &ctx)
        .await
        .unwrap();
    assert_eq!(
        linked(&state, cluster_id).await,
        BTreeSet::from([sodium.hash.clone(), newest.files[0].sha1.clone()])
    );
}

async fn serve(body: Vec<u8>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request).await;
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            });
        }
    });
    format!("http://{addr}/sodium.jar")
}

fn bundle_sodium(url: String, body: &[u8]) -> BundleFile {
    let size = body.len() as u64;
    BundleFile {
        enabled: true,
        hidden: false,
        file_type: BundleFileType::Normal,
        path: "mods/sodium.jar".to_string(),
        size,
        kind: BundleFileKind::External {
            file: ExternalFile {
                name: "sodium.jar".to_string(),
                url,
                sha1: sha1_bytes(body),
                size,
                content_type: ContentType::Mod,
            },
            id: Some("AANobbMI".to_string()),
            meta: None,
        },
    }
}

#[tokio::test]
async fn a_bundle_update_that_breaks_an_installed_pin_turns_the_mod_off() {
    let state = ephemeral_state().await.unwrap();
    let cluster_id =
        cluster_of_kind_with_bundle_sodium(&state, Some("AANobbMI"), ClusterKind::OneClient).await;
    let reeses = install_reeses_224(&state, cluster_id).await;
    let ctx = state.services.content();

    let body = jar_bytes(SODIUM_NEW).await;
    let url = serve(body.clone()).await;
    seed_bundle_archive(
        &state,
        BundleManifest {
            name: "Performance".to_string(),
            version_id: "2".to_string(),
            category: "test".to_string(),
            mc_version: "1.21.11".to_string(),
            loader: GameLoader::Fabric,
            loader_version: "0.16.0".to_string(),
            enabled: true,
            java_version_override: None,
            files: vec![bundle_sodium(url, &body)],
        },
    )
    .await
    .unwrap();

    let result = apply_bundle_updates(cluster_id, state.bundles.as_ref(), &ctx, None)
        .await
        .unwrap();
    assert!(
        !result.updates_applied.is_empty() || !result.additions_applied.is_empty(),
        "{result:?}"
    );
    let [broken] = result.pins_broken.as_slice() else {
        panic!("one broken pin expected: {:?}", result.pins_broken);
    };
    assert!(broken.contains("sodium"), "{broken}");
    assert_eq!(enabled(&state, cluster_id, &reeses.hash).await, Some(false));
}

async fn enabled(state: &Arc<LauncherState>, cluster_id: i64, hash: &str) -> Option<bool> {
    artifact_dao::get_cluster_artifact(&state.services.db, cluster_id, hash)
        .await
        .unwrap()
        .map(|link| link.enabled != 0)
}

#[tokio::test]
async fn an_added_jar_pinned_to_another_bundle_sodium_is_refused() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let before = linked(&state, cluster_id).await;

    let scratch = polyio::tempdir().await.unwrap();
    let pinned_new = scratch.dir_path().join("reeses-2.2.7.jar");
    std::fs::write(&pinned_new, jar_bytes(PINS_NEW).await).unwrap();
    let pinned_old = scratch.dir_path().join("reeses-2.2.4.jar");
    std::fs::write(&pinned_old, jar_bytes(PINS_OLD).await).unwrap();

    let report = PackageStore::import_local_files(
        &[(pinned_new.clone(), ContentType::Mod)],
        cluster_id,
        &ctx,
    )
    .await
    .unwrap();
    let [(path, err)] = report.failed.as_slice() else {
        panic!("one refused file expected: {:?}", report.failed);
    };
    assert_eq!(path, &pinned_new);
    assert!(is_sodium_mismatch(err), "{err:?}");
    assert_eq!(linked(&state, cluster_id).await, before);

    let report =
        PackageStore::import_local_files(&[(pinned_old, ContentType::Mod)], cluster_id, &ctx)
            .await
            .unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.imported.len(), 1);
}

#[tokio::test]
async fn a_mod_pinned_to_another_bundle_sodium_stays_off() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let pinned_new = cache_jar(&state, ProviderId::Modrinth, REESES, "2.2.7", PINS_NEW).await;
    artifact_dao::link_cluster_artifact(
        &state.services.db,
        cluster_id,
        &pinned_new.hash,
        &pinned_new.file_name,
    )
    .await
    .unwrap();
    PackageStore::set_artifact_enabled_to(cluster_id, &pinned_new.hash, false, &ctx)
        .await
        .unwrap();

    let refused = set_artifact_enabled_to(cluster_id, &pinned_new.hash, true, &ctx).await;
    assert!(
        refused.as_ref().is_err_and(is_sodium_mismatch),
        "{refused:?}"
    );
    assert_eq!(
        enabled(&state, cluster_id, &pinned_new.hash).await,
        Some(false)
    );
}

#[tokio::test]
async fn a_release_migration_refuses_a_pinned_dependency() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let newer = cache_jar(&state, ProviderId::Modrinth, REESES, "2.2.7", PINS_NEW).await;
    let before = linked(&state, cluster_id).await;

    let dependency = ReleaseMigrationDependency {
        provider: ProviderId::Modrinth,
        project: project(REESES),
        version: version(REESES, "2.2.7", &newer),
        required_by: Vec::new(),
    };
    let refused =
        apply_release_migration_dependency(cluster_id, &dependency, true, None, &ctx).await;

    assert!(
        refused.as_ref().is_err_and(is_sodium_mismatch),
        "{refused:?}"
    );
    assert_eq!(linked(&state, cluster_id).await, before);
}

#[tokio::test]
async fn installing_anyway_skips_the_pin_check() {
    let state = ephemeral_state().await.unwrap();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let pinned_new = cache_jar(&state, ProviderId::Modrinth, REESES, "2.2.7", PINS_NEW).await;

    let refused = install(&state, ProviderId::Modrinth, cluster_id, &pinned_new, "2.2.7").await;
    assert!(refused.as_ref().is_err_and(is_sodium_mismatch), "{refused:?}");

    install_allowing(&state, ProviderId::Modrinth, cluster_id, &pinned_new, "2.2.7", true)
        .await
        .unwrap();
    assert_eq!(enabled(&state, cluster_id, &pinned_new.hash).await, Some(true));
}

#[tokio::test]
async fn a_pinned_jar_found_in_the_mods_folder_is_kept_but_switched_off() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;

    let scratch = polyio::tempdir().await.unwrap();
    let dropped = scratch.dir_path().join("reeses-2.2.7.jar");
    std::fs::write(&dropped, jar_bytes(PINS_NEW).await).unwrap();
    let row = PackageStore::import_local_file(&dropped, None, ContentType::Mod, cluster_id, &ctx)
        .await
        .unwrap();

    assert_eq!(enabled(&state, cluster_id, &row.hash).await, Some(false));
    assert!(dropped.exists(), "the user's file stays where it was");
}

#[tokio::test]
async fn a_pin_is_judged_against_the_sodium_copy_the_loader_keeps() {
    let state = ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let cluster_id = cluster_with_bundle_sodium(&state, Some("AANobbMI")).await;
    let own_sodium = cache_jar(&state, ProviderId::Modrinth, "own", "sodium-0.8.15", SODIUM_NEW).await;
    artifact_dao::link_cluster_artifact(
        &state.services.db,
        cluster_id,
        &own_sodium.hash,
        &own_sodium.file_name,
    )
    .await
    .unwrap();

    let scratch = polyio::tempdir().await.unwrap();
    let pinned_new = scratch.dir_path().join("reeses-2.2.7.jar");
    std::fs::write(&pinned_new, jar_bytes(PINS_NEW).await).unwrap();
    let pinned_old = scratch.dir_path().join("reeses-2.2.4.jar");
    std::fs::write(&pinned_old, jar_bytes(PINS_OLD).await).unwrap();

    let report =
        PackageStore::import_local_files(&[(pinned_new, ContentType::Mod)], cluster_id, &ctx)
            .await
            .unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);

    let report =
        PackageStore::import_local_files(&[(pinned_old.clone(), ContentType::Mod)], cluster_id, &ctx)
            .await
            .unwrap();
    let [(path, err)] = report.failed.as_slice() else {
        panic!("one refused file expected: {:?}", report.failed);
    };
    assert_eq!(path, &pinned_old);
    assert!(
        matches!(
            err,
            ContentError::Package(PackageError::BundlePinMismatch { present, .. })
                if present == "0.8.15+mc1.21.11"
        ),
        "{err:?}"
    );
}
