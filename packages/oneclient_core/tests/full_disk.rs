#![cfg(target_os = "linux")]

use std::path::Path;

use oneclient_common::domain::GameLoader;
use oneclient_content::ContentError;
use oneclient_content::modpacks::{SHARE_ENTRY, SettingsScan, replace_share_settings};

async fn with_file_limit<T>(bytes: u64, work: impl Future<Output = T>) -> T {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit), 0);
        let lowered = libc::rlimit {
            rlim_cur: bytes as libc::rlim_t,
            ..limit
        };
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &lowered), 0);
    }
    let result = work.await;
    unsafe {
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
    result
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_failed_last_write_keeps_the_old_file() {
    let scratch = polyio::testing::ScratchDir::new("full-disk");

    let settings = scratch.join("settings.json");
    std::fs::write(&settings, b"old").unwrap();
    with_file_limit(1024, polyio::write_atomic(&settings, vec![b'x'; 20_000]))
        .await
        .expect_err("the write does not fit");
    assert_eq!(std::fs::read(&settings).unwrap(), b"old");
    assert_eq!(files_in(scratch.path()), ["settings.json"]);

    let share = serde_json::json!({
        "format": 1,
        "name": "Pack",
        "kind": oneclient_cluster::ClusterKind::Modded,
        "mc_version": "1.21.1",
        "mc_loader": GameLoader::Fabric,
    });
    let source = scratch.join("source.mrpack");
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(
        tokio::fs::File::create(&source).await.unwrap(),
    );
    writer
        .write_entry_whole(
            async_zip::ZipEntryBuilder::new(SHARE_ENTRY.into(), async_zip::Compression::Stored),
            share.to_string().as_bytes(),
        )
        .await
        .unwrap();
    let mut file = writer.close().await.unwrap().into_inner();
    tokio::io::AsyncWriteExt::flush(&mut file).await.unwrap();

    let export = scratch.join("export.mrpack");
    let scan = SettingsScan::default();
    replace_share_settings(&source, &export, &scan)
        .await
        .unwrap();
    let whole = std::fs::metadata(&export).unwrap().len();
    std::fs::write(&export, b"old").unwrap();
    let error = with_file_limit(whole - 1, replace_share_settings(&source, &export, &scan))
        .await
        .expect_err("the end of the zip does not fit");
    assert!(matches!(error, ContentError::StdIo(_)), "{error:?}");
    assert_eq!(std::fs::read(&export).unwrap(), b"old");
    assert_eq!(
        files_in(scratch.path()),
        ["export.mrpack", "settings.json", "source.mrpack"]
    );
}
