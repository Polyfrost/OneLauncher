use super::*;

#[tokio::test]
async fn conflicting_personal_files_keep_the_original_once_even_on_repeat_import() {
    let temp = polyio::tempdir().await.unwrap();
    let src = temp.dir_path().join("source");
    let dst = temp.dir_path().join("target");
    let files = [
        "screenshots/shot.png",
        "schematics/farm.litematic",
        "maps/server/region/data.bin",
        "optionsof.txt",
        "servers.dat_old",
        "options.txt",
        "servers.dat",
    ];
    for file in files {
        touch(src.join(file)).await;
        touch(dst.join(file)).await;
    }
    let mut skipped = Vec::new();
    for _ in 0..2 {
        copy_tree(&src, &dst, &src, &[], &mut skipped).await;
    }
    assert!(skipped.is_empty(), "{skipped:?}");
    for file in files {
        let target = dst.join(file);
        let name = target.file_name().unwrap().to_string_lossy();
        let backups: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|entry| {
                let entry = entry.file_name();
                let entry = entry.to_string_lossy();
                entry.starts_with(&format!("{name}.")) && entry.ends_with(".bak")
            })
            .collect();
        assert_eq!(backups.len(), 1, "{file}");
        assert_eq!(
            std::fs::read_to_string(backups[0].path()).unwrap(),
            target.to_string_lossy()
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            src.join(file).to_string_lossy()
        );
    }
}

#[tokio::test]
async fn existing_world_is_never_combined_with_incoming_world() {
    let temp = polyio::tempdir().await.unwrap();
    let src = temp.dir_path().join("source");
    let dst = temp.dir_path().join("target");
    touch(src.join("saves/World/level.dat")).await;
    touch(src.join("saves/World/region/new.mca")).await;
    touch(dst.join("saves/World/level.dat")).await;
    touch(src.join("options.txt")).await;
    touch(dst.join("options.txt")).await;
    let original = polyio::read(dst.join("saves/World/level.dat"))
        .await
        .unwrap();
    let mut skipped = Vec::new();
    copy_tree(&src, &dst, &src, &[], &mut skipped).await;
    assert_eq!(skipped, ["saves/World"]);
    assert_eq!(
        polyio::read(dst.join("saves/World/level.dat"))
            .await
            .unwrap(),
        original
    );
    assert!(!dst.join("saves/World/region/new.mca").exists());
    let backup = std::fs::read_dir(&dst)
        .unwrap()
        .flatten()
        .find(|e| e.path().extension().is_some_and(|ext| ext == "bak"))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(backup.path()).unwrap(),
        dst.join("options.txt").to_string_lossy()
    );
    assert_eq!(
        polyio::read(dst.join("options.txt")).await.unwrap(),
        polyio::read(src.join("options.txt")).await.unwrap()
    );
}

#[test]
fn leaving_maps_behind_also_excludes_maps_in_mods() {
    let mut scan = ScannedContent::default();
    scan.loose
        .push(("source".into(), "mods/mamiyaotaru".into()));
    let mut parts = PartSet::all();
    parts.remove(Part::MapData);
    scan.keep_parts(parts);
    assert!(scan.loose.is_empty());
}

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
        .filter(|jar| jar.path.to_string_lossy().contains("bad"))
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
async fn failed_nested_mod_check_never_removes_a_pack_file() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let jar = root.join("mods/1.20.1/deleted.jar");
    touch(jar.clone()).await;
    let scanned = scan_content(root).await;
    let skip = HashSet::from([polyio::sha1_file(&jar).await.unwrap()]);
    std::fs::remove_file(&jar).unwrap();
    let mut filter = CopyFilter {
        mod_hashes: Some(&skip),
        ..Default::default()
    };
    assert!(filter.omit_mod(&jar).await.is_err());
    let dest = root.join("target");
    let existing = dest.join("mods/1.20.1/deleted.jar");
    touch(existing.clone()).await;
    std::fs::remove_dir(jar.parent().unwrap()).unwrap();
    let mut report = ExternalImportReport::default();
    copy_loose(&scanned, &dest, root, &skip, &mut report).await;
    assert_eq!(report.files_skipped, ["mods/1.20.1"]);
    assert!(existing.is_file());
}

