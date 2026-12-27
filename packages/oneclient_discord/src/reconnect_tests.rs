use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};

use super::*;

fn read_frame(stream: &mut UnixStream) -> String {
    let mut header = [0; 8];
    stream.read_exact(&mut header).unwrap();
    let length = u32::from_le_bytes(header[4..].try_into().unwrap());
    let mut body = vec![0; length as usize];
    stream.read_exact(&mut body).unwrap();
    String::from_utf8(body).unwrap()
}

fn accept(listener: &UnixListener) -> UnixStream {
    let (mut stream, _) = listener.accept().unwrap();
    read_frame(&mut stream);
    stream.write_all(&[1, 0, 0, 0, 2, 0, 0, 0]).unwrap();
    stream.write_all(b"{}").unwrap();
    stream
}

#[test]
fn a_restarted_discord_gets_the_presence_back() {
    let dir = std::env::temp_dir().join(format!("oc-rpc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    unsafe {
        std::env::remove_var("SNAP");
        std::env::set_var("XDG_RUNTIME_DIR", &dir);
    }
    let listener = UnixListener::bind(dir.join("discord-ipc-0")).unwrap();

    let discord = std::thread::spawn(move || {
        let mut first = accept(&listener);
        assert!(read_frame(&mut first).contains("SET_ACTIVITY"));
        drop(first);
        let mut second = accept(&listener);
        read_frame(&mut second)
    });

    let mut worker = Worker::new(true, Box::new(|| {}));
    worker.publish();
    assert!(worker.connected);
    assert_eq!(worker.poll_interval(), LIVENESS_POLL);

    worker.next_attempt = Instant::now();
    while worker.connected {
        std::thread::sleep(Duration::from_millis(10));
        worker.publish();
    }
    assert!(worker.next_attempt <= Instant::now());

    worker.publish();
    assert!(worker.connected);
    assert!(discord.join().unwrap().contains("SET_ACTIVITY"));

    std::fs::remove_dir_all(&dir).unwrap();
}
