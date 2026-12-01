use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::models::ClusterRow;
use oneclient_events::VersionRange;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::local_manifest::{FabricFacts, read_jar_fabric_facts, read_jar_mod_id};
use crate::packages::provider::PackageProvider;
use crate::packages::store::{PackageStore, artifact_absolute_path};
use crate::packages::types::{
    DependencyKind, ProjectDetail, ReleaseType, SearchFilters, VersionDependency, VersionDetail,
    VersionSummary,
};
use tokio::sync::Semaphore;

/// Caps the transitive walk so a provider serving a cycle can't spin forever
const MAX_DEPTH: usize = 4;

const VERSION_WINDOW: usize = 50;

const PRERELEASE_TAGS: [&str; 6] = ["alpha", "beta", "rc", "pre", "snapshot", "dev"];

#[derive(Debug, Clone)]
pub struct ResolvedDependency {
    pub project: ProjectDetail,
    pub version: VersionDetail,
}

#[derive(Debug, Clone, Default)]
pub struct DependencyResolution {
    /// Ordered breadth-first from the root
    /// already-present ones are filtered out
    pub install: Vec<ResolvedDependency>,
    pub unresolved: Vec<String>,
}

impl DependencyResolution {
    pub fn is_empty(&self) -> bool {
        self.install.is_empty() && self.unresolved.is_empty()
    }
}

