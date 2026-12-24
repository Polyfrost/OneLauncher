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
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
        polyio::read(dst.join("saves/World/level.dat"))
            .await
            .unwrap(),
        original
    );
    assert!(!dst.join("saves/World/region/new.mca").exists());
    assert!(dst.join("saves/World (2)/region/new.mca").is_file());

    // Again, after a copy that stopped half way: finished, not added twice
    std::fs::remove_file(dst.join("saves/World (2)/region/new.mca")).unwrap();
    copy_tree(&src, &dst, &src, &[], &mut skipped).await;
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(dst.join("saves/World (2)/region/new.mca").is_file());
    assert!(!dst.join("saves/World (3)").exists());

    // A different file of the same size is not taken for the same one
    let region = dst.join("saves/World (2)/region/new.mca");
    let len = std::fs::metadata(&region).unwrap().len();
    std::fs::write(&region, vec![b'x'; len as usize]).unwrap();
    copy_tree(&src, &dst, &src, &[], &mut skipped).await;
    assert_eq!(
        std::fs::read(&region).unwrap(),
        std::fs::read(src.join("saves/World/region/new.mca")).unwrap()
    );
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
async fn single_other_files_left_out_stay_behind() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let instance = layered_instance(root);
    for file in [
        "profile/Essential/data.json",
        "profile/maps/essential/kept.json",
        "profile/flashback/replays/match.zip",
        "profile/flashback/cache.bin",
        "profile/oneclient/state.json",
        "profile/oneclient/kept.json",
        "shared/usercache.json",
        "shared/kept.json",
    ] {
        touch(root.join(file)).await;
    }
    let names: Vec<String> = Part::Other
        .locations(&instance)
        .iter()
        .map(|path| super::super::parts::other_name(&instance, path))
        .collect();
    for name in [
        "Essential",
        "flashback",
        "oneclient/state.json",
        "usercache.json",
    ] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }

    let dest = root.join("dest");
    tokio::fs::create_dir_all(&dest).await.unwrap();
    let plan = CopyPlan {
        leave_out: [
            "essential",
            "flashback",
            "oneclient/state.json",
            "usercache.json",
        ]
        .map(String::from)
        .to_vec(),
        ..PartSet::all().for_destination(false).copy_plan()
    };
    let mut skipped = Vec::new();
    copy_game(&instance, &dest, &plan, false, &mut skipped).await;
    assert!(skipped.is_empty(), "{skipped:?}");
    for gone in [
        "Essential",
        "flashback/cache.bin",
        "oneclient/state.json",
        "usercache.json",
    ] {
        assert!(!dest.join(gone).exists(), "{gone}");
    }
    for kept in [
        "maps/essential/kept.json",
        "flashback/replays/match.zip",
        "oneclient/kept.json",
        "kept.json",
    ] {
        assert!(dest.join(kept).is_file(), "{kept}");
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
async fn a_fallback_comes_along_over_the_destinations_own_file() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "shared/feather/opts.txt",
        "profile/servers.dat",
        "dest/options.txt",
    ] {
        touch(root.join(file)).await;
    }
    let dest = root.join("dest");
    let before = std::fs::read(dest.join("options.txt")).unwrap();
    let mut skipped = Vec::new();
    copy_game(
        &layered_instance(root),
        &dest,
        &PartSet::all().copy_plan(),
        false,
        &mut skipped,
    )
    .await;
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
        std::fs::read(dest.join("options.txt")).unwrap(),
        std::fs::read(root.join("shared/feather/opts.txt")).unwrap()
    );
    assert!(std::fs::read_dir(&dest).unwrap().flatten().any(|e| {
        e.path().extension().is_some_and(|ext| ext == "bak")
            && std::fs::read(e.path()).unwrap() == before
    }));
}

#[tokio::test]
async fn a_pack_already_in_place_is_kept_beside_an_imported_one_of_its_name() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    touch(root.join("profile/shaders/bsl.zip")).await;
    touch(root.join("dest/shaderpacks/bsl.zip")).await;
    let mut scanned = scan_instance(&layered_instance(root), PartSet::all()).await;
    let dest = root.join("dest");
    let mut report = ExternalImportReport::default();
    keep_packs_in_place(&dest, &mut scanned, &mut report).await;
    assert!(report.files_skipped.is_empty());
    let kept = std::fs::read_dir(dest.join("shaderpacks")).unwrap().count();
    assert_eq!(kept, 2);
}

