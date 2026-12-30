use super::*;
use crate::bundles::types::BundleFileType;
use oneclient_common::domain::ContentType;
use oneclient_db::models::ClusterBundleOverrideRow;

fn file(enabled: bool) -> BundleFile {
    BundleFile {
        enabled,
        hidden: false,
        path: "mods/example.jar".to_string(),
        size: 1,
        file_type: BundleFileType::Normal,
        kind: BundleFileKind::External {
            file: ExternalFile {
                name: "example.jar".to_string(),
                url: "https://example.invalid/example.jar".to_string(),
                sha1: "abc123".to_string(),
                size: 1,
                content_type: ContentType::Mod,
            },
            id: None,
            meta: None,
        },
    }
}

fn manifest(name: &str, enabled: bool, files: Vec<BundleFile>) -> BundleManifest {
    BundleManifest {
        name: name.to_string(),
        version_id: "1".to_string(),
        category: String::new(),
        mc_version: "1.21.1".to_string(),
        loader: GameLoader::Fabric,
        loader_version: "0.16.5".to_string(),
        enabled,
        java_version_override: None,
        files,
    }
}

fn named(name: &str, enabled: bool) -> BundleFile {
    let mut file = file(enabled);
    file.path = format!("mods/{name}.jar");
    if let BundleFileKind::External { file: ext, .. } = &mut file.kind {
        ext.name = format!("{name}.jar");
        ext.sha1 = name.to_string();
    }
    file
}

#[test]
fn the_planned_bundle_files_follow_choices_and_overrides() {
    let manifests = vec![
        manifest(
            "Core",
            true,
            vec![named("a", true), named("b", true), named("off", false)],
        ),
        manifest("Picked", false, vec![named("c", true)]),
        manifest(
            "Declined",
            false,
            vec![named("d", true), named("opted", false)],
        ),
    ];
    let accepted: std::collections::HashSet<String> = ["Picked".to_string()].into();
    let disabled_b = named("b", true).kind.package_id();
    let opted = named("opted", false).kind.package_id();

    let wanted = wanted_bundle_files(&manifests, &accepted, |bundle, package| {
        if bundle == "Core" && package == disabled_b {
            Some(OverrideType::Disabled)
        } else if bundle == "Declined" && package == opted {
            Some(OverrideType::Enabled)
        } else {
            None
        }
    });

    let paths: Vec<&str> = wanted.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, vec!["mods/a.jar", "mods/c.jar", "mods/opted.jar"]);
}

#[test]
fn override_none_falls_back_to_manifest_default() {
    assert!(effective_enabled(&file(true), None));
    assert!(!effective_enabled(&file(false), None));
}

#[test]
fn suppressing_overrides_win_over_enabled_manifest() {
    assert!(!effective_enabled(
        &file(true),
        Some(OverrideType::Disabled)
    ));
    assert!(!effective_enabled(&file(true), Some(OverrideType::Removed)));
}

#[test]
fn enabled_override_wins_over_disabled_manifest() {
    assert!(effective_enabled(&file(false), Some(OverrideType::Enabled)));
}

#[test]
fn enabled_override_round_trips_through_the_db_string() {
    let parsed = OverrideType::parse(OverrideType::Enabled.as_str());
    assert_eq!(parsed, Some(OverrideType::Enabled));
}

#[test]
fn unknown_override_string_is_ignored() {
    assert_eq!(OverrideType::parse("something-new"), None);
}

fn row(bundle: &str, pid: &str, ty: OverrideType) -> ClusterBundleOverrideRow {
    ClusterBundleOverrideRow {
        id: 1,
        cluster_id: 1,
        bundle_name: bundle.to_string(),
        package_id: pid.to_string(),
        override_type: ty.as_str().to_string(),
    }
}

#[test]
fn a_disable_with_no_override_behind_it_is_an_accident() {
    assert!(!disable_was_deliberate(None));
}

#[test]
fn a_users_own_disable_is_respected() {
    assert!(disable_was_deliberate(Some(OverrideType::Disabled)));
    assert!(disable_was_deliberate(Some(OverrideType::Removed)));
}

#[test]
fn a_hidden_dependency_can_be_disabled_on_its_own() {
    let file = BundleFile {
        hidden: true,
        ..file(true)
    };

    assert!(
        disable_was_deliberate(Some(OverrideType::Disabled)),
        "the hidden filter offers the toggle so the choice behind it has to outlive a launch"
    );
    assert!(!effective_enabled(&file, Some(OverrideType::Disabled)));
}

