use std::sync::Arc;

use oneclient_core::LauncherState;

use oneclient_content::packages::{
    ContentType, PackageStore, ProviderId, resolve_required, switch_off_outdated_copies,
};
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
    PackageStore::get_cluster(cluster_id, &services.content())
        .await
        .map(|cluster| cluster.name)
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

pub struct PackageInstall {
    pub session_id: Option<uuid::Uuid>,
    pub result: anyhow::Result<String>,
    pub dependencies: Vec<String>,
    pub missing_dependencies: Vec<String>,
    /// The game is open but could not take the package, so the toast must not
    /// claim it is there now
    pub live_deferred: bool,
}

pub struct FlaggedInstall {
    pub name: String,
    pub mc_version: String,
    pub explanation: Option<String>,
    pub alternatives: Vec<oneclient_content::packages::ResolvedAlternative>,
}

pub fn install_body(
    name: &str,
    dependencies: &[String],
    missing: &[String],
    live_deferred: bool,
) -> String {
    let mut body = match dependencies.len() {
        0 => tf("oneclient.install.added", &[&name]),
        1 => tf(
            "oneclient.install.added_with_dependencies.one",
            &[&name, &1],
        ),
        count => tf(
            "oneclient.install.added_with_dependencies.other",
            &[&name, &count],
        ),
    };

    if !missing.is_empty() {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.install.could_not_add",
            &[&missing.join(", ")],
        ));
    }

    if live_deferred {
        body.push(' ');
        body.push_str(t("oneclient.install.live_deferred"));
    }

    body
}

impl PackageInstall {
    fn failed(err: anyhow::Error) -> Self {
        Self {
            session_id: None,
            result: Err(err),
            dependencies: Vec::new(),
            missing_dependencies: Vec::new(),
            live_deferred: false,
        }
    }
}

async fn flagged_install(
    name: String,
    entry: &oneclient_content::packages::BadMod,
    cluster_id: i64,
    content: &oneclient_content::ContentCtx,
) -> FlaggedInstall {
    let resolve = async {
        match PackageStore::get_cluster(cluster_id, content).await {
            Ok(cluster) => {
                let alternatives =
                    oneclient_content::packages::resolve_alternatives(entry, &cluster, content)
                        .await;
                (cluster.mc_version, alternatives)
            }
            Err(err) => {
                tracing::warn!(%err, cluster_id, "cannot resolve alternatives without the cluster");
                (String::new(), Vec::new())
            }
        }
    };
    let ((mc_version, alternatives), explanation) = tokio::join!(
        resolve,
        oneclient_content::packages::fetch_explanation(entry, content),
    );
    FlaggedInstall {
        name,
        mc_version,
        explanation,
        alternatives,
    }
}

