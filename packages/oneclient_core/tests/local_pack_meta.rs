use std::path::Path;
use std::sync::Arc;

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
use oneclient_content::packages::{PackageStore, ProviderId, fetch_package_meta};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{Cluster, ClusterKind, CreateClusterOptions};
use oneclient_core::game::{list_folder_packs, materialize_content, sync_cluster_mods};
use tokio::sync::Mutex;

static SHARED_DIR: Mutex<()> = Mutex::const_new(());

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really pixels but bytes the icon cache must keep";
const META: &str = r#"{"pack":{"pack_format":75,"description":"§bWater §7by §eptil"}}"#;

async fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = tokio::fs::File::create(path).await.unwrap();
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
    for (name, bytes) in entries {
        let entry =
            async_zip::ZipEntryBuilder::new((*name).into(), async_zip::Compression::Deflate);
        writer.write_entry_whole(entry, bytes).await.unwrap();
    }
    writer.close().await.unwrap();
}

fn icon_bytes(reference: &str) -> Vec<u8> {
    std::fs::read(paths::local_image_path(reference).expect("a local: reference")).unwrap()
}

async fn setup(name: &str) -> (Arc<LauncherState>, Cluster) {
    setup_with(CreateClusterOptions::new(
        name,
        "1.21.1",
        GameLoader::Fabric,
    ))
    .await
}

async fn setup_with(options: CreateClusterOptions) -> (Arc<LauncherState>, Cluster) {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state.clusters.create(&global, options).await.unwrap();
    (state, cluster)
}

#[tokio::test]
async fn imported_packs_show_their_own_icon_and_a_plain_name() {
    let (state, cluster) = setup("imported packs").await;
    let ctx = state.services.content();

    let scratch = polyio::tempdir().await.unwrap();
    let source = scratch.dir_path().join("! §eptil §8[§f5k§8].zip");
    write_zip(
        &source,
        &[
            ("assets/minecraft/textures/block/water_still.png", b"water"),
            ("pack.mcmeta", META.as_bytes()),
            ("pack.png", PNG),
        ],
    )
    .await;

    let row =
        PackageStore::import_local_file(&source, None, ContentType::ResourcePack, cluster.id, &ctx)
            .await
            .unwrap();
    let ids = vec![row.hash.clone()];

    let meta = fetch_package_meta(&ctx, ProviderId::Local, &ids)
        .await
        .unwrap()
        .remove(&row.hash)
        .expect("an imported pack is described");
    assert_eq!(meta.name, "! ptil [5k].zip");
    assert_eq!(meta.summary, "Water by ptil");
    assert_eq!(icon_bytes(meta.icon_url.as_deref().unwrap()), PNG);

    sqlx::query("DELETE FROM package_metadata WHERE project_id = ?")
        .bind(&row.hash)
        .execute(&state.services.db)
        .await
        .unwrap();
    let meta = fetch_package_meta(&ctx, ProviderId::Local, &ids)
        .await
        .unwrap()
        .remove(&row.hash)
        .expect("an undescribed pack is described on demand");
    assert_eq!(meta.name, "! ptil [5k].zip");
    assert_eq!(icon_bytes(meta.icon_url.as_deref().unwrap()), PNG);

    sqlx::query("DELETE FROM package_metadata WHERE project_id = ?")
        .bind(&row.hash)
        .execute(&state.services.db)
        .await
        .unwrap();
    let cached = paths::data_dir().unwrap().join(&row.path);
    let moved = scratch.dir_path().join("moved.zip");
    std::fs::rename(&cached, &moved).unwrap();
    let missing = fetch_package_meta(&ctx, ProviderId::Local, &ids)
        .await
        .unwrap();
    assert!(!missing.contains_key(&row.hash));
    std::fs::rename(&moved, &cached).unwrap();
    let meta = fetch_package_meta(&ctx, ProviderId::Local, &ids)
        .await
        .unwrap()
        .remove(&row.hash)
        .expect("a restored archive is described");
    assert_eq!(icon_bytes(meta.icon_url.as_deref().unwrap()), PNG);
}

