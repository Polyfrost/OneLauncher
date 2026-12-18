use std::collections::HashSet;

use oneclient_core::LauncherState;
use oneclient_events::Level;

use crate::components::IconType;
use crate::i18n::{t, tf};
use crate::notifications::{
    ClusterUpdateItem, ClusterUpdateSummary, NotificationAction, NotificationActionKind,
    NotificationSpec, OptionalModsGroup, PackageUpdateGroup,
};

/// Falls back to a placeholder a missing row must not lose the whole message
pub async fn cluster_display_name(
    cluster_id: i64,
    services: &oneclient_core::LauncherServices,
) -> String {
    oneclient_core::clusters::ClusterManager::new(services.db.clone())
        .get(cluster_id)
        .await
        .map(|cluster| crate::utils::instance_display_name(&cluster))
        .unwrap_or_else(|_| t("oneclient.install.cluster_fallback").to_string())
}

pub async fn package_update_group(
    cluster_id: i64,
    updates: &[oneclient_core::BrowserPackageUpdate],
    services: &oneclient_core::LauncherServices,
) -> Option<PackageUpdateGroup> {
    if updates.is_empty() {
        return None;
    }

    Some(PackageUpdateGroup {
        cluster_id,
        cluster_name: cluster_display_name(cluster_id, services).await,
        packages: updates.to_vec(),
    })
}

pub fn item_from_bundle_file(file: &oneclient_core::BundleFile) -> ClusterUpdateItem {
    match &file.kind {
        oneclient_core::BundleFileKind::Managed {
            provider,
            project_id,
            ..
        } => ClusterUpdateItem {
            provider: *provider,
            github_hosted: false,
            project_id: Some(project_id.clone()),
            fallback: file.display_name(),
            offer: None,
            status: None,
        },
        oneclient_core::BundleFileKind::External { .. } => ClusterUpdateItem {
            provider: oneclient_content::packages::ProviderId::Local,
            github_hosted: file.is_github_hosted(),
            project_id: Some(file.kind.metadata_id()),
            fallback: file.display_name(),
            offer: None,
            status: None,
        },
    }
}

fn item_from_optional(package: &oneclient_core::BundleOptionalPackage) -> ClusterUpdateItem {
    ClusterUpdateItem {
        offer: Some((package.bundle_name.clone(), package.package_id.clone())),
        ..item_from_bundle_file(&package.file)
    }
}

async fn cluster_update_summary(
    cluster_id: i64,
    result: &oneclient_core::ApplyBundleUpdatesResult,
    services: &oneclient_core::LauncherServices,
) -> Option<ClusterUpdateSummary> {
    let updated: Vec<ClusterUpdateItem> = result
        .updates_applied
        .iter()
        .map(|u| item_from_bundle_file(&u.new_file))
        .collect();
    let added: Vec<ClusterUpdateItem> = result
        .additions_applied
        .iter()
        .map(|a| item_from_bundle_file(&a.new_file))
        .collect();
    let removed: Vec<ClusterUpdateItem> = result
        .removals_applied
        .iter()
        .map(|r| ClusterUpdateItem {
            provider: r
                .provider
                .unwrap_or(oneclient_content::packages::ProviderId::Local),
            github_hosted: false,
            project_id: r.project_id.clone(),
            fallback: r
                .display_name
                .clone()
                .unwrap_or_else(|| r.package_id.clone()),
            offer: None,
            status: None,
        })
        .collect();
    let optional: Vec<ClusterUpdateItem> = result
        .optional_available
        .iter()
        .map(item_from_optional)
        .collect();

    if updated.is_empty() && added.is_empty() && removed.is_empty() && optional.is_empty() {
        return None;
    }

    let cluster_name =
        oneclient_content::packages::PackageStore::get_cluster(cluster_id, &services.content())
            .await
            .map(|c| c.name)
            .unwrap_or_else(|_| t("oneclient.install.cluster_fallback").to_string());

    Some(ClusterUpdateSummary {
        cluster_id,
        cluster_name,
        updated,
        added,
        removed,
        optional,
    })
}

pub async fn cluster_update_notification(
    cluster_id: i64,
    result: &oneclient_core::ApplyBundleUpdatesResult,
    services: &oneclient_core::LauncherServices,
) -> Option<NotificationSpec> {
    let summary = cluster_update_summary(cluster_id, result, services).await?;
    let total = summary.total();
    // A bundle can offer an opt-in mod without changing anything else
    // "0 packages changed" would be both wrong and alarming
    let (title, body) = if total == 0 {
        let offers = summary.optional.len();
        (
            t("oneclient.install.optional_available.title"),
            if offers == 1 {
                tf(
                    "oneclient.install.optional_available.body.one",
                    &[&offers, &summary.cluster_name],
                )
            } else {
                tf(
                    "oneclient.install.optional_available.body.other",
                    &[&offers, &summary.cluster_name],
                )
            },
        )
    } else {
        (
            t("oneclient.install.cluster_updated.title"),
            if total == 1 {
                tf(
                    "oneclient.install.cluster_updated.body.one",
                    &[&total, &summary.cluster_name],
                )
            } else {
                tf(
                    "oneclient.install.cluster_updated.body.other",
                    &[&total, &summary.cluster_name],
                )
            },
        )
    };

    Some(NotificationSpec {
        title: title.to_string(),
        body,
        level: Level::Info,
        icon: Some(IconType::DownloadCloud02),
        progress: None,
        actions: vec![NotificationAction {
            label: t("oneclient.install.view_changes").to_string(),
            kind: NotificationActionKind::OpenClusterUpdate(vec![summary]),
        }],
        toast_only: false,
    })
}

