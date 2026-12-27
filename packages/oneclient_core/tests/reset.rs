use std::path::Path;

use oneclient_common::domain::GameLoader;
use oneclient_core::clusters::{CreateClusterOptions, ResetClaim, ResetReport, reset_cluster};
use oneclient_db::models::ClusterKind;

static RESETS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const COPY: &str = ".oneclient/last_good/config/a.json";

fn write(root: &Path, name: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, name).unwrap();
}

fn holds(root: &Path, name: &str) -> bool {
    std::fs::read(root.join(name)).is_ok_and(|bytes| bytes == name.as_bytes())
}

async fn reset(kind: ClusterKind) -> (std::path::PathBuf, ResetReport) {
    let _resets = RESETS.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(format!("Reset {kind:?}"), "1.21.1", GameLoader::Fabric)
                .kind(kind)
                .user_created(kind != ClusterKind::OneClient),
        )
        .await
        .unwrap();
    assert_eq!(cluster.uses_dedicated_dir(), kind != ClusterKind::OneClient);
    let game_dir = cluster.game_dir().unwrap();
    for name in ["config/a.json", COPY] {
        write(&game_dir, name);
    }
    write(&cluster.dir().unwrap(), "leftover.txt");

    let claim = ResetClaim::take(cluster.id).unwrap();
    let report = reset_cluster(&state, claim, None).await.unwrap();
    assert!(report.not_moved.is_empty(), "{:?}", report.not_moved);
    (game_dir, report)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dedicated_cluster_takes_its_kept_settings_into_the_backup() {
    let (game_dir, report) = reset(ClusterKind::Modded).await;
    let backup = report.backup_dir.unwrap();

    for name in ["config/a.json", COPY] {
        assert!(holds(&backup, name), "{name}");
    }
    assert!(!game_dir.join(".oneclient/last_good").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_game_dir_keeps_its_kept_settings() {
    let (game_dir, report) = reset(ClusterKind::OneClient).await;
    let backup = report.backup_dir.unwrap();

    for name in ["config/a.json", COPY] {
        assert!(holds(&game_dir, name), "{name}");
        assert!(!backup.join(name).exists(), "{name}");
    }
    assert!(holds(&backup, "leftover.txt"));
}