#[tokio::test]
async fn folder_packs_show_their_own_icon_and_follow_changes() {
    let _shared_dir = SHARED_DIR.lock().await;
    let (state, cluster) = setup("folder packs").await;
    let game_dir = cluster.game_dir().unwrap();
    let folder = game_dir.join("resourcepacks").join("§aFolder §lPack");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("pack.mcmeta"), META).unwrap();
    std::fs::write(folder.join("pack.png"), PNG).unwrap();
    let stash = game_dir.join("resourcepacks-disabled");
    std::fs::create_dir_all(&stash).unwrap();
    write_zip(
        &stash.join("§b§lWater_ 50k Special .ZIP"),
        &[("pack.mcmeta", META.as_bytes()), ("pack.png", PNG)],
    )
    .await;

    let listed = list_folder_packs(&state.services, &cluster, ContentType::ResourcePack).await;
    let folder_pack = listed
        .iter()
        .find(|pack| pack.name == "§aFolder §lPack")
        .expect("the folder pack is listed");
    assert_eq!(folder_pack.description.as_deref(), Some("Water by ptil"));
    assert_eq!(icon_bytes(folder_pack.icon.as_deref().unwrap()), PNG);
    let zipped = listed
        .iter()
        .find(|pack| pack.name == "§b§lWater_ 50k Special .ZIP")
        .expect("the switched-off zip is listed");
    assert!(!zipped.enabled);
    assert_eq!(icon_bytes(zipped.icon.as_deref().unwrap()), PNG);

    write_zip(
        &stash.join("§b§lWater_ 50k Special .ZIP"),
        &[("pack.mcmeta", br#"{"pack":{"description":"Lava"}}"#)],
    )
    .await;
    std::fs::remove_file(folder.join("pack.png")).unwrap();
    let listed = list_folder_packs(&state.services, &cluster, ContentType::ResourcePack).await;
    let describe = |name: &str| {
        let pack = listed.iter().find(|pack| pack.name == name).unwrap();
        (pack.description.clone(), pack.icon.is_some())
    };
    assert_eq!(
        describe("§aFolder §lPack"),
        (Some("Water by ptil".into()), false)
    );
    assert_eq!(
        describe("§b§lWater_ 50k Special .ZIP"),
        (Some("Lava".into()), false)
    );
}

type Entry = (&'static str, &'static [u8]);

const RECIPE: Entry = ("data/example/recipe/a.json", b"{}");
const SHADER: Entry = ("shaders/final.fsh", b"void main() {}");
const TEXTURE: Entry = ("assets/minecraft/textures/block/web.png", b"cobweb");

async fn types_of(state: &LauncherState, cluster: &Cluster) -> Vec<(String, ContentType)> {
    let mut linked: Vec<_> =
        PackageStore::list_linked_artifacts(cluster.id, &state.services.content())
            .await
            .unwrap()
            .into_iter()
            .map(|link| (link.cluster_file_name, link.content_type))
            .collect();
    linked.sort_by(|a, b| a.0.cmp(&b.0));
    linked
}

#[tokio::test]
async fn packs_added_as_mods_are_filed_as_packs_and_mods_stay_mods() {
    let (state, cluster) = setup("packs added as mods").await;
    let ctx = state.services.content();
    let scratch = polyio::tempdir().await.unwrap();
    let meta = ("pack.mcmeta", META.as_bytes());
    let archives: [(&str, &[Entry], ContentType); 11] = [
        ("a pack.ZIP", &[meta, TEXTURE], ContentType::ResourcePack),
        (
            "b jar.jar",
            &[meta, TEXTURE, ("fabric.mod.json", b"{}")],
            ContentType::Mod,
        ),
        (
            "c forge.zip",
            &[meta, TEXTURE, ("mcmod.info", b"[]")],
            ContentType::Mod,
        ),
        (
            "d lite.zip",
            &[meta, TEXTURE, ("litemod.json", b"{}")],
            ContentType::Mod,
        ),
        (
            "e bare.zip",
            &[meta, TEXTURE, ("com/example/Mod.class", b"class")],
            ContentType::Mod,
        ),
        (
            "f data.zip",
            &[
                meta,
                RECIPE,
                ("data/example/function/assets/load.mcfunction", b""),
                ("data/shaders/function/load.mcfunction", b""),
            ],
            ContentType::Mod,
        ),
        (
            "g jar without a manifest.jar",
            &[meta, TEXTURE, ("pack.png", PNG)],
            ContentType::Mod,
        ),
        (
            "h combined.zip",
            &[meta, TEXTURE, RECIPE],
            ContentType::ResourcePack,
        ),
        ("i shader.zip", &[SHADER], ContentType::Shader),
        (
            "j nested shader.zip",
            &[("Pretty/shaders/final.fsh", b"void main() {}")],
            ContentType::Shader,
        ),
        (
            "k shader mod.zip",
            &[SHADER, ("mcmod.info", b"[]")],
            ContentType::Mod,
        ),
    ];
    let mut files = Vec::new();
    for (name, entries, _) in &archives {
        let path = scratch.dir_path().join(name);
        write_zip(&path, entries).await;
        files.push((path, ContentType::Mod));
    }

    let report = PackageStore::import_local_files(&files, cluster.id, &ctx)
        .await
        .unwrap();

    assert!(report.failed.is_empty());
    assert_eq!(report.filed_as_packs, 4);
    let expected: Vec<_> = archives
        .iter()
        .map(|(name, _, content_type)| ((*name).to_string(), *content_type))
        .collect();
    assert_eq!(types_of(&state, &cluster).await, expected);
    assert!(files.iter().all(|(path, _)| path.exists()));
}

#[tokio::test]
async fn adding_a_pack_again_moves_it_out_of_mods() {
    let _shared_dir = SHARED_DIR.lock().await;
    for again in [ContentType::Mod, ContentType::ResourcePack] {
        let (state, cluster) = setup("pack stored as a mod").await;
        let ctx = state.services.content();
        let scratch = polyio::tempdir().await.unwrap();
        let source = scratch.dir_path().join("Cobweb Outline.zip");
        write_zip(
            &source,
            &[("pack.mcmeta", META.as_bytes()), TEXTURE, ("pack.png", PNG)],
        )
        .await;
        let files = [(source, again)];
        let row = PackageStore::import_local_files(&files, cluster.id, &ctx)
            .await
            .unwrap()
            .imported
            .remove(0);
        sqlx::query("UPDATE artifacts SET content_type = 0 WHERE hash = ?")
            .bind(&row.hash)
            .execute(&state.services.db)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE package_metadata SET summary = '', icon_url = NULL WHERE project_id = ?",
        )
        .bind(&row.hash)
        .execute(&state.services.db)
        .await
        .unwrap();
        let name = "Cobweb Outline.zip".to_string();
        assert_eq!(
            types_of(&state, &cluster).await,
            [(name.clone(), ContentType::Mod)]
        );
        let game_dir = cluster.game_dir().unwrap();
        let in_packs = game_dir.join("resourcepacks").join(&name);
        let in_mods = cluster.dir().unwrap().join("mods").join(&name);
        let materialize = async || {
            materialize_content(
                &state.services,
                &state.bundles,
                &cluster,
                &game_dir,
                true,
                false,
            )
            .await
            .unwrap();
        };
        materialize().await;
        assert!(in_mods.exists());
        assert!(!in_packs.exists());

        PackageStore::import_local_files(&files, cluster.id, &ctx)
            .await
            .unwrap();

        assert_eq!(
            types_of(&state, &cluster).await,
            [(name, ContentType::ResourcePack)]
        );
        let meta = fetch_package_meta(&ctx, ProviderId::Local, std::slice::from_ref(&row.hash))
            .await
            .unwrap()
            .remove(&row.hash)
            .expect("a moved pack is described");
        assert_eq!(meta.summary, "Water by ptil");
        assert_eq!(icon_bytes(meta.icon_url.as_deref().unwrap()), PNG);
        materialize().await;
        assert!(in_packs.exists());
        assert!(in_mods.symlink_metadata().is_err());
        assert!(files[0].0.exists());
    }
}

