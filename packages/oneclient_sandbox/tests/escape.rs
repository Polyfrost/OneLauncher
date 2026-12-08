//! Starts a real process in the real sandbox and checks what it can reach

#![cfg(windows)]

use std::path::PathBuf;

use oneclient_sandbox::{SandboxPolicy, SpawnSpec};

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "oneclient-sandbox-escape-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn the_game_only_reaches_what_it_was_granted() {
    let root = scratch();
    let instance = root.join("instance");
    let runtime = root.join("runtime");
    let other = root.join("other-instance");
    for dir in [&instance, &runtime, &other, &instance.join("mods")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(runtime.join("lib.txt"), "runtime").unwrap();
    std::fs::write(runtime.join("store.jar"), "original").unwrap();
    std::fs::hard_link(runtime.join("store.jar"), instance.join("mods/store.jar")).unwrap();
    std::fs::write(other.join("secret.txt"), "other").unwrap();

    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap();
    let canary = home.join(format!("oneclient-canary-{}.txt", std::process::id()));
    std::fs::write(&canary, "canary").unwrap();

    let instance_id = 9_000_000 + i64::from(std::process::id() % 100_000);
    let policy = SandboxPolicy {
        instance_id,
        runtime: vec![runtime.clone()],
        read_write: vec![instance.clone()],
        home: instance.join(".oneclient/home"),
        temp: instance.join(".oneclient/tmp"),
        ..Default::default()
    };
    let prepared = oneclient_sandbox::prepare(&policy).await.unwrap();
    assert!(prepared.is_sandboxed());

    // one plain command per check: cmd.exe's batch and `dir` path searches
    // probe parent folders the sandbox rightly can't list
    let run = |line: String| {
        let prepared = &prepared;
        let root = root.clone();
        let instance = instance.clone();
        async move {
            let out_path = root.join("out.txt");
            let out = std::fs::File::create(&out_path).unwrap();
            let mut command = std::process::Command::new(r"C:\Windows\System32\cmd.exe");
            command
                .args(["/d", "/c"])
                .args(line.split(' '))
                .current_dir(&instance);
            let spec = SpawnSpec::from_command(&command, Some(out.try_clone().unwrap()), Some(out));
            let status = prepared.spawn(spec).unwrap().wait().await.unwrap();
            let output = std::fs::read_to_string(&out_path).unwrap_or_default();
            (status.success(), output)
        }
    };
    let p = |path: PathBuf| path.display().to_string();

    let canary_read = run(format!("type {}", p(canary.clone()))).await;
    let other_read = run(format!("type {}", p(other.join("secret.txt")))).await;
    let runtime_read = run(format!("type {}", p(runtime.join("lib.txt")))).await;
    let runtime_write = run(format!("echo x> {}", p(runtime.join("new.txt")))).await;
    let instance_write = run(format!("echo x> {}", p(instance.join("new.txt")))).await;
    let link_write = run(format!(
        "echo x>> {}",
        p(instance.join("mods").join("store.jar"))
    ))
    .await;

    let _ = std::fs::remove_file(&canary);
    oneclient_sandbox::forget_instance(instance_id);

    assert!(
        runtime_read.0,
        "could not read the runtime: {runtime_read:?}"
    );
    assert!(
        instance_write.0,
        "could not write the instance: {instance_write:?}"
    );
    assert!(!canary_read.0, "read the user profile: {canary_read:?}");
    assert!(!other_read.0, "read another instance: {other_read:?}");
    assert!(!runtime_write.0, "wrote the runtime: {runtime_write:?}");
    assert!(
        !link_write.0,
        "wrote a store file through a hardlink: {link_write:?}"
    );
    assert_eq!(
        std::fs::read_to_string(runtime.join("store.jar")).unwrap(),
        "original"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// Servers on this computer, such as a browser's remote-debugging port,
/// stay out of reach unless the instance's localhost setting is on
#[tokio::test(flavor = "multi_thread")]
async fn servers_on_this_computer_stay_out_of_reach() {
    let curl = PathBuf::from(r"C:\Windows\System32\curl.exe");
    if !curl.is_file() {
        eprintln!("skipping: no curl.exe");
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 1024]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
    });
    let reachable_outside = std::process::Command::new(&curl)
        .args(["-sS", "-o", "NUL", "-m", "5", &url])
        .status()
        .is_ok_and(|s| s.success());
    assert!(reachable_outside, "the test's own server isn't reachable");

    let dir = scratch();
    let instance_id = 9_300_000 + i64::from(std::process::id() % 100_000);
    let policy = SandboxPolicy {
        instance_id,
        read_write: vec![dir.clone()],
        home: dir.join("home"),
        temp: dir.join("tmp"),
        ..Default::default()
    };
    let prepared = oneclient_sandbox::prepare(&policy).await.unwrap();
    let out = std::fs::File::create(dir.join("out.txt")).unwrap();
    let mut command = std::process::Command::new(&curl);
    command
        .args(["-sS", "-o", "NUL", "-m", "5", &url])
        .current_dir(&dir);
    let spec = SpawnSpec::from_command(&command, Some(out.try_clone().unwrap()), Some(out));
    let reached = prepared
        .spawn(spec)
        .unwrap()
        .wait()
        .await
        .unwrap()
        .success();
    oneclient_sandbox::forget_instance(instance_id);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        !reached,
        "a sandboxed game reached a server on this computer"
    );
}

