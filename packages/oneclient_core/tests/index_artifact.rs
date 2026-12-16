#![cfg(unix)]

use std::path::{Path, PathBuf};

use oneclient_common::domain::{ContentType, ProviderId};
use oneclient_common::paths;
use oneclient_content::packages::store::{cache_file_path, index_artifact, relative_cache_path};

const JAR: &[u8] = b"PK\x05\x06 one jar from two providers";

#[tokio::test]
async fn indexing_keeps_the_row_on_an_intact_cached_copy() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;

    let first = cached(ProviderId::Modrinth, "proj", "v1", "same.jar", JAR);
    let second = cached(ProviderId::CurseForge, "123", "456", "same.jar", JAR);
    let legacy = paths::data_dir().unwrap().join("legacy.jar");
    std::fs::write(&legacy, JAR).unwrap();
    let hash = polyio::normalize_hash(&polyio::sha1_file(&first).await.unwrap());
    let hash = hash.as_str();

    let index = |path: &Path| {
        let stored = relative_cache_path(path).unwrap();
        async move {
            index_artifact(db, hash, ContentType::Mod, &stored, "same.jar", None)
                .await
                .unwrap()
                .path
        }
    };
    let stored = |path: &Path| relative_cache_path(path).unwrap();

    assert_eq!(index(&legacy).await, stored(&legacy));
    assert_eq!(
        index(&first).await,
        stored(&first),
        "a row outside the cache moves into it"
    );
    assert_eq!(
        index(&second).await,
        stored(&first),
        "an intact indexed copy keeps the row"
    );

    std::fs::write(&first, b"damaged").unwrap();
    assert_eq!(
        index(&second).await,
        stored(&second),
        "a damaged indexed copy gives the row up"
    );

    for path in [&first, &second, &legacy] {
        assert!(path.exists(), "{} is never deleted", path.display());
    }
}

fn cached(provider: ProviderId, project: &str, version: &str, name: &str, bytes: &[u8]) -> PathBuf {
    let path = cache_file_path(ContentType::Mod, provider, project, version, name).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}
