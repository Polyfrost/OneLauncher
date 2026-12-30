use std::sync::Arc;

use interfrost::api::minecraft::VersionInfo;
use oneclient_cluster::profiles::{
    clusters_pinned_to_java, get_profile_or_default, list_named_profiles,
};
use oneclient_cluster::{Cluster, ProfileUpdate};
use oneclient_common::patch::Patch;
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use oneclient_events::GroupedProgressSession;
use oneclient_java::JavaRuntime;

use crate::LauncherResult;
use crate::state::LauncherState;

#[tracing::instrument(skip(state, progress))]
pub async fn apply_bundle_java_override(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    search_for_java: bool,
    auto_install_java: bool,
    progress: Option<&GroupedProgressSession>,
) -> LauncherResult<()> {
    let db = &state.services.db;
    let cluster = state.clusters.get(cluster_id).await?;
    let Some(profile_name) = cluster.setting_profile_name.as_deref() else {
        return Ok(());
    };
    let Some((bundle, major)) = bundle_java_major(state, &cluster).await? else {
        return Ok(());
    };
    let bundle = bundle.as_str();

    let global = state.settings.read().global_game_settings.clone();
    let profile = get_profile_or_default(db, &global, Some(profile_name)).await?;

    let applied = major.to_string();
    if flag_dao::get(db, cluster_id, ClusterFlag::BundleJavaOverride)
        .await?
        .as_deref()
        == Some(&applied)
    {
        let own = flag_dao::get(db, cluster_id, ClusterFlag::BundleJavaPath).await?;
        let Some(path) = profile.java_path.filter(|path| own.as_ref() == Some(path)) else {
            return Ok(());
        };
        let Some(runtime) = state.java.runtime_for_profile(Some(&path)).await? else {
            return Ok(());
        };
        if !native_java_fits(state, cluster_id, &runtime).await? {
            return Ok(());
        }
        return replace_own_pin(state, cluster_id, major, &path, search_for_java, progress).await;
    }

    if profile.java_path.is_none() {
        let info = super::prepare::cluster_version_info(state, cluster_id).await?;
        let native_ok = crate::game::natives::native_java_ok(&info);
        let runtime = state
            .java
            .prepare(
                major,
                native_ok,
                search_for_java,
                auto_install_java,
                progress,
            )
            .await?;
        pin(state, cluster_id, &runtime).await?;

        tracing::info!(
            cluster_id,
            bundle,
            major,
            java_path = %runtime.absolute_path,
            "applied bundle java version override"
        );
    } else {
        tracing::debug!(
            cluster_id,
            bundle,
            major,
            "cluster already has a java runtime; leaving the bundle override unapplied"
        );
    }

    flag_dao::set(
        db,
        cluster_id,
        ClusterFlag::BundleJavaOverride,
        Some(&applied),
    )
    .await?;
    Ok(())
}

#[tracing::instrument(level = "debug", skip(state, runtime))]
pub async fn native_java_fits(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    runtime: &JavaRuntime,
) -> LauncherResult<bool> {
    if !oneclient_java::is_emulated(&runtime.os_arch) {
        return Ok(false);
    }
    let info = super::prepare::cluster_version_info(state, cluster_id).await?;
    Ok(crate::game::natives::native_java_ok(&info))
}

async fn replace_own_pin(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    major: u32,
    path: &str,
    search_for_java: bool,
    progress: Option<&GroupedProgressSession>,
) -> LauncherResult<()> {
    let runtime = state
        .java
        .prepare(major, true, search_for_java, false, progress)
        .await?;
    if runtime.absolute_path != path {
        pin(state, cluster_id, &runtime).await?;
        tracing::info!(
            cluster_id,
            from = path,
            to = %runtime.absolute_path,
            "replaced the emulated java the launcher had set"
        );
    }
    Ok(())
}

async fn pin(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    runtime: &JavaRuntime,
) -> LauncherResult<()> {
    let update = ProfileUpdate {
        java_path: Patch::Set(runtime.absolute_path.clone()),
        ..Default::default()
    };
    state.clusters.update_profile(cluster_id, update).await?;
    let path = Some(runtime.absolute_path.as_str());
    flag_dao::set(
        &state.services.db,
        cluster_id,
        ClusterFlag::BundleJavaPath,
        path,
    )
    .await?;
    Ok(())
}

