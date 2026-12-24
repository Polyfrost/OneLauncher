use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use oneclient_common::domain::PackageUpdateMode;
use oneclient_content::bundles::BUNDLE_APPLY_BUDGET;
use oneclient_content::packages::updates::{BrowserPackageUpdate, refresh_browser_package_updates};

use crate::state::LauncherState;

/// Mirrors `oneclient_net`'s reachability probe not reqwest's per-request
/// timeouts which are minutes long This sits between Play and the game
pub const UPDATE_CHECK_BUDGET: Duration = Duration::from_secs(8);
pub const BUNDLE_SYNC_BUDGET: Duration = Duration::from_secs(30);

#[must_use]
pub fn update_budget(manual: bool, launch_budget: Duration) -> Duration {
    if manual { Duration::MAX } else { launch_budget }
}

pub async fn refresh_bad_lists(content: oneclient_content::ContentCtx) {
    if let Err(err) = oneclient_content::packages::refresh_bad_mods(&content).await {
        tracing::warn!(%err, "bad mods list refresh failed, keeping the last one");
    }
    if let Err(err) = oneclient_content::packages::refresh_bad_modpacks(&content).await {
        tracing::warn!(%err, "bad modpacks list refresh failed, keeping the last one");
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LaunchUpdatePlan {
    Nothing,
    Apply(Vec<BrowserPackageUpdate>),
    Prompt(Vec<BrowserPackageUpdate>),
}

/// Kept pure and separate from the work it describes so the three-way mode is
/// testable without a launcher database or provider
///
/// `pending` has already had declined versions filtered out by
/// `BrowserUpdateCheck::pending`
#[must_use]
pub fn plan_launch_updates(
    mode: PackageUpdateMode,
    pending: Vec<BrowserPackageUpdate>,
) -> LaunchUpdatePlan {
    if pending.is_empty() {
        return LaunchUpdatePlan::Nothing;
    }

    match mode {
        // The cache was already written skipping only affects what is shown
        PackageUpdateMode::Skip => LaunchUpdatePlan::Nothing,
        PackageUpdateMode::Automatic => LaunchUpdatePlan::Apply(pending),
        PackageUpdateMode::Prompt => LaunchUpdatePlan::Prompt(pending),
    }
}

/// Anything unreadable falls back to the default rather than blocking the
/// launch on a settings lookup
pub async fn launch_update_mode(
    state: &LauncherState,
    cluster_id: i64,
    manual: bool,
) -> PackageUpdateMode {
    let global = state.settings.read().global_game_settings.clone();
    let mode = match state.clusters.get(cluster_id).await {
        Ok(cluster) => state
            .clusters
            .resolve_settings(&global, &cluster)
            .await
            .ok()
            .and_then(|profile| profile.browser_update_mode)
            .unwrap_or_default(),
        Err(_) => PackageUpdateMode::default(),
    };
    match mode {
        PackageUpdateMode::Skip if manual => PackageUpdateMode::Prompt,
        mode => mode,
    }
}

/// The check runs and the cache is written whatever the mode says keeping
/// the package manager's "Update available" markers honest
pub async fn plan_package_updates_for_launch(
    state: &LauncherState,
    cluster_id: i64,
    manual: bool,
) -> Option<LaunchUpdatePlan> {
    let content = state.services.content();

    // Bounded a hanging network would otherwise hold the launch for
    // reqwest's much longer timeouts
    let budget = update_budget(manual, UPDATE_CHECK_BUDGET);
    let check = match tokio::time::timeout(
        budget,
        refresh_browser_package_updates(cluster_id, &content),
    )
    .await
    {
        Ok(Ok(check)) => check,
        Ok(Err(err)) => {
            tracing::warn!(
                cluster_id,
                error = %err,
                "browser package update check failed, launching anyway"
            );
            return None;
        }
        Err(_elapsed) => {
            tracing::debug!(
                cluster_id,
                "browser package update check exceeded its launch budget"
            );
            return None;
        }
    };

    let mode = launch_update_mode(state, cluster_id, manual).await;
    Some(plan_launch_updates(mode, check.pending()))
}

const BUNDLE_CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// When each cluster's bundles were last brought up to date, shared by the
/// app and the CLI commands it runs so neither checks again right after the other
static BUNDLE_CHECKS: Mutex<BundleCheckLog> = Mutex::new(BundleCheckLog { checked_at: None });

#[derive(Debug, Default)]
struct BundleCheckLog {
    checked_at: Option<HashMap<i64, Instant>>,
}

impl BundleCheckLog {
    fn due(&self, cluster_id: i64, now: Instant) -> bool {
        self.checked_at
            .as_ref()
            .and_then(|checked| checked.get(&cluster_id))
            .is_none_or(|last| now.duration_since(*last) >= BUNDLE_CHECK_INTERVAL)
    }

    fn record(&mut self, cluster_id: i64, now: Instant) {
        self.checked_at
            .get_or_insert_default()
            .insert(cluster_id, now);
    }
}

/// Whether a launch should check the cluster's bundles again
#[must_use]
pub fn bundle_check_due(cluster_id: i64) -> bool {
    BUNDLE_CHECKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .due(cluster_id, Instant::now())
}

/// Call once the catalog was synced and the cluster's bundle updates settled
pub fn record_bundle_check(cluster_id: i64) {
    BUNDLE_CHECKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .record(cluster_id, Instant::now());
}

pub async fn sync_bundle_catalog_for_launch(
    state: &LauncherState,
    cluster_id: i64,
    manual: bool,
) -> bool {
    let budget = update_budget(manual, BUNDLE_SYNC_BUDGET);
    match tokio::time::timeout(budget, state.bundles.sync(&state.services.content())).await {
        Ok(Ok(_)) => true,
        Ok(Err(err)) => {
            tracing::warn!(
                cluster_id,
                error = %err,
                "bundle catalog sync failed, launching against the cached catalog"
            );
            false
        }
        Err(_elapsed) => {
            tracing::debug!(cluster_id, "bundle catalog sync exceeded its launch budget");
            false
        }
    }
}

#[derive(Debug, Default)]
pub struct BundleLaunchApply {
    pub changed: bool,
    pub settled: bool,
    pub incomplete: bool,
    /// Nothing was applied because downloads were still running at the deadline
    pub timed_out: bool,
    pub gave_up: bool,
    pub failures: Vec<String>,
    /// Display names of what the apply actually changed, so the
    /// notification can name the mods instead of a bare count
    pub applied_names: Vec<String>,
}

/// Only the instance most likely to be launched next, so opening the launcher
/// doesn't download updates for every instance
pub async fn prefetch_bundle_updates_for_last_played(state: &LauncherState) {
    let clusters = match state.clusters.list().await {
        Ok(clusters) => clusters,
        Err(err) => {
            tracing::warn!(error = %err, "bundle prefetch skipped, could not list instances");
            return;
        }
    };
    let Some(cluster) = clusters
        .into_iter()
        .filter(|cluster| cluster.uses_bundles() && cluster.last_played.is_some())
        .max_by_key(|cluster| cluster.last_played)
    else {
        return;
    };

    if let Err(err) = oneclient_content::bundles::prefetch_bundle_updates(
        cluster.id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    {
        tracing::warn!(cluster_id = cluster.id, error = %err, "bundle prefetch failed");
    }
}

pub async fn apply_bundle_updates_for_launch(
    state: &LauncherState,
    cluster_id: i64,
    manual: bool,
) -> BundleLaunchApply {
    let mut outcome = BundleLaunchApply::default();
    for attempt in 1..=2 {
        let deadline = (!manual).then(|| Instant::now() + BUNDLE_APPLY_BUDGET);
        outcome.failures = match crate::apply_bundle_updates(
            cluster_id,
            state.bundles.as_ref(),
            &state.services.content(),
            deadline,
        )
        .await
        {
            Ok(result) => {
                outcome.settled |= result.settled();
                outcome.changed |= !result.updates_applied.is_empty()
                    || !result.additions_applied.is_empty()
                    || !result.removals_applied.is_empty();
                outcome.applied_names.extend(
                    result
                        .updates_applied
                        .iter()
                        .map(|update| update.new_file.display_name()),
                );
                outcome.applied_names.extend(
                    result
                        .additions_applied
                        .iter()
                        .map(|addition| addition.new_file.display_name()),
                );
                outcome.applied_names.extend(
                    result
                        .removals_applied
                        .iter()
                        .filter_map(|removal| removal.display_name.clone()),
                );

                if !result.stopped_early {
                    result.failures().cloned().collect()
                } else if attempt == 1 {
                    outcome.incomplete = true;
                    outcome.timed_out = result.timed_out;
                    tracing::warn!(
                        cluster_id,
                        failed = result.downloads_failed.len(),
                        "bundle updates could not be downloaded in full; launching on the current content, they go at the next launch"
                    );
                    Vec::new()
                } else {
                    result.downloads_failed
                }
            }
            Err(err) if attempt == 1 => {
                tracing::warn!(
                    cluster_id,
                    error = %err,
                    "bundle update failed, launching anyway"
                );
                outcome.gave_up = true;
                return outcome;
            }
            Err(err) => vec![format!("{err:#}")],
        };

        if outcome.failures.is_empty() {
            break;
        }
        tracing::warn!(
            cluster_id,
            attempt,
            failed = outcome.failures.len(),
            "bundle updates failed before launch"
        );
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_common::domain::ProviderId;

    fn update(hash: &str) -> BrowserPackageUpdate {
        BrowserPackageUpdate {
            cluster_id: 1,
            hash: hash.into(),
            provider: ProviderId::Modrinth,
            project_id: "sodium".into(),
            installed_version_id: "v1".into(),
            installed_version_name: "1.0".into(),
            latest_version_id: "v2".into(),
            latest_version_name: "2.0".into(),
            display_name: "Sodium".into(),
            skipped: false,
        }
    }

    #[test]
    fn skip_mode_launches_without_asking_or_installing() {
        assert_eq!(
            plan_launch_updates(PackageUpdateMode::Skip, vec![update("a")]),
            LaunchUpdatePlan::Nothing,
        );
    }

    #[test]
    fn automatic_mode_installs_without_asking() {
        assert_eq!(
            plan_launch_updates(PackageUpdateMode::Automatic, vec![update("a")]),
            LaunchUpdatePlan::Apply(vec![update("a")]),
        );
    }

    #[test]
    fn prompt_mode_is_the_default_and_asks() {
        assert_eq!(
            plan_launch_updates(PackageUpdateMode::default(), vec![update("a")]),
            LaunchUpdatePlan::Prompt(vec![update("a")]),
        );
    }

    #[test]
    fn nothing_pending_never_opens_a_modal() {
        for mode in PackageUpdateMode::ALL.iter().copied() {
            assert_eq!(
                plan_launch_updates(mode, Vec::new()),
                LaunchUpdatePlan::Nothing,
                "{mode:?} must not hold a launch up over an empty list",
            );
        }
    }
}

#[cfg(test)]
mod bundle_check_tests {
    use super::*;

    #[test]
    fn a_cluster_that_was_never_checked_is_due() {
        assert!(BundleCheckLog::default().due(1, Instant::now()));
    }

    #[test]
    fn a_relaunch_inside_the_window_reuses_the_last_check() {
        let mut log = BundleCheckLog::default();
        let now = Instant::now();
        log.record(1, now);

        assert!(!log.due(1, now));
        assert!(!log.due(1, now + BUNDLE_CHECK_INTERVAL / 2));
    }

    #[test]
    fn the_window_reopens_once_the_interval_has_passed() {
        let mut log = BundleCheckLog::default();
        let now = Instant::now();
        log.record(1, now);

        assert!(log.due(1, now + BUNDLE_CHECK_INTERVAL));
        assert!(log.due(1, now + BUNDLE_CHECK_INTERVAL * 2));
    }

    #[test]
    fn clusters_are_throttled_independently() {
        let mut log = BundleCheckLog::default();
        let now = Instant::now();
        log.record(1, now);

        assert!(!log.due(1, now));
        assert!(log.due(2, now));
    }

    #[test]
    fn a_recorded_check_is_seen_process_wide() {
        record_bundle_check(-7);
        assert!(!bundle_check_due(-7));
    }
}
