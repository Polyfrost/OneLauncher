#![recursion_limit = "256"]
mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, TimeDelta, Utc};
use oneclient_common::Patch;
use oneclient_common::domain::{ContentType, GameLoader, PackageUpdateMode, ProviderId};
use oneclient_content::bundles::on_user_remove_artifact;
use oneclient_content::packages::{
    FileIdentity, InstalledPackage, PackageBody, PackageError, PackageProvider, PackageStore, Page,
    ProjectDetail, ProjectSummary, SearchFilters, VersionDetail, VersionFile, VersionLookup,
    VersionSummary,
};
use oneclient_content::{ContentCtx, ContentResult};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{
    ModpackSource, ModpackUpdateOffer, ModpackUpdateText, create_modpack_instance,
    install_modpack_instance, offer_modpack_update, prepare_modpack, refresh_modpack_update,
};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use oneclient_events::{Answer, Event, EventBus, Notification};
use polyio::testing::ScratchDir;

const OUR_PACK: &str = "QhX1nx34";
const TEXT: &ModpackUpdateText = &ModpackUpdateText::ENGLISH;

#[derive(Default)]
struct Served {
    latest: Mutex<Option<VersionDetail>>,
    lookups: AtomicUsize,
    offline: AtomicBool,
}

struct FakeProvider(ProviderId, Arc<Served>);

impl FakeProvider {
    fn latest(&self) -> ContentResult<VersionDetail> {
        if self.1.offline.load(Ordering::SeqCst) {
            return Err(PackageError::ProviderNotRegistered(self.0).into());
        }
        Ok(self.1.latest.lock().unwrap().clone().unwrap())
    }
}

#[async_trait::async_trait]
impl PackageProvider for FakeProvider {
    fn id(&self) -> ProviderId {
        self.0
    }
    async fn search(
        &self,
        _: &SearchFilters,
        _: &ContentCtx,
    ) -> ContentResult<Page<ProjectSummary>> {
        unreachable!()
    }
    async fn get_project(&self, id: &str, _: &ContentCtx) -> ContentResult<ProjectDetail> {
        Ok(ProjectDetail {
            id: id.into(),
            slug: id.into(),
            provider: self.0,
            content_type: ContentType::Modpack,
            name: "OneClient".into(),
            summary: String::new(),
            author: String::new(),
            members: Vec::new(),
            gallery: Vec::new(),
            body: PackageBody::Raw(String::new()),
            license: None,
            links: Vec::new(),
            version_ids: Vec::new(),
            game_versions: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            created: chrono::Utc::now(),
            updated: chrono::Utc::now(),
            downloads: 0,
        })
    }
    async fn get_projects(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<ProjectDetail>> {
        Ok(Vec::new())
    }
    async fn list_versions(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<GameLoader>,
        _: usize,
        _: usize,
        _: &ContentCtx,
    ) -> ContentResult<Page<VersionSummary>> {
        unreachable!("the full version list is several megabytes")
    }
    async fn get_version(&self, _: &str, id: &str, _: &ContentCtx) -> ContentResult<VersionDetail> {
        let latest = self.latest()?;
        assert_eq!(latest.version_id, id);
        Ok(latest)
    }
    async fn get_versions(
        &self,
        _: &[String],
        _: &ContentCtx,
    ) -> ContentResult<Vec<VersionDetail>> {
        Ok(Vec::new())
    }
    async fn lookup_versions(
        &self,
        _: &[FileIdentity],
        _: &ContentCtx,
    ) -> ContentResult<VersionLookup> {
        Ok(HashMap::new())
    }
    async fn latest_for_game_version(
        &self,
        packages: &[InstalledPackage],
        _: &str,
        _: GameLoader,
        _: &ContentCtx,
    ) -> ContentResult<HashMap<String, VersionDetail>> {
        self.1.lookups.fetch_add(1, Ordering::SeqCst);
        let latest = self.latest()?;
        Ok(packages
            .iter()
            .map(|package| (package.hash.clone(), latest.clone()))
            .collect())
    }
}

fn jar(tag: &str) -> Vec<u8> {
    let mut bytes = b"PK\x05\x06".to_vec();
    bytes.extend([0; 16]);
    bytes.extend((tag.len() as u16).to_le_bytes());
    bytes.extend(tag.as_bytes());
    bytes
}

fn index(version: &str, files: Vec<serde_json::Value>) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": version,
        "name": "OneClient",
        "files": files,
        "dependencies": { "minecraft": "1.21.1", "fabric-loader": "0.16.5" },
    }))
    .unwrap()
}

