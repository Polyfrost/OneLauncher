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

use crate::bundles::{
    BundlesManager, bundle_choices_to_inherit, bundle_overrides_to_inherit, enabled_bundle_projects,
};
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::dependencies::{
    ResolvedDependency, resolve_one, resolves_dependencies, supports_game_version,
};
use crate::packages::store::PackageStore;
use crate::packages::types::{
    DependencyKind, InstalledPackage, LinkedArtifactInfo, ProjectDetail, VersionDependency,
    VersionDetail, VersionFile,
};
use crate::packages::updates::{Candidate, browser_installed_any, bundle_owned};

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
    pub content_type: ContentType,
    pub display_name: String,
    pub reason: SkipReason,
}

#[derive(Debug, Clone)]
pub struct ReleaseMigrationDependency {
    pub provider: ProviderId,
    pub project: ProjectDetail,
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
    pub bundle_choices: usize,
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

struct SourceContent {
    browser: Vec<Candidate>,
    local: Vec<LinkedArtifactInfo>,
}

async fn source_content(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<SourceContent> {
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let bundle_projects: HashSet<String> = tracked
        .iter()
        .filter_map(|row| row.package_id.clone())
        .collect();
    let bundle_hashes: HashSet<String> = tracked.into_iter().map(|row| row.hash).collect();

    let browser: Vec<Candidate> = browser_installed_any(&linked, &bundle_hashes, &bundle_projects)
        .into_iter()
        .filter(|candidate| MIGRATED_CONTENT_TYPES.contains(&candidate.content_type))
        .collect();
    let local = linked
        .into_iter()
        .filter(|info| {
            MIGRATED_CONTENT_TYPES.contains(&info.content_type)
                && !bundle_owned(info, &bundle_hashes, &bundle_projects)
                && !browser.iter().any(|candidate| candidate.hash == info.hash)
        })
        .collect();
    Ok(SourceContent { browser, local })
}

async fn migratable_candidates(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<Vec<Candidate>> {
    Ok(source_content(cluster_id, ctx).await?.browser)
}

fn clean_file_name(name: &str) -> &str {
    name.strip_suffix(".disabled").unwrap_or(name)
}

type TargetFiles = (HashSet<String>, HashSet<(ContentType, String)>);

fn file_key(info: &LinkedArtifactInfo) -> (ContentType, String) {
    (
        info.content_type,
        clean_file_name(&info.cluster_file_name).to_lowercase(),
    )
}

async fn target_files(target_cluster_id: i64, ctx: &ContentCtx) -> ContentResult<TargetFiles> {
    let mut hashes = HashSet::new();
    let mut names = HashSet::new();
    for info in PackageStore::list_linked_artifacts(target_cluster_id, ctx).await? {
        names.insert(file_key(&info));
        hashes.insert(info.hash);
    }
    Ok((hashes, names))
}

fn local_missing_from<'a>(
    local: &'a [LinkedArtifactInfo],
    (hashes, names): &TargetFiles,
) -> impl Iterator<Item = &'a LinkedArtifactInfo> {
    let mut taken = names.clone();
    local
        .iter()
        .filter(move |info| !hashes.contains(&info.hash) && taken.insert(file_key(info)))
}

fn local_package(
    info: &LinkedArtifactInfo,
    source: &ClusterRow,
    target: &ClusterRow,
) -> ReleaseMigrationPackage {
    let same_game = source.mc_version == target.mc_version
        && GameLoader::from_repr(target.mc_loader as u8).is_some_and(|to| {
            GameLoader::from_repr(source.mc_loader as u8)
                .is_some_and(|from| to.compatible_with(from))
        });
    let file_name = clean_file_name(&info.cluster_file_name).to_string();
    let size = info.size_bytes.unwrap_or(0);
    let version_number = info.display_version.clone().unwrap_or_default();
    let version = VersionDetail {
        version_id: info.hash.clone(),
        project_id: info.hash.clone(),
        name: file_name.clone(),
        version_number,
        changelog: None,
        game_versions: Vec::new(),
        loaders: Vec::new(),
        published: Utc::now(),
        downloads: 0,
        files: vec![VersionFile {
            sha1: info.hash.clone(),
            url: String::new(),
            file_name: file_name.clone(),
            primary: true,
            size,
            fingerprint: None,
        }],
        dependencies: Vec::new(),
    };
    ReleaseMigrationPackage {
        source_hash: info.hash.clone(),
        enabled: info.enabled && (same_game || info.content_type != ContentType::Mod),
        provider: ProviderId::Local,
        project_id: info.hash.clone(),
        content_type: info.content_type,
        display_name: info.display_name.clone().unwrap_or(file_name),
        version_name: version_label(&version),
        version,
        size,
    }
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn has_content_to_carry(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<bool> {
    let content = source_content(cluster_id, ctx).await?;
    if !content.browser.is_empty() || !content.local.is_empty() {
        return Ok(true);
    }
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    if overrides.iter().any(|row| {
        row.bundle_name != crate::modpacks::MODPACK_BUNDLE_NAME
            && !crate::modpacks::is_imported_bundle(&row.bundle_name)
    }) {
        return Ok(true);
    }
    Ok(bundle_dao::list_bundle_choices(&ctx.db, cluster_id)
        .await?
        .iter()
        .any(|(_, accepted)| *accepted))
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
    for (provider_id, candidates) in by_provider(candidates) {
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

fn by_provider(candidates: Vec<Candidate>) -> HashMap<ProviderId, Vec<Candidate>> {
    let mut grouped: HashMap<ProviderId, Vec<Candidate>> = HashMap::new();
    for candidate in candidates {
        grouped
            .entry(candidate.provider)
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
    let content = source_content(source_cluster_id, ctx).await?;
    if !content.browser.is_empty() {
        let present = target_projects(target_cluster_id, bundles, ctx).await?;
        if content
            .browser
            .iter()
            .any(|candidate| !present.contains(&candidate.project_id))
        {
            return Ok(true);
        }
    }
    if !content.local.is_empty() {
        let files = target_files(target_cluster_id, ctx).await?;
        if local_missing_from(&content.local, &files).next().is_some() {
            return Ok(true);
        }
    }
    if !bundle_overrides_to_inherit(source_cluster_id, target_cluster_id, ctx)
        .await?
        .is_empty()
    {
        return Ok(true);
    }
    Ok(
        !bundle_choices_to_inherit(source_cluster_id, target_cluster_id, ctx)
            .await?
            .is_empty(),
    )
}

async fn target_projects(
    target_cluster_id: i64,
    bundles: &BundlesManager,
    ctx: &ContentCtx,
) -> ContentResult<HashSet<String>> {
    let mut projects: HashSet<String> = PackageStore::list_linked_artifacts(target_cluster_id, ctx)
        .await?
        .into_iter()
        .filter_map(|linked| linked.project_id)
        .collect();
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

        let cell = self.cell(provider_id, key);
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
    let source = PackageStore::get_cluster(source_cluster_id, ctx).await?;
    let target = PackageStore::get_cluster(target_cluster_id, ctx).await?;
    let present = target_projects(target_cluster_id, bundles, ctx).await?;

    let content = source_content(source_cluster_id, ctx).await?;
    let candidates: Vec<Candidate> = content
        .browser
        .into_iter()
        .filter(|candidate| !present.contains(&candidate.project_id))
        .collect();

    let evaluation = evaluate_candidates(candidates, &target, &present, cache, ctx).await;

    let mut plan = ReleaseMigrationPlan {
        source_cluster_id,
        target_cluster_id,
        packages: evaluation.packages,
        dependencies: evaluation.dependencies,
        unavailable: evaluation.unavailable,
        unreachable: evaluation.unreachable,
        bundle_choices: bundle_overrides_to_inherit(source_cluster_id, target_cluster_id, ctx)
            .await?
            .len()
            + bundle_choices_to_inherit(source_cluster_id, target_cluster_id, ctx)
                .await?
                .len(),
    };
    if !content.local.is_empty() {
        let files = target_files(target_cluster_id, ctx).await?;
        plan.packages.extend(
            local_missing_from(&content.local, &files)
                .map(|info| local_package(info, &source, &target)),
        );
    }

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
    present: &HashSet<String>,
    cache: &DependencyCache,
    ctx: &ContentCtx,
) -> Evaluation {
    let loader = GameLoader::from_repr(target.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    let mut evaluation = Evaluation::default();

    let mut offered: Vec<ReleaseMigrationPackage> = Vec::new();

    for (provider_id, candidates) in by_provider(candidates) {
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
    present: &HashSet<String>,
    cache: &DependencyCache,
    ctx: &ContentCtx,
    mut evaluation: Evaluation,
) -> Evaluation {
    let resolved_packages =
        futures_util::stream::iter(offered.into_iter().map(|package| async move {
            let resolved = if resolves_dependencies(package.content_type) {
                cache
                    .resolve(package.provider, &package.version, target, present, ctx)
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
                content_type: package.content_type,
                display_name: package.display_name,
                reason: SkipReason::MissingDependency,
            });
            continue;
        };

        for dependency in resolved {
            match dependencies.iter_mut().find(|existing| {
                existing.provider == package.provider
                    && existing.project.id == dependency.project.id
            }) {
                Some(existing) => existing.required_by.push(package.source_hash.clone()),
                None => dependencies.push(ReleaseMigrationDependency {
                    provider: package.provider,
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
            dependencies.iter().any(|dependency| {
                dependency.provider == package.provider
                    && dependency.project.id == package.project_id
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
            if present.contains(&row.project_id) {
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
        switch_off(target_cluster_id, &installed.hash, ctx).await?;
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
    if package.provider == ProviderId::Local {
        return apply_local_package(target_cluster_id, package, ctx).await;
    }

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
        switch_off(target_cluster_id, &installed.hash, ctx).await?;
    }

    Ok(installed.hash)
}

async fn apply_local_package(
    target_cluster_id: i64,
    package: &ReleaseMigrationPackage,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    let file_name = package
        .version
        .primary_file()
        .map(|file| file.file_name.as_str());
    PackageStore::link_by_hash(&package.source_hash, target_cluster_id, file_name, ctx).await?;
    artifact_dao::set_seen_status(
        &ctx.db,
        target_cluster_id,
        &package.source_hash,
        SeenStatus::New,
    )
    .await?;
    set_enabled_here(
        target_cluster_id,
        &package.source_hash,
        package.enabled,
        ctx,
    )
    .await?;
    Ok(package.source_hash.clone())
}

async fn switch_off(target_cluster_id: i64, hash: &str, ctx: &ContentCtx) -> ContentResult<()> {
    set_enabled_here(target_cluster_id, hash, false, ctx).await
}

async fn set_enabled_here(
    target_cluster_id: i64,
    hash: &str,
    enabled: bool,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    let target = PackageStore::get_cluster(target_cluster_id, ctx).await?;
    crate::modpacks::set_enabled_here(&target, hash, enabled, ctx).await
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
