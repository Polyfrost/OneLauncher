use std::collections::HashSet;
use std::sync::Arc;

use oneclient_cluster::Cluster;
use oneclient_content::bundles::{BundleArchive, BundleFile};
use oneclient_db::models::OverrideType;
use oneclient_events::GroupedProgressSession;

use crate::state::LauncherState;

pub const UNCREATED_CLUSTER: i64 = 0;

pub async fn set_up_bundles(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    selected: Option<&HashSet<String>>,
    session: &GroupedProgressSession,
) -> Option<String> {
    let content = state.services.content();

    if let Some(selected) = selected {
        let archives = state
            .bundles
            .archives_for(&content, &cluster.mc_version, cluster.mc_loader)
            .await
            .unwrap_or_default();
        let (overrides, choices) = bundle_plan(UNCREATED_CLUSTER, &archives, selected);
        if let Err(err) = oneclient_content::bundles::set_bundle_package_overrides(
            cluster.id, &overrides, &content,
        )
        .await
        {
            tracing::warn!(cluster_id = cluster.id, error = %err, "failed to record the bundle choices for the new instance");
        }
        if let Err(err) =
            oneclient_content::bundles::set_bundle_choices(cluster.id, &choices, &content).await
        {
            tracing::warn!(cluster_id = cluster.id, error = %err, "failed to record the bundle choices for the new instance");
        }
    }

    let mut failure = None;
    if let Err(err) = oneclient_content::bundles::install_cluster_bundles(
        cluster.id,
        state.bundles.as_ref(),
        Some(session),
        &content,
        None,
    )
    .await
    {
        tracing::warn!(cluster_id = cluster.id, error = %err, "failed to install bundle content for the new instance");
        failure = Some(err.to_string());
    }
    if let Err(err) =
        super::apply_bundle_java_override(state, cluster.id, true, true, Some(session)).await
    {
        tracing::warn!(cluster_id = cluster.id, error = %err, "failed to apply the bundle java override for the new instance");
    }
    failure
}

pub fn pkg_key(cluster_id: i64, bundle_name: &str, package_id: &str) -> String {
    format!("{cluster_id}|{bundle_name}|{package_id}")
}

pub fn is_default_bundle(archive: &BundleArchive) -> bool {
    archive.manifest.enabled
}

pub fn is_default_file(file: &BundleFile) -> bool {
    file.enabled && !file.hidden
}

pub fn set_archive_selected(
    cluster_id: i64,
    archive: &BundleArchive,
    on: bool,
    selected: &mut HashSet<String>,
) {
    for file in archive.manifest.files.iter().filter(|f| is_default_file(f)) {
        let key = pkg_key(cluster_id, &archive.manifest.name, &file.kind.package_id());
        if on {
            selected.insert(key);
        } else {
            selected.remove(&key);
        }
    }
}

pub fn bundle_plan(
    cluster_id: i64,
    archives: &[BundleArchive],
    selected: &HashSet<String>,
) -> (Vec<(String, String, OverrideType)>, Vec<(String, bool)>) {
    let kept = kept_package_ids(cluster_id, archives, selected);
    let in_taken: HashSet<String> = archives
        .iter()
        .filter(|archive| bundle_taken(cluster_id, archive, selected))
        .flat_map(|archive| {
            archive
                .manifest
                .files
                .iter()
                .map(|file| file.kind.package_id())
        })
        .collect();
    let overrides = archives
        .iter()
        .flat_map(|archive| archive_overrides(cluster_id, archive, selected, &kept, &in_taken))
        .collect();
    let choices = archives
        .iter()
        .filter(|archive| !archive.manifest.enabled)
        .map(|archive| {
            let taken = bundle_taken(cluster_id, archive, selected);
            (archive.manifest.name.clone(), taken)
        })
        .collect();
    (overrides, choices)
}

/// True once anything visible in the bundle was taken including one opted-in extra that would otherwise lose its dependencies
pub fn bundle_taken(cluster_id: i64, archive: &BundleArchive, selected: &HashSet<String>) -> bool {
    archive.manifest.files.iter().any(|file| {
        !file.hidden
            && selected.contains(&pkg_key(
                cluster_id,
                &archive.manifest.name,
                &file.kind.package_id(),
            ))
    })
}

/// Bundles overlap deciding each archive alone recorded a removal for a package an accepted bundle was about to install
fn kept_package_ids(
    cluster_id: i64,
    archives: &[BundleArchive],
    selected: &HashSet<String>,
) -> HashSet<String> {
    let mut kept = HashSet::new();

    for archive in archives {
        let takes_hidden = bundle_taken(cluster_id, archive, selected);
        for file in &archive.manifest.files {
            let package_id = file.kind.package_id();
            let wanted = if file.hidden {
                takes_hidden
            } else {
                selected.contains(&pkg_key(cluster_id, &archive.manifest.name, &package_id))
            };
            if wanted {
                kept.insert(package_id);
            }
        }
    }

    kept
}

fn archive_overrides(
    cluster_id: i64,
    archive: &BundleArchive,
    selected: &HashSet<String>,
    kept_elsewhere: &HashSet<String>,
    in_taken: &HashSet<String>,
) -> Vec<(String, String, OverrideType)> {
    let bundle_name = &archive.manifest.name;
    let wants = |file: &BundleFile| {
        selected.contains(&pkg_key(cluster_id, bundle_name, &file.kind.package_id()))
    };

    // Hidden files follow the bundle kept if anything from it was taken dropped if not
    let takes_hidden = bundle_taken(cluster_id, archive, selected);

    let mut overrides = Vec::new();
    for file in &archive.manifest.files {
        let wanted = if file.hidden {
            takes_hidden
        } else {
            wants(file)
        };

        let override_type = match (wanted, file.enabled) {
            // Matches the manifest default nothing to record
            (true, true) | (false, false) => continue,
            // Opting into a mod the bundle ships turned off
            (true, false) => OverrideType::Enabled,
            // Only really declined if no bundle the user took ships the same package
            (false, true) => {
                if kept_elsewhere.contains(&file.kind.package_id()) {
                    continue;
                }
                if takes_hidden {
                    OverrideType::Disabled
                } else if in_taken.contains(&file.kind.package_id()) {
                    continue;
                } else {
                    OverrideType::Removed
                }
            }
        };

        overrides.push((bundle_name.clone(), file.kind.package_id(), override_type));
    }
    overrides
}