/// Every test shares one launcher folder, and instances of the same name in it
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Setup {
    _alone: tokio::sync::MutexGuard<'static, ()>,
    state: Arc<LauncherState>,
    events: oneclient_events::EventReceiver,
    served: Arc<Served>,
    cluster_id: i64,
    game_dir: PathBuf,
    scratch: ScratchDir,
    asked_titles: Vec<String>,
}

impl Setup {
    async fn new(project_id: &str) -> Self {
        Self::with_installed_age(project_id, TimeDelta::days(12)).await
    }

    async fn with_installed_age(project_id: &str, age: TimeDelta) -> Self {
        let alone = ONE_AT_A_TIME.lock().await;
        let mut state = oneclient_core::dev::ephemeral_state().await.unwrap();
        let served = Arc::new(Served::default());
        let (tx, events) = tokio::sync::mpsc::unbounded_channel();
        let services = &mut Arc::get_mut(&mut state).unwrap().services;
        services.events = EventBus::new(tx);
        for id in [ProviderId::Modrinth, ProviderId::CurseForge] {
            services
                .packages
                .register(Arc::new(FakeProvider(id, Arc::clone(&served))));
        }

        let scratch = ScratchDir::new("modpack-update");
        let archive = scratch.path().join("v1.mrpack");
        common::write_archive(
            &archive,
            vec![
                ("modrinth.index.json", index("1", Vec::new())),
                ("overrides/config/edited.toml", b"v1".to_vec()),
                ("overrides/config/untouched.toml", b"v1".to_vec()),
                ("overrides/mods/pack-old.jar", jar("pack-old")),
                ("overrides/mods/turned-off.jar", jar("turned-off")),
            ],
        )
        .await;
        let prepared = prepare_modpack(&state, &ModpackSource::File(archive), None)
            .await
            .unwrap();
        let cluster = create_modpack_instance(&state, &prepared).await.unwrap();
        install_modpack_instance(&state, cluster.id, &prepared, None)
            .await
            .unwrap();
        let published = (Utc::now() - age).to_rfc3339();
        artifact_dao::upsert_provider_release(
            &state.services.db,
            ProviderId::Modrinth as i64,
            project_id,
            "v1",
            &prepared.artifact_hash,
            "OneClient v1",
            "1",
            Some(&published),
            "[]",
            "[]",
        )
        .await
        .unwrap();

        let cluster = state.clusters.get(cluster.id).await.unwrap();
        let game_dir = cluster.game_dir().unwrap();
        let setup = Self {
            _alone: alone,
            state,
            events,
            served,
            cluster_id: cluster.id,
            game_dir,
            scratch,
            asked_titles: Vec::new(),
        };
        setup.publish("v2").await;
        setup
    }

    async fn publish(&self, version: &str) {
        self.publish_with(version, Vec::new()).await;
    }

    async fn publish_with(&self, version: &str, files: Vec<serde_json::Value>) {
        let archive = self.scratch.path().join(format!("{version}.mrpack"));
        common::write_archive(
            &archive,
            vec![
                ("modrinth.index.json", index(version, files)),
                ("overrides/config/edited.toml", version.into()),
                ("overrides/config/untouched.toml", version.into()),
                ("overrides/mods/pack-new.jar", jar("pack-new")),
                ("overrides/mods/turned-off.jar", jar("turned-off")),
            ],
        )
        .await;
        let bytes = std::fs::read(&archive).unwrap();
        *self.served.latest.lock().unwrap() = Some(VersionDetail {
            version_id: version.into(),
            project_id: OUR_PACK.into(),
            name: format!("OneClient {version}"),
            version_number: version.into(),
            changelog: None,
            game_versions: vec!["1.21.1".into()],
            loaders: vec![GameLoader::Fabric],
            published: Utc::now(),
            downloads: 0,
            files: vec![VersionFile {
                sha1: polyio::sha1_bytes(&bytes),
                size: bytes.len() as u64,
                url: common::serve(bytes.clone(), bytes.len()).await,
                file_name: format!("{version}.mrpack"),
                primary: true,
                fingerprint: None,
            }],
            dependencies: Vec::new(),
        });
    }

    async fn refresh(&self) {
        refresh_modpack_update(Arc::clone(&self.state), self.cluster_id).await;
    }

