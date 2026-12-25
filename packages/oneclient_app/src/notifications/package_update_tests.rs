use super::*;
use oneclient_common::domain::ProviderId;

fn update(hash: &str) -> BrowserPackageUpdate {
    BrowserPackageUpdate {
        cluster_id: 1,
        hash: hash.into(),
        provider: ProviderId::Modrinth,
        project_id: "sodium".into(),
        installed_version_id: "v1".into(),
        installed_version_name: "1.0".into(),
        latest_version_id: "v2".into(),
        latest_version_name: "2.0".into(),
        display_name: "Sodium".into(),
        skipped: false,
    }
}

fn group(hashes: &[&str]) -> PackageUpdateGroup {
    PackageUpdateGroup {
        cluster_id: 1,
        cluster_name: "Test".into(),
        packages: hashes.iter().map(|hash| update(hash)).collect(),
    }
}

#[test]
fn the_launch_resumes_once_every_row_is_answered() {
    let mut state = NotificationState::default();
    let (done, mut wait) = oneshot::channel();
    state.open_package_updates(vec![group(&["a", "b"])], Some(done));

    state.resolve_package_update(1, "a");
    assert!(
        wait.try_recv().is_err(),
        "a launch must wait while rows are still unanswered"
    );

    state.resolve_package_update(1, "b");
    assert!(
        wait.try_recv().is_ok(),
        "the last answer releases the launch"
    );
    assert!(state.package_updates.is_none());
}

#[test]
fn dismissing_the_modal_still_releases_the_launch() {
    let mut state = NotificationState::default();
    let (done, mut wait) = oneshot::channel();
    state.open_package_updates(vec![group(&["a"])], Some(done));

    state.close_package_updates();

    assert!(
        wait.try_recv().is_ok(),
        "\"Not now\" declines the updates, not the launch"
    );
}

#[test]
fn nothing_to_show_releases_the_launch_immediately() {
    let mut state = NotificationState::default();
    let (done, mut wait) = oneshot::channel();

    state.open_package_updates(vec![group(&[])], Some(done));

    assert!(
        wait.try_recv().is_ok(),
        "a modal that never opens cannot be answered"
    );
    assert!(state.package_updates.is_none());
}

#[test]
fn a_second_modal_does_not_strand_the_first_launch() {
    let mut state = NotificationState::default();
    let (first, mut first_wait) = oneshot::channel();
    let (second, mut second_wait) = oneshot::channel();

    state.open_package_updates(vec![group(&["a"])], Some(first));
    state.open_package_updates(vec![group(&["b"])], Some(second));

    assert!(
        first_wait.try_recv().is_ok(),
        "the replaced launch is let go"
    );
    assert!(second_wait.try_recv().is_err(), "the new one still waits");
}

#[test]
fn resolving_an_unknown_package_is_a_no_op() {
    let mut state = NotificationState::default();
    let (done, mut wait) = oneshot::channel();
    state.open_package_updates(vec![group(&["a"])], Some(done));

    state.resolve_package_update(1, "not-here");
    state.resolve_package_update(99, "a");

    assert!(wait.try_recv().is_err());
    assert!(state.package_updates.is_some());
}

fn cluster(cluster_id: ClusterId) -> BlockedTarget {
    BlockedTarget::Cluster {
        cluster_id,
        bundle_name: oneclient_content::modpacks::MODPACK_BUNDLE_NAME.into(),
    }
}

#[test]
fn only_one_scan_claims_a_found_pack_download() {
    let pack = BlockedTarget::Pack(PackRetry::Install(ModpackSource::Provider {
        provider: ProviderId::CurseForge,
        project_id: "1".into(),
        version_id: "2".into(),
    }));
    let mut state = NotificationState::default();
    state.open_blocked_downloads(BlockedDownloads {
        target: pack.clone(),
        cluster_name: "Pack".into(),
        files: vec![blocked_file("aa")],
        added: HashSet::new(),
        open_when_done: false,
    });

    assert!(!state.take_blocked_downloads_for(&cluster(1)));
    assert!(state.take_blocked_downloads_for(&pack));
    assert!(!state.take_blocked_downloads_for(&pack));
}

fn blocked_file(sha1: &str) -> BlockedFile {
    BlockedFile {
        project_id: "1".into(),
        version_id: "2".into(),
        project_name: sha1.into(),
        file_name: format!("{sha1}.jar"),
        path: format!("mods/{sha1}.jar"),
        sha1: sha1.into(),
        size: 1,
        content_type: oneclient_content::packages::ContentType::Mod,
        page_url: None,
    }
}

