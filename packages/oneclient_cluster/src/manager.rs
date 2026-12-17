use oneclient_db::dao::{
    applied_migration as migration_dao, artifact as artifact_dao, cluster as cluster_dao,
    setting_profile as profile_dao,
};
use oneclient_db::models::{ClusterId, ClusterKind, ClusterPatch, NewCluster};

use crate::error::ClusterResult;
use crate::profile::GameSettingsProfile;
use crate::profiles::ProfileUpdate;
use crate::profiles::{create_profile_from_global, resolve_cluster_profile, update_named_profile};
use oneclient_common::domain::ContentType;
use oneclient_common::patch::Patch;

use oneclient_db::DbPool;
use tokio::sync::Mutex;

use crate::cluster::{Cluster, DirTarget, encode_tags, remove_mods_link};
use crate::error::ClusterError;
use crate::options::{ClusterUpdate, CreateClusterOptions};
use crate::screenshots::thumbnail;
use crate::stage::ClusterStage;

const COVER_STEM: &str = "cover";
const COVER_MAX_EDGE: u32 = 1200;

fn shrink_cover(raw: Vec<u8>) -> (Vec<u8>, bool) {
    match thumbnail(&raw, COVER_MAX_EDGE) {
        Some(out) => (Vec::from(out), true),
        None => (raw, false),
    }
}

pub struct ClusterManager {
    db: DbPool,
    /// Serialises creation so two concurrent creates cannot resolve to the same
    /// folder name and race each other onto disk
    provisioning: Mutex<()>,
}

impl ClusterManager {
    #[must_use]
    pub fn new(db: DbPool) -> Self {
        Self {
            db,
            provisioning: Mutex::new(()),
        }
    }

