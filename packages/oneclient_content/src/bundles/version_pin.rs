use std::collections::BTreeSet;

use oneclient_common::domain::{GameLoader, ProviderId};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::cluster_bisect as bisect_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;
use oneclient_db::models::{
    ArtifactRow, BundleTrackedArtifactRow, ClusterBundleOverrideRow, OverrideType, SeenStatus,
};
use oneclient_events::GroupedProgressChild;

use crate::bundles::install::{detach_artifact, resolve_bundle_version};
use crate::bundles::manager::BundlesManager;
use crate::bundles::types::{BundleArchive, BundleFile, BundleFileKind};
use crate::ctx::ContentCtx;
use crate::error::{ContentError, ContentResult};
use crate::packages::store::PackageStore;
use crate::packages::types::{ProjectDetail, VersionDetail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinTarget {
    pub package_id: String,
    pub owners: Vec<String>,
    pub replaced: Vec<String>,
}

pub fn pin_target(
    tracked: &[BundleTrackedArtifactRow],
    overrides: &[ClusterBundleOverrideRow],
    current_hash: &str,
    project_id: &str,
    row_bundle: Option<&str>,
) -> Option<PinTarget> {
    let package_id = tracked
        .iter()
        .find(|row| row.hash == current_hash)
        .and_then(|row| row.package_id.clone())
        .unwrap_or_else(|| project_id.to_string());

    let copies: Vec<&BundleTrackedArtifactRow> = tracked
        .iter()
        .filter(|row| row.package_id.as_deref() == Some(package_id.as_str()))
        .collect();
    let mut owners: BTreeSet<String> = copies
        .iter()
        .filter_map(|row| row.bundle_name.clone())
        .collect();
    owners.extend(
        overrides
            .iter()
            .filter(|row| row.package_id == package_id)
            .filter(|row| {
                matches!(
                    OverrideType::parse(&row.override_type),
                    Some(OverrideType::Pinned | OverrideType::Enabled)
                )
            })
            .map(|row| row.bundle_name.clone()),
    );
    if owners.is_empty() {
        owners.extend(
            row_bundle
                .filter(|bundle| {
                    !overrides.iter().any(|row| {
                        row.bundle_name == *bundle
                            && row.package_id == package_id
                            && OverrideType::parse(&row.override_type)
                                == Some(OverrideType::Removed)
                    })
                })
                .map(str::to_string),
        );
    }
    owners.retain(|owner| !crate::modpacks::is_imported_bundle(owner));
    if owners.is_empty() {
        return None;
    }

    let mut replaced: Vec<String> = copies.iter().map(|row| row.hash.clone()).collect();
    if !replaced.iter().any(|hash| hash == current_hash) {
        replaced.push(current_hash.to_string());
    }

    Some(PinTarget {
        package_id,
        owners: owners.into_iter().collect(),
        replaced,
    })
}

pub fn same_game_file(a: &str, b: &str) -> bool {
    let normalize = |name: &str| name.replace('\\', "/").to_lowercase();
    normalize(a) == normalize(b)
}

pub fn pinned_packages(overrides: &[ClusterBundleOverrideRow]) -> BTreeSet<String> {
    overrides
        .iter()
        .filter(|row| OverrideType::parse(&row.override_type) == Some(OverrideType::Pinned))
        .map(|row| row.package_id.clone())
        .collect()
}

pub async fn bundle_pin_target(
    cluster_id: i64,
    current_hash: &str,
    project_id: &str,
    row_bundle: Option<&str>,
    ctx: &ContentCtx,
) -> ContentResult<Option<PinTarget>> {
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    Ok(pin_target(
        &tracked,
        &overrides,
        current_hash,
        project_id,
        row_bundle,
    ))
}

#[tracing::instrument(level = "debug", skip(child, ctx))]
pub async fn switch_bundle_package_version(
    cluster_id: i64,
    current_hash: &str,
    provider: ProviderId,
    project_id: &str,
    version_id: &str,
    row_bundle: Option<&str>,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    let _mutation = crate::packages::package_mutation_guard().await;
    if bisect_dao::is_active(&ctx.db, cluster_id).await? {
        return Err(ContentError::InvalidData {
            reason: "finish the problem mod search before switching versions".to_string(),
        });
    }

    let (project, version) = unflagged_version(provider, project_id, version_id, ctx).await?;
    let artifact =
        PackageStore::download_and_cache(provider, &project, &version, false, child, ctx).await?;
    crate::packages::updates::install_new_dependencies(
        provider, cluster_id, &project, &version, ctx,
    )
    .await;

    pin_bundle_package(
        cluster_id,
        current_hash,
        provider,
        project_id,
        row_bundle,
        &artifact,
        ctx,
    )
    .await
}

pub async fn unflagged_version(
    provider: ProviderId,
    project_id: &str,
    version_id: &str,
    ctx: &ContentCtx,
) -> ContentResult<(ProjectDetail, VersionDetail)> {
    let source = ctx.providers.get(provider)?;
    let project = source.get_project(project_id, ctx).await?;
    let version = source.get_version(project_id, version_id, ctx).await?;
    if crate::packages::load_bad_mods(ctx)
        .await
        .check(&project, &version)
        .is_some()
    {
        return Err(ContentError::InvalidData {
            reason: format!(
                "{} {} is flagged as unsafe and can't be installed",
                project.name, version.version_number
            ),
        });
    }
    Ok((project, version))
}

pub async fn pin_bundle_package(
    cluster_id: i64,
    current_hash: &str,
    provider: ProviderId,
    project_id: &str,
    row_bundle: Option<&str>,
    artifact: &ArtifactRow,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let Some(target) = pin_target(&tracked, &overrides, current_hash, project_id, row_bundle)
    else {
        return Err(ContentError::InvalidData {
            reason: format!("{project_id} is not provided by a bundle or modpack"),
        });
    };

    let was_enabled = swap_project_links(
        cluster_id,
        provider,
        project_id,
        &target.replaced,
        Some(current_hash),
        artifact,
        ctx,
    )
    .await?;

    let pins: Vec<(String, String, OverrideType)> = target
        .owners
        .iter()
        .map(|owner| {
            (
                owner.clone(),
                target.package_id.clone(),
                OverrideType::Pinned,
            )
        })
        .collect();
    bundle_dao::save_overrides(&ctx.db, cluster_id, &pins).await?;

    apply_enabled(cluster_id, artifact, was_enabled, ctx).await?;
    artifact_dao::set_seen_status(&ctx.db, cluster_id, &artifact.hash, SeenStatus::Updated).await?;

    Ok(artifact.hash.clone())
}

async fn swap_project_links(
    cluster_id: i64,
    provider: ProviderId,
    project_id: &str,
    also_replace: &[String],
    current_hash: Option<&str>,
    artifact: &ArtifactRow,
    ctx: &ContentCtx,
) -> ContentResult<bool> {
    if bisect_dao::is_active(&ctx.db, cluster_id).await? {
        return Err(ContentError::InvalidData {
            reason: "finish the problem mod search before switching versions".to_string(),
        });
    }
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let mut old_links = artifact_dao::list_cluster_artifacts_for_project(
        &ctx.db,
        cluster_id,
        provider as i64,
        project_id,
        &artifact.hash,
    )
    .await?;
    for hash in also_replace {
        if *hash == artifact.hash || old_links.iter().any(|link| link.hash == *hash) {
            continue;
        }
        if let Some(link) = artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, hash).await? {
            old_links.push(link);
        }
    }
    let was_enabled = match current_hash.and_then(|hash| old_links.iter().find(|l| l.hash == hash))
    {
        Some(link) => link.enabled != 0,
        None if old_links.is_empty() => {
            artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, &artifact.hash)
                .await?
                .is_none_or(|link| link.enabled != 0)
        }
        None => old_links.iter().any(|link| link.enabled != 0),
    };

    let (colliding, rest): (Vec<_>, Vec<_>) = old_links
        .into_iter()
        .partition(|link| same_game_file(&link.cluster_file_name, &artifact.file_name));
    for link in &colliding {
        detach_artifact(cluster_id, &link.hash, ctx).await?;
    }
    PackageStore::link_artifact(artifact, &cluster, None, ctx).await?;
    for link in &rest {
        detach_artifact(cluster_id, &link.hash, ctx).await?;
    }
    Ok(was_enabled)
}

