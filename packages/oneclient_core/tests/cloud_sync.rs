#![recursion_limit = "256"]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oneclient_common::domain::{ContentType, GameLoader};
use oneclient_content::packages::PackageStore;
use oneclient_core::LauncherState;
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions};
use oneclient_core::sync::{
    CloudSync, LocalSyncStore, Resolution, SyncAccount, SyncLedger, SyncOutcome, SyncStatus,
    SyncStore,
};
use uuid::Uuid;

fn jar(tag: &str) -> Vec<u8> {
    let mut bytes = b"PK\x05\x06".to_vec();
    bytes.extend([0; 16]);
    bytes.extend((tag.len() as u16).to_le_bytes());
    bytes.extend(tag.as_bytes());
    bytes
}

struct Machine {
    state: Arc<LauncherState>,
    sync: CloudSync,
}

impl Machine {
    async fn new(scratch: &Path, cloud: &Path, name: &str) -> Self {
        let state = oneclient_core::dev::ephemeral_state().await.unwrap();
        let dir = scratch.join(name);
        let sync = CloudSync::new(
            Arc::new(LocalSyncStore::new(cloud)),
            SyncLedger::at(dir.join("state.json")),
            name,
            dir.join("incoming"),
        );
        Self { state, sync }
    }

    async fn game_dir(&self, cluster_id: i64) -> PathBuf {
        self.state
            .clusters
            .get(cluster_id)
            .await
            .unwrap()
            .game_dir()
            .unwrap()
    }

    async fn write(&self, cluster_id: i64, file: &str, bytes: &[u8]) {
        let path = self.game_dir(cluster_id).await.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    async fn read(&self, cluster_id: i64, file: &str) -> Vec<u8> {
        std::fs::read(self.game_dir(cluster_id).await.join(file)).unwrap()
    }

    async fn status(&self, account: &SyncAccount, cluster_id: i64) -> Option<SyncStatus> {
        self.sync
            .statuses(account)
            .await
            .unwrap()
            .get(&cluster_id)
            .cloned()
    }

    async fn mods(&self, cluster_id: i64) -> Vec<String> {
        let ctx = self.state.services.content();
        let mut names: Vec<String> = PackageStore::list_linked_artifacts(cluster_id, &ctx)
            .await
            .unwrap()
            .into_iter()
            .filter(|link| link.content_type == ContentType::Mod)
            .map(|link| link.cluster_file_name)
            .collect();
        names.sort();
        names
    }
}

async fn create_instance(machine: &Machine, name: &str) -> i64 {
    let global = machine.state.settings.read().global_game_settings.clone();
    let mut options = CreateClusterOptions::new(name, "1.21.1", GameLoader::Fabric)
        .kind(ClusterKind::Modded)
        .user_created(true);
    options.mc_loader_version = Some("0.16.5".into());
    machine
        .state
        .clusters
        .create(&global, options)
        .await
        .unwrap()
        .id
}

async fn add_jar(machine: &Machine, scratch: &Path, cluster_id: i64, name: &str) {
    let path = scratch.join(name);
    std::fs::write(&path, jar(name)).unwrap();
    PackageStore::import_local_files(
        &[(path, ContentType::Mod)],
        cluster_id,
        &machine.state.services.content(),
    )
    .await
    .unwrap();
}

async fn add_large_jar(machine: &Machine, scratch: &Path, cluster_id: i64) {
    let path = scratch.join("large.jar");
    let mut bytes = vec![7; 17 * 1024 * 1024];
    bytes.extend(jar("large"));
    std::fs::write(&path, bytes).unwrap();
    PackageStore::import_local_files(
        &[(path, ContentType::Mod)],
        cluster_id,
        &machine.state.services.content(),
    )
    .await
    .unwrap();
}

fn on_big_stack<F: Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(test());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[tokio::test]
async fn the_local_store_checks_revisions() {
    let scratch = polyio::testing::ScratchDir::new("sync-store-revisions");
    let store = LocalSyncStore::new(scratch.path().join("cloud"));
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let payload = scratch.path().join("a.mrpack");
    std::fs::write(&payload, b"one").unwrap();
    let meta = oneclient_core::sharing::ShareMeta {
        format: 1,
        name: "Pack".into(),
        mc_version: "1.21.1".into(),
        mc_loader: GameLoader::Fabric,
        kind: ClusterKind::Modded,
        size: 3,
        sha512: "00".into(),
        created_at: None,
    };
    let upload = oneclient_core::sync::SyncUpload {
        meta: &meta,
        provisioned: false,
        device: "test",
    };

    let created = store.create(&account, &payload, upload).await.unwrap();
    assert_eq!(created.revision, 1);
    let updated = store
        .put(&account, &created.id, 1, &payload, upload)
        .await
        .unwrap();
    assert_eq!(updated.revision, 2);
    assert!(matches!(
        store.put(&account, &created.id, 1, &payload, upload).await,
        Err(oneclient_core::sync::SyncError::Conflict { revision: 2, .. })
    ));

    let stranger = SyncAccount {
        id: Uuid::new_v4(),
        name: "Alex".into(),
        token: None,
    };
    assert!(store.list(&stranger).await.unwrap().is_empty());
    assert_eq!(store.list(&account).await.unwrap().len(), 1);

    store.delete(&account, &created.id, Some(2)).await.unwrap();
    let listed = store.list(&account).await.unwrap();
    assert!(listed[0].deleted);
    assert!(matches!(
        store
            .download(&account, &created.id, &scratch.path().join("out.mrpack"))
            .await,
        Err(oneclient_core::sync::SyncError::Deleted(_))
    ));
}

#[test]
fn instances_sync_between_two_machines() {
    on_big_stack(two_machines);
}

async fn two_machines() {
    let scratch = polyio::testing::ScratchDir::new("sync-two-machines");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let b = Machine::new(scratch.path(), &cloud, "machine-b").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };

