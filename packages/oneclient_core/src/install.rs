use std::sync::Arc;

use oneclient_content::packages::PackageStore;
use oneclient_content::packages::store::DownloadMeta;

use crate::LauncherState;

mod undo_plan;

use undo_plan::{ClusterSnapshot, plan_linked_undo};
pub use undo_plan::{InstallUndo, UndoPackage};

/// What an install says to the user, so each frontend can word it in its own language
pub struct InstallText {
    pub installing: fn(&str) -> String,
    pub required_by: fn(&str, &str) -> String,
    pub datapack_target: fn(&str, &str) -> String,
    pub datapack_no_file: fn() -> String,
    pub datapack_not_zip: fn() -> String,
    pub datapack_incompatible: fn(&str) -> String,
    pub installed_label: fn(&str, &str) -> String,
    pub added: fn(&str) -> String,
    pub added_with_dependencies: fn(&str, usize) -> String,
    pub could_not_add: fn(&str) -> String,
    pub live_deferred: fn() -> String,
    pub resetting: fn() -> String,
}

impl InstallText {
    pub const ENGLISH: Self = Self {
        installing: |name| format!("Installing {name}"),
        required_by: |dependency, project| format!("{dependency} (required by {project})"),
        datapack_target: |name, world| format!("{name} to {world}"),
        datapack_no_file: || "This version has no file to download".to_string(),
        datapack_not_zip: || {
            "This version is a mod, not a data pack. Pick a .zip version instead".to_string()
        },
        datapack_incompatible: |name| format!("{name} is incompatible with this instance"),
        installed_label: |name, _| name.to_string(),
        added: |name| format!("Added {name}."),
        added_with_dependencies: |name, count| {
            format!(
                "Added {name} with {count} dependenc{}.",
                if count == 1 { "y" } else { "ies" }
            )
        },
        could_not_add: |missing| format!("Could not add: {missing}."),
        live_deferred: || {
            "Minecraft is running, so it will be there at the next launch.".to_string()
        },
        resetting: || {
            "Wait for the reset or copy to finish before changing this instance's content."
                .to_string()
        },
    };
}

pub struct PackageInstall {
    pub session_id: Option<uuid::Uuid>,
    pub result: anyhow::Result<String>,
    pub dependencies: Vec<String>,
    pub missing_dependencies: Vec<String>,
    /// The game is open but could not take the package, so the toast must not
    /// claim it is there now
    pub live_deferred: bool,
    /// Exact new links from an install whose frontend requested Undo.
    pub undo: Option<InstallUndo>,
    /// Recheck earlier Undo offers when a second instance links this pack.
    pub global_pack_hash: Option<String>,
}

pub struct FlaggedInstall {
    pub name: String,
    pub mc_version: String,
    pub explanation: Option<String>,
    pub alternatives: Vec<oneclient_content::packages::ResolvedAlternative>,
}

