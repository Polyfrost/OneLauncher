use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oneclient_common::domain::GameLoader;
use oneclient_core::LauncherState;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_db::dao::game_session as session_dao;
use oneclient_db::models::NewGameSession;
use oneclient_events::LaunchStage;

const LOG_BYTES: usize = 64 << 20;

async fn session_with_big_log(state: &LauncherState, name: &str) -> (i64, String, PathBuf) {
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();

    let log = oneclient_cluster::logs::cluster_output_log(&cluster).unwrap();
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&log).unwrap());
    let line = b"[12:30:00] [Render thread/ERROR]: [SomeMod] Failed to render entity minecraft:zombie, skipping\n";
    for _ in 0..LOG_BYTES / line.len() {
        out.write_all(line).unwrap();
    }
    out.flush().unwrap();

    let started_at = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    session_dao::insert_session(
        &state.services.db,
        &NewGameSession {
            cluster_id: cluster.id,
            started_at: &started_at,
            ram_allocated_mb: 4096,
            mods_enabled: 0,
            java_vendor: None,
            java_version: None,
        },
    )
    .await
    .unwrap();

    (cluster.id, started_at, log)
}

async fn is_unfinished(state: &LauncherState, started_at: &str) -> bool {
    session_dao::unfinished_sessions(&state.services.db)
        .await
        .unwrap()
        .iter()
        .any(|session| session.started_at == started_at)
}

async fn wait_until_closed(state: &LauncherState, started_at: &str) {
    let deadline = Instant::now() + Duration::from_secs(300);
    while is_unfinished(state, started_at).await {
        assert!(Instant::now() < deadline, "session never closed");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn recover(state: &Arc<LauncherState>) -> Duration {
    let started = Instant::now();
    oneclient_core::game::recover_sessions(state).await;
    started.elapsed()
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_does_not_wait_for_a_big_session_log() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster_id, started_at, log) = session_with_big_log(&state, "Startup").await;

    let took = recover(&state).await;
    assert!(
        is_unfinished(&state, &started_at).await,
        "recover_sessions waited for the log replay ({took:?})"
    );

    let replay_started = Instant::now();
    wait_until_closed(&state, &started_at).await;
    println!(
        "recover_sessions returned in {took:?}, session closed {:?} later",
        replay_started.elapsed()
    );
    assert!(!state.games.is_active(cluster_id));
    std::fs::remove_file(log).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn relaunch_during_recovery_keeps_the_new_game() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster_id, started_at, log) = session_with_big_log(&state, "Relaunch").await;

    recover(&state).await;
    assert!(is_unfinished(&state, &started_at).await);
    state.games.set_stage(cluster_id, LaunchStage::Running);

    wait_until_closed(&state, &started_at).await;
    assert_eq!(state.games.stage(cluster_id), Some(LaunchStage::Running));
    std::fs::remove_file(log).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovered_session_keeps_copies_of_the_settings() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (cluster_id, started_at, log) = session_with_big_log(&state, "Copies").await;
    let game_dir = state
        .clusters
        .get(cluster_id)
        .await
        .unwrap()
        .game_dir()
        .unwrap();
    std::fs::create_dir_all(&game_dir).unwrap();
    std::fs::write(game_dir.join("hotbar.nbt"), b"bar").unwrap();

    recover(&state).await;
    wait_until_closed(&state, &started_at).await;

    let copy = game_dir.join(".oneclient/last_good/hotbar.nbt");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !copy.exists() {
        assert!(Instant::now() < deadline, "no copy was kept");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(std::fs::read(copy).unwrap(), b"bar");
    std::fs::remove_file(log).unwrap();
}
