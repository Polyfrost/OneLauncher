use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oneclient_cluster::naming::validate_tag;
use oneclient_cluster::{Cluster, ClusterUpdate, CreateClusterOptions, ProfileUpdate};
use oneclient_common::Resolution;
use oneclient_common::domain::ContentType;
use oneclient_common::patch::Patch;
use oneclient_content::ContentCtx;
use oneclient_content::bundles::{remove_artifact_from_cluster, set_artifact_enabled_to};
use oneclient_content::modpacks::{BlockedFile, MODPACK_BUNDLE_NAME};
use oneclient_content::packages::store::cache_local_file;
use oneclient_content::packages::{PackageStore, ProviderId, curseforge_fingerprint, pick_version};
use oneclient_db::dao::{cluster as cluster_dao, cluster_bundle as bundle_dao};
use oneclient_events::{GroupedProgressChild, GroupedProgressSession, TaskCategory, TaskPhase};

use crate::LauncherResult;
use crate::clusters::loader_version_offered;
use crate::clusters::modpack::{
    ModpackSource, PreparedModpack, create_modpack_instance, install_modpack_instance,
    instance_name, kind_for, prepare_modpack, unique_name,
};
use crate::state::LauncherState;

use super::parts::CopyPlan;
use super::{ExternalInstance, ExternalSettings, LinkedPack, Part, PartSet};

/// Content the package store manages; copied through the store rather than
/// as plain files so it shows up (and updates) like anything else installed
const CONTENT_FOLDERS: &[ContentType] = &[
    ContentType::Mod,
    ContentType::ResourcePack,
    ContentType::Shader,
    ContentType::DataPack,
];

/// Never worth carrying over: the launcher rebuilds or redownloads all of it
const COPY_EXCLUDE_TOP: &[&str] = &[
    "mods",
    "resourcepacks",
    "shaderpacks",
    "datapacks",
    "logs",
    "crash-reports",
    "versions",
    "libraries",
    "assets",
    "natives",
    "bin",
    ".fabric",
    ".cache",
    ".mixin.out",
    "downloads",
];

/// Launcher bookkeeping inside the mods folder, meaningless to OneClient.
/// No loader reads jars from `mods/dependencies`; Lunar unpacks the
/// libraries of the player's mods there
const MODS_SKIP: &[&str] = &[".index", ".connector", "dependencies"];

/// Belongs to the launcher a folder came from, never to the game: sign-ins
/// above all, plus the caches and runtimes clients leave in `.minecraft`
const LAUNCHER_PRIVATE: &[&str] = &[
    "launcher_*",
    "accounts.json",
    "accounts.local.json",
    "accounts.dat",
    "accounts.bin",
    "account.txt",
    "cmp.json",
    "login_cache.dat",
    ".auth_cache.json",
    "TlauncherProfiles.json",
    "tlauncher_profiles.json",
    "launcher-tokens.json",
    "tokens.json",
    "user-accounts.json",
    "authlib-injector-servers.json",
    "hmcl.json",
    "backend-account-links.local.json",
    "cheatbreaker_accounts.json",
    "client-id.json",
    "clientId_v2.txt",
    "webcache",
    "webcache2",
    "GPUCache",
    "jre",
    "runtime",
    "jfr",
    ".mojang",
    "*.log",
    "*.jfr",
];

/// Shared folders hold every profile's content and other launchers' files;
/// only what the game itself keeps there comes along
pub(super) const SHARED_EXCLUDE: &[&str] = &[
    "shaders",
    "feather",
    "feather-mods",
    "feather-versions",
    "skin",
];

/// Held open by a running game on Windows and recreated on every world load
const COPY_SKIP_FILES: &[&str] = &["session.lock"];

const DISABLED_SUFFIX: &str = ".disabled";

const MOD_JAR_DEPTH: usize = 4;

#[derive(Debug, Clone, Default)]
pub struct ExternalImportReport {
    pub cluster_id: i64,
    pub cluster_name: String,
    pub content_imported: usize,
    pub content_failed: Vec<String>,
    /// Mods found in an instance without a mod loader
    pub mods_skipped: usize,
    pub mods_left_out: usize,
    pub linked_pack: bool,
    pub blocked: Vec<BlockedFile>,
    /// Paths (relative to the source game dir) that could not be read or
    /// copied; the rest of the instance came over regardless
    pub files_skipped: Vec<String>,
    /// Set when the instance was pinned to the newer Java it ran on before,
    /// so its JVM arguments keep working
    pub java_pinned: Option<u32>,
    /// Set when the instance no longer runs on that Java, either because it
    /// could not be set up or because "Improve with OneClient" picked
    /// OneClient's own, and the JVM arguments written for it were left out
    /// rather than stop the game from starting
    pub jvm_args_dropped_for: Option<u32>,
    pub parts_skipped: Vec<String>,
    /// The client's HUD and mod settings, when they were handed to the game
    pub settings: Option<super::client_settings::AppliedSettings>,
}

/// What the import does about Java, decided before any settings are written
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JavaPlan {
    /// OneClient's usual choice works with what the instance recorded
    Default,
    /// The instance ran on a newer Java than OneClient would pick; its JVM
    /// arguments may hold flags the older one refuses to start with
    Pin(u32),
    /// Same case as `Pin`, but the user asked for OneClient's own Java, so the
    /// arguments written for that newer Java go instead
    DropArgs(u32),
}

/// Pinning only exists to keep the JVM arguments starting; without any,
/// OneClient's own pick is the safer one
fn java_plan(
    source: Option<u32>,
    required: Option<u32>,
    has_jvm_args: bool,
    improve: bool,
) -> JavaPlan {
    match (source, required) {
        // An older Java than the version requires cannot have run it, so
        // whatever was recorded is not worth reproducing
        (Some(source), Some(required)) if has_jvm_args && source > required => {
            if improve {
                JavaPlan::DropArgs(source)
            } else {
                JavaPlan::Pin(source)
            }
        }
        _ => JavaPlan::Default,
    }
}

impl ScannedContent {
    /// Drops what the player chose to leave behind
    fn keep_parts(&mut self, parts: PartSet) {
        self.files.retain(|file| parts.wants(file.content_type));
        self.loose.retain(|(_, relative)| {
            if let Some(part) = Part::owning(&relative.to_string_lossy().replace('\\', "/")) {
                return parts.contains(part);
            }
            let first = relative
                .components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            [
                ContentType::Mod,
                ContentType::ResourcePack,
                ContentType::Shader,
                ContentType::DataPack,
            ]
            .into_iter()
            .find(|ty| ty.folder_name() == first)
            .is_none_or(|ty| parts.wants(ty))
        });
    }
}

#[derive(Debug, Clone, Default)]
pub struct ImportChoices {
    pub skip: HashSet<String>,
    pub move_files: bool,
    /// Pour the profile's game (worlds, options, servers, packs) into this
    /// existing cluster instead of creating one. Its mods and its own mod
    /// configs stay behind: the cluster brings its own
    pub into_cluster: Option<i64>,
    /// The client's settings profiles to bring, by name; `None` for all.
    /// Only read when `parts` holds [`Part::ClientSettings`] and the
    /// profile goes `into_cluster`
    pub settings_profiles: Option<Vec<String>>,
    /// What comes along; narrowed to what fits the destination on import
    pub parts: PartSet,
    /// "Improve with OneClient": the instance stays on Automatic Java, which
    /// ranks OneClient's default vendor first, instead of being pinned to the
    /// runtime the other launcher used
    pub improve: bool,
}

#[derive(Debug, Clone)]
pub(super) struct LocalContent {
    pub(super) path: PathBuf,
    /// What the store sees: `path` itself, or for a disabled file a staged
    /// copy under its real name. The store names an artifact after the file
    /// it was given and every later link reuses that name, so a cached
    /// `x.jar.disabled` would be handed to other instances as enabled but
    /// never loaded
    import_path: PathBuf,
    content_type: ContentType,
    pub(super) enabled: bool,
    pub(super) hash: String,
}

#[derive(Debug, Default)]
pub(super) struct ScannedContent {
    pub(super) files: Vec<LocalContent>,
    /// Folder packs, shader option files and the like, copied verbatim:
    /// `(source, path relative to the game directory)`
    loose: Vec<(PathBuf, PathBuf)>,
    /// Content that could not be read, relative to the game dir
    unreadable: Vec<String>,
    /// Every content file the scan could hash, including ones the user chose
    /// to leave out or that could not be staged: what the source really holds
    present: HashSet<String>,
}

impl ScannedContent {
    /// Whether something the scan could not read might be this file: its
    /// whole folder could not be listed, or a file of the same name failed
    fn might_hold(&self, content_type: ContentType, file_name: &str) -> bool {
        let folder = content_type.folder_name();
        let file_name = strip_disabled(file_name);
        self.unreadable.iter().any(|entry| {
            entry == folder
                || entry
                    .strip_prefix(folder)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .is_some_and(|name| strip_disabled(name).eq_ignore_ascii_case(file_name))
        })
    }
}

/// Creates a new isolated cluster from a third-party instance
///
/// Nothing in the source folder is modified, so the other launcher keeps
/// working. A failure after the cluster exists removes it again rather than
/// leaving a half-imported instance behind
struct ImportStatus<'a> {
    session: Option<&'a GroupedProgressSession>,
    current: Option<GroupedProgressChild>,
}

impl<'a> ImportStatus<'a> {
    fn new(session: Option<&'a GroupedProgressSession>) -> Self {
        Self {
            session,
            current: None,
        }
    }

    fn stage(&mut self, label: impl Into<String>) {
        self.finish();
        self.current = self.session.map(|session| {
            let child = session.child(label, 1, TaskCategory::Packages);
            child.set_phase(TaskPhase::Importing);
            child
        });
    }

    fn finish(&mut self) {
        if let Some(child) = self.current.take() {
            child.finish();
        }
    }
}

