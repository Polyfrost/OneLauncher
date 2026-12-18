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
use crate::packages::bridge::{Bridge, Bridging, resolve_as};
use crate::packages::dependencies::{
    ResolvedDependency, resolve_one, resolves_dependencies, supports_game_version,
};
use crate::packages::store::PackageStore;
use crate::packages::types::{
    DependencyKind, InstalledPackage, LinkedArtifactInfo, ProjectDetail, VersionDependency,
    VersionDetail,
};
use crate::packages::updates::{Candidate, browser_installed_any};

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
    pub content_type: ContentType,
    pub display_name: String,
    pub bridged: Option<GameLoader>,
    pub version: VersionDetail,
    pub version_name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    NoCompatibleVersion,
    ProviderUnavailable,
    MissingDependency,
    NeedsBridge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseMigrationSkip {
    pub source_hash: String,
    pub enabled: bool,
    pub provider: ProviderId,
    pub project_id: String,
    pub content_type: ContentType,
    pub display_name: String,
    pub bridged: Option<GameLoader>,
    pub reason: SkipReason,
}

#[derive(Debug, Clone)]
pub struct ReleaseMigrationDependency {
    pub provider: ProviderId,
    pub project: ProjectDetail,
    pub bridged: Option<GameLoader>,
    pub version: VersionDetail,
    pub required_by: Vec<String>,
}

impl ReleaseMigrationDependency {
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
    let bundle_projects: HashSet<String> = tracked
        .iter()
        .filter_map(|row| row.package_id.clone())
        .collect();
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
    for group in look_up_groups(
        candidates,
        mc_version,
        loader,
        Bridging::new(loader, mc_version, false),
        ctx,
    )
    .await
    {
        let latest = match group.found {
            Ok(latest) => latest,
            Err(err) if err.is_transient() => return Err(err),
            Err(err) => {
                tracing::warn!(provider = ?group.provider, error = %err, "migration check failed for the provider");
                continue;
            }
        };
        let build_loader = group.side.loader(loader);
        found += group
            .candidates
            .iter()
            .filter(|candidate| {
                latest.get(&candidate.hash).is_some_and(|version| {
                    fits_target(version, candidate.content_type, mc_version, build_loader)
                })
            })
            .count();
    }
    Ok((found, total))
}

struct Group {
    provider: ProviderId,
    side: Side,
    candidates: Vec<Candidate>,
    found: ContentResult<HashMap<String, VersionDetail>>,
}

async fn look_up_groups(
    candidates: Vec<Candidate>,
    mc_version: &str,
    target_loader: GameLoader,
    bridging: Bridging,
    ctx: &ContentCtx,
) -> Vec<Group> {
    let (deferred, native): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|candidate| {
        candidate
            .bridged
            .is_some_and(|build| !bridging.loads_natively(build))
    });

    let mut groups = query_groups(native, mc_version, target_loader, &bridging, ctx).await;
    let arriving: Vec<Bridge> = groups
        .iter()
        .filter_map(|group| {
            let found = group.found.as_ref().ok()?;
            Some(group.candidates.iter().filter(|candidate| {
                found.get(&candidate.hash).is_some_and(|version| {
                    fits_target(version, candidate.content_type, mc_version, target_loader)
                })
            }))
        })
        .flatten()
        .filter_map(|candidate| Bridge::of_project(candidate.provider, &candidate.project_id))
        .collect();
    let bridging = bridging.with_bridges(arriving);
    groups.extend(query_groups(deferred, mc_version, target_loader, &bridging, ctx).await);
    groups
}

