//! Bundle-tracked artifacts are skipped
//! [`crate::bundles::updates`] owns those files and the two flows would fight
//! over the same artifact
//!
//! The `browser_package_updates` cache is only narrowed by a check that reached
//! the provider so an offline run is a no-op rather than "all up to date"

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use futures_util::StreamExt;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::browser_package_update as update_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::models::{BrowserPackageUpdateRow, ClusterRow, SeenStatus};
use oneclient_events::GroupedProgressChild;

use crate::ctx::ContentCtx;
use crate::error::{ContentError, ContentResult};
use crate::packages::dependencies::{pick_version, resolve_required, resolves_dependencies};
use crate::packages::store::PackageStore;
use crate::packages::types::{GameTarget, LinkedArtifactInfo};

/// Matches the bundle installer's fan-out
/// the providers are the bottleneck
const UPDATE_CHECK_CONCURRENCY: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserPackageUpdate {
    pub cluster_id: i64,
    /// The artifact currently linked into the cluster
    pub hash: String,
    pub provider: ProviderId,
    pub project_id: String,
    pub installed_version_id: String,
    pub installed_version_name: String,
    pub latest_version_id: String,
    pub latest_version_name: String,
    /// Local fallback for a UI with no meta cache entry
    pub display_name: String,
    /// The user has already declined this exact newer version
    pub skipped: bool,
    pub retarget: bool,
}