    let on_a = create_instance(&a, "Sync Pack").await;
    add_jar(&a, scratch.path(), on_a, "first.jar").await;
    a.write(on_a, "options.txt", b"fov:0.5").await;
    a.write(on_a, "config/polysprint/main.json", b"{\"on\":true}")
        .await;
    a.write(on_a, "config/session-token.json", b"secret").await;
    a.write(on_a, "saves/World A/level.dat", b"a-world").await;

    assert_eq!(
        a.sync.enable(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Pushed { revision: 1 }
    );
    assert_eq!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Unchanged,
        "an untouched instance exports the same way twice"
    );

    let report = b.sync.sync_all(&b.state, &account).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.created.len(), 1);
    let on_b = report.created[0];
    let pulled = b.state.clusters.get(on_b).await.unwrap();
    assert_eq!(pulled.name, "Sync Pack");
    assert_eq!(pulled.mc_loader, GameLoader::Fabric);
    assert_eq!(pulled.mc_loader_version.as_deref(), Some("0.16.5"));
    assert_eq!(b.mods(on_b).await, vec!["first.jar".to_string()]);
    assert_eq!(b.read(on_b, "options.txt").await, b"fov:0.5");
    assert_eq!(
        b.read(on_b, "config/polysprint/main.json").await,
        b"{\"on\":true}"
    );
    let b_dir = b.game_dir(on_b).await;
    assert!(!b_dir.join("config/session-token.json").exists());
    assert!(!b_dir.join("saves/World A").exists());
    assert_eq!(b.status(&account, on_b).await, Some(SyncStatus::Synced));
    assert_eq!(
        b.sync.sync_cluster(&b.state, &account, on_b).await.unwrap(),
        SyncOutcome::Unchanged
    );

    b.write(on_b, "saves/World B/level.dat", b"b-world").await;
    a.write(on_a, "config/polysprint/main.json", b"{\"on\":false}")
        .await;
    add_jar(&a, scratch.path(), on_a, "second.jar").await;
    assert_eq!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Pushed { revision: 2 }
    );
    let report = b.sync.sync_all(&b.state, &account).await.unwrap();
    assert_eq!(report.pulled, vec![on_b]);
    assert!(report.created.is_empty());
    assert_eq!(
        b.mods(on_b).await,
        vec!["first.jar".to_string(), "second.jar".to_string()]
    );
    assert_eq!(
        b.read(on_b, "config/polysprint/main.json").await,
        b"{\"on\":false}"
    );
    assert_eq!(b.read(on_b, "saves/World B/level.dat").await, b"b-world");

    a.write(on_a, "options.txt", b"fov:a").await;
    b.write(on_b, "options.txt", b"fov:b").await;
    assert_eq!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Pushed { revision: 3 }
    );
    assert_eq!(
        b.sync.sync_cluster(&b.state, &account, on_b).await.unwrap(),
        SyncOutcome::Conflict {
            revision: 3,
            interrupted: false,
        }
    );
    assert_eq!(
        b.status(&account, on_b).await,
        Some(SyncStatus::Conflict {
            revision: 3,
            interrupted: false,
        })
    );
    assert_eq!(b.read(on_b, "options.txt").await, b"fov:b");

    let SyncOutcome::Copied {
        copy_cluster_id: copy,
    } = b
        .sync
        .resolve(&b.state, &account, on_b, Resolution::KeepBoth)
        .await
        .unwrap()
    else {
        panic!("keeping both makes a copy");
    };
    assert_ne!(copy, on_b);
    assert_eq!(b.read(on_b, "options.txt").await, b"fov:b");
    assert_eq!(b.read(copy, "options.txt").await, b"fov:a");
    assert_eq!(b.status(&account, on_b).await, Some(SyncStatus::Synced));
    assert_eq!(b.status(&account, copy).await, Some(SyncStatus::Synced));

    let report = a.sync.sync_all(&a.state, &account).await.unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(report.pulled.is_empty());
    assert_eq!(report.created.len(), 1, "B's copy shows up on A");
    let b_copy_on_a = report.created[0];
    assert_eq!(a.read(b_copy_on_a, "options.txt").await, b"fov:b");
    assert_eq!(a.read(on_a, "options.txt").await, b"fov:a");

    a.write(on_a, "options.txt", b"fov:a2").await;
    b.write(copy, "options.txt", b"fov:b2").await;
    a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap();
    assert!(matches!(
        b.sync.sync_cluster(&b.state, &account, copy).await.unwrap(),
        SyncOutcome::Conflict { .. }
    ));
    assert!(matches!(
        b.sync
            .resolve(&b.state, &account, copy, Resolution::KeepCloud)
            .await
            .unwrap(),
        SyncOutcome::Pulled { .. }
    ));
    assert_eq!(b.read(copy, "options.txt").await, b"fov:a2");

    a.write(on_a, "options.txt", b"fov:a3").await;
    b.write(copy, "options.txt", b"fov:b3").await;
    a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap();
    assert!(matches!(
        b.sync.sync_cluster(&b.state, &account, copy).await.unwrap(),
        SyncOutcome::Conflict { .. }
    ));
    assert!(matches!(
        b.sync
            .resolve(&b.state, &account, copy, Resolution::KeepLocal)
            .await
            .unwrap(),
        SyncOutcome::Pushed { .. }
    ));
    assert!(matches!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Pulled { .. }
    ));
    assert_eq!(a.read(on_a, "options.txt").await, b"fov:b3");

    a.sync.disable(&account, b_copy_on_a).await.unwrap();
    assert_eq!(a.status(&account, b_copy_on_a).await, None);
    let report = b.sync.sync_all(&b.state, &account).await.unwrap();
    assert_eq!(report.removed, vec![on_b]);
    assert!(
        b.state.clusters.get(on_b).await.is_ok(),
        "the local copy stays"
    );
    assert_eq!(b.status(&account, on_b).await, None);

    a.sync.cluster_deleted(Some(&account), on_a).await.unwrap();
    let report = b.sync.sync_all(&b.state, &account).await.unwrap();
    assert_eq!(report.removed, vec![copy]);
    assert!(b.sync.statuses(&account).await.unwrap().is_empty());
}