#[tracing::instrument(skip(state, instance, progress), fields(name = %instance.name, launcher = instance.launcher.id()))]
pub async fn import_instance(
    state: &Arc<LauncherState>,
    instance: &ExternalInstance,
    choices: &ImportChoices,
    progress: Option<&GroupedProgressSession>,
) -> LauncherResult<ExternalImportReport> {
    if let Some(loader) = &instance.unsupported_loader {
        return Err(oneclient_content::ContentError::InvalidData {
            reason: format!(
                "{} uses {loader}, which OneClient can't run. Nothing was imported.",
                instance.name
            ),
        }
        .into());
    }

    if let Some(cluster_id) = choices.into_cluster {
        return merge_into(state, instance, cluster_id, choices, progress).await;
    }
    let content = state.services.content();
    let mut status = ImportStatus::new(progress);
    status.stage(format!("Reading {}", instance.name));
    let staging = polyio::tempdir().await?;

    let mut scanned = scan_instance(instance).await;
    scanned.keep_parts(choices.parts);
    let found = scanned.files.len();
    scanned
        .files
        .retain(|file| !choices.skip.contains(&file.hash));
    let left_out = found - scanned.files.len();
    stage_disabled(&mut scanned, staging.dir_path()).await;

    let taken: Vec<String> = state
        .clusters
        .list()
        .await?
        .into_iter()
        .map(|cluster| cluster.name)
        .collect();
    let name = unique_name(&instance_name(&instance.name), &taken);

    // A modpack without its mods is no modpack; the files come as they are
    let linked = instance.linked_pack.as_ref().filter(|_| {
        // A linked pack would reinstall unchecked content from its manifest.
        [Part::Mods, Part::ResourcePacks, Part::Shaders]
            .into_iter()
            .all(|part| choices.parts.contains(part))
    });
    let prepared = match linked {
        Some(pack) => {
            status.stage("Fetching the modpack");
            prepare_linked_pack(state, instance, pack, &name).await
        }
        None => None,
    };

    // Warm the store first so the modpack install below finds these files
    // by hash instead of downloading them again
    if prepared.is_some() {
        for file in &scanned.files {
            if let Err(err) = cache_local_file(&file.import_path, file.content_type, &content).await
            {
                tracing::debug!(file = %file.path.display(), error = %err, "could not pre-cache file");
            }
        }
    }

    status.stage("Creating the instance");
    let cluster = match &prepared {
        Some(prepared) => create_modpack_instance(state, prepared).await?,
        None => {
            let loader_version = usable_loader_version(state, instance).await;
            create_plain(state, instance, &name, loader_version).await?
        }
    };

    let result = populate(
        state,
        instance,
        &cluster,
        prepared.as_ref(),
        &scanned,
        choices,
        &mut status,
    )
    .await;
    status.finish();
    match result {
        Ok(mut report) => {
            report.cluster_id = cluster.id;
            report.mods_left_out += left_out;
            report.cluster_name = cluster.name.clone();
            report.parts_skipped = instance.skipped_parts.clone();
            tracing::info!(
                cluster_id = cluster.id,
                imported = report.content_imported,
                failed = report.content_failed.len(),
                linked = report.linked_pack,
                "imported third-party instance"
            );
            Ok(report)
        }
        Err(err) => {
            tracing::warn!(cluster_id = cluster.id, error = %err, "import failed, removing the new cluster");
            if let Err(cleanup) = state.clusters.delete(cluster.id, true).await {
                tracing::warn!(cluster_id = cluster.id, error = %cleanup, "could not remove the half-imported cluster");
            }
            Err(err)
        }
    }
}

/// `None` means "import it as a plain instance": the pack being gone, the
/// provider being unreachable or the instance having drifted to another
/// version or loader are all reasons to keep the files rather than fail
async fn prepare_linked_pack(
    state: &Arc<LauncherState>,
    instance: &ExternalInstance,
    pack: &LinkedPack,
    name: &str,
) -> Option<PreparedModpack> {
    let source = ModpackSource::Provider {
        provider: pack.provider,
        project_id: pack.project_id.clone(),
        version_id: pack.version_id.clone(),
    };

    match prepare_modpack(state, &source, None).await {
        Ok(mut prepared)
            if prepared.manifest.mc_version == instance.mc_version
                && prepared.manifest.loader == instance.loader =>
        {
            prepared.instance_name = name.to_string();
            Some(prepared)
        }
        Ok(prepared) => {
            tracing::info!(
                pack_version = %prepared.manifest.mc_version,
                instance_version = %instance.mc_version,
                "linked modpack no longer matches the instance, importing unlinked"
            );
            None
        }
        Err(err) => {
            tracing::info!(error = %err, "could not fetch the linked modpack, importing unlinked");
            None
        }
    }
}

async fn usable_loader_version(
    state: &Arc<LauncherState>,
    instance: &ExternalInstance,
) -> Option<String> {
    let pinned = instance.loader_version.clone()?;
    if !instance.loader.is_modded() {
        return None;
    }
    loader_version_offered(state, &instance.mc_version, instance.loader, &pinned)
        .await
        .then_some(pinned)
}

async fn create_plain(
    state: &Arc<LauncherState>,
    instance: &ExternalInstance,
    name: &str,
    loader_version: Option<String>,
) -> LauncherResult<Cluster> {
    let global = state.settings.read().global_game_settings.clone();

    // `modpack` lifts the short-name limit imported names routinely exceed
    let mut options = CreateClusterOptions::new(name, &instance.mc_version, instance.loader)
        .kind(kind_for(instance.loader))
        .user_created(true)
        .modpack(true)
        .tags(valid_tags(&instance.groups));
    options.mc_loader_version = loader_version;
    options.description = instance.notes.clone().filter(|n| !n.trim().is_empty());

    Ok(state.clusters.create(&global, options).await?)
}

async fn populate(
    state: &Arc<LauncherState>,
    instance: &ExternalInstance,
    cluster: &Cluster,
    prepared: Option<&PreparedModpack>,
    scanned: &ScannedContent,
    choices: &ImportChoices,
    status: &mut ImportStatus<'_>,
) -> LauncherResult<ExternalImportReport> {
    let progress = status.session;
    let content = state.services.content();
    let mut report = ExternalImportReport::default();

    if let Some(prepared) = prepared {
        status.stage("Installing the modpack");
        let installed = install_modpack_instance(state, cluster.id, prepared, progress).await?;
        report.linked_pack = true;
        report.blocked = installed.report.blocked;
        report.content_failed.extend(installed.report.failed);
        apply_linked_metadata(state, instance, cluster).await;
        drop_pack_files_removed_locally(cluster.id, scanned, &content).await?;
        drop_skipped_pack_files(cluster.id, &choices.skip, &content).await?;
    }

    report
        .files_skipped
        .extend(scanned.unreadable.iter().cloned());

    let game_dir = cluster.game_dir()?;
    polyio::create_dir_all(&game_dir).await?;
    status.stage("Copying worlds and settings");
    copy_game(
        instance,
        &game_dir,
        &choices.parts.for_destination(false).copy_plan(),
        choices.move_files,
        &mut report.files_skipped,
    )
    .await;
    for (source, relative) in &scanned.loose {
        copy_tree_except(
            &game_dir,
            source,
            &game_dir.join(relative),
            &instance.game_dir,
            &[],
            &[],
            &mut report.files_skipped,
        )
        .await;
    }
    report.mods_left_out = drop_skipped_nested_mods(
        &instance.content_dir(ContentType::Mod),
        &game_dir,
        &choices.skip,
    )
    .await;

    status.stage(match scanned.files.len() {
        0 => "Importing mods and packs".to_string(),
        1 => "Importing 1 mod or pack".to_string(),
        n => format!("Importing {n} mods and packs"),
    });
    import_content(cluster, scanned, &mut report, &content, false).await?;

    status.stage("Setting up Java");
    let mut settings = instance.settings.clone();
    let java_path = settle_java(
        state,
        cluster.id,
        &mut settings,
        &mut report,
        progress,
        choices.improve,
    )
    .await;
    apply_settings(state, cluster.id, &settings, java_path).await;

    if prepared.is_none()
        && let Some(icon) = &instance.icon
        && let Err(err) = state.clusters.set_cover_from_file(cluster.id, icon).await
    {
        tracing::debug!(error = %err, "could not use the instance icon as a cover");
    }

    if instance.played_secs > 0
        && let Err(err) = state
            .clusters
            .add_playtime(cluster.id, Duration::from_secs(instance.played_secs))
            .await
    {
        tracing::debug!(error = %err, "could not carry over play time");
    }

    Ok(report)
}

/// The modpack path names the cluster after the pack and ignores the source
/// instance's groups and loader pin; the user's own choices win
async fn apply_linked_metadata(
    state: &Arc<LauncherState>,
    instance: &ExternalInstance,
    cluster: &Cluster,
) {
    let tags = valid_tags(&instance.groups);
    let mut update = ClusterUpdate::default();
    if !tags.is_empty() {
        update.tags = Some(tags);
    }
    if let Some(version) = usable_loader_version(state, instance).await
        && cluster.mc_loader_version.as_ref() != Some(&version)
    {
        update.mc_loader_version = Patch::Set(version);
    }
    if update.tags.is_none() && update.mc_loader_version.is_unchanged() {
        return;
    }
    if let Err(err) = state.clusters.update(cluster.id, update).await {
        tracing::debug!(error = %err, "could not apply the instance's groups to the modpack cluster");
    }
}

