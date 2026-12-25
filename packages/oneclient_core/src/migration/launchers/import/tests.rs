use super::*;

async fn touch(path: PathBuf) {
    polyio::create_dir_all(path.parent().unwrap())
        .await
        .unwrap();
    polyio::write(&path, path.to_string_lossy().as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn mods_screened_as_left_out_are_skipped_at_the_top_and_in_version_folders() {
    let tmp = polyio::tempdir().await.unwrap();
    let source = tmp.dir_path().join("source");
    let dest = tmp.dir_path().join("dest");
    let files = [
        "mods/1.20.1/bad.jar",
        "mods/1.20.1/good.jar",
        "mods/bad-top.jar",
        "mods/good-top.jar",
    ];
    for file in files {
        touch(source.join(file)).await;
    }
    let skip: HashSet<String> = scan_mod_jars(&source)
        .await
        .into_iter()
        .filter(|jar| {
            jar.path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("bad")
        })
        .map(|jar| jar.hash)
        .collect();
    assert_eq!(skip.len(), 2);

    let mut scanned = scan_content(&source).await;
    scanned.files.retain(|file| !skip.contains(&file.hash));
    let pack_file = dest.join("mods/1.20.1/bad.jar");
    touch(pack_file.clone()).await;
    let original = std::fs::read(&pack_file).unwrap();
    let mut report = ExternalImportReport::default();
    copy_loose(&scanned, &dest, &source, &skip, &mut report).await;

    let kept: Vec<String> = scanned
        .files
        .iter()
        .map(|file| {
            file.path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(kept, ["good-top.jar"]);
    assert_eq!(report.mods_left_out, 1);
    assert!(report.files_skipped.is_empty());
    assert_eq!(std::fs::read(&pack_file).unwrap(), original);
    assert_eq!(
        std::fs::read_dir(pack_file.parent().unwrap())
            .unwrap()
            .count(),
        2
    );
    assert!(dest.join("mods/1.20.1/good.jar").exists());
}

#[tokio::test]
async fn mod_jars_are_found_in_version_folders_and_named_by_their_path() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "mods/sodium.jar",
        "mods/legacy.zip",
        "mods/old.jar.disabled",
        "mods/1.20.1/nested.jar",
        "mods/1.20.1/bundle.zip",
        "mods/.index/sodium.jar",
        "mods/.connector/remapped.jar",
        "mods/a/b/c/d/deep.jar",
        "mods/a/b/c/d/e/too-deep.jar",
        "config/elsewhere.jar",
    ] {
        touch(root.join(file)).await;
    }

    let mut found: Vec<(String, bool)> = scan_mod_jars(root)
        .await
        .into_iter()
        .map(|jar| (jar.name, jar.enabled))
        .collect();
    found.sort();

    assert_eq!(
        found,
        [
            ("1.20.1/nested.jar".to_string(), true),
            ("a/b/c/d/deep.jar".to_string(), true),
            ("legacy.zip".to_string(), true),
            ("old.jar".to_string(), false),
            ("sodium.jar".to_string(), true),
        ]
    );
    assert!(scan_mod_jars(&root.join("missing")).await.is_empty());
}

#[tokio::test]
async fn the_mods_stamp_changes_only_when_the_mods_do() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    touch(root.join("mods/a.jar")).await;
    touch(root.join("config/settings.json")).await;

    let first = mod_files_stamp(&list_mod_files(root).await);
    assert_eq!(mod_files_stamp(&list_mod_files(root).await), first);

    touch(root.join("config/other.json")).await;
    assert_eq!(mod_files_stamp(&list_mod_files(root).await), first);

    touch(root.join("mods/1.20.1/b.jar")).await;
    assert_ne!(mod_files_stamp(&list_mod_files(root).await), first);
}

#[tokio::test]
async fn scan_splits_store_content_from_loose_files() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "mods/sodium.jar",
        "mods/old.jar.disabled",
        "mods/.index/sodium.pw.toml",
        "mods/notes.txt",
        "resourcepacks/faithful.zip",
        "resourcepacks/Folder Pack/pack.mcmeta",
        "shaderpacks/bsl.zip",
        "shaderpacks/bsl.zip.txt",
        "options.txt",
    ] {
        touch(root.join(file)).await;
    }

    let scanned = scan_content(root).await;

    let mut stored: Vec<(String, bool)> = scanned
        .files
        .iter()
        .map(|f| {
            (
                f.path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
                f.enabled,
            )
        })
        .collect();
    stored.sort();
    assert_eq!(
        stored,
        vec![
            ("mods/old.jar.disabled".to_string(), false),
            ("mods/sodium.jar".to_string(), true),
            ("resourcepacks/faithful.zip".to_string(), true),
            ("shaderpacks/bsl.zip".to_string(), true),
        ]
    );

    let mut loose: Vec<String> = scanned
        .loose
        .iter()
        .map(|(_, p)| p.to_string_lossy().replace('\\', "/"))
        .collect();
    loose.sort();
    assert_eq!(
        loose,
        vec![
            "mods/notes.txt".to_string(),
            "resourcepacks/Folder Pack".to_string(),
            "shaderpacks/bsl.zip.txt".to_string(),
        ]
    );
}

