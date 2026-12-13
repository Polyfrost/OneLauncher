use std::path::Path;
use std::sync::Arc;

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_common::paths;
use oneclient_content::packages::{PackageStore, ProviderId, fetch_package_meta};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{Cluster, CreateClusterOptions};
use oneclient_core::game::list_folder_packs;
use oneclient_db::dao::artifact as artifact_dao;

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
async fn a_different_pack_with_a_taken_name_gets_a_free_name() {
    let (state, cluster) = setup("same name packs").await;
    let ctx = state.services.content();

    let scratch = polyio::tempdir().await.unwrap();
    let mut sources = Vec::new();
    for (dir, description) in [("first", "Water"), ("second", "Lava"), ("third", "Sand")] {
        let folder = scratch.dir_path().join(dir);
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("Pack.zip");
        let meta = format!(r#"{{"pack":{{"pack_format":75,"description":"{description}"}}}}"#);
        write_zip(&source, &[("pack.mcmeta", meta.as_bytes())]).await;
        sources.push(source);
    }

    let import = |paths: Vec<&Path>| {
        let files: Vec<_> = paths
            .into_iter()
            .map(|path| (path.to_path_buf(), ContentType::ResourcePack))
            .collect();
        let ctx = ctx.clone();
        let cluster_id = cluster.id;
        async move {
            let report = PackageStore::import_local_files(&files, cluster_id, &ctx)
                .await
                .unwrap();
            assert!(report.failed.is_empty());
            report.imported
        }
    };
    let linked_names = || async {
        let mut names: Vec<_> =
            artifact_dao::list_cluster_artifacts_detailed(&state.services.db, cluster.id)
                .await
                .unwrap()
                .into_iter()
                .map(|link| (link.cluster_file_name, link.hash))
                .collect();
        names.sort();
        names
    };

    let first = import(vec![&sources[0]]).await.remove(0);
    let rest = import(vec![&sources[1], &sources[2]]).await;
    let expected = vec![
        ("Pack (2).zip".to_string(), rest[0].hash.clone()),
        ("Pack (3).zip".to_string(), rest[1].hash.clone()),
        ("Pack.zip".to_string(), first.hash.clone()),
    ];
    assert_eq!(linked_names().await, expected);

    import(vec![&sources[1], &sources[0]]).await;
    assert_eq!(linked_names().await, expected);

    let adopted = scratch.dir_path().join("adopted").join("Pack.zip");
    std::fs::create_dir_all(adopted.parent().unwrap()).unwrap();
    write_zip(&adopted, &[("pack.mcmeta", META.as_bytes())]).await;
    let row = PackageStore::import_local_file(&adopted, None, ContentType::ResourcePack, cluster.id, &ctx)
        .await
        .unwrap();
    let link = artifact_dao::get_cluster_artifact(&state.services.db, cluster.id, &row.hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.cluster_file_name, "Pack.zip", "a file adopted from disk keeps its own name");
}