pub async fn pending_optional_group(
    cluster_id: i64,
    pending: &[oneclient_core::PendingOptionalMod],
    services: &oneclient_core::LauncherServices,
) -> Option<OptionalModsGroup> {
    if pending.is_empty() {
        return None;
    }

    let mods: Vec<ClusterUpdateItem> = pending
        .iter()
        .map(|entry| ClusterUpdateItem {
            offer: Some((entry.bundle_name.clone(), entry.package_id.clone())),
            status: Some(entry.status),
            ..item_from_bundle_file(&entry.file)
        })
        .collect();

    Some(OptionalModsGroup {
        cluster_id,
        cluster_name: cluster_display_name(cluster_id, services).await,
        mods,
    })
}


#[derive(Debug, Default)]
pub struct UndoReport {
    pub target: String,
    pub target_removed: bool,
    /// Names, in the order they were taken out
    pub removed: Vec<String>,
    /// Dependencies something else now needs or that changed since the install
    pub kept: Vec<String>,
    pub error: Option<String>,
}

/// Keep a target and its dependencies together if the target is no longer safe to remove.
pub async fn undo_install(state: &LauncherState, undo: &InstallUndo) -> UndoReport {
    let content = state.services.content();
    let mut report = UndoReport {
        target: undo.target_name().to_string(),
        ..UndoReport::default()
    };
    let result = remove_install_group(undo, &content, &mut report).await;
    if let Err(err) = &result {
        tracing::warn!(cluster_id = undo.cluster_id, %err, "failed to undo a package install");
    }
    if !report.target_removed
        && let Some(target) = undo.packages.first()
    {
        let link = oneclient_db::dao::artifact::matches_manual_artifact_link(
            &content.db,
            undo.cluster_id,
            &target.hash,
            &target.added_at,
        )
        .await
        .map_err(Into::into);
        report.error = undo_failure_message(result, link);
    }
    report
}

fn undo_failure_message(result: anyhow::Result<()>, link: anyhow::Result<bool>) -> Option<String> {
    use oneclient_content::{ContentError, packages::PackageError};
    if matches!(link, Ok(false))
        || matches!(
            result.as_ref().err().and_then(|err| err.downcast_ref()),
            Some(ContentError::Package(PackageError::ClusterNotFound(_)))
        )
    {
        return None;
    }
    Some(result.err().or_else(|| link.err()).map_or_else(
        || t("oneclient.actions.undo.link_kept").to_string(),
        |err| err.to_string(),
    ))
}

async fn remove_install_group(
    undo: &InstallUndo,
    content: &oneclient_content::ContentCtx,
    report: &mut UndoReport,
) -> anyhow::Result<()> {
    use oneclient_content::{bundles, packages};
    use oneclient_db::dao::artifact as artifacts;

    let Some(target) = undo.packages.first() else {
        return Ok(());
    };
    let cluster_id = undo.cluster_id;
    if !bundles::can_undo_artifact(cluster_id, &target.hash, &target.added_at, content).await? {
        return Ok(());
    }

    // Don't undo a dependency between resolution and linking in this instance.
    let _instance = oneclient_content::packages::instance_package_guard(cluster_id).await;
    // Provider requests can be slow. Backfill before taking the global guard, then
    // verify that every currently linked remote package can be checked.
    packages::ensure_cluster_dependencies(cluster_id, content).await?;
    let _exclusive = packages::exclusive_package_mutation_guard().await;

    let mut candidates = HashSet::new();
    for package in &undo.packages {
        if bundles::can_undo_artifact(cluster_id, &package.hash, &package.added_at, content).await?
        {
            candidates.insert(package.hash.as_str());
        }
    }
    if !candidates.contains(target.hash.as_str()) {
        return Ok(());
    }
    let undoable = candidates.clone();

    let missing = artifacts::list_releases_missing_dependencies(&content.db, cluster_id).await?;
    if missing
        .iter()
        .any(|release| release.provider != packages::ProviderId::Local as i64)
    {
        anyhow::bail!(t("oneclient.actions.undo.dependencies_unverified"));
    }

    let mut blocked =
        packages::dependents::removal_blockers(cluster_id, &candidates, content).await?;
    let candidate_mods: HashSet<_> = undo
        .packages
        .iter()
        .filter(|package| {
            package.content_type == packages::ContentType::Mod
                && candidates.contains(package.hash.as_str())
                && !blocked.contains_key(&package.hash)
        })
        .map(|package| package.hash.as_str())
        .collect();
    if !candidate_mods.is_empty()
        && packages::store::undo::local_mods_may_need(cluster_id, &candidate_mods, content).await?
    {
        if candidate_mods.contains(target.hash.as_str()) {
            anyhow::bail!(t("oneclient.actions.undo.local_dependencies_unverified"));
        }
        candidates.retain(|hash| !candidate_mods.contains(hash));
        blocked = packages::dependents::removal_blockers(cluster_id, &candidates, content).await?;
    }

    if let Some(dependents) = blocked.get(&target.hash) {
        let names = dependents
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        anyhow::bail!(tf(
            "oneclient.actions.undo.required",
            &[&target.name, &names]
        ));
    }

    let (remove, keep): (Vec<_>, Vec<_>) = undo.packages.iter().partition(|package| {
        candidates.contains(package.hash.as_str()) && !blocked.contains_key(&package.hash)
    });
    let links: Vec<_> = remove
        .iter()
        .map(|p| (p.hash.as_str(), p.added_at.as_str()))
        .collect();
    if bundles::detach_undo_artifacts(cluster_id, &links, content).await? {
        report.target_removed = true;
        report.removed = remove
            .into_iter()
            .map(|package| package.name.clone())
            .collect();
        report.kept = keep
            .into_iter()
            .filter(|package| undoable.contains(package.hash.as_str()))
            .map(|package| package.name.clone())
            .collect();
    }
    Ok(())
}

