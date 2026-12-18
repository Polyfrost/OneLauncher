use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use oneclient_common::domain::GameLoader;

use oneclient_cluster::{Cluster, SYNCED_SETTINGS};
use oneclient_common::version::parse_mc_version;
use oneclient_content::bundles::bundle_override_paths;
use oneclient_content::packages::release_migration::{
    ReleaseMigrationPackage, ReleaseMigrationPlan, SkipReason, add_to_waitlist,
    apply_release_migration_dependency, apply_release_migration_package, has_migratable_packages,
    has_packages_to_migrate, revalidate_release_migration,
};

use crate::LauncherResult;
use crate::state::LauncherState;
use crate::versions::{ReleaseTarget, RemoteMigration};

#[derive(Debug, Clone)]
pub struct ReleaseMigrationOffer {
    pub target: Cluster,
    pub sources: Vec<Cluster>,
}

#[derive(Debug, Clone)]
pub enum OfferLookup {
    MissingCluster,
    NoSources,
    Offer(Box<ReleaseMigrationOffer>),
}

fn version_order(mc_version: &str) -> Option<(u32, u32, u32)> {
    let parsed = parse_mc_version(mc_version)?;
    Some((
        parsed.major,
        parsed.minor.unwrap_or(0),
        parsed.patch.unwrap_or(0),
    ))
}

fn source_rank(
    target: (u32, u32, u32),
    source: (u32, u32, u32),
) -> (bool, Reverse<(u32, u32, u32)>) {
    (source > target, Reverse(source))
}

#[must_use]
pub fn can_migrate_manually(source: GameLoader, target: GameLoader) -> bool {
    source == target || (source == GameLoader::Fabric && target == GameLoader::Ornithe)
}

fn is_migration_source(
    candidate: &Cluster,
    target: &Cluster,
    loader_ok: impl Fn(GameLoader, GameLoader) -> bool,
) -> bool {
    candidate.id != target.id && loader_ok(candidate.mc_loader, target.mc_loader)
}

fn is_migration_destination(target: &ReleaseTarget, rules: &[RemoteMigration]) -> bool {
    rules.iter().any(|rule| {
        rule.endpoints()
            .is_some_and(|(_, to)| to.mc_version == target.mc_version && to.loader == target.loader)
    })
}

#[tracing::instrument(skip(state))]
pub async fn record_new_versions(state: &LauncherState) -> LauncherResult<()> {
    let rules = state.versions.migrations().await;
    let mut added: Vec<ReleaseTarget> = Vec::new();
    for target in state.versions.take_added_versions() {
        if is_migration_destination(&target, &rules) {
            continue;
        }
        if !state.versions.shows_initial_migration(&target).await {
            tracing::info!(
                mc_version = %target.mc_version,
                loader = %target.loader,
                "new version opts out of the initial migration offer"
            );
            continue;
        }
        added.push(target);
    }
    if added.is_empty() {
        return Ok(());
    }

    {
        let mut settings = state.settings.write();
        for target in &added {
            let key = target.key();
            if !settings.pending_release_migrations.contains(&key) {
                settings.pending_release_migrations.push(key);
            }
        }
    }

    crate::settings::store::save_current_settings(&state.settings).await
}

#[tracing::instrument(skip(state))]
pub async fn release_migration_offer(
    state: &LauncherState,
    release: &ReleaseTarget,
) -> LauncherResult<OfferLookup> {
    let clusters = state.clusters.list().await?;
    let content = state.services.content();

    let Some(target) = clusters
        .iter()
        .filter(|cluster| {
            !cluster.user_created
                && cluster.mc_loader == release.loader
                && cluster.mc_version == release.mc_version
        })
        .min_by_key(|cluster| cluster.created_at)
    else {
        return Ok(OfferLookup::MissingCluster);
    };

    offer_for(target, &clusters, &content).await
}

#[derive(Debug, Clone)]
pub struct MigrationPartners {
    pub home: Cluster,
    pub inbound: Vec<Cluster>,
    pub outbound: Vec<Cluster>,
}

