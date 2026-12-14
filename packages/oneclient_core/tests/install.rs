use oneclient_common::domain::{GameLoader, ProviderId};
use oneclient_core::busy;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_core::install::{IncompatibleMode, InstallText, install_package};

async fn fabric_cluster(
    state: &std::sync::Arc<oneclient_core::LauncherState>,
) -> oneclient_core::Cluster {
    let global = state.settings.read().global_game_settings.clone();
    state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Install Test", "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_package_that_cannot_be_looked_up_fails_and_frees_the_cluster() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = fabric_cluster(&state).await;

    let Ok(install) = install_package(
        &state,
        ProviderId::Local,
        "nothing",
        "nothing",
        cluster.id,
        None,
        false,
        IncompatibleMode::Ask,
        true,
        &InstallText::ENGLISH,
    )
    .await
    else {
        panic!("a failed lookup is a failed install, not a refusal");
    };

    assert!(install.result.is_err());
    assert!(install.session_id.is_none(), "no progress was shown");
    assert!(
        !busy::cluster_writing(cluster.id),
        "the cluster stays locked after the install"
    );
}

const MOD_MENU: &str = "mOgUt4GM";

#[tokio::test]
#[ignore = "requires network"]
async fn a_mod_installs_with_its_dependencies() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let cluster = fabric_cluster(&state).await;
    let content = state.services.content();
    let versions = content
        .providers
        .get(ProviderId::Modrinth)
        .unwrap()
        .list_versions(
            MOD_MENU,
            Some("1.21.1"),
            Some(GameLoader::Fabric),
            0,
            1,
            &content,
        )
        .await
        .unwrap();
    let version = &versions.items[0].version_id;

    let install = |world: Option<String>| {
        install_package(
            &state,
            ProviderId::Modrinth,
            MOD_MENU,
            version,
            cluster.id,
            world,
            false,
            IncompatibleMode::Ask,
            true,
            &InstallText::ENGLISH,
        )
    };

    let Ok(installed) = install(None).await else {
        panic!("Mod Menu is neither flagged nor incompatible");
    };
    assert_eq!(installed.result.unwrap(), "Mod Menu");
    assert!(
        installed
            .dependencies
            .iter()
            .any(|name| name.contains("Fabric API")),
        "{:?}",
        installed.dependencies
    );
    assert!(installed.missing_dependencies.is_empty());
    assert!(!busy::cluster_writing(cluster.id));

    let Ok(datapack) = install(Some("world".into())).await else {
        panic!("a data pack install is never screened");
    };
    let err = datapack.result.unwrap_err().to_string();
    assert!(err.contains("not a data pack"), "{err}");
}
