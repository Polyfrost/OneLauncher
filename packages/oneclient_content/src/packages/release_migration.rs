use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::StreamExt;
use tokio::sync::OnceCell;

use chrono::Utc;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::dao::release_migration_waitlist as waitlist_dao;
use oneclient_db::models::{ClusterRow, ReleaseMigrationWaitlistRow, SeenStatus};
use oneclient_events::GroupedProgressChild;

use crate::bundles::{BundlesManager, enabled_bundle_projects};
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::bridge::{Bridge, Bridging, PackageKey, resolve_as};
use crate::packages::dependencies::{
    ResolvedDependency, resolve_one, resolves_dependencies, supports_game_version,
};
use crate::packages::store::PackageStore;
use crate::packages::types::{
    DependencyKind, InstalledPackage, ProjectDetail, VersionDependency, VersionDetail,
};
use crate::packages::updates::{Candidate, browser_installed_any, bundle_projects};

pub const MIGRATED_CONTENT_TYPES: [ContentType; 3] = [
    ContentType::Mod,
    ContentType::ResourcePack,
    ContentType::Shader,
];

const DEPENDENCY_DEPTH: usize = 4;

const SOURCE_CONCURRENCY: usize = 3;
const DEPENDENCY_CONCURRENCY: usize = 6;

#[derive(Debug, Clone)]
pub struct ReleaseMigrationPackage {
    pub source_hash: String,
    pub enabled: bool,
    pub provider: ProviderId,
    pub project_id: String,
    pub bridged: Option<GameLoader>,
    pub content_type: ContentType,
    pub display_name: String,
    pub version: VersionDetail,
    pub version_name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    NoCompatibleVersion,
    ProviderUnavailable,
    MissingDependency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseMigrationSkip {
    pub source_hash: String,
    pub enabled: bool,
    pub provider: ProviderId,
    pub project_id: String,
    pub bridged: Option<GameLoader>,
    pub content_type: ContentType,
    pub display_name: String,
    pub reason: SkipReason,
}

#[derive(Debug, Clone)]
pub struct ReleaseMigrationDependency {
    pub provider: ProviderId,
    pub bridged: Option<GameLoader>,
    pub project: ProjectDetail,
    pub version: VersionDetail,
    pub required_by: Vec<String>,
}

impl ReleaseMigrationPackage {
    fn package(&self) -> PackageKey {
        PackageKey::new(self.provider, self.project_id.clone(), self.bridged)
    }

    /// Bridges go in before anything else so the bridged builds that follow
    /// find them in the target
    #[must_use]
    pub fn is_bridge(&self) -> bool {
        self.bridged.is_none() && Bridge::of_project(self.provider, &self.project_id).is_some()
    }
}

impl ReleaseMigrationDependency {
    fn package(&self) -> PackageKey {
        PackageKey::new(self.provider, self.project.id.clone(), self.bridged)
    }

    #[must_use]
    pub fn version_name(&self) -> String {
        version_label(&self.version)
    }

    #[must_use]
    pub fn size(&self) -> u64 {
        self.version.primary_file().map_or(0, |file| file.size)
    }

    #[must_use]
    pub fn is_needed_by(&self, selected_hashes: &HashSet<String>) -> bool {
        self.required_by
            .iter()
            .any(|hash| selected_hashes.contains(hash))
    }

