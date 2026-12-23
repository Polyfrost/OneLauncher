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
fn progress_arriving_while_the_center_is_open_only_shows_in_the_panel() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let open = state.toggle_center(&mut inbox, false);
    state.handle_progress(&mut inbox, Uuid::new_v4(), "Importing".into(), 1, 3);
    let panel = state.snapshot(&inbox, open, None);
    assert_eq!(panel.inbox.len(), 1);
    assert!(panel.active_toast_entry_ids.is_empty());
    let closed = state.snapshot(&inbox, false, None);
    assert_eq!(closed.active_toast_entry_ids.len(), 1);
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

fn undo_spec(undo: &crate::install::InstallUndo) -> NotificationSpec {
    NotificationSpec {
        actions: vec![NotificationAction {
            label: "Undo".into(),
            kind: NotificationActionKind::UndoInstall(undo.clone(), "Survival".into()),
        }],
        ..spec("Installed")
    }
}

#[test]
fn shared_pack_retires_only_offers_in_the_same_folder_for_the_same_pack() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    for (id, hash) in [(1, "pack"), (2, "pack"), (3, "pack"), (1, "other")] {
        let undo = crate::install::InstallUndo::new(
            id,
            vec![oneclient_core::install::UndoPackage {
                hash: hash.into(),
                provider: oneclient_common::domain::ProviderId::Local,
                project_id: hash.into(),
                name: hash.into(),
                added_at: "now".into(),
                content_type: oneclient_common::domain::ContentType::ResourcePack,
            }],
        );
        state.push_custom(&mut inbox, undo_spec(&undo));
    }
    state.consume_shared_undos(&mut inbox, "pack", &[1, 2]);
    assert_eq!(inbox.len(), 2);
    for entry in inbox {
        let NotificationActionKind::UndoInstall(undo, _) = &entry.actions[0].kind else {
            panic!()
        };
        assert!(undo.cluster_id == 3 || undo.target_name() == "other");
    }
}

#[test]
fn an_install_keeps_its_undo_in_the_center_after_the_toast_goes() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let undo = crate::install::InstallUndo::new(3, Vec::new());

    let expired = state.push_custom(&mut inbox, undo_spec(&undo));
    state.expire_toast(&mut inbox, expired);
    let dismissed = state.push_custom(&mut inbox, undo_spec(&undo));
    state.dismiss_toast(&mut inbox, dismissed);

    assert!(inbox.iter().any(|e| e.id == expired));
    assert!(inbox.iter().any(|e| e.id == dismissed));
    assert!(state.active_toast_entry_ids().is_empty());
}

#[test]
fn dismissing_an_install_also_retires_its_retry_toast() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let undo = crate::install::InstallUndo::new(3, Vec::new());
    let id = state.push_custom(&mut inbox, undo_spec(&undo));
    let mut retry = undo_spec(&undo);
    retry.toast_only = true;
    state.push_custom(&mut inbox, retry);
    state.dismiss_notification(&mut inbox, id);
    assert!(inbox.is_empty());
    assert!(state.active_toast_entry_ids().is_empty());
}

#[test]
fn a_running_undo_hides_its_toast_and_a_successful_one_is_consumed() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let undo = crate::install::InstallUndo::new(3, Vec::new());
    let other = crate::install::InstallUndo::new(3, Vec::new());

    let id = state.push_custom(&mut inbox, undo_spec(&undo));
    let kept = state.push_custom(&mut inbox, undo_spec(&other));
    let mut retry_spec = undo_spec(&undo);
    retry_spec.toast_only = true;
    let retry_id = state.push_custom(&mut inbox, retry_spec);
    state.hide_undo_toasts(&mut inbox, &undo);
    assert_eq!(state.active_toast_entry_ids(), vec![kept]);
    assert!(
        inbox.iter().any(|e| e.id == id),
        "a failed attempt can still be retried from the center"
    );
    assert!(
        inbox.iter().all(|e| e.id != retry_id),
        "transient toast_only retry errors should not remain stranded in inbox"
    );

    state.consume_undo(&mut inbox, &undo);
    assert!(inbox.iter().all(|e| e.id != id));
    assert!(
        inbox.iter().any(|e| e.id == kept),
        "only that install's undo is spent"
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

#[test]
fn a_reset_keeps_the_undo_of_packs_it_leaves_installed() {
    use oneclient_content::packages::{ContentType, ProviderId};
    let undo = |content_type| {
        crate::install::InstallUndo::new(
            3,
            vec![oneclient_core::install::UndoPackage {
                provider: ProviderId::Modrinth,
                project_id: "project".into(),
                hash: "hash".into(),
                name: "Package".into(),
                content_type,
                added_at: "now".into(),
            }],
        )
    };
    for keep_packs in [true, false] {
        let mut state = NotificationState::default();
        let mut inbox = Vec::new();
        let removed = state.push_custom(&mut inbox, undo_spec(&undo(ContentType::Mod)));
        let shader = state.push_custom(&mut inbox, undo_spec(&undo(ContentType::Shader)));

        state.consume_cluster_undos(&mut inbox, 3, keep_packs);

        assert!(!inbox.iter().any(|entry| entry.id == removed));
        assert_eq!(inbox.iter().any(|entry| entry.id == shader), keep_packs);
    }
}

#[test]
fn deleting_an_instance_consumes_only_its_undos() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let deleted = crate::install::InstallUndo::new(3, Vec::new());
    let other = crate::install::InstallUndo::new(4, Vec::new());
    let original = state.push_custom(&mut inbox, undo_spec(&deleted));
    let retry = state.push_custom(&mut inbox, undo_spec(&deleted));
    let kept = state.push_custom(&mut inbox, undo_spec(&other));
    let regular = state.push_custom(&mut inbox, spec("Regular notice"));

    state.consume_cluster_undos(&mut inbox, 3, false);

    for id in [original, retry] {
        assert!(!inbox.iter().any(|entry| entry.id == id));
        assert!(!state.active_toast_entry_ids().contains(&id));
    }
    for id in [kept, regular] {
        assert!(inbox.iter().any(|entry| entry.id == id));
        assert!(state.active_toast_entry_ids().contains(&id));
    }
}

#[test]
fn opening_update_details_closes_only_the_update_toast() {
    let mut state = NotificationState::default();
    let mut inbox = Vec::new();
    let summary = ClusterUpdateSummary {
        cluster_id: 1,
        cluster_name: "Survival".into(),
        updated: Vec::new(),
        added: Vec::new(),
        optional: Vec::new(),
        removed: Vec::new(),
    };
    let update = state.push_custom(
        &mut inbox,
        NotificationSpec {
            actions: vec![NotificationAction {
                label: "Review".into(),
                kind: NotificationActionKind::OpenClusterUpdate(vec![summary.clone()]),
            }],
            ..spec("Instance updated")
        },
    );
    let installed = state.push_custom(&mut inbox, spec("Data pack installed"));

    state.open_cluster_update(&inbox, vec![summary], true);

    let toasts = state.active_toast_entry_ids();
    assert!(!toasts.contains(&update));
    assert!(toasts.contains(&installed));
}
