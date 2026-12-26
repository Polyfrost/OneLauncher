//! Who in a cluster depends on a package.
//!
//! [`crate::packages::dependencies`] answers the forward question at install
//! time — "what does this need?" — by asking the provider. This module answers
//! the reverse one, "what needs this?", and it has to answer it for content
//! that is already installed, while the user waits on a toggle, possibly
//! offline. That rules the provider out, so the dependency lists the installer
//! already receives are persisted with the release (see
//! [`crate::packages::store::store_release`]) and read back from
//! `provider_release_dependencies`.
//!
//! Only [`DependencyKind::Required`] propagates. A mod that lists another as
//! optional runs without it — switching it off unasked would be the launcher
//! deciding something the user did not — so those are reported and left alone.
//! `Incompatible` is the opposite relation entirely, and `Embedded` means the
//! dependency is inside the jar, so neither says anything about what has to go
//! down with the target.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use futures_util::StreamExt;

use oneclient_common::domain::ProviderId;
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::models::UnsyncedReleaseRow;

use crate::bundles::install::is_base62;
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::metadata_cache::read_cached_package_meta;
use crate::packages::store::{PackageStore, store_release};
use crate::packages::types::{DependencyKind, LinkedArtifactInfo, VersionDetail};

/// How many releases the backfill asks about at once. Matches the update
/// check's fan-out; the providers are the bottleneck, not us.
const BACKFILL_CONCURRENCY: usize = 6;

/// The two ids a dependency can be written against, paired with the provider
/// that issued them. Modrinth pins a project, a version or both, and the two id
/// spaces are disjoint, so a package answers to every key it has.
type DependencyKey = (ProviderId, String);
type DependentEdges = HashMap<DependencyKey, Vec<(String, DependencyKind)>>;

/// One installed package that depends on the one being disabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependentPackage {
	pub hash: String,
	pub name: String,
}

/// What disabling a package would take with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisableImpact {
	/// Installed packages that require the target, transitively. Disabling the
	/// target disables all of these with it.
	pub required: Vec<DependentPackage>,
	/// Installed packages that name the target as an optional dependency. They
	/// are listed so the user knows, and then left enabled.
	pub optional: Vec<DependentPackage>,
}

impl DisableImpact {
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.required.is_empty() && self.optional.is_empty()
	}

	/// The artifacts to switch off alongside the target.
	#[must_use]
	pub fn required_hashes(&self) -> Vec<String> {
		self.required.iter().map(|dep| dep.hash.clone()).collect()
	}
}

/// The package a disable starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisableRoot {
	/// An artifact the cluster has installed, by hash.
	Artifact(String),
	/// A package a bundle provides that the cluster has not installed yet, so
	/// there is no artifact to key on — only the provider's project id.
	Package(ProviderId, String),
}

pub fn artifact_hashes(roots: &[DisableRoot]) -> Vec<String> {
	roots
		.iter()
		.filter_map(|root| match root {
			DisableRoot::Artifact(hash) => Some(hash.clone()),
			DisableRoot::Package(..) => None,
		})
		.collect()
}

/// Everything the cluster has that would have to go down with `roots`.
///
/// Reads only what is stored. Call [`ensure_cluster_dependencies`] first if the
/// cluster may hold packages installed before their dependency lists were kept.
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn disable_impact(
	cluster_id: i64,
	roots: &[DisableRoot],
	ctx: &ContentCtx,
) -> ContentResult<DisableImpact> {
    package_impact(cluster_id, roots, false, ctx).await
}

