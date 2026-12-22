use oneclient_core::recovery::reset_database;
use oneclient_core::settings::store::load_settings;

#[tokio::test]
async fn a_reset_unlinks_shares_and_turns_cloud_sync_off() {
    let scratch = polyio::testing::ScratchDir::new("replace-database");
    let dir = scratch.path();
    oneclient_common::paths::set_launcher_dir(dir.to_path_buf());
    std::fs::create_dir_all(dir.join("sync")).unwrap();
    std::fs::create_dir_all(dir.join("shares")).unwrap();
    let keyed = [
        "sync/state.json",
        "sync/settings.json",
        "shares/published.json",
        "shares/linked.json",
    ];
    for file in keyed {
        std::fs::write(dir.join(file), file).unwrap();
    }
    std::fs::write(
        dir.join("settings.json"),
        r#"{"cloud_sync":true,"theme":"light"}"#,
    )
    .unwrap();
    let database = oneclient_common::paths::database_file().unwrap();
    std::fs::write(&database, "database").unwrap();

    let replaced = reset_database(&database).await.unwrap();

    assert!(replaced.cloud_sync_stopped);
    assert!(replaced.previous.is_some_and(|path| path.exists()));
    let settings = load_settings(None).await;
    assert_eq!(settings.cloud_sync, None);
    assert_eq!(settings.theme, "light");
    for file in keyed {
        let file = dir.join(file);
        assert!(!file.exists());
        let kept = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains("replaced"))
            .count();
        assert_eq!(kept, 2);
    }
}