/// The pack install puts back every file the pack lists, including ones the
/// user had deleted or swapped for another version in the other launcher
///
/// Those are taken out again with a `Removed` override, the same record the
/// UI leaves, so the next pack update respects the choice too. A swapped
/// version then arrives as the user's own file through the normal import
async fn drop_pack_files_removed_locally(
    cluster_id: i64,
    scanned: &ScannedContent,
    content: &ContentCtx,
) -> LauncherResult<()> {
    // An instance with no content at all was never installed, which does
    // not say "removed". Files left out on the review step are still present
    // here; `drop_skipped_pack_files` handles those
    if scanned.present.is_empty() {
        return Ok(());
    }

    let content_types: HashMap<String, ContentType> =
        PackageStore::list_linked_artifacts(cluster_id, content)
            .await?
            .into_iter()
            .map(|artifact| (artifact.hash, artifact.content_type))
            .collect();

    let tracked = bundle_dao::list_bundle_tracked(&content.db, cluster_id).await?;
    for row in tracked {
        if row.bundle_name.as_deref() != Some(MODPACK_BUNDLE_NAME)
            || scanned.present.contains(&polyio::normalize_hash(&row.hash))
        {
            continue;
        }
        let Some(&content_type) = content_types
            .get(&row.hash)
            .filter(|ty| CONTENT_FOLDERS.contains(ty))
        else {
            continue;
        };
        // Only what could not be read stays in doubt, not the whole pack
        if scanned.might_hold(content_type, &row.cluster_file_name) {
            continue;
        }

        tracing::debug!(file = %row.cluster_file_name, "pack file was removed in the source instance");
        if let Err(err) = remove_artifact_from_cluster(cluster_id, &row.hash, true, content).await {
            tracing::debug!(file = %row.cluster_file_name, error = %err, "could not drop a removed pack file");
        }
    }

    Ok(())
}

async fn drop_skipped_nested_mods(mods: &Path, game_dir: &Path, skip: &HashSet<String>) -> usize {
    if skip.is_empty() {
        return 0;
    }
    let mut dropped = 0;
    for file in list_mods_in(mods).await {
        let Ok(relative) = file.path.strip_prefix(mods) else {
            continue;
        };
        if relative.components().count() < 2 {
            continue;
        }
        let Ok(hash) = polyio::sha1_file(&file.path).await else {
            continue;
        };
        if !skip.contains(&polyio::normalize_hash(&hash)) {
            continue;
        }
        let copied = game_dir.join(ContentType::Mod.folder_name()).join(relative);
        match polyio::remove_file(&copied).await {
            Ok(()) => dropped += 1,
            Err(err) => {
                tracing::warn!(path = %copied.display(), error = %err, "could not leave out a mod in a version folder");
            }
        }
    }
    dropped
}

async fn drop_skipped_pack_files(
    cluster_id: i64,
    skip: &HashSet<String>,
    content: &ContentCtx,
) -> LauncherResult<()> {
    if skip.is_empty() {
        return Ok(());
    }

    for artifact in PackageStore::list_linked_artifacts(cluster_id, content).await? {
        if !skip.contains(&polyio::normalize_hash(&artifact.hash)) {
            continue;
        }
        if let Err(err) =
            remove_artifact_from_cluster(cluster_id, &artifact.hash, true, content).await
        {
            tracing::debug!(file = %artifact.cluster_file_name, error = %err, "could not leave out a pack file");
        }
    }

    Ok(())
}

pub async fn alternative_version_id(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    provider: ProviderId,
    project_id: &str,
) -> LauncherResult<Option<String>> {
    let Some(row) = cluster_dao::get_by_id(&state.services.db, cluster_id).await? else {
        return Ok(None);
    };
    let content = state.services.content();
    let provider = content.providers.get(provider)?;
    let picked = pick_version(provider, project_id, &row, None, &content).await?;
    Ok(picked.map(|pick| pick.version_id))
}

async fn import_content(
    cluster: &Cluster,
    scanned: &ScannedContent,
    report: &mut ExternalImportReport,
    content: &ContentCtx,
    merging: bool,
) -> LauncherResult<()> {
    let linked: HashSet<String> = PackageStore::list_linked_artifacts(cluster.id, content)
        .await?
        .into_iter()
        .map(|artifact| artifact.hash)
        .collect();

    // Disabled files arrive staged under their real name (see
    // `LocalContent::import_path`) and are switched off after linking
    let mut to_import = Vec::new();
    let mut seen = HashMap::new();
    for file in &scanned.files {
        if file.content_type == ContentType::Mod && cluster.lacks_mod_loader() {
            report.mods_skipped += 1;
            continue;
        }
        if linked.contains(&file.hash) {
            continue;
        }
        if let Some(first) = seen.insert(file.hash.clone(), file.content_type) {
            if first != file.content_type {
                report.content_failed.push(
                    file.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                );
            }
            continue;
        }

        to_import.push((file.import_path.clone(), file.content_type));
    }

    if !to_import.is_empty() {
        let imported = PackageStore::import_local_files(&to_import, cluster.id, content).await?;
        report.content_imported += imported.imported.len();
        report
            .content_failed
            .extend(imported.failed.into_iter().map(|(path, _)| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            }));
    }

    let enabled: HashSet<&str> = scanned
        .files
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.hash.as_str())
        .collect();
    for file in scanned
        .files
        .iter()
        .filter(|f| !f.enabled && !enabled.contains(f.hash.as_str()))
    {
        if file.content_type == ContentType::Mod && cluster.lacks_mod_loader() {
            continue;
        }
        if merging && linked.contains(&file.hash) {
            continue;
        }
        // The UI's own path: for a pack file it also records the choice so
        // the next pack update does not switch it back on
        if let Err(err) = set_artifact_enabled_to(cluster.id, &file.hash, false, content).await {
            tracing::debug!(file = %file.path.display(), error = %err, "could not keep the file disabled");
        }
    }

    Ok(())
}

/// Returns the runtime to pin, if any; when the Java the arguments were
/// written for cannot be had, the arguments go instead
async fn settle_java(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    settings: &mut ExternalSettings,
    report: &mut ExternalImportReport,
    progress: Option<&GroupedProgressSession>,
    improve: bool,
) -> Option<String> {
    let has_jvm_args = settings.jvm_args.is_some();
    let info = if settings.java_major.is_some() && has_jvm_args {
        crate::clusters::cluster_version_info(state, cluster_id)
            .await
            .inspect_err(
                |err| tracing::debug!(error = %err, "could not tell which Java the version needs"),
            )
            .ok()
    } else {
        None
    };
    let required = info
        .as_ref()
        .and_then(|info| info.java_version.as_ref())
        .map(|java| java.major_version);

    let major = match java_plan(settings.java_major, required, has_jvm_args, improve) {
        JavaPlan::Default => return None,
        JavaPlan::DropArgs(major) => {
            settings.jvm_args = None;
            report.jvm_args_dropped_for = Some(major);
            return None;
        }
        JavaPlan::Pin(major) => major,
    };
    let native_ok = info
        .as_ref()
        .is_some_and(crate::game::natives::native_java_ok);

    // Same flags a launch uses: look on the system first, ask before downloading
    match state
        .java
        .prepare(major, native_ok, true, false, progress)
        .await
    {
        Ok(runtime) => {
            tracing::info!(
                cluster_id,
                major,
                "pinned the Java the instance ran on before"
            );
            report.java_pinned = Some(major);
            Some(runtime.absolute_path)
        }
        Err(err) => {
            tracing::info!(cluster_id, major, error = %err, "could not set up the instance's Java");
            if settings.jvm_args.take().is_some() {
                report.jvm_args_dropped_for = Some(major);
            }
            None
        }
    }
}

async fn apply_settings(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    settings: &ExternalSettings,
    java_path: Option<String>,
) {
    if settings.is_empty() && java_path.is_none() {
        return;
    }
    let update = profile_update(settings, java_path);
    if let Err(err) = state.clusters.update_profile(cluster_id, update).await {
        tracing::warn!(cluster_id, error = %err, "could not carry over instance settings");
    }
}

fn profile_update(settings: &ExternalSettings, java_path: Option<String>) -> ProfileUpdate {
    let set = |value: &Option<String>| match value {
        Some(value) => Patch::Set(value.clone()),
        None => Patch::Unchanged,
    };

    // The launcher splits env on whitespace, so a value containing a space
    // cannot be expressed and is dropped rather than mangled
    let env: Vec<String> = settings
        .env
        .iter()
        .filter(|(key, value)| !key.contains(['=', ' ']) && !value.contains(char::is_whitespace))
        .map(|(key, value)| format!("{key}={value}"))
        .collect();

    ProfileUpdate {
        mem_max: settings.mem_max.map_or(Patch::Unchanged, Patch::Set),
        launch_args: set(&settings.jvm_args),
        launch_env: if env.is_empty() {
            Patch::Unchanged
        } else {
            Patch::Set(env.join(" "))
        },
        resolution: settings
            .resolution
            .map_or(Patch::Unchanged, |(width, height)| {
                Patch::Set(Resolution { width, height })
            }),
        force_fullscreen: settings.fullscreen.map_or(Patch::Unchanged, Patch::Set),
        hook_pre: set(&settings.hook_pre),
        hook_wrapper: set(&settings.hook_wrapper),
        hook_post: set(&settings.hook_post),
        java_path: java_path.map_or(Patch::Unchanged, Patch::Set),
        ..ProfileUpdate::default()
    }
}

fn valid_tags(groups: &[String]) -> Vec<String> {
    groups
        .iter()
        .map(|g| g.trim().to_string())
        .filter(|g| validate_tag(g).is_ok())
        .collect()
}

fn is_archive(content_type: ContentType, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(DISABLED_SUFFIX).unwrap_or(&name);
    match content_type {
        ContentType::Mod => name.ends_with(".jar") || name.ends_with(".zip"),
        _ => name.ends_with(".zip"),
    }
}

#[cfg(test)]
async fn scan_content(game_dir: &Path) -> ScannedContent {
    scan_folders(game_dir, CONTENT_FOLDERS).await
}

/// Never fails: a file that cannot be read is listed in `unreadable` so one
/// bad jar does not stop the rest of the instance from coming over
async fn scan_instance(instance: &ExternalInstance) -> ScannedContent {
    let dirs: Vec<(ContentType, PathBuf)> = CONTENT_FOLDERS
        .iter()
        .map(|ty| (*ty, instance.content_dir(*ty)))
        .collect();
    scan_dirs(&dirs).await
}

