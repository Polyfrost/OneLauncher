//! The pipe handover between real endpoints: one process owns the socket and
//! the others forward to it, the way the app and the CLI meet
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use oneclient_cli::Reply;
use oneclient_cli::ipc::{self, Claim, Incoming, IpcCommand, Request};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

/// Every test here shares the process's paths and ipc statics, so they run
/// one at a time inside one scratch launcher dir, never the user's own
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn socket() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("oc-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        oneclient_common::paths::set_launcher_dir(dir.clone());
        dir
    });
    let socket = oneclient_common::paths::ipc_socket().unwrap();
    assert!(
        socket.starts_with(dir),
        "the tests must not touch a real socket"
    );
    socket
}

async fn primary(request: &Request) -> ipc::Listener {
    match ipc::claim(request, |_| {}).await {
        Claim::Primary(listener) => listener,
        _ => panic!("nobody owned the socket, the first claim should bind it"),
    }
}

async fn claim(request: Request) -> (Claim, Vec<Reply>) {
    let mut replies = Vec::new();
    let claim = ipc::claim(&request, |reply| replies.push(reply)).await;
    (claim, replies)
}

#[tokio::test]
async fn the_first_claim_binds_and_the_next_one_is_forwarded() {
    let _serial = SERIAL.lock().await;
    let socket = socket();
    let mut inbox = ipc::take_inbox().unwrap();

    let listener = primary(&Request::Start(IpcCommand::Focus)).await;
    assert!(socket.exists());
    ipc::listen(listener, true);

    let (claim, replies) = claim(Request::Window(IpcCommand::Launch("pack".into()))).await;
    assert!(matches!(claim, Claim::Forwarded(0)), "{replies:?}");
    match tokio::time::timeout(Duration::from_secs(5), inbox.recv()).await {
        Ok(Some(Incoming::Window(IpcCommand::Launch(folder)))) => assert_eq!(folder, "pack"),
        other => panic!("the owner never got the launch: {other:?}"),
    }

    ipc::release().await;
    assert!(ipc::winding_down());
    assert!(
        !socket.exists(),
        "the owner removes its socket on the way out"
    );
}

#[tokio::test]
async fn an_idle_cli_hands_the_socket_to_the_app() {
    let _serial = SERIAL.lock().await;
    let socket = socket();

    let listener = primary(&Request::Start(IpcCommand::Focus)).await;
    ipc::allow_handover();
    ipc::listen(listener, false);

    let (claim, replies) = claim(Request::Start(IpcCommand::Focus)).await;
    let Claim::Primary(app) = claim else {
        panic!("the app should own the socket after the handover: {replies:?}");
    };
    assert!(ipc::winding_down(), "the CLI knows it gave the socket away");
    assert!(socket.exists());
    drop(app);
    assert!(!socket.exists());
}

#[tokio::test]
async fn a_stale_socket_is_replaced() {
    let _serial = SERIAL.lock().await;
    let socket = socket();
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    assert!(socket.exists(), "a crashed owner leaves its socket behind");

    let listener = primary(&Request::Start(IpcCommand::Focus)).await;
    drop(listener);
    assert!(!socket.exists());
}

/// An endpoint that answers every ask with `Released` but never lets go
async fn keeps_releasing(listener: UnixListener) {
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let reply = serde_json::to_string(&Reply::Released).unwrap() + "\n";
        stream.write_all(reply.as_bytes()).await.unwrap();
    }
}

#[tokio::test]
async fn an_endpoint_that_never_lets_go_is_not_waited_on_forever() {
    let _serial = SERIAL.lock().await;
    let socket = socket();
    let _ = std::fs::remove_file(&socket);
    let fake = tokio::spawn(keeps_releasing(UnixListener::bind(&socket).unwrap()));

    let claimed = tokio::time::timeout(
        Duration::from_secs(10),
        claim(Request::Start(IpcCommand::Focus)),
    )
    .await
    .expect("the claim kept retrying");
    assert!(matches!(claimed.0, Claim::Busy));

    fake.abort();
    let _ = std::fs::remove_file(&socket);
}