pub fn install_body(
    text: &InstallText,
    name: &str,
    dependencies: &[String],
    missing: &[String],
    live_deferred: bool,
) -> String {
    let mut body = match dependencies.len() {
        0 => (text.added)(name),
        count => (text.added_with_dependencies)(name, count),
    };

    if !missing.is_empty() {
        body.push(' ');
        body.push_str(&(text.could_not_add)(&missing.join(", ")));
    }

    if live_deferred {
        body.push(' ');
        body.push_str(&(text.live_deferred)());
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
            undo: None,
            global_pack_hash: None,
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
    text: &InstallText,
) -> Result<PackageInstall, InstallBlocked> {
    install_package_with(
        state,
        provider,
        project_id,
        version_id,
        cluster_id,
        world,
        allow_flagged,
        incompatible,
        false,
        text,
    )
    .await
}

/// `offer_undo` is for installs the user chose by hand in the browser. Worlds
/// are never undoable because a data pack is copied into the world's own
/// folder, which has no record to take back
#[allow(clippy::too_many_arguments)]
pub async fn install_package_with(
    state: &Arc<LauncherState>,
    provider: oneclient_content::packages::ProviderId,
    project_id: &str,
    version_id: &str,
    cluster_id: i64,
    world: Option<String>,
    allow_flagged: bool,
    incompatible: IncompatibleMode,
    offer_undo: bool,
    text: &InstallText,
) -> Result<PackageInstall, InstallBlocked> {
    let _write = crate::busy::ClusterWrite::take(cluster_id);
    let _instance = oneclient_content::packages::instance_install_guard(cluster_id).await;
    // Checked last: a reset may have started while this waited for the instance
    if crate::clusters::is_resetting(cluster_id) {
        return Ok(PackageInstall::failed(anyhow::anyhow!((text.resetting)())));
    }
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
        if incompatible != IncompatibleMode::Allow {
            match PackageStore::check_compatible(
                &project,
                &version,
                cluster_id,
                &state.services.content(),
            )
            .await
            {
                Ok(true) => {}
                Ok(false) if incompatible == IncompatibleMode::Ask => {
                    return Err(InstallBlocked::Incompatible { name: project.name });
                }
                Ok(false) => {
                    return Ok(PackageInstall::failed(anyhow::anyhow!((text
                        .datapack_incompatible)(
                        &project.name
                    ))));
                }
                Err(err) => return Ok(PackageInstall::failed(err.into())),
            }
        }
        return Ok(
            install_datapack(state, provider, &project, &version, cluster_id, world, text).await,
        );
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

    if incompatible == IncompatibleMode::Ask {
        match PackageStore::check_compatible(&project, &version, cluster_id, &content).await {
            Ok(true) => {}
            Ok(false) => return Err(InstallBlocked::Incompatible { name: project.name }),
            Err(err) => return Ok(PackageInstall::failed(err.into())),
        }
    }

    // Resolved before the session starts so its children can be announced up front
    let mut resolution = oneclient_content::packages::DependencyResolution::default();
    if oneclient_content::packages::resolves_dependencies(project.content_type) {
        match oneclient_content::packages::resolve_required(
            provider,
            &version,
            cluster_id,
            &state.services.content(),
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
        let name = (text.required_by)(&dependency.project.name, &project.name);
        return Err(InstallBlocked::Flagged(
            flagged_install(name, entry, cluster_id, &content).await,
        ));
    }

    let baseline = if offer_undo
        && project.content_type != oneclient_content::packages::ContentType::Modpack
        && undo_plan::can_verify(&project.content_type, cluster_id, state).await
    {
        ClusterSnapshot::take(cluster_id, state).await
    } else {
        None
    };

    let session = oneclient_events::GroupedProgressSession::start(
        &state.services.events,
        (text.installing)(&project.name),
    );

    let size = version.primary_file().map(|f| f.size).unwrap_or(0);
    let dependency_bytes: u64 = resolution
        .install
        .iter()
        .map(|dep| dep.version.primary_file().map(|f| f.size).unwrap_or(0))
        .sum();
    session.expect(
        oneclient_events::TaskCategory::Packages,
        1 + resolution.install.len() as u64,
        size + dependency_bytes,
    );

    let mut installed_dependencies = Vec::new();
    let mut undo_dependencies = Vec::new();
    let mut missing_dependencies = resolution.unresolved;

    // Dependencies first so the package is never in a cluster without them however the run ends
    for dependency in &resolution.install {
        let child = session.child(
            dependency.project.name.clone(),
            dependency
                .version
                .primary_file()
                .map(|f| f.size)
                .unwrap_or(0),
            oneclient_events::TaskCategory::Packages,
        );

        let result = PackageStore::install_to_cluster_recording_undo(
            provider,
            &dependency.project,
            &dependency.version,
            cluster_id,
            false,
            false,
            Some(&child),
            &state.services.content(),
        )
        .await;

        child.finish();

        match result {
            Ok((artifact, _, added_at)) => {
                mark_new(cluster_id, &artifact.hash, state).await;
                installed_dependencies.push(dependency.project.name.clone());
                if baseline.is_some()
                    && let Some(added_at) = added_at
                {
                    undo_dependencies.push(UndoPackage {
                        provider,
                        project_id: dependency.project.id.clone(),
                        hash: artifact.hash,
                        name: dependency.project.name.clone(),
                        content_type: dependency.project.content_type,
                        added_at,
                    });
                }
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

    let child = session.child(
        project.name.clone(),
        size,
        oneclient_events::TaskCategory::Packages,
    );

    // An explicit install switches a link the user had turned off back on
    let result = async {
        let (artifact, _, added_at) = PackageStore::install_to_cluster_recording_undo(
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
        let _mutation = oneclient_content::packages::package_mutation_guard().await;
        let live = oneclient_content::bundles::set_artifact_enabled_to(
            cluster_id,
            &artifact.hash,
            true,
            &content,
        )
        .await?;
        Ok::<_, oneclient_content::ContentError>((artifact, live, added_at))
    }
    .await;

    child.finish();

    let live_deferred = matches!(
        result,
        Ok((_, oneclient_content::packages::LiveSync::Deferred, _))
    ) && state.games.is_active(cluster_id);

    let mut undo = None;
    if let Ok((artifact, _, added_at)) = &result {
        mark_new(cluster_id, &artifact.hash, state).await;
        if let Some(added_at) = added_at {
            let target = UndoPackage {
                provider,
                project_id: project.id.clone(),
                hash: artifact.hash.clone(),
                name: project.name.clone(),
                content_type: project.content_type,
                added_at: added_at.clone(),
            };
            undo = plan_linked_undo(
                baseline.as_ref(),
                cluster_id,
                target,
                undo_dependencies,
                &content,
            )
            .await;
        }
    }

    Ok(PackageInstall {
        session_id: Some(session.detach()),
        global_pack_hash: result
            .as_ref()
            .ok()
            .filter(|_| project.content_type.is_global())
            .map(|(artifact, _, _)| artifact.hash.clone()),
        // Names the version that was picked, so an install resolved for the chosen instance says which
        result: result
            .map(|_| (text.installed_label)(&project.name, &version.version_number))
            .map_err(anyhow::Error::from),
        dependencies: installed_dependencies,
        missing_dependencies,
        live_deferred,
        undo,
    })
}

async fn install_datapack(
    state: &Arc<LauncherState>,
    provider: oneclient_content::packages::ProviderId,
    project: &oneclient_content::packages::types::ProjectDetail,
    version: &oneclient_content::packages::types::VersionDetail,
    cluster_id: i64,
    world: String,
    text: &InstallText,
) -> PackageInstall {
    let Some(file) = version.primary_file() else {
        return PackageInstall::failed(anyhow::anyhow!((text.datapack_no_file)()));
    };
    if !file.file_name.to_lowercase().ends_with(".zip") {
        return PackageInstall::failed(anyhow::anyhow!((text.datapack_not_zip)()));
    }

    let session = oneclient_events::GroupedProgressSession::start(
        &state.services.events,
        (text.installing)(&project.name),
    );
    session.expect(oneclient_events::TaskCategory::Packages, 1, file.size);
    let child = session.child(
        project.name.clone(),
        file.size,
        oneclient_events::TaskCategory::Packages,
    );

    let result = async {
        let cluster = state.clusters.get(cluster_id).await?;
        let artifact = PackageStore::download_and_cache(
            provider,
            project,
            version,
            false,
            Some(&DownloadMeta::new(&cluster.mc_version, cluster.mc_loader)),
            Some(&child),
            &state.services.content(),
        )
        .await?;
        let path = oneclient_content::packages::store::artifact_absolute_path(&artifact.path)?;
        crate::add_world_datapacks(&cluster, &world, &[path]).await?;
        anyhow::Ok(())
    }
    .await;

    child.finish();

    PackageInstall {
        session_id: Some(session.detach()),
        result: result.map(|()| {
            let label = (text.installed_label)(&project.name, &version.version_number);
            (text.datapack_target)(&label, &world)
        }),
        dependencies: Vec::new(),
        missing_dependencies: Vec::new(),
        live_deferred: false,
        undo: None,
        global_pack_hash: None,
    }
}

async fn mark_new(cluster_id: i64, hash: &str, state: &LauncherState) {
    if let Err(err) =
        PackageStore::mark_artifact_new(cluster_id, hash, &state.services.content()).await
    {
        tracing::warn!(cluster_id, hash, %err, "failed to badge package as new");
    }
}

pub type OptionalMod = (i64, (String, String));

fn group_by_cluster(mods: &[OptionalMod]) -> Vec<(i64, Vec<String>)> {
    let mut grouped: Vec<(i64, Vec<String>)> = Vec::new();

    for (cluster_id, (_bundle_name, package_id)) in mods {
        match grouped.iter_mut().find(|(id, _)| id == cluster_id) {
            Some((_, package_ids)) => package_ids.push(package_id.clone()),
            None => grouped.push((*cluster_id, vec![package_id.clone()])),
        }
    }

    grouped
}

pub async fn skip_optional_mods(state: &LauncherState, mods: &[OptionalMod]) {
    let content = state.services.content();

    for (cluster_id, package_ids) in group_by_cluster(mods) {
        if let Err(err) = crate::skip_optional_mods(cluster_id, &package_ids, &content).await {
            tracing::warn!(
                cluster_id,
                error = %err,
                "failed to record skipped optional mods, they will come back as new"
            );
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OptionalModsOutcome {
    pub installed: usize,
    pub failed: usize,
}

pub async fn enable_optional_mods(
    state: &Arc<LauncherState>,
    mods: &[OptionalMod],
    title: &str,
    step: &str,
) -> OptionalModsOutcome {
    let content = state.services.content();
    let session = oneclient_events::GroupedProgressSession::start(&state.services.events, title);
    let opt_in = session.child(
        step,
        mods.len() as u64,
        oneclient_events::TaskCategory::Packages,
    );
    opt_in.set_phase(oneclient_events::TaskPhase::Installing);

    let mut clusters: Vec<i64> = Vec::new();
    let mut enabled: Vec<OptionalMod> = Vec::new();
    let mut failed = 0usize;
    for (cluster_id, (bundle_name, package_id)) in mods {
        match crate::set_bundle_package_enabled(
            *cluster_id,
            bundle_name,
            package_id,
            true,
            false,
            &content,
        )
        .await
        {
            Ok(()) => {
                if !clusters.contains(cluster_id) {
                    clusters.push(*cluster_id);
                }
                enabled.push((*cluster_id, (bundle_name.clone(), package_id.clone())));
            }
            Err(err) => {
                failed += 1;
                tracing::warn!(
                    cluster_id,
                    %bundle_name,
                    %package_id,
                    error = %err,
                    "failed to opt in to an optional mod"
                );
            }
        }
    }

    opt_in.finish();

    let mut installed = 0usize;
    let mut applied: Vec<i64> = Vec::new();
    for cluster_id in &clusters {
        let _mutation = oneclient_content::packages::package_mutation_guard().await;
        match crate::apply_bundle_updates_with(
            *cluster_id,
            state.bundles.as_ref(),
            &content,
            Some(&session),
            None,
        )
        .await
        {
            Ok(result) => {
                installed += result.additions_applied.len();
                failed += result.additions_failed.len() + result.downloads_failed.len();
                applied.push(*cluster_id);
            }
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "failed to install optional mods");
            }
        }
    }

    // An offer only counts as answered once its mod really was enabled
    // and installed otherwise the click is lost and never comes back
    enabled.retain(|(cluster_id, _)| applied.contains(cluster_id));
    for (cluster_id, package_ids) in group_by_cluster(&enabled) {
        if let Err(err) = crate::resolve_optional_mods(cluster_id, &package_ids, &content).await {
            tracing::warn!(cluster_id, error = %err, "failed to clear answered offers");
        }
    }

    session.finish();
    OptionalModsOutcome { installed, failed }
}

pub async fn apply_package_updates(
    state: &LauncherState,
    updates: &[crate::BrowserPackageUpdate],
    title: &str,
) -> (usize, uuid::Uuid) {
    let content = state.services.content();
    let session = oneclient_events::GroupedProgressSession::start(&state.services.events, title);
    session.expect(
        oneclient_events::TaskCategory::Packages,
        updates.len() as u64,
        updates.len() as u64,
    );

    let mut applied = 0usize;
    for update in updates {
        let _write = crate::busy::ClusterWrite::take(update.cluster_id);
        let child = session.child(
            update.display_name.clone(),
            1,
            oneclient_events::TaskCategory::Packages,
        );
        match crate::apply_browser_package_update(update, Some(&child), &content).await {
            Ok(_) => applied += 1,
            // Not a reason to hold the game back the cache row survives
            // so the next launch offers it again
            Err(err) => tracing::warn!(
                package = %update.display_name,
                error = %err,
                "automatic package update failed"
            ),
        }
        child.finish();
    }

    (applied, session.detach())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn optional(cluster_id: i64, package_id: &str) -> OptionalMod {
        (cluster_id, ("bundle".into(), package_id.into()))
    }

    fn body(dependencies: &[&str], missing: &[&str], live_deferred: bool) -> String {
        let owned = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        install_body(
            &InstallText::ENGLISH,
            "Sodium",
            &owned(dependencies),
            &owned(missing),
            live_deferred,
        )
    }

    #[test]
    fn the_install_body_says_what_happened() {
        assert_eq!(body(&[], &[], false), "Added Sodium.");
        assert_eq!(
            body(&["Fabric API"], &[], false),
            "Added Sodium with 1 dependency."
        );
        assert_eq!(
            body(&["a", "b"], &["c", "d"], false),
            "Added Sodium with 2 dependencies. Could not add: c, d."
        );
        assert_eq!(
            body(&[], &[], true),
            "Added Sodium. Minecraft is running, so it will be there at the next launch."
        );
    }

    #[test]
    fn optional_mods_are_grouped_per_cluster_in_order() {
        let mods = [
            optional(2, "sodium"),
            optional(1, "iris"),
            optional(2, "lithium"),
        ];

        assert_eq!(
            group_by_cluster(&mods),
            vec![
                (2, vec!["sodium".to_string(), "lithium".to_string()]),
                (1, vec!["iris".to_string()]),
            ],
        );
    }
}
