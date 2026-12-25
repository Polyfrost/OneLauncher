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
use crate::game::SyncBlock;
use crate::state::LauncherState;

use super::parts::{CopyPlan, WORLD_TERRAIN, is_world_terrain};
use super::{ExternalInstance, ExternalLauncher, ExternalSettings, LinkedPack, Part, PartSet};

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
    /// What comes along; narrowed to what fits the destination on import
    pub parts: PartSet,
    /// Things in [`Part::Other`] that stay behind, named as the survey names
    /// them
    pub leave_out: Vec<String>,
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
    /// Disabled files that could not be staged: they stay behind, but a
    /// linked pack's own copy is still switched off
    unstaged: Vec<LocalContent>,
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

    /// Whether a pack file the player has to download by hand is one they
    /// still had and did not leave out
    fn still_wants(&self, file: &BlockedFile, skip: &HashSet<String>, not_installed: bool) -> bool {
        let hash = polyio::normalize_hash(&file.sha1);
        !skip.contains(&hash)
            && (not_installed
                || hash.is_empty()
                || self.present.is_empty()
                || self.present.contains(&hash)
                || self.might_hold(file.content_type, &file.file_name))
    }
}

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

/// Whether the folders this import reads are no longer there, as on a drive
/// that was unplugged. An instance that was never played may lack its game
/// folder, but not the folder around it
fn source_gone(instance: &ExternalInstance, choices: &ImportChoices) -> bool {
    let parts = choices
        .parts
        .for_destination(choices.into_cluster.is_some());
    // A folder of mods of its own can be on another drive altogether, set in
    // the launcher or as a link
    let mut content = [
        ContentType::Mod,
        ContentType::ResourcePack,
        ContentType::Shader,
    ]
    .into_iter()
    .filter(|kind| parts.wants(*kind))
    .map(|kind| instance.content_dir(kind));
    if content.any(|dir| super::drive_gone(&dir) || super::broken_link(&dir)) {
        return true;
    }
    if instance.hints.not_installed {
        return false;
    }
    let unplugged = |dir: &Path| {
        super::drive_gone(dir)
            || super::broken_link(dir)
            || (!dir.exists() && !dir.parent().is_some_and(Path::exists))
    };
    let game = instance.game_dir.as_path();
    match instance.layout.shared_dir.as_deref() {
        Some(shared) => {
            (parts.iter().any(Part::needs_shared) && unplugged(shared)) || unplugged(game)
        }
        None => unplugged(game) || (instance.hints.last_played.is_some() && !game.exists()),
    }
}