pub(crate) async fn bundle_java_major(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
) -> LauncherResult<Option<(String, u32)>> {
    if !cluster.uses_bundles() {
        return Ok(None);
    }

    let archives = state
        .bundles
        .archives_for(
            &state.services.content(),
            &cluster.mc_version,
            cluster.mc_loader,
        )
        .await?;
    if archives.is_empty() {
        return Ok(None);
    }

    let taken = oneclient_content::bundles::taken_bundle_names(
        cluster.id,
        &archives,
        &state.services.content(),
    )
    .await?;
    let mut overrides = archives
        .iter()
        .filter(|archive| taken.contains(&archive.manifest.name))
        .filter_map(|archive| {
            archive
                .manifest
                .java_version_override
                .map(|major| (archive.manifest.name.as_str(), major))
        });

    let Some((bundle, major)) = overrides.next() else {
        return Ok(None);
    };

    for (other, other_major) in overrides {
        if other_major != major {
            tracing::warn!(
                cluster_id = cluster.id,
                bundle,
                major,
                other,
                other_major,
                "bundles disagree on the java version override; using the first"
            );
        }
    }

    Ok(Some((bundle.to_owned(), major)))
}

pub(crate) async fn effective_java_major(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    info: &VersionInfo,
) -> Option<u32> {
    match bundle_java_major(state, cluster).await {
        Ok(Some((_, major))) => return Some(major),
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(cluster_id = cluster.id, error = %err, "could not read the bundle java override");
        }
    }
    info.java_version.as_ref().map(|java| java.major_version)
}

pub enum JavaInUse {
    Global,
    Clusters(Vec<String>),
}

pub async fn java_runtime_in_use(
    state: &LauncherState,
    absolute_path: &str,
) -> LauncherResult<Option<JavaInUse>> {
    let global = state.settings.read().global_game_settings.java_path.clone();
    if global.as_deref() == Some(absolute_path) {
        return Ok(Some(JavaInUse::Global));
    }
    let profiles = list_named_profiles(&state.services.db).await?;
    let clusters = state.clusters.list().await?;
    let pinned = clusters_pinned_to_java(&profiles, &clusters, absolute_path);
    Ok((!pinned.is_empty()).then_some(JavaInUse::Clusters(pinned)))
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use oneclient_common::domain::GameLoader;
    use oneclient_db::dao::java as java_dao;
    use oneclient_java::{HostTarget, PROBE_VERSION};

    use super::*;
    use crate::clusters::CreateClusterOptions;

    #[tokio::test]
    async fn an_emulated_java_the_launcher_set_gives_way_to_a_native_one() {
        let state = crate::dev::ephemeral_state().await.unwrap();
        let global = state.settings.read().global_game_settings.clone();
        let options = CreateClusterOptions::new("Java", "1.21.11", GameLoader::Fabric);
        let cluster = state.clusters.create_provisioned(&global, options).await;
        let id = cluster.unwrap().unwrap().id;
        let dir = polyio::tempdir().await.unwrap();
        let mut paths = Vec::new();
        for arch in ["amd64", HostTarget::native().arch.os_arch()] {
            let java = dir.dir_path().join(format!("{}-{arch}", paths.len()));
            polyio::write(&java, "").await.unwrap();
            let path = java.to_string_lossy().into_owned();
            java_dao::insert(
                &state.services.db,
                &path,
                21,
                "21.0.5",
                "Microsoft",
                arch,
                true,
                PROBE_VERSION,
            )
            .await
            .unwrap();
            paths.push(path);
        }
        let emulated = state.java.runtime_for_profile(Some(&paths[0])).await;
        let emulated = emulated.unwrap().unwrap();
        if !oneclient_java::is_emulated(&emulated.os_arch) {
            return;
        }
        pin(&state, id, &emulated).await.unwrap();

        replace_own_pin(&state, id, 21, &paths[0], false, None)
            .await
            .unwrap();

        let cluster = state.clusters.get(id).await.unwrap();
        let profile = state.clusters.resolve_settings(&global, &cluster).await;
        assert_eq!(profile.unwrap().java_path.as_ref(), Some(&paths[1]));
        let flag = ClusterFlag::BundleJavaPath;
        let recorded = flag_dao::get(&state.services.db, id, flag).await.unwrap();
        assert_eq!(recorded.as_ref(), Some(&paths[1]));
    }
}
