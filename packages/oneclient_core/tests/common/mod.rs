#![allow(dead_code)]

pub async fn link_modrinth_cached_jar(
    state: &std::sync::Arc<oneclient_core::LauncherState>,
    cluster_id: i64,
    version_id: &str,
    on_disk: &[u8],
    hash: &str,
) {
    use oneclient_common::domain::{ContentType, ProviderId};
    use oneclient_content::packages::store::{cache_file_path, relative_cache_path};
    use oneclient_db::dao::artifact as artifact_dao;

    let db = &state.services.db;
    let file_name = "not-a-real-mod+1.0.jar";
    let cached = cache_file_path(
        ContentType::Mod,
        ProviderId::Modrinth,
        "NoSuchProj",
        version_id,
        file_name,
    )
    .unwrap();
    std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
    std::fs::write(&cached, on_disk).unwrap();
    artifact_dao::insert_artifact(
        db,
        hash,
        ContentType::Mod as i64,
        &relative_cache_path(&cached).unwrap(),
        file_name,
        Some(on_disk.len() as i64),
    )
    .await
    .unwrap();
    artifact_dao::upsert_provider_release(
        db,
        ProviderId::Modrinth as i64,
        "NoSuchProj",
        version_id,
        hash,
        "Not A Real Mod",
        "1.0",
        None,
        "[]",
        "[]",
    )
    .await
    .unwrap();
    artifact_dao::link_cluster_artifact(db, cluster_id, hash, file_name)
        .await
        .unwrap();
}

pub async fn write_archive<N: Into<String>>(path: &std::path::Path, entries: Vec<(N, Vec<u8>)>) {
    let file = tokio::fs::File::create(path).await.unwrap();
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
    for (name, data) in entries {
        let builder =
            async_zip::ZipEntryBuilder::new(name.into().into(), async_zip::Compression::Stored);
        writer.write_entry_whole(builder, &data).await.unwrap();
    }
    let file = writer.close().await.unwrap().into_inner();
    file.sync_all().await.unwrap();
}

/// A zip the launcher recognises as both a resource pack and a shader pack
pub async fn real_pack(path: &std::path::Path, tag: &str) -> Vec<u8> {
    write_archive(
        path,
        vec![
            ("pack.mcmeta", tag.as_bytes().to_vec()),
            ("shaders/final.fsh", tag.as_bytes().to_vec()),
        ],
    )
    .await;
    std::fs::read(path).unwrap()
}

/// Serves `body` with a 200 declaring `content_length` however long `body` is
/// pass a larger one to imitate a mirror holding the wrong file
pub async fn serve(body: Vec<u8>, content_length: usize) -> String {
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let body = body.clone();

            tokio::spawn(async move {
                let mut request = [0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut request).await;

                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {content_length}\r\n\r\n");
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.flush().await;
            });
        }
    });

    format!("http://127.0.0.1:{port}/artifact.jar")
}