/// Merge into the selected OneClient version or create an isolated instance.
/// Only temporary archive extractions may be moved instead of copied.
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
    if source_gone(instance, choices) {
        return Err(oneclient_content::ContentError::InvalidData {
            reason: format!(
                "{}'s folder can't be found. If it's on another drive, connect it and try again.",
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

    let mut scanned = scan_instance(instance, choices.parts).await;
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
        // One that was never downloaded has nothing else to bring
        instance.hints.not_installed
            || [Part::Mods, Part::ResourcePacks, Part::Shaders]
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
    if prepared.is_none() && instance.hints.not_installed {
        return Err(oneclient_content::ContentError::InvalidData {
            reason: format!(
                "{} was never downloaded, and its modpack couldn't be fetched now. Check your connection and try again.",
                instance.name
            ),
        }
        .into());
    }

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
        // What a pack that was never downloaded lacks, nobody removed
        if !instance.hints.not_installed {
            drop_pack_files_removed_locally(cluster.id, scanned, &content).await?;
        }
        drop_skipped_pack_files(cluster.id, &choices.skip, &content).await?;
        report
            .blocked
            .retain(|file| scanned.still_wants(file, &choices.skip, instance.hints.not_installed));
    }

    report
        .files_skipped
        .extend(scanned.unreadable.iter().cloned());

    let game_dir = cluster.game_dir()?;
    polyio::create_dir_all(&game_dir).await?;
    status.stage("Copying worlds and settings");
    let plan = CopyPlan {
        leave_out: choices.leave_out.clone(),
        ..choices.parts.for_destination(false).copy_plan()
    };
    copy_game(
        instance,
        &game_dir,
        &plan,
        choices.move_files,
        &mut report.files_skipped,
    )
    .await;
    keep_copied_options(&game_dir, choices.parts).await;
    if !choices.move_files && source_gone(instance, choices) {
        report
            .files_skipped
            .push(instance.game_dir.display().to_string());
    }
    copy_loose(
        scanned,
        &game_dir,
        &instance.game_dir,
        &choices.skip,
        &mut report,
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
    if choices.parts.is_empty() {
        // Nothing comes along, so neither do commands that may point at files left behind
        settings.drop_commands();
    }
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
    let before = PackageStore::list_linked_artifacts(cluster.id, content).await?;
    let linked: HashSet<String> = before
        .iter()
        .map(|artifact| artifact.hash.clone())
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
            // The options that come along may have a pack picked, and an
            // optional mod of a linked modpack arrives switched off
            let off = before
                .iter()
                .any(|have| have.hash == file.hash && !have.enabled);
            if (merging || file.content_type == ContentType::Mod)
                && file.enabled
                && off
                && let Err(err) =
                    set_artifact_enabled_to(cluster.id, &file.hash, true, content).await
            {
                tracing::debug!(file = %file.path.display(), error = %err, "could not switch on the pack already there");
            }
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

    // Two packs of one name would take turns in the game folder: the one that
    // just came in is used, the other stays in the list, switched off
    let in_use: HashSet<&str> = before
        .iter()
        .filter(|old| old.enabled)
        .map(|old| old.hash.as_str())
        .collect();
    for old in before.iter().filter(|old| merging && old.enabled) {
        let replaced = scanned.files.iter().any(|file| {
            file.enabled
                && file.content_type == old.content_type
                && file.hash != old.hash
                && !in_use.contains(file.hash.as_str())
                && file.import_path.file_name().is_some_and(|name| {
                    name.to_string_lossy()
                        .eq_ignore_ascii_case(&old.cluster_file_name)
                        && !report
                            .content_failed
                            .iter()
                            .any(|failed| *failed == name.to_string_lossy())
                })
        });
        if replaced
            && let Err(err) = set_artifact_enabled_to(cluster.id, &old.hash, false, content).await
        {
            tracing::debug!(file = %old.cluster_file_name, error = %err, "could not switch off the pack it replaces");
        }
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
        .chain(&scanned.unstaged)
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
async fn scan_instance(instance: &ExternalInstance, parts: PartSet) -> ScannedContent {
    // Hashing packs that stay behind could take minutes
    let dirs: Vec<(ContentType, PathBuf)> = CONTENT_FOLDERS
        .iter()
        .filter(|ty| **ty == ContentType::DataPack || parts.wants(**ty))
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
    list_mods_checked(root).await.0
}

impl ModFile {
    pub(super) fn active_for(&self, instance: &ExternalInstance) -> bool {
        use oneclient_common::domain::GameLoader;
        if matches!(instance.loader, GameLoader::Fabric | GameLoader::Ornithe)
            && (self.name.starts_with('.') || !self.name.ends_with(".jar"))
        {
            return false;
        }
        self.enabled
            && match self.name.split_once('/') {
                None => true,
                Some((dir, name)) => {
                    instance.loader == GameLoader::Forge
                        && dir == instance.mc_version
                        && !name.contains('/')
                }
            }
    }
}

pub(super) async fn list_mods_checked(root: &Path) -> (Vec<ModFile>, bool) {
    let mut complete = true;
    let root = root.to_path_buf();
    let mut pending = vec![(root.clone(), 0usize)];
    let mut files = Vec::new();

    while let Some((dir, depth)) = pending.pop() {
        let Ok(mut entries) = polyio::read_dir(&dir).await else {
            complete &= matches!(dir.try_exists(), Ok(false));
            tracing::debug!(folder = %dir.display(), "could not list a mods folder");
            continue;
        };
        loop {
            let entry = match entries.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(_) => {
                    complete = false;
                    break;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if MODS_SKIP
                .iter()
                .any(|skip| skip.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let path = entry.path();
            let Ok(metadata) = tokio::fs::metadata(&path).await else {
                complete = false;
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
    (files, complete)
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
    hash_mod_files_checked(files).await.0
}

pub(super) async fn hash_mod_files_checked(files: Vec<ModFile>) -> (Vec<ModJar>, bool) {
    let mut complete = true;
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
                complete = false;
                tracing::debug!(path = %file.path.display(), error = %err, "could not hash a mod");
            }
        }
    }
    (jars, complete)
}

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

/// Gives every disabled file a copy under its real name for the store; one
/// that cannot be copied is moved to `unreadable` rather than imported under
/// the wrong name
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
                scanned.unstaged.push(file);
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

async fn move_tree(source: &Path, dest: &Path, skipped: &mut Vec<String>) {
    let Ok(mut entries) = polyio::read_dir(source).await else {
        copy_tree(source, dest, source, &never_copied(), skipped).await;
        return;
    };
    let left_out = never_copied();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if left_out
            .iter()
            .any(|pattern| name_matches(&name_str, pattern))
        {
            continue;
        }
        let target = dest.join(&name);
        // Walk the handoff parent so a pending import cannot ride along
        // inside a wholesale directory rename.
        if !is_handoff_parent(&name_str)
            && !target.exists()
            && polyio::rename(entry.path(), &target).await.is_ok()
        {
            continue;
        }
        copy_tree_except(
            dest,
            &entry.path(),
            &target,
            source,
            &mut CopyFilter::default(),
            skipped,
        )
        .await;
    }
}

/// Copies `src` into `dst`, carrying on past anything it cannot read or
/// write and listing it (relative to `display_root`) in `skipped`
///
/// Links are followed, since a linked `saves` or `screenshots` folder holds
/// the user's real files; a folder already visited is not entered twice, so
/// a link pointing back up the tree cannot loop
async fn copy_tree(
    src: &Path,
    dst: &Path,
    display_root: &Path,
    exclude_top: &[&str],
    skipped: &mut Vec<String>,
) {
    copy_tree_except(
        dst,
        src,
        dst,
        display_root,
        &mut CopyFilter::paths(exclude_top, &[]),
        skipped,
    )
    .await;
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

#[derive(Default)]
struct CopyFilter<'a> {
    exclude_top: &'a [&'a str],
    skip_nested: &'a [&'a str],
    mod_hashes: Option<&'a HashSet<String>>,
    omitted: usize,
}

impl<'a> CopyFilter<'a> {
    fn paths(exclude_top: &'a [&'a str], skip_nested: &'a [&'a str]) -> Self {
        Self {
            exclude_top,
            skip_nested,
            ..Self::default()
        }
    }

    // Check before touching the destination. It may already contain a pack
    // file with the same name, even if copying this entry would fail.
    async fn omit_mod(&mut self, path: &Path) -> Result<bool, polyio::IOError> {
        let Some(hashes) = self.mod_hashes else {
            return Ok(false);
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !strip_disabled(&name).to_ascii_lowercase().ends_with(".jar") {
            return Ok(false);
        }
        let hash = polyio::sha1_file(path).await?;
        if hashes.contains(&polyio::normalize_hash(&hash)) {
            self.omitted += 1;
            return Ok(true);
        }
        Ok(false)
    }
}

async fn copy_loose(
    scanned: &ScannedContent,
    game_dir: &Path,
    source: &Path,
    skip: &HashSet<String>,
    report: &mut ExternalImportReport,
) {
    for (from, relative) in &scanned.loose {
        let mut filter = CopyFilter::default();
        if !skip.is_empty() && relative.starts_with(ContentType::Mod.folder_name()) {
            filter.mod_hashes = Some(skip);
        }
        copy_tree_except(
            game_dir,
            from,
            &game_dir.join(relative),
            source,
            &mut filter,
            &mut report.files_skipped,
        )
        .await;
        report.mods_left_out += filter.omitted;
    }
}

async fn copy_tree_except(
    game_dir: &Path,
    src: &Path,
    dst: &Path,
    display_root: &Path,
    filter: &mut CopyFilter<'_>,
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
    let mut worlds = Vec::new();
    // Folders in `saves` this import fills, some not made yet
    let mut taken = HashSet::new();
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
                && filter
                    .exclude_top
                    .iter()
                    .any(|e| name_matches(&name_str, e))
            {
                continue;
            }
            if COPY_SKIP_FILES
                .iter()
                .any(|skip| skip.eq_ignore_ascii_case(&name_str))
            {
                continue;
            }

            if cur_dst
                .strip_prefix(game_dir)
                .is_ok_and(|parent| is_handoff(parent, &name_str))
            {
                continue;
            }
            let child_src = entry.path();
            let mut child_dst = cur_dst.join(&name);
            let in_saves = shown(&cur_src).eq_ignore_ascii_case("saves");
            // The game is still writing it, so a copy would be half old, half new
            if in_saves && world_is_open(&child_src) {
                skipped.push(format!("{} (open in Minecraft)", shown(&child_src)));
                continue;
            }
            if in_saves {
                worlds.push((child_src.clone(), last_played(&child_src)));
            }
            // Never combine the level or region files of two distinct worlds.
            if in_saves
                && (taken.contains(&name_str.to_lowercase())
                    || child_dst.try_exists().unwrap_or(true))
            {
                let Some(free) = world_target(&child_src, &cur_dst, &name_str, &taken).await else {
                    skipped.push(shown(&child_src));
                    continue;
                };
                child_dst = free;
            }
            if in_saves && let Some(name) = child_dst.file_name() {
                taken.insert(name.to_string_lossy().to_lowercase());
            }
            if !filter.skip_nested.is_empty() {
                let relative = shown(&child_src);
                if filter
                    .skip_nested
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&relative))
                    || (filter.skip_nested.contains(&WORLD_TERRAIN) && is_world_terrain(&relative))
                {
                    continue;
                }
            }
            match tokio::fs::metadata(&child_src).await {
                Ok(metadata) if metadata.is_dir() => stack.push((child_src, child_dst, false)),
                Ok(metadata) if metadata.is_file() => {
                    match filter.omit_mod(&child_src).await {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(err) => {
                            tracing::debug!(path = %child_src.display(), error = %err, "could not check nested mod");
                            skipped.push(shown(&child_src));
                            continue;
                        }
                    }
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
    // What came over of such a world can be from two moments
    for (world, _) in worlds
        .iter()
        .filter(|(world, before)| world_is_open(world) || last_played(world) != *before)
    {
        skipped.push(format!(
            "{} (played in Minecraft while copying)",
            shown(world)
        ));
    }
}

/// When the game last opened and last saved the world: it writes the one file
/// each time it opens it, the other with every save. Old versions like 1.8.9
/// hold no lock that would tell
fn last_played(world: &Path) -> [Option<std::time::SystemTime>; 2] {
    ["session.lock", "level.dat"].map(|file| {
        std::fs::metadata(world.join(file))
            .and_then(|file| file.modified())
            .ok()
    })
}

/// Whether a running game holds the world's lock, where the system tells
#[cfg(target_os = "linux")]
fn world_is_open(world: &Path) -> bool {
    use std::os::fd::AsRawFd;

    let Ok(lock) = std::fs::File::open(world.join("session.lock")) else {
        return false;
    };
    // Java locks with fcntl, which `File::try_lock` (flock) doesn't see here
    let mut held: libc::flock = unsafe { std::mem::zeroed() };
    held.l_type = libc::F_WRLCK as _;
    held.l_whence = libc::SEEK_SET as _;
    let asked = unsafe { libc::fcntl(lock.as_raw_fd(), libc::F_GETLK, &mut held) };
    asked == 0 && held.l_type != libc::F_UNLCK as libc::c_short
}

/// Whether a running game holds the world's lock, where the system tells
#[cfg(not(target_os = "linux"))]
fn world_is_open(world: &Path) -> bool {
    std::fs::File::open(world.join("session.lock"))
        .is_ok_and(|lock| matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Where a world goes when its name is taken: the folder an earlier import
/// of this very world went to, to finish it, or the first free "World (2)".
/// `None` when it isn't a world that can be told apart
/// `taken` are the folders, in lower case, other worlds of this import go to
async fn world_target(
    world: &Path,
    saves: &Path,
    name: &str,
    taken: &HashSet<String>,
) -> Option<PathBuf> {
    let level = tokio::fs::read(world.join("level.dat")).await.ok()?;
    for n in 1..100 {
        let folder = if n == 1 {
            name.to_string()
        } else {
            format!("{name} ({n})")
        };
        if taken.contains(&folder.to_lowercase()) {
            continue;
        }
        let target = saves.join(folder);
        match target.try_exists() {
            Ok(false) => return Some(target),
            Ok(true) => {
                let there = tokio::fs::read(target.join("level.dat")).await;
                if there.is_ok_and(|there| there == level) {
                    return Some(target);
                }
            }
            Err(_) => return None,
        }
    }
    None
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

pub(super) fn is_handoff_parent(name: &str) -> bool {
    super::client_settings::HANDOFF_DIR
        .split('/')
        .next()
        .is_some_and(|p| p.eq_ignore_ascii_case(name))
}

pub(super) fn is_handoff(parent: &Path, name: &str) -> bool {
    let Some((dir, child)) = super::client_settings::HANDOFF_DIR.split_once('/') else {
        return false;
    };
    parent.to_string_lossy().eq_ignore_ascii_case(dir) && child.eq_ignore_ascii_case(name)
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
    let mut own_exclude: Vec<String> = never_copied().iter().map(|s| (*s).to_string()).collect();
    own_exclude.extend(instance.layout.exclude.iter().cloned());
    own_exclude.extend(plan.exclude.iter().map(|s| (*s).to_string()));
    own_exclude.extend(plan.leave_out.iter().cloned());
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
    let skip: Vec<&str> = plan
        .skip
        .iter()
        .copied()
        .chain(plan.leave_out.iter().map(String::as_str))
        .collect();
    let everything = keep.is_none() && plan.exclude.is_empty() && skip.is_empty();

    let mut roots: Vec<(&Path, Vec<&str>)> = Vec::new();
    if let Some(shared) = &instance.layout.shared_dir
        && shared.is_dir()
    {
        let mut exclude = own_exclude.clone();
        exclude.extend(SHARED_EXCLUDE);
        copy_filtered(shared, dest, &exclude, keep, &skip, skipped).await;
        roots.push((shared.as_path(), exclude));
    } else if let Some(shared) = &instance.layout.shared_dir
        && instance.launcher == ExternalLauncher::Lunar
        && instance.hints.last_played.is_some()
    {
        // Every Lunar profile keeps its worlds there, so say they are missing
        skipped.push(shared.to_string_lossy().into_owned());
    }

    if source.is_dir() {
        if move_files && everything && instance.layout.is_plain() {
            move_tree(source, dest, skipped).await;
        } else {
            copy_filtered(source, dest, &own_exclude, keep, &skip, skipped).await;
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
            if !copied_whole && (from.exists() || super::broken_link(&from)) {
                copy_tree_except(
                    dest,
                    &from,
                    &dest.join(nested),
                    root,
                    &mut CopyFilter::default(),
                    skipped,
                )
                .await;
            }
        }
    }

    for (fallback, relative) in &instance.layout.fallback_files {
        let target = dest.join(relative);
        let wanted = match keep {
            Some(keep) => keep.iter().any(|k| name_matches(relative, k)),
            None => !plan.exclude.iter().any(|k| name_matches(relative, k)),
        };
        // What the profile lacks, not the destination, whose own file is
        // kept beside it like any other
        let has_own = roots.iter().any(|(root, _)| root.join(relative).is_file());
        if wanted && !has_own && fallback.is_file() {
            copy_tree_except(
                dest,
                fallback,
                &target,
                fallback,
                &mut CopyFilter::default(),
                skipped,
            )
            .await;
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
        copy_tree_except(
            dest,
            source,
            dest,
            source,
            &mut CopyFilter::paths(exclude, skip_nested),
            skipped,
        )
        .await;
        return;
    };
    for name in keep {
        let from = source.join(name);
        // A link to a folder that isn't there any more is reported below
        if from.exists() || from.is_symlink() {
            copy_tree_except(
                dest,
                &from,
                &dest.join(name),
                source,
                &mut CopyFilter::paths(&[], skip_nested),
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
    let parts = choices.parts.for_destination(true);
    let packs: Vec<(ContentType, PathBuf)> = [ContentType::ResourcePack, ContentType::Shader]
        .into_iter()
        .filter(|ty| parts.wants(*ty))
        .map(|ty| (ty, instance.content_dir(ty)))
        .collect();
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
    // No other instance may sync from a folder with half a world in it
    let _held = state
        .games
        .begin_sync(cluster_id, &instance.game_dir, &game_dir)
        .map_err(|block| oneclient_content::ContentError::InvalidData {
            reason: match block {
                SyncBlock::Running | SyncBlock::SharedInUse => {
                    "Close Minecraft before importing into its game folder."
                }
                SyncBlock::AlreadySyncing | SyncBlock::FolderSyncing => {
                    "This instance's folder is syncing. Try again once it finishes."
                }
            }
            .into(),
        })?;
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
    keep_copied_options(&game_dir, parts).await;
    if source_gone(instance, choices) {
        report
            .files_skipped
            .push(instance.game_dir.display().to_string());
    }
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
        let profiles = tokio::task::spawn_blocking(move || {
            super::client_settings::read_for_game(launcher, &dir, &target, &version)
        })
        .await
        .unwrap_or_default();
        // The game's setup brings them in, where the player sees their HUD
        // arrive and can say no
        // The worlds and options are in; a handoff that could not be
        // written only means the in-game setup starts from defaults
        if let Err(err) =
            super::client_settings::hand_over(launcher, &profiles, &game_dir, &cluster.mc_version)
                .await
        {
            report.files_skipped.push(format!(
                "{}/{}.json",
                super::client_settings::HANDOFF_DIR,
                launcher.id()
            ));
            tracing::warn!(error = %err, "could not hand the client's settings to the game")
        }
    }
    copy_loose(
        &scanned,
        &game_dir,
        &instance.game_dir,
        &choices.skip,
        &mut report,
    )
    .await;

    status.stage(match scanned.files.len() {
        0 => "Importing packs".to_string(),
        1 => "Importing 1 pack".to_string(),
        n => format!("Importing {n} packs"),
    });
    keep_packs_in_place(&game_dir, &mut scanned, &mut report).await;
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

/// The game's first start puts its own values on some options otherwise
async fn keep_copied_options(game_dir: &Path, parts: PartSet) {
    if parts.contains(Part::Settings)
        && let Err(err) = super::client_settings::keep_options(game_dir).await
    {
        tracing::warn!(error = %err, "could not name the copied game options to keep");
    }
}

async fn copy_file(src: &Path, dst: &Path) -> Result<(), polyio::IOError> {
    if let Some(parent) = dst.parent() {
        polyio::create_dir_all(parent).await?;
    }
    let mut backup = false;
    let mut servers = None;
    match tokio::fs::symlink_metadata(dst).await {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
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
            // OneClient's versions share one list, so the servers there stay in it
            if dst.file_name().is_some_and(|name| name == "servers.dat") {
                let list = polyio::read(src).await?;
                if super::nbt_peek::server_addresses(&list).is_some_and(|found| found.is_empty()) {
                    return Ok(());
                }
                servers = super::nbt_peek::with_servers_of(&list, &polyio::read(dst).await?);
            }
            backup = true;
        }
    }

    // A profile can override a shared file. Keep both versions without
    // buffering large maps or replays, and never truncate a linked file.
    // A copy that fails half way never takes the file's name
    let id = uuid::Uuid::new_v4();
    let incoming = dst.with_file_name(format!(".{id}.import"));
    let result = async {
        match servers {
            Some(list) => polyio::write(&incoming, list).await?,
            None => polyio::copy(src, &incoming).await.map(drop)?,
        }
        if backup {
            keep_existing(dst).await?;
        }
        polyio::rename(&incoming, dst).await
    }
    .await;
    if result.is_err() {
        let _ = polyio::remove_file(&incoming).await;
    }
    result
}

/// A copy of `file` beside it, before something takes its place
async fn keep_existing(file: &Path) -> Result<(), polyio::IOError> {
    let id = uuid::Uuid::new_v4();
    let kept = file.with_added_extension(format!("{id}.bak"));
    let copied = polyio::copy(file, &kept).await;
    if copied.is_err() {
        let _ = polyio::remove_file(&kept).await;
    }
    copied.map(|_| ())
}

/// The next launch puts imported packs in the game folder by name, over
/// whatever is there: keeps packs of the player's own that share a name. One
/// that can't be kept stays, and the incoming pack is left out
async fn keep_packs_in_place(
    game_dir: &Path,
    scanned: &mut ScannedContent,
    report: &mut ExternalImportReport,
) {
    let mut left_out = HashSet::new();
    for file in &scanned.files {
        let Some(name) = file.import_path.file_name() else {
            continue;
        };
        let there = game_dir.join(file.content_type.folder_name()).join(name);
        let Ok(meta) = tokio::fs::symlink_metadata(&there).await else {
            continue;
        };
        // The packs folder can be a link into another launcher's, whose files
        // and links stay as they are
        let ours = in_our_folders(game_dir, there.parent().unwrap_or(game_dir)).await;
        if meta.is_dir() || (ours && !meta.is_file()) {
            continue;
        }
        let same = polyio::sha1_file(&there)
            .await
            .is_ok_and(|hash| polyio::normalize_hash(&hash) == file.hash);
        if same {
            continue;
        }
        let kept = if ours {
            keep_existing(&there).await
        } else {
            Err(std::io::Error::other("The pack belongs to another folder").into())
        };
        if let Err(err) = kept {
            tracing::warn!(file = %there.display(), error = %err, "could not keep the pack already there");
            report
                .files_skipped
                .push(name.to_string_lossy().into_owned());
            left_out.insert(file.import_path.clone());
        }
    }
    scanned
        .files
        .retain(|file| !left_out.contains(&file.import_path));
}

/// Whether `path` really is in the game folder, or in one OneClient shares between instances
async fn in_our_folders(game_dir: &Path, path: &Path) -> bool {
    let Ok(real) = resolved_output(path).await else {
        return false;
    };
    for root in [Some(game_dir), oneclient_common::paths::data_dir().ok()]
        .into_iter()
        .flatten()
    {
        if resolved_output(root).await.is_ok_and(|root| real.starts_with(root)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