#[tracing::instrument(level = "debug", skip(root, ctx), fields(project_id = %root.project_id, version_id = %root.version_id))]
pub async fn resolve_required(
    provider_id: ProviderId,
    root: &VersionDetail,
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<DependencyResolution> {
    let mut resolution = DependencyResolution::default();
    if !root.dependencies.iter().any(is_required) {
        return Ok(resolution);
    }

    let provider = ctx.providers.get(provider_id)?;
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;

    // Seeded with installed projects and the root against refetches and self-referencing graphs
    let mut seen = installed_project_ids(provider_id, cluster_id, ctx).await?;
    seen.insert(root.project_id.clone());

    // Read only once something fails to resolve, it opens every jar in the cluster
    let mut installed_mod_ids: Option<HashSet<String>> = None;

    let mut queue: VecDeque<(VersionDependency, usize)> = root
        .dependencies
        .iter()
        .filter(|dep| is_required(dep))
        .map(|dep| (dep.clone(), 1))
        .collect();

    while let Some((dep, depth)) = queue.pop_front() {
        if let Some(project_id) = &dep.project_id
            && seen.contains(project_id)
        {
            continue;
        }

        let resolved = match resolve_one(provider, &dep, &cluster, ctx).await {
            Ok(Some(resolved)) => resolved,
            Ok(None) => {
                if !installed_under_mod_id(provider, &dep, cluster_id, &mut installed_mod_ids, ctx)
                    .await
                {
                    tracing::warn!(?dep, "no compatible version for dependency");
                    resolution.unresolved.push(dependency_label(&dep));
                }
                continue;
            }
            Err(err) => {
                if !installed_under_mod_id(provider, &dep, cluster_id, &mut installed_mod_ids, ctx)
                    .await
                {
                    tracing::warn!(?dep, %err, "failed to resolve dependency");
                    resolution.unresolved.push(dependency_label(&dep));
                }
                continue;
            }
        };

        // A version-pinned dependency only reveals its project once fetched so dedupe again here
        if !seen.insert(resolved.version.project_id.clone()) {
            continue;
        }

        if depth < MAX_DEPTH {
            for next in resolved
                .version
                .dependencies
                .iter()
                .filter(|d| is_required(d))
            {
                queue.push_back((next.clone(), depth + 1));
            }
        }

        resolution.install.push(resolved);
    }

    Ok(resolution)
}

/// Lookups run before a launch when updates apply there, so a slow provider
/// gives up the raise instead of holding the game back
const RAISE_LOOKUP_BUDGET: Duration = Duration::from_secs(20);

/// An enabled mod in the cluster and what its fabric.mod.json says
#[derive(Debug, Clone)]
pub struct InstalledCopy {
    pub hash: String,
    pub provider: Option<ProviderId>,
    pub project_id: Option<String>,
    pub bundled: bool,
    pub facts: FabricFacts,
}

#[derive(Debug, Clone)]
pub struct OutdatedDependency {
    pub dependency: ResolvedDependency,
    pub range: VersionRange,
}

#[derive(Debug, Clone, Default)]
pub struct OutdatedCheck {
    pub raise: Vec<OutdatedDependency>,
    pub copies: Vec<InstalledCopy>,
}

/// Installed mods older than the lower bounds `root_hash`'s fabric.mod.json puts
/// on them, each paired with a build that meets the bound. Provider dependency
/// lists name projects but not versions, so [`resolve_required`] counts any
/// installed copy as enough, and the bounds are only known once the root jar is
/// downloaded.
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn resolve_outdated(
    provider_id: ProviderId,
    root_hash: &str,
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<OutdatedCheck> {
    let Some(root) = cached_fabric_facts(root_hash, ctx).await else {
        return Ok(OutdatedCheck::default());
    };
    if root.minimums.is_empty() {
        return Ok(OutdatedCheck::default());
    }

    let provider = ctx.providers.get(provider_id)?;
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let bundled: HashSet<String> = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
        .await?
        .into_iter()
        .map(|row| row.hash)
        .collect();

    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let copies: Vec<InstalledCopy> = futures_util::future::join_all(
        linked
            .into_iter()
            .filter(|info| {
                info.enabled && info.content_type == ContentType::Mod && info.hash != root_hash
            })
            .map(async |info| {
                Some(InstalledCopy {
                    facts: cached_fabric_facts(&info.hash, ctx).await?,
                    bundled: bundled.contains(&info.hash),
                    hash: info.hash,
                    provider: info.provider,
                    project_id: info.project_id,
                })
            }),
    )
    .await
    .into_iter()
    .flatten()
    .collect();

    let mut raise: Vec<OutdatedDependency> = Vec::new();
    let lookups = async {
        for (mod_id, range) in &root.minimums {
            if !needs_raise(&copies, mod_id, range) {
                continue;
            }

            let project_id = copies
                .iter()
                .filter(|copy| copy.facts.provided.ids.contains(mod_id))
                .find_map(|copy| {
                    (copy.provider == Some(provider_id))
                        .then(|| copy.project_id.clone())
                        .flatten()
                });
            let resolved = async {
                let target = match project_id {
                    Some(project_id) => {
                        pick_mod_version(provider, &project_id, Some(range), &cluster, ctx)
                            .await?
                            .map(|version| (project_id, version.version_id))
                    }
                    None => {
                        find_mod_for_cluster(provider, mod_id, None, Some(range), cluster_id, ctx)
                            .await?
                            .map(|target| (target.project_id, target.version_id))
                    }
                };
                let Some((project_id, version_id)) = target else {
                    return Ok(None);
                };
                let version = provider.get_version(&project_id, &version_id, ctx).await?;
                let project = provider.get_project(&version.project_id, ctx).await?;
                ContentResult::Ok(Some(ResolvedDependency { project, version }))
            }
            .await;

            match resolved {
                Ok(Some(dependency)) => {
                    if !raise
                        .iter()
                        .any(|known| known.dependency.project.id == dependency.project.id)
                    {
                        raise.push(OutdatedDependency {
                            dependency,
                            range: range.clone(),
                        });
                    }
                }
                Ok(None) => tracing::warn!(
                    mod_id,
                    ?range,
                    "no build of an outdated dependency meets the bound"
                ),
                Err(err) => {
                    tracing::warn!(mod_id, %err, "could not look up a newer build of an outdated dependency")
                }
            }
        }
    };
    if tokio::time::timeout(RAISE_LOOKUP_BUDGET, lookups)
        .await
        .is_err()
    {
        tracing::warn!("gave up looking up newer builds of outdated dependencies");
    }

    Ok(OutdatedCheck { raise, copies })
}

/// True when the cluster has `mod_id` and every enabled copy of it is under `range`
fn needs_raise(copies: &[InstalledCopy], mod_id: &str, range: &VersionRange) -> bool {
    let mut providing = copies
        .iter()
        .filter(|copy| copy.facts.provided.ids.iter().any(|id| id == mod_id))
        .peekable();
    providing.peek().is_some()
        && providing.all(|copy| below_minimum(copy.facts.provided.version.as_deref(), range))
}

/// Copies Fabric would load next to the raised build as a duplicate: the same
/// mod id and under the bound. Bundle copies are left to the launch, which
/// already skips a bundle copy the user has their own build of.
pub fn stale_copies(
    copies: &[InstalledCopy],
    raised_hash: &str,
    raised_id: &str,
    range: &VersionRange,
) -> Vec<String> {
    copies
        .iter()
        .filter(|copy| !copy.bundled && copy.hash != raised_hash)
        .filter(|copy| copy.facts.provided.ids.first().map(String::as_str) == Some(raised_id))
        .filter(|copy| below_minimum(copy.facts.provided.version.as_deref(), range))
        .map(|copy| copy.hash.clone())
        .collect()
}

/// Artifacts are stored by content hash, so a jar's facts never change
pub async fn cached_fabric_facts(hash: &str, ctx: &ContentCtx) -> Option<FabricFacts> {
    static FACTS: Mutex<BTreeMap<String, Option<FabricFacts>>> = Mutex::new(BTreeMap::new());
    static READS: Semaphore = Semaphore::const_new(16);

    if let Some(facts) = FACTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(hash)
    {
        return facts.clone();
    }

    let jar = artifact_path(hash, ctx).await?;
    let facts = {
        let _permit = READS.acquire().await;
        read_jar_fabric_facts(&jar).await
    };
    if facts.is_some() || polyio::try_exists(&jar).await.unwrap_or(false) {
        FACTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(hash.to_owned(), facts.clone());
    }
    facts
}

fn below_minimum(version: Option<&str>, range: &VersionRange) -> bool {
    let (Some(version), Some(min)) = (version, range.min.as_deref()) else {
        return false;
    };
    match crate::packages::fabric_version::compare(version, min) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Equal => !range.min_inclusive,
        std::cmp::Ordering::Greater => false,
    }
}

fn is_required(dep: &VersionDependency) -> bool {
    dep.kind == DependencyKind::Required
}

fn dependency_label(dep: &VersionDependency) -> String {
    dep.project_id
        .clone()
        .or_else(|| dep.version_id.clone())
        .unwrap_or_else(|| "unknown".to_string())
}

pub(crate) async fn resolve_one(
    provider: &dyn PackageProvider,
    dep: &VersionDependency,
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<Option<ResolvedDependency>> {
    // A pinned version wins even when newer exists
    // providers ignore the project id once the version id is known
    let version = match &dep.version_id {
        Some(version_id) => {
            provider
                .get_version(
                    dep.project_id.as_deref().unwrap_or_default(),
                    version_id,
                    ctx,
                )
                .await?
        }
        None => {
            let Some(project_id) = dep.project_id.as_deref() else {
                return Ok(None);
            };
            let Some(pick) = pick_version(provider, project_id, cluster, None, ctx).await? else {
                return Ok(None);
            };
            provider
                .get_version(project_id, &pick.version_id, ctx)
                .await?
        }
    };

    let project = provider.get_project(&version.project_id, ctx).await?;
    Ok(Some(ResolvedDependency { project, version }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModInstallTarget {
    pub project_id: String,
    pub version_id: String,
    pub name: String,
}

const MOD_SEARCH_LIMIT: usize = 10;

pub async fn find_mod_for_cluster(
    provider: &dyn PackageProvider,
    mod_id: &str,
    name: Option<&str>,
    range: Option<&VersionRange>,
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<Option<ModInstallTarget>> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;

    let mut project = lookup_mod(provider, mod_id, name, &cluster, ctx).await?;
    if project.is_none()
        && let Some(alias) = published_alias(mod_id)
    {
        tracing::debug!(
            mod_id,
            alias,
            "nothing under the manifest id, retrying under the published id"
        );
        project = lookup_mod(provider, alias, name, &cluster, ctx).await?;
    }

    let Some((project_id, name)) = project else {
        return Ok(None);
    };

    let Some(version) = pick_mod_version(provider, &project_id, range, &cluster, ctx).await? else {
        return Ok(None);
    };

    Ok(Some(ModInstallTarget {
        project_id,
        version_id: version.version_id,
        name,
    }))
}

async fn pick_mod_version(
    provider: &dyn PackageProvider,
    project_id: &str,
    range: Option<&VersionRange>,
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<Option<VersionSummary>> {
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    if !loader.is_modded() {
        return Ok(None);
    }

    let mut candidates = provider
        .list_versions(
            project_id,
            Some(&cluster.mc_version),
            Some(loader),
            0,
            VERSION_WINDOW,
            ctx,
        )
        .await?
        .items;

    candidates.retain(|version| {
        !version.loaders.is_empty()
            && range
                .is_none_or(|range| satisfies(range, &version.version_number, &cluster.mc_version))
    });

    Ok(choose_version(candidates, cluster, loader, None))
}

fn numeric_parts(text: &str) -> Option<Vec<u64>> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let parts: Option<Vec<u64>> = text.split('.').map(|part| part.parse().ok()).collect();

    parts.filter(|parts| !parts.is_empty())
}

fn prerelease_identifiers(token: &str) -> Option<Vec<String>> {
    let lowered = token.to_ascii_lowercase();
    PRERELEASE_TAGS
        .iter()
        .any(|tag| lowered.starts_with(tag))
        .then(|| {
            lowered
                .split('.')
                .flat_map(|part| {
                    let (tag, number) = part.split_at(
                        part.find(|c: char| c.is_ascii_digit())
                            .unwrap_or(part.len()),
                    );
                    [tag, number]
                })
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect()
        })
}

#[derive(Debug, PartialEq, Eq)]
struct Release {
    core: Vec<u64>,
    prerelease: Option<Vec<String>>,
}

fn release_number(version: &str, mc_version: &str) -> Option<Release> {
    let mut tokens = version
        .split(['+', '-', '_', ' '])
        .filter(|token| !token.is_empty())
        .filter(|token| !token.to_ascii_lowercase().starts_with("mc"))
        .filter(|token| *token != mc_version);

    let core = tokens.by_ref().find_map(numeric_parts)?;
    let prerelease = match tokens.next() {
        Some(token) => prerelease_identifiers(token),
        None => version.ends_with('-').then(Vec::new),
    };

    Some(Release { core, prerelease })
}

fn compare_parts(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    (0..len)
        .map(|index| a.get(index).unwrap_or(&0).cmp(b.get(index).unwrap_or(&0)))
        .find(|ordering| ordering.is_ne())
        .unwrap_or(std::cmp::Ordering::Equal)
}

fn compare_prereleases(a: &[String], b: &[String]) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    a.iter()
        .zip(b)
        .map(|(a, b)| match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => a.cmp(b),
        })
        .find(|ordering| ordering.is_ne())
        .unwrap_or_else(|| a.len().cmp(&b.len()))
}

fn compare_releases(a: &Release, b: &Release) -> std::cmp::Ordering {
    compare_parts(&a.core, &b.core).then_with(|| match (&a.prerelease, &b.prerelease) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => compare_prereleases(a, b),
    })
}

fn satisfies(range: &VersionRange, version: &str, mc_version: &str) -> bool {
    let Some(found) = release_number(version, mc_version) else {
        return false;
    };

    let bound =
        |bound: &Option<String>| bound.as_deref().and_then(|bound| release_number(bound, ""));

    if let Some(min) = bound(&range.min) {
        let ordering = compare_releases(&found, &min);
        if ordering.is_lt() || (ordering.is_eq() && !range.min_inclusive) {
            return false;
        }
    }

    if let Some(max) = bound(&range.max) {
        let ordering = compare_releases(&found, &max);
        if ordering.is_gt() || (ordering.is_eq() && !range.max_inclusive) {
            return false;
        }
    }

    true
}

async fn search_mod(
    provider: &dyn PackageProvider,
    mod_id: &str,
    name: Option<&str>,
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<Option<(String, String)>> {
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    let query = name.unwrap_or(mod_id).replace(['_', '-'], " ");

    let hits = provider
        .search(
            &SearchFilters {
                query: Some(query),
                limit: Some(MOD_SEARCH_LIMIT),
                content_type: Some(ContentType::Mod),
                game_versions: Some(vec![cluster.mc_version.clone()]),
                loaders: loader.is_modded().then(|| vec![loader]),
                ..SearchFilters::default()
            },
            ctx,
        )
        .await?
        .items;

    let wanted: Vec<String> = std::iter::once(mod_id)
        .chain(name)
        .map(squash)
        .filter(|key| !key.is_empty())
        .collect();

    Ok(hits
        .into_iter()
        .find(|hit| wanted.contains(&squash(&hit.slug)) || wanted.contains(&squash(&hit.name)))
        .map(|hit| (hit.id, hit.name)))
}

/// The id a library is published under, when a manifest's container id for it
/// differs. OneConfig ships as the container `oneconfigv1` (what fabric.mod.json
/// and Forge metadata ask for) but lives on Modrinth as `oneconfig`.
fn published_alias(mod_id: &str) -> Option<&str> {
    match mod_id {
        "oneconfigv1" => Some("oneconfig"),
        _ => None,
    }
}

async fn lookup_mod(
    provider: &dyn PackageProvider,
    mod_id: &str,
    name: Option<&str>,
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<Option<(String, String)>> {
    match provider.get_project(mod_id, ctx).await {
        Ok(project) if project.content_type == ContentType::Mod => {
            Ok(Some((project.id, project.name)))
        }
        Ok(project) => {
            tracing::debug!(
                mod_id,
                content_type = ?project.content_type,
                "the mod id names a project that is not a mod, searching instead"
            );
            search_mod(provider, mod_id, name, cluster, ctx).await
        }
        Err(err) => {
            tracing::debug!(
                mod_id,
                "no project under the mod id, searching instead: {err}"
            );
            search_mod(provider, mod_id, name, cluster, ctx).await
        }
    }
}

fn squash(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Falls back to the newest prerelease when no release fits the cluster
pub async fn pick_version(
    provider: &dyn PackageProvider,
    project_id: &str,
    cluster: &ClusterRow,
    installed: Option<&str>,
    ctx: &ContentCtx,
) -> ContentResult<Option<VersionSummary>> {
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    let loader_filter = loader.is_modded().then_some(loader);

    let mut candidates = provider
        .list_versions(
            project_id,
            Some(&cluster.mc_version),
            loader_filter,
            0,
            VERSION_WINDOW,
            ctx,
        )
        .await?
        .items;

    // Resource packs shaders and datapacks declare no loader so a loader-filtered query is empty
    if candidates.is_empty() && loader_filter.is_some() {
        candidates = provider
            .list_versions(
                project_id,
                Some(&cluster.mc_version),
                None,
                0,
                VERSION_WINDOW,
                ctx,
            )
            .await?
            .items;
    }

    Ok(choose_version(candidates, cluster, loader, installed))
}

fn choose_version(
    mut candidates: Vec<VersionSummary>,
    cluster: &ClusterRow,
    loader: GameLoader,
    installed: Option<&str>,
) -> Option<VersionSummary> {
    candidates.retain(|version| {
        (!version.blocked || installed == Some(version.version_id.as_str()))
            && fits_cluster(version, cluster, loader)
    });
    // Neither provider promises an order so sort rather than trust the page
    candidates.sort_by_key(|version| std::cmp::Reverse(version.published));

    candidates
        .iter()
        .find(|version| matches!(version.release_type, ReleaseType::Release))
        .or_else(|| candidates.first())
        .cloned()
}

#[must_use]
pub(crate) fn base_game_version(version: &str) -> &str {
    version
        .split_once('-')
        .filter(|(base, _)| base.contains('.'))
        .map_or(version, |(base, _)| base)
}

#[must_use]
pub(crate) fn supports_game_version(game_versions: &[String], mc_version: &str) -> bool {
    let wanted = base_game_version(mc_version);
    game_versions.is_empty() || game_versions.iter().any(|v| base_game_version(v) == wanted)
}

fn fits_cluster(version: &VersionSummary, cluster: &ClusterRow, loader: GameLoader) -> bool {
    if !supports_game_version(&version.game_versions, &cluster.mc_version) {
        return false;
    }

    version.loaders.is_empty() || version.loaders.iter().any(|l| loader.compatible_with(*l))
}

async fn installed_project_ids(
    provider_id: ProviderId,
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<HashSet<String>> {
    Ok(PackageStore::list_linked_artifacts(cluster_id, ctx)
        .await?
        .into_iter()
        .filter(|linked| linked.provider == Some(provider_id))
        .filter_map(|linked| linked.project_id)
        .collect())
}

/// Bundles can ship a library from outside the provider, like Fabric Language Kotlin on 1.8.9
/// which comes from GitHub because Modrinth has no build for it. The project id check can't see
/// that copy, so a dependency the provider can't serve is also matched by its slug against the
/// mod ids of the jars already in the cluster
async fn installed_under_mod_id(
    provider: &dyn PackageProvider,
    dep: &VersionDependency,
    cluster_id: i64,
    installed: &mut Option<HashSet<String>>,
    ctx: &ContentCtx,
) -> bool {
    let Some(project_id) = &dep.project_id else {
        return false;
    };
    let Ok(project) = provider.get_project(project_id, ctx).await else {
        return false;
    };

    if installed.is_none() {
        *installed = Some(installed_mod_ids(cluster_id, ctx).await);
    }
    installed
        .as_ref()
        .is_some_and(|ids| ids.contains(&project.slug))
}

async fn installed_mod_ids(cluster_id: i64, ctx: &ContentCtx) -> HashSet<String> {
    let Ok(linked) = PackageStore::list_linked_artifacts(cluster_id, ctx).await else {
        return HashSet::new();
    };

    let mut ids = HashSet::new();
    for artifact in linked
        .iter()
        .filter(|a| a.enabled && a.content_type == ContentType::Mod)
    {
        if let Some(id) = artifact_mod_id(&artifact.hash, ctx).await {
            ids.insert(id);
        }
    }
    ids
}

pub async fn artifact_mod_id(hash: &str, ctx: &ContentCtx) -> Option<String> {
    let jar = artifact_path(hash, ctx).await?;
    read_jar_mod_id(&jar).await.map(|id| id.id)
}

pub(crate) async fn artifact_path(hash: &str, ctx: &ContentCtx) -> Option<std::path::PathBuf> {
    let row = artifact_dao::get_artifact_by_hash(&ctx.db, hash)
        .await
        .ok()??;
    artifact_absolute_path(&row.path).ok()
}

/// False for modpacks they bring their own file list
pub fn resolves_dependencies(content_type: ContentType) -> bool {
    !matches!(content_type, ContentType::Modpack)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;
    use crate::packages::local_manifest::ProvidedMod;

    #[test]
    fn a_version_is_offered_only_for_the_game_version_it_names() {
        let offered = |stated: &[&str], mc_version: &str| {
            supports_game_version(
                &stated.iter().map(|v| (*v).to_string()).collect::<Vec<_>>(),
                mc_version,
            )
        };

        assert!(offered(&[], "26.3"), "an undescribed version is offered");
        assert!(offered(&["26.3"], "26.3"));
        assert!(
            offered(&["26.3-rc-1"], "26.3"),
            "a pre-release tag names the same game version"
        );
        assert!(offered(&["26.3"], "26.3-snapshot-10"));
        assert!(
            !offered(&["26.1"], "26.1.2"),
            "strict where the launch-time check is lenient: #830 stopped 26.1 \
			 builds being offered to a 26.1.2 cluster"
        );
        assert!(!offered(&["1.21.11"], "26.1.2"));
        assert!(
            !offered(&["rd-132211"], "rd-160052"),
            "pre-classic names the build after the dash, so there is no tag to strip"
        );
    }

    fn summary(
        version_id: &str,
        release_type: ReleaseType,
        day: u32,
        loaders: Vec<GameLoader>,
        game_versions: Vec<&str>,
    ) -> VersionSummary {
        VersionSummary {
            version_id: version_id.into(),
            project_id: "p".into(),
            name: version_id.into(),
            version_number: version_id.into(),
            published: Utc.with_ymd_and_hms(2025, 1, day, 0, 0, 0).unwrap(),
            release_type,
            game_versions: game_versions.into_iter().map(Into::into).collect(),
            loaders,
            downloads: 0,
            file_size: 0,
            dependencies: Vec::new(),
            blocked: false,
        }
    }

    fn cluster(loader: GameLoader, mc_version: &str) -> ClusterRow {
        ClusterRow {
            id: 1,
            name: "c".into(),
            folder_name: "c".into(),
            setting_profile_name: None,
            mc_version: mc_version.into(),
            mc_loader: loader as i64,
            stage: 0,
            mc_loader_version: None,
            created_at: None,
            last_played: None,
            overall_played: None,
            linked_modpack_hash: None,
            kind: 0,
            user_created: 0,
            description: None,
            tags: "[]".into(),
            cover_path: None,
            takes_bundles: 0,
        }
    }

    #[test]
    fn prefers_the_newest_release_over_a_newer_prerelease() {
        let cluster = cluster(GameLoader::Fabric, "1.21.4");
        let candidates = vec![
            summary(
                "old",
                ReleaseType::Release,
                1,
                vec![GameLoader::Fabric],
                vec!["1.21.4"],
            ),
            summary(
                "beta",
                ReleaseType::Beta,
                3,
                vec![GameLoader::Fabric],
                vec!["1.21.4"],
            ),
            summary(
                "new",
                ReleaseType::Release,
                2,
                vec![GameLoader::Fabric],
                vec!["1.21.4"],
            ),
        ];

        let pick = choose_version(candidates, &cluster, GameLoader::Fabric, None);
        assert_eq!(pick.unwrap().version_id, "new");
    }

    #[test]
    fn skips_a_version_that_cannot_be_downloaded() {
        let cluster = cluster(GameLoader::Fabric, "1.21.4");
        let fabric = |id, day| {
            summary(
                id,
                ReleaseType::Release,
                day,
                vec![GameLoader::Fabric],
                vec!["1.21.4"],
            )
        };
        let old_kept = || fabric("old", 1);
        let old = old_kept();
        let blocked = VersionSummary {
            blocked: true,
            ..fabric("blocked", 2)
        };

        let pick = choose_version(
            vec![old, blocked.clone()],
            &cluster,
            GameLoader::Fabric,
            None,
        );
        assert_eq!(pick.unwrap().version_id, "old");
        let pick = choose_version(
            vec![old_kept(), blocked.clone()],
            &cluster,
            GameLoader::Fabric,
            Some("blocked"),
        );
        assert_eq!(pick.unwrap().version_id, "blocked");
        assert!(choose_version(vec![blocked], &cluster, GameLoader::Fabric, None).is_none());
    }

    #[test]
    fn falls_back_to_a_prerelease_when_no_release_fits() {
        let cluster = cluster(GameLoader::Fabric, "1.21.4");
        let candidates = vec![
            summary(
                "alpha",
                ReleaseType::Alpha,
                1,
                vec![GameLoader::Fabric],
                vec!["1.21.4"],
            ),
            summary(
                "beta",
                ReleaseType::Beta,
                2,
                vec![GameLoader::Fabric],
                vec!["1.21.4"],
            ),
        ];

        let pick = choose_version(candidates, &cluster, GameLoader::Fabric, None);
        assert_eq!(pick.unwrap().version_id, "beta");
    }

    #[test]
    fn drops_versions_the_store_would_reject() {
        let cluster = cluster(GameLoader::Fabric, "1.21.4");
        let candidates = vec![
            summary(
                "forge",
                ReleaseType::Release,
                3,
                vec![GameLoader::Forge],
                vec!["1.21.4"],
            ),
            summary(
                "old-mc",
                ReleaseType::Release,
                2,
                vec![GameLoader::Fabric],
                vec!["1.20.1"],
            ),
            summary(
                "fits",
                ReleaseType::Release,
                1,
                vec![GameLoader::Fabric],
                vec!["1.21.4"],
            ),
        ];

        let pick = choose_version(candidates, &cluster, GameLoader::Fabric, None);
        assert_eq!(pick.unwrap().version_id, "fits");
    }

    #[test]
    fn keeps_loaderless_content_for_a_modded_cluster() {
        let cluster = cluster(GameLoader::Fabric, "1.21.4");
        let candidates = vec![summary(
            "pack",
            ReleaseType::Release,
            1,
            Vec::new(),
            vec!["1.21.4"],
        )];

        let pick = choose_version(candidates, &cluster, GameLoader::Fabric, None);
        assert_eq!(pick.unwrap().version_id, "pack");
    }

    #[test]
    fn no_compatible_version_resolves_to_nothing() {
        let cluster = cluster(GameLoader::Fabric, "1.21.4");
        let candidates = vec![summary(
            "forge",
            ReleaseType::Release,
            1,
            vec![GameLoader::Forge],
            vec!["1.21.4"],
        )];

        assert!(choose_version(candidates, &cluster, GameLoader::Fabric, None).is_none());
    }

    #[test]
    fn release_numbers_are_read_past_minecraft_and_loader_tags() {
        for (version, expected) in [
            ("mc1.21.1-0.6.0-fabric", vec![0, 6, 0]),
            ("0.120.0+26.3", vec![0, 120, 0]),
            ("1.8.0+26.3-fabric", vec![1, 8, 0]),
            ("26.3.0.0.9", vec![26, 3, 0, 0, 9]),
            ("v2.1", vec![2, 1]),
        ] {
            assert_eq!(
                release_number(version, "26.3").map(|release| release.core),
                Some(expected),
                "{version}"
            );
        }

        assert_eq!(release_number("beta", "26.3"), None);
    }

    #[test]
    fn only_a_version_under_the_bound_is_outdated() {
        let at_least = VersionRange::at_least("1.10.0");
        assert!(below_minimum(Some("1.9.5"), &at_least));
        assert!(!below_minimum(Some("1.10.0"), &at_least));
        assert!(!below_minimum(Some("1.10.1+1.21.11"), &at_least));
        assert!(!below_minimum(None, &at_least));

        let above = VersionRange {
            min: Some("3.1.0".to_string()),
            min_inclusive: false,
            ..VersionRange::default()
        };
        assert!(below_minimum(Some("3.1.0"), &above));
        assert!(below_minimum(Some("3.0.10"), &above));
    }

    fn copy(hash: &str, bundled: bool, ids: &[&str], version: &str) -> InstalledCopy {
        InstalledCopy {
            hash: hash.to_string(),
            provider: None,
            project_id: None,
            bundled,
            facts: FabricFacts {
                provided: ProvidedMod {
                    ids: ids.iter().map(|id| (*id).to_string()).collect(),
                    version: Some(version.to_string()),
                },
                minimums: Vec::new(),
            },
        }
    }

    #[test]
    fn a_dependency_is_raised_only_when_every_copy_is_under_the_bound() {
        let bound = VersionRange::at_least("1.10.0");
        let old = copy("old", false, &["oneconfig", "oneconfigv1"], "1.9.5");
        let new = copy("new", true, &["oneconfig", "oneconfigv1"], "1.10.0");

        assert!(needs_raise(
            std::slice::from_ref(&old),
            "oneconfigv1",
            &bound
        ));
        assert!(!needs_raise(&[old, new], "oneconfigv1", &bound));
        assert!(!needs_raise(&[], "oneconfigv1", &bound));
    }

    #[test]
    fn only_older_user_copies_of_the_raised_mod_are_switched_off() {
        let bound = VersionRange::at_least("1.10.0");
        let copies = [
            copy("local-old", false, &["oneconfig", "oneconfigv1"], "1.9.5"),
            copy("curseforge-old", false, &["oneconfig"], "1.9.0"),
            copy("bundle-old", true, &["oneconfig", "oneconfigv1"], "1.9.5"),
            copy(
                "other-mod-providing-alias",
                false,
                &["compat", "oneconfigv1"],
                "1.0.0",
            ),
            copy("unrelated", false, &["polycompose"], "3.0.10"),
            copy("raised", false, &["oneconfig", "oneconfigv1"], "1.10.0"),
        ];

        assert_eq!(
            stale_copies(&copies, "raised", "oneconfig", &bound),
            ["local-old", "curseforge-old"]
        );
    }

    #[test]
    fn versions_are_checked_against_the_wanted_range() {
        let at_least = VersionRange::at_least("0.5.4");
        assert!(satisfies(&at_least, "mc1.21.1-0.6.0-fabric", "1.21.1"));
        assert!(!satisfies(&at_least, "mc1.21.1-0.5.3-fabric", "1.21.1"));

        let terrablender = VersionRange::at_least("26.3.0.0.6");
        assert!(satisfies(&terrablender, "26.3.0.0.9", "26.3"));
        assert!(!satisfies(&terrablender, "26.3.0.0.5", "26.3"));

        let older = VersionRange {
            max: Some("2.0".to_string()),
            ..VersionRange::default()
        };
        assert!(satisfies(&older, "1.9.9", "26.3"));
        assert!(!satisfies(&older, "2.0", "26.3"));

        let exact = VersionRange::exactly("1.2.0");
        assert!(satisfies(&exact, "1.2", "26.3"));
        assert!(!satisfies(&exact, "1.2.1", "26.3"));
    }

    #[test]
    fn an_unreadable_version_never_satisfies_a_range() {
        assert!(!satisfies(&VersionRange::at_least("1.0"), "beta", "26.3"));
    }

    #[test]
    fn a_prerelease_sorts_below_its_release() {
        let at_least = VersionRange::at_least("1.0.0");
        assert!(!satisfies(&at_least, "1.0.0-beta.1", "26.3"));
        assert!(!satisfies(&at_least, "mc26.3-1.0.0-rc.2+fabric", "26.3"));
        assert!(satisfies(&at_least, "1.0.0", "26.3"));
        assert!(satisfies(&at_least, "1.0.0-fabric", "26.3"));
        assert!(satisfies(&at_least, "1.0.1-beta.1", "26.3"));

        let beta = VersionRange::at_least("1.0.0-beta.2");
        assert!(satisfies(&beta, "1.0.0-beta.10", "26.3"));
        assert!(satisfies(&beta, "1.0.0-rc.1", "26.3"));
        assert!(!satisfies(&beta, "1.0.0-beta.1", "26.3"));
        assert!(!satisfies(&beta, "1.0.0-beta", "26.3"));

        assert!(satisfies(
            &VersionRange::at_least("1.0.0-"),
            "1.0.0-alpha",
            "26.3"
        ));
    }

    #[test]
    fn search_hits_are_compared_without_punctuation_or_case() {
        assert_eq!(squash("entity_texture_features"), "entitytexturefeatures");
        assert_eq!(squash("Entity-Texture Features"), "entitytexturefeatures");
    }
}