pub enum InstallBlocked {
    Flagged(FlaggedInstall),
    Incompatible { name: String },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IncompatibleMode {
    Refuse,
    Ask,
    Allow,
}

#[allow(clippy::too_many_arguments)]
pub async fn install_package(
    state: &Arc<LauncherState>,
    provider: oneclient_content::packages::ProviderId,
    project_id: &str,
    version_id: &str,
    cluster_id: i64,
    world: Option<String>,
    allow_flagged: bool,
    incompatible: IncompatibleMode,
) -> Result<PackageInstall, InstallBlocked> {
    let lookup = async {
        let provider_impl = state.services.packages.get(provider)?;
        let project = provider_impl
            .get_project(project_id, &state.services.content())
            .await?;
        let version = provider_impl
            .get_version(project_id, version_id, &state.services.content())
            .await?;
        anyhow::Ok((project, version))
    }
    .await;

    let (project, version) = match lookup {
        Ok(found) => found,
        Err(err) => return Ok(PackageInstall::failed(err)),
    };

    if let Some(world) = world {
        let project = oneclient_content::packages::types::ProjectDetail {
            content_type: oneclient_content::packages::ContentType::DataPack,
            ..project
        };
        return Ok(install_datapack(state, provider, &project, &version, cluster_id, world).await);
    }

    let content = state.services.content();
    let bad_mods = oneclient_content::packages::load_bad_mods(&content).await;
    let screened = !allow_flagged
        && !state
            .clusters
            .get(cluster_id)
            .await
            .is_ok_and(|cluster| cluster.user_created);

    if screened && let Some(entry) = bad_mods.check(&project, &version) {
        tracing::warn!(project = %project.name, version = %version.version_number, "refusing to install flagged mod");
        return Err(InstallBlocked::Flagged(
            flagged_install(project.name, entry, cluster_id, &content).await,
        ));
    }

    match incompatible {
        IncompatibleMode::Ask => {
            match PackageStore::check_compatible(&project, &version, cluster_id, &content).await {
                Ok(true) => {}
                Ok(false) => return Err(InstallBlocked::Incompatible { name: project.name }),
                Err(err) => return Ok(PackageInstall::failed(err.into())),
            }
        }
        IncompatibleMode::Refuse => {
            if let Err(err) =
                PackageStore::ensure_installable(&project, &version, cluster_id, &content).await
            {
                return Ok(PackageInstall::failed(err.into()));
            }
        }
        IncompatibleMode::Allow => {}
    }

    let session = oneclient_events::GroupedProgressSession::start(
        &state.services.events,
        tf("oneclient.install.installing", &[&project.name]),
    );
    let size = version.primary_file().map(|f| f.size).unwrap_or(0);
    session.expect(oneclient_events::TaskCategory::Packages, 1, size);
    let child = session.child(
        project.name.clone(),
        size,
        oneclient_events::TaskCategory::Packages,
    );

    let mut resolution = oneclient_content::packages::DependencyResolution::default();
    if oneclient_content::packages::resolves_dependencies(project.content_type) {
        // The jar's own version bounds are only known once it is downloaded
        let root_hash = if project.content_type == ContentType::Mod {
            PackageStore::download_and_cache(
                provider,
                &project,
                &version,
                false,
                Some(&child),
                &content,
            )
                .await
                .inspect_err(|err| tracing::warn!(%err, "could not download the package ahead of its dependencies"))
                .ok()
                .map(|artifact| artifact.hash)
        } else {
            None
        };
        match resolve_required(
            provider,
            Some(&version),
            root_hash.as_deref(),
            cluster_id,
            &content,
        )
        .await
        {
            Ok(resolved) => resolution = resolved,
            Err(err) => {
                tracing::warn!(%err, "dependency resolution failed, installing package alone");
            }
        }
    }

    if screened
        && let Some((dependency, entry)) = resolution.install.iter().find_map(|dependency| {
            bad_mods
                .check(&dependency.project, &dependency.version)
                .map(|entry| (dependency, entry))
        })
    {
        tracing::warn!(dependency = %dependency.project.name, project = %project.name, "refusing to install flagged dependency");
        session.abort();
        let name = tf(
            "oneclient.install.required_by",
            &[&dependency.project.name, &project.name],
        );
        return Err(InstallBlocked::Flagged(
            flagged_install(name, entry, cluster_id, &content).await,
        ));
    }

    let dependency_bytes: u64 = resolution
        .install
        .iter()
        .map(|dep| dep.version.primary_file().map(|f| f.size).unwrap_or(0))
        .sum();
    session.expect(
        oneclient_events::TaskCategory::Packages,
        resolution.install.len() as u64,
        dependency_bytes,
    );

    let mut installed_dependencies = Vec::new();
    let mut missing_dependencies = std::mem::take(&mut resolution.unresolved);

    // Dependencies first so the package is never in a cluster without them however the run ends
    for dependency in &resolution.install {
        let dependency_child = session.child(
            dependency.project.name.clone(),
            dependency
                .version
                .primary_file()
                .map(|f| f.size)
                .unwrap_or(0),
            oneclient_events::TaskCategory::Packages,
        );

        let result = PackageStore::install_to_cluster(
            provider,
            &dependency.project,
            &dependency.version,
            cluster_id,
            false,
            false,
            Some(&dependency_child),
            &state.services.content(),
        )
        .await;

        dependency_child.finish();

        match result {
            Ok((artifact, _)) => {
                mark_new(cluster_id, &artifact.hash, state).await;
                if let Some(range) = resolution.raised_range(&dependency.version.project_id) {
                    switch_off_outdated_copies(cluster_id, &artifact.hash, range, &content).await;
                }
                installed_dependencies.push(dependency.project.name.clone());
            }
            Err(err) => {
                tracing::warn!(
                    dependency = %dependency.project.name,
                    %err,
                    "failed to install dependency"
                );
                missing_dependencies.push(dependency.project.name.clone());
            }
        }
    }

    // An explicit install switches a link the user had turned off back on
    let result = async {
        let (artifact, _) = PackageStore::install_to_cluster(
            provider,
            &project,
            &version,
            cluster_id,
            incompatible == IncompatibleMode::Allow,
            false,
            Some(&child),
            &content,
        )
        .await?;
        let live = oneclient_content::bundles::set_artifact_enabled_to(
            cluster_id,
            &artifact.hash,
            true,
            &content,
        )
        .await?;
        Ok::<_, oneclient_content::ContentError>((artifact, live))
    }
    .await;

    child.finish();

    let live_deferred = matches!(
        result,
        Ok((_, oneclient_content::packages::LiveSync::Deferred))
    ) && state.games.is_active(cluster_id);

    if let Ok((artifact, _)) = &result {
        mark_new(cluster_id, &artifact.hash, state).await;
    }

    Ok(PackageInstall {
        session_id: Some(session.detach()),
        result: result.map(|_| project.name).map_err(anyhow::Error::from),
        dependencies: installed_dependencies,
        missing_dependencies,
        live_deferred,
    })
}

/// A local jar has no provider listing, so only the installed dependencies its
/// manifest needs a newer build of are updated. A flagged build is skipped
/// rather than refusing the jar, which is already imported.
pub async fn update_dependencies_for_local(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    imported: &[oneclient_db::models::ArtifactRow],
) {
    let content = state.services.content();
    let bad_mods = oneclient_content::packages::load_bad_mods(&content).await;
    let screened = !state
        .clusters
        .get(cluster_id)
        .await
        .is_ok_and(|cluster| cluster.user_created);

    for row in imported
        .iter()
        .filter(|row| ContentType::from_repr(row.content_type as u8) == Some(ContentType::Mod))
    {
        let resolution = match resolve_required(
            ProviderId::Modrinth,
            None,
            Some(&row.hash),
            cluster_id,
            &content,
        )
        .await
        {
            Ok(resolution) => resolution,
            Err(err) => {
                tracing::warn!(file = %row.file_name, %err, "could not check the dependencies of an imported jar");
                continue;
            }
        };
        let install: Vec<_> = resolution
            .install
            .iter()
            .filter(|dependency| {
                let flagged = screened
                    && bad_mods
                        .check(&dependency.project, &dependency.version)
                        .is_some();
                if flagged {
                    tracing::warn!(dependency = %dependency.project.name, file = %row.file_name, "skipping a flagged dependency update");
                }
                !flagged
            })
            .collect();
        if install.is_empty() {
            continue;
        }

        let session = oneclient_events::GroupedProgressSession::start(
            &state.services.events,
            tf("oneclient.install.installing", &[&row.file_name]),
        );
        session.expect(
            oneclient_events::TaskCategory::Packages,
            install.len() as u64,
            install
                .iter()
                .map(|dep| dep.version.primary_file().map_or(0, |f| f.size))
                .sum(),
        );
        for dependency in install {
            let child = session.child(
                dependency.project.name.clone(),
                dependency.version.primary_file().map_or(0, |f| f.size),
                oneclient_events::TaskCategory::Packages,
            );
            let result = PackageStore::install_to_cluster(
                ProviderId::Modrinth,
                &dependency.project,
                &dependency.version,
                cluster_id,
                false,
                false,
                Some(&child),
                &content,
            )
            .await;
            child.finish();
            match result {
                Ok((artifact, _)) => {
                    mark_new(cluster_id, &artifact.hash, state).await;
                    if let Some(range) = resolution.raised_range(&dependency.version.project_id) {
                        switch_off_outdated_copies(cluster_id, &artifact.hash, range, &content)
                            .await;
                    }
                }
                Err(err) => tracing::warn!(
                    dependency = %dependency.project.name,
                    %err,
                    "failed to update a dependency an imported jar needs"
                ),
            }
        }
    }
}

async fn install_datapack(
    state: &Arc<LauncherState>,
    provider: oneclient_content::packages::ProviderId,
    project: &oneclient_content::packages::types::ProjectDetail,
    version: &oneclient_content::packages::types::VersionDetail,
    cluster_id: i64,
    world: String,
) -> PackageInstall {
    let Some(file) = version.primary_file() else {
        return PackageInstall::failed(anyhow::anyhow!(t("oneclient.install.datapack.no_file")));
    };
    if !file.file_name.to_lowercase().ends_with(".zip") {
        return PackageInstall::failed(anyhow::anyhow!(t("oneclient.install.datapack.not_zip")));
    }

    let session = oneclient_events::GroupedProgressSession::start(
        &state.services.events,
        tf("oneclient.install.installing", &[&project.name]),
    );
    session.expect(oneclient_events::TaskCategory::Packages, 1, file.size);
    let child = session.child(
        project.name.clone(),
        file.size,
        oneclient_events::TaskCategory::Packages,
    );

    let result = async {
        let artifact = PackageStore::download_and_cache(
            provider,
            project,
            version,
            false,
            Some(&child),
            &state.services.content(),
        )
        .await?;
        let path = oneclient_content::packages::store::artifact_absolute_path(&artifact.path)?;
        let cluster = state.clusters.get(cluster_id).await?;
        oneclient_core::add_world_datapacks(&cluster, &world, &[path]).await?;
        anyhow::Ok(())
    }
    .await;

    child.finish();

    PackageInstall {
        session_id: Some(session.detach()),
        result: result.map(|()| {
            tf(
                "oneclient.install.datapack.target",
                &[&project.name, &world],
            )
        }),
        dependencies: Vec::new(),
        missing_dependencies: Vec::new(),
        live_deferred: false,
    }
}

async fn mark_new(cluster_id: i64, hash: &str, state: &LauncherState) {
    if let Err(err) =
        PackageStore::mark_artifact_new(cluster_id, hash, &state.services.content()).await
    {
        tracing::warn!(cluster_id, hash, %err, "failed to badge package as new");
    }
}