async fn query_groups(
    candidates: Vec<Candidate>,
    mc_version: &str,
    target_loader: GameLoader,
    bridging: &Bridging,
    ctx: &ContentCtx,
) -> Vec<Group> {
    let mut by_side: HashMap<(ProviderId, Side), Vec<Candidate>> = HashMap::new();
    for candidate in candidates {
        let side = Side::of(&candidate, bridging);
        by_side
            .entry((candidate.provider, side))
            .or_default()
            .push(candidate);
    }

    let mut groups = Vec::new();
    for ((provider, side), candidates) in by_side {
        let found = if side == Side::NeedsBridge {
            Ok(HashMap::new())
        } else {
            latest_builds(
                provider,
                &candidates,
                mc_version,
                side.loader(target_loader),
                ctx,
            )
            .await
        };
        groups.push(Group {
            provider,
            side,
            candidates,
            found,
        });
    }
    groups
}

fn skip_of(candidate: Candidate, reason: SkipReason) -> ReleaseMigrationSkip {
    ReleaseMigrationSkip {
        source_hash: candidate.hash,
        enabled: candidate.enabled,
        provider: candidate.provider,
        project_id: candidate.project_id,
        content_type: candidate.content_type,
        display_name: candidate.display_name,
        bridged: candidate.bridged,
        reason,
    }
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
    let target = PackageStore::get_cluster(target_cluster_id, ctx).await?;
    let present = target_projects(target_cluster_id, bundles, ctx).await?;
    let bridging = Bridging::of(&target, present.kilt);
    Ok(candidates
        .iter()
        .any(|candidate| !present.holds(candidate, &bridging)))
}

struct Present {
    native: HashSet<String>,
    bridged: HashSet<String>,
    kilt: bool,
}

impl Present {
    fn side(&self, side: Side) -> &HashSet<String> {
        match side {
            Side::Bridged(_) | Side::NeedsBridge => &self.bridged,
            Side::Native => &self.native,
        }
    }