async fn apply_enabled(
    cluster_id: i64,
    artifact: &ArtifactRow,
    enabled: bool,
    ctx: &ContentCtx,
) -> ContentResult<()> {
    PackageStore::set_artifact_enabled_to(cluster_id, &artifact.hash, enabled, ctx).await?;
    Ok(())
}

pub fn pinned_owners(overrides: &[ClusterBundleOverrideRow], package_id: &str) -> Vec<String> {
    let owners: BTreeSet<String> = overrides
        .iter()
        .filter(|row| row.package_id == package_id)
        .filter(|row| OverrideType::parse(&row.override_type) == Some(OverrideType::Pinned))
        .map(|row| row.bundle_name.clone())
        .collect();
    owners.into_iter().collect()
}

pub fn release_owners(
    tracked: &[BundleTrackedArtifactRow],
    overrides: &[ClusterBundleOverrideRow],
    package_id: &str,
) -> Vec<String> {
    let pinned = pinned_owners(overrides, package_id);
    if !pinned.is_empty() {
        return pinned;
    }
    let owners: BTreeSet<String> = tracked
        .iter()
        .filter(|row| row.package_id.as_deref() == Some(package_id))
        .filter_map(|row| row.bundle_name.clone())
        .filter(|owner| !crate::modpacks::is_imported_bundle(owner))
        .collect();
    owners.into_iter().collect()
}

