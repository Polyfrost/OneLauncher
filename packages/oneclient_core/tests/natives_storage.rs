use oneclient_common::domain::GameLoader;
use oneclient_common::paths;
use oneclient_core::clusters::CreateClusterOptions;

const NATIVE: &str = if cfg!(windows) {
    "lwjgl.dll"
} else if cfg!(target_os = "macos") {
    "liblwjgl.dylib"
} else {
    "liblwjgl.so"
};

fn write(path: &std::path::Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![0u8; bytes]).unwrap();
}

#[tokio::test]
async fn leftovers_take_unused_natives_dirs_and_foreign_files() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();

    for (name, version, loader) in [
        ("Vanilla", "1.21.1", GameLoader::Vanilla),
        ("Feather", "1.21.4", GameLoader::Vanilla),
        ("Unresolved", "1.20.1", GameLoader::Fabric),
    ] {
        state
            .clusters
            .create(&global, CreateClusterOptions::new(name, version, loader))
            .await
            .unwrap();
    }

    let natives = paths::natives_dir().unwrap();
    let clean = natives.join("1.21.1");
    let foreign = natives.join("1.21.4");
    let unresolved = natives.join("1.20.1-0.16.0");
    let unresolved_foreign = natives.join("1.20.1-0.15.0");
    let unused = natives.join("1.19.2");

    write(&clean.join(NATIVE), 100);
    write(&clean.join(".extracted").join("org.lwjgl_lwjgl"), 40);
    write(&foreign.join(NATIVE), 100);
    write(&foreign.join(".extracted").join("org.lwjgl_lwjgl"), 40);
    write(&foreign.join("FeatherWebHelper.exe"), 1000);
    write(&foreign.join("locales").join("en-US.pak"), 1000);
    write(&unresolved.join(NATIVE), 100);
    write(&unresolved_foreign.join(NATIVE), 100);
    write(&unresolved_foreign.join("notes.txt"), 100);
    write(&unused.join(NATIVE), 100);

    let report = oneclient_core::storage::storage_report(&state)
        .await
        .unwrap();
    assert_eq!(
        report.unused_natives.files, 3,
        "one unresolved cluster no longer blocks the sweep"
    );
    assert_eq!(report.unused_natives.bytes, 100 + 2000 + 100);

    oneclient_core::storage::clean_cluster_leftovers(&state)
        .await
        .unwrap();

    assert!(
        clean.join(NATIVE).exists(),
        "a dir holding only natives is kept"
    );
    assert!(clean.join(".extracted").exists(), "its receipts are kept");
    assert!(
        foreign.join(NATIVE).exists(),
        "natives a cluster uses survive next to foreign files"
    );
    assert!(foreign.join(".extracted").join("org.lwjgl_lwjgl").exists());
    assert!(!foreign.join("FeatherWebHelper.exe").exists());
    assert!(
        !foreign.join("locales").exists(),
        "folders emptied of foreign files go too"
    );
    assert!(!unused.exists(), "a dir no cluster uses is removed");
    assert!(
        unresolved.exists(),
        "a cluster whose loader isn't resolved keeps its version's natives"
    );
    assert!(unresolved_foreign.join(NATIVE).exists());
    assert!(!unresolved_foreign.join("notes.txt").exists());
}