#[tokio::test]
async fn stale_handoffs_never_transfer_with_other_files() {
    for moving in [false, true] {
        let src = polyio::tempdir().await.unwrap();
        let dst = polyio::tempdir().await.unwrap();
        let (src, dst) = (src.dir_path(), dst.dir_path());
        touch(src.join("oneclient/client-import/lunar.json")).await;
        touch(src.join("oneclient/keep.txt")).await;
        let mut skipped = Vec::new();
        if moving {
            move_tree(src, dst, &mut skipped).await;
        } else {
            copy_tree(src, dst, src, &[], &mut skipped).await;
        }
        assert!(skipped.is_empty());
        assert!(dst.join("oneclient/keep.txt").is_file());
        assert!(!dst.join("oneclient/client-import").exists());
    }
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

fn layered_instance(root: &Path) -> ExternalInstance {
    ExternalInstance {
        launcher: super::super::ExternalLauncher::Lunar,
        id: "p".into(),
        name: "Profile".into(),
        game_dir: root.join("profile"),
        mc_version: "1.21.11".into(),
        loader: oneclient_common::domain::GameLoader::Fabric,
        loader_version: None,
        icon: None,
        notes: None,
        groups: Vec::new(),
        played_secs: 0,
        settings: ExternalSettings::default(),
        linked_pack: None,
        unsupported_loader: None,
        skipped_parts: Vec::new(),
        layout: super::super::GameLayout {
            content_dirs: vec![
                (ContentType::Mod, root.join("profile/mods/fabric-1.21.11")),
                (ContentType::Shader, root.join("profile/shaders")),
            ],
            shared_dir: Some(root.join("shared")),
            exclude: vec!["logs".into(), "*.mrpack".into()],
            fallback_files: vec![(root.join("shared/feather/opts.txt"), "options.txt".into())],
            settings_dir: None,
        },
        hints: super::super::ImportHints::default(),
    }
}

#[tokio::test]
async fn layered_profiles_lay_their_own_files_over_the_shared_folder() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "shared/saves/World/level.dat",
        "shared/servers.dat",
        "shared/config/shared.json",
        "shared/mods/vanilla-launcher-mod.jar",
        "shared/launcher_accounts.json",
        "shared/launcher_msa_credentials.bin",
        "shared/feather/opts.txt",
        "shared/shaders/wrong.zip",
        "profile/servers.dat",
        "profile/logs/latest.log",
        "profile/pack.mrpack",
        "profile/mods/fabric-1.21.11/sodium.jar",
        "profile/mods/fabric-1.21.11/dependencies/lib.jar",
        "profile/shaders/bsl.zip",
        "profile/accounts.json",
    ] {
        touch(root.join(file)).await;
    }
    let instance = layered_instance(root);
    let dest = root.join("dest");

    let scanned = scan_instance(&instance).await;
    let found: Vec<(ContentType, String)> = scanned
        .files
        .iter()
        .map(|f| {
            (
                f.content_type,
                f.path.file_name().unwrap().to_string_lossy().into_owned(),
            )
        })
        .collect();
    assert!(found.contains(&(ContentType::Mod, "sodium.jar".into())));
    assert!(found.contains(&(ContentType::Shader, "bsl.zip".into())));
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(scanned.loose.is_empty(), "{:?}", scanned.loose);

    let mut skipped = Vec::new();
    copy_game(
        &instance,
        &dest,
        &PartSet::all().copy_plan(),
        true,
        &mut skipped,
    )
    .await;
    assert!(skipped.is_empty(), "{skipped:?}");

    assert!(dest.join("saves/World/level.dat").is_file());
    assert!(dest.join("config/shared.json").is_file());
    assert!(dest.join("options.txt").is_file());
    let servers = polyio::read_to_string(dest.join("servers.dat"))
        .await
        .unwrap();
    assert!(servers.contains("profile"), "the profile's own file wins");
    for left_out in [
        "mods",
        "shaders",
        "logs",
        "pack.mrpack",
        "launcher_accounts.json",
        "launcher_msa_credentials.bin",
        "accounts.json",
        "feather",
    ] {
        assert!(
            !dest.join(left_out).exists(),
            "{left_out} should stay behind"
        );
    }
    assert!(
        root.join("profile/servers.dat").is_file(),
        "a layered profile is copied, never moved"
    );
}

fn main_plan(parts: PartSet) -> CopyPlan {
    parts.for_destination(true).copy_plan()
}