impl BrowserPackageUpdate {
    fn from_row(row: BrowserPackageUpdateRow) -> Self {
        Self {
            cluster_id: row.cluster_id,
            hash: row.hash,
            provider: ProviderId::from_repr(row.provider as u8).unwrap_or(ProviderId::Modrinth),
            project_id: row.project_id,
            installed_version_id: row.installed_version_id,
            installed_version_name: row.installed_version_name,
            latest_version_id: row.latest_version_id,
            latest_version_name: row.latest_version_name,
            display_name: row.display_name,
            skipped: row.skipped != 0,
            retarget: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BrowserUpdateCheck {
    pub cluster_id: i64,
    pub updates: Vec<BrowserPackageUpdate>,
    /// Unreachable this run
    /// their cached rows are preserved not cleared
    pub unchecked: Vec<String>,
    pub managed: Vec<String>,
}

impl BrowserUpdateCheck {
    #[must_use]
    pub fn pending(&self) -> Vec<BrowserPackageUpdate> {
        self.updates
            .iter()
            .filter(|u| !u.skipped)
            .cloned()
            .collect()
    }
}

pub(crate) struct Candidate {
    pub(crate) hash: String,
    pub(crate) provider: ProviderId,
    pub(crate) content_type: ContentType,
    pub(crate) project_id: String,
    pub(crate) version_id: String,
    pub(crate) display_name: String,
    pub(crate) display_version: String,
    pub(crate) published_at: Option<DateTime<Utc>>,
    pub(crate) enabled: bool,
}

fn bundle_owned(
    info: &LinkedArtifactInfo,
    bundle_hashes: &HashSet<String>,
    bundle_projects: &HashSet<String>,
) -> bool {
    bundle_hashes.contains(&info.hash)
        || info
            .project_id
            .as_ref()
            .is_some_and(|id| bundle_projects.contains(id))
}

/// A missing bundle tracking row is the marker for "the user added this themselves"
pub(crate) fn browser_installed_any(
    linked: &[LinkedArtifactInfo],
    bundle_hashes: &HashSet<String>,
    bundle_projects: &HashSet<String>,
) -> Vec<Candidate> {
    linked
        .iter()
        .filter(|info| !bundle_owned(info, bundle_hashes, bundle_projects))
        .filter_map(|info| {
            let provider = info.provider?;
            if provider == ProviderId::Local {
                return None;
            }
            Some(Candidate {
                hash: info.hash.clone(),
                provider,
                content_type: info.content_type,
                project_id: info.project_id.clone()?,
                version_id: info.version_id.clone()?,
                display_name: info
                    .display_name
                    .clone()
                    .unwrap_or_else(|| info.file_name.clone()),
                display_version: info.display_version.clone().unwrap_or_default(),
                published_at: info.published_at.as_deref().and_then(parse_published),
                enabled: info.enabled,
            })
        })
        .collect()
}

/// An unreachable project lands in [`BrowserUpdateCheck::unchecked`]
/// only an unreadable cluster errors
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn check_browser_package_updates(
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<BrowserUpdateCheck> {
    let cached = update_dao::list_for_cluster(&ctx.db, cluster_id).await?;
    check_updates(cluster_id, None, &cached, ctx).await
}

async fn check_updates(
    cluster_id: i64,
    only: Option<&HashSet<String>>,
    cached: &[BrowserPackageUpdateRow],
    ctx: &ContentCtx,
) -> ContentResult<BrowserUpdateCheck> {
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;

    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let bundle_projects: HashSet<String> = tracked
        .iter()
        .filter_map(|row| row.package_id.clone())
        .collect();
    let bundle_hashes: HashSet<String> = tracked.into_iter().map(|row| row.hash).collect();

    let installed = browser_installed_any(&linked, &bundle_hashes, &bundle_projects);
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    let (unsure, misfits) = unsure_of_game(&linked, &cluster.mc_version, loader);
    let mut check = BrowserUpdateCheck {
        cluster_id,
        ..Default::default()
    };
    if let Some(only) = only {
        check.managed = linked
            .iter()
            .filter(|info| only.contains(&info.hash))
            .filter(|info| bundle_owned(info, &bundle_hashes, &bundle_projects))
            .map(|info| info.hash.clone())
            .collect();
    }
    let candidates = pick_candidates(installed, only, &check.managed, &mut check.unchecked);
    if candidates.is_empty() {
        return Ok(check);
    }

    let skipped: HashSet<String> = cached
        .iter()
        .filter(|row| row.skipped != 0)
        .map(|row| format!("{}:{}", row.hash, row.latest_version_id))
        .collect();

    let results = futures_util::stream::iter(candidates.into_iter().map(|candidate| {
        let cluster = &cluster;
        let unsure = unsure.contains(&candidate.hash);
        let misfit = misfits.contains(&candidate.hash);
        async move {
            let outcome = latest_for(&candidate, unsure, misfit, cluster, ctx).await;
            (candidate, outcome)
        }
    }))
    .buffer_unordered(UPDATE_CHECK_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;

    for (candidate, outcome) in results {
        match outcome {
            Ok(Some((latest_version_id, latest_version_name, retarget))) => {
                let key = format!("{}:{latest_version_id}", candidate.hash);
                check.updates.push(BrowserPackageUpdate {
                    cluster_id,
                    hash: candidate.hash,
                    provider: candidate.provider,
                    project_id: candidate.project_id,
                    installed_version_id: candidate.version_id,
                    installed_version_name: candidate.display_version,
                    latest_version_id,
                    latest_version_name,
                    display_name: candidate.display_name,
                    skipped: skipped.contains(&key),
                    retarget,
                });
            }
            Ok(None) => {}
            Err(err) => {
                // Offline is the common case and says nothing about the launcher
                if err.is_transient() {
                    tracing::debug!(
                        project_id = %candidate.project_id,
                        error = %err,
                        "update check skipped, provider unreachable"
                    );
                } else {
                    tracing::warn!(
                        project_id = %candidate.project_id,
                        error = %err,
                        "update check failed for package"
                    );
                }
                check.unchecked.push(candidate.hash);
            }
        }
    }

    Ok(check)
}

fn unsure_of_game(
    linked: &[LinkedArtifactInfo],
    mc_version: &str,
    loader: GameLoader,
) -> (HashSet<String>, HashSet<String>) {
    let mut unsure = HashSet::new();
    let mut misfits = HashSet::new();
    for info in linked {
        if info.game_unknown() {
            unsure.insert(info.hash.clone());
        } else if !info.fits_game(mc_version, loader) {
            unsure.insert(info.hash.clone());
            misfits.insert(info.hash.clone());
        }
    }
    (unsure, misfits)
}

fn offers_retarget(misfit: bool, pick: &GameTarget, mc_version: &str, loader: GameLoader) -> bool {
    misfit && pick.surely_fits(mc_version, loader)
}

fn outside(hashes: impl Iterator<Item = String>, only: &HashSet<String>) -> Vec<String> {
    hashes.filter(|hash| !only.contains(hash)).collect()
}

fn pick_candidates(
    installed: Vec<Candidate>,
    only: Option<&HashSet<String>>,
    managed: &[String],
    unchecked: &mut Vec<String>,
) -> Vec<Candidate> {
    let Some(only) = only else {
        let (enabled, disabled): (Vec<_>, Vec<_>) = installed
            .into_iter()
            .partition(|candidate| candidate.enabled);
        unchecked.extend(disabled.into_iter().map(|candidate| candidate.hash));
        return enabled;
    };
    let candidates: Vec<Candidate> = installed
        .into_iter()
        .filter(|candidate| only.contains(&candidate.hash))
        .collect();
    let found: HashSet<&String> = candidates.iter().map(|candidate| &candidate.hash).collect();
    unchecked.extend(
        only.iter()
            .filter(|hash| !found.contains(hash) && !managed.contains(hash))
            .cloned(),
    );
    candidates
}

fn parse_published(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn is_upgrade(installed_published: Option<DateTime<Utc>>, latest_published: DateTime<Utc>) -> bool {
    installed_published.is_none_or(|installed| latest_published > installed)
}

async fn latest_for(
    candidate: &Candidate,
    unsure: bool,
    misfit: bool,
    cluster: &ClusterRow,
    ctx: &ContentCtx,
) -> ContentResult<Option<(String, String, bool)>> {
    let provider = ctx.providers.get(candidate.provider)?;
    let Some(latest) = pick_version(
        provider,
        &candidate.project_id,
        cluster,
        Some(&candidate.version_id),
        ctx,
    )
    .await?
    else {
        return Ok(None);
    };
    let pick = GameTarget {
        mc_versions: latest.game_versions.clone(),
        mc_loaders: latest.loaders.clone(),
    };

    if latest.version_id == candidate.version_id {
        if unsure
            && let Err(err) = artifact_dao::refresh_provider_release_targets(
                &ctx.db,
                candidate.provider as i64,
                &candidate.project_id,
                &candidate.version_id,
                &latest.published.to_rfc3339(),
                &serde_json::to_string(&pick.mc_versions)?,
                &serde_json::to_string(&pick.mc_loaders)?,
            )
            .await
        {
            tracing::warn!(
                project_id = %candidate.project_id,
                error = %err,
                "release targets not refreshed"
            );
        }
        return Ok(None);
    }

    let loader = GameLoader::from_repr(cluster.mc_loader as u8).unwrap_or(GameLoader::Vanilla);
    let retarget = offers_retarget(misfit, &pick, &cluster.mc_version, loader);
    if !retarget && !is_upgrade(candidate.published_at, latest.published) {
        tracing::debug!(
            project_id = %candidate.project_id,
            installed = %candidate.version_id,
            offered = %latest.version_id,
            "update not offered, the installed version is not older than the pick"
        );
        return Ok(None);
    }

    let name = if latest.version_number.is_empty() {
        latest.name
    } else {
        latest.version_number
    };

    Ok(Some((latest.version_id, name, retarget)))
}

/// Unreported rows are dropped except unreachable ones which keep their last
/// known state
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn refresh_browser_package_updates(
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<BrowserUpdateCheck> {
    refresh(cluster_id, None, ctx).await
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn refresh_browser_package_updates_for(
    cluster_id: i64,
    hashes: &[String],
    ctx: &ContentCtx,
) -> ContentResult<BrowserUpdateCheck> {
    let only: HashSet<String> = hashes.iter().cloned().collect();
    refresh(cluster_id, Some(&only), ctx).await
}

async fn refresh(
    cluster_id: i64,
    only: Option<&HashSet<String>>,
    ctx: &ContentCtx,
) -> ContentResult<BrowserUpdateCheck> {
    let cached = update_dao::list_for_cluster(&ctx.db, cluster_id).await?;
    let check = check_updates(cluster_id, only, &cached, ctx).await?;

    let mut keep: Vec<String> = check.unchecked.clone();
    if let Some(only) = only {
        keep.extend(outside(cached.into_iter().map(|row| row.hash), only));
    }
    let mut stored = Vec::with_capacity(check.updates.len());

    for update in &check.updates {
        let row = update_dao::upsert(
            &ctx.db,
            cluster_id,
            &update.hash,
            update.provider as i64,
            &update.project_id,
            &update.installed_version_id,
            &update.installed_version_name,
            &update.latest_version_id,
            &update.latest_version_name,
            &update.display_name,
        )
        .await?;
        keep.push(row.hash.clone());
        // The row is the authority on `skipped` for this exact version
        stored.push(BrowserPackageUpdate {
            retarget: update.retarget,
            ..BrowserPackageUpdate::from_row(row)
        });
    }

    update_dao::retain_hashes(&ctx.db, cluster_id, &keep).await?;

    Ok(BrowserUpdateCheck {
        cluster_id,
        updates: stored,
        unchecked: check.unchecked,
        managed: check.managed,
    })
}

/// Never touches the network
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn cached_browser_package_updates(
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<Vec<BrowserPackageUpdate>> {
    Ok(update_dao::list_for_cluster(&ctx.db, cluster_id)
        .await?
        .into_iter()
        .map(BrowserPackageUpdate::from_row)
        .collect())
}

/// The row stays and the package still reads as out of date
/// only the modal stops asking until a newer version than the declined one
/// appears
#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn skip_browser_package_update(
    cluster_id: i64,
    hash: &str,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    update_dao::set_skipped(&ctx.db, cluster_id, hash, true).await?;
    Ok(())
}

/// Download first unlink second so a failed download leaves the cluster as it was
#[tracing::instrument(level = "debug", skip(update, child, ctx), fields(cluster_id = update.cluster_id, project_id = %update.project_id))]
pub async fn apply_browser_package_update(
    update: &BrowserPackageUpdate,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    let _mutation = crate::packages::package_mutation_guard().await;
    // Never touch anything a bundle owns however this was called
    if bundle_dao::get_bundle_tracked(&ctx.db, update.cluster_id, &update.hash)
        .await?
        .is_some()
    {
        return Err(ContentError::InvalidData {
            reason: format!(
                "{} is provided by a bundle and is not updated by the browser flow",
                update.display_name
            ),
        });
    }

    let provider = ctx.providers.get(update.provider)?;
    let project = provider.get_project(&update.project_id, ctx).await?;
    let version = provider
        .get_version(&update.project_id, &update.latest_version_id, ctx)
        .await?;

    let enabled_before =
        artifact_dao::get_cluster_artifact(&ctx.db, update.cluster_id, &update.hash)
            .await?
            .map(|link| link.enabled != 0);

    install_new_dependencies(update.provider, update.cluster_id, &project, &version, ctx).await;

    // Compatibility is not re-checked
    // a provider disagreeing at install time would strand the user on a build
    // they cannot move off
    let (installed, _) = PackageStore::install_to_cluster(
        update.provider,
        &project,
        &version,
        update.cluster_id,
        true,
        false,
        child,
        ctx,
    )
    .await?;

    // Provider handed back the already-linked file
    // leave the link untouched
    if installed.hash == update.hash {
        update_dao::delete(&ctx.db, update.cluster_id, &update.hash).await?;
        return Ok(installed.hash);
    }

    // A package switched off stays off
    // the fresh link starts enabled so this is a toggle rather than a set
    if enabled_before == Some(false) {
        PackageStore::set_artifact_enabled(update.cluster_id, &installed.hash, ctx).await?;
    }

    artifact_dao::set_seen_status(
        &ctx.db,
        update.cluster_id,
        &installed.hash,
        SeenStatus::Updated,
    )
    .await?;

    update_dao::delete(&ctx.db, update.cluster_id, &update.hash).await?;

    Ok(installed.hash)
}

#[tracing::instrument(level = "debug", skip(project, version, ctx))]
pub(crate) async fn install_new_dependencies(
    provider: ProviderId,
    cluster_id: i64,
    project: &crate::packages::types::ProjectDetail,
    version: &crate::packages::types::VersionDetail,
    ctx: &ContentCtx,
) {
    if !resolves_dependencies(project.content_type) {
        return;
    }

    let resolution = match resolve_required(provider, version, cluster_id, ctx).await {
        Ok(resolution) => resolution,
        Err(err) => {
            tracing::warn!(%err, "dependency resolution failed, updating the package alone");
            return;
        }
    };

    for missing in &resolution.unresolved {
        tracing::warn!(dependency = %missing, "no compatible version for a new dependency");
    }

    for dependency in &resolution.install {
        match PackageStore::install_to_cluster(
            provider,
            &dependency.project,
            &dependency.version,
            cluster_id,
            true,
            false,
            None,
            ctx,
        )
        .await
        {
            Ok((artifact, _)) => {
                tracing::info!(
                    dependency = %dependency.project.name,
                    "installed a dependency the newer version needs"
                );
                if let Err(err) = artifact_dao::set_seen_status(
                    &ctx.db,
                    cluster_id,
                    &artifact.hash,
                    SeenStatus::New,
                )
                .await
                {
                    tracing::debug!(%err, "could not mark a new dependency as new");
                }
            }
            Err(err) => tracing::warn!(
                dependency = %dependency.project.name,
                %err,
                "failed to install a dependency the newer version needs"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(raw: &str) -> DateTime<Utc> {
        parse_published(raw).expect("test dates are rfc 3339")
    }

    fn linked(
        hash: &str,
        provider: Option<ProviderId>,
        project_id: Option<&str>,
        version_id: Option<&str>,
    ) -> LinkedArtifactInfo {
        LinkedArtifactInfo {
            hash: hash.into(),
            cluster_file_name: format!("{hash}.jar"),
            enabled: true,
            content_type: ContentType::Mod,
            file_name: format!("{hash}.jar"),
            size_bytes: None,
            project_id: project_id.map(Into::into),
            version_id: version_id.map(Into::into),
            display_name: None,
            display_version: None,
            provider,
            published_at: None,
            targets: Vec::new(),
            added_at: None,
            seen_status: SeenStatus::Seen,
        }
    }

    #[test]
    fn bundle_provided_packages_are_never_candidates() {
        let linked = vec![linked(
            "a",
            Some(ProviderId::Modrinth),
            Some("sodium"),
            Some("v1"),
        )];
        let bundles: HashSet<String> = ["a".to_string()].into_iter().collect();

        assert!(
            browser_installed_any(&linked, &bundles, &HashSet::new()).is_empty(),
            "a bundle-tracked artifact must stay out of the browser update flow"
        );
    }

    #[test]
    fn browser_installed_remote_packages_are_candidates() {
        let linked = vec![linked(
            "a",
            Some(ProviderId::Modrinth),
            Some("sodium"),
            Some("v1"),
        )];

        let found = browser_installed_any(&linked, &HashSet::new(), &HashSet::new());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].project_id, "sodium");
        assert_eq!(found[0].version_id, "v1");
    }

    #[test]
    fn local_imports_are_not_candidates() {
        let linked = vec![
            linked("a", Some(ProviderId::Local), Some("x"), Some("v1")),
            linked("b", None, None, None),
        ];

        assert!(
            browser_installed_any(&linked, &HashSet::new(), &HashSet::new()).is_empty(),
            "a file with no provider release has no version to compare"
        );
    }

    #[test]
    fn a_remote_package_with_no_recorded_version_is_not_a_candidate() {
        let linked = vec![linked(
            "a",
            Some(ProviderId::Modrinth),
            Some("sodium"),
            None,
        )];

        assert!(
            browser_installed_any(&linked, &HashSet::new(), &HashSet::new()).is_empty(),
            "without an installed version id there is nothing to compare against"
        );
    }

    #[test]
    fn a_full_check_leaves_disabled_packages_unchecked() {
        let mut off = linked("b", Some(ProviderId::Modrinth), Some("iris"), Some("v1"));
        off.enabled = false;
        let installed = browser_installed_any(
            &[
                linked("a", Some(ProviderId::Modrinth), Some("sodium"), Some("v1")),
                off,
            ],
            &HashSet::new(),
            &HashSet::new(),
        );

        let mut unchecked = Vec::new();
        let picked = pick_candidates(installed, None, &[], &mut unchecked);

        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].hash, "a");
        assert_eq!(unchecked, vec!["b"]);
    }

    #[test]
    fn a_requested_package_that_cannot_be_checked_is_reported() {
        let installed = browser_installed_any(
            &[
                linked("a", Some(ProviderId::Modrinth), Some("sodium"), Some("v1")),
                linked("b", Some(ProviderId::Modrinth), Some("iris"), None),
            ],
            &HashSet::new(),
            &HashSet::new(),
        );
        let only: HashSet<String> = ["a", "b"].map(String::from).into_iter().collect();

        let mut unchecked = Vec::new();
        let picked = pick_candidates(installed, Some(&only), &[], &mut unchecked);

        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].hash, "a");
        assert_eq!(unchecked, vec!["b"]);
    }

    #[test]
    fn a_requested_modpack_package_is_managed_not_unchecked() {
        let bundles: HashSet<String> = ["b".to_string()].into_iter().collect();
        let installed = browser_installed_any(
            &[
                linked("a", Some(ProviderId::Modrinth), Some("sodium"), Some("v1")),
                linked(
                    "b",
                    Some(ProviderId::Modrinth),
                    Some("polydium"),
                    Some("v1"),
                ),
            ],
            &bundles,
            &HashSet::new(),
        );
        let only: HashSet<String> = ["a", "b"].map(String::from).into_iter().collect();

        let mut unchecked = Vec::new();
        let picked = pick_candidates(installed, Some(&only), &["b".to_string()], &mut unchecked);

        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].hash, "a");
        assert!(
            unchecked.is_empty(),
            "modpack-owned files should not be reported as unchecked"
        );
    }

    #[test]
    fn pending_hides_versions_the_user_declined() {
        let make = |hash: &str, skipped: bool| BrowserPackageUpdate {
            cluster_id: 1,
            hash: hash.into(),
            provider: ProviderId::Modrinth,
            project_id: "sodium".into(),
            installed_version_id: "v1".into(),
            installed_version_name: "1.0".into(),
            latest_version_id: "v2".into(),
            latest_version_name: "2.0".into(),
            display_name: "Sodium".into(),
            skipped,
            retarget: false,
        };

        let check = BrowserUpdateCheck {
            cluster_id: 1,
            updates: vec![make("a", true), make("b", false)],
            unchecked: Vec::new(),
            managed: Vec::new(),
        };

        let pending = check.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].hash, "b");
    }

    #[test]
    fn a_newer_pick_is_an_upgrade() {
        assert!(is_upgrade(
            Some(at("2026-01-01T00:00:00Z")),
            at("2026-02-01T00:00:00Z")
        ));
    }

    #[test]
    fn a_pick_older_than_the_installed_build_is_not_an_upgrade() {
        assert!(
            !is_upgrade(Some(at("2026-02-01T00:00:00Z")), at("2026-01-01T00:00:00Z")),
            "a hand-installed build newer than the provider pick must not be offered a downgrade"
        );
    }

    #[test]
    fn a_pick_published_at_the_same_moment_is_not_an_upgrade() {
        assert!(!is_upgrade(
            Some(at("2026-02-01T00:00:00Z")),
            at("2026-02-01T00:00:00Z")
        ));
    }

    #[test]
    fn an_unknown_installed_date_still_offers_the_update() {
        assert!(is_upgrade(None, at("2026-02-01T00:00:00Z")));
    }

    #[test]
    fn candidates_carry_the_installed_publish_date() {
        let mut info = linked("a", Some(ProviderId::Modrinth), Some("sodium"), Some("v1"));
        info.published_at = Some("2026-02-01T00:00:00Z".into());

        let found = browser_installed_any(&[info], &HashSet::new(), &HashSet::new());
        assert_eq!(found[0].published_at, Some(at("2026-02-01T00:00:00Z")));
    }
    #[test]
    fn an_unparseable_publish_date_leaves_the_candidate_undated() {
        let mut info = linked("a", Some(ProviderId::Modrinth), Some("sodium"), Some("v1"));
        info.published_at = Some("not a date".into());

        let found = browser_installed_any(&[info], &HashSet::new(), &HashSet::new());
        assert_eq!(found[0].published_at, None);
    }

    #[test]
    fn only_stored_targets_that_misfit_allow_a_retarget() {
        let mut misfit = linked("a", Some(ProviderId::Modrinth), Some("sodium"), Some("v1"));
        misfit.targets = vec![GameTarget {
            mc_versions: vec!["1.20.1".into()],
            mc_loaders: vec![GameLoader::Fabric],
        }];
        let unknown = linked("b", Some(ProviderId::Modrinth), Some("iris"), Some("v1"));

        let (unsure, misfits) = unsure_of_game(&[misfit, unknown], "1.21.1", GameLoader::Fabric);

        assert_eq!(unsure.len(), 2);
        assert_eq!(misfits, HashSet::from(["a".to_string()]));
    }

    #[test]
    fn retarget_needs_a_known_misfit_and_a_known_fit() {
        let target = |versions: &[&str], loaders: &[GameLoader]| GameTarget {
            mc_versions: versions.iter().map(|v| (*v).to_string()).collect(),
            mc_loaders: loaders.to_vec(),
        };
        let fabric = GameLoader::Fabric;
        let fits = target(&["1.21.1"], &[fabric]);

        assert!(offers_retarget(true, &fits, "1.21.1", fabric));
        assert!(!offers_retarget(false, &fits, "1.21.1", fabric));
        assert!(!offers_retarget(
            true,
            &target(&["1.21.1"], &[]),
            "1.21.1",
            fabric
        ));
        assert!(!offers_retarget(
            true,
            &target(&[], &[fabric]),
            "1.21.1",
            fabric
        ));
        assert!(!offers_retarget(true, &fits, "1.21.1", GameLoader::Vanilla));
    }
}