    #[must_use]
    pub fn enabled_for(&self, packages: &[ReleaseMigrationPackage]) -> bool {
        packages
            .iter()
            .any(|package| package.enabled && self.required_by.contains(&package.source_hash))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReleaseMigrationPlan {
    pub source_cluster_id: i64,
    pub target_cluster_id: i64,
    pub packages: Vec<ReleaseMigrationPackage>,
    pub dependencies: Vec<ReleaseMigrationDependency>,
    pub unavailable: Vec<ReleaseMigrationSkip>,
    pub unreachable: bool,
}

impl ReleaseMigrationPlan {
    #[must_use]
    pub fn offered(&self, content_type: ContentType) -> usize {
        self.packages
            .iter()
            .filter(|package| package.content_type == content_type)
            .count()
    }
}

fn version_label(version: &VersionDetail) -> String {
    if version.version_number.is_empty() {
        version.name.clone()
    } else {
        version.version_number.clone()
    }
}

async fn migratable_candidates(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<Vec<Candidate>> {
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let bundle_projects = bundle_projects(&tracked);
    let bundle_hashes: HashSet<String> = tracked.into_iter().map(|row| row.hash).collect();

    Ok(
        browser_installed_any(&linked, &bundle_hashes, &bundle_projects)
            .into_iter()
            .filter(|candidate| MIGRATED_CONTENT_TYPES.contains(&candidate.content_type))
            .collect(),
    )
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn has_migratable_packages(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<bool> {
    Ok(!migratable_candidates(cluster_id, ctx).await?.is_empty())
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn migration_check(
    source_cluster_id: i64,
    mc_version: &str,
    loader: GameLoader,
    ctx: &ContentCtx,
) -> ContentResult<(usize, usize)> {
    let candidates = migratable_candidates(source_cluster_id, ctx).await?;
    let total = candidates.len();

    let mut found = 0;
    for ((provider_id, bridged), candidates) in by_provider(candidates) {
        let loader = bridged.unwrap_or(loader);
        let latest = match latest_builds(provider_id, &candidates, mc_version, loader, ctx).await {
            Ok(latest) => latest,
            Err(err) if err.is_transient() => return Err(err),
            Err(err) => {
                tracing::warn!(provider = ?provider_id, error = %err, "migration check failed for the provider");
                continue;
            }
        };
        found += candidates
            .iter()
            .filter(|candidate| {
                latest.get(&candidate.hash).is_some_and(|version| {
                    fits_target(version, candidate.content_type, mc_version, loader)
                })
            })
            .count();
    }
    Ok((found, total))
}

fn by_provider(
    candidates: Vec<Candidate>,
) -> HashMap<(ProviderId, Option<GameLoader>), Vec<Candidate>> {
    let mut grouped: HashMap<(ProviderId, Option<GameLoader>), Vec<Candidate>> = HashMap::new();
    for candidate in candidates {
        grouped
            .entry((candidate.provider, candidate.bridged))
            .or_default()
            .push(candidate);
    }
    grouped
}

async fn latest_builds(
    provider_id: ProviderId,
    candidates: &[Candidate],
    mc_version: &str,
    loader: GameLoader,
    ctx: &ContentCtx,
) -> ContentResult<HashMap<String, VersionDetail>> {
    let installed: Vec<InstalledPackage> = candidates
        .iter()
        .map(|candidate| InstalledPackage {
            hash: candidate.hash.clone(),
            project_id: candidate.project_id.clone(),
            content_type: candidate.content_type,
        })
        .collect();
    ctx.providers
        .get(provider_id)?
        .latest_for_game_version(&installed, mc_version, loader, ctx)
        .await
}

#[tracing::instrument(level = "debug", skip(bundles, ctx))]
pub async fn has_packages_to_migrate(
    source_cluster_id: i64,
    target_cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<bool> {
    let candidates = migratable_candidates(source_cluster_id, ctx).await?;
    if candidates.is_empty() {
        return Ok(false);
    }
    let present = target_projects(target_cluster_id, bundles, ctx).await?;
    Ok(candidates
        .iter()
        .any(|candidate| !present.contains(&candidate.package())))
}

async fn target_projects(
    target_cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<HashSet<PackageKey>> {
    let mut projects: HashSet<PackageKey> =
        PackageStore::list_linked_artifacts(target_cluster_id, ctx)
            .await?
            .iter()
            .filter_map(PackageKey::of)
            .collect();
    // The tracking row stores only the project id, so it stands for a native
    // copy from either provider
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, target_cluster_id).await?;
    for project_id in bundle_projects(&tracked) {
        projects.insert(PackageKey::native(ProviderId::Modrinth, project_id.clone()));
        projects.insert(PackageKey::native(ProviderId::CurseForge, project_id));
    }
    match enabled_bundle_projects(target_cluster_id, bundles, ctx).await {
        Ok(from_bundles) => projects.extend(from_bundles),
        Err(err) => tracing::warn!(
            target_cluster_id,
            error = %err,
            "could not read the target's bundles, treating only installed packages as present"
        ),
    }
    Ok(projects)
}

fn fits_target(
    version: &VersionDetail,
    content_type: ContentType,
    mc_version: &str,
    loader: GameLoader,
) -> bool {
    if version.primary_file().is_none()
        || !supports_game_version(&version.game_versions, mc_version)
    {
        return false;
    }
    content_type != ContentType::Mod
        || !loader.is_modded()
        || version.loaders.is_empty()
        || version
            .loaders
            .iter()
            .any(|other| loader.compatible_with(*other))
}

type Lookup = Option<ResolvedDependency>;
type LookupCells = HashMap<(ProviderId, i64, String), Arc<OnceCell<Lookup>>>;

struct Unreachable;

#[derive(Default)]
pub struct DependencyCache {
    entries: Mutex<LookupCells>,
}

fn dependency_key(dep: &VersionDependency) -> Option<String> {
    dep.version_id
        .as_ref()
        .map(|version_id| format!("version:{version_id}"))
        .or_else(|| {
            dep.project_id
                .as_ref()
                .map(|project_id| format!("project:{project_id}"))
        })
}

impl DependencyCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn cell(&self, provider_id: ProviderId, loader: i64, key: String) -> Arc<OnceCell<Lookup>> {
        Arc::clone(
            self.entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry((provider_id, loader, key))
                .or_default(),
        )
    }

    async fn lookup(
        &self,
        provider_id: ProviderId,
        dep: &VersionDependency,
        target: &ClusterRow,
        ctx: &ContentCtx,
    ) -> Result<Lookup, Unreachable> {
        let Some(key) = dependency_key(dep) else {
            return Ok(None);
        };

        let cell = self.cell(provider_id, target.mc_loader, key);
        cell.get_or_try_init(|| async {
			let provider = match ctx.providers.get(provider_id) {
				Ok(provider) => provider,
				Err(_) => return Ok(None),
			};
			match resolve_one(provider, dep, target, ctx).await {
				Ok(resolved) => Ok(resolved),
				Err(err) if err.is_transient() => Err(Unreachable),
				Err(err) => {
					tracing::warn!(?dep, %err, "could not resolve a dependency for release migration");
					Ok(None)
				}
			}
		})
		.await
		.cloned()
    }

    async fn resolve(
        &self,
        (provider_id, bridged): (ProviderId, Option<GameLoader>),
        root: &VersionDetail,
        target: &ClusterRow,
        present: &HashSet<PackageKey>,
        ctx: &ContentCtx,
    ) -> Result<Option<Vec<ResolvedDependency>>, Unreachable> {
        let target = &resolve_as(target, bridged);
        let key = |project_id: &str| PackageKey::new(provider_id, project_id, bridged);
        let mut seen: HashSet<PackageKey> = HashSet::new();
        seen.insert(key(&root.project_id));

        let mut queue: VecDeque<(VersionDependency, usize)> = root
            .dependencies
            .iter()
            .filter(|dep| dep.kind == DependencyKind::Required)
            .map(|dep| (dep.clone(), 1))
            .collect();

        let mut found = Vec::new();
        while let Some((dep, depth)) = queue.pop_front() {
            if let Some(project_id) = &dep.project_id
                && (seen.contains(&key(project_id)) || present.contains(&key(project_id)))
            {
                continue;
            }

            let Some(resolved) = self.lookup(provider_id, &dep, target, ctx).await? else {
                return Ok(None);
            };

            let package = key(&resolved.version.project_id);
            if present.contains(&package) || !seen.insert(package) {
                continue;
            }

            if depth < DEPENDENCY_DEPTH {
                for next in resolved
                    .version
                    .dependencies
                    .iter()
                    .filter(|next| next.kind == DependencyKind::Required)
                {
                    queue.push_back((next.clone(), depth + 1));
                }
            }

            found.push(resolved);
        }

        Ok(Some(found))
    }
}

#[tracing::instrument(level = "debug", skip(source_cluster_ids, bundles, ctx))]
pub async fn plan_release_migrations(
    source_cluster_ids: &[i64],
    target_cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> Vec<(i64, ContentResult<ReleaseMigrationPlan>)> {
    let cache = DependencyCache::new();

    futures_util::stream::iter(source_cluster_ids.iter().copied().map(|source_cluster_id| {
        let cache = &cache;
        async move {
            let plan = plan_release_migration_cached(
                source_cluster_id,
                target_cluster_id,
                cache,
                bundles,
                ctx,
            )
            .await;
            (source_cluster_id, plan)
        }
    }))
    .buffer_unordered(SOURCE_CONCURRENCY)
    .collect::<Vec<_>>()
    .await
}

#[tracing::instrument(level = "debug", skip(cache, bundles, ctx))]
async fn plan_release_migration_cached(
    source_cluster_id: i64,
    target_cluster_id: i64,
    cache: &DependencyCache,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<ReleaseMigrationPlan> {
    let target = PackageStore::get_cluster(target_cluster_id, ctx).await?;
    let present = target_projects(target_cluster_id, bundles, ctx).await?;

    let candidates: Vec<Candidate> = migratable_candidates(source_cluster_id, ctx)
        .await?
        .into_iter()
        .filter(|candidate| !present.contains(&candidate.package()))
        .collect();

    let evaluation = evaluate_candidates(candidates, &target, &present, cache, ctx).await;

    let mut plan = ReleaseMigrationPlan {
        source_cluster_id,
        target_cluster_id,
        packages: evaluation.packages,
        dependencies: evaluation.dependencies,
        unavailable: evaluation.unavailable,
        unreachable: evaluation.unreachable,
    };

    plan.packages
        .sort_by_key(|package| package.display_name.to_lowercase());
    plan.dependencies
        .sort_by_key(|dependency| dependency.project.name.to_lowercase());
    plan.unavailable
        .sort_by_key(|skip| skip.display_name.to_lowercase());

    Ok(plan)
}

#[derive(Default)]
struct Evaluation {
    packages: Vec<ReleaseMigrationPackage>,
    dependencies: Vec<ReleaseMigrationDependency>,
    unavailable: Vec<ReleaseMigrationSkip>,
    unreachable: bool,
}

async fn evaluate_candidates(
    candidates: Vec<Candidate>,
    target: &ClusterRow,
    present: &HashSet<PackageKey>,
    cache: &DependencyCache,
    ctx: &ContentCtx,
) -> Evaluation {
    let target_loader =
        GameLoader::from_repr(target.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    let mut evaluation = Evaluation::default();
    let candidates = native_on_target(candidates, Bridging::of(target));

    let mut offered: Vec<ReleaseMigrationPackage> = Vec::new();

    for ((provider_id, bridged), candidates) in by_provider(candidates) {
        let loader = bridged.unwrap_or(target_loader);
        let found = match latest_builds(provider_id, &candidates, &target.mc_version, loader, ctx)
            .await
        {
            Ok(found) => found,
            Err(err) if err.is_transient() => {
                tracing::warn!(provider = ?provider_id, error = %err, "release migration check could not reach the provider");
                evaluation.unreachable = true;
                continue;
            }
            Err(err) => {
                tracing::warn!(provider = ?provider_id, error = %err, "release migration check failed for the provider");
                evaluation
                    .unavailable
                    .extend(
                        candidates
                            .into_iter()
                            .map(|candidate| ReleaseMigrationSkip {
                                source_hash: candidate.hash,
                                enabled: candidate.enabled,
                                provider: provider_id,
                                project_id: candidate.project_id,
                                bridged,
                                content_type: candidate.content_type,
                                display_name: candidate.display_name,
                                reason: SkipReason::ProviderUnavailable,
                            }),
                    );
                continue;
            }
        };

        for candidate in candidates {
            let version = found.get(&candidate.hash).filter(|version| {
                fits_target(version, candidate.content_type, &target.mc_version, loader)
            });

            match version {
                Some(version) => offered.push(ReleaseMigrationPackage {
                    source_hash: candidate.hash,
                    enabled: candidate.enabled,
                    provider: provider_id,
                    project_id: candidate.project_id,
                    bridged,
                    content_type: candidate.content_type,
                    display_name: candidate.display_name,
                    version: version.clone(),
                    version_name: version_label(version),
                    size: version.primary_file().map_or(0, |file| file.size),
                }),
                None => evaluation.unavailable.push(ReleaseMigrationSkip {
                    source_hash: candidate.hash,
                    enabled: candidate.enabled,
                    provider: provider_id,
                    project_id: candidate.project_id,
                    bridged,
                    content_type: candidate.content_type,
                    display_name: candidate.display_name,
                    reason: SkipReason::NoCompatibleVersion,
                }),
            }
        }
    }

    if evaluation.unreachable {
        return evaluation;
    }

    let (offered, unbridged) = split_unbridged(offered, Bridging::of(target));
    evaluation.unavailable.extend(unbridged);

    resolve_migration_packages(offered, target, present, cache, ctx, evaluation).await
}

/// A build the target loads by itself is migrated as a native copy. When the
/// source also has a native copy of that project, only one of them is kept.
fn native_on_target(candidates: Vec<Candidate>, target: Bridging) -> Vec<Candidate> {
    let mut seen: HashSet<PackageKey> = HashSet::new();
    candidates
        .into_iter()
        .map(|mut candidate| {
            if candidate
                .bridged
                .is_some_and(|loader| target.loads_natively(loader))
            {
                candidate.bridged = None;
            }
            candidate
        })
        .filter(|candidate| seen.insert(candidate.package()))
        .collect()
}

/// A bridged build only works once its bridge is in the target, either already
/// or as a package of the same migration. Otherwise it waits with the
/// bridge for a build of the new version.
fn split_unbridged(
    offered: Vec<ReleaseMigrationPackage>,
    target: Bridging,
) -> (Vec<ReleaseMigrationPackage>, Vec<ReleaseMigrationSkip>) {
    let bridging = offered
        .iter()
        .filter(|package| package.is_bridge())
        .filter_map(|package| Bridge::of_project(package.provider, &package.project_id))
        .fold(target, Bridging::with);

    let (kept, unbridged): (Vec<_>, Vec<_>) = offered.into_iter().partition(|package| {
        package
            .bridged
            .is_none_or(|loader| bridging.carries(loader))
    });
    let skipped = unbridged
        .into_iter()
        .map(|package| ReleaseMigrationSkip {
            source_hash: package.source_hash,
            enabled: package.enabled,
            provider: package.provider,
            project_id: package.project_id,
            bridged: package.bridged,
            content_type: package.content_type,
            display_name: package.display_name,
            reason: SkipReason::NoCompatibleVersion,
        })
        .collect();
    (kept, skipped)
}

/// Re-resolves the selected packages against current links. The caller holds
/// the package mutation guard from this check through application of the plan.
pub async fn revalidate_release_migration(
    cluster_id: i64,
    packages: Vec<ReleaseMigrationPackage>,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<(Vec<ReleaseMigrationPackage>, Vec<ReleaseMigrationDependency>)> {
    let target = PackageStore::get_cluster(cluster_id, ctx).await?;
    let present = target_projects(cluster_id, bundles, ctx).await?;
    let evaluation = resolve_migration_packages(
        packages, &target, &present, &DependencyCache::new(), ctx, Evaluation::default(),
    ).await;

    if evaluation.unreachable || !evaluation.unavailable.is_empty() {
        return Err(crate::error::ContentError::InvalidData {
            reason: "Could not verify all selected packages' current dependencies".into(),
        });
    }

    Ok((evaluation.packages, evaluation.dependencies))
}

async fn resolve_migration_packages(
    offered: Vec<ReleaseMigrationPackage>,
    target: &ClusterRow,
    present: &HashSet<PackageKey>,
    cache: &DependencyCache,
    ctx: &ContentCtx,
    mut evaluation: Evaluation,
) -> Evaluation {
    let resolved_packages =
        futures_util::stream::iter(offered.into_iter().map(|package| async move {
            let resolved = if resolves_dependencies(package.content_type) {
                cache
                    .resolve(
                        (package.provider, package.bridged),
                        &package.version,
                        target,
                        present,
                        ctx,
                    )
                    .await
            } else {
                Ok(Some(Vec::new()))
            };
            (package, resolved)
        }))
        .buffer_unordered(DEPENDENCY_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    let mut dependencies: Vec<ReleaseMigrationDependency> = Vec::new();
    for (package, resolved) in resolved_packages {
        let resolved = match resolved {
            Ok(resolved) => resolved,
            Err(Unreachable) => {
                evaluation.unreachable = true;
                return evaluation;
            }
        };

        let Some(resolved) = resolved else {
            evaluation.unavailable.push(ReleaseMigrationSkip {
                source_hash: package.source_hash,
                enabled: package.enabled,
                provider: package.provider,
                project_id: package.project_id,
                bridged: package.bridged,
                content_type: package.content_type,
                display_name: package.display_name,
                reason: SkipReason::MissingDependency,
            });
            continue;
        };

        for dependency in resolved {
            let wanted = PackageKey::new(
                package.provider,
                dependency.project.id.clone(),
                package.bridged,
            );
            match dependencies
                .iter_mut()
                .find(|existing| existing.package() == wanted)
            {
                Some(existing) => existing.required_by.push(package.source_hash.clone()),
                None => dependencies.push(ReleaseMigrationDependency {
                    provider: package.provider,
                    bridged: package.bridged,
                    project: dependency.project,
                    version: dependency.version,
                    required_by: vec![package.source_hash.clone()],
                }),
            }
        }

        evaluation.packages.push(package);
    }

    let libraries: HashSet<String> = evaluation
        .packages
        .iter()
        .filter(|package| {
            dependencies
                .iter()
                .any(|dependency| dependency.package() == package.package())
        })
        .map(|package| package.source_hash.clone())
        .collect();

    evaluation
        .packages
        .retain(|package| !libraries.contains(&package.source_hash));
    for dependency in &mut dependencies {
        dependency
            .required_by
            .retain(|hash| !libraries.contains(hash));
    }
    dependencies.retain(|dependency| !dependency.required_by.is_empty());

    evaluation.dependencies = dependencies;
    evaluation
}

pub const WAITLIST_DAYS: i64 = 30;

fn waitlist_loader(bridged: Option<GameLoader>) -> i64 {
    bridged.map_or(0, |loader| loader as i64)
}

#[tracing::instrument(level = "debug", skip(skips, ctx))]
pub async fn add_to_waitlist(
    target_cluster_id: i64,
    skips: &[ReleaseMigrationSkip],
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let now = Utc::now();
    let added_at = now.to_rfc3339();
    let expires_at = (now + chrono::Duration::days(WAITLIST_DAYS)).to_rfc3339();

    for skip in skips {
        waitlist_dao::upsert(
            &ctx.db,
            target_cluster_id,
            skip.provider as i64,
            &skip.project_id,
            waitlist_loader(skip.bridged),
            skip.content_type as i64,
            &skip.source_hash,
            &skip.display_name,
            &added_at,
            &expires_at,
            skip.enabled,
        )
        .await?;
    }

    Ok(())
}

#[derive(Debug, Clone)]
pub struct WaitlistInstall {
    pub cluster_id: i64,
    pub cluster_name: String,
    pub mc_version: String,
    pub names: Vec<String>,
}

#[tracing::instrument(level = "debug", skip(bundles, is_running, ctx))]
pub async fn process_waitlist(
    bundles: &BundlesManager,
    is_running: impl Fn(i64) -> bool,
    ctx: &ContentCtx,
) -> ContentResult<Vec<WaitlistInstall>> {
    let expired = waitlist_dao::delete_expired(&ctx.db, &Utc::now().to_rfc3339()).await?;
    if expired > 0 {
        tracing::info!(
            expired,
            "dropped expired release migration waitlist entries"
        );
    }

    let mut by_cluster: std::collections::BTreeMap<i64, Vec<ReleaseMigrationWaitlistRow>> =
        std::collections::BTreeMap::new();
    let rows = waitlist_dao::list_all(&ctx.db).await?;
    tracing::info!(
        entries = rows.len(),
        expired,
        "checking the release migration waitlist for new builds"
    );
    for row in rows {
        by_cluster
            .entry(row.target_cluster_id)
            .or_default()
            .push(row);
    }

    let cache = DependencyCache::new();
    let mut installs = Vec::new();

    for (cluster_id, rows) in by_cluster {
        if is_running(cluster_id) {
            tracing::info!(
                cluster_id,
                waiting = rows.len(),
                "skipping the waitlist check for a running cluster"
            );
            continue;
        }
        let _mutation = crate::packages::package_mutation_guard().await;
        let target = match PackageStore::get_cluster(cluster_id, ctx).await {
            Ok(target) => target,
            Err(err) => {
                tracing::warn!(cluster_id, %err, "could not read a waitlisted cluster, skipping it");
                continue;
            }
        };
        let present = match target_projects(cluster_id, bundles, ctx).await {
            Ok(present) => present,
            Err(err) => {
                tracing::warn!(cluster_id, %err, "could not read a waitlisted cluster's packages, skipping it");
                continue;
            }
        };

        let mut candidates = Vec::new();
        for row in rows {
            let (Some(provider), Some(content_type)) = (
                ProviderId::from_repr(row.provider as u8),
                ContentType::from_repr(row.content_type as u8),
            ) else {
                waitlist_dao::delete(
                    &ctx.db,
                    cluster_id,
                    row.provider,
                    &row.project_id,
                    row.bridged_loader,
                )
                .await?;
                continue;
            };
            let bridged = GameLoader::from_repr(row.bridged_loader as u8)
                .filter(|loader| Bridge::carrying(*loader).is_some());
            if present.contains(&PackageKey::new(provider, row.project_id.clone(), bridged)) {
                tracing::info!(
                    cluster_id,
                    package = %row.display_name,
                    "waitlisted package is already in the cluster, dropping it"
                );
                waitlist_dao::delete(
                    &ctx.db,
                    cluster_id,
                    row.provider,
                    &row.project_id,
                    row.bridged_loader,
                )
                .await?;
                continue;
            }
            candidates.push(Candidate {
                hash: row.source_hash,
                provider,
                content_type,
                project_id: row.project_id,
                version_id: String::new(),
                display_name: row.display_name,
                display_version: String::new(),
                published_at: None,
                enabled: row.enabled != 0,
                bridged,
            });
        }
        if candidates.is_empty() {
            continue;
        }

        let waitlisted: HashSet<PackageKey> = candidates.iter().map(Candidate::package).collect();

        let checking: Vec<String> = candidates
            .iter()
            .map(|candidate| candidate.display_name.clone())
            .collect();
        tracing::info!(
            cluster_id,
            cluster = %target.name,
            mc_version = %target.mc_version,
            packages = ?checking,
            "checking waitlisted packages for {} builds",
            target.mc_version
        );

        let evaluation = evaluate_candidates(candidates, &target, &present, &cache, ctx).await;
        if evaluation.unreachable {
            tracing::warn!(
                cluster_id,
                "a provider could not be reached, keeping the waitlist for the next launch"
            );
            break;
        }

        tracing::info!(
            cluster_id,
            mc_version = %target.mc_version,
            available = ?evaluation
                .packages
                .iter()
                .map(|package| format!("{} {}", package.display_name, package.version_name))
                .collect::<Vec<_>>(),
            dependencies = ?evaluation
                .dependencies
                .iter()
                .map(|dependency| dependency.project.name.clone())
                .collect::<Vec<_>>(),
            still_waiting = ?evaluation
                .unavailable
                .iter()
                .map(|skip| format!("{} ({:?})", skip.display_name, skip.reason))
                .collect::<Vec<_>>(),
            "waitlist check finished for {} builds",
            target.mc_version
        );

        let mut names = Vec::new();
        let mut blocked: HashSet<String> = HashSet::new();

        let (bridges, others): (Vec<_>, Vec<_>) = evaluation
            .packages
            .iter()
            .partition(|package| package.is_bridge());
        for package in bridges {
            if apply_waitlisted_package(cluster_id, package, ctx).await? {
                names.push(package.display_name.clone());
            }
        }

        for dependency in &evaluation.dependencies {
            let enabled = dependency.enabled_for(&evaluation.packages);
            match apply_release_migration_dependency(cluster_id, dependency, enabled, None, ctx)
                .await
            {
                Ok(_) => {
                    if waitlisted.contains(&dependency.package()) {
                        waitlist_dao::delete(
                            &ctx.db,
                            cluster_id,
                            dependency.provider as i64,
                            &dependency.project.id,
                            waitlist_loader(dependency.bridged),
                        )
                        .await?;
                        names.push(dependency.project.name.clone());
                    }
                }
                Err(err) => {
                    tracing::warn!(dependency = %dependency.project.name, %err, "waitlisted package dependency failed to install");
                    blocked.extend(dependency.required_by.iter().cloned());
                }
            }
        }

        for package in others {
            if blocked.contains(&package.source_hash) {
                continue;
            }
            if apply_waitlisted_package(cluster_id, package, ctx).await? {
                names.push(package.display_name.clone());
            }
        }

        if !names.is_empty() {
            tracing::info!(
                cluster_id,
                cluster = %target.name,
                installed = ?names,
                "installed waitlisted packages that gained a {} build",
                target.mc_version
            );
            installs.push(WaitlistInstall {
                cluster_id,
                cluster_name: target.name.clone(),
                mc_version: target.mc_version.clone(),
                names,
            });
        }
    }

    Ok(installs)
}

async fn apply_waitlisted_package(
    cluster_id: i64,
    package: &ReleaseMigrationPackage,
    ctx: &ContentCtx,
) -> ContentResult<bool> {
    match apply_release_migration_package(cluster_id, package, None, ctx).await {
        Ok(_) => {
            waitlist_dao::delete(
                &ctx.db,
                cluster_id,
                package.provider as i64,
                &package.project_id,
                waitlist_loader(package.bridged),
            )
            .await?;
            Ok(true)
        }
        Err(err) => {
            tracing::warn!(package = %package.display_name, %err, "waitlisted package failed to install");
            Ok(false)
        }
    }
}

#[tracing::instrument(level = "debug", skip(dependency, child, ctx), fields(project_id = %dependency.project.id))]
pub async fn apply_release_migration_dependency(
    target_cluster_id: i64,
    dependency: &ReleaseMigrationDependency,
    enabled: bool,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    ensure_bridged(target_cluster_id, dependency.bridged, ctx).await?;
    let (installed, _) = PackageStore::install_to_cluster(
        dependency.provider,
        &dependency.project,
        &dependency.version,
        target_cluster_id,
        true,
        false,
        child,
        ctx,
    )
    .await?;

    artifact_dao::set_seen_status(&ctx.db, target_cluster_id, &installed.hash, SeenStatus::New)
        .await?;

    if !enabled {
        PackageStore::set_artifact_enabled_to(target_cluster_id, &installed.hash, false, ctx)
            .await?;
    }

    Ok(installed.hash)
}

#[tracing::instrument(level = "debug", skip(package, child, ctx), fields(project_id = %package.project_id))]
pub async fn apply_release_migration_package(
    target_cluster_id: i64,
    package: &ReleaseMigrationPackage,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    let project = ctx
        .providers
        .get(package.provider)?
        .get_project(&package.project_id, ctx)
        .await?;

    ensure_bridged(target_cluster_id, package.bridged, ctx).await?;
    let (installed, _) = PackageStore::install_to_cluster(
        package.provider,
        &project,
        &package.version,
        target_cluster_id,
        true,
        false,
        child,
        ctx,
    )
    .await?;

    artifact_dao::set_seen_status(&ctx.db, target_cluster_id, &installed.hash, SeenStatus::New)
        .await?;

    if !package.enabled {
        PackageStore::set_artifact_enabled_to(target_cluster_id, &installed.hash, false, ctx)
            .await?;
    }

    Ok(installed.hash)
}

/// A bridged build installed without its bridge would count as the native
/// copy and replace it
async fn ensure_bridged(
    target_cluster_id: i64,
    bridged: Option<GameLoader>,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let Some(loader) = bridged else {
        return Ok(());
    };
    let target = PackageStore::get_cluster(target_cluster_id, ctx).await?;
    if Bridging::of(&target).carries(loader) {
        return Ok(());
    }
    Err(crate::error::ContentError::InvalidData {
        reason: format!("The target has no bridge for {loader:?} mods"),
    })
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::packages::types::VersionFile;

    fn version(game_versions: &[&str], loaders: Vec<GameLoader>) -> VersionDetail {
        VersionDetail {
            version_id: "v".into(),
            project_id: "p".into(),
            name: "name".into(),
            version_number: "1.0".into(),
            changelog: None,
            game_versions: game_versions.iter().map(|v| (*v).to_string()).collect(),
            loaders,
            published: Utc::now(),
            downloads: 0,
            files: vec![VersionFile {
                sha1: "a".into(),
                url: "u".into(),
                file_name: "f.jar".into(),
                primary: true,
                size: 1,
                fingerprint: None,
            }],
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn a_mod_for_another_loader_is_not_offered() {
        let forge = version(&["26.3"], vec![GameLoader::Forge]);
        assert!(!fits_target(
            &forge,
            ContentType::Mod,
            "26.3",
            GameLoader::Fabric
        ));
    }

    #[test]
    fn a_mod_for_an_older_game_version_is_not_offered() {
        let old = version(&["26.2"], vec![GameLoader::Fabric]);
        assert!(!fits_target(
            &old,
            ContentType::Mod,
            "26.3",
            GameLoader::Fabric
        ));
    }

    #[test]
    fn resource_packs_ignore_the_cluster_loader() {
        let pack = version(&["26.3"], vec![GameLoader::Vanilla]);
        assert!(fits_target(
            &pack,
            ContentType::ResourcePack,
            "26.3",
            GameLoader::Fabric
        ));
    }

    #[test]
    fn a_version_without_files_is_not_offered() {
        let mut empty = version(&["26.3"], vec![GameLoader::Fabric]);
        empty.files.clear();
        assert!(!fits_target(
            &empty,
            ContentType::Mod,
            "26.3",
            GameLoader::Fabric
        ));
    }

    fn candidate(hash: &str, bridged: Option<GameLoader>) -> Candidate {
        Candidate {
            hash: hash.into(),
            provider: ProviderId::Modrinth,
            content_type: ContentType::Mod,
            project_id: "resourcefullib".into(),
            version_id: hash.into(),
            display_name: "Resourceful Lib".into(),
            display_version: "1.0".into(),
            published_at: None,
            enabled: true,
            bridged,
        }
    }

    #[test]
    fn a_bridged_copy_is_checked_against_its_own_loader() {
        let grouped = by_provider(vec![
            candidate("fabric", None),
            candidate("neoforge", Some(GameLoader::NeoForge)),
        ]);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[&(ProviderId::Modrinth, None)][0].hash, "fabric");
        assert_eq!(
            grouped[&(ProviderId::Modrinth, Some(GameLoader::NeoForge))][0].hash,
            "neoforge"
        );

        let neoforge = version(&["26.3"], vec![GameLoader::NeoForge]);
        assert!(fits_target(
            &neoforge,
            ContentType::Mod,
            "26.3",
            GameLoader::NeoForge
        ));
        assert!(!fits_target(
            &neoforge,
            ContentType::Mod,
            "26.3",
            GameLoader::Fabric
        ));
    }

    #[test]
    fn a_native_copy_in_the_target_does_not_hide_the_bridged_one() {
        let present: HashSet<PackageKey> = [candidate("fabric", None).package()].into();
        assert!(present.contains(&candidate("fabric-new", None).package()));
        assert!(!present.contains(&candidate("neoforge", Some(GameLoader::NeoForge)).package()));
    }

    fn offered(project_id: &str, bridged: Option<GameLoader>) -> ReleaseMigrationPackage {
        let neoforge = version(&["26.3"], vec![GameLoader::NeoForge]);
        ReleaseMigrationPackage {
            source_hash: format!("{project_id}-{bridged:?}"),
            enabled: true,
            provider: ProviderId::Modrinth,
            project_id: project_id.into(),
            bridged,
            content_type: ContentType::Mod,
            display_name: project_id.into(),
            version_name: version_label(&neoforge),
            version: neoforge,
            size: 1,
        }
    }

    #[test]
    fn a_bridged_build_waits_while_its_bridge_has_no_build() {
        let fabric = Bridging::new(GameLoader::Fabric, "26.3", 0);
        let (kept, skipped) = split_unbridged(
            vec![
                offered("resourcefullib", None),
                offered("resourcefullib", Some(GameLoader::NeoForge)),
            ],
            fabric,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].bridged, None);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].bridged, Some(GameLoader::NeoForge));
        assert_eq!(skipped[0].reason, SkipReason::NoCompatibleVersion);
    }

    #[test]
    fn a_bridged_build_migrates_with_its_bridge() {
        let fabric = Bridging::new(GameLoader::Fabric, "26.3", 0);
        let (kept, skipped) = split_unbridged(
            vec![
                offered("t87XZEqv", None),
                offered("resourcefullib", Some(GameLoader::NeoForge)),
            ],
            fabric,
        );
        assert_eq!(kept.len(), 2);
        assert!(skipped.is_empty());
        assert!(kept[0].is_bridge());
        assert!(!kept[1].is_bridge());

        let (kept, _) = split_unbridged(
            vec![offered("resourcefullib", Some(GameLoader::NeoForge))],
            fabric.with(Bridge::Kilt),
        );
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn a_build_the_target_loads_itself_migrates_as_native() {
        let neoforge = Bridging::new(GameLoader::NeoForge, "26.3", 0);
        let kept = native_on_target(
            vec![
                candidate("fabric", None),
                candidate("neoforge", Some(GameLoader::NeoForge)),
            ],
            neoforge,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].hash, "fabric");
        assert_eq!(kept[0].bridged, None);

        let fabric = Bridging::new(GameLoader::Fabric, "26.3", 0);
        let kept = native_on_target(
            vec![
                candidate("fabric", None),
                candidate("neoforge", Some(GameLoader::NeoForge)),
            ],
            fabric,
        );
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn packages_keep_a_stable_order_however_the_checks_finish() {
        let mut packages = vec!["Zoomify", "blur", "Sodium"];
        packages.sort_by_key(|name| name.to_lowercase());
        assert_eq!(packages, vec!["blur", "Sodium", "Zoomify"]);
    }

    #[test]
    fn pinned_versions_and_projects_cache_separately() {
        let pinned = VersionDependency {
            project_id: Some("fabric-api".into()),
            version_id: Some("v1".into()),
            kind: DependencyKind::Required,
        };
        let loose = VersionDependency {
            project_id: Some("fabric-api".into()),
            version_id: None,
            kind: DependencyKind::Required,
        };
        assert_eq!(dependency_key(&pinned).as_deref(), Some("version:v1"));
        assert_eq!(
            dependency_key(&loose).as_deref(),
            Some("project:fabric-api")
        );
    }
}