/// Installer processors run offline: the same program reaches the web from
/// a normal sandbox and not from an offline one
#[tokio::test(flavor = "multi_thread")]
async fn offline_sandboxes_have_no_network() {
    let curl = PathBuf::from(r"C:\Windows\System32\curl.exe");
    if !curl.is_file() {
        eprintln!("skipping: no curl.exe");
        return;
    }
    let root = scratch();
    let fetch = |offline: bool| {
        let root = root.clone();
        let curl = curl.clone();
        async move {
            let dir = root.join(if offline { "offline" } else { "online" });
            std::fs::create_dir_all(&dir).unwrap();
            let instance_id =
                9_100_000 + i64::from(std::process::id() % 100_000) * 2 + i64::from(offline);
            let policy = SandboxPolicy {
                instance_id,
                read_write: vec![dir.clone()],
                home: dir.join("home"),
                temp: dir.join("tmp"),
                offline,
                ..Default::default()
            };
            let prepared = oneclient_sandbox::prepare(&policy).await.unwrap();
            let out = std::fs::File::create(dir.join("out.txt")).unwrap();
            let mut command = std::process::Command::new(&curl);
            command
                .args(["-sS", "-o", "NUL", "-m", "10", "https://example.com/"])
                .current_dir(&dir);
            let spec = SpawnSpec::from_command(&command, Some(out.try_clone().unwrap()), Some(out));
            let status = prepared.spawn(spec).unwrap().wait().await.unwrap();
            oneclient_sandbox::forget_instance(instance_id);
            status.success()
        }
    };
    if !fetch(false).await {
        eprintln!("skipping: no network here");
        let _ = std::fs::remove_dir_all(root);
        return;
    }
    assert!(!fetch(true).await, "an offline sandbox reached the network");
    let _ = std::fs::remove_dir_all(root);
}

/// The launcher finds the game's connections by its AppContainer, so a
/// process the game started some other way is still counted
#[tokio::test(flavor = "multi_thread")]
async fn the_game_s_connections_are_found_by_its_container() {
    let curl = PathBuf::from(r"C:\Windows\System32\curl.exe");
    if !curl.is_file() {
        eprintln!("skipping: no curl.exe");
        return;
    }
    // reserved for documentation: nothing answers, so the connection stays
    // half open while curl waits
    let server: std::net::SocketAddr = "192.0.2.1:25565".parse().unwrap();
    let dir = scratch();
    let instance_id = 9_400_000 + i64::from(std::process::id() % 100_000);
    let policy = SandboxPolicy {
        instance_id,
        read_write: vec![dir.clone()],
        home: dir.join("home"),
        temp: dir.join("tmp"),
        ..Default::default()
    };
    let prepared = oneclient_sandbox::prepare(&policy).await.unwrap();
    let sid = prepared
        .app_container_sid
        .clone()
        .expect("a sandboxed game has a container");
    let mut command = std::process::Command::new(&curl);
    command
        .args(["-sS", "-o", "NUL", "-m", "10", &format!("http://{server}/")])
        .current_dir(&dir);
    let mut child = prepared
        .spawn(SpawnSpec::from_command(&command, None, None))
        .unwrap();

    let mut found = false;
    for _ in 0..50 {
        // no process of ours: only the container can match
        let connections = oneclient_sandbox::connections::game_connections(u32::MAX, Some(&sid))
            .expect("Windows lists connections");
        if connections.iter().any(|c| c.remote == server) {
            found = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
    oneclient_sandbox::forget_instance(instance_id);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        found,
        "the sandboxed process's connection wasn't found by its container"
    );
}

/// The child half of the test below: uses a handle after closing it, as a
/// library racing another thread over a socket does
#[test]
fn use_a_closed_handle() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(
            attributes: *const u8,
            manual: i32,
            initial: i32,
            name: *const u16,
        ) -> isize;
        fn CloseHandle(handle: isize) -> i32;
        fn SetEvent(handle: isize) -> i32;
    }
    let Ok(out) = std::env::var("ONECLIENT_STALE_HANDLE_OUT") else {
        return;
    };
    // SAFETY: plain kernel calls on a handle this test owns, then on the
    // stale value, which only fails or raises
    unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
        assert_ne!(event, 0);
        CloseHandle(event);
        SetEvent(event);
        CloseHandle(event);
    }
    std::fs::write(out, "survived").unwrap();
}

#[tokio::test]
async fn a_stale_handle_does_not_kill_the_game() {
    let dir = scratch();
    let instance_id = 9_500_000 + i64::from(std::process::id() % 100_000);
    let policy = SandboxPolicy {
        instance_id,
        read_write: vec![dir.clone()],
        home: dir.join("home"),
        temp: dir.join("tmp"),
        ..Default::default()
    };
    let prepared = oneclient_sandbox::prepare(&policy).await.unwrap();
    // the container can't read the build folder, so it runs a copy of us
    let exe = dir.join("stale-handle.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let out = dir.join("out.txt");
    let mut command = std::process::Command::new(&exe);
    command
        .args(["use_a_closed_handle", "--exact"])
        .env("ONECLIENT_STALE_HANDLE_OUT", &out)
        .current_dir(&dir);
    let mut child = prepared
        .spawn(SpawnSpec::from_command(&command, None, None))
        .unwrap();
    let status = child.wait().await.unwrap();
    let written = std::fs::read_to_string(&out).unwrap_or_default();
    oneclient_sandbox::forget_instance(instance_id);
    let _ = std::fs::remove_dir_all(&dir);

    assert!(status.success(), "{status:?}");
    assert_eq!(written, "survived");
}