    async fn offer(
        &mut self,
        manual: bool,
        answer: Option<&'static str>,
    ) -> (ModpackUpdateOffer, usize) {
        let offer = offer_modpack_update(&self.state, self.cluster_id, manual, TEXT);
        tokio::pin!(offer);
        let mut asked = 0;
        loop {
            tokio::select! {
                offer = &mut offer => return (offer, asked),
                Some(event) = self.events.recv() => {
                    if let Event::Notification(Notification::Prompt(request)) = event {
                        asked += 1;
                        self.asked_titles.push(request.title);
                        request.reply.send(answer.map(Answer::new)).unwrap();
                    }
                }
            }
        }
    }

    async fn move_answer_back(&self, by: TimeDelta) {
        let db = &self.state.services.db;
        let raw = flag_dao::get(db, self.cluster_id, ClusterFlag::ModpackUpdate)
            .await
            .unwrap()
            .unwrap();
        let mut found: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let declined: DateTime<Utc> = found["declined_at"].as_str().unwrap().parse().unwrap();
        found["declined_at"] = (declined - by).to_rfc3339().into();
        let raw = found.to_string();
        flag_dao::set(db, self.cluster_id, ClusterFlag::ModpackUpdate, Some(&raw))
            .await
            .unwrap();
    }

    async fn linked_hash(&self) -> Option<String> {
        let cluster = self.state.clusters.get(self.cluster_id).await.unwrap();
        cluster.linked_modpack_hash
    }

    async fn mods(&self) -> Vec<(String, bool)> {
        let content = self.state.services.content();
        let mut mods: Vec<_> = PackageStore::list_linked_artifacts(self.cluster_id, &content)
            .await
            .unwrap()
            .into_iter()
            .map(|link| (link.cluster_file_name, link.enabled))
            .collect();
        mods.sort();
        mods
    }

