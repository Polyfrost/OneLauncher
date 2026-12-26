use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oneclient_common::domain::GameLoader;
use oneclient_core::LauncherState;
use oneclient_core::clusters::CreateClusterOptions;
use oneclient_db::dao::game_session as session_dao;
use oneclient_db::models::NewGameSession;
use oneclient_events::{Event, EventBus, EventReceiver, LaunchStage, Notification};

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

const JAVA_CRASH: &str = "[12:30:00] [main/INFO]: Loading Minecraft\nException in thread \"main\" java.lang.UnsatisfiedLinkError: no awt in java.library.path\n";

async fn state_with_events() -> (Arc<LauncherState>, EventReceiver) {
    let mut state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let (events, receiver) = EventBus::channel();
    Arc::get_mut(&mut state).unwrap().services.events = events;
    (state, receiver)
}

/// The vendor has no provider, so a repair fails before it reaches the network
async fn session_on_damaged_java(
    state: &LauncherState,
    name: &str,
    log: &str,
    pid: Option<u32>,
) -> String {
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, "1.8.9", GameLoader::Forge),
        )
        .await
        .unwrap();
    let log_path = oneclient_cluster::logs::cluster_output_log(&cluster).unwrap();
    std::fs::create_dir_all(log_path.parent().unwrap()).unwrap();
    std::fs::write(&log_path, log).unwrap();

    let bin = oneclient_common::paths::java_dir()
        .unwrap()
        .join(format!("{name}-jdk"))
        .join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let java = bin.join("java");
    std::fs::write(&java, b"").unwrap();
    let java_path = java.to_string_lossy().into_owned();
    oneclient_db::dao::java::insert(
        &state.services.db,
        &java_path,
        8,
        "1.8.0_412",
        "No Such Vendor",
        "x64",
        true,
        1,
    )
    .await
    .unwrap();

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
    session_dao::set_session_process(
        &state.services.db,
        &started_at,
        pid.map(i64::from),
        pid.and_then(oneclient_core::game::process_start_time)
            .map(|at| at as i64),
        &java_path,
    )
    .await
    .unwrap();
    started_at
}

fn repair_attempts(events: &mut EventReceiver) -> usize {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| {
            matches!(event, Event::Notification(Notification::Message(message))
                if message.title == "Could not repair Java")
        })
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_java_crash_while_the_launcher_was_closed_is_repaired() {
    let (state, mut events) = state_with_events().await;
    for (name, log) in [
        ("ClosedCrash", JAVA_CRASH),
        ("ClosedSilent", "Error: missing `server' JVM\n"),
    ] {
        session_on_damaged_java(&state, name, log, None).await;

        let recovery = oneclient_core::game::recover_sessions(&state).await;
        recovery.unwrap().await.unwrap();

        assert_eq!(repair_attempts(&mut events), 1, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clean_exit_while_the_launcher_was_closed_repairs_nothing() {
    let (state, mut events) = state_with_events().await;
    let log = format!("{JAVA_CRASH}[12:45:00] [Client thread/INFO]: Stopping!\n");
    session_on_damaged_java(&state, "ClosedClean", &log, None).await;

    let recovery = oneclient_core::game::recover_sessions(&state).await;
    recovery.unwrap().await.unwrap();

    assert_eq!(repair_attempts(&mut events), 0);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_java_crash_after_a_launcher_restart_is_repaired() {
    let (state, mut events) = state_with_events().await;
    let mut game = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .unwrap();
    let started_at =
        session_on_damaged_java(&state, "RestartCrash", JAVA_CRASH, Some(game.id())).await;

    recover(&state).await;
    assert_eq!(state.games.running_ids().len(), 1);
    game.kill().unwrap();
    game.wait().unwrap();
    wait_until_closed(&state, &started_at).await;

    let deadline = Instant::now() + Duration::from_secs(30);
    while repair_attempts(&mut events) == 0 {
        assert!(Instant::now() < deadline, "Java was never repaired");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