#[tokio::test]
async fn a_second_imported_server_list_joins_the_first() {
    use super::super::nbt_peek::{server_addresses, tests::servers_dat};
    let tmp = polyio::tempdir().await.unwrap();
    let dest = tmp.dir_path().join("game/servers.dat");
    for (from, ip) in [("a", "a.example"), ("b", "b.example")] {
        let src = tmp.dir_path().join(from);
        std::fs::write(&src, servers_dat(&[(from, ip)])).unwrap();
        copy_file(&src, &dest).await.unwrap();
    }
    let both = server_addresses(&std::fs::read(&dest).unwrap()).unwrap();
    assert_eq!(both, ["b.example", "a.example"]);
}

#[tokio::test]
async fn a_pack_in_another_launchers_linked_folder_is_left_alone() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    touch(root.join("profile/shaders/bsl.zip")).await;
    touch(root.join("other/bsl.zip")).await;
    let dest = root.join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    polyio::symlink_dir(root.join("other"), dest.join("shaderpacks"))
        .await
        .unwrap();
    let mut scanned = scan_instance(&layered_instance(root), PartSet::all()).await;
    let mut report = ExternalImportReport::default();
    keep_packs_in_place(&dest, &mut scanned, &mut report).await;
    assert_eq!(report.files_skipped, ["bsl.zip"]);
    assert!(scanned.files.iter().all(|file| !file.import_path.ends_with("bsl.zip")));
    assert_eq!(std::fs::read_dir(root.join("other")).unwrap().count(), 1);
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

    let scanned = scan_instance(&instance, PartSet::all()).await;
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

#[tokio::test]
async fn a_disabled_file_that_cannot_be_staged_is_still_known_as_disabled() {
    let src = polyio::tempdir().await.unwrap();
    touch(src.dir_path().join("mods/old.jar.disabled")).await;
    touch(src.dir_path().join("mods/live.jar")).await;
    let mut scanned = scan_content(src.dir_path()).await;

    // A file where the staging folder should be: nothing can be put in it
    stage_disabled(&mut scanned, &src.dir_path().join("mods/live.jar")).await;

    assert_eq!(scanned.unreadable, ["mods/old.jar.disabled"]);
    assert!(scanned.files.iter().all(|f| f.enabled));
    assert_eq!(scanned.unstaged.len(), 1);
    assert!(!scanned.unstaged[0].enabled);
}

#[test]
fn a_manual_download_the_player_had_removed_is_not_asked_for() {
    let file = |name: &str, sha1: &str| BlockedFile {
        project_id: String::new(),
        version_id: String::new(),
        project_name: String::new(),
        file_name: name.into(),
        path: format!("mods/{name}"),
        sha1: sha1.into(),
        size: 1,
        content_type: ContentType::Mod,
        page_url: None,
    };
    let scanned = ScannedContent {
        present: ["aa".to_string(), "bb".to_string()].into_iter().collect(),
        unreadable: vec!["mods/locked.jar".into()],
        ..ScannedContent::default()
    };
    let skip: HashSet<String> = ["bb".to_string()].into_iter().collect();

    assert!(scanned.still_wants(&file("kept.jar", "AA"), &skip, false));
    assert!(!scanned.still_wants(&file("left-out.jar", "bb"), &skip, false));
    assert!(!scanned.still_wants(&file("removed.jar", "cc"), &skip, false));
    assert!(scanned.still_wants(&file("locked.jar", "dd"), &skip, false));
    assert!(scanned.still_wants(&file("removed.jar", "cc"), &skip, true));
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

#[tokio::test]
async fn an_unplugged_source_is_not_an_empty_instance() {
    let source_gone =
        |instance: &ExternalInstance| super::source_gone(instance, &ImportChoices::default());
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let mut instance = layered_instance(root);
    instance.layout.shared_dir = None;
    instance.game_dir = root.join("instances/Survival/.minecraft");
    assert!(source_gone(&instance));
    // Never played: the launcher has only made the folder around it
    std::fs::create_dir_all(root.join("instances/Survival")).unwrap();
    assert!(!source_gone(&instance));
    // The shared folder being there doesn't make up for the profile's own
    let mut layered = layered_instance(root);
    layered.game_dir = root.join("gone/Survival");
    assert!(source_gone(&layered));
    // Played, so its folder was there and has since gone
    instance.hints.last_played = Some(1);
    assert!(source_gone(&instance));
}

#[tokio::test]
async fn a_mods_folder_linked_to_nowhere_stops_an_import_that_wants_mods() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let mut instance = layered_instance(root);
    instance.layout.content_dirs.clear();
    for dir in ["profile", "shared", "elsewhere"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    polyio::symlink_dir(root.join("elsewhere"), root.join("profile/mods"))
        .await
        .unwrap();
    let mut choices = ImportChoices::default();
    assert!(!super::source_gone(&instance, &choices));
    std::fs::remove_dir(root.join("elsewhere")).unwrap();
    assert!(super::source_gone(&instance, &choices));
    choices.parts.remove(Part::Mods);
    assert!(!super::source_gone(&instance, &choices));
}

#[cfg(windows)]
#[tokio::test]
async fn an_unplugged_mods_drive_only_stops_an_import_that_wants_mods() {
    let Some(drive) = ('D'..='Z').find(|d| !Path::new(&format!("{d}:\\")).exists()) else {
        return;
    };
    let tmp = polyio::tempdir().await.unwrap();
    let mut instance = layered_instance(tmp.dir_path());
    std::fs::create_dir_all(&instance.game_dir).unwrap();
    std::fs::create_dir_all(instance.layout.shared_dir.as_ref().unwrap()).unwrap();
    instance.layout.content_dirs = vec![(ContentType::Mod, format!("{drive}:\\mods").into())];
    let mut choices = ImportChoices::default();
    assert!(super::source_gone(&instance, &choices));
    // A pack Lunar hasn't finished installing can have its mods there too
    instance.hints.not_installed = true;
    assert!(super::source_gone(&instance, &choices));
    choices.parts.remove(Part::Mods);
    assert!(!super::source_gone(&instance, &choices));
}

#[cfg(unix)]
#[tokio::test]
async fn a_worlds_folder_linked_to_a_missing_place_is_reported() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    std::fs::create_dir_all(root.join("profile")).unwrap();
    std::os::unix::fs::symlink(root.join("gone"), root.join("profile/saves")).unwrap();
    let mut skipped = Vec::new();
    let plan = PartSet::all().for_destination(true).copy_plan();
    let dest = root.join("dest");
    copy_game(&layered_instance(root), &dest, &plan, false, &mut skipped).await;
    assert_eq!(skipped, ["saves"]);
}