#[tokio::test]
async fn copy_tree_skips_excluded_and_lock_files() {
    let src = polyio::tempdir().await.unwrap();
    let dst = polyio::tempdir().await.unwrap();
    let (src, dst) = (src.dir_path(), dst.dir_path());
    for file in [
        "options.txt",
        "saves/World/level.dat",
        "saves/World/session.lock",
        "logs/latest.log",
    ] {
        touch(src.join(file)).await;
    }

    let mut skipped = Vec::new();
    copy_tree(src, dst, src, &["logs"], &mut skipped).await;

    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(dst.join("options.txt").is_file());
    assert!(dst.join("saves/World/level.dat").is_file());
    assert!(!dst.join("saves/World/session.lock").exists());
    assert!(!dst.join("logs").exists());
}

#[tokio::test]
async fn moving_into_an_existing_folder_keeps_its_nested_folders() {
    let src = polyio::tempdir().await.unwrap();
    let dst = polyio::tempdir().await.unwrap();
    let (src, dst) = (src.dir_path(), dst.dir_path());
    touch(src.join("kubejs/assets/pack/texture.png")).await;
    touch(src.join("logs/latest.log")).await;
    touch(src.join("Mods/unreviewed.jar")).await;
    touch(dst.join("kubejs/startup_scripts/main.js")).await;

    let mut skipped = Vec::new();
    move_tree(src, dst, &mut skipped).await;

    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(!dst.join("Mods/unreviewed.jar").exists());
    assert!(dst.join("kubejs/assets/pack/texture.png").is_file());
    assert!(dst.join("kubejs/startup_scripts/main.js").is_file());
    assert!(!dst.join("logs").exists());
}

#[tokio::test]
async fn copy_tree_reports_a_missing_source() {
    let src = polyio::tempdir().await.unwrap();
    let dst = polyio::tempdir().await.unwrap();
    let mut skipped = Vec::new();
    copy_tree(
        &src.dir_path().join("resourcepacks/Gone"),
        &dst.dir_path().join("resourcepacks/Gone"),
        src.dir_path(),
        &[],
        &mut skipped,
    )
    .await;
    assert_eq!(skipped, vec!["resourcepacks/Gone".to_string()]);
}

#[cfg(unix)]
#[tokio::test]
async fn copy_tree_follows_links_without_looping() {
    let shared = polyio::tempdir().await.unwrap();
    let src = polyio::tempdir().await.unwrap();
    let dst = polyio::tempdir().await.unwrap();
    touch(shared.dir_path().join("World/level.dat")).await;
    std::os::unix::fs::symlink(shared.dir_path(), src.dir_path().join("saves")).unwrap();
    // Points back at the instance itself
    std::os::unix::fs::symlink(src.dir_path(), src.dir_path().join("loop")).unwrap();

    let mut skipped = Vec::new();
    copy_tree(
        src.dir_path(),
        dst.dir_path(),
        src.dir_path(),
        &[],
        &mut skipped,
    )
    .await;

    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(dst.dir_path().join("saves/World/level.dat").is_file());
}

