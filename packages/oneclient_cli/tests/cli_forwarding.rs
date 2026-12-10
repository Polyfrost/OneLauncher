//! The real `oneclient` binary against a stand-in for the open app: this
//! test process owns the socket the way the app does and answers what the
//! binary forwards, so the wire, the exit codes and the output are the real ones
#![cfg(unix)]

use std::path::PathBuf;
use std::process::Output as Finished;
use std::time::Duration;

use oneclient_cli::Command;
use oneclient_cli::ipc::{self, Claim, Incoming, IpcCommand, Request};
use tokio::sync::mpsc::UnboundedReceiver;

/// Under `/tmp` rather than the platform temp dir: a unix socket path has to
/// stay under about 100 bytes and the socket sits deep inside the home
fn short_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(format!("/tmp/{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A home of our own, so the binary and this process find the same socket
/// and neither ever reaches a real OneClient
fn scratch_home() -> PathBuf {
    let home = short_dir("occ");
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: set before this test starts any other thread or reads a path
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::remove_var("XDG_DATA_HOME");
        std::env::remove_var("XDG_CONFIG_HOME");
    }
    home
}

async fn cli(home: &PathBuf, args: &[&str]) -> Finished {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_oneclient"));
    command
        .args(args)
        .env("HOME", home)
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env("ONECLIENT_DISABLE_AUTOUPDATE", "1")
        .env("NO_COLOR", "1")
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .expect("the CLI hung")
        .unwrap()
}

/// Answers the next command the binary forwards
async fn answer(
    inbox: &mut UnboundedReceiver<Incoming>,
    reply: impl FnOnce(Command, oneclient_cli::Output),
) {
    match tokio::time::timeout(Duration::from_secs(30), inbox.recv()).await {
        Ok(Some(Incoming::Run(command, output))) => reply(command, output),
        other => panic!("the CLI forwarded nothing to the app: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_run_in_the_open_app() {
    let home = scratch_home();
    let socket = oneclient_common::paths::ipc_socket().unwrap();
    assert!(
        socket.starts_with(&home),
        "the test must not touch a real socket"
    );

    let Claim::Primary(listener) = ipc::claim(&Request::Start(IpcCommand::Focus), |_| {}).await
    else {
        panic!("this process should own the scratch socket");
    };
    let mut inbox = ipc::take_inbox().unwrap();
    ipc::listen(listener, true);

    // A command the app finishes: its output and exit code come back
    let run = tokio::spawn({
        let home = home.clone();
        async move { cli(&home, &["ps"]).await }
    });
    answer(&mut inbox, |command, out| {
        assert!(matches!(command, Command::Ps), "{command:?}");
        out.line("nothing running here");
        out.exit(0);
    })
    .await;
    let done = run.await.unwrap();
    assert!(done.status.success(), "{done:?}");
    assert_eq!(
        String::from_utf8_lossy(&done.stdout).trim(),
        "nothing running here"
    );

    // A command the app refuses: the message goes to stderr and the exit code fails
    let run = tokio::spawn({
        let home = home.clone();
        async move { cli(&home, &["ps"]).await }
    });
    answer(&mut inbox, |_, out| out.fail("OneClient is still starting")).await;
    let done = run.await.unwrap();
    assert_eq!(done.status.code(), Some(1), "{done:?}");
    assert!(String::from_utf8_lossy(&done.stderr).contains("OneClient is still starting"));

    // The app goes away mid command: the CLI says so instead of claiming success
    let run = tokio::spawn({
        let home = home.clone();
        async move { cli(&home, &["ps"]).await }
    });
    answer(&mut inbox, |_, out| drop(out)).await;
    let done = run.await.unwrap();
    assert_eq!(done.status.code(), Some(1), "{done:?}");

    // A window request reaches the app's window queue
    let done = cli(&home, &["focus"]).await;
    assert!(done.status.success(), "{done:?}");
    match tokio::time::timeout(Duration::from_secs(5), inbox.recv()).await {
        Ok(Some(Incoming::Window(IpcCommand::Focus))) => {}
        other => panic!("focus never reached the app: {other:?}"),
    }

    // Output piped into a reader that stops early must not crash the CLI
    let run = tokio::spawn({
        let home = home.clone();
        async move {
            let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_oneclient"));
            command
                .arg("ps")
                .env("HOME", &home)
                .env("ONECLIENT_DISABLE_AUTOUPDATE", "1")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            let mut child = command.spawn().unwrap();
            drop(child.stdout.take());
            tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
                .await
                .unwrap()
                .unwrap()
        }
    });
    answer(&mut inbox, |_, out| {
        for n in 0..1000 {
            out.line(format!("line {n}"));
        }
        out.exit(0);
    })
    .await;
    let done = run.await.unwrap();
    assert_ne!(done.status.code(), Some(101), "the CLI panicked: {done:?}");

    ipc::release().await;
    assert!(!socket.exists());
    let _ = std::fs::remove_dir_all(&home);
}

/// With nobody owning the socket the binary runs the command itself and
/// lets go of the socket when it is done
#[tokio::test(flavor = "multi_thread")]
async fn a_cli_on_its_own_runs_headless_and_cleans_up() {
    let home = short_dir("ocs");
    let done = cli(&home, &["ps"]).await;
    assert_eq!(
        done.status.code(),
        Some(1),
        "nothing is set up yet: {done:?}"
    );
    assert!(String::from_utf8_lossy(&done.stderr).contains("not set up yet"));

    let done = cli(
        &home,
        &["setup", "--accept-terms", "--skip-import", "--skip-login"],
    )
    .await;
    assert!(done.status.success(), "{done:?}");
    let done = cli(&home, &["ps"]).await;
    assert!(done.status.success(), "{done:?}");
    assert!(
        String::from_utf8_lossy(&done.stdout).contains("No games are running"),
        "{done:?}"
    );
    let leftovers: Vec<_> = walk(&home)
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "sock"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "the socket outlived the CLI: {leftovers:?}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}