#[tokio::test]
async fn merging_keeps_only_the_players_game() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "shared/saves/World/level.dat",
        "shared/config/other-client.json",
        "shared/screenshots/a.png",
        "profile/options.txt",
        "profile/config/mod.json",
        "profile/config/worldedit/schematics/house.schem",
        "profile/xaero/world-map/Multiplayer_hypixel/region.zip",
        "profile/journeymap/data/sp/World/waypoints.json",
        "profile/replay_recordings/a.mcpr",
        "profile/schematics/base.litematic",
        "profile/mods/mamiyaotaru/voxelmap/hypixel.points",
        "profile/mods/fabric-1.21.11/sodium.jar",
        "profile/unknown-mod-folder/data.bin",
    ] {
        touch(root.join(file)).await;
    }
    let instance = layered_instance(root);
    let dest = root.join("dest");

    let mut skipped = Vec::new();
    copy_game(
        &instance,
        &dest,
        &main_plan(PartSet::all()),
        false,
        &mut skipped,
    )
    .await;

    assert!(dest.join("saves/World/level.dat").is_file());
    assert!(dest.join("screenshots/a.png").is_file());
    assert!(dest.join("options.txt").is_file());
    // Map data, replays and builds come into OneClient's versions too
    assert!(
        dest.join("xaero/world-map/Multiplayer_hypixel/region.zip")
            .is_file()
    );
    assert!(
        dest.join("journeymap/data/sp/World/waypoints.json")
            .is_file()
    );
    assert!(dest.join("replay_recordings/a.mcpr").is_file());
    assert!(dest.join("schematics/base.litematic").is_file());
    assert!(
        dest.join("config/worldedit/schematics/house.schem")
            .is_file()
    );
    assert!(
        dest.join("mods/mamiyaotaru/voxelmap/hypixel.points")
            .is_file()
    );
    // Never the other client's mods, their settings or unknown files
    assert!(!dest.join("config/mod.json").exists());
    assert!(!dest.join("config/other-client.json").exists());
    assert!(!dest.join("mods/fabric-1.21.11").exists());
    assert!(!dest.join("unknown-mod-folder").exists());
}

#[tokio::test]
async fn parts_left_out_stay_behind() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "shared/saves/World/level.dat",
        "shared/screenshots/a.png",
        "shared/servers.dat",
        "profile/options.txt",
        "profile/config/mod.json",
        "profile/config/worldedit/schematics/house.schem",
        "profile/flashback/replays/a.zip",
        "profile/flashback/config.json",
    ] {
        touch(root.join(file)).await;
    }
    let instance = layered_instance(root);
    let mut parts = PartSet::all();
    parts.remove(Part::Worlds);
    parts.remove(Part::Screenshots);

    let merged = root.join("merged");
    let mut skipped = Vec::new();
    copy_game(&instance, &merged, &main_plan(parts), false, &mut skipped).await;
    assert!(!merged.join("saves").exists());
    assert!(!merged.join("screenshots").exists());
    assert!(merged.join("servers.dat").is_file());
    assert!(merged.join("options.txt").is_file());

    let own = root.join("own");
    let mut settings_out = PartSet::all();
    settings_out.remove(Part::Settings);
    settings_out.remove(Part::Servers);
    settings_out.remove(Part::Schematics);
    settings_out.remove(Part::Replays);
    copy_game(
        &instance,
        &own,
        &settings_out.for_destination(false).copy_plan(),
        false,
        &mut skipped,
    )
    .await;
    assert!(own.join("saves/World/level.dat").is_file());
    assert!(!own.join("options.txt").exists());
    assert!(!own.join("servers.dat").exists());
    assert!(own.join("config/mod.json").is_file());
    assert!(
        !own.join("config/worldedit/schematics").exists(),
        "a build left out stays behind even inside the mod settings"
    );
    assert!(own.join("flashback/config.json").is_file());
    assert!(!own.join("flashback/replays").exists());

    // Without "Other files", only what a part names comes along
    let tidy = root.join("tidy");
    let mut known_only = PartSet::all();
    known_only.remove(Part::Other);
    known_only.remove(Part::ModSettings);
    copy_game(
        &instance,
        &tidy,
        &known_only.for_destination(false).copy_plan(),
        false,
        &mut skipped,
    )
    .await;
    assert!(tidy.join("options.txt").is_file());
    assert!(tidy.join("flashback/replays/a.zip").is_file());
    assert!(!tidy.join("flashback/config.json").exists());
    assert!(!tidy.join("config/mod.json").exists());
    assert!(
        tidy.join("config/worldedit/schematics/house.schem")
            .is_file()
    );
}