pub fn shipped_file<'a>(
    archives: &'a [BundleArchive],
    owners: &[String],
    package_id: &str,
) -> Option<(&'a str, &'a BundleFile)> {
    archives
        .iter()
        .filter(|archive| owners.contains(&archive.manifest.name))
        .find_map(|archive| {
            archive
                .manifest
                .files
                .iter()
                .find(|file| {
                    file.kind.package_id() == package_id
                        && matches!(file.kind, BundleFileKind::Managed { .. })
                })
                .map(|file| (archive.manifest.name.as_str(), file))
        })
}

#[tracing::instrument(level = "debug", skip(bundles, child, ctx))]
pub async fn release_bundle_package_pin(
    cluster_id: i64,
    package_id: &str,
    bundles: &BundlesManager,
    child: Option<&GroupedProgressChild>,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    let _mutation = crate::packages::package_mutation_guard().await;
    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let loader = GameLoader::from_repr(cluster.mc_loader as u8).ok_or_else(|| {
        ContentError::InvalidData {
            reason: format!("unknown loader {}", cluster.mc_loader),
        }
    })?;
    let archives = bundles
        .archives_for(ctx, &cluster.mc_version, loader)
        .await?;
    let tracked = bundle_dao::list_bundle_tracked(&ctx.db, cluster_id).await?;
    let overrides = bundle_dao::list_overrides(&ctx.db, cluster_id).await?;
    let owners = release_owners(&tracked, &overrides, package_id);
    let Some((bundle_name, file)) = shipped_file(&archives, &owners, package_id) else {
        return Err(ContentError::InvalidData {
            reason: format!("no bundle ships {package_id} for this instance any more"),
        });
    };
    let BundleFileKind::Managed {
        provider,
        project_id,
        version_id,
        sha1,
    } = &file.kind
    else {
        return Err(ContentError::InvalidData {
            reason: format!("{} is not a managed bundle file", file.display_name()),
        });
    };

    if pinned_owners(&overrides, package_id).is_empty()
        && artifact_dao::get_cluster_artifact(&ctx.db, cluster_id, sha1)
            .await?
            .is_some()
        && artifact_dao::list_cluster_artifacts_for_project(
            &ctx.db,
            cluster_id,
            *provider as i64,
            project_id,
            sha1,
        )
        .await?
        .is_empty()
    {
        return Ok(sha1.clone());
    }

    let version = resolve_bundle_version(*provider, project_id, version_id, sha1, ctx).await?;
    let project =
        crate::packages::cached_project_detail(ctx, *provider, project_id, file.content_type())
            .await;
    let artifact =
        PackageStore::download_and_cache(*provider, &project, &version, false, child, ctx).await?;

    hand_back_to_bundle(cluster_id, bundle_name, file, &owners, &artifact, ctx).await
}