#[test]
fn an_opt_in_override_never_reads_as_a_disable() {
    assert!(!disable_was_deliberate(Some(OverrideType::Enabled)));
}

#[test]
fn suppression_is_found_under_a_bundle_the_package_has_since_left() {
    let rows = vec![row("Bundle B", "fabric-api", OverrideType::Disabled)];

    assert_eq!(
        find_override(&rows, "Bundle C", "fabric-api"),
        None,
        "the per-bundle question is still answered per bundle"
    );
    assert_eq!(
        find_user_suppression(&rows, "fabric-api"),
        Some(OverrideType::Disabled),
        "the user's choice follows the package, not the bundle it was filed under"
    );
}

#[test]
fn declining_a_bundle_does_not_suppress_its_mods_elsewhere() {
    let rows = vec![
        row("Declined", "skyblocker", OverrideType::Removed),
        row("Old", "modmenu", OverrideType::Removed),
    ];
    let suppressors: Vec<_> = rows
        .into_iter()
        .filter(|o| survives_decline(o, &["Declined"].into(), &Default::default()))
        .collect();

    assert_eq!(find_user_suppression(&suppressors, "skyblocker"), None);
    assert_eq!(
        find_user_suppression(&suppressors, "modmenu"),
        Some(OverrideType::Removed)
    );
}

#[test]
fn removal_outranks_a_disable_filed_elsewhere() {
    let rows = vec![
        row("Bundle A", "yacl", OverrideType::Disabled),
        row("Bundle B", "yacl", OverrideType::Removed),
    ];

    assert_eq!(
        find_user_suppression(&rows, "yacl"),
        Some(OverrideType::Removed)
    );
}

#[test]
fn an_opt_in_is_not_an_objection() {
    let rows = vec![
        row("Bundle A", "sodium", OverrideType::Enabled),
        row("Bundle B", "lithium", OverrideType::Disabled),
    ];

    assert_eq!(find_user_suppression(&rows, "sodium"), None);
    assert_eq!(find_user_suppression(&rows, "unheard-of"), None);
}

#[test]
fn find_override_matches_on_bundle_and_package() {
    let rows = vec![
        row("Bundle A", "pkg-1", OverrideType::Enabled),
        row("Bundle B", "pkg-2", OverrideType::Disabled),
    ];
    assert_eq!(
        find_override(&rows, "Bundle A", "pkg-1"),
        Some(OverrideType::Enabled)
    );
    assert_eq!(
        find_override(&rows, "Bundle B", "pkg-2"),
        Some(OverrideType::Disabled)
    );
    assert_eq!(find_override(&rows, "Bundle B", "pkg-1"), None);
    assert_eq!(find_override(&rows, "Bundle A", "pkg-3"), None);
}

fn tracked(
    bundle: &str,
    pid: &str,
    hash: &str,
    enabled: bool,
) -> oneclient_db::models::BundleTrackedArtifactRow {
    oneclient_db::models::BundleTrackedArtifactRow {
        cluster_id: 1,
        hash: hash.to_string(),
        cluster_file_name: format!("{pid}.jar"),
        enabled: i64::from(enabled),
        bundle_name: Some(bundle.to_string()),
        bundle_version_id: Some("v1".to_string()),
        package_id: Some(pid.to_string()),
        installed_at: None,
    }
}

#[test]
fn a_disable_on_a_mod_still_held_from_a_declined_bundle_survives() {
    let declined = std::collections::HashSet::from(["SkyBlock"]);
    let held = std::collections::HashSet::from([("SkyBlock".to_string(), "skyhanni".to_string())]);

    assert!(survives_decline(
        &row("SkyBlock", "skyhanni", OverrideType::Disabled),
        &declined,
        &held
    ));
}

#[test]
fn a_removal_filed_by_declining_a_bundle_is_still_dropped() {
    let declined = std::collections::HashSet::from(["SkyBlock"]);
    let held =
        std::collections::HashSet::from([("SkyBlock".to_string(), "skyblocker".to_string())]);

    assert!(
        !survives_decline(
            &row("SkyBlock", "skyblocker", OverrideType::Removed),
            &declined,
            &held
        ),
        "a hand-installed mod the declined bundle also lists must keep updating"
    );
}

#[test]
fn a_disable_on_a_declined_bundle_mod_that_is_not_installed_is_dropped() {
    let declined = std::collections::HashSet::from(["SkyBlock"]);

    assert!(!survives_decline(
        &row("SkyBlock", "skyhanni", OverrideType::Disabled),
        &declined,
        &std::collections::HashSet::new()
    ));
}