#[test]
fn content_follows_the_parts_chosen() {
    let mut parts = PartSet::all();
    parts.remove(Part::Mods);
    parts.remove(Part::ResourcePacks);
    parts.remove(Part::Shaders);
    assert!(!parts.wants(ContentType::Mod));
    assert!(!parts.wants(ContentType::ResourcePack));
    assert!(!parts.wants(ContentType::Shader));
    assert!(parts.wants(ContentType::DataPack));
    let everything = PartSet::all().copy_plan();
    assert!(everything.exclude.is_empty() && everything.skip.is_empty());
}

#[tokio::test]
async fn other_launchers_sign_ins_never_come_along() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let game = root.join("game");
    for file in [
        "options.txt",
        "saves/World/level.dat",
        "TlauncherProfiles.json",
        "tlauncher_profiles.json",
        "account.txt",
        "accounts.dat",
        "launcher_profile.dat",
        ".auth_cache.json",
        "launcher-tokens.json",
        "hmcl.json",
        "labymod-neo/tokens.json",
        "BLClient-Mod-Profiles/a.json",
    ] {
        touch(game.join(file)).await;
    }
    let mut instance = ExternalInstance::blank(
        super::super::ExternalLauncher::TLauncher,
        "v",
        "v",
        game,
        "1.21.4",
    );
    instance.layout.exclude = vec!["labymod-neo".into(), "BLClient-*".into()];
    let dest = root.join("dest");

    let mut skipped = Vec::new();
    copy_game(
        &instance,
        &dest,
        &PartSet::all().copy_plan(),
        false,
        &mut skipped,
    )
    .await;

    let mut copied: Vec<String> = std::fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    copied.sort();
    assert_eq!(copied, ["options.txt", "saves"]);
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

#[tokio::test]
async fn filtered_and_single_file_copies_stay_inside_the_game_folder() {
    let temp = polyio::tempdir().await.unwrap();
    let src = temp.dir_path().join("source");
    let dst = temp.dir_path().join("target");
    let outside = temp.dir_path().join("other");
    touch(src.join("screenshots/shot.png")).await;
    touch(outside.join("shot.png")).await;
    polyio::create_dir_all(&dst).await.unwrap();
    polyio::symlink_dir(&outside, dst.join("screenshots"))
        .await
        .unwrap();
    let mut skipped = Vec::new();
    copy_filtered(
        &src,
        &dst,
        &[],
        Some(&["screenshots", "screenshots/shot.png"]),
        &[],
        &mut skipped,
    )
    .await;
    assert_eq!(skipped, ["screenshots", "screenshots/shot.png"]);
    assert_eq!(
        polyio::read_to_string(outside.join("shot.png"))
            .await
            .unwrap(),
        outside.join("shot.png").to_string_lossy()
    );
    assert_eq!(std::fs::read_dir(outside).unwrap().count(), 1);
}

#[tokio::test]
async fn redirected_source_never_copies_the_destination_into_itself() {
    let temp = polyio::tempdir().await.unwrap();
    let src = temp.dir_path().join("source");
    let dst = temp.dir_path().join("target");
    let shared = temp.dir_path().join("shared");
    touch(src.join("options.txt")).await;
    touch(dst.join("original.txt")).await;
    touch(shared.join("Farm/level.dat")).await;
    polyio::symlink_dir(&dst, src.join("screenshots"))
        .await
        .unwrap();
    polyio::symlink_dir(&shared, src.join("saves"))
        .await
        .unwrap();
    let mut skipped = Vec::new();
    copy_tree(&src, &dst, &src, &[], &mut skipped).await;
    assert_eq!(skipped, ["screenshots"]);
    assert!(!dst.join("screenshots").exists());
    assert!(dst.join("saves/Farm/level.dat").is_file());
    assert!(dst.join("options.txt").is_file());
    skipped.clear();
    copy_tree(&src, &src.join("nested/new"), &src, &[], &mut skipped).await;
    assert!(!src.join("nested").exists());
    assert_eq!(skipped.len(), 1);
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