#[test]
fn left_out_settings_stay_on_each_machine() {
    on_big_stack(left_out_settings);
}

async fn left_out_settings() {
    let scratch = polyio::testing::ScratchDir::new("sync-left-out");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let b = Machine::new(scratch.path(), &cloud, "machine-b").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };

    let on_a = create_instance(&a, "Left Out").await;
    a.write(on_a, "options.txt", b"fov:a").await;
    a.write(on_a, "config/shared.json", b"{\"v\":1}").await;
    a.sync.enable(&a.state, &account, on_a).await.unwrap();
    let report = b.sync.sync_all(&b.state, &account).await.unwrap();
    let on_b = report.created[0];
    assert_eq!(b.read(on_b, "options.txt").await, b"fov:a");

    let left_out: std::collections::BTreeSet<String> =
        ["options.txt".to_string()].into_iter().collect();
    assert_eq!(
        a.sync
            .set_left_out(&a.state, &account, on_a, left_out.clone())
            .await
            .unwrap(),
        SyncOutcome::Pushed { revision: 2 }
    );
    let report = b.sync.sync_all(&b.state, &account).await.unwrap();
    assert_eq!(report.pulled, vec![on_b]);
    assert_eq!(
        b.sync.left_out(on_b).await.unwrap(),
        left_out,
        "the choice follows the instance to other computers"
    );

    b.write(on_b, "options.txt", b"fov:b").await;
    assert_eq!(
        b.sync.sync_cluster(&b.state, &account, on_b).await.unwrap(),
        SyncOutcome::Unchanged
    );
    a.write(on_a, "options.txt", b"fov:a2").await;
    a.write(on_a, "config/shared.json", b"{\"v\":2}").await;
    assert_eq!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Pushed { revision: 3 }
    );
    let report = b.sync.sync_all(&b.state, &account).await.unwrap();
    assert_eq!(report.pulled, vec![on_b]);
    assert_eq!(b.read(on_b, "config/shared.json").await, b"{\"v\":2}");
    assert_eq!(b.read(on_b, "options.txt").await, b"fov:b");
    assert_eq!(a.read(on_a, "options.txt").await, b"fov:a2");
}

