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
async fn a_readopted_game_does_not_record_old_joins_twice() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let options = CreateClusterOptions::new("Readopt", "1.21.1", GameLoader::Fabric);
    let cluster = state.clusters.create(&global, options).await.unwrap();
    let db = &state.services.db;

    let log = oneclient_cluster::logs::cluster_output_log(&cluster).unwrap();
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let join = |host: &str| {
        let time = chrono::Local::now().format("%H:%M:%S");
        format!("[{time}] [Render thread/INFO]: Connecting to {host}, 25565\n")
    };
    std::fs::write(&log, join("one.example.com")).unwrap();

    let started_at = (chrono::Utc::now() - chrono::Duration::minutes(1)).to_rfc3339();
    session_dao::insert_session(
        db,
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
    session_dao::insert_server_join_at(
        db,
        &started_at,
        "one.example.com",
        Some(25565),
        &chrono::Utc::now().to_rfc3339(),
    )
    .await
    .unwrap();
    let pid = std::process::id();
    let pid_started_at = oneclient_core::game::process_start_time(pid).unwrap() as i64;
    session_dao::set_session_process(db, &started_at, Some(i64::from(pid)), Some(pid_started_at))
        .await
        .unwrap();

    recover(&state).await;
    assert!(state.games.is_running(cluster.id));
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut out = std::fs::File::options().append(true).open(&log).unwrap();
    out.write_all(join("two.example.com").as_bytes()).unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;

    let rows = session_dao::list_session_servers(db, &started_at)
        .await
        .unwrap();
    let mut hosts: Vec<&str> = rows.iter().map(|row| row.address.as_str()).collect();
    hosts.sort_unstable();
    assert_eq!(hosts, ["one.example.com", "two.example.com"]);
}