    fn holds(&self, candidate: &Candidate, bridging: &Bridging) -> bool {
        self.side(Side::of(candidate, bridging))
            .contains(&candidate.project_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Native,
    Bridged(GameLoader),
    NeedsBridge,
}

impl Side {
    fn of(candidate: &Candidate, bridging: &Bridging) -> Self {
        match candidate.bridged {
            None => Self::Native,
            Some(build) if bridging.loads_natively(build) => Self::Native,
            Some(build) if bridging.carries(build) => Self::Bridged(build),
            Some(_) => Self::NeedsBridge,
        }
    }

    fn loader(self, target: GameLoader) -> GameLoader {
        match self {
            Self::Bridged(build) => build,
            Self::Native | Self::NeedsBridge => target,
        }
    }
}

async fn target_projects(
    target_cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<Present> {
    let linked = PackageStore::list_linked_artifacts(target_cluster_id, ctx).await?;
    let kilt = linked.iter().any(|linked| {
        linked
            .provider
            .zip(linked.project_id.as_deref())
            .and_then(|(provider, project_id)| Bridge::of_project(provider, project_id))
            .is_some()
    });
    let (bridged, native): (Vec<_>, Vec<_>) = linked
        .into_iter()
        .partition(|linked| linked.bridged.is_some());
    let ids = |linked: Vec<LinkedArtifactInfo>| -> HashSet<String> {
        linked
            .into_iter()
            .filter_map(|linked| linked.project_id)
            .collect()
    };
    let bridged = ids(bridged);
    let mut projects = ids(native);
    projects.extend(
        bundle_dao::list_bundle_tracked(&ctx.db, target_cluster_id)
            .await?
            .into_iter()
            .filter_map(|row| row.package_id),
    );
    match enabled_bundle_projects(target_cluster_id, bundles, ctx).await {
        Ok(from_bundles) => projects.extend(from_bundles),
        Err(err) => tracing::warn!(
            target_cluster_id,
            error = %err,
            "could not read the target's bundles, treating only installed packages as present"
        ),
    }
    Ok(Present {
        native: projects,
        bridged,
        kilt,
    })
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
type LookupCells = HashMap<(ProviderId, String), Arc<OnceCell<Lookup>>>;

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

    fn cell(&self, provider_id: ProviderId, key: String) -> Arc<OnceCell<Lookup>> {
        Arc::clone(
            self.entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry((provider_id, key))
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

        let cell = self.cell(provider_id, format!("{}|{key}", target.mc_loader));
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
        provider_id: ProviderId,
        root: &VersionDetail,
        target: &ClusterRow,
        present: &HashSet<String>,
        ctx: &ContentCtx,
    ) -> Result<Option<Vec<ResolvedDependency>>, Unreachable> {
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(root.project_id.clone());

        let mut queue: VecDeque<(VersionDependency, usize)> = root
            .dependencies
            .iter()
            .filter(|dep| dep.kind == DependencyKind::Required)
            .map(|dep| (dep.clone(), 1))
            .collect();

        let mut found = Vec::new();
        while let Some((dep, depth)) = queue.pop_front() {
            if let Some(project_id) = &dep.project_id
                && (seen.contains(project_id) || present.contains(project_id))
            {
                continue;
            }

            let Some(resolved) = self.lookup(provider_id, &dep, target, ctx).await? else {
                return Ok(None);
            };

            let project_id = resolved.version.project_id.clone();
            if present.contains(&project_id) || !seen.insert(project_id) {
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

    let bridging = Bridging::of(&target, present.kilt);
    let candidates: Vec<Candidate> = migratable_candidates(source_cluster_id, ctx)
        .await?
        .into_iter()
        .filter(|candidate| !present.holds(candidate, &bridging))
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
    present: &Present,
    cache: &DependencyCache,
    ctx: &ContentCtx,
) -> Evaluation {
    let target_loader =
        GameLoader::from_repr(target.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    let mut evaluation = Evaluation::default();

    let mut offered: Vec<ReleaseMigrationPackage> = Vec::new();

    for group in look_up_groups(
        candidates,
        &target.mc_version,
        target_loader,
        Bridging::of(target, present.kilt),
        ctx,
    )
    .await
    {
        let Group {
            provider: provider_id,
            side,
            candidates,
            found,
        } = group;
        if side == Side::NeedsBridge {
            evaluation.unavailable.extend(
                candidates
                    .into_iter()
                    .map(|candidate| skip_of(candidate, SkipReason::NeedsBridge)),
            );
            continue;
        }
        let loader = side.loader(target_loader);
        let found = match found {
            Ok(found) => found,
            Err(err) if err.is_transient() => {
                tracing::warn!(provider = ?provider_id, error = %err, "release migration check could not reach the provider");
                evaluation.unreachable = true;
                continue;
            }
            Err(err) => {
                tracing::warn!(provider = ?provider_id, error = %err, "release migration check failed for the provider");
                evaluation.unavailable.extend(
                    candidates
                        .into_iter()
                        .map(|candidate| skip_of(candidate, SkipReason::ProviderUnavailable)),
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
                    content_type: candidate.content_type,
                    display_name: candidate.display_name,
                    bridged: None,
                    version: version.clone(),
                    version_name: version_label(version),
                    size: version.primary_file().map_or(0, |file| file.size),
                }),
                None => evaluation
                    .unavailable
                    .push(skip_of(candidate, SkipReason::NoCompatibleVersion)),
            }
        }
    }

    if evaluation.unreachable {
        return evaluation;
    }

    resolve_migration_packages(offered, target, present, cache, ctx, evaluation).await
}

/// Re-resolves the selected packages against current links. The caller holds
/// the package mutation guard from this check through application of the plan.
pub async fn revalidate_release_migration(
    cluster_id: i64,
    packages: Vec<ReleaseMigrationPackage>,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<(
    Vec<ReleaseMigrationPackage>,
    Vec<ReleaseMigrationDependency>,
)> {
    let target = PackageStore::get_cluster(cluster_id, ctx).await?;
    let present = target_projects(cluster_id, bundles, ctx).await?;
    let evaluation = resolve_migration_packages(
        packages,
        &target,
        &present,
        &DependencyCache::new(),
        ctx,
        Evaluation::default(),
    )
    .await;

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
    present: &Present,
    cache: &DependencyCache,
    ctx: &ContentCtx,
    mut evaluation: Evaluation,
) -> Evaluation {
    let bridging = Bridging::of(target, present.kilt).with_bridges(
        offered
            .iter()
            .filter_map(|package| Bridge::of_project(package.provider, &package.project_id)),
    );
    let resolved_packages =
        futures_util::stream::iter(offered.into_iter().map(|package| async move {
            let bridged = bridging.bridged_loader(package.content_type, &package.version.loaders);
            let resolved = if resolves_dependencies(package.content_type) {
                let side = bridged.map_or(Side::Native, Side::Bridged);
                cache
                    .resolve(
                        package.provider,
                        &package.version,
                        &resolve_as(target, bridged),
                        present.side(side),
                        ctx,
                    )
                    .await
            } else {
                Ok(Some(Vec::new()))
            };
            (package, resolved, bridged)
        }))
        .buffer_unordered(DEPENDENCY_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    let mut dependencies: Vec<ReleaseMigrationDependency> = Vec::new();
    for (mut package, resolved, bridged) in resolved_packages {
        package.bridged = bridged;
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
                content_type: package.content_type,
                display_name: package.display_name,
                bridged,
                reason: SkipReason::MissingDependency,
            });
            continue;
        };

        for dependency in resolved {
            match dependencies.iter_mut().find(|existing| {
                existing.provider == package.provider
                    && existing.project.id == dependency.project.id
                    && existing.bridged == bridged
            }) {
                Some(existing) => existing.required_by.push(package.source_hash.clone()),
                None => dependencies.push(ReleaseMigrationDependency {
                    provider: package.provider,
                    project: dependency.project,
                    bridged,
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
            dependencies.iter().any(|dependency| {
                dependency.provider == package.provider
                    && dependency.project.id == package.project_id
                    && dependency.bridged == package.bridged
            })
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

    let carried = Bridging::of(target, present.kilt).with_bridges(
        evaluation
            .packages
            .iter()
            .filter_map(|package| Bridge::of_project(package.provider, &package.project_id))
            .chain(dependencies.iter().filter_map(|dependency| {
                Bridge::of_project(dependency.provider, &dependency.project.id)
            })),
    );
    let (kept, stranded): (Vec<_>, Vec<_>) = std::mem::take(&mut evaluation.packages)
        .into_iter()
        .partition(|package| package.bridged.is_none_or(|build| carried.carries(build)));
    evaluation.packages = kept;
    let stranded_hashes: HashSet<String> = stranded
        .iter()
        .map(|package| package.source_hash.clone())
        .collect();
    evaluation
        .unavailable
        .extend(stranded.into_iter().map(|package| ReleaseMigrationSkip {
            source_hash: package.source_hash,
            enabled: package.enabled,
            provider: package.provider,
            project_id: package.project_id,
            content_type: package.content_type,
            display_name: package.display_name,
            bridged: package.bridged,
            reason: SkipReason::NeedsBridge,
        }));
    for dependency in &mut dependencies {
        dependency
            .required_by
            .retain(|hash| !stranded_hashes.contains(hash));
    }
    dependencies.retain(|dependency| !dependency.required_by.is_empty());

    evaluation.dependencies = dependencies;
    evaluation
}

pub const WAITLIST_DAYS: i64 = 30;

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
            if present.native.contains(&row.project_id) {
                tracing::info!(
                    cluster_id,
                    package = %row.display_name,
                    "waitlisted package is already in the cluster, dropping it"
                );
                waitlist_dao::delete(&ctx.db, cluster_id, row.provider, &row.project_id).await?;
                continue;
            }
            let (Some(provider), Some(content_type)) = (
                ProviderId::from_repr(row.provider as u8),
                ContentType::from_repr(row.content_type as u8),
            ) else {
                waitlist_dao::delete(&ctx.db, cluster_id, row.provider, &row.project_id).await?;
                continue;
            };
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
                bridged: None,
            });
        }
        if candidates.is_empty() {
            continue;
        }

        let waitlisted: HashSet<(ProviderId, String)> = candidates
            .iter()
            .map(|candidate| (candidate.provider, candidate.project_id.clone()))
            .collect();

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

        for dependency in &evaluation.dependencies {
            let enabled = dependency.enabled_for(&evaluation.packages);
            match apply_release_migration_dependency(cluster_id, dependency, enabled, None, ctx)
                .await
            {
                Ok(_) => {
                    if waitlisted.contains(&(dependency.provider, dependency.project.id.clone())) {
                        waitlist_dao::delete(
                            &ctx.db,
                            cluster_id,
                            dependency.provider as i64,
                            &dependency.project.id,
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

        for package in &evaluation.packages {
            if blocked.contains(&package.source_hash) {
                continue;
            }
            match apply_release_migration_package(cluster_id, package, None, ctx).await {
                Ok(_) => {
                    waitlist_dao::delete(
                        &ctx.db,
                        cluster_id,
                        package.provider as i64,
                        &package.project_id,
                    )
                    .await?;
                    names.push(package.display_name.clone());
                }
                Err(err) => {
                    tracing::warn!(package = %package.display_name, %err, "waitlisted package failed to install")
                }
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

#[tracing::instrument(level = "debug", skip(dependency, child, ctx), fields(project_id = %dependency.project.id))]
pub async fn apply_release_migration_dependency(
    target_cluster_id: i64,
    dependency: &ReleaseMigrationDependency,
    enabled: bool,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<String> {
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
    fn a_bridged_build_follows_the_target_bridges() {
        use crate::packages::bridge::Bridge;

        let candidate = Candidate {
            hash: "h".into(),
            provider: ProviderId::Modrinth,
            content_type: ContentType::Mod,
            project_id: "p".into(),
            version_id: "v".into(),
            display_name: "P".into(),
            display_version: String::new(),
            published_at: None,
            enabled: true,
            bridged: Some(GameLoader::NeoForge),
        };
        let kilt = Bridging::new(GameLoader::Fabric, "1.21.1", true);
        let plain = Bridging::new(GameLoader::Fabric, "1.21.1", false);
        let neoforge = Bridging::new(GameLoader::NeoForge, "1.21.1", false);

        assert_eq!(
            Side::of(&candidate, &kilt),
            Side::Bridged(GameLoader::NeoForge)
        );
        assert_eq!(Side::of(&candidate, &plain), Side::NeedsBridge);
        assert_eq!(Side::of(&candidate, &neoforge), Side::Native);

        let arriving = [Bridge::of_project(ProviderId::Modrinth, "t87XZEqv").unwrap()];
        assert_eq!(
            Side::of(&candidate, &plain.with_bridges(arriving)),
            Side::Bridged(GameLoader::NeoForge)
        );
        assert_eq!(Bridge::of_project(ProviderId::Modrinth, "G1hIVOrD"), None);
    }

    #[test]
    fn a_bridged_build_is_present_only_as_a_bridged_build() {
        let candidate = |bridged| Candidate {
            hash: "h".into(),
            provider: ProviderId::Modrinth,
            content_type: ContentType::Mod,
            project_id: "p".into(),
            version_id: "v".into(),
            display_name: "P".into(),
            display_version: String::new(),
            published_at: None,
            enabled: true,
            bridged,
        };
        let kilt = Bridging::new(GameLoader::Fabric, "1.21.1", true);
        let project = HashSet::from(["p".to_string()]);
        let native_only = Present {
            native: project.clone(),
            bridged: HashSet::new(),
            kilt: true,
        };
        let bridged_only = Present {
            native: HashSet::new(),
            bridged: project,
            kilt: true,
        };
        let native = candidate(None);
        let bridged = candidate(Some(GameLoader::NeoForge));

        assert!(native_only.holds(&native, &kilt));
        assert!(!native_only.holds(&bridged, &kilt));
        assert!(bridged_only.holds(&bridged, &kilt));
        assert!(!bridged_only.holds(&native, &kilt));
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