#[test]
fn left_out_embedded_files_are_not_exported() {
    on_big_stack(left_out_embedded_files);
}

async fn left_out_embedded_files() {
    use oneclient_core::clusters::{
        ExportMode, ExportOptions, export_cluster_with, list_embedded_files,
    };

    let scratch = polyio::testing::ScratchDir::new("share-left-out");
    let machine = Machine::new(scratch.path(), &scratch.path().join("cloud"), "machine").await;
    let cluster_id = create_instance(&machine, "Left Out Files").await;
    add_jar(&machine, scratch.path(), cluster_id, "keep.jar").await;
    add_jar(&machine, scratch.path(), cluster_id, "private.jar").await;

    let mut listed: Vec<String> =
        list_embedded_files(&machine.state, cluster_id, ExportMode::OneClient)
            .await
            .unwrap()
            .into_iter()
            .map(|file| file.path)
            .collect();
    listed.sort();
    assert_eq!(listed, ["mods/keep.jar", "mods/private.jar"]);

    let options = ExportOptions::new(ExportMode::OneClient)
        .with_left_out_files(["mods/private.jar".to_string()].into_iter().collect());
    let report = export_cluster_with(
        &machine.state,
        cluster_id,
        &scratch.path().join("out.share"),
        options,
        None,
    )
    .await
    .unwrap();
    assert_eq!(report.embedded, ["mods/keep.jar"]);
}