#[cfg(test)]
pub(super) async fn scan_folders(game_dir: &Path, folders: &[ContentType]) -> ScannedContent {
    let dirs: Vec<(ContentType, PathBuf)> = folders
        .iter()
        .map(|ty| (*ty, game_dir.join(ty.folder_name())))
        .collect();
    scan_dirs(&dirs).await
}

async fn scan_dirs(dirs: &[(ContentType, PathBuf)]) -> ScannedContent {
    let mut scanned = ScannedContent::default();

    for (content_type, folder) in dirs {
        let content_type = *content_type;
        if !folder.is_dir() {
            continue;
        }

        let mut entries = match polyio::read_dir(&folder).await {
            Ok(entries) => entries,
            Err(err) => {
                tracing::debug!(folder = %folder.display(), error = %err, "could not list content folder");
                scanned
                    .unreadable
                    .push(content_type.folder_name().to_string());
                continue;
            }
        };
        loop {
            let entry = match entries.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(err) => {
                    tracing::debug!(folder = %folder.display(), error = %err, "could not list content folder");
                    scanned
                        .unreadable
                        .push(content_type.folder_name().to_string());
                    break;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let relative = format!("{}/{name}", content_type.folder_name());

            if content_type == ContentType::Mod
                && MODS_SKIP
                    .iter()
                    .any(|skip| skip.eq_ignore_ascii_case(&name))
            {
                continue;
            }

            // Follows links: a linked jar or pack folder is the user's real content
            let metadata = match tokio::fs::metadata(&path).await {
                Ok(metadata) => metadata,
                Err(err) => {
                    tracing::debug!(path = %path.display(), error = %err, "could not read content entry");
                    scanned.unreadable.push(relative);
                    continue;
                }
            };

            if metadata.is_file() && is_archive(content_type, &name) {
                match hash_file(&path, false).await {
                    Ok((hash, _)) => {
                        let hash = polyio::normalize_hash(&hash);
                        scanned.present.insert(hash.clone());
                        scanned.files.push(LocalContent {
                            enabled: !name.to_ascii_lowercase().ends_with(DISABLED_SUFFIX),
                            hash,
                            import_path: path.clone(),
                            path,
                            content_type,
                        });
                    }
                    Err(err) => {
                        tracing::debug!(path = %path.display(), error = %err, "could not hash content file");
                        scanned.unreadable.push(relative);
                    }
                }
            } else if metadata.is_file() || metadata.is_dir() {
                scanned
                    .loose
                    .push((path, PathBuf::from(content_type.folder_name()).join(&name)));
            }
        }
    }

    scanned
}

#[derive(Debug, Clone)]
pub(super) struct ModJar {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) enabled: bool,
    pub(super) hash: String,
    pub(super) cf_fingerprint: Option<u32>,
}

pub(super) struct ModFile {
    path: PathBuf,
    name: String,
    enabled: bool,
    len: u64,
    modified: Option<SystemTime>,
}

#[cfg(test)]
pub(super) async fn list_mod_files(game_dir: &Path) -> Vec<ModFile> {
    list_mods_in(&game_dir.join(ContentType::Mod.folder_name())).await
}

/// Every jar under a mods folder, version subfolders included
pub(super) async fn list_mods_in(root: &Path) -> Vec<ModFile> {
    let root = root.to_path_buf();
    let mut pending = vec![(root.clone(), 0usize)];
    let mut files = Vec::new();

    while let Some((dir, depth)) = pending.pop() {
        let Ok(mut entries) = polyio::read_dir(&dir).await else {
            tracing::debug!(folder = %dir.display(), "could not list a mods folder");
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if MODS_SKIP
                .iter()
                .any(|skip| skip.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let path = entry.path();
            let Ok(metadata) = tokio::fs::metadata(&path).await else {
                continue;
            };
            if metadata.is_dir() {
                if depth < MOD_JAR_DEPTH {
                    pending.push((path, depth + 1));
                }
                continue;
            }
            let wanted = if depth == 0 {
                is_archive(ContentType::Mod, &name)
            } else {
                strip_disabled(&name).to_ascii_lowercase().ends_with(".jar")
            };
            if !metadata.is_file() || !wanted {
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            files.push(ModFile {
                enabled: strip_disabled(&name) == name,
                name: strip_disabled(&relative).to_string(),
                len: metadata.len(),
                modified: metadata.modified().ok(),
                path,
            });
        }
    }
    files
}

#[cfg(test)]
pub(super) async fn scan_mod_jars(game_dir: &Path) -> Vec<ModJar> {
    hash_mod_files(list_mod_files(game_dir).await).await
}

pub(super) fn mod_files_stamp(files: &[ModFile]) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut listed: Vec<(&str, bool, u64, Option<SystemTime>)> = files
        .iter()
        .map(|file| (file.name.as_str(), file.enabled, file.len, file.modified))
        .collect();
    listed.sort();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    listed.hash(&mut hasher);
    hasher.finish()
}

pub(super) async fn hash_mod_files(files: Vec<ModFile>) -> Vec<ModJar> {
    let mut seen = HashSet::new();
    let mut jars = Vec::new();
    for file in files {
        match hash_file(&file.path, true).await {
            Ok((hash, cf_fingerprint)) => {
                let hash = polyio::normalize_hash(&hash);
                if !seen.insert(hash.clone()) {
                    continue;
                }
                jars.push(ModJar {
                    path: file.path,
                    name: file.name,
                    enabled: file.enabled,
                    hash,
                    cf_fingerprint,
                });
            }
            Err(err) => {
                tracing::debug!(path = %file.path.display(), error = %err, "could not hash a mod");
            }
        }
    }
    jars
}

/// Gives every disabled file a copy under its real name for the store; one
/// that cannot be copied is moved to `unreadable` rather than imported under
/// the wrong name
async fn hash_file(
    path: &Path,
    fingerprint: bool,
) -> Result<(String, Option<u32>), polyio::IOError> {
    if !fingerprint {
        return Ok((polyio::sha1_file(path).await?, None));
    }
    let owned = path.to_path_buf();
    let hashed = tokio::task::spawn_blocking(move || {
        std::fs::read(owned).map(|bytes| {
            (
                polyio::sha1_bytes(&bytes),
                Some(curseforge_fingerprint(&bytes)),
            )
        })
    })
    .await
    .map_err(std::io::Error::other)??;
    Ok(hashed)
}

async fn stage_disabled(scanned: &mut ScannedContent, staging: &Path) {
    let mut kept = Vec::with_capacity(scanned.files.len());
    for mut file in std::mem::take(&mut scanned.files) {
        if file.enabled {
            kept.push(file);
            continue;
        }

        let file_name = file
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let real_name = strip_disabled(&file_name);
        // Per-hash folders keep two disabled copies of one name apart
        let staged = staging.join(&file.hash).join(real_name);
        match copy_file(&file.path, &staged).await {
            Ok(()) => {
                file.import_path = staged;
                kept.push(file);
            }
            Err(err) => {
                tracing::debug!(file = %file.path.display(), error = %err, "could not stage a disabled file");
                scanned
                    .unreadable
                    .push(format!("{}/{file_name}", file.content_type.folder_name()));
            }
        }
    }
    scanned.files = kept;
}

/// Case-insensitive like the scan that decided the file was disabled
fn strip_disabled(name: &str) -> &str {
    let cut = name.len().saturating_sub(DISABLED_SUFFIX.len());
    match name.get(cut..) {
        Some(tail) if tail.eq_ignore_ascii_case(DISABLED_SUFFIX) && cut > 0 => &name[..cut],
        _ => name,
    }
}

/// Copies `src` into `dst`, carrying on past anything it cannot read or
/// write and listing it (relative to `display_root`) in `skipped`
///
/// Links are followed, since a linked `saves` or `screenshots` folder holds
/// the user's real files; a folder already visited is not entered twice, so
/// a link pointing back up the tree cannot loop
async fn move_tree(source: &Path, dest: &Path, skipped: &mut Vec<String>) {
    let Ok(mut entries) = polyio::read_dir(source).await else {
        copy_tree(source, dest, source, COPY_EXCLUDE_TOP, skipped).await;
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if COPY_EXCLUDE_TOP.contains(&name_str.as_ref()) || is_launcher_private(&name_str) {
            continue;
        }
        let target = dest.join(&name);
        if !target.exists() && polyio::rename(entry.path(), &target).await.is_ok() {
            continue;
        }
        copy_tree_except(dest, &entry.path(), &target, source, &[], &[], skipped).await;
    }
}

async fn copy_tree(
    src: &Path,
    dst: &Path,
    display_root: &Path,
    exclude_top: &[&str],
    skipped: &mut Vec<String>,
) {
    copy_tree_except(dst, src, dst, display_root, exclude_top, &[], skipped).await;
}

pub(super) async fn resolved_output(path: &Path) -> std::io::Result<PathBuf> {
    // Resolve the existing prefix before creating anything. A redirected
    // source may already contain the proposed output folder.
    for ancestor in path.ancestors() {
        match tokio::fs::canonicalize(ancestor).await {
            Ok(real) => return Ok(real.join(path.strip_prefix(ancestor).unwrap())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::ErrorKind::NotFound.into())
}

/// [`copy_tree`] that also leaves out `skip_nested`, paths relative to
/// `display_root`
async fn copy_tree_except(
    game_dir: &Path,
    src: &Path,
    dst: &Path,
    display_root: &Path,
    exclude_top: &[&str],
    skip_nested: &[&str],
    skipped: &mut Vec<String>,
) {
    let shown = |path: &Path| {
        path.strip_prefix(display_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    };

    let Ok(output) = resolved_output(game_dir).await else {
        skipped.push(shown(src));
        return;
    };
    if !resolved_output(dst)
        .await
        .is_ok_and(|path| path.starts_with(&output))
    {
        skipped.push(shown(src));
        return;
    }

    match tokio::fs::metadata(src).await {
        Ok(metadata) if metadata.is_file() => {
            if let Err(err) = copy_file(src, dst).await {
                tracing::debug!(path = %src.display(), error = %err, "could not copy file");
                skipped.push(shown(src));
            }
            return;
        }
        Ok(_) => {}
        Err(err) => {
            tracing::debug!(path = %src.display(), error = %err, "could not read path to copy");
            skipped.push(shown(src));
            return;
        }
    }

    let mut visited = HashSet::new();
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf(), true)];
    while let Some((cur_src, cur_dst, top)) = stack.pop() {
        let (Ok(real), Ok(target)) = (
            tokio::fs::canonicalize(&cur_src).await,
            resolved_output(&cur_dst).await,
        ) else {
            skipped.push(shown(&cur_src));
            continue;
        };
        if target.starts_with(&real) || real.starts_with(&output) || !target.starts_with(&output) {
            skipped.push(shown(&cur_src));
            continue;
        }
        if !visited.insert(real) {
            continue;
        }

        let listed = async {
            polyio::create_dir_all(&cur_dst).await?;
            polyio::read_dir(&cur_src).await
        };
        let mut entries = match listed.await {
            Ok(entries) => entries,
            Err(err) => {
                tracing::debug!(path = %cur_src.display(), error = %err, "could not copy folder");
                skipped.push(shown(&cur_src));
                continue;
            }
        };

        loop {
            let entry = match entries.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(err) => {
                    tracing::debug!(path = %cur_src.display(), error = %err, "could not list folder");
                    skipped.push(shown(&cur_src));
                    break;
                }
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if top
                && (is_launcher_private(&name_str)
                    || exclude_top.iter().any(|e| name_matches(&name_str, e)))
            {
                continue;
            }
            if COPY_SKIP_FILES
                .iter()
                .any(|skip| skip.eq_ignore_ascii_case(&name_str))
            {
                continue;
            }

            let child_src = entry.path();
            let child_dst = cur_dst.join(&name);
            // Never combine the level or region files of two distinct worlds.
            if shown(&cur_src).eq_ignore_ascii_case("saves")
                && child_dst.try_exists().unwrap_or(true)
            {
                skipped.push(shown(&child_src));
                continue;
            }
            if !skip_nested.is_empty() {
                let relative = shown(&child_src);
                if skip_nested
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&relative))
                {
                    continue;
                }
            }
            match tokio::fs::metadata(&child_src).await {
                Ok(metadata) if metadata.is_dir() => stack.push((child_src, child_dst, false)),
                Ok(metadata) if metadata.is_file() => {
                    if let Err(err) = copy_file(&child_src, &child_dst).await {
                        tracing::debug!(path = %child_src.display(), error = %err, "could not copy file");
                        skipped.push(shown(&child_src));
                    }
                }
                // Sockets, pipes and the like have nothing to carry over
                Ok(_) => {}
                Err(err) => {
                    tracing::debug!(path = %child_src.display(), error = %err, "could not read path to copy");
                    skipped.push(shown(&child_src));
                }
            }
        }
    }
}