#[tokio::test]
async fn a_zip_mod_swapped_by_hand_survives_switching_the_mod_off() {
    let _shared_dir = SHARED_DIR.lock().await;
    let (state, cluster) = setup("zip mod swapped by hand").await;
    let ctx = state.services.content();
    let scratch = polyio::tempdir().await.unwrap();
    let source = scratch.dir_path().join("Old Mod.zip");
    write_zip(&source, &[("mcmod.info", b"[]")]).await;
    let row = PackageStore::import_local_file(&source, None, ContentType::Mod, cluster.id, &ctx)
        .await
        .unwrap();
    materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &cluster.game_dir().unwrap(),
        true,
        false,
    )
    .await
    .unwrap();
    let placed = cluster.dir().unwrap().join("mods/Old Mod.zip");
    std::fs::remove_file(&placed).unwrap();
    std::fs::write(&placed, b"theirs").unwrap();

    sync_cluster_mods(&state, cluster.id).await;
    PackageStore::set_artifact_enabled_to(cluster.id, &row.hash, false, &ctx)
        .await
        .unwrap();

    assert_eq!(std::fs::read(&placed).unwrap(), b"theirs");
}

#[tokio::test]
async fn an_instance_without_a_loader_takes_a_pack_added_as_a_mod() {
    let mut options = CreateClusterOptions::new("vanilla", "1.21.1", GameLoader::Vanilla);
    options.kind = ClusterKind::Vanilla;
    let (state, cluster) = setup_with(options).await;
    assert!(cluster.is_isolated());
    let ctx = state.services.content();
    let scratch = polyio::tempdir().await.unwrap();
    let pack = scratch.dir_path().join("pack.zip");
    write_zip(&pack, &[("pack.mcmeta", META.as_bytes()), TEXTURE]).await;
    let old_mod = scratch.dir_path().join("mod.zip");
    write_zip(&old_mod, &[("mcmod.info", b"[]")]).await;

    let report = PackageStore::import_local_files(
        &[(pack, ContentType::Mod), (old_mod, ContentType::Mod)],
        cluster.id,
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(report.failed.len(), 1);
    assert_eq!(
        types_of(&state, &cluster).await,
        [("pack.zip".to_string(), ContentType::ResourcePack)]
    );
}

#[tokio::test]
async fn a_pack_stored_as_a_mod_takes_the_type_it_is_added_again_with() {
    let _shared_dir = SHARED_DIR.lock().await;
    let packs: [(&[Entry], ContentType, &str); 3] = [
        (
            &[("pack.mcmeta", META.as_bytes()), TEXTURE, RECIPE],
            ContentType::ResourcePack,
            "resourcepacks",
        ),
        (&[SHADER], ContentType::Shader, "shaderpacks"),
        (
            &[("pack.mcmeta", META.as_bytes()), RECIPE],
            ContentType::ResourcePack,
            "resourcepacks",
        ),
    ];
    for (entries, content_type, folder) in packs {
        let (state, cluster) = setup("first instance").await;
        let global = state.settings.read().global_game_settings.clone();
        let other = state
            .clusters
            .create(
                &global,
                CreateClusterOptions::new("second instance", "1.21.1", GameLoader::Fabric),
            )
            .await
            .unwrap();
        let ctx = state.services.content();
        let scratch = polyio::tempdir().await.unwrap();
        let source = scratch.dir_path().join("Mixed.zip");
        write_zip(&source, entries).await;
        let mut hash = String::new();
        for cluster in [&cluster, &other] {
            hash = PackageStore::import_local_file(
                &source,
                None,
                ContentType::ResourcePack,
                cluster.id,
                &ctx,
            )
            .await
            .unwrap()
            .hash;
        }
        sqlx::query("UPDATE artifacts SET content_type = 0 WHERE hash = ?")
            .bind(&hash)
            .execute(&state.services.db)
            .await
            .unwrap();
        let launch = async |cluster: &Cluster| {
            materialize_content(
                &state.services,
                &state.bundles,
                cluster,
                &cluster.game_dir().unwrap(),
                true,
                false,
            )
            .await
            .unwrap();
        };
        let in_mods = |cluster: &Cluster| cluster.dir().unwrap().join("mods/Mixed.zip");
        for cluster in [&cluster, &other] {
            launch(cluster).await;
            assert!(in_mods(cluster).exists());
        }

        PackageStore::import_local_file(&source, None, content_type, cluster.id, &ctx)
            .await
            .unwrap();

        let swapped = in_mods(&other);
        std::fs::remove_file(&swapped).unwrap();
        std::fs::write(&swapped, b"theirs").unwrap();

        for cluster in [&cluster, &other] {
            sync_cluster_mods(&state, cluster.id).await;
            launch(cluster).await;
            assert_eq!(
                types_of(&state, cluster).await,
                [("Mixed.zip".to_string(), content_type)]
            );
            let game_dir = cluster.game_dir().unwrap();
            assert!(game_dir.join(folder).join("Mixed.zip").exists());
        }
        assert!(in_mods(&cluster).symlink_metadata().is_err());
        assert_eq!(std::fs::read(swapped).unwrap(), b"theirs");
    }
}