#[test]
fn an_interrupted_pull_asks_which_copy_to_keep() {
    on_big_stack(interrupted_pull);
}

async fn interrupted_pull() {
    let scratch = polyio::testing::ScratchDir::new("sync-interrupted");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let on_a = create_instance(&a, "Pack").await;
    a.write(on_a, "options.txt", b"fov:cloud").await;
    a.sync.enable(&a.state, &account, on_a).await.unwrap();

    let ledger = a.sync.ledger();
    let mut entry = ledger.find(account.id, on_a).await.unwrap().unwrap();
    entry.applying = true;
    ledger.upsert(entry).await.unwrap();
    a.write(on_a, "options.txt", b"fov:edited").await;

    assert!(matches!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Conflict {
            interrupted: true,
            ..
        }
    ));
    assert_eq!(a.read(on_a, "options.txt").await, b"fov:edited");

    a.sync
        .resolve(&a.state, &account, on_a, Resolution::KeepCloud)
        .await
        .unwrap();
    assert_eq!(a.read(on_a, "options.txt").await, b"fov:cloud");
    assert_eq!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Unchanged
    );
}

#[test]
fn only_changes_worth_syncing_are_noticed() {
    on_big_stack(noticed_changes);
}

async fn noticed_changes() {
    let scratch = polyio::testing::ScratchDir::new("sync-noticed");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let on_a = create_instance(&a, "Pack").await;
    a.sync.enable(&a.state, &account, on_a).await.unwrap();
    a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap();
    let probe = || async {
        let entry = a.sync.ledger().find(account.id, on_a).await.unwrap();
        entry.unwrap().probe
    };
    let before = probe().await;
    a.state
        .clusters
        .add_playtime(on_a, std::time::Duration::from_secs(60))
        .await
        .unwrap();
    a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap();
    assert_eq!(probe().await, before, "playing alone changes nothing");

    add_large_jar(&a, scratch.path(), on_a).await;
    assert_eq!(
        a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap(),
        SyncOutcome::Pushed { revision: 2 }
    );
}

#[test]
fn a_damaged_sync_file_stops_syncing() {
    on_big_stack(damaged_sync_file);
}

async fn damaged_sync_file() {
    let scratch = polyio::testing::ScratchDir::new("sync-damaged");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let on_a = create_instance(&a, "Pack").await;
    a.sync.enable(&a.state, &account, on_a).await.unwrap();
    let state_file = scratch.path().join("machine-a").join("state.json");
    std::fs::write(&state_file, b"[{").unwrap();

    assert!(a.sync.sync_all(&a.state, &account).await.is_err());
    assert_eq!(std::fs::read(&state_file).unwrap(), b"[{");
    assert_eq!(a.state.clusters.list().await.unwrap().len(), 1);
}

#[test]
fn damaged_sync_settings_install_nothing() {
    on_big_stack(damaged_sync_settings);
}

