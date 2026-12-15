use std::path::Path;
use std::sync::Arc;

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
use oneclient_content::ContentError;
use oneclient_content::packages::{PackageError, PackageStore, ProviderId, fetch_package_meta};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{Cluster, CreateClusterOptions};
use oneclient_core::game::list_folder_packs;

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
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();
    let cluster = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric),
        )
        .await
        .unwrap();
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

#[tokio::test]
async fn a_different_pack_with_a_taken_name_is_refused() {
    let (state, cluster) = setup("same name packs").await;
    let ctx = state.services.content();
    let scratch = polyio::tempdir().await.unwrap();
    for (dir, description) in [("first", "Water"), ("second", "Lava")] {
        let folder = scratch.dir_path().join(dir);
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("Pack.zip");
        let meta = format!(r#"{{"pack":{{"pack_format":75,"description":"{description}"}}}}"#);
        write_zip(&source, &[("pack.mcmeta", meta.as_bytes())]).await;
        let report =
            PackageStore::add_local_files(&[(source, ContentType::ResourcePack)], cluster.id, &ctx)
                .await
                .unwrap();
        match (dir, report.failed.as_slice()) {
            ("first", []) => {}
            ("second", [(_, ContentError::Package(PackageError::NameTaken(name)))]) => {
                assert_eq!(name, "Pack.zip")
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_different_data_pack_with_a_taken_name_is_refused() {
    let (_state, cluster) = setup("same name datapacks").await;
    std::fs::create_dir_all(cluster.game_dir().unwrap().join("saves/World")).unwrap();
    let scratch = polyio::tempdir().await.unwrap();
    let mut added = Vec::new();
    for (dir, bytes) in [("first", "one"), ("again", "one"), ("second", "two")] {
        let source = scratch.dir_path().join(dir).join("Pack.zip");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, bytes).unwrap();
        added.push(oneclient_core::add_world_datapacks(&cluster, "World", &[source], true).await);
    }
    assert!(added[0].is_ok() && added[1].is_ok(), "{added:?}");
    assert!(
        matches!(
            added[2],
            Err(oneclient_cluster::ClusterError::Worlds(
                oneclient_core::WorldsError::NameTaken(_)
            ))
        ),
        "{added:?}"
    );
    let second = scratch.dir_path().join("second").join("Pack.zip");
    oneclient_core::add_world_datapacks(&cluster, "World", &[second], false)
        .await
        .unwrap();
}