/// Returns the required dependents outside the Undo group for each candidate.
pub async fn removal_blockers(
    cluster_id: i64,
    candidates: &HashSet<&str>,
    ctx: &ContentCtx,
) -> ContentResult<HashMap<String, Vec<DependentPackage>>> {
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let edges = artifact_dao::list_cluster_dependency_edges(&ctx.db, cluster_id).await?;
    let identities = artifact_dao::list_cluster_release_identities(&ctx.db, cluster_id).await?;
    // A currently disabled mod still needs its dependency when enabled again.
    let graph = ReverseDependencies::new(&linked, edges, identities, true);
    let by_hash = linked.iter().map(|info| (info.hash.as_str(), info)).collect();
    let mut blockers = HashMap::new();
    for &hash in candidates {
        let outside = graph.required_outside_group(hash, candidates);
        if !outside.is_empty() {
            blockers.insert(hash.to_string(), name_all(&outside, &by_hash, ctx).await);
        }
    }
    Ok(blockers)
}

async fn package_impact(
    cluster_id: i64,
    roots: &[DisableRoot],
    include_disabled: bool,
    ctx: &ContentCtx,
) -> ContentResult<DisableImpact> {
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let edges = artifact_dao::list_cluster_dependency_edges(&ctx.db, cluster_id).await?;
    let identities = artifact_dao::list_cluster_release_identities(&ctx.db, cluster_id).await?;
    let graph = ReverseDependencies::new(&linked, edges, identities, include_disabled);
    let by_hash = linked.iter().map(|info| (info.hash.as_str(), info)).collect();

    let mut keys = Vec::new();
    let mut root_hashes = HashSet::new();
    for root in roots {
        let (root_keys, hashes) = root_keys(root, &linked, &graph.keys_by_hash);
        keys.extend(root_keys);
        root_hashes.extend(hashes);
    }
    let closure = walk(&keys, &root_hashes, &graph.keys_by_hash, &graph.dependents);

    Ok(DisableImpact {
        required: name_all(&closure.required, &by_hash, ctx).await,
        optional: name_all(&closure.optional, &by_hash, ctx).await,
    })
}

struct ReverseDependencies {
    keys_by_hash: HashMap<String, Vec<DependencyKey>>,
    dependents: DependentEdges,
}

impl ReverseDependencies {
    fn new(
        linked: &[LinkedArtifactInfo],
        edges: Vec<oneclient_db::models::ClusterDependencyEdgeRow>,
        identities: Vec<oneclient_db::models::ClusterReleaseIdentityRow>,
        include_disabled: bool,
    ) -> Self {
        let included: HashSet<_> = linked
            .iter()
            .filter(|info| include_disabled || info.enabled)
            .map(|info| info.hash.as_str())
            .collect();
        let mut keys_by_hash: HashMap<_, Vec<_>> = HashMap::new();
        for identity in identities {
            let Some(provider) = ProviderId::from_repr(identity.provider as u8) else {
                continue;
            };
            keys_by_hash.entry(identity.hash).or_default().extend([
                (provider, identity.project_id),
                (provider, identity.version_id),
            ]);
        }
        let mut dependents: HashMap<_, Vec<_>> = HashMap::new();
        for edge in edges {
            if !included.contains(edge.hash.as_str()) {
                continue;
            }
            let Some(provider) = ProviderId::from_repr(edge.provider as u8) else {
                continue;
            };
            let Some(kind) = DependencyKind::parse(&edge.kind) else {
                continue;
            };

            for id in [edge.dependency_project_id, edge.dependency_version_id] {
                if !id.is_empty() {
                    dependents
                        .entry((provider, id))
                        .or_default()
                        .push((edge.hash.clone(), kind));
                }
            }
        }

        Self { keys_by_hash, dependents }
    }

    fn required_outside_group(&self, root: &str, candidates: &HashSet<&str>) -> Vec<String> {
        let Some(keys) = self.keys_by_hash.get(root) else {
            return Vec::new();
        };
        let roots = HashSet::from([root.to_string()]);
        walk(keys, &roots, &self.keys_by_hash, &self.dependents)
            .required
            .into_iter()
            .filter(|hash| !candidates.contains(hash.as_str()))
            .collect()
    }
}