async fn damaged_sync_settings() {
    let scratch = polyio::testing::ScratchDir::new("sync-damaged-settings");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let b = Machine::new(scratch.path(), &cloud, "machine-b").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let on_a = create_instance(&a, "Pack").await;
    a.sync.enable(&a.state, &account, on_a).await.unwrap();
    let dir = scratch.path().join("machine-b");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.json"), b"{").unwrap();

    assert!(b.sync.sync_all(&b.state, &account).await.is_err());
    assert!(b.state.clusters.list().await.unwrap().is_empty());
}

#[test]
fn an_old_fingerprint_does_not_cause_a_conflict() {
    on_big_stack(old_fingerprint);
}

async fn old_fingerprint() {
    let scratch = polyio::testing::ScratchDir::new("sync-old-fingerprint");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let b = Machine::new(scratch.path(), &cloud, "machine-b").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let on_a = create_instance(&a, "Pack").await;
    add_large_jar(&a, scratch.path(), on_a).await;
    a.sync.enable(&a.state, &account, on_a).await.unwrap();
    let on_b = b.sync.sync_all(&b.state, &account).await.unwrap().created[0];

    let ledger = b.sync.ledger();
    let mut entry = ledger.find(account.id, on_b).await.unwrap().unwrap();
    let payload = scratch.path().join("payload.mrpack");
    b.sync
        .store()
        .download(&account, &entry.remote, &payload)
        .await
        .unwrap();
    let old = oneclient_core::sync::legacy_fingerprint(&payload)
        .await
        .unwrap();
    assert_ne!(old, entry.fingerprint);
    entry.fingerprint = old;
    entry.counts_large_files = false;
    ledger.upsert(entry).await.unwrap();

    a.write(on_a, "options.txt", b"fov:new").await;
    a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap();
    assert!(matches!(
        b.sync.sync_cluster(&b.state, &account, on_b).await.unwrap(),
        SyncOutcome::Pulled { .. }
    ));
    assert_eq!(b.read(on_b, "options.txt").await, b"fov:new");
}

#[test]
fn a_full_sync_lets_a_queued_sync_go_first() {
    on_big_stack(queued_sync);
}

async fn queued_sync() {
    let scratch = polyio::testing::ScratchDir::new("cloud-sync-queued");
    let machine = Machine::new(scratch.path(), &scratch.path().join("cloud"), "a").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let cluster = create_instance(&machine, "Pack").await;
    machine.write(cluster, "options.txt", b"fov:0.5").await;
    machine
        .sync
        .enable(&machine.state, &account, cluster)
        .await
        .unwrap();
    machine.write(cluster, "options.txt", b"fov:0.9").await;

    let (full, late, queued) = tokio::join!(
        machine.sync.sync_all(&machine.state, &account),
        machine.sync.sync_cluster_by(
            &machine.state,
            &account,
            cluster,
            tokio::time::Instant::now()
        ),
        machine.sync.sync_cluster(&machine.state, &account, cluster),
    );
    let report = full.unwrap();

    assert!(late.is_err());
    assert!(matches!(queued.unwrap(), SyncOutcome::Pushed { .. }));
    assert!(report.pulled.is_empty());
    assert!(report.conflicts.is_empty());
    assert!(report.removed.is_empty());
    assert!(report.failed.is_empty());
}

#[test]
fn a_large_mod_the_old_version_missed_is_not_removed() {
    on_big_stack(missed_large_mod);
}

async fn missed_large_mod() {
    let scratch = polyio::testing::ScratchDir::new("sync-missed-large-mod");
    let cloud = scratch.path().join("cloud");
    let a = Machine::new(scratch.path(), &cloud, "machine-a").await;
    let b = Machine::new(scratch.path(), &cloud, "machine-b").await;
    let account = SyncAccount {
        id: Uuid::new_v4(),
        name: "Steve".into(),
        token: None,
    };
    let on_a = create_instance(&a, "Pack").await;
    a.sync.enable(&a.state, &account, on_a).await.unwrap();
    let on_b = b.sync.sync_all(&b.state, &account).await.unwrap().created[0];

    let ledger = b.sync.ledger();
    let mut entry = ledger.find(account.id, on_b).await.unwrap().unwrap();
    entry.counts_large_files = false;
    ledger.upsert(entry).await.unwrap();
    add_large_jar(&b, scratch.path(), on_b).await;
    let mods = b.mods(on_b).await;
    a.write(on_a, "options.txt", b"fov:new").await;
    a.sync.sync_cluster(&a.state, &account, on_a).await.unwrap();

    for _ in 0..2 {
        assert!(matches!(
            b.sync.sync_cluster(&b.state, &account, on_b).await.unwrap(),
            SyncOutcome::Conflict {
                interrupted: false,
                ..
            }
        ));
        assert_eq!(b.mods(on_b).await, mods);
    }
    let entry = ledger.find(account.id, on_b).await.unwrap().unwrap();
    assert!(entry.counts_large_files);
}