#[tokio::test]
async fn schematics_linked_to_a_missing_drive_are_reported() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    std::fs::create_dir_all(root.join("profile/config/worldedit")).unwrap();
    std::fs::create_dir_all(root.join("drive")).unwrap();
    polyio::symlink_dir(
        root.join("drive"),
        root.join("profile/config/worldedit/schematics"),
    )
    .await
    .unwrap();
    std::fs::remove_dir(root.join("drive")).unwrap();
    let mut skipped = Vec::new();
    let plan = PartSet::all().for_destination(true).copy_plan();
    let dest = root.join("dest");
    copy_game(&layered_instance(root), &dest, &plan, false, &mut skipped).await;
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(skipped[0].contains("schematics"), "{skipped:?}");
}

#[tokio::test]
async fn a_world_open_in_the_game_is_left_out_and_named() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for world in ["Open", "Closed"] {
        touch(root.join(format!("profile/saves/{world}/level.dat"))).await;
        touch(root.join(format!("profile/saves/{world}/session.lock"))).await;
    }
    let lock = std::fs::File::options()
        .write(true)
        .open(root.join("profile/saves/Open/session.lock"))
        .unwrap();
    // On Linux, the kind of lock Java takes; its own process never sees a plain fcntl one
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let mut whole: libc::flock = unsafe { std::mem::zeroed() };
        whole.l_type = libc::F_WRLCK as _;
        whole.l_whence = libc::SEEK_SET as _;
        let locked = unsafe { libc::fcntl(lock.as_raw_fd(), libc::F_OFD_SETLK, &whole) };
        assert_eq!(locked, 0);
    }
    #[cfg(not(target_os = "linux"))]
    lock.lock().unwrap();
    let dest = root.join("dest");
    let mut skipped = Vec::new();
    let plan = PartSet::all().copy_plan();
    copy_game(&layered_instance(root), &dest, &plan, false, &mut skipped).await;
    assert_eq!(skipped, ["saves/Open (open in Minecraft)"]);
    assert!(!dest.join("saves/Open").exists());
    assert!(dest.join("saves/Closed/level.dat").is_file());
}

#[tokio::test]
async fn a_world_played_while_it_was_copied_is_named() {
    for changed in ["session.lock", "level.dat"] {
        let src = polyio::tempdir().await.unwrap();
        let dst = polyio::tempdir().await.unwrap();
        let (src, dst) = (src.dir_path(), dst.dir_path());
        for file in ["session.lock", "level.dat"] {
            touch(src.join("saves/World").join(file)).await;
        }
        for n in 0..300 {
            touch(src.join(format!("saves/World/region/{n}.mca"))).await;
        }
        let mut skipped = Vec::new();
        // Opened and closed again, or saved by an old version, before the copy is done
        let play = async {
            while !dst.join("saves/World/region").exists() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            let lock = std::fs::File::options()
                .write(true)
                .open(src.join("saves/World").join(changed))
                .unwrap();
            lock.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
                .unwrap();
        };
        tokio::join!(copy_tree(src, dst, src, &[], &mut skipped), play);
        assert_eq!(skipped, ["saves/World (played in Minecraft while copying)"]);
    }
}

