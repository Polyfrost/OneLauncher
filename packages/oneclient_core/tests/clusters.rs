use std::time::Duration;

use oneclient_cluster::profiles::create_settings_profile;
use oneclient_common::domain::GameLoader;
use oneclient_common::patch::Patch;
use oneclient_core::ProfileUpdate;
use oneclient_core::clusters::{ClusterStage, CreateClusterOptions};
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};

#[tokio::test]
async fn cluster_lifecycle_with_settings_profile() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let settings = state.settings.read().clone();

    let global = state.settings.read().global_game_settings.clone();

    // Deliberately not a value `default_mem_max()` can return so the assertions
    // distinguish "the cluster's own profile was used" from "fell back to global
    // and matched"
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Test Cluster", "1.21.1", GameLoader::Fabric).mem_max(5120),
        )
        .await
        .unwrap();

    assert_eq!(cluster.name, "Test Cluster");
    assert_eq!(cluster.mc_version, "1.21.1");
    assert_eq!(cluster.stage, ClusterStage::NotReady);
    assert!(cluster.setting_profile_name.is_some());
    assert!(cluster.created_at.is_some());

    let resolved = state
        .clusters
        .resolve_settings(&global, &cluster)
        .await
        .unwrap();
    assert_eq!(resolved.mem_max, Some(5120));

    state
        .clusters
        .update_profile(
            cluster.id,
            ProfileUpdate {
                mem_max: Patch::Set(6144),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let updated = state
        .clusters
        .resolve_settings(&global, &cluster)
        .await
        .unwrap();
    assert_eq!(updated.mem_max, Some(6144));

    let shared = create_settings_profile(
        &state.services.db,
        &settings.global_game_settings,
        "Shared Profile",
    )
    .await
    .unwrap();

    state
        .clusters
        .update(
            cluster.id,
            oneclient_core::ClusterUpdate::default().setting_profile(shared.name.clone()),
        )
        .await
        .unwrap();

    let reassigned = state.clusters.get(cluster.id).await.unwrap();
    assert_eq!(
        reassigned.setting_profile_name.as_deref(),
        Some("Shared Profile")
    );

    let after_play = state
        .clusters
        .add_playtime(cluster.id, Duration::from_secs(120))
        .await
        .unwrap();
    assert_eq!(after_play.overall_played, Duration::from_secs(120));
    assert!(after_play.last_played.is_some());

    state.clusters.delete(cluster.id, true).await.unwrap();
    assert!(state.clusters.get(cluster.id).await.is_err());
}

#[tokio::test]
async fn deleting_a_cluster_drops_its_own_profile_unless_another_cluster_uses_it() {
    use oneclient_db::dao::setting_profile as profile_dao;

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let create = |name: &'static str| {
        let (state, global) = (state.clone(), global.clone());
        async move {
            state
                .clusters
                .create(
                    &global,
                    CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
                )
                .await
                .unwrap()
        }
    };

    let gone = create("Gone").await;
    state.clusters.delete(gone.id, true).await.unwrap();
    assert!(
        profile_dao::get_by_name(&state.services.db, &gone.folder_name)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(create("Gone").await.folder_name, gone.folder_name);

    let kept = create("Kept").await;
    let other = create("Other").await;
    state
        .clusters
        .update(
            other.id,
            oneclient_core::ClusterUpdate::default().setting_profile(kept.folder_name.clone()),
        )
        .await
        .unwrap();
    state.clusters.delete(kept.id, true).await.unwrap();
    assert!(
        profile_dao::get_by_name(&state.services.db, &kept.folder_name)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn duplicating_a_cluster_gives_the_copy_its_own_folder_and_profile() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let source = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Foo", "1.21.1", GameLoader::Fabric).mem_max(5120),
        )
        .await
        .unwrap();
    let source_dir = source.dir().unwrap();
    for (rel, body) in [("options.txt", "opts"), ("saves/W/level.dat", "world")] {
        let path = source_dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    let copy = state
        .clusters
        .duplicate(source.id, "Foo (Copy)", |_, _| {})
        .await
        .unwrap();

    assert_ne!(copy.id, source.id);
    assert_eq!(copy.name, "Foo (Copy)");
    assert_ne!(copy.folder_name, source.folder_name);
    assert_eq!(
        copy.setting_profile_name.as_deref(),
        Some(copy.folder_name.as_str())
    );
    let resolved = state
        .clusters
        .resolve_settings(&global, &copy)
        .await
        .unwrap();
    assert_eq!(resolved.mem_max, Some(5120));
    let copy_dir = copy.dir().unwrap();
    assert_eq!(
        std::fs::read_to_string(copy_dir.join("options.txt")).unwrap(),
        "opts"
    );
    assert!(!copy_dir.join("saves").exists());

    let after = state.clusters.get(source.id).await.unwrap();
    assert_eq!(after.folder_name, source.folder_name);
    assert_eq!(after.setting_profile_name, source.setting_profile_name);
    assert_eq!(
        std::fs::read_to_string(source_dir.join("saves/W/level.dat")).unwrap(),
        "world"
    );
}

#[tokio::test]
async fn cleared_profile_fields_inherit_from_global() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();

    {
        let mut settings = state.settings.write();
        settings.global_game_settings.mem_max = Some(8192);
    }

    // Read the baseline *after* the write above so the new cluster inherits it
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Inherit Test", "1.21.1", GameLoader::Vanilla).mem_max(2048),
        )
        .await
        .unwrap();

    let profile_name = cluster.setting_profile_name.clone().unwrap();

    state
        .clusters
        .update_profile(
            cluster.id,
            ProfileUpdate {
                mem_max: Patch::Clear,
                force_fullscreen: Patch::Clear,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let global = state.settings.read().global_game_settings.clone();
    let stored = oneclient_cluster::profiles::get_profile_or_default(
        &state.services.db,
        &global,
        Some(&profile_name),
    )
    .await
    .unwrap();
    assert_eq!(stored.mem_max, None);
    assert_eq!(stored.force_fullscreen, None);

    let resolved = state
        .clusters
        .resolve_settings(&global, &cluster)
        .await
        .unwrap();
    assert_eq!(resolved.mem_max, Some(8192));
    assert_eq!(resolved.force_fullscreen, Some(false));
}

const NEWEST_LOADER: &str = "0.16.14";
const OLDER_LOADER: &str = "0.16.10";

async fn loader_cluster(
    state: &oneclient_core::LauncherState,
    kind: oneclient_core::clusters::ClusterKind,
) -> oneclient_core::clusters::Cluster {
    let global = state.settings.read().global_game_settings.clone();
    let mut options = CreateClusterOptions::new("Pinned", "1.21.1", GameLoader::Fabric).kind(kind);
    options.mc_loader_version = Some(NEWEST_LOADER.to_string());
    state.clusters.create(&global, options).await.unwrap()
}

#[tokio::test]
async fn picked_loader_version_survives_launch_auto_update() {
    use oneclient_common::domain::PackageUpdateMode;
    use oneclient_core::clusters::{
        ClusterKind, auto_update_loader, loader_update_policy, set_loader_update_policy,
        set_loader_version,
    };

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = loader_cluster(&state, ClusterKind::OneClient).await;
    assert_eq!(
        loader_update_policy(&state, &cluster).await.unwrap(),
        PackageUpdateMode::Automatic
    );

    let cluster = set_loader_version(&state, cluster.id, OLDER_LOADER.to_string())
        .await
        .unwrap();
    assert_eq!(
        loader_update_policy(&state, &cluster).await.unwrap(),
        PackageUpdateMode::Skip
    );
    assert!(
        auto_update_loader(&state, &cluster)
            .await
            .unwrap()
            .is_none()
    );
    let reloaded = state.clusters.get(cluster.id).await.unwrap();
    assert_eq!(reloaded.mc_loader_version.as_deref(), Some(OLDER_LOADER));

    let cluster = set_loader_version(&state, cluster.id, NEWEST_LOADER.to_string())
        .await
        .unwrap();
    assert_eq!(
        loader_update_policy(&state, &cluster).await.unwrap(),
        PackageUpdateMode::Skip
    );

    set_loader_update_policy(&state, cluster.id, PackageUpdateMode::Prompt)
        .await
        .unwrap();
    assert_eq!(
        loader_update_policy(&state, &cluster).await.unwrap(),
        PackageUpdateMode::Prompt
    );
}

#[tokio::test]
async fn picking_a_loader_keeps_a_custom_cluster_update_choice() {
    use oneclient_common::domain::PackageUpdateMode;
    use oneclient_core::clusters::{
        ClusterKind, loader_update_policy, set_loader_update_policy, set_loader_version,
    };

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = loader_cluster(&state, ClusterKind::Modded).await;

    let cluster = set_loader_version(&state, cluster.id, OLDER_LOADER.to_string())
        .await
        .unwrap();
    assert_eq!(
        loader_update_policy(&state, &cluster).await.unwrap(),
        PackageUpdateMode::Prompt
    );

    set_loader_update_policy(&state, cluster.id, PackageUpdateMode::Skip)
        .await
        .unwrap();
    let cluster = set_loader_version(&state, cluster.id, NEWEST_LOADER.to_string())
        .await
        .unwrap();
    assert_eq!(
        loader_update_policy(&state, &cluster).await.unwrap(),
        PackageUpdateMode::Skip
    );
    assert_eq!(
        flag_dao::get(&state.services.db, cluster.id, ClusterFlag::LoaderPick)
            .await
            .unwrap()
            .as_deref(),
        Some(NEWEST_LOADER)
    );
}

#[tokio::test]
async fn picking_the_newest_loader_keeps_auto_update() {
    use oneclient_common::domain::PackageUpdateMode;
    use oneclient_core::clusters::{
        ClusterKind, available_loader_update, loader_update_policy, set_loader_version,
    };

    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let mut cluster = loader_cluster(&state, ClusterKind::OneClient).await;
    cluster.mc_loader_version = None;
    let newest = available_loader_update(&state, &cluster)
        .await
        .unwrap()
        .unwrap();

    let cluster = set_loader_version(&state, cluster.id, newest)
        .await
        .unwrap();
    assert_eq!(
        loader_update_policy(&state, &cluster).await.unwrap(),
        PackageUpdateMode::Automatic
    );
    assert_eq!(
        flag_dao::get(&state.services.db, cluster.id, ClusterFlag::LoaderPick)
            .await
            .unwrap(),
        None
    );
}