#[test]
fn manual_downloads_for_a_second_instance_wait_their_turn() {
    let mut state = NotificationState::default();
    for (cluster_id, sha1) in [(1, "aa"), (2, "bb")] {
        state.open_blocked_downloads(BlockedDownloads {
            target: cluster(cluster_id),
            cluster_name: "Pack".into(),
            files: vec![blocked_file(sha1)],
            added: HashSet::new(),
            open_when_done: false,
        });
    }

    assert_eq!(state.take_blocked_downloads().unwrap().target, cluster(1));
    assert_eq!(state.take_blocked_downloads().unwrap().target, cluster(2));
    assert!(state.take_blocked_downloads().is_none());
}

#[test]
fn a_found_manual_download_stays_listed_as_added() {
    let mut state = NotificationState::default();
    state.open_blocked_downloads(BlockedDownloads {
        target: cluster(7),
        cluster_name: "Pack".into(),
        files: vec![blocked_file("aa"), blocked_file("bb")],
        added: HashSet::new(),
        open_when_done: true,
    });

    state.resolve_blocked_downloads(&cluster(8), &["aa".to_string()]);
    state.resolve_blocked_downloads(&cluster(7), &["aa".to_string()]);

    let blocked = state.take_blocked_downloads().unwrap();
    assert_eq!(blocked.files.len(), 2);
    assert!(blocked.is_added(&blocked.files[0]));
    assert!(!blocked.is_added(&blocked.files[1]));
    assert_eq!(
        blocked
            .remaining()
            .iter()
            .map(|file| file.sha1.as_str())
            .collect::<Vec<_>>(),
        vec!["bb"]
    );
}

fn spec(title: &str) -> NotificationSpec {
    NotificationSpec {
        title: title.to_string(),
        body: String::new(),
        level: Level::Info,
        icon: None,
        progress: None,
        actions: Vec::new(),
        toast_only: false,
    }
}

fn toast_only(title: &str) -> NotificationSpec {
    NotificationSpec {
        toast_only: true,
        ..spec(title)
    }
}

#[test]
fn a_hovered_download_stays_read_until_it_finishes() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let id = Uuid::new_v4();

    state.handle_progress(&mut inbox, id, "Downloading".into(), 1, 10);
    let entry_id = inbox[0].id;
    state.mark_read(&mut inbox, entry_id);

    state.handle_progress(&mut inbox, id, "Downloading".into(), 5, 10);
    assert_eq!(
        NotificationState::unread_count(&inbox),
        0,
        "progress ticks must not undo the hover"
    );

    state.handle_progress_complete(&mut inbox, id, "Done".into(), String::new(), Level::Info);
    assert_eq!(
        NotificationState::unread_count(&inbox),
        1,
        "the finished result is new again"
    );
}

#[test]
fn a_failed_task_finishes_as_an_error() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let id = Uuid::new_v4();

    state.handle_progress(&mut inbox, id, "Syncing".into(), 1, 4);
    state.handle_progress_complete(
        &mut inbox,
        id,
        "Failed".into(),
        String::new(),
        Level::Error,
    );

    assert_eq!(inbox.len(), 1, "the progress card turns into the result");
    assert_eq!(inbox[0].level, Level::Error);
}

#[test]
fn a_normal_notice_survives_its_toast_expiring() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();

    let id = state.push_custom(&mut inbox, spec("kept"));
    state.expire_toast(&mut inbox, id);

    assert!(
        inbox.iter().any(|e| e.id == id),
        "the inbox entry must stay"
    );
}

#[test]
fn a_toast_only_notice_is_dropped_when_its_toast_expires() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();

    let id = state.push_custom(&mut inbox, toast_only("gone"));
    state.expire_toast(&mut inbox, id);

    assert!(
        inbox.iter().all(|e| e.id != id),
        "a toast-only notice must not linger in the inbox"
    );
}

#[test]
fn a_toast_only_notice_is_dropped_when_its_toast_is_dismissed() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();

    let id = state.push_custom(&mut inbox, toast_only("gone"));
    state.dismiss_toast(&mut inbox, id);

    assert!(
        inbox.iter().all(|e| e.id != id),
        "a toast-only notice must not linger in the inbox"
    );
}
