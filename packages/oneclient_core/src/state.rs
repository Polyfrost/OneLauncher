use std::sync::Arc;
use std::time::Duration;

use oneclient_db::DbPool;
use tokio::sync::Mutex;

use crate::clusters::ClusterManager;
use crate::images::ImageCacheStore;
use crate::settings::{LauncherSettings, store};
use crate::versions::VersionsManager;
use crate::{LauncherError, LauncherResult};
use oneclient_auth::AuthService;
use oneclient_common::paths;
use oneclient_content::bundles::{BundlesManager, Prefetches};
use oneclient_content::packages::provider::PackageProviderRegistry;
use oneclient_discord::DiscordRpc;
use oneclient_events::EventBus;
use oneclient_java::JavaService;
use oneclient_mc::MetadataStore;
use oneclient_net::RequestClient;

#[derive(Clone)]
pub struct LauncherServices {
    pub events: EventBus,
    pub requester: RequestClient,
    pub db: DbPool,
    pub packages: PackageProviderRegistry,
    pub prefetches: Arc<Prefetches>,
}

pub struct LauncherState {
    pub services: LauncherServices,
    pub settings: parking_lot::RwLock<LauncherSettings>,
    pub auth: Arc<AuthService>,
    pub java: JavaService,
    pub clusters: ClusterManager,
    pub metadata: Mutex<MetadataStore>,
    pub bundles: Arc<BundlesManager>,
    pub versions: Arc<VersionsManager>,
    pub images: ImageCacheStore,
    pub games: crate::game::GameProcessManager,
    pub discord: DiscordRpc,
}

impl LauncherServices {
    #[must_use]
    pub fn content(&self) -> oneclient_content::ContentCtx {
        oneclient_content::ContentCtx::new(
            self.db.clone(),
            self.requester.clone(),
            self.events.clone(),
            self.packages.clone(),
            self.prefetches.clone(),
        )
    }

    /// Both fields are refcounted handles so building this per call is cheap
    #[must_use]
    pub fn mc(&self) -> oneclient_mc::McCtx {
        oneclient_mc::McCtx::new(self.requester.clone(), self.events.clone())
    }
}

impl LauncherState {
    /// No side effects beyond opening the database and reading settings the
    /// background startup work is [`run_startup_tasks`] which the caller runs
    #[tracing::instrument(skip(events))]
    pub async fn new(events: EventBus) -> LauncherResult<Arc<Self>> {
        let saved = store::load_settings(None).await;
        if let Some(dir) = &saved.data_dir
            && crate::settings::data_dir::unavailable(dir, saved.expects_game_data())
        {
            return Err(LauncherError::DataDirUnavailable(dir.clone()));
        }

        let services = LauncherServices {
            events,
            db: oneclient_db::connect(paths::database_file()?).await?,
            // Defaults because loading settings needs the event bus already inside
            // `services` Real config is pushed in below before any request
            requester: RequestClient::new(oneclient_net::NetConfig::default())?,
            packages: PackageProviderRegistry::new(),
            prefetches: Arc::default(),
        };

        let mut settings = store::load_settings(Some(&services.events)).await;
        if settings.data_dir.is_some() && !settings.data_dir_seen {
            settings.data_dir_seen = true;
            if let Err(err) = store::save_settings(&settings).await {
                tracing::warn!("could not note that the data folder holds game data: {err}");
            }
        }

        oneclient_common::consent::init(settings.declined_tos);
        let net_config = crate::settings::net_config(&settings);
        oneclient_polyplus::set_base_url(&net_config.plus_api_url);
        services.requester.set_config(net_config);
        let auth =
            Arc::new(AuthService::load(services.requester.clone(), services.events.clone()).await?);
        for account in auth.list_accounts().await {
            oneclient_cluster::logs::censor_username(&account.username);
        }
        let host = crate::relocate::install_id().await.unwrap_or_else(|err| {
            tracing::warn!("Java runtimes are not tagged with this install: {err}");
            String::new()
        });
        oneclient_content::packages::store::use_hard_links(
            crate::relocate::current_dir_shared(settings.data_dir_adopted, &host).await,
        );
        let java = JavaService::new(
            std::sync::Arc::new(crate::java_store::SqlJavaStore::new(services.db.clone())),
            services.requester.clone(),
            services.events.clone(),
        )
        .with_host(host);
        let discord = DiscordRpc::spawn(settings.discord_enabled);

        let clusters = ClusterManager::new(services.db.clone());

        let state = Arc::new(Self {
            services,
            settings: parking_lot::RwLock::new(settings),
            auth,
            java,
            clusters,
            metadata: Mutex::new(MetadataStore::new()),
            bundles: Arc::new(BundlesManager::new()),
            versions: Arc::new(VersionsManager::from_cache().await),
            images: ImageCacheStore::new(),
            games: crate::game::GameProcessManager::new(),
            discord,
        });

        Ok(state)
    }
}