    async fn set_mode(&self, mode: PackageUpdateMode) {
        self.state
            .clusters
            .update_profile(
                self.cluster_id,
                oneclient_cluster::ProfileUpdate {
                    browser_update_mode: Patch::Set(mode),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.game_dir.join(path)).unwrap()
    }
}

#[tokio::test]
async fn our_pack_is_offered_and_keeps_what_the_player_changed() {
    let mut setup = Setup::new(OUR_PACK).await;
    let content = setup.state.services.content();

    std::fs::write(setup.game_dir.join("config/edited.toml"), "mine").unwrap();
    std::fs::write(setup.game_dir.join("options.txt"), "fov:1.0").unwrap();
    let own = setup.scratch.path().join("own.jar");
    std::fs::write(&own, jar("own")).unwrap();
    PackageStore::import_local_files(&[(own, ContentType::Mod)], setup.cluster_id, &content)
        .await
        .unwrap();
    let turned_off = polyio::sha1_bytes(&jar("turned-off"));
    PackageStore::set_artifact_enabled_to(setup.cluster_id, &turned_off, false, &content)
        .await
        .unwrap();

    let (offer, asked) = setup.offer(false, None).await;
    assert!(matches!(offer, ModpackUpdateOffer::Nothing));
    assert_eq!(asked, 0);
    assert_eq!(
        setup.served.lookups.load(Ordering::SeqCst),
        0,
        "a launch never waits on Modrinth to learn there is nothing to offer"
    );

    setup.refresh().await;
    let (offer, asked) = setup.offer(false, Some("modpack.update")).await;
    assert_eq!(asked, 1);
    let updated = match offer {
        ModpackUpdateOffer::Updated { updated, .. } => updated,
        ModpackUpdateOffer::NotApplied(err) | ModpackUpdateOffer::Interrupted(err) => {
            panic!("{err}")
        }
        _ => panic!("expected the pack to be updated"),
    };
    assert!(
        updated.report.failed.is_empty(),
        "{:?}",
        updated.report.failed
    );

    assert_eq!(setup.read("config/edited.toml"), "mine");
    assert_eq!(setup.read("config/untouched.toml"), "v2");
    assert_eq!(setup.read("options.txt"), "fov:1.0");
    assert_eq!(
        setup.mods().await,
        vec![
            ("own.jar".to_string(), true),
            ("pack-new.jar".to_string(), true),
            ("turned-off.jar".to_string(), false),
        ]
    );

    let (offer, asked) = setup.offer(false, None).await;
    assert!(matches!(offer, ModpackUpdateOffer::Nothing));
    assert_eq!(asked, 0);
}

#[tokio::test]
async fn other_packs_are_neither_looked_up_nor_offered() {
    let mut setup = Setup::new("SomeoneElsesPack").await;

    setup.refresh().await;
    let (offer, asked) = setup.offer(false, Some("modpack.update")).await;
    assert!(matches!(offer, ModpackUpdateOffer::Nothing));
    let (offer, asked_manually) = setup.offer(true, Some("modpack.update")).await;
    assert!(matches!(offer, ModpackUpdateOffer::Nothing));

    assert_eq!(asked + asked_manually, 0);
    assert_eq!(setup.served.lookups.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_declined_update_stays_quiet_for_days_even_when_new_builds_come_out() {
    let mut setup = Setup::new(OUR_PACK).await;
    let before = setup.linked_hash().await;

    setup.refresh().await;
    let (offer, asked) = setup.offer(false, Some("modpack.not_now")).await;
    assert!(matches!(offer, ModpackUpdateOffer::Declined));
    assert_eq!(asked, 1);

    setup.publish("v3").await;
    setup.refresh().await;
    let (offer, asked) = setup.offer(false, None).await;
    assert!(matches!(offer, ModpackUpdateOffer::Nothing));
    assert_eq!(asked, 0);

    setup.move_answer_back(TimeDelta::days(4)).await;
    setup.refresh().await;
    let (_, asked) = setup.offer(false, None).await;
    assert_eq!(asked, 1);
    assert_eq!(setup.linked_hash().await, before);
}

#[tokio::test]
async fn a_recent_build_is_only_updated_when_checked_by_hand() {
    let mut setup = Setup::with_installed_age(OUR_PACK, TimeDelta::hours(5)).await;

    setup.refresh().await;
    let (offer, asked) = setup.offer(false, None).await;
    assert!(matches!(offer, ModpackUpdateOffer::Nothing));
    assert_eq!(asked, 0);

    let (offer, asked) = setup.offer(true, Some("modpack.update")).await;
    assert!(matches!(offer, ModpackUpdateOffer::Updated { .. }));
    assert_eq!(asked, 1);
}

#[tokio::test]
async fn an_offer_nobody_answered_is_made_again() {
    let mut setup = Setup::new(OUR_PACK).await;
    setup.refresh().await;

    for _ in 0..2 {
        let (offer, asked) = setup.offer(false, None).await;
        assert!(matches!(offer, ModpackUpdateOffer::Declined));
        assert_eq!(asked, 1);
    }
}

#[tokio::test]
async fn the_setting_for_browser_packages_never_hides_or_applies_the_pack_update() {
    let mut setup = Setup::new(OUR_PACK).await;
    let before = setup.linked_hash().await;
    setup.refresh().await;

    for mode in [PackageUpdateMode::Skip, PackageUpdateMode::Automatic] {
        setup.set_mode(mode).await;
        let (_, asked) = setup.offer(false, None).await;
        assert_eq!(asked, 1);
        assert_eq!(setup.linked_hash().await, before);
    }
}

#[tokio::test]
async fn a_mod_the_player_removed_stays_removed() {
    let mut setup = Setup::new(OUR_PACK).await;
    let removed = polyio::sha1_bytes(&jar("turned-off"));
    on_user_remove_artifact(setup.cluster_id, &removed, &setup.state.services.content())
        .await
        .unwrap();

    setup.refresh().await;
    let (offer, _) = setup.offer(false, Some("modpack.update")).await;
    assert!(matches!(offer, ModpackUpdateOffer::Updated { .. }));
    assert_eq!(setup.mods().await, [("pack-new.jar".to_string(), true)]);
}

#[tokio::test]
async fn an_unreachable_modrinth_leaves_the_pack_as_it_is() {
    let mut setup = Setup::new(OUR_PACK).await;
    let (before, mods) = (setup.linked_hash().await, setup.mods().await);
    setup.refresh().await;
    setup.served.offline.store(true, Ordering::SeqCst);

    let (offer, asked) = setup.offer(false, Some("modpack.update")).await;
    assert!(matches!(offer, ModpackUpdateOffer::NotApplied(_)));
    assert_eq!(asked, 1);

    let (offer, asked) = setup.offer(true, None).await;
    assert!(matches!(offer, ModpackUpdateOffer::CheckFailed));
    assert_eq!(asked, 0);

    assert_eq!(setup.linked_hash().await, before);
    assert_eq!(setup.mods().await, mods);
}

fn served_file(path: &str, url: &str, sha1: &str) -> serde_json::Value {
    serde_json::json!({
        "path": path,
        "hashes": { "sha1": sha1, "sha512": "" },
        "downloads": [url],
        "fileSize": 64,
    })
}

#[tokio::test]
async fn a_mod_that_fails_to_download_leaves_the_pack_as_it_is() {
    let mut setup = Setup::new(OUR_PACK).await;
    let (before, mods) = (setup.linked_hash().await, setup.mods().await);
    let body = jar("served");
    let url = common::serve(body.clone(), body.len()).await;
    let wrong = polyio::sha1_bytes(b"another file");
    setup
        .publish_with(
            "v2-broken",
            vec![served_file("mods/broken.jar", &url, &wrong)],
        )
        .await;

    setup.refresh().await;
    let (offer, _) = setup.offer(false, Some("modpack.update")).await;
    let ModpackUpdateOffer::NotApplied(err) = offer else {
        panic!("nothing was changed, so the game can start");
    };
    assert!(err.contains("broken"), "{err}");
    assert_eq!(setup.linked_hash().await, before);
    assert_eq!(setup.mods().await, mods);
    assert_eq!(setup.read("config/untouched.toml"), "v1");
}

#[tokio::test]
async fn a_slow_download_can_be_left_for_the_next_launch() {
    let mut setup = Setup::new(OUR_PACK).await;
    let (before, mods) = (setup.linked_hash().await, setup.mods().await);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/slow.jar", listener.local_addr().unwrap());
    let sha1 = polyio::sha1_bytes(b"never sent");
    setup
        .publish_with("v2-slow", vec![served_file("mods/slow.jar", &url, &sha1)])
        .await;
    setup.refresh().await;

    let offer = offer_modpack_update(&setup.state, setup.cluster_id, false, TEXT);
    tokio::pin!(offer);
    let mut answers = ["modpack.update", "wait", "play"].into_iter();
    let mut stalled = Vec::new();
    let offer = loop {
        tokio::select! {
            offer = &mut offer => break offer,
            Ok((stream, _)) = listener.accept() => {
                stalled.push(stream);
                if stalled.len() == 1 {
                    tokio::time::pause();
                }
            }
            Some(event) = setup.events.recv() => {
                if let Event::Notification(Notification::Prompt(request)) = event {
                    let answer = answers.next().unwrap();
                    request.reply.send(Some(Answer::new(answer))).unwrap();
                }
            }
        }
    };
    tokio::time::resume();

    assert!(matches!(offer, ModpackUpdateOffer::Declined));
    assert_eq!(answers.next(), None);
    assert_eq!(setup.linked_hash().await, before);
    assert_eq!(setup.mods().await, mods);
}

#[tokio::test]
async fn an_update_that_stops_partway_is_offered_again_until_it_is_done() {
    let mut setup = Setup::new(OUR_PACK).await;
    let body = vec![b'x'; 64];
    let url = common::serve(body.clone(), body.len()).await;
    let file = served_file("config/extra.bin", &url, &polyio::sha1_bytes(&body));
    setup.publish_with("v2", vec![file]).await;
    let blocked = setup.game_dir.join("config/extra.bin");
    std::fs::create_dir_all(blocked.join("in-the-way")).unwrap();

    setup.refresh().await;
    let (offer, _) = setup.offer(false, Some("modpack.update")).await;
    let ModpackUpdateOffer::Updated { updated, .. } = offer else {
        panic!("the rest of the pack was updated");
    };
    assert_eq!(updated.report.failed, ["config/extra.bin"]);

    setup.refresh().await;
    let (offer, asked) = setup.offer(false, Some("modpack.not_now")).await;
    assert!(matches!(offer, ModpackUpdateOffer::Declined));
    assert_eq!(asked, 1);

    std::fs::remove_dir_all(&blocked).unwrap();
    let (offer, asked) = setup.offer(false, Some("modpack.update")).await;
    let ModpackUpdateOffer::Updated { updated, .. } = offer else {
        panic!("the update can be finished");
    };
    assert!(updated.report.failed.is_empty());
    assert_eq!(asked, 1);
    assert_eq!(
        setup.asked_titles.last().unwrap(),
        "Modpack update did not finish"
    );
    assert_eq!(std::fs::read(&blocked).unwrap(), body);

    let (offer, asked) = setup.offer(false, None).await;
    assert!(matches!(offer, ModpackUpdateOffer::Nothing));
    assert_eq!(asked, 0);
}