#[tracing::instrument(skip(state))]
pub async fn manual_migration_partners(
    state: &LauncherState,
    home_cluster_id: i64,
) -> LauncherResult<Option<MigrationPartners>> {
    let clusters = state.clusters.list().await?;
    let content = state.services.content();

    let Some(home) = clusters
        .iter()
        .find(|cluster| cluster.id == home_cluster_id)
        .cloned()
    else {
        return Ok(None);
    };

    let mut inbound = Vec::new();
    let mut outbound = Vec::new();
    let mut failure = None;
    let partners = rank_migration_sources(&home, &clusters)
        .into_iter()
        .map(|source| (true, source))
        .chain(
            rank_migration_targets(&home, &clusters)
                .into_iter()
                .map(|target| (false, target)),
        );
    for (is_inbound, other) in partners {
        let (source_id, target_id) = if is_inbound {
            (other.id, home.id)
        } else {
            (home.id, other.id)
        };
        match has_packages_to_migrate(source_id, target_id, &state.bundles, &content).await {
            Ok(true) if is_inbound => inbound.push(other),
            Ok(true) => outbound.push(other),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(error = %err, source_id, target_id, "skipping migration partner");
                failure.get_or_insert(err);
            }
        }
    }
    if let Some(err) = failure.filter(|_| inbound.is_empty() && outbound.is_empty()) {
        return Err(err.into());
    }

    Ok(Some(MigrationPartners {
        home,
        inbound,
        outbound,
    }))
}

#[must_use]
pub fn rank_migration_targets(source: &Cluster, clusters: &[Cluster]) -> Vec<Cluster> {
    let mut targets: Vec<Cluster> = clusters
        .iter()
        .filter(|cluster| is_migration_source(source, cluster, can_migrate_manually))
        .cloned()
        .collect();
    targets.sort_by_key(|cluster| {
        (
            cluster.mc_loader != source.mc_loader,
            Reverse(cluster.last_played),
        )
    });
    targets
}

#[must_use]
pub fn rank_migration_sources(target: &Cluster, clusters: &[Cluster]) -> Vec<Cluster> {
    let target_order = version_order(&target.mc_version);
    let mut sources: Vec<Cluster> = clusters
        .iter()
        .filter(|cluster| is_migration_source(cluster, target, can_migrate_manually))
        .cloned()
        .collect();
    sources.sort_by_key(|cluster| {
        (
            cluster.mc_loader != target.mc_loader,
            target_order
                .zip(version_order(&cluster.mc_version))
                .map(|(target, source)| source_rank(target, source)),
            Reverse(cluster.last_played),
        )
    });
    sources
}

async fn offer_for(
    target: &Cluster,
    clusters: &[Cluster],
    content: &oneclient_content::ContentCtx,
) -> LauncherResult<OfferLookup> {
    let Some(target_order) = version_order(&target.mc_version) else {
        return Ok(OfferLookup::NoSources);
    };

    let mut sources = Vec::new();
    for cluster in clusters {
        if cluster.user_created || !is_migration_source(cluster, target, |from, to| from == to) {
            continue;
        }
        if !version_order(&cluster.mc_version).is_some_and(|order| order != target_order) {
            continue;
        }
        if has_migratable_packages(cluster.id, content).await? {
            sources.push(cluster.clone());
        }
    }

    if sources.is_empty() {
        return Ok(OfferLookup::NoSources);
    }

    sources.sort_by_key(|cluster| {
        (
            version_order(&cluster.mc_version).map(|order| source_rank(target_order, order)),
            Reverse(cluster.last_played),
        )
    });

    Ok(OfferLookup::Offer(Box::new(ReleaseMigrationOffer {
        target: target.clone(),
        sources,
    })))
}

pub async fn copy_configs(
    state: &LauncherState,
    source: &Cluster,
    target: &Cluster,
) -> LauncherResult<usize> {
    if target.missing_shared_group().is_some() {
        return Ok(0);
    }
    let from = source.game_dir()?;
    let to = target.game_dir()?;
    if same_dir(&from, &to) {
        return Ok(0);
    }
    let bundled = bundle_override_paths(
        &state.bundles,
        &state.services.content(),
        &target.mc_version,
        target.mc_loader,
    )
    .await?;
    copy_settings(&from, &to, &bundled).await
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || polyio::canonicalize(a)
            .ok()
            .is_some_and(|a| polyio::canonicalize(b).ok().is_some_and(|b| a == b))
}

async fn copy_settings(from: &Path, to: &Path, bundled: &HashSet<String>) -> LauncherResult<usize> {
    let skip: HashSet<String> = bundled.iter().map(|path| path.to_lowercase()).collect();
    let mut copied = 0;
    for name in SYNCED_SETTINGS {
        let src = from.join(name);
        let Ok(meta) = polyio::stat(&src).await else {
            continue;
        };
        let dst = to.join(name);
        if meta.is_dir() {
            copied += copy_missing(&src, &dst, name, &skip).await?;
        } else if meta.is_file() && !skip.contains(name) && !polyio::try_exists(&dst).await? {
            polyio::create_dir_all(to).await?;
            polyio::copy(&src, &dst).await?;
            copied += 1;
        }
    }
    Ok(copied)
}