/// Java archives are the only downloads big enough for a leaked scratch file to
/// matter and they land flat in the java dir so this needs no recursion
async fn sweep_java_scratch_files() {
    let dir = match paths::java_dir() {
        Ok(dir) => dir,
        Err(err) => {
            tracing::warn!("could not resolve the java dir to sweep: {err:#}");
            return;
        }
    };

    if let Err(err) = polyio::sweep_temp_files(&dir).await {
        tracing::warn!("java scratch file sweep failed: {err:#}");
    }
}

pub fn run_startup_tasks(state: &Arc<LauncherState>) {
    let crash_data = Arc::clone(state);
    tokio::spawn(async move {
        crate::game::crashdata::load(&crash_data.services.requester).await;
    });

    let background = Arc::clone(state);
    tokio::spawn(async move {
        if let Some(warning) = crate::relocate::claim_current_dir().await {
            tracing::warn!("{warning}");
            background
                .services
                .events
                .notify("Your game data moved")
                .body(warning)
                .error()
                .send();
        }

        sweep_java_scratch_files().await;
        crate::migration::launchers::sweep_instance_archives().await;
        background.clusters.sweep_trash().await;
        if let Err(err) = oneclient_content::packages::store::undo::recover_staged_undo_files(
            &background.services.content(),
        )
        .await
        {
            tracing::warn!("staged Undo file recovery failed: {err:#}");
        }

        let recovery = match crate::recovery::reconstruct_from_disk(&background).await {
            Ok(report) => report,
            Err(err) => {
                tracing::error!("disk recovery failed: {err:#}");
                crate::recovery::RecoveryReport::default()
            }
        };

        crate::game::recover_sessions(&background).await;
        crate::game::split_dedicated_packs(&background).await;
        crate::bisect::resume_unfinished_bisects(&background).await;

        let content = background.services.content();
        let (versions_res, bundles_res, _, _) = tokio::join!(
            background.versions.sync(&background.services),
            background.bundles.sync(&content),
            oneclient_content::packages::load_bad_mods(&content),
            oneclient_content::packages::load_bad_modpacks(&content),
        );
        if let Err(err) = versions_res {
            tracing::error!("versions manifest sync failed: {err:#}");
        }
        if let Err(err) = crate::clusters::record_new_versions(&background).await {
            tracing::warn!("could not record new versions for migration: {err:#}");
        }
        if let Err(err) = bundles_res {
            tracing::error!("bundle catalog sync failed: {err:#}");
        }
        if background.bundles.is_incomplete() {
            tokio::spawn(retry_bundle_sync(Arc::clone(&background)));
        }

        let art = Arc::clone(&background);
        tokio::spawn(async move {
            crate::versions::prefetch_version_art(&art).await;
        });

        if recovery.did_recover()
            && let Err(err) = crate::recovery::restore_bundle_tracking(&background).await
        {
            tracing::warn!("bundle tracking restore failed: {err:#}");
        }

        if let Err(err) = crate::clusters::apply_remote_migrations(&background).await {
            tracing::error!("cluster migrations failed: {err:#}");
        }

        if let Err(err) = crate::clusters::ensure_from_versions(&background).await {
            tracing::error!("versions cluster provisioning failed: {err:#}");
        } else {
            background
                .services
                .events
                .signal(oneclient_events::Signal::ClustersChanged);
        }

        // Must run last judging an artifact unused before recovery bundle
        // tracking and provisioning have restored their rows would evict
        // content still in use Only the row-driven half runs unattended
        if let Err(err) =
            oneclient_content::packages::store::collect_unused_artifacts(&content).await
        {
            tracing::warn!("package cache cleanup failed: {err:#}");
        }

        background
            .services
            .events
            .signal(oneclient_events::Signal::SyncComplete);
    });
}

async fn retry_bundle_sync(state: Arc<LauncherState>) {
    let mut delay = Duration::from_secs(30);
    loop {
        tokio::time::sleep(delay).await;
        if let Err(err) = state.bundles.sync(&state.services.content()).await {
            tracing::warn!("bundle catalog retry failed: {err:#}");
        }
        if !state.bundles.is_incomplete() {
            break;
        }
        delay = (delay * 2).min(Duration::from_secs(600));
    }
    while !state.games.running_ids().is_empty() {
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    if let Err(err) = crate::clusters::apply_remote_migrations(&state).await {
        tracing::error!("cluster migrations failed: {err:#}");
    }
    if let Err(err) = crate::clusters::ensure_from_bundles(&state).await {
        tracing::error!("bundle cluster provisioning failed: {err:#}");
    }
    state
        .services
        .events
        .signal(oneclient_events::Signal::ClustersChanged);
}

pub async fn shutdown(state: &LauncherState) {
    tracing::info!("shutting the launcher down");
    state.discord.shutdown();
    state.services.db.close().await;
}