#[tokio::test]
async fn disabled_files_reach_the_store_under_their_real_name() {
    let src = polyio::tempdir().await.unwrap();
    let staging = polyio::tempdir().await.unwrap();
    touch(src.dir_path().join("mods/old.jar.DISABLED")).await;
    touch(src.dir_path().join("mods/live.jar")).await;

    let mut scanned = scan_content(src.dir_path()).await;
    stage_disabled(&mut scanned, staging.dir_path()).await;

    assert!(scanned.unreadable.is_empty());
    for file in &scanned.files {
        let name = file.import_path.file_name().unwrap().to_string_lossy();
        assert!(!name.to_ascii_lowercase().ends_with(".disabled"), "{name}");
        assert!(file.import_path.is_file());
    }
    let disabled = scanned.files.iter().find(|f| !f.enabled).unwrap();
    assert!(disabled.import_path.ends_with("old.jar"));
}

#[test]
fn only_what_could_not_be_read_stays_in_doubt() {
    let scanned = ScannedContent {
        unreadable: vec!["mods/Broken.jar.disabled".into(), "shaderpacks".into()],
        ..ScannedContent::default()
    };

    assert!(scanned.might_hold(ContentType::Mod, "broken.jar"));
    assert!(scanned.might_hold(ContentType::Shader, "anything.zip"));
    assert!(!scanned.might_hold(ContentType::Mod, "deleted.jar"));
    assert!(!scanned.might_hold(ContentType::ResourcePack, "broken.jar"));
}

#[test]
fn strip_disabled_only_strips_the_suffix() {
    assert_eq!(strip_disabled("a.jar.disabled"), "a.jar");
    assert_eq!(strip_disabled("a.jar.Disabled"), "a.jar");
    assert_eq!(strip_disabled("a.jar"), "a.jar");
    assert_eq!(strip_disabled(".disabled"), ".disabled");
}

#[test]
fn only_a_newer_recorded_java_is_pinned() {
    assert_eq!(
        java_plan(Some(21), Some(17), true, false),
        JavaPlan::Pin(21)
    );
    assert_eq!(
        java_plan(Some(17), Some(17), true, false),
        JavaPlan::Default
    );
    assert_eq!(java_plan(Some(8), Some(17), true, false), JavaPlan::Default);
    assert_eq!(java_plan(None, Some(17), true, false), JavaPlan::Default);
    assert_eq!(java_plan(Some(21), None, true, false), JavaPlan::Default);
    // Nothing to protect: a Forge 1.16.5 instance stays on Java 8
    assert_eq!(
        java_plan(Some(21), Some(8), false, false),
        JavaPlan::Default
    );
}

#[test]
fn improve_drops_the_arguments_a_pin_would_have_kept() {
    assert_eq!(
        java_plan(Some(17), Some(8), true, true),
        JavaPlan::DropArgs(17)
    );
    assert_eq!(java_plan(Some(17), Some(17), true, true), JavaPlan::Default);
    assert_eq!(java_plan(Some(17), Some(8), false, true), JavaPlan::Default);
}

#[test]
fn a_pinned_runtime_lands_in_the_profile() {
    let update = profile_update(&ExternalSettings::default(), Some("/jdk21/bin/java".into()));
    assert_eq!(update.java_path, Patch::Set("/jdk21/bin/java".to_string()));
    assert!(
        profile_update(&ExternalSettings::default(), None)
            .java_path
            .is_unchanged()
    );
}

#[test]
fn env_values_with_spaces_are_dropped() {
    let settings = ExternalSettings {
        env: vec![
            ("GOOD".into(), "1".into()),
            ("BAD".into(), "two words".into()),
        ],
        mem_max: Some(4096),
        ..Default::default()
    };
    let update = profile_update(&settings, None);
    assert_eq!(update.launch_env, Patch::Set("GOOD=1".to_string()));
    assert_eq!(update.mem_max, Patch::Set(4096));
    assert!(update.launch_args.is_unchanged());
}

#[test]
fn overlong_groups_are_not_tags() {
    let tags = valid_tags(&[
        "Modded".into(),
        "  ".into(),
        "A group name far too long to be a tag".into(),
    ]);
    assert_eq!(tags, vec!["Modded".to_string()]);
}