    /// Orphan-folder recovery must hold this across its whole scan or a
    /// concurrent create's folder is adopted into a duplicate row
    pub async fn provisioning_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.provisioning.lock().await
    }

    pub fn sanitize_name(name: &str) -> String {
        let mut name = name.to_string();
        name.retain(crate::naming::is_folder_name_char);
        let name = name.trim().trim_end_matches(['.', ' ']);

        let stem_len = name.find('.').unwrap_or(name.len());
        let stem = name[..stem_len].trim_end();
        if is_reserved_device_name(stem) {
            return format!("{stem}_{}", &name[stem.len()..]);
        }

        name.to_string()
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn get(&self, cluster_id: ClusterId) -> ClusterResult<Cluster> {
        let row = cluster_dao::get_by_id(&self.db, cluster_id)
            .await?
            .ok_or(ClusterError::NotFound(cluster_id))?;
        Cluster::try_from_row(row)
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn set_takes_bundles(&self, cluster_id: ClusterId) -> ClusterResult<Cluster> {
        cluster_dao::set_takes_bundles(&self.db, cluster_id).await?;
        let cluster = self.get(cluster_id).await?;
        if let Ok(dir) = cluster.dir() {
            crate::identity::write(&dir, &identity_of(&cluster)).await;
        }
        Ok(cluster)
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn find_by_folder_name(&self, folder_name: &str) -> ClusterResult<Option<Cluster>> {
        cluster_dao::get_by_folder_name(&self.db, folder_name)
            .await?
            .map(Cluster::try_from_row)
            .transpose()
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn list(&self) -> ClusterResult<Vec<Cluster>> {
        let rows = cluster_dao::list_all(&self.db).await?;
        rows.into_iter()
            .map(Cluster::try_from_row)
            .collect::<Result<Vec<_>, _>>()
    }

    #[tracing::instrument(skip(self))]
    pub async fn create(
        &self,
        global: &GameSettingsProfile,
        options: CreateClusterOptions,
    ) -> ClusterResult<Cluster> {
        let _guard = self.provisioning.lock().await;
        self.create_core(global, options).await
    }

    #[tracing::instrument(skip(self, on_progress))]
    pub async fn duplicate(
        &self,
        cluster_id: ClusterId,
        name: &str,
        on_progress: impl Fn(u64, u64) + Send + Sync,
    ) -> ClusterResult<Cluster> {
        let source = self.get(cluster_id).await?;
        let staging =
            oneclient_common::paths::cluster_trash_dir()?.join(format!("duplicate-{cluster_id}"));
        let mut guard = None;
        let mut created = Created::default();
        let mut placed = None;
        let result = async {
            let _ = polyio::remove_dir_all(&staging).await;
            polyio::create_dir_all(&staging).await?;
            let identity = crate::identity::InstanceIdentity {
                name: name.to_string(),
                user_created: true,
                ..identity_of(&source)
            };
            crate::identity::write(&staging, &identity).await;
            let source_dir = source.dir()?;
            if source_dir.is_dir() {
                copy_instance_files(&source_dir, &staging, on_progress).await?;
            }
            ensure_content_dirs(&staging).await?;
            guard = Some(self.provisioning.lock().await);
            let folder_name = resolve_unique_folder_name(&self.db, &source.folder_name).await?;
            let cluster_path = oneclient_common::paths::clusters_dir()?.join(&folder_name);
            polyio::rename(&staging, &cluster_path).await?;
            placed = Some(cluster_path);
            duplicate_rows(&self.db, &source, name, &folder_name, &mut created).await
        }
        .await;

        match result {
            Ok(cluster) => {
                tracing::info!(
                    from = cluster_id,
                    cluster_id = cluster.id,
                    "duplicated cluster"
                );
                self.mark_new(cluster.id).await;
                Ok(cluster)
            }
            Err(err) => {
                tracing::warn!(from = cluster_id, error = %err, "cluster duplication failed, cleaning up");
                created.undo(&self.db).await;
                let _ = polyio::remove_dir_all(placed.as_ref().unwrap_or(&staging)).await;
                drop(guard);
                Err(err)
            }
        }
    }

    async fn mark_new(&self, cluster_id: ClusterId) {
        if let Err(err) =
            migration_dao::mark_applied(&self.db, &unlinked_mods_repair_id(cluster_id)).await
        {
            tracing::warn!(cluster_id, error = %err, "failed to record a one-time repair");
        }
    }

    /// Returns `None` if a cluster for this version/loader already exists
    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn create_provisioned(
        &self,
        global: &GameSettingsProfile,
        mut options: CreateClusterOptions,
    ) -> ClusterResult<Option<Cluster>> {
        options.kind = ClusterKind::OneClient;
        options.user_created = false;

        let _guard = self.provisioning.lock().await;
        if cluster_dao::find_by_version_loader(
            &self.db,
            &options.mc_version,
            options.mc_loader as i64,
        )
        .await?
        .is_some()
            || cluster_dao::is_provision_dismissed(
                &self.db,
                &options.mc_version,
                options.mc_loader as i64,
            )
            .await?
        {
            return Ok(None);
        }
        self.create_core(global, options).await.map(Some)
    }

    /// Callers MUST hold `self.provisioning` this does not lock
    #[tracing::instrument(level = "debug", skip(self, global))]
    async fn create_core(
        &self,
        global: &GameSettingsProfile,
        options: CreateClusterOptions,
    ) -> ClusterResult<Cluster> {
        if options.user_created {
            let limit = (!options.modpack).then_some(crate::naming::MAX_NAME_CHARS);
            crate::naming::validate_name(&options.name, limit)
                .map_err(ClusterError::InvalidName)?;
            for tag in &options.tags {
                crate::naming::validate_tag(tag).map_err(ClusterError::InvalidName)?;
            }
        }

        let mut folder_stem = Self::sanitize_name(&cap_folder_stem(&options.name));
        // A name written entirely in another script has nothing ASCII left
        // for the folder; the name itself is kept as typed
        if folder_stem.is_empty() && options.user_created {
            folder_stem = FALLBACK_FOLDER_STEM.to_string();
        }
        if folder_stem.is_empty() {
            return Err(ClusterError::EmptyName);
        }

        let name = if options.user_created {
            options.name.trim().to_string()
        } else {
            folder_stem.clone()
        };

        let folder_name = resolve_unique_folder_name(&self.db, &folder_stem).await?;
        let cluster_path = oneclient_common::paths::clusters_dir()?.join(&folder_name);

        match create_inner(
            &self.db,
            global,
            &options,
            &name,
            &folder_name,
            &cluster_path,
        )
        .await
        {
            Ok(cluster) => {
                tracing::info!(cluster_id = cluster.id, name = %cluster.name, "created cluster");
                self.mark_new(cluster.id).await;
                Ok(cluster)
            }
            Err(err) => {
                tracing::warn!(name = %name, error = %err, "cluster creation failed, cleaning up directory");
                let _ = polyio::remove_dir_all(&cluster_path).await;
                Err(err)
            }
        }
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn update(
        &self,
        cluster_id: ClusterId,
        update: ClusterUpdate,
    ) -> ClusterResult<Cluster> {
        let existing = self.get(cluster_id).await?;

        if let Patch::Set(ref profile_name) = update.setting_profile_name {
            ensure_profile_exists(&self.db, profile_name).await?;
        }

        if let Some(raw) = update.name.as_deref()
            && raw.trim() != existing.name
        {
            let limit = existing
                .linked_modpack_hash
                .is_none()
                .then_some(crate::naming::MAX_NAME_CHARS);
            crate::naming::validate_name(raw, limit).map_err(ClusterError::InvalidName)?;
        }
        for tag in update.tags.iter().flatten() {
            if !existing.tags.contains(tag) {
                crate::naming::validate_tag(tag).map_err(ClusterError::InvalidName)?;
            }
        }

        let name = update.name.as_deref().map(|raw| raw.trim().to_string());
        if name.as_deref().is_some_and(str::is_empty) {
            return Err(ClusterError::EmptyName);
        }

        let patch = ClusterPatch {
            name,
            setting_profile_name: update.setting_profile_name.into_db_patch(),
            mc_loader_version: update.mc_loader_version.into_db_patch(),
            linked_modpack_hash: update.linked_modpack_hash.into_db_patch(),
            description: update.description.into_db_patch(),
            tags: update.tags.as_deref().map(encode_tags),
            cover_path: update.cover_path.into_db_patch(),
        };

        let row = cluster_dao::update(&self.db, cluster_id, &patch).await?;
        let cluster = Cluster::try_from_row(row)?;

        if let Ok(dir) = cluster.dir() {
            crate::identity::write(&dir, &identity_of(&cluster)).await;
        }

        Ok(cluster)
    }

    pub async fn ensure_dedicated_marker(&self, cluster: &Cluster) -> ClusterResult<()> {
        if !cluster.is_isolated() {
            return Ok(());
        }

        let dir = cluster.dir()?;
        if !oneclient_common::paths::cluster_uses_dedicated_dir(&cluster.folder_name) {
            polyio::create_dir_all(&dir).await?;
            polyio::write(dir.join(oneclient_common::paths::DEDICATED_MARKER), b"")
                .await
                .ok();
            tracing::info!(
                cluster_id = cluster.id,
                "restored the dedicated directory marker"
            );
        }

        if crate::identity::read(&dir).await.is_none() {
            crate::identity::write(&dir, &identity_of(cluster)).await;
            tracing::info!(cluster_id = cluster.id, "restored the instance file");
        }
        Ok(())
    }

    pub async fn refresh_identity(&self, cluster_id: ClusterId) -> ClusterResult<()> {
        let cluster = self.get(cluster_id).await?;
        let dir = cluster.dir()?;
        let recorded = polyio::try_exists(dir.join(oneclient_common::paths::INSTANCE_FILE))
            .await
            .unwrap_or(false);

        if recorded || cluster.is_isolated() {
            crate::identity::write(&dir, &identity_of(&cluster)).await;
        }
        Ok(())
    }

    pub async fn sweep_trash(&self) {
        let Ok(trash) = oneclient_common::paths::cluster_trash_dir() else {
            return;
        };
        let Ok(mut entries) = polyio::read_dir(&trash).await else {
            return;
        };

        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let parsed = name
                .split_once('-')
                .and_then(|(id, folder)| Some((id.parse::<ClusterId>().ok()?, folder)));

            if let Some((id, folder)) = parsed
                && let Ok(Some(row)) = cluster_dao::get_by_id(&self.db, id).await
                && row.folder_name == folder
            {
                let Ok(home) = oneclient_common::paths::cluster_dir(folder) else {
                    continue;
                };
                if polyio::symlink_metadata(&home).await.is_err()
                    && let Err(err) = polyio::rename(&path, &home).await
                {
                    tracing::warn!(cluster_id = id, error = %err, "failed to return a trashed cluster folder whose cluster still exists");
                }
                continue;
            }

            let removed = match entry.file_type().await {
                Ok(kind) if kind.is_dir() => polyio::remove_dir_all(&path).await,
                _ => polyio::remove_file(&path).await,
            };
            match removed {
                Ok(()) => {
                    tracing::info!(entry = %name, "cleared a leftover deleted cluster folder")
                }
                Err(err) => {
                    tracing::warn!(entry = %name, error = %err, "failed to clear a leftover deleted cluster folder")
                }
            }
        }
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn set_cover_from_file(
        &self,
        cluster_id: ClusterId,
        source: &std::path::Path,
    ) -> ClusterResult<String> {
        let cluster = self.get(cluster_id).await?;
        let dir = cluster.dir()?;
        polyio::create_dir_all(&dir).await?;

        let original_extension = source
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .filter(|ext| matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
            .unwrap_or_else(|| "png".to_string());

        let raw = polyio::read(source).await?;
        let (bytes, shrunk) = tokio::task::spawn_blocking(move || shrink_cover(raw))
            .await
            .map_err(|err| ClusterError::StdIo(std::io::Error::other(err)))?;

        let extension = if shrunk {
            "png".to_string()
        } else {
            original_extension
        };
        let file_name = format!(
            "{COVER_STEM}-{}.{extension}",
            chrono::Utc::now().timestamp_millis()
        );
        let path = dir.join(&file_name);
        polyio::write(&path, &bytes).await?;

        let patch = ClusterPatch {
            cover_path: Some(Some(file_name.clone())),
            ..Default::default()
        };
        let row = match cluster_dao::update(&self.db, cluster_id, &patch).await {
            Ok(row) => row,
            Err(err) => {
                polyio::remove_file(&path).await.ok();
                return Err(err.into());
            }
        };
        let cluster = Cluster::try_from_row(row)?;
        crate::identity::write(&dir, &identity_of(&cluster)).await;

        self.clear_cover_files(&dir, Some(&file_name)).await;
        Ok(file_name)
    }

    pub async fn clear_cover(&self, cluster_id: ClusterId) -> ClusterResult<()> {
        let cluster = self.get(cluster_id).await?;
        if let Ok(dir) = cluster.dir() {
            self.clear_cover_files(&dir, None).await;
        }
        Ok(())
    }

    async fn clear_cover_files(&self, dir: &std::path::Path, keep: Option<&str>) {
        let Ok(mut entries) = polyio::read_dir(dir).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if keep != Some(name.as_ref()) && is_cover_file(&name) {
                polyio::remove_file(entry.path()).await.ok();
            }
        }
    }

    #[tracing::instrument(skip(self))]
    pub async fn delete(&self, cluster_id: ClusterId, remove_files: bool) -> ClusterResult<()> {
        let cluster = self.get(cluster_id).await?;

        if !cluster.user_created {
            cluster_dao::dismiss_provision(&self.db, &cluster.mc_version, cluster.mc_loader as i64)
                .await?;
        }

        if !cluster.uses_dedicated_dir() {
            self.hand_over_shared_packs(&cluster).await?;
        }

        let trashed = if remove_files && cluster.is_isolated() {
            move_to_trash(&cluster).await
        } else {
            None
        };

        let deleted = cluster_dao::delete_by_id(&self.db, cluster_id).await;
        if !matches!(deleted, Ok(true))
            && let Some(trashed) = &trashed
            && let Ok(home) = cluster.dir()
            && let Err(err) = polyio::rename(trashed, &home).await
        {
            tracing::warn!(cluster_id, error = %err, "failed to put the cluster folder back after its row could not be deleted");
        }
        if !deleted? {
            return Err(ClusterError::NotFound(cluster_id));
        }

        remove_mods_link(&cluster.folder_name).await;

        if let Some(profile) = cluster.setting_profile_name.as_deref()
            && profile == cluster.folder_name
            && self.list().await.is_ok_and(|rest| {
                rest.iter()
                    .all(|other| other.setting_profile_name.as_deref() != Some(profile))
            })
            && let Err(err) = profile_dao::delete_by_name(&self.db, profile).await
        {
            tracing::warn!(cluster_id, error = %err, "failed to remove the deleted cluster's settings profile");
        }

        if let Some(trashed) = trashed {
            if let Err(err) = polyio::remove_dir_all(&trashed).await {
                tracing::warn!(
                    cluster_id,
                    dir = %trashed.display(),
                    error = %err,
                    "failed to clear the deleted cluster's folder; it will be retried on the next start"
                );
            }
        } else if remove_files {
            let path = cluster.dir()?;
            if path.exists() {
                polyio::remove_dir_all(&path).await?;
            }
        }

        tracing::info!(cluster_id, remove_files, "deleted cluster");
        Ok(())
    }

    /// Pack rows cascade away with the cluster, so a pack only this cluster
    /// listed would drop out of the shared folder for everyone still using it
    async fn hand_over_shared_packs(&self, cluster: &Cluster) -> ClusterResult<()> {
        let sharing: Vec<ClusterId> = self
            .list()
            .await?
            .into_iter()
            .filter(|other| other.id != cluster.id && other.shares_dir_with(cluster))
            .map(|other| other.id)
            .collect();
        if sharing.is_empty() {
            return Ok(());
        }

        for content_type in [ContentType::ResourcePack, ContentType::Shader] {
            artifact_dao::give_global_links(&self.db, cluster.id, content_type as i64, &sharing)
                .await?;
        }
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn set_stage(
        &self,
        cluster_id: ClusterId,
        stage: ClusterStage,
    ) -> ClusterResult<Cluster> {
        let row = cluster_dao::set_stage(&self.db, cluster_id, stage as i64).await?;
        Cluster::try_from_row(row)
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn uses_dedicated_dir(&self, cluster_id: ClusterId) -> ClusterResult<bool> {
        Ok(self.get(cluster_id).await?.uses_dedicated_dir())
    }

    #[tracing::instrument(level = "debug", skip(self))]
    /// `is_running` is passed in because process liveness belongs to the game
    /// lifecycle not to cluster records
    pub async fn set_dedicated_dir(
        &self,
        cluster_id: ClusterId,
        dedicated: bool,
        is_running: bool,
    ) -> ClusterResult<()> {
        let target = if dedicated {
            DirTarget::Dedicated
        } else {
            DirTarget::Shared(None)
        };
        self.set_dir_target(cluster_id, &target, is_running).await
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn set_dir_target(
        &self,
        cluster_id: ClusterId,
        target: &DirTarget,
        is_running: bool,
    ) -> ClusterResult<()> {
        if is_running {
            return Err(ClusterError::AlreadyRunning(cluster_id));
        }

        let cluster = self.get(cluster_id).await?;
        if *target != DirTarget::Dedicated && cluster.is_isolated() {
            return Err(ClusterError::DedicatedRequired(cluster_id));
        }

        let dir = cluster.dir()?;
        let marker = cluster.dedicated_marker()?;
        let group_marker = dir.join(oneclient_common::paths::SHARED_GROUP_MARKER);
        match target {
            DirTarget::Dedicated => {
                polyio::create_dir_all(&dir).await?;
                polyio::write(&marker, b"").await?;
                if group_marker.exists() {
                    polyio::remove_file(&group_marker).await.ok();
                }
            }
            DirTarget::Shared(group) => {
                if let Some(group) = group {
                    let group = self
                        .find_shared_group(group)
                        .await?
                        .ok_or_else(|| ClusterError::SharedGroupMissing(group.clone()))?;
                    polyio::create_dir_all(&dir).await?;
                    polyio::write_atomic(&group_marker, group.as_bytes()).await?;
                } else if group_marker.exists() {
                    polyio::remove_file(&group_marker).await?;
                }
                if marker.exists() {
                    polyio::remove_file(&marker).await?;
                }
            }
        }
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn set_shared_packs(
        &self,
        cluster_id: ClusterId,
        enabled: bool,
    ) -> ClusterResult<()> {
        let marker = self
            .get(cluster_id)
            .await?
            .dir()?
            .join(oneclient_common::paths::SHARED_PACKS_MARKER);
        if enabled {
            polyio::write(&marker, b"").await?;
        } else if marker.exists() {
            polyio::remove_file(&marker).await?;
        }
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn list_shared_groups(&self) -> ClusterResult<Vec<String>> {
        let Ok(mut entries) = polyio::read_dir(oneclient_common::paths::shared_groups_dir()?).await
        else {
            return Ok(Vec::new());
        };

        let mut groups = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if polyio::stat(entry.path())
                .await
                .is_ok_and(|meta| meta.is_dir())
                && oneclient_common::paths::is_shared_group_name(&name)
            {
                groups.push(name);
            }
        }
        groups.sort_by_key(|name| name.to_lowercase());
        Ok(groups)
    }

    pub async fn find_shared_group(&self, name: &str) -> ClusterResult<Option<String>> {
        let name = name.to_lowercase();
        Ok(self
            .list_shared_groups()
            .await?
            .into_iter()
            .find(|group| group.to_lowercase() == name))
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn delete_shared_group(&self, name: &str) -> ClusterResult<()> {
        if !oneclient_common::paths::is_shared_group_name(name) {
            return Err(ClusterError::InvalidSharedGroupName);
        }
        if self.list().await?.iter().any(|cluster| {
            cluster
                .shared_group()
                .is_some_and(|group| group.to_lowercase() == name.to_lowercase())
        }) {
            return Err(ClusterError::SharedGroupInUse(name.to_string()));
        }

        let trash = oneclient_common::paths::cluster_trash_dir()?;
        polyio::create_dir_all(&trash).await?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let trashed = trash.join(format!("shared-{name}-{stamp}"));
        polyio::rename(
            oneclient_common::paths::shared_group_dir(Some(name))?,
            &trashed,
        )
        .await?;
        if let Err(err) = polyio::remove_dir_all(&trashed).await {
            tracing::warn!(group = name, error = %err, "could not clear a deleted shared folder; it is cleared at the next start");
        }
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn create_shared_group(&self, name: &str) -> ClusterResult<String> {
        let name = Self::sanitize_name(&cap_folder_stem(name));
        if !oneclient_common::paths::is_shared_group_name(&name) {
            return Err(ClusterError::InvalidSharedGroupName);
        }
        if ["shared", "dedicated"].contains(&name.to_lowercase().as_str()) {
            return Err(ClusterError::ReservedSharedGroupName(name));
        }
        if let Some(existing) = self.find_shared_group(&name).await? {
            return Err(ClusterError::SharedGroupExists(existing));
        }

        polyio::create_dir_all(oneclient_common::paths::shared_group_dir(Some(&name))?).await?;
        Ok(name)
    }

    #[tracing::instrument(level = "debug", skip(self, on_progress))]
    pub async fn sync_from_shared(
        &self,
        cluster_id: ClusterId,
        from: Option<&str>,
        include_worlds: bool,
        on_progress: impl Fn(&str, u64, u64) + Send + Sync,
    ) -> ClusterResult<SyncReport> {
        let cluster = self.get(cluster_id).await?;
        if cluster.dir_target == DirTarget::Shared(from.map(str::to_owned)) {
            return Err(ClusterError::SameFolder(cluster.name));
        }
        if let Some(group) = cluster.missing_shared_group() {
            return Err(ClusterError::SharedGroupMissing(group));
        }
        let source = oneclient_common::paths::shared_group_dir(from)?;
        if let Some(group) = from.filter(|_| !source.is_dir()) {
            return Err(ClusterError::SharedGroupMissing(group.to_string()));
        }

        copy_from_shared(&source, &cluster.game_dir()?, include_worlds, on_progress).await
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn mark_played(&self, cluster_id: ClusterId) -> ClusterResult<()> {
        cluster_dao::touch_last_played(&self.db, cluster_id).await?;
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn add_playtime(
        &self,
        cluster_id: ClusterId,
        duration: std::time::Duration,
    ) -> ClusterResult<Cluster> {
        let seconds = i64::try_from(duration.as_secs()).unwrap_or(i64::MAX);
        let row = cluster_dao::add_playtime(&self.db, cluster_id, seconds).await?;

        Cluster::try_from_row(row)
    }

    #[tracing::instrument(level = "debug", skip(self, global, cluster), fields(cluster_id = cluster.id))]
    pub async fn resolve_settings(
        &self,
        global: &GameSettingsProfile,
        cluster: &Cluster,
    ) -> ClusterResult<GameSettingsProfile> {
        resolve_cluster_profile(&self.db, global, cluster.setting_profile_name.as_deref()).await
    }

    #[tracing::instrument(level = "debug", skip(self, update))]
    pub async fn update_profile(
        &self,
        cluster_id: ClusterId,
        update: ProfileUpdate,
    ) -> ClusterResult<GameSettingsProfile> {
        let cluster = self.get(cluster_id).await?;
        let profile_name = cluster
            .setting_profile_name
            .ok_or(ClusterError::NoProfile)?;

        update_named_profile(&self.db, &profile_name, update).await
    }

    #[tracing::instrument(level = "debug", skip(self))]
    pub async fn create_and_assign_profile(
        &self,
        global: &GameSettingsProfile,
        cluster_id: ClusterId,
        profile_name: &str,
    ) -> ClusterResult<GameSettingsProfile> {
        let profile =
            create_profile_from_global(&self.db, global, profile_name, None, None).await?;

        self.update(
            cluster_id,
            ClusterUpdate::default().setting_profile(&profile.name),
        )
        .await?;

        Ok(profile)
    }
}

#[tracing::instrument(level = "debug", skip(db, global, options))]
async fn create_inner(
    db: &DbPool,
    global: &GameSettingsProfile,
    options: &CreateClusterOptions,
    name: &str,
    folder_name: &str,
    cluster_path: &std::path::Path,
) -> ClusterResult<Cluster> {
    polyio::create_dir_all(cluster_path).await?;
    ensure_content_dirs(cluster_path).await?;

    if options.kind.is_isolated() {
        polyio::write(
            cluster_path.join(oneclient_common::paths::DEDICATED_MARKER),
            b"",
        )
        .await
        .ok();

        crate::identity::write(
            cluster_path,
            &crate::identity::InstanceIdentity {
                name: name.to_string(),
                mc_version: options.mc_version.clone(),
                mc_loader: options.mc_loader,
                mc_loader_version: options.mc_loader_version.clone(),
                kind: options.kind,
                user_created: options.user_created,
                description: options.description.clone(),
                tags: options.tags.clone(),
                cover_path: None,
                takes_bundles: false,
            },
        )
        .await;
    }

    let profile =
        create_profile_from_global(db, global, folder_name, options.mem_max, None).await?;

    let tags = encode_tags(&options.tags);

    let row = cluster_dao::insert(
        db,
        &NewCluster {
            name,
            folder_name,
            mc_version: &options.mc_version,
            mc_loader: options.mc_loader as i64,
            mc_loader_version: options.mc_loader_version.as_deref(),
            setting_profile_name: Some(&profile.name),
            stage: ClusterStage::NotReady as i64,
            kind: options.kind.as_i64(),
            user_created: i64::from(options.user_created),
            description: options.description.as_deref(),
            tags: &tags,
            cover_path: None,
        },
    )
    .await?;

    let cluster = Cluster::try_from_row(row)?;
    crate::identity::write(cluster_path, &identity_of(&cluster)).await;
    Ok(cluster)
}

#[derive(Default)]
struct Created {
    row: Option<ClusterId>,
    profile: Option<String>,
}

impl Created {
    async fn undo(&self, db: &DbPool) {
        if let Some(id) = self.row {
            cluster_dao::delete_by_id(db, id).await.ok();
        }
        if let Some(profile) = &self.profile {
            profile_dao::delete_by_name(db, profile).await.ok();
        }
    }
}

async fn duplicate_rows(
    db: &DbPool,
    source: &Cluster,
    name: &str,
    folder_name: &str,
    created: &mut Created,
) -> ClusterResult<Cluster> {
    if let Some(source_profile) = source.setting_profile_name.as_deref()
        && let Some(mut row) = profile_dao::get_by_name(db, source_profile).await?
    {
        row.name = folder_name.to_string();
        created.profile = Some(profile_dao::upsert(db, &row).await?.name);
    }
    let profile_name = created.profile.clone();

    let tags = encode_tags(&source.tags);
    let row = cluster_dao::insert(
        db,
        &NewCluster {
            name,
            folder_name,
            mc_version: &source.mc_version,
            mc_loader: source.mc_loader as i64,
            mc_loader_version: source.mc_loader_version.as_deref(),
            setting_profile_name: profile_name.as_deref(),
            stage: source.stage as i64,
            kind: source.kind.as_i64(),
            user_created: 1,
            description: source.description.as_deref(),
            tags: &tags,
            cover_path: source.cover_path.as_deref(),
        },
    )
    .await?;
    created.row = Some(row.id);

    if source.linked_modpack_hash.is_some() {
        cluster_dao::update(
            db,
            row.id,
            &ClusterPatch {
                linked_modpack_hash: Some(source.linked_modpack_hash.clone()),
                ..Default::default()
            },
        )
        .await?;
    }
    if source.takes_bundles {
        cluster_dao::set_takes_bundles(db, row.id).await?;
    }
    cluster_dao::copy_content_state(db, source.id, row.id).await?;

    Cluster::try_from_row(
        cluster_dao::get_by_id(db, row.id)
            .await?
            .ok_or(ClusterError::NotFound(row.id))?,
    )
}

async fn copy_instance_files(
    src: &std::path::Path,
    dst: &std::path::Path,
    on_progress: impl Fn(u64, u64) + Send + Sync,
) -> ClusterResult<()> {
    let mut files = Vec::new();
    let mut dirs = vec![std::path::PathBuf::new()];
    while let Some(rel) = dirs.pop() {
        polyio::create_dir_all(dst.join(&rel)).await?;
        let mut entries = polyio::read_dir(src.join(&rel)).await?;
        while let Some(entry) = entries.next_entry().await? {
            let child = rel.join(entry.file_name());
            if rel.as_os_str().is_empty()
                && [
                    crate::worlds::SAVES_DIR,
                    oneclient_common::paths::INSTANCE_FILE,
                    "logs",
                    "crash-reports",
                    "screenshots",
                ]
                .iter()
                .any(|skip| entry.file_name().eq_ignore_ascii_case(skip))
            {
                continue;
            }
            let kind = entry.file_type().await?;
            if kind.is_dir() {
                dirs.push(child);
            } else if kind.is_file() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let mod_jar = cfg!(windows)
                    && rel.as_os_str().eq_ignore_ascii_case("mods")
                    && (name.ends_with(".jar") || name.ends_with(".jar.disabled"));
                files.push((child, mod_jar.then(|| entry.path())));
            } else if kind.is_symlink()
                && polyio::stat(entry.path())
                    .await
                    .is_ok_and(|meta| meta.is_file())
            {
                let target = polyio::read_link(entry.path())
                    .await
                    .ok()
                    .filter(|target| target.is_absolute());
                files.push((child, target));
            }
        }
    }

    let total = files.len() as u64;
    on_progress(0, total);
    for (done, (rel, target)) in files.iter().enumerate() {
        let linked = match target {
            Some(target) => polyio::symlink_file(target, dst.join(rel)).await.is_ok(),
            None => false,
        };
        if !linked {
            polyio::copy(src.join(rel), dst.join(rel)).await?;
        }
        on_progress(done as u64 + 1, total);
    }
    Ok(())
}

fn is_reserved_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            upper.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && matches!(upper.as_bytes()[3], b'1'..=b'9')
        }
    }
}

async fn move_to_trash(cluster: &Cluster) -> Option<std::path::PathBuf> {
    let home = cluster.dir().ok()?;
    if polyio::symlink_metadata(&home).await.is_err() {
        return None;
    }

    let trash = oneclient_common::paths::cluster_trash_dir().ok()?;
    polyio::create_dir_all(&trash).await.ok()?;

    let dest = trash.join(format!("{}-{}", cluster.id, cluster.folder_name));
    if polyio::symlink_metadata(&dest).await.is_ok() {
        polyio::remove_dir_all(&dest).await.ok();
    }

    match polyio::rename(&home, &dest).await {
        Ok(()) => Some(dest),
        Err(err) => {
            tracing::warn!(
                cluster_id = cluster.id,
                error = %err,
                "could not move the cluster folder aside; deleting it in place"
            );
            None
        }
    }
}

fn is_cover_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, _)| {
        stem == COVER_STEM
            || stem
                .strip_prefix(COVER_STEM)
                .is_some_and(|rest| rest.starts_with('-'))
    })
}

fn identity_of(cluster: &Cluster) -> crate::identity::InstanceIdentity {
    crate::identity::InstanceIdentity {
        name: cluster.name.clone(),
        mc_version: cluster.mc_version.clone(),
        mc_loader: cluster.mc_loader,
        mc_loader_version: cluster.mc_loader_version.clone(),
        kind: cluster.kind,
        user_created: cluster.user_created,
        description: cluster.description.clone(),
        tags: cluster.tags.clone(),
        cover_path: cluster.cover_path.clone(),
        takes_bundles: cluster.takes_bundles,
    }
}

pub fn unlinked_mods_repair_id(cluster_id: ClusterId) -> String {
    format!("clear-unlinked-mods:{cluster_id}")
}

#[tracing::instrument(level = "debug", skip(pool))]
async fn ensure_profile_exists(pool: &oneclient_db::DbPool, name: &str) -> ClusterResult<()> {
    if profile_dao::get_by_name(pool, name).await?.is_none() {
        return Err(ClusterError::ProfileNotFound(name.to_string()));
    }
    Ok(())
}

const FALLBACK_FOLDER_STEM: &str = "Instance";

#[tracing::instrument(level = "debug")]
fn cap_folder_stem(name: &str) -> String {
    name.trim()
        .chars()
        .take(crate::naming::MAX_FOLDER_CHARS)
        .collect()
}

async fn resolve_unique_folder_name(db: &DbPool, name: &str) -> ClusterResult<String> {
    let cluster_dir = oneclient_common::paths::clusters_dir()?;
    let rows: std::collections::HashSet<String> = cluster_dao::list_all(db)
        .await?
        .into_iter()
        .map(|row| row.folder_name.to_lowercase())
        .chain(
            profile_dao::list_all(db)
                .await?
                .into_iter()
                .map(|row| row.name.to_lowercase()),
        )
        .collect();
    Ok(unique_folder_name(name, |candidate| {
        cluster_dir.join(candidate).exists() || rows.contains(&candidate.to_lowercase())
    }))
}

fn unique_folder_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut candidate = name.to_string();
    let mut which = 0;
    while taken(&candidate) {
        which += 1;
        candidate = format!("{name} ({which})");
    }
    candidate
}

#[tracing::instrument(level = "debug")]
async fn ensure_content_dirs(cluster_path: &std::path::Path) -> ClusterResult<()> {
    for content_type in [
        ContentType::Mod,
        ContentType::ResourcePack,
        ContentType::Shader,
        ContentType::DataPack,
        ContentType::World,
    ] {
        polyio::create_dir_all(cluster_path.join(content_type.folder_name())).await?;
    }
    Ok(())
}

pub const SYNCED_SETTINGS: [&str; 6] = [
    "options.txt",
    "optionsof.txt",
    "optionsshaders.txt",
    "servers.dat",
    "hotbar.nbt",
    "config",
];

const SYNC_STAGING: &str = ".sync-staging";

async fn copy_from_shared(
    shared: &std::path::Path,
    dest: &std::path::Path,
    include_worlds: bool,
    on_progress: impl Fn(&str, u64, u64) + Send + Sync,
) -> ClusterResult<SyncReport> {
    if polyio::canonicalize(shared).ok() == polyio::canonicalize(dest).ok() {
        return Ok(SyncReport::default());
    }

    let settings: Vec<&str> = SYNCED_SETTINGS
        .into_iter()
        .filter(|name| shared.join(name).exists())
        .collect();

    let shared_saves = shared.join(crate::worlds::SAVES_DIR);
    let dest_saves = dest.join(crate::worlds::SAVES_DIR);
    let staging_root = dest.join(SYNC_STAGING);
    polyio::remove_dir_all(&staging_root).await.ok();

    let mut worlds = Vec::new();
    if include_worlds && let Ok(mut entries) = polyio::read_dir(&shared_saves).await {
        while let Some(entry) = entries.next_entry().await? {
            if entry.path().join(crate::worlds::LEVEL_DAT).is_file() {
                worlds.push(entry.file_name());
            }
        }
    }

    let total = (settings.len() + worlds.len()) as u64;
    let mut done = 0;

    for name in settings {
        on_progress(&format!("Syncing {name}"), done, total);
        let src = shared.join(name);
        if src.is_dir() {
            polyio::copy_dir_replacing(&src, &dest.join(name), &[]).await?;
        } else if src.is_file() {
            polyio::copy_replacing(&src, dest.join(name)).await?;
        }
        done += 1;
    }
    crate::rebase::rebase_config_paths(shared, dest).await;

    let mut skipped = Vec::new();
    for name in worlds {
        let label = name.to_string_lossy().into_owned();
        on_progress(&format!("Syncing world {label}"), done, total);
        done += 1;
        let target = dest_saves.join(&name);
        if polyio::symlink_metadata(&target).await.is_ok() {
            skipped.push(label);
            continue;
        }

        let staging = staging_root.join(&name);
        let copied = async {
            polyio::create_dir_all(&staging).await?;
            polyio::create_dir_all(&dest_saves).await?;
            polyio::copy_dir(&shared_saves.join(&name), &staging, &["session.lock"]).await?;
            rename_with_retry(&staging, &target).await
        }
        .await;
        if let Err(err) = copied {
            polyio::remove_dir_all(&staging_root).await.ok();
            return Err(err.into());
        }
    }

    polyio::remove_dir_all(&staging_root).await.ok();
    Ok(SyncReport { skipped, total })
}

async fn rename_with_retry(
    from: &std::path::Path,
    to: &std::path::Path,
) -> Result<(), polyio::IOError> {
    let mut attempt = 0;
    loop {
        match polyio::rename(from, to).await {
            Err(_) if attempt < 4 => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(250 * attempt)).await;
            }
            result => return result,
        }
    }
}

#[derive(Debug, Default)]
pub struct SyncReport {
    pub skipped: Vec<String>,
    pub total: u64,
}

#[cfg(test)]
mod tests {
    use super::{
        COVER_MAX_EDGE, ClusterManager, Created, cap_folder_stem, copy_from_shared,
        copy_instance_files, duplicate_rows, is_cover_file, shrink_cover, unique_folder_name,
    };
    use crate::cluster::Cluster;
    use oneclient_db::dao::{cluster as cluster_dao, setting_profile as profile_dao};
    use oneclient_db::models::SettingProfileRow;
    use oneclient_db::models::{ClusterPatch, NewCluster};

    #[tokio::test]
    async fn a_duplicate_matches_its_source_and_undo_removes_only_the_copy() {
        let dir = polyio::tempdir().await.expect("db dir");
        let db = oneclient_db::connect(dir.dir_path().join("test.db"))
            .await
            .unwrap();
        profile_dao::upsert(
            &db,
            &SettingProfileRow {
                name: "Foo".into(),
                java_path: None,
                resolution: None,
                force_fullscreen: Some(1),
                mem_max: Some(6144),
                launch_args: None,
                game_args: None,
                launch_env: None,
                hook_pre: None,
                hook_wrapper: None,
                hook_post: None,
                os_extra: None,
                browser_update_mode: None,
                copy_mod_files: None,
            },
        )
        .await
        .unwrap();
        let row = cluster_dao::insert(
            &db,
            &NewCluster {
                name: "Foo",
                folder_name: "Foo",
                mc_version: "1.21.1",
                mc_loader: 1,
                mc_loader_version: Some("0.16.0"),
                setting_profile_name: Some("Foo"),
                stage: 2,
                kind: 2,
                user_created: 0,
                description: Some("desc"),
                tags: r#"["pvp"]"#,
                cover_path: Some("cover-1.png"),
            },
        )
        .await
        .unwrap();
        cluster_dao::update(
            &db,
            row.id,
            &ClusterPatch {
                linked_modpack_hash: Some(Some("pack".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        cluster_dao::set_takes_bundles(&db, row.id).await.unwrap();
        sqlx::query("INSERT INTO cluster_flags (cluster_id, key, value) VALUES (?, 'k', 'v')")
            .bind(row.id)
            .execute(&db)
            .await
            .unwrap();
        let source =
            Cluster::try_from_row(cluster_dao::get_by_id(&db, row.id).await.unwrap().unwrap())
                .unwrap();

        let mut created = Created::default();
        let copy = duplicate_rows(&db, &source, "Foo (Copy)", "Foo (1)", &mut created)
            .await
            .unwrap();

        assert_eq!(copy.name, "Foo (Copy)");
        assert_eq!(copy.folder_name, "Foo (1)");
        assert_eq!(copy.setting_profile_name.as_deref(), Some("Foo (1)"));
        assert_eq!(
            (
                copy.mc_version.as_str(),
                copy.mc_loader,
                copy.mc_loader_version.as_deref()
            ),
            (
                source.mc_version.as_str(),
                source.mc_loader,
                source.mc_loader_version.as_deref()
            )
        );
        assert_eq!((copy.stage, copy.kind), (source.stage, source.kind));
        assert_eq!(copy.description, source.description);
        assert_eq!(copy.tags, source.tags);
        assert_eq!(copy.cover_path, source.cover_path);
        assert_eq!(copy.linked_modpack_hash.as_deref(), Some("pack"));
        assert!(copy.takes_bundles);
        assert!(copy.user_created);
        let profile = profile_dao::get_by_name(&db, "Foo (1)")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(profile.mem_max, Some(6144));
        let flags: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM cluster_flags WHERE cluster_id = ?")
                .bind(copy.id)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(flags, 1);

        created.undo(&db).await;

        assert!(
            cluster_dao::get_by_id(&db, copy.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            profile_dao::get_by_name(&db, "Foo (1)")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            cluster_dao::get_by_id(&db, source.id)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            profile_dao::get_by_name(&db, "Foo")
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn duplicating_copies_everything_but_worlds_and_counts_each_file() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());
        for path in [
            "options.txt",
            "mods/a.jar",
            "config/deep/b.json",
            "saves/World/level.dat",
            ".instance.json",
            "logs/latest.log",
            "crash-reports/crash.txt",
            "screenshots/shot.png",
        ] {
            let path = src.join(path);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(path, b"x".to_vec()).await.unwrap();
        }
        polyio::create_dir_all(src.join("resourcepacks"))
            .await
            .unwrap();
        let store = polyio::tempdir().await.expect("store dir");
        let cached = store.dir_path().join("cached.jar");
        polyio::write(&cached, b"x".to_vec()).await.unwrap();
        polyio::symlink_file(&cached, src.join("mods/linked.jar"))
            .await
            .unwrap();

        let steps = std::sync::Mutex::new(Vec::new());
        copy_instance_files(src, dst, |done, total| {
            steps.lock().unwrap().push((done, total))
        })
        .await
        .unwrap();

        assert_eq!(
            steps.into_inner().unwrap(),
            vec![(0, 4), (1, 4), (2, 4), (3, 4), (4, 4)]
        );
        assert!(dst.join("options.txt").is_file());
        assert!(dst.join("mods/a.jar").is_file());
        #[cfg(unix)]
        assert_eq!(
            polyio::read_link(dst.join("mods/linked.jar"))
                .await
                .unwrap(),
            cached
        );
        #[cfg(windows)]
        {
            use std::io::Write;
            for rel in ["mods/a.jar", "config/deep/b.json"] {
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(src.join(rel))
                    .unwrap()
                    .write_all(b"y")
                    .unwrap();
            }
            assert_eq!(std::fs::read(dst.join("mods/a.jar")).unwrap(), b"xy");
            assert_eq!(std::fs::read(dst.join("config/deep/b.json")).unwrap(), b"x");
            assert!(dst.join("mods/linked.jar").is_file());
        }
        assert!(dst.join("config/deep/b.json").is_file());
        assert!(dst.join("resourcepacks").is_dir());
        for skipped in ["saves", "logs", "crash-reports", "screenshots"] {
            assert!(!dst.join(skipped).exists());
        }
        assert!(!dst.join(".instance.json").exists());
    }

    #[test]
    fn a_folder_left_by_a_row_differing_only_in_case_is_taken() {
        let rows = ["pack".to_string(), "pack (1)".to_string()];
        let taken = |candidate: &str| rows.contains(&candidate.to_lowercase());
        assert_eq!(unique_folder_name("Pack", taken), "Pack (2)");
        assert_eq!(unique_folder_name("Other", taken), "Other");
    }

    #[tokio::test]
    async fn syncing_overwrites_settings_but_never_an_existing_world() {
        let shared = polyio::tempdir().await.expect("shared dir");
        let dest = polyio::tempdir().await.expect("dest dir");
        let (shared, dest) = (shared.dir_path(), dest.dir_path());

        for (path, body) in [
            ("options.txt", "shared"),
            ("config/sodium.json", "shared"),
            ("saves/New/level.dat", "shared"),
            ("saves/New/session.lock", "lock"),
            ("saves/Kept/level.dat", "shared"),
            ("saves/junk/readme.txt", "x"),
            ("screenshots/a.png", "x"),
        ] {
            let path = shared.join(path);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(path, body.as_bytes().to_vec()).await.unwrap();
        }
        for (path, body) in [("options.txt", "mine"), ("saves/Kept/level.dat", "mine")] {
            let path = dest.join(path);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(path, body.as_bytes().to_vec()).await.unwrap();
        }

        let stale = dest.join(".sync-staging/Gone/region/r.0.0.mca");
        polyio::create_dir_all(stale.parent().unwrap())
            .await
            .unwrap();
        polyio::write(&stale, b"half".to_vec()).await.unwrap();

        let steps = std::sync::Mutex::new(Vec::new());
        let report = copy_from_shared(shared, dest, true, |_, done, total| {
            steps.lock().unwrap().push((done, total))
        })
        .await
        .unwrap();

        let read = |path: &str| std::fs::read_to_string(dest.join(path)).unwrap();
        assert_eq!(
            steps.into_inner().unwrap(),
            vec![(0, 4), (1, 4), (2, 4), (3, 4)]
        );
        assert_eq!(report.total, 4);
        assert_eq!(report.skipped, vec!["Kept".to_string()]);
        assert!(!dest.join(".sync-staging").exists());
        assert!(!dest.join("saves/New/region").exists());
        assert_eq!(
            std::fs::read_dir(dest.join("saves")).unwrap().count(),
            2,
            "only New and Kept belong in saves"
        );
        assert_eq!(read("options.txt"), "shared");
        assert_eq!(read("config/sodium.json"), "shared");
        assert_eq!(read("saves/New/level.dat"), "shared");
        assert_eq!(read("saves/Kept/level.dat"), "mine");
        assert!(!dest.join("saves/New/session.lock").exists());
        assert!(!dest.join("saves/junk").exists());
        assert!(!dest.join("screenshots").exists());
    }

    #[tokio::test]
    async fn synced_config_paths_point_at_the_cluster_not_the_shared_folder() {
        let shared = polyio::tempdir().await.expect("shared dir");
        let dest = polyio::tempdir().await.expect("dest dir");
        let (shared, dest) = (shared.dir_path(), dest.dir_path());
        let shared_root = dunce::canonicalize(shared).unwrap();
        let dest_root = dunce::canonicalize(dest).unwrap();

        let data = "config/litematica/litematica_world.json";
        polyio::create_dir_all(shared.join(data).parent().unwrap())
            .await
            .unwrap();
        let json = serde_json::json!({
            "last_directories": {
                "schematic_load": shared_root.join("schematics").to_string_lossy(),
            }
        });
        polyio::write(shared.join(data), json.to_string())
            .await
            .unwrap();

        copy_from_shared(shared, dest, false, |_, _, _| {})
            .await
            .unwrap();

        let synced: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dest.join(data)).unwrap()).unwrap();
        assert_eq!(
            synced["last_directories"]["schematic_load"],
            dest_root.join("schematics").to_string_lossy().as_ref()
        );
        assert_eq!(
            std::fs::read_to_string(shared.join(data)).unwrap(),
            json.to_string(),
            "the shared folder keeps its own paths"
        );
    }

    #[tokio::test]
    async fn syncing_replaces_read_only_files_already_in_the_cluster() {
        let shared = polyio::tempdir().await.expect("shared dir");
        let dest = polyio::tempdir().await.expect("dest dir");
        let (shared, dest) = (shared.dir_path(), dest.dir_path());
        let pack = "config/skyblocker/item-repo/.git/objects/pack/pack-1.pack";

        let set_read_only = |path: &std::path::Path, read_only: bool| {
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(read_only);
            std::fs::set_permissions(path, perms).unwrap();
        };
        for (root, body) in [(shared, "shared"), (dest, "mine")] {
            let path = root.join(pack);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(&path, body.as_bytes().to_vec())
                .await
                .unwrap();
            set_read_only(&path, true);
        }

        let result = copy_from_shared(shared, dest, false, |_, _, _| {}).await;

        let copied = std::fs::read_to_string(dest.join(pack));
        let original = std::fs::read_to_string(shared.join(pack));
        let leftovers: Vec<_> = std::fs::read_dir(dest.join(pack).parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        set_read_only(&shared.join(pack), false);
        set_read_only(&dest.join(pack), false);

        result.unwrap();
        assert_eq!(copied.unwrap(), "shared");
        assert_eq!(original.unwrap(), "shared");
        assert_eq!(leftovers, vec![std::ffi::OsString::from("pack-1.pack")]);
    }

    #[tokio::test]
    async fn an_empty_shared_folder_reports_nothing_to_sync() {
        let shared = polyio::tempdir().await.expect("shared dir");
        let dest = polyio::tempdir().await.expect("dest dir");

        let report = copy_from_shared(shared.dir_path(), dest.dir_path(), true, |_, _, _| {})
            .await
            .unwrap();

        assert_eq!(report.total, 0);
        assert!(report.skipped.is_empty());
    }

    #[tokio::test]
    async fn settings_only_leaves_worlds_behind() {
        let shared = polyio::tempdir().await.expect("shared dir");
        let dest = polyio::tempdir().await.expect("dest dir");
        let (shared, dest) = (shared.dir_path(), dest.dir_path());
        for path in ["options.txt", "saves/New/level.dat"] {
            let path = shared.join(path);
            polyio::create_dir_all(path.parent().unwrap())
                .await
                .unwrap();
            polyio::write(path, b"shared".to_vec()).await.unwrap();
        }

        let report = copy_from_shared(shared, dest, false, |_, _, _| {})
            .await
            .unwrap();

        assert_eq!(report.total, 1);
        assert!(dest.join("options.txt").exists());
        assert!(!dest.join("saves").exists());
    }

    #[test]
    fn a_long_modpack_name_gets_a_short_folder() {
        let name = "All the Mods 10 - To the Sky Community Edition Extended";
        let folder = ClusterManager::sanitize_name(&cap_folder_stem(name));

        assert_eq!(folder, "All the Mods 10 - To the Sky Community E");
        assert_eq!(
            ClusterManager::sanitize_name(&cap_folder_stem("Short Pack")),
            "Short Pack"
        );
    }

    #[test]
    fn folders_stay_ascii_whatever_the_name() {
        let folder = |name: &str| ClusterManager::sanitize_name(&cap_folder_stem(name));
        assert_eq!(folder("Świat 2"), "wiat 2");
        // Nothing ASCII left: create_core falls back to FALLBACK_FOLDER_STEM
        assert_eq!(folder("世界"), "");
        assert!(crate::naming::validate_modpack_instance_name("世界").is_ok());
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::new(width, height))
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode fixture");
        out
    }

    #[test]
    fn an_oversized_cover_is_shrunk_once_on_assignment() {
        let raw = png(COVER_MAX_EDGE * 2, COVER_MAX_EDGE);
        let original_len = raw.len();

        let (bytes, shrunk) = shrink_cover(raw);

        assert!(shrunk);
        assert!(bytes.len() < original_len);
        let decoded = image::load_from_memory(&bytes).expect("decode result");
        assert_eq!(decoded.width(), COVER_MAX_EDGE);
        assert_eq!(decoded.height(), COVER_MAX_EDGE / 2);
    }

    #[test]
    fn a_cover_that_already_fits_is_stored_untouched() {
        let raw = png(64, 64);
        let original = raw.clone();

        let (bytes, shrunk) = shrink_cover(raw);

        assert!(!shrunk);
        assert_eq!(bytes, original);
    }

    #[test]
    fn an_undecodable_cover_falls_back_to_the_original_bytes() {
        let (bytes, shrunk) = shrink_cover(b"not an image".to_vec());

        assert!(!shrunk);
        assert_eq!(bytes, b"not an image");
    }

    #[test]
    fn legacy_and_unique_cover_names_are_both_cleared() {
        assert!(is_cover_file("cover.png"));
        assert!(is_cover_file("cover-1759140000000.webp"));
        assert!(!is_cover_file("covers.png"));
        assert!(!is_cover_file("cover"));
        assert!(!is_cover_file("instance.json"));
    }
}