/// Fetches and stores the dependency lists of any installed release that has
/// none recorded.
///
/// Everything installed before the launcher kept them lands here. Failures are
/// logged and skipped rather than raised: an unreachable provider means the
/// impact is computed from what is known, which is the same position the
/// launcher is in offline.
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn ensure_cluster_dependencies(cluster_id: i64, ctx: &ContentCtx) -> ContentResult<()> {
	let missing = artifact_dao::list_releases_missing_dependencies(&ctx.db, cluster_id).await?;
	if missing.is_empty() {
		return Ok(());
	}

	tracing::debug!(count = missing.len(), "backfilling package dependency lists");

	futures_util::stream::iter(missing)
		.map(|release| async move {
			let Some(provider) = ProviderId::from_repr(release.provider as u8) else {
				return;
			};
			if provider == ProviderId::Local {
				return;
			}

			// Straight to the provider, not through the version cache: the
			// cache is filled from the very rows this is here to write, so
			// asking it would store "no dependencies" and mark the release
			// done.
			let version = match fetch_version(provider, &release, ctx).await {
				Ok(version) => version,
				Err(err) => {
					tracing::debug!(
						project_id = %release.project_id,
						version_id = %release.version_id,
						%err,
						"could not read a version's dependency list"
					);
					return;
				}
			};

			let stored = async {
				store_release(provider, &release.project_id, &version, &release.hash, ctx).await?;
				if version.version_id != release.version_id {
					artifact_dao::delete_provider_release(
						&ctx.db,
						release.provider,
						&release.project_id,
						&release.version_id,
					)
					.await?;
				}
				ContentResult::Ok(())
			};
			if let Err(err) = stored.await {
				tracing::warn!(
					project_id = %release.project_id,
					%err,
					"failed to store a version's dependency list"
				);
			}
		})
		.buffer_unordered(BACKFILL_CONCURRENCY)
		.collect::<Vec<()>>()
		.await;

	Ok(())
}

/// How long the dependency backfill may hold up a disable.
///
/// Only packages installed before the launcher recorded dependency lists need
/// it, and only once each, but that first toggle should not sit on an
/// unreachable provider. Past the budget the impact is worked out from what is
/// stored, which is the same answer an offline launcher gives.
const BACKFILL_BUDGET: Duration = Duration::from_secs(5);

/// A disable that has been worked out but not written yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisablePlan {
	pub impact: DisableImpact,
	/// Every artifact the disable switches off, the roots first.
	pub hashes: Vec<String>,
}

/// Works out what switching `roots` off takes with it, backfilling dependency
/// lists first within [`BACKFILL_BUDGET`].
pub async fn plan_disable(
	cluster_id: i64,
	roots: &[DisableRoot],
	ctx: &ContentCtx,
) -> ContentResult<DisablePlan> {
	// A cluster whose packages predate the dependency table has nothing to walk
	// until this has run. It is a no-op from the second call on.
	if let Err(_elapsed) =
		tokio::time::timeout(BACKFILL_BUDGET, ensure_cluster_dependencies(cluster_id, ctx)).await
	{
		tracing::debug!(cluster_id, "dependency backfill ran out of time; using what is stored");
	}

	let impact = disable_impact(cluster_id, roots, ctx).await?;

	// A `Package` root has nothing installed, so there is no flag to write —
	// only the bundle override the caller carries.
	let mut hashes = artifact_hashes(roots);
	hashes.extend(impact.required_hashes());

	Ok(DisablePlan { impact, hashes })
}

/// Writes a planned disable, recording each as the user's choice so bundle
/// updates leave it off.
pub async fn apply_disable(
	cluster_id: i64,
	hashes: &[String],
	bundle_overrides: &[(String, String)],
	ctx: &ContentCtx,
) -> ContentResult<()> {
	PackageStore::disable_artifacts(cluster_id, hashes, bundle_overrides, ctx).await?;
	for hash in hashes {
		crate::bundles::on_user_disable_artifact(cluster_id, hash, ctx).await?;
	}
	Ok(())
}