pub async fn hand_back_to_bundle(
    cluster_id: i64,
    bundle_name: &str,
    file: &BundleFile,
    owners: &[String],
    artifact: &ArtifactRow,
    ctx: &ContentCtx,
) -> ContentResult<String> {
    let BundleFileKind::Managed {
        provider,
        project_id,
        ..
    } = &file.kind
    else {
        return Err(ContentError::InvalidData {
            reason: format!("{} is not a managed bundle file", file.display_name()),
        });
    };

    let was_enabled =
        swap_project_links(cluster_id, *provider, project_id, &[], None, artifact, ctx).await?;
    bundle_dao::track_bundle_artifact(
        &ctx.db,
        cluster_id,
        &artifact.hash,
        bundle_name,
        &file.kind.bundle_version_id(),
        &file.kind.package_id(),
    )
    .await?;

    let package_id = file.kind.package_id();
    for owner in owners {
        let kept = if !was_enabled {
            Some(OverrideType::Disabled)
        } else if file.enabled {
            None
        } else {
            Some(OverrideType::Enabled)
        };
        match kept {
            Some(kind) => {
                bundle_dao::save_override(&ctx.db, cluster_id, owner, &package_id, kind).await?
            }
            None => bundle_dao::remove_override(&ctx.db, cluster_id, owner, &package_id).await?,
        }
    }

    apply_enabled(cluster_id, artifact, was_enabled, ctx).await?;
    artifact_dao::set_seen_status(&ctx.db, cluster_id, &artifact.hash, SeenStatus::Updated).await?;
    Ok(artifact.hash.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracked(hash: &str, bundle: &str, package: &str) -> BundleTrackedArtifactRow {
        BundleTrackedArtifactRow {
            cluster_id: 1,
            hash: hash.to_string(),
            cluster_file_name: format!("{package}.jar"),
            enabled: 1,
            bundle_name: Some(bundle.to_string()),
            bundle_version_id: Some("v1".to_string()),
            package_id: Some(package.to_string()),
            installed_at: None,
        }
    }

    fn row(bundle: &str, package: &str, ty: OverrideType) -> ClusterBundleOverrideRow {
        ClusterBundleOverrideRow {
            id: 0,
            cluster_id: 1,
            bundle_name: bundle.to_string(),
            package_id: package.to_string(),
            override_type: ty.as_str().to_string(),
        }
    }

    #[test]
    fn pins_every_bundle_that_ships_the_package() {
        let rows = vec![
            tracked("aaa", "Bundle A", "sodium"),
            tracked("bbb", "Bundle B", "sodium"),
            tracked("ccc", "Bundle A", "lithium"),
        ];
        let target = pin_target(&rows, &[], "aaa", "sodium", None).unwrap();
        assert_eq!(target.package_id, "sodium");
        assert_eq!(target.owners, vec!["Bundle A", "Bundle B"]);
        assert_eq!(target.replaced, vec!["aaa", "bbb"]);
    }

    #[test]
    fn only_replaces_copies_of_the_switched_package() {
        let rows = vec![
            tracked("aaa", "Bundle A", "sodium"),
            tracked("ccc", "Bundle A", "lithium"),
        ];
        let target = pin_target(&rows, &[], "aaa", "sodium", None).unwrap();
        assert!(!target.replaced.contains(&"ccc".to_string()));
    }

    #[test]
    fn an_opt_in_is_turned_into_a_pin() {
        let rows = vec![tracked("aaa", "Bundle A", "sodium")];
        let overrides = vec![
            row("Bundle C", "sodium", OverrideType::Enabled),
            row("Bundle D", "sodium", OverrideType::Disabled),
        ];
        let target = pin_target(&rows, &overrides, "aaa", "sodium", None).unwrap();
        assert_eq!(target.owners, vec!["Bundle A", "Bundle C"]);
    }

    #[test]
    fn an_already_pinned_copy_can_be_switched_again() {
        let overrides = vec![row("Bundle A", "sodium", OverrideType::Pinned)];
        let target = pin_target(&[], &overrides, "user-copy", "sodium", None).unwrap();
        assert_eq!(target.owners, vec!["Bundle A"]);
        assert_eq!(target.replaced, vec!["user-copy"]);
    }

    #[test]
    fn a_mod_the_user_added_is_not_a_pin_target() {
        let rows = vec![tracked("aaa", "Bundle A", "lithium")];
        assert_eq!(pin_target(&rows, &[], "user-copy", "sodium", None), None);
    }

    #[test]
    fn a_tracked_package_id_wins_over_the_project_id() {
        let rows = vec![tracked("aaa", "Bundle A", "394468")];
        let target = pin_target(&rows, &[], "aaa", "other", None).unwrap();
        assert_eq!(target.package_id, "394468");
    }

    #[test]
    fn a_plain_copy_on_a_bundle_row_pins_to_that_bundle() {
        let target = pin_target(&[], &[], "user-copy", "sodium", Some("Bundle A")).unwrap();
        assert_eq!(target.owners, vec!["Bundle A"]);
        assert_eq!(target.replaced, vec!["user-copy"]);
    }

    #[test]
    fn a_modpack_mod_is_not_a_pin_target() {
        let rows = vec![tracked("aaa", "modpack:file:pack", "394468")];
        let overrides = vec![row("modpack:file:pack", "394468", OverrideType::Enabled)];
        assert_eq!(pin_target(&rows, &overrides, "aaa", "394468", None), None);
    }

    #[test]
    fn release_falls_back_to_tracking_bundles_without_a_pin() {
        let rows = vec![
            tracked("aaa", "Bundle A", "sodium"),
            tracked("bbb", "modpack:file:pack", "sodium"),
        ];
        assert_eq!(release_owners(&rows, &[], "sodium"), vec!["Bundle A"]);
        let overrides = vec![row("Bundle B", "sodium", OverrideType::Pinned)];
        assert_eq!(
            release_owners(&rows, &overrides, "sodium"),
            vec!["Bundle B"]
        );
    }

    #[test]
    fn file_names_match_like_windows_and_macos_do() {
        assert!(same_game_file("Sodium-0.6.jar", "sodium-0.6.jar"));
        assert!(same_game_file("mods\\sodium.jar", "mods/sodium.jar"));
        assert!(!same_game_file("sodium-0.6.jar", "sodium-0.5.jar"));
    }

    #[test]
    fn pinned_owners_lists_bundles_holding_a_pin() {
        let overrides = vec![
            row("Bundle B", "sodium", OverrideType::Pinned),
            row("Bundle A", "sodium", OverrideType::Pinned),
            row("Bundle C", "sodium", OverrideType::Enabled),
            row("Bundle A", "lithium", OverrideType::Pinned),
        ];
        assert_eq!(
            pinned_owners(&overrides, "sodium"),
            vec!["Bundle A", "Bundle B"]
        );
    }

    #[test]
    fn pinned_packages_lists_only_pins() {
        let overrides = vec![
            row("Bundle A", "sodium", OverrideType::Pinned),
            row("Bundle A", "lithium", OverrideType::Removed),
        ];
        assert_eq!(
            pinned_packages(&overrides).into_iter().collect::<Vec<_>>(),
            vec!["sodium"]
        );
    }
}