async fn copy_missing(
    from: &Path,
    to: &Path,
    rel: &str,
    skip: &HashSet<String>,
) -> LauncherResult<usize> {
    let mut copied = 0;
    let mut stack = vec![(from.to_path_buf(), to.to_path_buf(), rel.to_string())];
    while let Some((src, dst, rel)) = stack.pop() {
        polyio::create_dir_all(&dst).await?;
        let mut entries = polyio::read_dir(&src).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let child = dst.join(&name);
            let child_rel = format!("{rel}/{}", name.to_string_lossy());
            let file_type = entry.file_type().await?;
            if file_type.is_dir() {
                stack.push((entry.path(), child, child_rel));
            } else if file_type.is_file()
                && !skip.contains(&child_rel.to_lowercase())
                && !polyio::try_exists(&child).await?
            {
                polyio::copy(entry.path(), &child).await?;
                copied += 1;
            }
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn copy_missing_keeps_existing_and_bundled_files() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());

        polyio::create_dir_all(src.join("sub")).await.unwrap();
        polyio::write(src.join("a.json"), b"old").await.unwrap();
        polyio::write(src.join("sub/b.json"), b"b").await.unwrap();
        polyio::write(src.join("sub/bundled.json"), b"bundled")
            .await
            .unwrap();
        polyio::write(dst.join("a.json"), b"keep").await.unwrap();

        let skip = HashSet::from(["config/sub/bundled.json".to_string()]);
        assert_eq!(copy_missing(src, dst, "config", &skip).await.unwrap(), 1);
        assert!(
            !polyio::try_exists(dst.join("sub/bundled.json"))
                .await
                .unwrap()
        );
        assert_eq!(
            polyio::read_to_string(dst.join("a.json")).await.unwrap(),
            "keep"
        );
        assert_eq!(
            polyio::read_to_string(dst.join("sub/b.json"))
                .await
                .unwrap(),
            "b"
        );
    }

    fn files_under(root: &Path) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                    out.push((
                        rel.replace('\\', "/"),
                        std::fs::read_to_string(&path).unwrap(),
                    ));
                }
            }
        }
        out.sort();
        out
    }

    #[tokio::test]
    async fn copy_settings_touches_only_missing_settings_files() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());

        for (path, body) in [
            ("options.txt", "src options"),
            ("optionsof.txt", "src optionsof"),
            ("optionsshaders.txt", "src shaders"),
            ("servers.dat", "src servers"),
            ("hotbar.nbt", "src hotbar"),
            ("config/a.json", "src a"),
            ("config/sub/b.json", "src b"),
            ("config/bundled.json", "src bundled"),
            ("saves/World/level.dat", "world"),
            ("mods/x.jar", "jar"),
            ("resourcepacks/p.zip", "pack"),
            ("logs/latest.log", "log"),
            ("options.txt.bak", "backup"),
        ] {
            let path = src.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        std::fs::create_dir_all(dst.join("config")).unwrap();
        std::fs::write(dst.join("optionsshaders.txt"), "mine").unwrap();
        std::fs::write(dst.join("config/a.json"), "mine").unwrap();

        let bundled = HashSet::from(["Config/Bundled.json".to_string(), "hotbar.nbt".to_string()]);
        assert_eq!(copy_settings(src, dst, &bundled).await.unwrap(), 4);
        assert_eq!(
            files_under(dst),
            [
                ("config/a.json", "mine"),
                ("config/sub/b.json", "src b"),
                ("options.txt", "src options"),
                ("optionsof.txt", "src optionsof"),
                ("optionsshaders.txt", "mine"),
                ("servers.dat", "src servers"),
            ]
            .map(|(path, body)| (path.to_string(), body.to_string()))
        );
    }

    #[tokio::test]
    async fn copy_settings_keeps_a_differently_cased_file_on_case_insensitive_disks() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());

        std::fs::write(src.join("options.txt"), "src").unwrap();
        std::fs::write(dst.join("OPTIONS.TXT"), "mine").unwrap();
        if !dst.join("options.txt").exists() {
            return;
        }

        assert_eq!(copy_settings(src, dst, &HashSet::new()).await.unwrap(), 0);
        assert_eq!(
            files_under(dst),
            [("OPTIONS.TXT".to_string(), "mine".to_string())]
        );
    }

    #[tokio::test]
    async fn copy_settings_with_nothing_to_carry_creates_nothing() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());
        std::fs::create_dir_all(src.join("saves/World")).unwrap();
        std::fs::write(src.join("saves/World/level.dat"), "world").unwrap();

        assert_eq!(copy_settings(src, dst, &HashSet::new()).await.unwrap(), 0);
        assert_eq!(std::fs::read_dir(dst).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn the_same_folder_spelled_differently_is_one_folder() {
        let dir = polyio::tempdir().await.expect("dir");
        let dir = dir.dir_path();
        let nested = dir.join("a");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(same_dir(&nested, &dir.join("a").join("..").join("a")));
        assert!(!same_dir(&nested, dir));
        assert!(!same_dir(&dir.join("missing"), &nested));
    }

    #[test]
    fn newer_minor_orders_above_older_minor() {
        assert!(version_order("26.2") < version_order("26.3"));
        assert!(version_order("26.1.2") < version_order("26.2"));
        assert!(version_order("1.21.4") < version_order("26.1"));
    }

    #[test]
    fn upgrades_prefer_the_newest_older_cluster() {
        let target = version_order("26.3").unwrap();
        let mut sources = vec!["26.1", "26.4", "26.2", "1.21.4"];
        sources.sort_by_key(|v| source_rank(target, version_order(v).unwrap()));
        assert_eq!(sources, vec!["26.2", "26.1", "1.21.4", "26.4"]);
    }

    #[test]
    fn downgrades_prefer_the_newest_cluster() {
        let target = version_order("1.8.9").unwrap();
        let mut sources = vec!["1.21.4", "26.2", "26.1"];
        sources.sort_by_key(|v| source_rank(target, version_order(v).unwrap()));
        assert_eq!(sources, vec!["26.2", "26.1", "1.21.4"]);
    }

    #[test]
    fn a_version_that_existing_clusters_move_to_is_not_a_new_release() {
        let rules = vec![RemoteMigration {
            id: "x".into(),
            from: crate::versions::MigrationSource {
                mc_version: "26.1".into(),
                loader: "fabric".into(),
            },
            to: crate::versions::MigrationTarget {
                mc_version: "26.1.2".into(),
                loader: None,
            },
            allow_without_bundles: false,
        }];
        let moved = ReleaseTarget {
            mc_version: "26.1.2".into(),
            loader: GameLoader::Fabric,
        };
        let released = ReleaseTarget {
            mc_version: "26.3".into(),
            loader: GameLoader::Fabric,
        };
        let other_loader = ReleaseTarget {
            mc_version: "26.1.2".into(),
            loader: GameLoader::NeoForge,
        };

        assert!(is_migration_destination(&moved, &rules));
        assert!(!is_migration_destination(&released, &rules));
        assert!(!is_migration_destination(&other_loader, &rules));
    }

    #[test]
    fn a_loader_switch_destination_uses_the_target_loader() {
        let rules = vec![RemoteMigration {
            id: "x".into(),
            from: crate::versions::MigrationSource {
                mc_version: "1.20.1".into(),
                loader: "forge".into(),
            },
            to: crate::versions::MigrationTarget {
                mc_version: "1.20.1".into(),
                loader: Some("neoforge".into()),
            },
            allow_without_bundles: false,
        }];
        let destination = ReleaseTarget {
            mc_version: "1.20.1".into(),
            loader: GameLoader::NeoForge,
        };
        let source = ReleaseTarget {
            mc_version: "1.20.1".into(),
            loader: GameLoader::Forge,
        };

        assert!(is_migration_destination(&destination, &rules));
        assert!(!is_migration_destination(&source, &rules));
    }

    #[test]
    fn a_same_version_source_comes_before_older_ones() {
        let target = version_order("26.2").unwrap();
        let mut sources = vec!["26.1.2", "26.2", "1.21.11"];
        sources.sort_by_key(|v| source_rank(target, version_order(v).unwrap()));
        assert_eq!(sources, vec!["26.2", "26.1.2", "1.21.11"]);
    }

    #[test]
    fn fabric_sources_can_fill_an_ornithe_cluster_manually() {
        assert!(can_migrate_manually(
            GameLoader::Fabric,
            GameLoader::Ornithe
        ));
        assert!(can_migrate_manually(GameLoader::Fabric, GameLoader::Fabric));
        assert!(!can_migrate_manually(
            GameLoader::Ornithe,
            GameLoader::Fabric
        ));
        assert!(!can_migrate_manually(
            GameLoader::Forge,
            GameLoader::Ornithe
        ));
    }

    #[test]
    fn a_bare_minor_orders_below_its_patches() {
        assert!(version_order("26.3") < version_order("26.3.1"));
    }

    fn user_cluster(id: i64, mc_version: &str) -> Cluster {
        Cluster {
            id,
            name: format!("{mc_version} Fabric"),
            folder_name: format!("cluster-{id}"),
            setting_profile_name: None,
            mc_version: mc_version.to_string(),
            mc_loader: GameLoader::Fabric,
            mc_loader_version: None,
            stage: oneclient_cluster::ClusterStage::default(),
            created_at: None,
            last_played: None,
            overall_played: std::time::Duration::ZERO,
            linked_modpack_hash: None,
            kind: oneclient_cluster::ClusterKind::OneClient,
            user_created: true,
            description: None,
            tags: Vec::new(),
            cover_path: None,
            dir_target: Default::default(),
            takes_bundles: false,
        }
    }

    #[test]
    fn manual_migration_lists_user_created_sources() {
        let target = user_cluster(1, "26.2");
        let clusters = [target.clone(), user_cluster(2, "26.3")];
        let sources = rank_migration_sources(&target, &clusters);
        assert_eq!(sources.iter().map(|c| c.id).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn migration_targets_follow_loader_direction() {
        let fabric = user_cluster(1, "1.8.9");
        let ornithe = Cluster {
            id: 2,
            mc_loader: GameLoader::Ornithe,
            ..user_cluster(2, "1.8.9")
        };
        let clusters = [fabric.clone(), ornithe.clone()];
        let ids = |list: Vec<Cluster>| list.iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(rank_migration_targets(&fabric, &clusters)), [2]);
        assert!(rank_migration_targets(&ornithe, &clusters).is_empty());
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MigrationOutcome {
    pub migrated: usize,
    pub total: usize,
    pub session_id: uuid::Uuid,
}

// A validation failure leaves the offer available on the next startup.
async fn validate_and_consume_offer<T>(
    validation: impl Future<Output = oneclient_content::ContentResult<T>>,
    consume: impl FnOnce(),
) -> oneclient_content::ContentResult<T> {
    let plan = validation.await?;
    consume();
    Ok(plan)
}

async fn inherit_after_migration<F>(
    migrated: usize,
    inherit: impl FnOnce() -> F,
) -> oneclient_content::ContentResult<()>
where
    F: Future<Output = oneclient_content::ContentResult<()>>,
{
    if migrated == 0 {
        return Ok(());
    }
    inherit().await
}

pub async fn migrate_release_packages(
    state: &Arc<LauncherState>,
    source: Option<&Cluster>,
    target: &Cluster,
    plan: Option<&ReleaseMigrationPlan>,
    packages: Vec<ReleaseMigrationPackage>,
    copy_configs_too: bool,
    title: String,
) -> oneclient_content::ContentResult<Option<MigrationOutcome>> {
    migrate_release_packages_with(
        state,
        source,
        target,
        plan,
        packages,
        copy_configs_too,
        title,
        || {},
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn migrate_release_packages_with(
    state: &Arc<LauncherState>,
    source: Option<&Cluster>,
    target: &Cluster,
    plan: Option<&ReleaseMigrationPlan>,
    packages: Vec<ReleaseMigrationPackage>,
    copy_configs_too: bool,
    title: String,
    on_validated: impl FnOnce(),
) -> oneclient_content::ContentResult<Option<MigrationOutcome>> {
    let _write = crate::busy::ClusterWrite::take(target.id);
    let content = state.services.content();
    let instance = oneclient_content::packages::instance_package_guard(target.id).await;
    if packages.is_empty() {
        if let Some(source) = source
            && let Err(err) =
                oneclient_content::bundles::inherit_bundle_choices(source.id, target.id, &content)
                    .await
        {
            tracing::warn!(error = %err, "could not carry the bundle choices over to the target");
        }
        on_validated();
        return Ok(None);
    }

    let mutation = oneclient_content::packages::package_mutation_guard().await;
    let (packages, dependencies) = validate_and_consume_offer(
        revalidate_release_migration(target.id, packages, state.bundles.as_ref(), &content),
        on_validated,
    )
    .await?;
    drop(mutation);
    let unavailable: Vec<_> = plan
        .into_iter()
        .flat_map(|plan| &plan.unavailable)
        .filter(|skip| skip.reason == SkipReason::NoCompatibleVersion)
        .cloned()
        .collect();
    let waitlisted = !source.is_some_and(|source| source.mc_loader != target.mc_loader);
    let total = packages.len() + dependencies.len();

    let session = oneclient_events::GroupedProgressSession::start(&state.services.events, title);
    session.expect(
        oneclient_events::TaskCategory::Packages,
        total as u64,
        total as u64,
    );

    let mut migrated = 0usize;
    let mut blocked: HashSet<String> = HashSet::new();
    for dependency in &dependencies {
        let enabled = dependency.enabled_for(&packages);
        let child = session.child(
            dependency.project.name.clone(),
            1,
            oneclient_events::TaskCategory::Packages,
        );
        let mutation = oneclient_content::packages::package_mutation_guard().await;
        let applied = apply_release_migration_dependency(
            target.id,
            dependency,
            enabled,
            Some(&child),
            &content,
        )
        .await;
        drop(mutation);
        match applied {
            Ok(_) => migrated += 1,
            Err(err) => {
                tracing::warn!(
                    dependency = %dependency.project.name,
                    error = %err,
                    "release migration failed for dependency"
                );
                blocked.extend(dependency.required_by.iter().cloned());
            }
        }
        child.finish();
    }

    for package in &packages {
        let child = session.child(
            package.display_name.clone(),
            1,
            oneclient_events::TaskCategory::Packages,
        );
        if blocked.contains(&package.source_hash) {
            tracing::warn!(
                package = %package.display_name,
                "skipping release migration for a package whose dependency failed"
            );
            child.finish();
            continue;
        }
        let mutation = oneclient_content::packages::package_mutation_guard().await;
        let applied =
            apply_release_migration_package(target.id, package, Some(&child), &content).await;
        drop(mutation);
        match applied {
            Ok(_) => migrated += 1,
            Err(err) => tracing::warn!(
                package = %package.display_name,
                error = %err,
                "release migration failed for package"
            ),
        }
        child.finish();
    }

    if let Some(source) = source
        && let Err(err) = inherit_after_migration(migrated, || {
            oneclient_content::bundles::inherit_bundle_choices(source.id, target.id, &content)
        })
        .await
    {
        tracing::warn!(error = %err, "could not carry the bundle choices over to the target");
    }
    drop(instance);

    if !waitlisted {
        tracing::info!(
            target_cluster_id = target.id,
            skipped = unavailable.len(),
            "cross-loader migration, not adding packages without a build to the waitlist"
        );
    } else if let Err(err) = add_to_waitlist(target.id, &unavailable, &content).await {
        tracing::warn!(error = %err, "could not add packages without a build to the migration waitlist");
    }

    if let Some(source) = source.filter(|_| copy_configs_too) {
        match copy_configs(state, source, target).await {
            Ok(copied) => tracing::info!(copied, "copied config files into the target"),
            Err(err) => tracing::warn!(error = %err, "could not copy config files"),
        }
    }

    Ok(Some(MigrationOutcome {
        migrated,
        total,
        session_id: session.detach(),
    }))
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use std::future::ready;

    #[tokio::test]
    async fn failed_migration_does_not_copy_bundle_choices() {
        use std::cell::Cell;
        let copies = Cell::new(0);
        inherit_after_migration(0, || {
            copies.set(copies.get() + 1);
            ready(Ok(()))
        })
        .await
        .unwrap();
        assert_eq!(copies.get(), 0);
        inherit_after_migration(1, || {
            copies.set(copies.get() + 1);
            ready(Ok(()))
        })
        .await
        .unwrap();
        assert_eq!(copies.get(), 1);
    }

    #[tokio::test]
    async fn failed_recheck_keeps_the_pending_offer_for_a_successful_retry() {
        let mut pending = vec!["release-offer".to_owned()];
        let failed = ready(Err::<(), _>(oneclient_content::ContentError::InvalidData {
            reason: "a required build disappeared".into(),
        }));
        assert!(
            validate_and_consume_offer(failed, || pending.clear())
                .await
                .is_err()
        );
        assert_eq!(pending, ["release-offer"]);

        validate_and_consume_offer(ready(Ok(())), || pending.clear())
            .await
            .unwrap();
        assert!(pending.is_empty());
    }
}
