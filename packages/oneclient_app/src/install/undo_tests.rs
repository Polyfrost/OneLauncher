use super::*;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::{ContentCtx, packages::store::manifest};
use oneclient_core::install::UndoPackage;
use oneclient_db::{
    dao::artifact as artifacts,
    models::{ClusterKind, NewCluster},
};

async fn instance(root: &std::path::Path) -> (ContentCtx, i64) {
    let db = oneclient_db::connect(root.join("test.db")).await.unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = ContentCtx::new(
        db,
        oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
        oneclient_events::EventBus::new(tx),
        oneclient_content::packages::PackageProviderRegistry::new(),
        Default::default(),
    );
    let cluster = oneclient_db::dao::cluster::insert(
        &ctx.db,
        &NewCluster {
            name: "Undo manifest test",
            folder_name: root.to_str().unwrap(),
            mc_version: "1.21.1",
            mc_loader: GameLoader::Fabric as i64,
            mc_loader_version: None,
            setting_profile_name: None,
            stage: 0,
            kind: ClusterKind::Modded as i64,
            user_created: 1,
            description: None,
            tags: "[]",
            cover_path: None,
        },
    )
    .await
    .unwrap();
    (ctx, cluster.id)
}

#[tokio::test]
async fn undo_removes_unused_mods_and_keeps_the_local_dependency_chain() {
    let dir = polyio::tempdir().await.unwrap();
    let root = dir.dir_path();
    let (ctx, id) = instance(root).await;
    let mods = root.join("mods");
    polyio::create_dir_all(&mods).await.unwrap();
    let mut packages = Vec::new();
    for (name, deps) in [
        ("target", r#"{"library":"*","unused":"*"}"#),
        ("library", r#"{"nested":"*"}"#),
        ("nested", "{}"),
        ("unused", "{}"),
        ("local", r#"{"library":"*"}"#),
    ] {
        let manifest = format!(r#"{{"id":"{name}","depends":{deps}}}"#);
        let mut zip = async_zip::base::write::ZipFileWriter::new(Vec::new());
        let entry = async_zip::ZipEntryBuilder::new(
            "fabric.mod.json".into(),
            async_zip::Compression::Stored,
        );
        zip.write_entry_whole(entry, manifest.as_bytes())
            .await
            .unwrap();
        let bytes = zip.close().await.unwrap();
        let file = format!("{name}.jar");
        polyio::write(mods.join(&file), &bytes).await.unwrap();
        if name == "local" {
            continue;
        }
        let cache = root.join(&file);
        polyio::write(&cache, &bytes).await.unwrap();
        let hash = polyio::normalize_hash(&polyio::sha1_file(&cache).await.unwrap());
        artifacts::insert_artifact(
            &ctx.db,
            &hash,
            ContentType::Mod as i64,
            cache.to_str().unwrap(),
            &file,
            None,
        )
        .await
        .unwrap();
        let (_, added) =
            artifacts::link_cluster_artifact_recording_addition(&ctx.db, id, &hash, &file)
                .await
                .unwrap();
        packages.push(UndoPackage {
            provider: ProviderId::Local,
            project_id: name.into(),
            hash,
            name: name.into(),
            content_type: ContentType::Mod,
            added_at: added.unwrap(),
        });
    }
    let undo = InstallUndo::new(id, packages);
    let games = oneclient_core::game::GameProcessManager::new();
    // Identical bytes without an ownership record are still user files.
    assert!(
        remove_install_group(&undo, &ctx, &games, &mut UndoReport::default())
            .await
            .is_err()
    );
    assert!(mods.join("target.jar").exists());
    let entries = undo
        .packages
        .iter()
        .map(|p| manifest::ManifestEntry {
            path: manifest::entry_path("mods", &format!("{}.jar", p.name)),
            hash: p.hash.clone(),
            stamp: None,
        })
        .collect();
    manifest::save(
        root,
        manifest::MODS_MANIFEST_NAME,
        &manifest::MaterializedManifest::new(id, entries),
    )
    .await;
    let mut report = UndoReport::default();
    games.set_stage(id, oneclient_events::LaunchStage::Checking);
    assert!(
        remove_install_group(&undo, &ctx, &games, &mut report)
            .await
            .is_err(),
        "the starting game has already been given its mods"
    );
    games.remove(id);
    remove_install_group(&undo, &ctx, &games, &mut report)
        .await
        .unwrap();
    assert_eq!(report.removed, ["target", "unused"]);
    assert_eq!(report.kept, ["library", "nested"]);
    for package in &undo.packages {
        let kept = report.kept.contains(&package.name);
        assert_eq!(mods.join(format!("{}.jar", package.name)).exists(), kept);
        assert_eq!(
            artifacts::get_cluster_artifact(&ctx.db, id, &package.hash)
                .await
                .unwrap()
                .is_some(),
            kept
        );
    }
    assert!(mods.join("local.jar").exists());
}

#[tokio::test]
async fn recovery_does_not_restore_a_removed_pack_from_a_matching_shader_link() {
    let dir = polyio::tempdir().await.unwrap();
    let root = dir.dir_path();
    let (ctx, id) = instance(root).await;
    let shader = root.join("shaderpacks");
    let pack = root.join("resourcepacks");
    let staged = ".same.zip.oneclient-undo";
    for folder in [&shader, &pack] {
        polyio::create_dir_all(folder).await.unwrap();
        polyio::write(folder.join(staged), b"identical")
            .await
            .unwrap();
    }
    let path = shader.join(staged);
    let hash = polyio::normalize_hash(&polyio::sha1_file(&path).await.unwrap());
    artifacts::insert_artifact(
        &ctx.db,
        &hash,
        ContentType::Shader as i64,
        path.to_str().unwrap(),
        "same.zip",
        None,
    )
    .await
    .unwrap();
    artifacts::link_cluster_artifact(&ctx.db, id, &hash, "same.zip")
        .await
        .unwrap();
    oneclient_content::packages::store::undo::recover_staged_undo_files(&ctx)
        .await
        .unwrap();
    assert!(shader.join("same.zip").exists());
    assert!(!pack.join("same.zip").exists());
    assert!(!pack.join(staged).exists());
}