fn installed_label(name: &str, version_number: &str) -> String {
    let version = version_number.trim();
    if version.is_empty() {
        name.to_string()
    } else if version.to_lowercase().contains(&name.to_lowercase()) {
        version.to_string()
    } else {
        format!("{name} {version}")
    }
}

pub use oneclient_core::install::{
    IncompatibleMode, InstallBlocked, InstallText, InstallUndo, PackageInstall,
    install_package_with,
};

pub const TEXT: InstallText = InstallText {
    installing: |name| tf("oneclient.install.installing", &[&name]),
    required_by: |dependency, project| {
        tf("oneclient.install.required_by", &[&dependency, &project])
    },
    datapack_target: |name, world| tf("oneclient.install.datapack.target", &[&name, &world]),
    datapack_no_file: || t("oneclient.install.datapack.no_file").to_string(),
    datapack_not_zip: || t("oneclient.install.datapack.not_zip").to_string(),
    datapack_incompatible: |name| tf("oneclient.components.incompatible_install.body", &[&name]),
    installed_label,
    added: |name| tf("oneclient.install.added", &[&name]),
    added_with_dependencies: |name, count| {
        if count == 1 {
            tf(
                "oneclient.install.added_with_dependencies.one",
                &[&name, &count],
            )
        } else {
            tf(
                "oneclient.install.added_with_dependencies.other",
                &[&name, &count],
            )
        }
    },
    could_not_add: |missing| tf("oneclient.install.could_not_add", &[&missing]),
    live_deferred: || t("oneclient.install.live_deferred").to_string(),
    resetting: || t("oneclient.mutations.blocked.reset_before_content").to_string(),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_retries_a_missing_jar_when_the_exact_install_link_still_exists() {
        use oneclient_content::{ContentError, packages::PackageError};
        use std::io::{Error, ErrorKind};

        for error in [
            ContentError::from(PackageError::ArtifactMissing("hash".into())),
            ContentError::from(polyio::IOError::PathIOError {
                source: Error::from(ErrorKind::NotFound),
                path: "unrelated.jar".into(),
            }),
            ContentError::from(Error::from(ErrorKind::PermissionDenied)),
        ] {
            assert!(undo_failure_message(Err(error.into()), Ok(true)).is_some());
        }
        let error = ContentError::from(Error::from(ErrorKind::NotFound));
        assert!(undo_failure_message(Err(error.into()), Ok(false)).is_none());
        let error = ContentError::from(PackageError::ClusterNotFound(1));
        assert!(undo_failure_message(Err(error.into()), Ok(true)).is_none());
        assert!(undo_failure_message(Ok(()), Ok(true)).is_some());
        assert!(
            undo_failure_message(Ok(()), Err(anyhow::anyhow!("database unavailable"))).is_some()
        );
        assert!(undo_failure_message(Ok(()), Ok(false)).is_none());
    }

    #[test]
    fn the_install_notice_names_the_resolved_version() {
        assert_eq!(installed_label("Sodium", "0.6.0"), "Sodium 0.6.0");
        assert_eq!(installed_label("Sodium", "sodium-0.6.0"), "sodium-0.6.0");
        assert_eq!(installed_label("Sodium", " "), "Sodium");
    }
    #[tokio::test]
    async fn undo_waits_for_in_flight_package_mutations() {
        let install = oneclient_content::packages::package_mutation_guard().await;
        let mut undo =
            std::pin::pin!(oneclient_content::packages::exclusive_package_mutation_guard());
        assert!(futures_util::poll!(&mut undo).is_pending());

        drop(install);
        let _undo = undo.await;
    }

}
