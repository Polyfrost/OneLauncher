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

async fn session(state: &LauncherState, name: &str) -> (i64, String, PathBuf) {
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

async fn session_with_big_log(state: &LauncherState, name: &str) -> (i64, String, PathBuf) {
    let session = session(state, name).await;
    let mut out = std::io::BufWriter::new(std::fs::File::create(&session.2).unwrap());
    let line = b"[12:30:00] [Render thread/ERROR]: [SomeMod] Failed to render entity minecraft:zombie, skipping\n";
    for _ in 0..LOG_BYTES / line.len() {
        out.write_all(line).unwrap();
    }
    out.flush().unwrap();
    session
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

fn ago(minutes: i64) -> chrono::DateTime<chrono::Local> {
    chrono::Local::now() - chrono::Duration::minutes(minutes)
}

fn log_line(minutes: i64, text: &str) -> String {
    format!("[{}] {text}\n", ago(minutes).format("%H:%M:%S"))
}

async fn servers_after_recovery(recorded: &[(i64, &str)], log_lines: &[String]) -> Vec<String> {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let (_, started_at, log) = session(&state, "Recorded").await;

    std::fs::write(&log, log_lines.concat()).unwrap();
    for (minutes, host) in recorded {
        let joined_at = ago(*minutes).to_rfc3339();
        session_dao::insert_server_join_at(db, &started_at, host, Some(25565), &joined_at)
            .await
            .unwrap();
    }

    recover(&state).await;
    wait_until_closed(&state, &started_at).await;

    session_dao::list_session_servers(db, &started_at)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.address)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_join_in_the_log_drops_recorded_connect_attempts() {
    let rows = servers_after_recovery(
        &[(50, "cancelled.example.com"), (45, "a.example.com")],
        &[
            log_line(50, "[INFO]: Connecting to cancelled.example.com, 25565"),
            log_line(45, "[INFO]: Connecting to a.example.com, 25565"),
            log_line(44, "[INFO]: Joined multiplayer server a.example.com, 25565"),
        ],
    )
    .await;
    assert_eq!(rows, ["a.example.com"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shorter_log_with_a_confirmed_join_keeps_the_recorded_servers() {
    let recorded = [
        (50, "a.example.com"),
        (45, "b.example.com"),
        (40, "c.example.com"),
    ];
    let rows = servers_after_recovery(
        &recorded,
        &[
            log_line(30, "[INFO]: Connecting to other.example.com, 25565"),
            log_line(
                29,
                "[INFO]: Joined multiplayer server other.example.com, 25565",
            ),
        ],
    )
    .await;
    assert_eq!(rows, recorded.map(|(_, host)| host));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_game_running_through_a_restart_keeps_its_logged_server_times() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let (cluster_id, started_at, log) = session(&state, "Readopt").await;

    std::fs::write(
        &log,
        [
            log_line(50, "[INFO]: Connecting to a.example.com, 25565"),
            log_line(40, "[INFO]: Disconnected from server"),
            log_line(30, "[INFO]: Connecting to b.example.com, 25565"),
        ]
        .concat(),
    )
    .unwrap();
    session_dao::insert_server_join_at(
        db,
        &started_at,
        "a.example.com",
        Some(25565),
        &ago(50).to_rfc3339(),
    )
    .await
    .unwrap();

    let mut game = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .unwrap();
    let pid_started_at = oneclient_core::game::process_start_time(game.id()).unwrap();
    session_dao::set_session_process(
        db,
        &started_at,
        Some(i64::from(game.id())),
        Some(pid_started_at as i64),
    )
    .await
    .unwrap();

    recover(&state).await;
    assert!(state.games.is_active(cluster_id));
    game.kill().unwrap();
    game.wait().unwrap();
    wait_until_closed(&state, &started_at).await;

    let minutes = |from: &str, to: &str| {
        let at = |text| chrono::DateTime::parse_from_rfc3339(text).unwrap();
        (at(to) - at(from)).num_seconds().div_euclid(60)
    };
    let rows: Vec<_> = session_dao::list_session_servers(db, &started_at)
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            let left = row.disconnected_at.unwrap();
            (row.address, minutes(&row.joined_at, &left))
        })
        .collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].0, "a.example.com");
    assert!((9..=10).contains(&rows[0].1), "{rows:?}");
    assert_eq!(rows[1].0, "b.example.com");
    assert!((29..=31).contains(&rows[1].1), "{rows:?}");
}
