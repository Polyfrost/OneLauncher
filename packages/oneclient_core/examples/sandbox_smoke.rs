//! Manual smoke test for game sandboxing. Run on a machine with bwrap and a JDK:
//!
//! `cargo run -p oneclient_core --example sandbox_smoke -- <java home> <work dir>`
//!
//! `<work dir>` must not be under /tmp (the sandbox cannot mount /tmp paths).
//! It starts a tiny Java program inside the sandbox that tries to read a file
//! outside the allowed folders, write inside the instance folder, write outside
//! it, and read a folder added through the allowed-folder list. The expected
//! output is printed at the end and the process exits non-zero on a mismatch.

use std::path::PathBuf;

use oneclient_core::game::sandbox::{self, SandboxRequest};

const PROBE: &str = r#"
import java.nio.file.*;
public class Probe {
    static String attempt(String label, Runnable r) {
        try { r.run(); return label + "=allowed"; }
        catch (Throwable t) { return label + "=denied"; }
    }
    public static void main(String[] a) {
        String outside = a[0], inst = a[1], extra = a[2];
        System.out.println("PROBE " + attempt("read_outside", () -> {
            try { Files.readString(Path.of(outside, "secret.txt")); } catch (Exception e) { throw new RuntimeException(e); } }));
        System.out.println("PROBE " + attempt("write_instance", () -> {
            try { Files.writeString(Path.of(inst, "ok.txt"), "x"); } catch (Exception e) { throw new RuntimeException(e); } }));
        System.out.println("PROBE " + attempt("write_outside", () -> {
            try { Files.writeString(Path.of(outside, "pwned.txt"), "x"); } catch (Exception e) { throw new RuntimeException(e); } }));
        System.out.println("PROBE " + attempt("write_extra", () -> {
            try { Files.writeString(Path.of(extra, "ok.txt"), "x"); } catch (Exception e) { throw new RuntimeException(e); } }));
        System.out.println("PROBE home=" + System.getProperty("user.home"));
    }
}
"#;

#[tokio::main]
async fn main() {
    if sandbox::run_helper() {
        return;
    }
    let mut args = std::env::args().skip(1);
    let java_home = PathBuf::from(args.next().expect("java home"));
    let work = PathBuf::from(args.next().expect("work dir"));

    let data = work.join("data");
    let instance = work.join("instance");
    let outside = work.join("outside");
    let extra = work.join("extra");
    let classes = work.join("classes");
    for dir in [
        &data,
        &instance,
        &outside,
        &extra,
        &classes,
        &data.join("libraries"),
        &data.join("metadata/versions"),
        &work.join("natives"),
        &work.join("assets"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    std::fs::write(classes.join("Probe.java"), PROBE).unwrap();
    let javac = java_home.join("bin/javac");
    assert!(
        std::process::Command::new(javac)
            .arg("-d")
            .arg(&classes)
            .arg(classes.join("Probe.java"))
            .status()
            .unwrap()
            .success()
    );

    oneclient_common::paths::set_data_dir(data.clone());

    let env = sandbox::check_available().await.expect("sandbox available");
    let log = work.join("game.log");
    let out = std::fs::File::create(&log).unwrap();
    let err = out.try_clone().unwrap();
    let request = SandboxRequest {
        java_exe: &java_home.join("bin/java"),
        jvm_args: vec!["-cp".into(), classes.display().to_string()],
        main_class: "Probe".into(),
        game_args: vec![
            outside.display().to_string(),
            instance.display().to_string(),
            extra.display().to_string(),
        ],
        env: vec![],
        instance_dir: &instance,
        natives: &work.join("natives"),
        assets: &work.join("assets"),
        extra_read_write: vec![extra.clone()],
        account: uuid::Uuid::new_v4(),
        access_token: "real-token",
    };
    let mut game = sandbox::spawn(&env, request, out, err)
        .await
        .expect("spawn");
    let status = game.child.wait().await.expect("wait");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let text = std::fs::read_to_string(&log).unwrap();
    println!("exit: {status}\n{text}");

    let expect = [
        "read_outside=denied",
        "write_instance=allowed",
        "write_outside=denied",
        "write_extra=allowed",
    ];
    let ok = expect.iter().all(|line| text.contains(line)) && !outside.join("pwned.txt").exists();
    println!("{}", if ok { "SMOKE OK" } else { "SMOKE FAILED" });
    std::process::exit(i32::from(!ok));
}
