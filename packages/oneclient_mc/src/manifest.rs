use std::collections::HashMap;
use std::time::{Duration, Instant};

use interfrost::api::minecraft::VersionManifest as VanillaManifest;
use interfrost::api::modded::Manifest as ModdedManifest;
use oneclient_net::{HttpRequest, RequestOptions};
use reqwest::{Method, Request};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::McCtx;
use crate::error::{McError, McResult};
use oneclient_common::domain::GameLoader;
use oneclient_common::paths;

const REFETCH_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub struct MetadataStore {
    initialized: bool,
    inner: MetadataInner,
    version_loader_cache: HashMap<String, Vec<GameLoader>>,
    pending: Option<oneshot::Receiver<MetadataInner>>,
    last_refetch: Option<Instant>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct MetadataInner {
    minecraft: Option<VanillaManifest>,
    forge: Option<ModdedManifest>,
    neo: Option<ModdedManifest>,
    fabric: Option<ModdedManifest>,
    quilt: Option<ModdedManifest>,
    ornithe: Option<ModdedManifest>,
}

impl MetadataStore {
    #[must_use]
    pub const fn initialized(&self) -> bool {
        self.initialized
    }

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    pub async fn get_vanilla_or_fetch(&mut self, ctx: &McCtx) -> McResult<&VanillaManifest> {
        self.ensure_initialized(ctx).await?;

        if self.inner.minecraft.is_none() {
            self.refetch_errored(ctx).await;
        }

        self.get_vanilla()
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    pub async fn get_modded_or_fetch(
        &mut self,
        ctx: &McCtx,
        loader: GameLoader,
    ) -> McResult<&ModdedManifest> {
        if !loader.is_modded() {
            return Err(McError::NotModdedManifest(loader));
        }

        self.ensure_initialized(ctx).await?;

        if self.get_modded(loader).is_err() {
            self.refetch_missing_loaders(ctx).await;
        }

        self.get_modded(loader)
    }

    pub fn get_vanilla(&self) -> McResult<&VanillaManifest> {
        self.inner
            .minecraft
            .as_ref()
            .ok_or_else(|| McError::FetchError)
    }

    pub fn get_modded(&self, loader: GameLoader) -> McResult<&ModdedManifest> {
        if !loader.is_modded() {
            return Err(McError::NotModdedManifest(loader));
        }

        match loader {
            GameLoader::Forge => self.inner.forge.as_ref(),
            GameLoader::NeoForge => self.inner.neo.as_ref(),
            GameLoader::Fabric => self.inner.fabric.as_ref(),
            GameLoader::Quilt => self.inner.quilt.as_ref(),
            GameLoader::Ornithe => self.inner.ornithe.as_ref(),
            GameLoader::Vanilla => None,
        }
        .ok_or_else(|| McError::FetchError)
    }

    #[tracing::instrument(skip_all)]
    pub async fn initialize(&mut self, ctx: &McCtx) -> McResult<()> {
        let path = paths::caches_dir()?.join("metadata.json");
        let mut metadata = Self::default();

        match polyio::read_json::<MetadataInner>(&path).await {
            Ok(inner) => {
                metadata.inner = inner;
                if metadata.refetch_errored(ctx).await > 0 {
                    polyio::write_json_atomic(&path, &metadata.inner).await?;
                }

                let (tx, rx) = oneshot::channel();
                metadata.pending = Some(rx);
                let ctx = ctx.clone();
                let mut saved = metadata.inner.clone();
                tokio::spawn(async move {
                    let mut status = oneclient_net::status::subscribe();
                    let fresh = loop {
                        if status.wait_for(|status| status.online).await.is_err() {
                            return;
                        }
                        let mut fresh = MetadataInner::default();
                        fresh.fetch_all(&ctx).await;
                        if fresh.has_any() {
                            break fresh;
                        }
                        if status.wait_for(|status| !status.online).await.is_err() {
                            return;
                        }
                    };
                    saved.merge(fresh.clone());
                    if let Err(err) = polyio::write_json_atomic(&path, &saved).await {
                        tracing::warn!("failed to save refreshed metadata manifest: {err}");
                    }
                    let _ = tx.send(fresh);
                });
            }
            Err(err) => {
                if path.exists() {
                    tracing::warn!(
                        path = %path.display(),
                        "cached metadata manifest is unusable, refetching: {err}"
                    );
                }
                metadata.fetch_all(ctx).await;
                metadata.last_refetch = Some(Instant::now());
                polyio::write_json_atomic(&path, &metadata.inner).await?;
            }
        }

        *self = metadata;
        self.initialized = true;

        Ok(())
    }

    async fn ensure_initialized(&mut self, ctx: &McCtx) -> McResult<()> {
        if !self.initialized() {
            self.initialize(ctx).await?;
        }

        if let Some(pending) = &mut self.pending {
            match pending.try_recv() {
                Ok(fresh) => {
                    self.inner.merge(fresh);
                    self.version_loader_cache.clear();
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
                Err(oneshot::error::TryRecvError::Closed) => self.pending = None,
            }
        }

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn refetch_errored(&mut self, ctx: &McCtx) -> u8 {
        let missing = |slot: &Option<ModdedManifest>, loader| {
            let wanted = slot.is_none();
            async move {
                if !wanted {
                    return None;
                }
                fetch_modded_manifest(ctx, loader)
                    .await
                    .inspect_err(|err| {
                        tracing::error!("failed to fetch manifest for {loader}: {err}");
                    })
                    .ok()
            }
        };

        let inner = &self.inner;
        let (minecraft, forge, neo, fabric, quilt, ornithe) = tokio::join!(
            async {
                match inner.minecraft {
                    Some(_) => None,
                    None => fetch_vanilla_manifest(ctx).await.ok(),
                }
            },
            missing(&inner.forge, GameLoader::Forge),
            missing(&inner.neo, GameLoader::NeoForge),
            missing(&inner.fabric, GameLoader::Fabric),
            missing(&inner.quilt, GameLoader::Quilt),
            missing(&inner.ornithe, GameLoader::Ornithe),
        );

        let changed = u8::from(minecraft.is_some())
            + [&forge, &neo, &fabric, &quilt, &ornithe]
                .into_iter()
                .map(|fetched| u8::from(fetched.is_some()))
                .sum::<u8>();

        self.inner.merge(MetadataInner {
            minecraft,
            forge,
            neo,
            fabric,
            quilt,
            ornithe,
        });
        self.last_refetch = Some(Instant::now());
        if changed > 0 {
            self.version_loader_cache.clear();
        }

        changed
    }

    async fn refetch_missing_loaders(&mut self, ctx: &McCtx) {
        let cooling_down = self
            .last_refetch
            .is_some_and(|at| at.elapsed() < REFETCH_COOLDOWN);
        if self.inner.has_every_loader() || cooling_down || self.refetch_errored(ctx).await == 0 {
            return;
        }
        let saved = match paths::caches_dir() {
            Ok(dir) => polyio::write_json_atomic(dir.join("metadata.json"), &self.inner)
                .await
                .map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        if let Err(err) = saved {
            tracing::warn!("failed to save the refetched metadata manifest: {err}");
        }
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn fetch_all(&mut self, ctx: &McCtx) {
        self.inner.fetch_all(ctx).await;
        self.version_loader_cache.clear();
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    pub async fn get_loaders_for_version(
        &mut self,
        ctx: &McCtx,
        mc_version: &str,
    ) -> McResult<Vec<GameLoader>> {
        self.ensure_initialized(ctx).await?;

        if let Some(hit) = self.version_loader_cache.get(mc_version) {
            return Ok(hit.clone());
        }

        self.refetch_missing_loaders(ctx).await;

        let mut loaders = Vec::new();
        for loader in GameLoader::modded_loaders() {
            let Ok(manifest) = self.get_modded(*loader) else {
                continue;
            };

            if manifest_supports_version(manifest, mc_version) {
                loaders.push(*loader);
            }
        }

        if self.inner.has_every_loader() {
            self.version_loader_cache
                .insert(mc_version.to_owned(), loaders.clone());
        }

        Ok(loaders)
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    pub async fn loader_supports_version(
        &mut self,
        ctx: &McCtx,
        loader: GameLoader,
        mc_version: &str,
    ) -> McResult<bool> {
        if !loader.is_modded() {
            return Ok(true);
        }

        let manifest = self.get_modded_or_fetch(ctx, loader).await?;
        Ok(manifest_supports_version(manifest, mc_version))
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    pub async fn get_versions_for_loader(
        &mut self,
        ctx: &McCtx,
        loader: GameLoader,
    ) -> McResult<Option<Vec<String>>> {
        self.ensure_initialized(ctx).await?;

        if loader == GameLoader::Vanilla {
            return Ok(None);
        }

        let Ok(manifest) = self.get_modded_or_fetch(ctx, loader).await else {
            return Ok(None);
        };

        Ok(concrete_version_ids(manifest))
    }
}

impl MetadataInner {
    async fn fetch_all(&mut self, ctx: &McCtx) {
        let (minecraft, forge, neo, fabric, quilt, ornithe) = tokio::join!(
            fetch_vanilla_manifest(ctx),
            fetch_modded_manifest(ctx, GameLoader::Forge),
            fetch_modded_manifest(ctx, GameLoader::NeoForge),
            fetch_modded_manifest(ctx, GameLoader::Fabric),
            fetch_modded_manifest(ctx, GameLoader::Quilt),
            fetch_modded_manifest(ctx, GameLoader::Ornithe),
        );

        keep_fetched(&mut self.minecraft, minecraft);
        keep_fetched(&mut self.forge, forge);
        keep_fetched(&mut self.neo, neo);
        keep_fetched(&mut self.fabric, fabric);
        keep_fetched(&mut self.quilt, quilt);
        keep_fetched(&mut self.ornithe, ornithe);
    }

    const fn has_any(&self) -> bool {
        self.minecraft.is_some()
            || self.forge.is_some()
            || self.neo.is_some()
            || self.fabric.is_some()
            || self.quilt.is_some()
            || self.ornithe.is_some()
    }

    const fn has_every_loader(&self) -> bool {
        self.forge.is_some()
            && self.neo.is_some()
            && self.fabric.is_some()
            && self.quilt.is_some()
            && self.ornithe.is_some()
    }

    fn merge(&mut self, fresh: Self) {
        let Self {
            minecraft,
            forge,
            neo,
            fabric,
            quilt,
            ornithe,
        } = fresh;
        self.minecraft = minecraft.or(self.minecraft.take());
        self.forge = forge.or(self.forge.take());
        self.neo = neo.or(self.neo.take());
        self.fabric = fabric.or(self.fabric.take());
        self.quilt = quilt.or(self.quilt.take());
        self.ornithe = ornithe.or(self.ornithe.take());
    }
}

const LEGACY_DUMMY_REPLACE_STRING: &str = "${interpulse.gameVersion}";

#[must_use]
pub(crate) fn is_version_placeholder(entry_id: &str) -> bool {
    entry_id.contains(LEGACY_DUMMY_REPLACE_STRING)
        || entry_id.contains(interfrost::api::modded::DUMMY_REPLACE_STRING)
}

#[must_use]
pub(crate) fn entry_matches_version(entry_id: &str, mc_version: &str) -> bool {
    entry_id
        .replace(LEGACY_DUMMY_REPLACE_STRING, mc_version)
        .replace(interfrost::api::modded::DUMMY_REPLACE_STRING, mc_version)
        == mc_version
}

#[must_use]
pub(crate) fn concrete_version_ids(manifest: &ModdedManifest) -> Option<Vec<String>> {
    let mut ids = Vec::with_capacity(manifest.game_versions.len());

    for entry in &manifest.game_versions {
        if is_version_placeholder(&entry.id) {
            continue;
        }
        ids.push(entry.id.clone());
    }

    (!ids.is_empty()).then_some(ids)
}

#[must_use]
pub(crate) fn manifest_supports_version(manifest: &ModdedManifest, mc_version: &str) -> bool {
    let mut saw_concrete = false;

    for entry in &manifest.game_versions {
        if is_version_placeholder(&entry.id) {
            continue;
        }

        saw_concrete = true;

        if entry.id == mc_version {
            return true;
        }
    }

    !saw_concrete
}

fn keep_fetched<T>(slot: &mut Option<T>, fetched: McResult<T>) {
    if let Ok(data) = fetched {
        *slot = Some(data);
    }
}

#[tracing::instrument(level = "debug", skip_all)]
async fn fetch_vanilla_manifest(ctx: &McCtx) -> McResult<VanillaManifest> {
    match fetch_manifest::<VanillaManifest>(ctx, GameLoader::Vanilla).await {
        Ok(manifest) => Ok(manifest),
        Err(err) => {
            tracing::warn!(
                "failed to fetch vanilla manifest from metadata mirror: {err}; falling back to Mojang"
            );

            {
                let url = interfrost::api::minecraft::VERSION_MANIFEST_URL
                    .parse()
                    .map_err(McError::Url)?;
                ctx.net
                    .send_json(Method::GET, url, None, &[])
                    .await
                    .map_err(McError::from)
            }
        }
    }
}

#[tracing::instrument(level = "debug", skip_all)]
async fn fetch_modded_manifest(ctx: &McCtx, loader: GameLoader) -> McResult<ModdedManifest> {
    fetch_manifest(ctx, loader).await
}

#[tracing::instrument(level = "debug", skip_all)]
async fn fetch_manifest<T: DeserializeOwned>(ctx: &McCtx, loader: GameLoader) -> McResult<T> {
    let url = format!(
        "{}/{}/v{}/manifest.json",
        ctx.net.config().metadata_api_url,
        loader.get_format_name(),
        loader.get_format_version()
    );

    let request = HttpRequest {
        request: Request::new(Method::GET, url.parse().map_err(McError::Url)?),
        options: RequestOptions::default().has_fallback(loader == GameLoader::Vanilla),
    };
    ctx.net.send_as(request).await.map_err(McError::from)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use oneclient_common::domain::GameLoader;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::{
        MetadataInner, MetadataStore, ModdedManifest, concrete_version_ids,
        manifest_supports_version,
    };
    use crate::McCtx;

    fn manifest(raw: &str) -> ModdedManifest {
        serde_json::from_str(raw).unwrap()
    }

    fn fabric_shaped() -> ModdedManifest {
        manifest(
            r#"{"gameVersions": [
                { "id": "${interfrost.gameVersion}", "stable": true, "loaders": [
                    { "id": "0.19.5", "url": "https://meta.example/0.19.5.json", "stable": true }
                ]},
                { "id": "1.21.1", "stable": true, "loaders": [] },
                { "id": "1.14", "stable": true, "loaders": [] }
            ]}"#,
        )
    }

    #[test]
    fn the_concrete_entries_are_the_supported_set() {
        let manifest = fabric_shaped();

        assert!(manifest_supports_version(&manifest, "1.21.1"));
        assert!(manifest_supports_version(&manifest, "1.14"));
        assert!(!manifest_supports_version(&manifest, "1.8.9"));
    }

    #[test]
    fn a_manifest_of_nothing_but_placeholders_covers_everything() {
        let manifest = manifest(
            r#"{"gameVersions": [
                { "id": "${interfrost.gameVersion}", "stable": true, "loaders": [] }
            ]}"#,
        );

        assert!(manifest_supports_version(&manifest, "1.8.9"));
        assert_eq!(concrete_version_ids(&manifest), None);
    }

    #[test]
    fn the_version_list_drops_the_placeholder_rather_than_going_unbounded() {
        assert_eq!(
            concrete_version_ids(&fabric_shaped()),
            Some(vec!["1.21.1".to_string(), "1.14".to_string()])
        );
    }

    #[tokio::test]
    async fn loaders_come_back_once_the_server_does() {
        let dir = std::env::temp_dir().join(format!("oneclient-mc-test-{}", std::process::id()));
        oneclient_common::paths::set_launcher_dir(dir);
        std::fs::create_dir_all(oneclient_common::paths::caches_dir().unwrap()).unwrap();

        let up = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (server_up, server_hits) = (Arc::clone(&up), Arc::clone(&hits));
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let mut reader = BufReader::new(socket);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap_or(0) > 2 {
                    line.clear();
                }
                server_hits.fetch_add(1, Ordering::SeqCst);
                let (status, body) = if server_up.load(Ordering::SeqCst) {
                    (
                        "200 OK",
                        r#"{"gameVersions": [{ "id": "1.21.1", "stable": true, "loaders": [] }]}"#,
                    )
                } else {
                    ("404 Not Found", "")
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = reader.into_inner().write_all(response.as_bytes()).await;
            }
        });

        let net = oneclient_net::RequestClient::new(oneclient_net::NetConfig {
            metadata_api_url: format!("http://{addr}"),
            ..Default::default()
        })
        .unwrap();
        let (events, _rx) = oneclient_events::EventBus::channel();
        let ctx = McCtx::new(net, events);
        let mut store = MetadataStore {
            initialized: true,
            inner: MetadataInner {
                minecraft: Some(
                    serde_json::from_str(
                        r#"{"latest": {"release": "1.21.1", "snapshot": "1.21.1"}, "versions": []}"#,
                    )
                    .unwrap(),
                ),
                ..Default::default()
            },
            ..Default::default()
        };

        let loaders = store.get_loaders_for_version(&ctx, "1.21.1").await.unwrap();
        assert!(loaders.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 5);

        up.store(true, Ordering::SeqCst);
        assert!(
            store
                .get_modded_or_fetch(&ctx, GameLoader::Fabric)
                .await
                .is_err()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 5);

        store.last_refetch = None;
        assert!(
            store
                .get_modded_or_fetch(&ctx, GameLoader::Fabric)
                .await
                .is_ok()
        );
        let loaders = store.get_loaders_for_version(&ctx, "1.21.1").await.unwrap();
        assert_eq!(loaders.len(), 5);
        assert_eq!(hits.load(Ordering::SeqCst), 10);
    }

    #[test]
    fn a_failed_background_fetch_keeps_what_the_store_already_has() {
        let mut store = MetadataInner {
            forge: Some(fabric_shaped()),
            fabric: Some(fabric_shaped()),
            ..Default::default()
        };
        let fresh = MetadataInner {
            fabric: Some(manifest(r#"{"gameVersions": []}"#)),
            ..Default::default()
        };

        store.merge(fresh);

        assert_eq!(store.forge.unwrap().game_versions.len(), 3);
        assert!(store.fabric.unwrap().game_versions.is_empty());
        assert!(store.neo.is_none());
    }
}