#[test]
fn overrides_of_a_taken_bundle_are_untouched() {
    let declined = std::collections::HashSet::from(["SkyBlock"]);
    let none = std::collections::HashSet::new();

    assert!(survives_decline(
        &row("HUD", "modmenu", OverrideType::Disabled),
        &declined,
        &none
    ));
    assert!(survives_decline(
        &row("HUD", "modmenu", OverrideType::Removed),
        &declined,
        &none
    ));
}

#[test]
fn a_disable_left_on_a_mod_that_is_switched_on_is_stale() {
    let stale = stale_disables(
        &[tracked("SkyBlock", "skyhanni", "a", true)],
        &[row("SkyBlock", "skyhanni", OverrideType::Disabled)],
    );

    assert_eq!(stale, [("SkyBlock".to_string(), "skyhanni".to_string())]);
}

#[test]
fn a_disable_on_a_mod_that_is_switched_off_is_kept() {
    assert!(
        stale_disables(
            &[tracked("SkyBlock", "skyhanni", "a", false)],
            &[row("SkyBlock", "skyhanni", OverrideType::Disabled)],
        )
        .is_empty()
    );
}

#[test]
fn a_disable_is_kept_while_any_copy_of_the_package_is_switched_off() {
    assert!(
        stale_disables(
            &[
                tracked("SkyBlock", "skyhanni", "a", true),
                tracked("SkyBlock", "skyhanni", "b", false),
            ],
            &[row("SkyBlock", "skyhanni", OverrideType::Disabled)],
        )
        .is_empty()
    );
}

#[test]
fn only_disables_on_held_content_under_the_same_bundle_are_stale() {
    assert!(
        stale_disables(
            &[tracked("HUD", "skyhanni", "a", true)],
            &[
                row("SkyBlock", "skyhanni", OverrideType::Disabled),
                row("HUD", "skyhanni", OverrideType::Removed),
                row("HUD", "skyhanni", OverrideType::Enabled),
                row("HUD", "unheld", OverrideType::Disabled),
            ],
        )
        .is_empty()
    );
}

struct ServedByHash;