/// `pattern` is a name, `prefix*`, or `*suffix`, compared ignoring case
pub(super) fn name_matches(name: &str, pattern: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let pattern = pattern.to_ascii_lowercase();
    if let Some(prefix) = pattern.strip_suffix('*') {
        name.starts_with(prefix)
    } else if let Some(suffix) = pattern.strip_prefix('*') {
        name.ends_with(suffix)
    } else {
        name == pattern
    }
}

/// Whether `name` matches any of `patterns` (see [`name_matches`])
pub(super) fn is_left_out(name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| name_matches(name, pattern))
}

/// What never comes along from any game folder, whatever the player picks
pub(super) fn never_copied() -> Vec<&'static str> {
    let mut all: Vec<&'static str> = COPY_EXCLUDE_TOP.to_vec();
    all.extend(LAUNCHER_PRIVATE);
    all.extend(super::CLIENT_LEFTOVERS);
    all.extend(COPY_SKIP_FILES);
    all
}

fn is_launcher_private(name: &str) -> bool {
    LAUNCHER_PRIVATE
        .iter()
        .any(|pattern| name_matches(name, pattern))
}

/// Lays an instance's game down in `dest`: the folder it shares with other
/// profiles first, then its own files over it, then fallbacks for whatever
/// it still lacks. `plan` says which parts of it come along
async fn copy_game(
    instance: &ExternalInstance,
    dest: &Path,
    plan: &CopyPlan,
    move_files: bool,
    skipped: &mut Vec<String>,
) {
    let source = instance.game_dir.as_path();
    let mut own_exclude: Vec<String> = COPY_EXCLUDE_TOP.iter().map(|s| (*s).to_string()).collect();
    own_exclude.extend(instance.layout.exclude.iter().cloned());
    own_exclude.extend(plan.exclude.iter().map(|s| (*s).to_string()));
    // A content folder redirected inside the profile is read through the
    // store, never copied as it sits
    for (_, dir) in &instance.layout.content_dirs {
        if let Ok(relative) = dir.strip_prefix(source)
            && let Some(first) = relative.components().next()
        {
            own_exclude.push(first.as_os_str().to_string_lossy().into_owned());
        }
    }
    let own_exclude: Vec<&str> = own_exclude.iter().map(String::as_str).collect();
    let keep = plan.allow.as_deref();
    let everything = keep.is_none() && plan.exclude.is_empty() && plan.skip.is_empty();

    let mut roots: Vec<(&Path, Vec<&str>)> = Vec::new();
    if let Some(shared) = &instance.layout.shared_dir
        && shared.is_dir()
    {
        let mut exclude = own_exclude.clone();
        exclude.extend(SHARED_EXCLUDE);
        copy_filtered(shared, dest, &exclude, keep, &plan.skip, skipped).await;
        roots.push((shared.as_path(), exclude));
    }

    if source.is_dir() {
        if move_files && everything && instance.layout.is_plain() {
            move_tree(source, dest, skipped).await;
        } else {
            copy_filtered(source, dest, &own_exclude, keep, &plan.skip, skipped).await;
        }
        roots.push((source, own_exclude.clone()));
    }

    // Wanted paths inside folders that were not copied whole (map data
    // beside the mods, schematics inside the mod settings)
    for (root, exclude) in &roots {
        for nested in &plan.nested {
            let top = nested.split('/').next().unwrap_or(nested);
            let copied_whole = match keep {
                Some(keep) => keep.iter().any(|k| k.eq_ignore_ascii_case(top)),
                None => !exclude.iter().any(|e| name_matches(top, e)),
            };
            let from = root.join(nested);
            if !copied_whole && from.exists() {
                copy_tree_except(dest, &from, &dest.join(nested), root, &[], &[], skipped).await;
            }
        }
    }

    for (fallback, relative) in &instance.layout.fallback_files {
        let target = dest.join(relative);
        let wanted = match keep {
            Some(keep) => keep.iter().any(|k| name_matches(relative, k)),
            None => !plan.exclude.iter().any(|k| name_matches(relative, k)),
        };
        if wanted && !target.exists() && fallback.is_file() {
            copy_tree_except(dest, fallback, &target, fallback, &[], &[], skipped).await;
        }
    }
}

async fn copy_filtered(
    source: &Path,
    dest: &Path,
    exclude: &[&str],
    keep: Option<&[&str]>,
    skip_nested: &[&str],
    skipped: &mut Vec<String>,
) {
    let Some(keep) = keep else {
        copy_tree_except(dest, source, dest, source, exclude, skip_nested, skipped).await;
        return;
    };
    for name in keep {
        let from = source.join(name);
        if from.exists() {
            copy_tree_except(
                dest,
                &from,
                &dest.join(name),
                source,
                &[],
                skip_nested,
                skipped,
            )
            .await;
        }
    }
}

/// Pours a profile into an existing cluster (one of OneClient's own
/// versions): its worlds, options, servers and packs, none of its mods.
/// The cluster stays even if something fails, since it was never ours
async fn merge_into(
    state: &Arc<LauncherState>,
    instance: &ExternalInstance,
    cluster_id: i64,
    choices: &ImportChoices,
    progress: Option<&GroupedProgressSession>,
) -> LauncherResult<ExternalImportReport> {
    let content = state.services.content();
    let cluster = state.clusters.get(cluster_id).await?;
    let mut status = ImportStatus::new(progress);
    let mut report = ExternalImportReport {
        cluster_id,
        cluster_name: cluster.name.clone(),
        parts_skipped: instance.skipped_parts.clone(),
        ..ExternalImportReport::default()
    };

    status.stage(format!("Reading {}", instance.name));
    let staging = polyio::tempdir().await?;
    let packs: Vec<(ContentType, PathBuf)> = [ContentType::ResourcePack, ContentType::Shader]
        .into_iter()
        .map(|ty| (ty, instance.content_dir(ty)))
        .collect();
    let parts = choices.parts.for_destination(true);
    let mut scanned = scan_dirs(&packs).await;
    scanned.keep_parts(parts);
    scanned
        .files
        .retain(|file| !choices.skip.contains(&file.hash));
    stage_disabled(&mut scanned, staging.dir_path()).await;
    report.mods_left_out = list_mods_in(&instance.content_dir(ContentType::Mod))
        .await
        .len();

    let game_dir = cluster.game_dir()?;
    if state.games.dir_in_use_by(&game_dir, None).is_some() {
        return Err(oneclient_content::ContentError::InvalidData {
            reason: "Close Minecraft before importing into its game folder.".into(),
        }
        .into());
    }
    polyio::create_dir_all(&game_dir).await?;
    status.stage("Copying worlds and settings");
    copy_game(
        instance,
        &game_dir,
        &parts.copy_plan(),
        false,
        &mut report.files_skipped,
    )
    .await;
    report
        .files_skipped
        .extend(scanned.unreadable.iter().cloned());
    if parts.contains(Part::ClientSettings)
        && let Some(dir) = instance.layout.settings_dir.clone()
    {
        status.stage("Getting the HUD and mod settings ready for the game");
        let launcher = instance.launcher;
        // Read after options.txt is copied: Lunar's HUD is sized against
        // the GUI scale there
        let target = game_dir.clone();
        let version = cluster.mc_version.clone();
        let mut profiles = tokio::task::spawn_blocking(move || {
            super::client_settings::read_for_game(launcher, &dir, &target, &version)
        })
        .await
        .unwrap_or_default();
        if let Some(wanted) = &choices.settings_profiles {
            super::client_settings::keep_profiles(&mut profiles, wanted);
        }
        // The game's setup brings them in, where the player sees their HUD
        // arrive and can say no
        match super::client_settings::hand_over(launcher, &profiles, &game_dir, &cluster.mc_version)
            .await
        {
            Ok(handed) => report.settings = Some(handed),
            // The worlds and options are in; a handoff that could not be
            // written only means the in-game setup starts from defaults
            Err(err) => {
                report.files_skipped.push(format!(
                    "{}/{}.json",
                    super::client_settings::HANDOFF_DIR,
                    launcher.id()
                ));
                tracing::warn!(error = %err, "could not hand the client's settings to the game")
            }
        }
    }
    for (source, relative) in &scanned.loose {
        copy_tree_except(
            &game_dir,
            source,
            &game_dir.join(relative),
            &instance.game_dir,
            &[],
            &[],
            &mut report.files_skipped,
        )
        .await;
    }

    status.stage(match scanned.files.len() {
        0 => "Importing packs".to_string(),
        1 => "Importing 1 pack".to_string(),
        n => format!("Importing {n} packs"),
    });
    let result = import_content(&cluster, &scanned, &mut report, &content, true).await;
    status.finish();
    result?;

    tracing::info!(
        cluster_id,
        imported = report.content_imported,
        "poured a third-party profile into an existing cluster"
    );
    Ok(report)
}