#[tokio::test]
async fn a_worlds_far_terrain_stays_behind_with_the_rest_of_it() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "profile/saves/Home/level.dat",
        "profile/saves/Home/data/DistantHorizons.sqlite",
        "profile/saves/Home/DIM-1/data/DistantHorizons.sqlite-wal",
        "profile/saves/Home/data/raids.dat",
        "profile/saves/Home/voxy/a/storage",
        "profile/.voxy/saves/server/storage",
    ] {
        touch(root.join(file)).await;
    }
    let instance = layered_instance(root);
    let mut parts = PartSet::all();
    for (dest, kept) in [("with", true), ("without", false)] {
        parts.set(Part::FarTerrain, kept);
        let dest = root.join(dest);
        copy_game(&instance, &dest, &parts.copy_plan(), false, &mut Vec::new()).await;
        let home = dest.join("saves/Home");
        assert!(home.join("data/raids.dat").is_file());
        assert_eq!(home.join("data/DistantHorizons.sqlite").exists(), kept);
        assert_eq!(home.join("voxy/a/storage").exists(), kept);
        assert_eq!(dest.join(".voxy/saves/server/storage").exists(), kept);
        assert_eq!(
            home.join("DIM-1/data/DistantHorizons.sqlite-wal").exists(),
            kept
        );
    }
}

#[tokio::test]
async fn unticked_packs_are_not_read_and_client_leftovers_stay_behind() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    for file in [
        "profile/shaders/bsl.zip",
        "profile/labymod-neo/accounts.json",
        "profile/other/mine.txt",
    ] {
        touch(root.join(file)).await;
    }
    let instance = layered_instance(root);
    let worlds: PartSet = [Part::Worlds].into_iter().collect();
    assert!(scan_instance(&instance, worlds).await.files.is_empty());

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
    assert!(dest.join("other/mine.txt").is_file());
    assert!(!dest.join("labymod-neo").exists());
}

#[tokio::test]
async fn worlds_with_numbered_names_never_share_a_folder() {
    let temp = polyio::tempdir().await.unwrap();
    let (src, dst) = (temp.dir_path().join("src"), temp.dir_path().join("dst"));
    let world = |root: &Path, name: &str, level: &str| {
        let dir = root.join("saves").join(name);
        std::fs::create_dir_all(dir.join("region")).unwrap();
        std::fs::write(dir.join("level.dat"), level).unwrap();
        std::fs::write(dir.join("region").join(format!("{level}.mca")), level).unwrap();
    };
    world(&dst, "World", "here");
    world(&src, "World", "first");
    world(&src, "World (2)", "second");
    // Names that mean something beside `saves`, not in it
    world(&src, "Runtime", "third");
    world(&src, "launcher_test", "fourth");
    for _ in 0..2 {
        let mut skipped = Vec::new();
        copy_filtered(&src, &dst, &[], Some(&["saves"]), &[], &mut skipped).await;
        assert!(skipped.is_empty(), "{skipped:?}");
        let mut levels = Vec::new();
        for entry in std::fs::read_dir(dst.join("saves")).unwrap().flatten() {
            let level = std::fs::read_to_string(entry.path().join("level.dat")).unwrap();
            let regions: Vec<_> = std::fs::read_dir(entry.path().join("region"))
                .unwrap()
                .flatten()
                .map(|region| region.file_name().into_string().unwrap())
                .collect();
            assert_eq!(regions, [format!("{level}.mca")]);
            levels.push(level);
        }
        levels.sort();
        assert_eq!(levels, ["first", "fourth", "here", "second", "third"]);
    }
}

#[tokio::test]
async fn an_empty_server_list_never_replaces_the_players_own() {
    use super::super::nbt_peek::tests::servers_dat;
    let temp = polyio::tempdir().await.unwrap();
    let (src, dst) = (temp.dir_path().join("src"), temp.dir_path().join("dst"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    let own = servers_dat(&[("Hypixel", "mc.hypixel.net")]);
    std::fs::write(dst.join("servers.dat"), &own).unwrap();
    for (list, kept) in [
        (servers_dat(&[]), true),
        (servers_dat(&[("A", "a.net")]), false),
    ] {
        std::fs::write(src.join("servers.dat"), list).unwrap();
        let mut skipped = Vec::new();
        copy_filtered(&src, &dst, &[], Some(&["servers.dat"]), &[], &mut skipped).await;
        assert!(skipped.is_empty());
        let now = std::fs::read(dst.join("servers.dat")).unwrap();
        assert_eq!(now == own, kept);
    }
}