async fn fetch_version(
	provider: ProviderId,
	release: &UnsyncedReleaseRow,
	ctx: &ContentCtx,
) -> ContentResult<VersionDetail> {
	// Bundles can name a file by its version number, which only its hash finds
	if !is_base62(&release.version_id)
		&& let Some((found, version)) = ctx.providers.lookup_version(&release.hash, ctx).await?
		&& found == provider
		&& version.project_id == release.project_id
	{
		return Ok(version);
	}
	ctx.providers
		.get(provider)?
		.get_version(&release.project_id, &release.version_id, ctx)
		.await
}

/// The keys the walk starts from, and the artifacts that are the target itself
/// and so must never be reported as depending on it.
fn root_keys(
	root: &DisableRoot,
	linked: &[LinkedArtifactInfo],
	keys_by_hash: &HashMap<String, Vec<DependencyKey>>,
) -> (Vec<DependencyKey>, HashSet<String>) {
	match root {
		DisableRoot::Artifact(hash) => (
			keys_by_hash.get(hash).cloned().unwrap_or_default(),
			HashSet::from([hash.clone()]),
		),
		DisableRoot::Package(provider, project_id) => {
			// A cluster can hold more than one copy of a project; every one of
			// them is the target, not a dependent of it.
			let own = linked
				.iter()
				.filter(|info| info.provider == Some(*provider))
				.filter(|info| info.project_id.as_deref() == Some(project_id.as_str()))
				.map(|info| info.hash.clone())
				.collect();

			(vec![(*provider, project_id.clone())], own)
		}
	}
}

/// The transitive closure of the reverse graph, in discovery order.
struct Closure {
	required: Vec<String>,
	optional: Vec<String>,
}

/// Breadth-first over the reverse edges, following required ones only.
///
/// Both sides of the walk are visit-guarded — a package is expanded once, a key
/// is queued once — so a graph with a cycle in it terminates rather than
/// looping. Providers do publish those: two mods that each declare the other,
/// or a chain that closes on itself a few hops out.
fn walk(
	roots: &[DependencyKey],
	root_hashes: &HashSet<String>,
	keys_by_hash: &HashMap<String, Vec<DependencyKey>>,
	dependents: &DependentEdges,
) -> Closure {
	let mut visited: HashSet<String> = root_hashes.clone();
	let mut queued: HashSet<DependencyKey> = roots.iter().cloned().collect();
	let mut queue: VecDeque<DependencyKey> = roots.iter().cloned().collect();

	let mut required = Vec::new();
	let mut optional = Vec::new();
	let mut optional_seen: HashSet<String> = HashSet::new();

	while let Some(key) = queue.pop_front() {
		for (hash, kind) in dependents.get(&key).into_iter().flatten() {
			match kind {
				DependencyKind::Required => {
					if !visited.insert(hash.clone()) {
						continue;
					}
					required.push(hash.clone());

					// Whatever requires this one now goes too.
					for next in keys_by_hash.get(hash).into_iter().flatten() {
						if queued.insert(next.clone()) {
							queue.push_back(next.clone());
						}
					}
				}
				// Listed, never followed: a package that only optionally needs
				// the target keeps running, so nothing behind it is affected.
				DependencyKind::Optional => {
					if optional_seen.insert(hash.clone()) {
						optional.push(hash.clone());
					}
				}
				DependencyKind::Incompatible | DependencyKind::Embedded => {}
			}
		}
	}

	// A package reachable both ways is being disabled, so it belongs in one
	// list only — the one that says what happens to it.
	optional.retain(|hash| !visited.contains(hash));

	Closure { required, optional }
}