async fn copy_file(src: &Path, dst: &Path) -> Result<(), polyio::IOError> {
    if let Some(parent) = dst.parent() {
        polyio::create_dir_all(parent).await?;
    }
    match tokio::fs::symlink_metadata(dst).await {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            polyio::copy(src, dst).await?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
        Ok(meta) if !meta.is_file() => {
            return Err(std::io::Error::other("Import target is not a regular file").into());
        }
        Ok(meta) => {
            if meta.len() == tokio::fs::metadata(src).await?.len()
                && polyio::sha1_file(src).await? == polyio::sha1_file(dst).await?
            {
                return Ok(());
            }
        }
    }

    // A profile can override a shared file. Keep both versions without
    // buffering large maps or replays, and never truncate a linked file.
    let id = uuid::Uuid::new_v4();
    let backup = dst.with_added_extension(format!("{id}.bak"));
    let incoming = dst.with_file_name(format!(".{id}.import"));
    let result = async {
        polyio::copy(src, &incoming).await?;
        polyio::copy(dst, backup).await?;
        polyio::rename(&incoming, dst).await
    }
    .await;
    if result.is_err() {
        let _ = polyio::remove_file(&incoming).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn conflicting_personal_files_keep_the_original_once_even_on_repeat_import() {
        let temp = polyio::tempdir().await.unwrap();
        let src = temp.dir_path().join("source");
        let dst = temp.dir_path().join("target");
        let files = [
            "screenshots/shot.png",
            "schematics/farm.litematic",
            "maps/server/region/data.bin",
            "optionsof.txt",
            "servers.dat_old",
            "options.txt",
            "servers.dat",
        ];
        for file in files {
            touch(src.join(file)).await;
            touch(dst.join(file)).await;
        }
        let mut skipped = Vec::new();
        for _ in 0..2 {
            copy_tree(&src, &dst, &src, &[], &mut skipped).await;
        }
        assert!(skipped.is_empty(), "{skipped:?}");
        for file in files {
            let target = dst.join(file);
            let name = target.file_name().unwrap().to_string_lossy();
            let backups: Vec<_> = std::fs::read_dir(target.parent().unwrap())
                .unwrap()
                .flatten()
                .filter(|entry| {
                    let entry = entry.file_name();
                    let entry = entry.to_string_lossy();
                    entry.starts_with(&format!("{name}.")) && entry.ends_with(".bak")
                })
                .collect();
            assert_eq!(backups.len(), 1, "{file}");
            assert_eq!(
                std::fs::read_to_string(backups[0].path()).unwrap(),
                target.to_string_lossy()
            );
            assert_eq!(
                std::fs::read_to_string(&target).unwrap(),
                src.join(file).to_string_lossy()
            );
        }
    }

    #[tokio::test]
    async fn existing_world_is_never_combined_with_incoming_world() {
        let temp = polyio::tempdir().await.unwrap();
        let src = temp.dir_path().join("source");
        let dst = temp.dir_path().join("target");
        touch(src.join("saves/World/level.dat")).await;
        touch(src.join("saves/World/region/new.mca")).await;
        touch(dst.join("saves/World/level.dat")).await;
        touch(src.join("options.txt")).await;
        touch(dst.join("options.txt")).await;
        let original = polyio::read(dst.join("saves/World/level.dat"))
            .await
            .unwrap();
        let mut skipped = Vec::new();
        copy_tree(&src, &dst, &src, &[], &mut skipped).await;
        assert_eq!(skipped, ["saves/World"]);
        assert_eq!(
            polyio::read(dst.join("saves/World/level.dat"))
                .await
                .unwrap(),
            original
        );
        assert!(!dst.join("saves/World/region/new.mca").exists());
        let backup = std::fs::read_dir(&dst)
            .unwrap()
            .flatten()
            .find(|e| e.path().extension().is_some_and(|ext| ext == "bak"))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(backup.path()).unwrap(),
            dst.join("options.txt").to_string_lossy()
        );
        assert_eq!(
            polyio::read(dst.join("options.txt")).await.unwrap(),
            polyio::read(src.join("options.txt")).await.unwrap()
        );
    }

    #[test]
    fn leaving_maps_behind_also_excludes_maps_in_mods() {
        let mut scan = ScannedContent::default();
        scan.loose
            .push(("source".into(), "mods/mamiyaotaru".into()));
        let mut parts = PartSet::all();
        parts.remove(Part::MapData);
        scan.keep_parts(parts);
        assert!(scan.loose.is_empty());
    }

    async fn touch(path: PathBuf) {
        polyio::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        polyio::write(&path, path.to_string_lossy().as_bytes())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn mods_screened_as_left_out_are_skipped_at_the_top_and_in_version_folders() {
        let tmp = polyio::tempdir().await.unwrap();
        let source = tmp.dir_path().join("source");
        let dest = tmp.dir_path().join("dest");
        let files = [
            "mods/1.20.1/bad.jar",
            "mods/1.20.1/good.jar",
            "mods/bad-top.jar",
            "mods/good-top.jar",
        ];
        for file in files {
            touch(source.join(file)).await;
            touch(dest.join(file)).await;
        }
        let skip: HashSet<String> = scan_mod_jars(&source)
            .await
            .into_iter()
            .filter(|jar| jar.path.to_string_lossy().contains("bad"))
            .map(|jar| jar.hash)
            .collect();
        assert_eq!(skip.len(), 2);

        let mut scanned = scan_content(&source).await;
        scanned.files.retain(|file| !skip.contains(&file.hash));
        let dropped = drop_skipped_nested_mods(&source.join("mods"), &dest, &skip).await;

        let kept: Vec<String> = scanned
            .files
            .iter()
            .map(|file| {
                file.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(kept, ["good-top.jar"]);
        assert_eq!(dropped, 1);
        assert!(!dest.join("mods/1.20.1/bad.jar").exists());
        assert!(dest.join("mods/1.20.1/good.jar").exists());
    }

    #[tokio::test]
    async fn mod_jars_are_found_in_version_folders_and_named_by_their_path() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        for file in [
            "mods/sodium.jar",
            "mods/legacy.zip",
            "mods/old.jar.disabled",
            "mods/1.20.1/nested.jar",
            "mods/1.20.1/bundle.zip",
            "mods/.index/sodium.jar",
            "mods/.connector/remapped.jar",
            "mods/a/b/c/d/deep.jar",
            "mods/a/b/c/d/e/too-deep.jar",
            "config/elsewhere.jar",
        ] {
            touch(root.join(file)).await;
        }

        let mut found: Vec<(String, bool)> = scan_mod_jars(root)
            .await
            .into_iter()
            .map(|jar| (jar.name, jar.enabled))
            .collect();
        found.sort();

        assert_eq!(
            found,
            [
                ("1.20.1/nested.jar".to_string(), true),
                ("a/b/c/d/deep.jar".to_string(), true),
                ("legacy.zip".to_string(), true),
                ("old.jar".to_string(), false),
                ("sodium.jar".to_string(), true),
            ]
        );
        assert!(scan_mod_jars(&root.join("missing")).await.is_empty());
    }

    #[tokio::test]
    async fn the_mods_stamp_changes_only_when_the_mods_do() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        touch(root.join("mods/a.jar")).await;
        touch(root.join("config/settings.json")).await;

        let first = mod_files_stamp(&list_mod_files(root).await);
        assert_eq!(mod_files_stamp(&list_mod_files(root).await), first);

        touch(root.join("config/other.json")).await;
        assert_eq!(mod_files_stamp(&list_mod_files(root).await), first);

        touch(root.join("mods/1.20.1/b.jar")).await;
        assert_ne!(mod_files_stamp(&list_mod_files(root).await), first);
    }

    #[tokio::test]
    async fn scan_splits_store_content_from_loose_files() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        for file in [
            "mods/sodium.jar",
            "mods/old.jar.disabled",
            "mods/.index/sodium.pw.toml",
            "mods/notes.txt",
            "resourcepacks/faithful.zip",
            "resourcepacks/Folder Pack/pack.mcmeta",
            "shaderpacks/bsl.zip",
            "shaderpacks/bsl.zip.txt",
            "options.txt",
        ] {
            touch(root.join(file)).await;
        }

        let scanned = scan_content(root).await;

        let mut stored: Vec<(String, bool)> = scanned
            .files
            .iter()
            .map(|f| {
                (
                    f.path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    f.enabled,
                )
            })
            .collect();
        stored.sort();
        assert_eq!(
            stored,
            vec![
                ("mods/old.jar.disabled".to_string(), false),
                ("mods/sodium.jar".to_string(), true),
                ("resourcepacks/faithful.zip".to_string(), true),
                ("shaderpacks/bsl.zip".to_string(), true),
            ]
        );

        let mut loose: Vec<String> = scanned
            .loose
            .iter()
            .map(|(_, p)| p.to_string_lossy().replace('\\', "/"))
            .collect();
        loose.sort();
        assert_eq!(
            loose,
            vec![
                "mods/notes.txt".to_string(),
                "resourcepacks/Folder Pack".to_string(),
                "shaderpacks/bsl.zip.txt".to_string(),
            ]
        );
    }

    fn layered_instance(root: &Path) -> ExternalInstance {
        ExternalInstance {
            launcher: super::super::ExternalLauncher::Lunar,
            id: "p".into(),
            name: "Profile".into(),
            game_dir: root.join("profile"),
            mc_version: "1.21.11".into(),
            loader: oneclient_common::domain::GameLoader::Fabric,
            loader_version: None,
            icon: None,
            notes: None,
            groups: Vec::new(),
            played_secs: 0,
            settings: ExternalSettings::default(),
            linked_pack: None,
            unsupported_loader: None,
            skipped_parts: Vec::new(),
            layout: super::super::GameLayout {
                content_dirs: vec![
                    (ContentType::Mod, root.join("profile/mods/fabric-1.21.11")),
                    (ContentType::Shader, root.join("profile/shaders")),
                ],
                shared_dir: Some(root.join("shared")),
                exclude: vec!["logs".into(), "*.mrpack".into()],
                fallback_files: vec![(root.join("shared/feather/opts.txt"), "options.txt".into())],
                settings_dir: None,
            },
            hints: super::super::ImportHints::default(),
        }
    }

    #[tokio::test]
    async fn layered_profiles_lay_their_own_files_over_the_shared_folder() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        for file in [
            "shared/saves/World/level.dat",
            "shared/servers.dat",
            "shared/config/shared.json",
            "shared/mods/vanilla-launcher-mod.jar",
            "shared/launcher_accounts.json",
            "shared/launcher_msa_credentials.bin",
            "shared/feather/opts.txt",
            "shared/shaders/wrong.zip",
            "profile/servers.dat",
            "profile/logs/latest.log",
            "profile/pack.mrpack",
            "profile/mods/fabric-1.21.11/sodium.jar",
            "profile/mods/fabric-1.21.11/dependencies/lib.jar",
            "profile/shaders/bsl.zip",
            "profile/accounts.json",
        ] {
            touch(root.join(file)).await;
        }
        let instance = layered_instance(root);
        let dest = root.join("dest");

        let scanned = scan_instance(&instance).await;
        let found: Vec<(ContentType, String)> = scanned
            .files
            .iter()
            .map(|f| {
                (
                    f.content_type,
                    f.path.file_name().unwrap().to_string_lossy().into_owned(),
                )
            })
            .collect();
        assert!(found.contains(&(ContentType::Mod, "sodium.jar".into())));
        assert!(found.contains(&(ContentType::Shader, "bsl.zip".into())));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(scanned.loose.is_empty(), "{:?}", scanned.loose);

        let mut skipped = Vec::new();
        copy_game(
            &instance,
            &dest,
            &PartSet::all().copy_plan(),
            true,
            &mut skipped,
        )
        .await;
        assert!(skipped.is_empty(), "{skipped:?}");

        assert!(dest.join("saves/World/level.dat").is_file());
        assert!(dest.join("config/shared.json").is_file());
        assert!(dest.join("options.txt").is_file());
        let servers = polyio::read_to_string(dest.join("servers.dat"))
            .await
            .unwrap();
        assert!(servers.contains("profile"), "the profile's own file wins");
        for left_out in [
            "mods",
            "shaders",
            "logs",
            "pack.mrpack",
            "launcher_accounts.json",
            "launcher_msa_credentials.bin",
            "accounts.json",
            "feather",
        ] {
            assert!(
                !dest.join(left_out).exists(),
                "{left_out} should stay behind"
            );
        }
        assert!(
            root.join("profile/servers.dat").is_file(),
            "a layered profile is copied, never moved"
        );
    }

    fn main_plan(parts: PartSet) -> CopyPlan {
        parts.for_destination(true).copy_plan()
    }

    #[tokio::test]
    async fn merging_keeps_only_the_players_game() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        for file in [
            "shared/saves/World/level.dat",
            "shared/config/other-client.json",
            "shared/screenshots/a.png",
            "profile/options.txt",
            "profile/config/mod.json",
            "profile/config/worldedit/schematics/house.schem",
            "profile/xaero/world-map/Multiplayer_hypixel/region.zip",
            "profile/journeymap/data/sp/World/waypoints.json",
            "profile/replay_recordings/a.mcpr",
            "profile/schematics/base.litematic",
            "profile/mods/mamiyaotaru/voxelmap/hypixel.points",
            "profile/mods/fabric-1.21.11/sodium.jar",
            "profile/unknown-mod-folder/data.bin",
        ] {
            touch(root.join(file)).await;
        }
        let instance = layered_instance(root);
        let dest = root.join("dest");

        let mut skipped = Vec::new();
        copy_game(
            &instance,
            &dest,
            &main_plan(PartSet::all()),
            false,
            &mut skipped,
        )
        .await;

        assert!(dest.join("saves/World/level.dat").is_file());
        assert!(dest.join("screenshots/a.png").is_file());
        assert!(dest.join("options.txt").is_file());
        // Map data, replays and builds come into OneClient's versions too
        assert!(
            dest.join("xaero/world-map/Multiplayer_hypixel/region.zip")
                .is_file()
        );
        assert!(
            dest.join("journeymap/data/sp/World/waypoints.json")
                .is_file()
        );
        assert!(dest.join("replay_recordings/a.mcpr").is_file());
        assert!(dest.join("schematics/base.litematic").is_file());
        assert!(
            dest.join("config/worldedit/schematics/house.schem")
                .is_file()
        );
        assert!(
            dest.join("mods/mamiyaotaru/voxelmap/hypixel.points")
                .is_file()
        );
        // Never the other client's mods, their settings or unknown files
        assert!(!dest.join("config/mod.json").exists());
        assert!(!dest.join("config/other-client.json").exists());
        assert!(!dest.join("mods/fabric-1.21.11").exists());
        assert!(!dest.join("unknown-mod-folder").exists());
    }

    #[tokio::test]
    async fn parts_left_out_stay_behind() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        for file in [
            "shared/saves/World/level.dat",
            "shared/screenshots/a.png",
            "shared/servers.dat",
            "profile/options.txt",
            "profile/config/mod.json",
            "profile/config/worldedit/schematics/house.schem",
            "profile/flashback/replays/a.zip",
            "profile/flashback/config.json",
        ] {
            touch(root.join(file)).await;
        }
        let instance = layered_instance(root);
        let mut parts = PartSet::all();
        parts.remove(Part::Worlds);
        parts.remove(Part::Screenshots);

        let merged = root.join("merged");
        let mut skipped = Vec::new();
        copy_game(&instance, &merged, &main_plan(parts), false, &mut skipped).await;
        assert!(!merged.join("saves").exists());
        assert!(!merged.join("screenshots").exists());
        assert!(merged.join("servers.dat").is_file());
        assert!(merged.join("options.txt").is_file());

        let own = root.join("own");
        let mut settings_out = PartSet::all();
        settings_out.remove(Part::Settings);
        settings_out.remove(Part::Servers);
        settings_out.remove(Part::Schematics);
        settings_out.remove(Part::Replays);
        copy_game(
            &instance,
            &own,
            &settings_out.for_destination(false).copy_plan(),
            false,
            &mut skipped,
        )
        .await;
        assert!(own.join("saves/World/level.dat").is_file());
        assert!(!own.join("options.txt").exists());
        assert!(!own.join("servers.dat").exists());
        assert!(own.join("config/mod.json").is_file());
        assert!(
            !own.join("config/worldedit/schematics").exists(),
            "a build left out stays behind even inside the mod settings"
        );
        assert!(own.join("flashback/config.json").is_file());
        assert!(!own.join("flashback/replays").exists());

        // Without "Other files", only what a part names comes along
        let tidy = root.join("tidy");
        let mut known_only = PartSet::all();
        known_only.remove(Part::Other);
        known_only.remove(Part::ModSettings);
        copy_game(
            &instance,
            &tidy,
            &known_only.for_destination(false).copy_plan(),
            false,
            &mut skipped,
        )
        .await;
        assert!(tidy.join("options.txt").is_file());
        assert!(tidy.join("flashback/replays/a.zip").is_file());
        assert!(!tidy.join("flashback/config.json").exists());
        assert!(!tidy.join("config/mod.json").exists());
        assert!(
            tidy.join("config/worldedit/schematics/house.schem")
                .is_file()
        );
    }

    #[test]
    fn content_follows_the_parts_chosen() {
        let mut parts = PartSet::all();
        parts.remove(Part::Mods);
        parts.remove(Part::ResourcePacks);
        parts.remove(Part::Shaders);
        assert!(!parts.wants(ContentType::Mod));
        assert!(!parts.wants(ContentType::ResourcePack));
        assert!(!parts.wants(ContentType::Shader));
        assert!(parts.wants(ContentType::DataPack));
        let everything = PartSet::all().copy_plan();
        assert!(everything.exclude.is_empty() && everything.skip.is_empty());
    }

    #[tokio::test]
    async fn other_launchers_sign_ins_never_come_along() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();
        let game = root.join("game");
        for file in [
            "options.txt",
            "saves/World/level.dat",
            "TlauncherProfiles.json",
            "tlauncher_profiles.json",
            "account.txt",
            "accounts.dat",
            "launcher_profile.dat",
            ".auth_cache.json",
            "launcher-tokens.json",
            "hmcl.json",
            "labymod-neo/tokens.json",
            "BLClient-Mod-Profiles/a.json",
        ] {
            touch(game.join(file)).await;
        }
        let mut instance = ExternalInstance::blank(
            super::super::ExternalLauncher::TLauncher,
            "v",
            "v",
            game,
            "1.21.4",
        );
        instance.layout.exclude = vec!["labymod-neo".into(), "BLClient-*".into()];
        let dest = root.join("dest");

        let mut skipped = Vec::new();
        copy_game(
            &instance,
            &dest,
            &PartSet::all().copy_plan(),
            false,
            &mut skipped,
        )
        .await;

        let mut copied: Vec<String> = std::fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        copied.sort();
        assert_eq!(copied, ["options.txt", "saves"]);
    }

    #[tokio::test]
    async fn copy_tree_skips_excluded_and_lock_files() {
        let src = polyio::tempdir().await.unwrap();
        let dst = polyio::tempdir().await.unwrap();
        let (src, dst) = (src.dir_path(), dst.dir_path());
        for file in [
            "options.txt",
            "saves/World/level.dat",
            "saves/World/session.lock",
            "logs/latest.log",
        ] {
            touch(src.join(file)).await;
        }

        let mut skipped = Vec::new();
        copy_tree(src, dst, src, &["logs"], &mut skipped).await;

        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(dst.join("options.txt").is_file());
        assert!(dst.join("saves/World/level.dat").is_file());
        assert!(!dst.join("saves/World/session.lock").exists());
        assert!(!dst.join("logs").exists());
    }

    #[tokio::test]
    async fn moving_into_an_existing_folder_keeps_its_nested_folders() {
        let src = polyio::tempdir().await.unwrap();
        let dst = polyio::tempdir().await.unwrap();
        let (src, dst) = (src.dir_path(), dst.dir_path());
        touch(src.join("kubejs/assets/pack/texture.png")).await;
        touch(src.join("logs/latest.log")).await;
        touch(dst.join("kubejs/startup_scripts/main.js")).await;

        let mut skipped = Vec::new();
        move_tree(src, dst, &mut skipped).await;

        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(dst.join("kubejs/assets/pack/texture.png").is_file());
        assert!(dst.join("kubejs/startup_scripts/main.js").is_file());
        assert!(!dst.join("logs").exists());
    }

    #[tokio::test]
    async fn copy_tree_reports_a_missing_source() {
        let src = polyio::tempdir().await.unwrap();
        let dst = polyio::tempdir().await.unwrap();
        let mut skipped = Vec::new();
        copy_tree(
            &src.dir_path().join("resourcepacks/Gone"),
            &dst.dir_path().join("resourcepacks/Gone"),
            src.dir_path(),
            &[],
            &mut skipped,
        )
        .await;
        assert_eq!(skipped, vec!["resourcepacks/Gone".to_string()]);
    }

    #[tokio::test]
    async fn filtered_and_single_file_copies_stay_inside_the_game_folder() {
        let temp = polyio::tempdir().await.unwrap();
        let src = temp.dir_path().join("source");
        let dst = temp.dir_path().join("target");
        let outside = temp.dir_path().join("other");
        touch(src.join("screenshots/shot.png")).await;
        touch(outside.join("shot.png")).await;
        polyio::create_dir_all(&dst).await.unwrap();
        polyio::symlink_dir(&outside, dst.join("screenshots"))
            .await
            .unwrap();
        let mut skipped = Vec::new();
        copy_filtered(
            &src,
            &dst,
            &[],
            Some(&["screenshots", "screenshots/shot.png"]),
            &[],
            &mut skipped,
        )
        .await;
        assert_eq!(skipped, ["screenshots", "screenshots/shot.png"]);
        assert_eq!(
            polyio::read_to_string(outside.join("shot.png"))
                .await
                .unwrap(),
            outside.join("shot.png").to_string_lossy()
        );
        assert_eq!(std::fs::read_dir(outside).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn redirected_source_never_copies_the_destination_into_itself() {
        let temp = polyio::tempdir().await.unwrap();
        let src = temp.dir_path().join("source");
        let dst = temp.dir_path().join("target");
        let shared = temp.dir_path().join("shared");
        touch(src.join("options.txt")).await;
        touch(dst.join("original.txt")).await;
        touch(shared.join("Farm/level.dat")).await;
        polyio::symlink_dir(&dst, src.join("screenshots"))
            .await
            .unwrap();
        polyio::symlink_dir(&shared, src.join("saves"))
            .await
            .unwrap();
        let mut skipped = Vec::new();
        copy_tree(&src, &dst, &src, &[], &mut skipped).await;
        assert_eq!(skipped, ["screenshots"]);
        assert!(!dst.join("screenshots").exists());
        assert!(dst.join("saves/Farm/level.dat").is_file());
        assert!(dst.join("options.txt").is_file());
        skipped.clear();
        copy_tree(&src, &src.join("nested/new"), &src, &[], &mut skipped).await;
        assert!(!src.join("nested").exists());
        assert_eq!(skipped.len(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_tree_follows_links_without_looping() {
        let shared = polyio::tempdir().await.unwrap();
        let src = polyio::tempdir().await.unwrap();
        let dst = polyio::tempdir().await.unwrap();
        touch(shared.dir_path().join("World/level.dat")).await;
        std::os::unix::fs::symlink(shared.dir_path(), src.dir_path().join("saves")).unwrap();
        // Points back at the instance itself
        std::os::unix::fs::symlink(src.dir_path(), src.dir_path().join("loop")).unwrap();

        let mut skipped = Vec::new();
        copy_tree(
            src.dir_path(),
            dst.dir_path(),
            src.dir_path(),
            &[],
            &mut skipped,
        )
        .await;

        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(dst.dir_path().join("saves/World/level.dat").is_file());
    }

    #[tokio::test]
    async fn disabled_files_reach_the_store_under_their_real_name() {
        let src = polyio::tempdir().await.unwrap();
        let staging = polyio::tempdir().await.unwrap();
        touch(src.dir_path().join("mods/old.jar.DISABLED")).await;
        touch(src.dir_path().join("mods/live.jar")).await;

        let mut scanned = scan_content(src.dir_path()).await;
        stage_disabled(&mut scanned, staging.dir_path()).await;

        assert!(scanned.unreadable.is_empty());
        for file in &scanned.files {
            let name = file.import_path.file_name().unwrap().to_string_lossy();
            assert!(!name.to_ascii_lowercase().ends_with(".disabled"), "{name}");
            assert!(file.import_path.is_file());
        }
        let disabled = scanned.files.iter().find(|f| !f.enabled).unwrap();
        assert!(disabled.import_path.ends_with("old.jar"));
    }

    #[test]
    fn only_what_could_not_be_read_stays_in_doubt() {
        let scanned = ScannedContent {
            unreadable: vec!["mods/Broken.jar.disabled".into(), "shaderpacks".into()],
            ..ScannedContent::default()
        };

        assert!(scanned.might_hold(ContentType::Mod, "broken.jar"));
        assert!(scanned.might_hold(ContentType::Shader, "anything.zip"));
        assert!(!scanned.might_hold(ContentType::Mod, "deleted.jar"));
        assert!(!scanned.might_hold(ContentType::ResourcePack, "broken.jar"));
    }

    #[test]
    fn strip_disabled_only_strips_the_suffix() {
        assert_eq!(strip_disabled("a.jar.disabled"), "a.jar");
        assert_eq!(strip_disabled("a.jar.Disabled"), "a.jar");
        assert_eq!(strip_disabled("a.jar"), "a.jar");
        assert_eq!(strip_disabled(".disabled"), ".disabled");
    }

    #[test]
    fn only_a_newer_recorded_java_is_pinned() {
        assert_eq!(java_plan(Some(21), Some(17), true, false), JavaPlan::Pin(21));
        assert_eq!(java_plan(Some(17), Some(17), true, false), JavaPlan::Default);
        assert_eq!(java_plan(Some(8), Some(17), true, false), JavaPlan::Default);
        assert_eq!(java_plan(None, Some(17), true, false), JavaPlan::Default);
        assert_eq!(java_plan(Some(21), None, true, false), JavaPlan::Default);
        // Nothing to protect: a Forge 1.16.5 instance stays on Java 8
        assert_eq!(java_plan(Some(21), Some(8), false, false), JavaPlan::Default);
    }

    #[test]
    fn improve_drops_the_arguments_a_pin_would_have_kept() {
        assert_eq!(java_plan(Some(17), Some(8), true, true), JavaPlan::DropArgs(17));
        assert_eq!(java_plan(Some(17), Some(17), true, true), JavaPlan::Default);
        assert_eq!(java_plan(Some(17), Some(8), false, true), JavaPlan::Default);
    }

    #[test]
    fn a_pinned_runtime_lands_in_the_profile() {
        let update = profile_update(&ExternalSettings::default(), Some("/jdk21/bin/java".into()));
        assert_eq!(update.java_path, Patch::Set("/jdk21/bin/java".to_string()));
        assert!(
            profile_update(&ExternalSettings::default(), None)
                .java_path
                .is_unchanged()
        );
    }

    #[test]
    fn env_values_with_spaces_are_dropped() {
        let settings = ExternalSettings {
            env: vec![
                ("GOOD".into(), "1".into()),
                ("BAD".into(), "two words".into()),
            ],
            mem_max: Some(4096),
            ..Default::default()
        };
        let update = profile_update(&settings, None);
        assert_eq!(update.launch_env, Patch::Set("GOOD=1".to_string()));
        assert_eq!(update.mem_max, Patch::Set(4096));
        assert!(update.launch_args.is_unchanged());
    }

    #[test]
    fn overlong_groups_are_not_tags() {
        let tags = valid_tags(&[
            "Modded".into(),
            "  ".into(),
            "A group name far too long to be a tag".into(),
        ]);
        assert_eq!(tags, vec!["Modded".to_string()]);
    }
}