#[async_trait::async_trait]
impl crate::packages::PackageProvider for ServedByHash {
    fn id(&self) -> ProviderId {
        ProviderId::Modrinth
    }
    async fn search(
        &self,
        _: &crate::packages::SearchFilters,
        _: &ContentCtx,
    ) -> ContentResult<crate::packages::Page<crate::packages::ProjectSummary>> {
        unreachable!()
    }
    async fn get_project(
        &self,
        _: &str,
        _: &ContentCtx,
    ) -> ContentResult<crate::packages::ProjectDetail> {
        unreachable!()
    }
    async fn get_projects(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<crate::packages::ProjectDetail>> {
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
    ) -> ContentResult<crate::packages::Page<crate::packages::VersionSummary>> {
        unreachable!()
    }
    async fn get_version(&self, _: &str, _: &str, _: &ContentCtx) -> ContentResult<VersionDetail> {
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
        identities: &[crate::packages::FileIdentity],
        _: &ContentCtx,
    ) -> ContentResult<crate::packages::VersionLookup> {
        Ok(identities
            .iter()
            .map(|identity| {
                let version = VersionDetail {
                    version_id: "served".to_string(),
                    project_id: "project".to_string(),
                    name: String::new(),
                    version_number: String::new(),
                    changelog: None,
                    game_versions: Vec::new(),
                    loaders: Vec::new(),
                    published: chrono::Utc::now(),
                    downloads: 0,
                    files: vec![crate::packages::VersionFile {
                        sha1: identity.sha1.clone(),
                        url: "https://example.invalid/managed.jar".to_string(),
                        file_name: "managed.jar".to_string(),
                        primary: true,
                        size: 1,
                        fingerprint: None,
                    }],
                    dependencies: Vec::new(),
                };
                (identity.sha1.clone(), version)
            })
            .collect())
    }
    async fn latest_for_game_version(
        &self,
        _: &[crate::packages::InstalledPackage],
        _: &str,
        _: GameLoader,
        _: &ContentCtx,
    ) -> ContentResult<std::collections::HashMap<String, VersionDetail>> {
        unreachable!()
    }
}

#[tokio::test]
async fn a_damaged_cached_copy_resolves_to_a_downloadable_version() {
    let dir = polyio::tempdir().await.unwrap();
    let mut providers = crate::packages::PackageProviderRegistry::new();
    providers.register(std::sync::Arc::new(ServedByHash));
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ContentCtx::new(
        oneclient_db::connect(dir.dir_path().join("test.db"))
            .await
            .unwrap(),
        oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
        oneclient_events::EventBus::new(tx),
        providers,
        Default::default(),
    );
    let sha1 = polyio::sha1_bytes(b"the real jar");
    let damaged = dir.dir_path().join("managed.jar");
    tokio::fs::write(&damaged, b"not the real jar")
        .await
        .unwrap();
    artifact_dao::insert_artifact(
        &ctx.db,
        &sha1,
        ContentType::Mod as i64,
        &damaged.to_string_lossy(),
        "managed.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::upsert_provider_release(
        &ctx.db,
        ProviderId::Modrinth as i64,
        "project",
        "cached",
        &sha1,
        "",
        "",
        None,
        "[]",
        "[]",
    )
    .await
    .unwrap();

    let version = resolve_bundle_version(ProviderId::Modrinth, "project", "1.0.0+mc", &sha1, &ctx)
        .await
        .unwrap();

    assert!(!version.primary_file().unwrap().url.is_empty());
}

struct BatchOnly {
    batches: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail: Option<u16>,
}

fn batch_version(version_id: &str) -> VersionDetail {
    VersionDetail {
        version_id: version_id.to_string(),
        project_id: "project".to_string(),
        name: String::new(),
        version_number: String::new(),
        changelog: None,
        game_versions: Vec::new(),
        loaders: Vec::new(),
        published: chrono::Utc::now(),
        downloads: 0,
        files: Vec::new(),
        dependencies: Vec::new(),
    }
}

#[async_trait::async_trait]
impl crate::packages::PackageProvider for BatchOnly {
    fn id(&self) -> ProviderId {
        ProviderId::Modrinth
    }
    async fn search(
        &self,
        _: &crate::packages::SearchFilters,
        _: &ContentCtx,
    ) -> ContentResult<crate::packages::Page<crate::packages::ProjectSummary>> {
        unreachable!()
    }
    async fn get_project(
        &self,
        _: &str,
        _: &ContentCtx,
    ) -> ContentResult<crate::packages::ProjectDetail> {
        unreachable!()
    }
    async fn get_projects(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<crate::packages::ProjectDetail>> {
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
    ) -> ContentResult<crate::packages::Page<crate::packages::VersionSummary>> {
        unreachable!()
    }
    async fn get_version(&self, _: &str, _: &str, _: &ContentCtx) -> ContentResult<VersionDetail> {
        Err(ContentError::InvalidData {
            reason: "no such version".to_string(),
        })
    }
    async fn get_versions(
        &self,
        version_ids: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<VersionDetail>> {
        self.batches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(status) = self.fail {
            return Err(RequestError::HttpStatus {
                status,
                url: String::new(),
                snippet: "batch failed".to_string(),
            }
            .into());
        }
        Ok(version_ids
            .iter()
            .filter(|id| *id != "gone")
            .map(|id| batch_version(id))
            .collect())
    }
    async fn lookup_versions(
        &self,
        _: &[crate::packages::FileIdentity],
        _: &ContentCtx,
    ) -> ContentResult<crate::packages::VersionLookup> {
        panic!("looked up by hash")
    }
    async fn latest_for_game_version(
        &self,
        _: &[crate::packages::InstalledPackage],
        _: &str,
        _: GameLoader,
        _: &ContentCtx,
    ) -> ContentResult<std::collections::HashMap<String, VersionDetail>> {
        unreachable!()
    }
}

async fn batch_ctx(
    dir: &std::path::Path,
    fail: Option<u16>,
) -> (ContentCtx, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let batches = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut providers = crate::packages::PackageProviderRegistry::new();
    providers.register(std::sync::Arc::new(BatchOnly {
        batches: batches.clone(),
        fail,
    }));
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ContentCtx::new(
        oneclient_db::connect(dir.join("test.db")).await.unwrap(),
        oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
        oneclient_events::EventBus::new(tx),
        providers,
        Default::default(),
    );
    (ctx, batches)
}

fn managed(version_id: &str, contents: &[u8]) -> BundleFile {
    BundleFile {
        enabled: true,
        hidden: false,
        path: format!("mods/{version_id}.jar"),
        size: 1,
        file_type: crate::bundles::types::BundleFileType::Normal,
        kind: BundleFileKind::Managed {
            provider: ProviderId::Modrinth,
            project_id: "project".to_string(),
            version_id: version_id.to_string(),
            sha1: polyio::sha1_bytes(contents),
        },
    }
}

async fn version_of(
    file: &BundleFile,
    versions: &BundleVersions,
    ctx: &ContentCtx,
) -> Result<VersionDetail, String> {
    let BundleFileKind::Managed {
        provider,
        project_id,
        version_id,
        sha1,
    } = &file.kind
    else {
        unreachable!()
    };
    bundle_file_version(*provider, project_id, version_id, sha1, Some(versions), ctx).await
}

#[tokio::test]
async fn bundle_versions_come_from_one_request() {
    let dir = polyio::tempdir().await.unwrap();
    let (ctx, batches) = batch_ctx(dir.dir_path(), None).await;
    let files = [
        managed("aaa", b"a"),
        managed("bbb", b"b"),
        managed("gone", b"c"),
    ];

    let versions = resolve_bundle_versions(&files, &ctx).await;

    assert_eq!(batches.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(versions.len(), 2);
    let found = version_of(&files[0], &versions, &ctx).await.unwrap();
    assert_eq!(found.version_id, "aaa");
    assert!(version_of(&files[1], &versions, &ctx).await.is_ok());
}

#[tokio::test]
async fn identical_bytes_in_two_releases_keep_their_own_version() {
    let dir = polyio::tempdir().await.unwrap();
    let (ctx, _) = batch_ctx(dir.dir_path(), None).await;
    let files = [managed("aaa", b"same"), managed("bbb", b"same")];

    let versions = resolve_bundle_versions(&files, &ctx).await;

    for file in &files {
        let BundleFileKind::Managed { version_id, .. } = &file.kind else {
            unreachable!()
        };
        let found = version_of(file, &versions, &ctx).await.unwrap();
        assert_eq!(&found.version_id, version_id);
    }
}

#[tokio::test]
async fn a_file_the_batch_missed_is_looked_up_on_its_own() {
    let dir = polyio::tempdir().await.unwrap();
    let (ctx, _) = batch_ctx(dir.dir_path(), None).await;
    let files = [managed("aaa", b"a"), managed("gone", b"c")];

    let versions = resolve_bundle_versions(&files, &ctx).await;

    assert!(!versions.contains_key(&batch_key(ProviderId::Modrinth, "gone")));
    let err = version_of(&files[1], &versions, &ctx).await.unwrap_err();
    assert!(err.contains("no such version"));
}

#[tokio::test]
async fn an_unavailable_provider_fails_the_files_without_asking_again() {
    let dir = polyio::tempdir().await.unwrap();
    let (ctx, _) = batch_ctx(dir.dir_path(), Some(503)).await;
    let files = [managed("aaa", b"a"), managed("bbb", b"b")];

    let versions = resolve_bundle_versions(&files, &ctx).await;

    for file in &files {
        let err = version_of(file, &versions, &ctx).await.unwrap_err();
        assert!(err.contains("batch failed"), "{err}");
    }
}

#[tokio::test]
async fn a_rejected_batch_leaves_files_to_their_own_lookup() {
    let dir = polyio::tempdir().await.unwrap();
    let (ctx, batches) = batch_ctx(dir.dir_path(), Some(400)).await;
    let files = [managed("aaa", b"a"), managed("bbb", b"b")];

    let versions = resolve_bundle_versions(&files, &ctx).await;

    assert_eq!(batches.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(versions.is_empty());
    for file in &files {
        let err = version_of(file, &versions, &ctx).await.unwrap_err();
        assert!(err.contains("no such version"));
    }
}

#[tokio::test]
async fn a_cached_bundle_file_needs_no_request() {
    let dir = polyio::tempdir().await.unwrap();
    let (ctx, batches) = batch_ctx(dir.dir_path(), Some(503)).await;
    let file = managed("cached", b"cached jar");
    let BundleFileKind::Managed { sha1, .. } = &file.kind else {
        unreachable!()
    };
    let jar = dir.dir_path().join("cached.jar");
    tokio::fs::write(&jar, b"cached jar").await.unwrap();
    artifact_dao::insert_artifact(
        &ctx.db,
        sha1,
        ContentType::Mod as i64,
        &jar.to_string_lossy(),
        "cached.jar",
        Some(1),
    )
    .await
    .unwrap();
    artifact_dao::upsert_provider_release(
        &ctx.db,
        ProviderId::Modrinth as i64,
        "project",
        "cached",
        sha1,
        "",
        "",
        None,
        "[]",
        "[]",
    )
    .await
    .unwrap();

    let versions = resolve_bundle_versions(std::slice::from_ref(&file), &ctx).await;

    assert_eq!(batches.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(versions.len(), 1);
}