/// Turns hashes into something worth showing in a modal.
///
/// The metadata cache holds the project name the package manager displays; the
/// release's own display name is the version ("Sodium 0.6.0"), which is why it
/// is only the fallback.
async fn name_all(
	hashes: &[String],
	by_hash: &HashMap<&str, &LinkedArtifactInfo>,
	ctx: &ContentCtx,
) -> Vec<DependentPackage> {
	let mut ids_by_provider: HashMap<ProviderId, Vec<String>> = HashMap::new();
	for info in hashes.iter().filter_map(|hash| by_hash.get(hash.as_str())) {
		if let (Some(provider), Some(project_id)) = (info.provider, info.project_id.clone()) {
			ids_by_provider.entry(provider).or_default().push(project_id);
		}
	}

	let mut names: HashMap<DependencyKey, String> = HashMap::new();
	for (provider, ids) in ids_by_provider {
		for (project_id, meta) in read_cached_package_meta(ctx, provider, &ids).await {
			if !meta.name.is_empty() {
				names.insert((provider, project_id), meta.name);
			}
		}
	}

	let mut out: Vec<DependentPackage> = hashes
		.iter()
		.filter_map(|hash| by_hash.get(hash.as_str()).map(|info| (hash, *info)))
		.map(|(hash, info)| {
			let cached = info
				.provider
				.zip(info.project_id.clone())
				.and_then(|key| names.get(&key).cloned());

			DependentPackage {
				hash: hash.clone(),
				name: cached
					.or_else(|| info.display_name.clone())
					.unwrap_or_else(|| info.file_name.clone()),
			}
		})
		.collect();

	// Discovery order is breadth-first from the target, which means nothing to
	// someone reading a list.
	out.sort_by_key(|dep| dep.name.to_lowercase());
	out
}

#[cfg(test)]
mod tests {
	use super::*;

	fn key(id: &str) -> DependencyKey {
		(ProviderId::Modrinth, id.to_string())
	}

	/// `(dependent, target, kind)` triples, as they come out of the database.
	fn graph(
		edges: &[(&str, &str, DependencyKind)],
	) -> (
		HashMap<String, Vec<DependencyKey>>,
		DependentEdges,
	) {
		let mut keys_by_hash: HashMap<String, Vec<DependencyKey>> = HashMap::new();
		let mut dependents: DependentEdges = HashMap::new();

		for (dependent, target, kind) in edges {
			keys_by_hash
				.entry((*dependent).to_string())
				.or_insert_with(|| vec![key(dependent)]);
			keys_by_hash
				.entry((*target).to_string())
				.or_insert_with(|| vec![key(target)]);
			dependents
				.entry(key(target))
				.or_default()
				.push(((*dependent).to_string(), *kind));
		}

		(keys_by_hash, dependents)
	}

	fn closure(root: &str, edges: &[(&str, &str, DependencyKind)]) -> (Vec<String>, Vec<String>) {
		let (keys_by_hash, dependents) = graph(edges);
		let result = walk(
			&[key(root)],
			&HashSet::from([root.to_string()]),
			&keys_by_hash,
			&dependents,
		);

		(result.required, result.optional)
	}

	#[test]
	fn a_required_dependency_takes_its_dependents_with_it() {
		let (required, optional) = closure("api", &[("sodium", "api", DependencyKind::Required)]);

		assert_eq!(required, ["sodium"]);
		assert!(optional.is_empty());
	}

	#[test]
	fn the_closure_is_transitive() {
		// c needs b needs a: disabling a has to reach c, not stop at b.
		let (required, _) = closure(
			"a",
			&[
				("b", "a", DependencyKind::Required),
				("c", "b", DependencyKind::Required),
			],
		);

		assert_eq!(required, ["b", "c"]);
	}

	#[test]
	fn a_cycle_terminates() {
		// Two mods that each require the other, plus a third hanging off them.
		let (required, _) = closure(
			"a",
			&[
				("b", "a", DependencyKind::Required),
				("a", "b", DependencyKind::Required),
				("c", "b", DependencyKind::Required),
			],
		);

		assert_eq!(required, ["b", "c"], "the target itself is never a dependent");
	}

	#[test]
	fn several_roots_are_never_each_others_dependents() {
		let (keys_by_hash, dependents) = graph(&[
			("b", "a", DependencyKind::Required),
			("c", "b", DependencyKind::Required),
			("d", "a", DependencyKind::Required),
		]);
		let result = walk(
			&[key("a"), key("b")],
			&HashSet::from(["a".to_string(), "b".to_string()]),
			&keys_by_hash,
			&dependents,
		);

		assert_eq!(result.required, ["d", "c"]);
	}

