use super::*;

const MERGED: &str = "config/fabric_loader_dependencies.json";

async fn install(root: &Path, rel: &str) -> ContentResult<OverrideSyncReport> {
    let zip = root.join("features.mrpack");
    tests::write_bundle(
        &zip,
        &[(format!("overrides/{rel}").as_str(), br#"{"new":1}"#)],
    )
    .await;
    sync_layered_overrides(
        &zip,
        "features",
        root,
        &[OVERRIDES_PREFIX],
        &|_| true,
        false,
        None,
    )
    .await
}

#[tokio::test]
async fn linked_config_cannot_remove_or_replace_another_instances_files() {
    let temp = polyio::tempdir().await.unwrap();
    let root = temp.dir_path();
    let rel = "config/player.json";
    install(root, rel).await.unwrap();
    let outside = polyio::tempdir().await.unwrap();
    let external = outside.dir_path().join("player.json");
    polyio::rename(root.join(rel), &external).await.unwrap();
    tokio::fs::remove_dir(root.join("config")).await.unwrap();
    polyio::symlink_dir(outside.dir_path(), root.join("config"))
        .await
        .unwrap();
    let report = release_bundle_overrides(root, "features").await.unwrap();
    assert_eq!(std::fs::read(&external).unwrap(), br#"{"new":1}"#);
    assert!(report.removed.is_empty());
    for target in ["config/nested/new.json", MERGED] {
        let report = install(root, target).await.unwrap();
        assert_eq!(report.conflicts, [target]);
        assert!(!root.join(target).exists());
    }
}

#[tokio::test]
async fn linked_metadata_cannot_receive_a_lock_or_merge_parts() {
    for folder in [
        PathBuf::from(".oneclient"),
        PathBuf::from(MERGED_DIR),
        PathBuf::from(MERGED_DIR)
            .join(merge_key(MERGED))
            .join(MERGED_PARTS),
    ] {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        let other = polyio::tempdir().await.unwrap();
        polyio::write_atomic(root.join(MERGED), br#"{"user":true}"#)
            .await
            .unwrap();
        let link = root.join(folder);
        polyio::create_dir_all(link.parent().unwrap())
            .await
            .unwrap();
        polyio::symlink_dir(other.dir_path(), &link).await.unwrap();
        let _ = install(root, MERGED).await;
        let _ = release_bundle_overrides(root, "features").await;
        assert_eq!(
            std::fs::read(root.join(MERGED)).unwrap(),
            br#"{"user":true}"#
        );
        assert_eq!(std::fs::read_dir(other.dir_path()).unwrap().count(), 0);
    }
}
#[tokio::test]
async fn release_never_recomposes_through_a_redirected_config_folder() {
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let other = polyio::tempdir().await.unwrap();
    polyio::write_atomic(root.join(MERGED), br#"{"user":true}"#)
        .await
        .unwrap();
    install(root, MERGED).await.unwrap();
    let original = std::fs::read(root.join(MERGED)).unwrap();
    assert!(merge_part_path(root, MERGED, "features").is_file());
    let outside = other.dir_path().join("config");
    polyio::rename(root.join("config"), &outside).await.unwrap();
    polyio::symlink_dir(&outside, root.join("config"))
        .await
        .unwrap();
    move_merge_parts(root, "features", "replacement").await;
    prune_merge_parts(root, "features", &HashSet::new()).await;
    assert!(merge_part_path(root, MERGED, "features").is_file());
    let report = release_bundle_overrides(root, "features").await.unwrap();
    assert_eq!(report.kept_edited, [MERGED]);
    assert_eq!(
        std::fs::read(other.dir_path().join(MERGED)).unwrap(),
        original
    );
}

#[cfg(windows)]
#[tokio::test]
async fn unreadable_existing_override_is_a_conflict() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let rel = "config/player.json";
    let dest = root.join(rel);
    polyio::write_atomic(&dest, b"saved").await.unwrap();
    let guard = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&dest)
        .unwrap();
    let report = install(root, rel).await.unwrap();
    assert_eq!(report.conflicts, [rel]);
    drop(guard);
    assert_eq!(std::fs::read(dest).unwrap(), b"saved");
}

#[cfg(windows)]
#[tokio::test]
async fn a_release_that_could_not_write_a_merged_file_can_be_tried_again() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = polyio::tempdir().await.unwrap();
    let root = tmp.dir_path();
    let dest = root.join(MERGED);
    polyio::write_atomic(&dest, br#"{"user":true}"#).await.unwrap();
    install(root, MERGED).await.unwrap();
    let guard = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&dest)
        .unwrap();
    assert!(release_bundle_overrides(root, "features").await.is_err());
    drop(guard);
    release_bundle_overrides(root, "features").await.unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), br#"{"user":true}"#);
}