	#[test]
	fn an_optional_dependent_is_reported_but_not_followed() {
		let (required, optional) = closure(
			"a",
			&[
				("b", "a", DependencyKind::Optional),
				("c", "b", DependencyKind::Required),
			],
		);

		assert!(required.is_empty(), "an optional dependency is not a reason to disable");
		assert_eq!(optional, ["b"]);
		// c only breaks if b goes, and b is staying.
	}

	#[test]
	fn a_package_needed_both_ways_is_only_disabled() {
		let (required, optional) = closure(
			"a",
			&[
				("b", "a", DependencyKind::Required),
				("c", "a", DependencyKind::Optional),
				("c", "b", DependencyKind::Required),
			],
		);

		assert_eq!(required, ["b", "c"]);
		assert!(
			optional.is_empty(),
			"a package that is going down must not also be listed as unaffected"
		);
	}

	#[test]
	fn incompatible_and_embedded_relations_are_ignored() {
		let (required, optional) = closure(
			"a",
			&[
				("b", "a", DependencyKind::Incompatible),
				("c", "a", DependencyKind::Embedded),
			],
		);

		assert!(required.is_empty());
		assert!(optional.is_empty());
	}

	#[test]
	fn a_package_reached_by_two_paths_is_listed_once() {
		let (required, _) = closure(
			"a",
			&[
				("b", "a", DependencyKind::Required),
				("c", "a", DependencyKind::Required),
				("d", "b", DependencyKind::Required),
				("d", "c", DependencyKind::Required),
			],
		);

		assert_eq!(required, ["b", "c", "d"]);
	}

    #[test]
    fn undo_can_remove_a_group_with_internal_dependencies_and_cycles() {
        let (keys_by_hash, dependents) = graph(&[
            ("c", "b", DependencyKind::Required),
            ("b", "c", DependencyKind::Required),
            ("target", "c", DependencyKind::Required),
        ]);
        let graph = ReverseDependencies { keys_by_hash, dependents };
        let candidates = HashSet::from(["target", "b", "c"]);

        assert!(graph.required_outside_group("b", &candidates).is_empty());
        assert!(graph.required_outside_group("c", &candidates).is_empty());
    }

    #[test]
    fn an_external_dependent_retains_its_whole_required_chain() {
        let (keys_by_hash, dependents) = graph(&[
            ("c", "b", DependencyKind::Required),
            ("external", "c", DependencyKind::Required),
            ("target", "c", DependencyKind::Required),
            ("optional", "c", DependencyKind::Optional),
        ]);
        let graph = ReverseDependencies { keys_by_hash, dependents };
        let candidates = HashSet::from(["target", "b", "c"]);

        assert!(graph.required_outside_group("target", &candidates).is_empty());
        assert_eq!(graph.required_outside_group("b", &candidates), ["external"]);
        assert_eq!(graph.required_outside_group("c", &candidates), ["external"]);
        assert_eq!(graph.required_outside_group("b", &HashSet::from(["target", "b"])), ["c", "external"]);
    }

	#[test]
	fn a_version_pinned_dependency_still_matches() {
		// Modrinth may name only the version; the package answers to both ids,
		// so the edge has to find it either way.
		let mut keys_by_hash = HashMap::new();
		keys_by_hash.insert(
			"lib".to_string(),
			vec![key("lib-project"), key("lib-version")],
		);
		keys_by_hash.insert("mod".to_string(), vec![key("mod-project")]);

		let mut dependents = HashMap::new();
		dependents.insert(
			key("lib-version"),
			vec![("mod".to_string(), DependencyKind::Required)],
		);

		let result = walk(
			&[key("lib-project"), key("lib-version")],
			&HashSet::from(["lib".to_string()]),
			&keys_by_hash,
			&dependents,
		);

		assert_eq!(result.required, ["mod"]);
	}
}
