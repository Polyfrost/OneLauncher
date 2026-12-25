//! Imports instances from third-party launchers: Prism and its MultiMC
//! relatives, the Modrinth App, the Minecraft Launcher, Lunar Client, Dawn
//! and the rest of [`ExternalLauncher::ALL`]
//!
//! An imported instance normally becomes its own isolated cluster with its
//! content registered in the package store. Any instance can instead be
//! poured into one of OneClient's own clusters (see
//! [`ImportChoices::into_cluster`]): its worlds, servers and settings come
//! along, its mods stay behind

mod archive;
mod art;
mod art_lunar;
mod art_prism;
pub mod atlauncher;
pub mod badlion;
mod block_icon;
pub mod client_settings;
pub mod crystal;
pub mod curseforge;
pub mod dawn;
pub mod feather;
pub mod ftb_app;
pub mod gdlauncher;
pub mod hmcl;
mod import;
mod ini;
mod java;
pub mod labymod;
pub mod lunar;
pub mod minecraft_launcher;
pub mod modrinth_app;
mod nbt_peek;
pub mod norisk;
mod parts;
pub mod pcl;
pub mod pojav;
pub mod polymerium;
pub mod prism;
mod screen;
pub mod sklauncher;
mod survey;
pub mod technic;
pub mod tlauncher;
mod version_json;
pub mod xmcl;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{LauncherError, LauncherResult};
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};

pub use archive::{
    InstanceArchive, discard_instance_archive, is_instance_archive, open_instance_archive,
    sweep_instance_archives,
};
pub use import::{ExternalImportReport, ImportChoices, alternative_version_id, import_instance};
pub use parts::{Part, PartSet};
pub use screen::{
    FlaggedImportMod, ImportAlternative, ImportBadModCheck, ScreenedInstance, UnpublishedCheck,
    UnpublishedFile, check_import_bad_mods, find_unpublished_mods, instance_mods_stamp,
    screen_instances, screen_modpack_file,
};
pub use survey::{CancellationToken, ImportSurvey, PartFinding, survey_counts, survey_sizes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExternalLauncher {
    Prism,
    PolyMc,
    MultiMc,
    ModrinthApp,
    MinecraftLauncher,
    Lunar,
    Dawn,
    CurseForge,
    AtLauncher,
    GdLauncher,
    GdLauncherLegacy,
    FtbApp,
    Technic,
    Xmcl,
    Polymerium,
    Hmcl,
    Pcl,
    BakaXl,
    TLauncher,
    LegacyLauncher,
    SkLauncher,
    Pojav,
    Badlion,
    Feather,
    LabyMod,
    NoRisk,
    Crystal,
}

impl ExternalLauncher {
    pub const ALL: &[Self] = &[
        Self::Prism,
        Self::PolyMc,
        Self::MultiMc,
        Self::ModrinthApp,
        Self::MinecraftLauncher,
        Self::Lunar,
        Self::Dawn,
        Self::CurseForge,
        Self::AtLauncher,
        Self::GdLauncher,
        Self::GdLauncherLegacy,
        Self::FtbApp,
        Self::Technic,
        Self::Xmcl,
        Self::Polymerium,
        Self::Hmcl,
        Self::Pcl,
        Self::BakaXl,
        Self::TLauncher,
        Self::LegacyLauncher,
        Self::SkLauncher,
        Self::Pojav,
        Self::Badlion,
        Self::Feather,
        Self::LabyMod,
        Self::NoRisk,
        Self::Crystal,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Prism => "prism",
            Self::PolyMc => "polymc",
            Self::MultiMc => "multimc",
            Self::ModrinthApp => "modrinth_app",
            Self::MinecraftLauncher => "minecraft_launcher",
            Self::Lunar => "lunar",
            Self::Dawn => "dawn",
            Self::CurseForge => "curseforge",
            Self::AtLauncher => "atlauncher",
            Self::GdLauncher => "gdlauncher",
            Self::GdLauncherLegacy => "gdlauncher_legacy",
            Self::FtbApp => "ftb_app",
            Self::Technic => "technic",
            Self::Xmcl => "xmcl",
            Self::Polymerium => "polymerium",
            Self::Hmcl => "hmcl",
            Self::Pcl => "pcl",
            Self::BakaXl => "bakaxl",
            Self::TLauncher => "tlauncher",
            Self::LegacyLauncher => "legacy_launcher",
            Self::SkLauncher => "sklauncher",
            Self::Pojav => "pojav",
            Self::Badlion => "badlion",
            Self::Feather => "feather",
            Self::LabyMod => "labymod",
            Self::NoRisk => "norisk",
            Self::Crystal => "crystal",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Prism => "Prism Launcher",
            Self::PolyMc => "PolyMC",
            Self::MultiMc => "MultiMC",
            Self::ModrinthApp => "Modrinth App",
            Self::MinecraftLauncher => "Minecraft Launcher",
            Self::Lunar => "Lunar Client",
            Self::Dawn => "Dawn",
            Self::CurseForge => "CurseForge",
            Self::AtLauncher => "ATLauncher",
            Self::GdLauncher => "GDLauncher",
            Self::GdLauncherLegacy => "GDLauncher (legacy)",
            Self::FtbApp => "FTB App",
            Self::Technic => "Technic Launcher",
            Self::Xmcl => "X Minecraft Launcher",
            Self::Polymerium => "Polymerium",
            Self::Hmcl => "HMCL",
            Self::Pcl => "PCL",
            Self::BakaXl => "BakaXL",
            Self::TLauncher => "TLauncher",
            Self::LegacyLauncher => "Legacy Launcher",
            Self::SkLauncher => "SKLauncher",
            Self::Pojav => "PojavLauncher",
            Self::Badlion => "Badlion Client",
            Self::Feather => "Feather Client",
            Self::LabyMod => "LabyMod",
            Self::NoRisk => "NoRisk Client",
            Self::Crystal => "Crystal Launcher",
        }
    }

    /// Whether players come from here for the product's own built-in
    /// features (a client) or for instances they made themselves (a
    /// launcher). Decides the import screens' wording, grouping and
    /// defaults; where each instance goes is still decided per instance
    pub fn kind(self) -> SourceKind {
        match self {
            Self::Lunar
            | Self::Dawn
            | Self::Feather
            | Self::Badlion
            | Self::LabyMod
            | Self::NoRisk => SourceKind::Client,
            // The Minecraft Launcher and its look-alikes run versions and
            // loaders the player picked and add no features of their own;
            // their vanilla installs still go into OneClient's versions per
            // instance (`ImportHints::client_profile`)
            Self::Prism
            | Self::PolyMc
            | Self::MultiMc
            | Self::ModrinthApp
            | Self::MinecraftLauncher
            | Self::CurseForge
            | Self::AtLauncher
            | Self::GdLauncher
            | Self::GdLauncherLegacy
            | Self::FtbApp
            | Self::Technic
            | Self::Xmcl
            | Self::Polymerium
            | Self::Hmcl
            | Self::Pcl
            | Self::BakaXl
            | Self::TLauncher
            | Self::LegacyLauncher
            | Self::SkLauncher
            | Self::Pojav
            | Self::Crystal => SourceKind::Launcher,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceKind {
    /// Players run its built-in features; its versions become OneClient's own
    Client,
    /// Players keep instances of their own there, each with its mod list
    Launcher,
}

/// Only the overrides the source instance actually set; anything left `None`
/// falls back to OneClient's global settings
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExternalSettings {
    pub mem_max: Option<u32>,
    pub jvm_args: Option<String>,
    pub env: Vec<(String, String)>,
    pub resolution: Option<(u32, u32)>,
    pub fullscreen: Option<bool>,
    pub hook_pre: Option<String>,
    pub hook_wrapper: Option<String>,
    pub hook_post: Option<String>,
    /// The Java major the instance ran on, when the source records one;
    /// `jvm_args` were written for it
    pub java_major: Option<u32>,
}

impl ExternalSettings {
    pub(super) fn drop_commands(&mut self) {
        self.hook_pre = None;
        self.hook_wrapper = None;
        self.hook_post = None;
        self.env.clear();
        self.jvm_args = None;
    }

    /// Nothing to write into a settings profile; `java_major` describes the
    /// source rather than being a setting itself
    pub fn is_empty(&self) -> bool {
        *self
            == Self {
                java_major: self.java_major,
                ..Self::default()
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LinkedPack {
    pub provider: ProviderId,
    pub project_id: String,
    pub version_id: String,
}

impl LinkedPack {
    pub(super) fn from_ids(
        provider: ProviderId,
        project_id: &serde_json::Value,
        version_id: &serde_json::Value,
    ) -> Option<Self> {
        Some(Self {
            provider,
            project_id: json_id(project_id)?,
            version_id: json_id(version_id)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExternalInstance {
    pub launcher: ExternalLauncher,
    /// Source-local key (Prism folder name, Modrinth profile path)
    pub id: String,
    pub name: String,
    /// The `.minecraft` the game ran in
    pub game_dir: PathBuf,
    pub mc_version: String,
    pub loader: GameLoader,
    pub loader_version: Option<String>,
    pub icon: Option<PathBuf>,
    pub notes: Option<String>,
    pub groups: Vec<String>,
    pub played_secs: u64,
    pub settings: ExternalSettings,
    pub linked_pack: Option<LinkedPack>,
    #[serde(default)]
    pub unsupported_loader: Option<String>,
    #[serde(default)]
    pub skipped_parts: Vec<String>,
    #[serde(default)]
    pub layout: GameLayout,
    #[serde(default)]
    pub hints: ImportHints,
}

/// How a launcher spreads one profile over the disk, for the ones that do
/// not keep everything in `game_dir` the way Prism and Modrinth do
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GameLayout {
    /// Where a kind of content is read from instead of `game_dir/<folder>`
    /// (Lunar keeps a version's mods in `mods/fabric-<version>`, its shaders
    /// in `shaders`)
    pub content_dirs: Vec<(ContentType, PathBuf)>,
    /// A folder the profile shares with others (Lunar's `.minecraft`, a Dawn
    /// sync group). Its worlds and settings are laid down first and the
    /// profile's own files win over them; its content folders are not read
    pub shared_dir: Option<PathBuf>,
    pub exclude: Vec<String>,
    /// `(source, relative destination)` copied only where the profile has
    /// no file of its own (Dawn keeps synced options in
    /// `feather/mc_options_v2.txt`)
    pub fallback_files: Vec<(PathBuf, String)>,
    /// The client's own in-game settings (Lunar's `settings/game`, Dawn's
    /// `feather` folder), brought over when the profile goes into one of
    /// OneClient's versions with its setup
    #[serde(default)]
    pub settings_dir: Option<PathBuf>,
}

impl GameLayout {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

/// What the import screens show and pick defaults from; nothing here
/// changes what an import copies
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImportHints {
    /// Runs the client's built-in features and nothing of the player's own,
    /// so OneClient's own cluster for the version is its closest match
    pub client_profile: bool,
    /// Unix seconds
    pub last_played: Option<i64>,
    pub mods: usize,
    pub resource_packs: usize,
    pub shaders: usize,
    pub worlds: usize,
    /// A wide picture the launcher shows for the profile (Lunar's featured
    /// image), drawn behind the profile on the import screens
    pub banner: Option<PathBuf>,
    /// Added to the launcher but never downloaded: the import fetches the
    /// linked modpack instead of copying files
    pub not_installed: bool,
    /// The client whose logo marks the profile, when it is not the
    /// launcher's own (Lunar runs Badlion and plain vanilla profiles too)
    pub badge: Option<ExternalLauncher>,
    /// The icon the launcher's own list has for it, by the launcher's name
    /// for it: Prism's `grass`, the Minecraft Launcher's `Furnace` (or a
    /// picture of the player's, as a `data:` address)
    pub builtin_icon: Option<String>,
    pub poster: Option<PathBuf>,
    /// The loader the launcher says the profile runs, when the import takes
    /// it as plain (Dawn's own features ride on Fabric)
    pub shown_loader: Option<GameLoader>,
    /// The picture the launcher shows for it, drawn for the import screens
    /// alone: unlike `icon`, the imported instance doesn't get it
    pub drawn_icon: Option<PathBuf>,
}

pub type InstanceKey = (PathBuf, String);

impl ExternalInstance {
    /// Tells this profile from every other one found. The launcher is part of
    /// it: Badlion and Feather both list `1.8.9` in the same `.minecraft`
    pub fn key(&self) -> InstanceKey {
        (
            self.game_dir.clone(),
            format!("{}/{}", self.launcher.id(), self.id),
        )
    }

    pub fn content_dir(&self, content_type: ContentType) -> PathBuf {
        self.layout
            .content_dirs
            .iter()
            .find(|(ty, _)| *ty == content_type)
            .map_or_else(
                || self.game_dir.join(content_type.folder_name()),
                |(_, dir)| dir.clone(),
            )
    }

    /// Fills in [`ImportHints`] counts and a last-played time from the disk,
    /// for launchers that do not record one
    pub async fn fill_hints(&mut self) {
        let count = |dir: PathBuf, want: fn(&std::fs::DirEntry) -> bool| async move {
            tokio::task::spawn_blocking(move || {
                std::fs::read_dir(dir)
                    .map(|entries| entries.flatten().filter(want).count())
                    .unwrap_or(0)
            })
            .await
            .unwrap_or(0)
        };
        let is_jar = |e: &std::fs::DirEntry| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            name.ends_with(".jar") || name.ends_with(".jar.disabled")
        };
        // The game also reads a zip right in the mods folder
        let is_mod = |e: &std::fs::DirEntry| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let name = name.strip_suffix(".disabled").unwrap_or(&name);
            name.ends_with(".jar") || name.ends_with(".zip")
        };
        let is_pack = |e: &std::fs::DirEntry| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            name.ends_with(".zip") || name.ends_with(".zip.disabled") || e.path().is_dir()
        };
        let is_world = |e: &std::fs::DirEntry| e.path().join("level.dat").is_file();

        // Older Forge also loads the folder named for the game's version
        let mods = self.content_dir(ContentType::Mod);
        self.hints.mods =
            count(mods.join(&self.mc_version), is_jar).await + count(mods, is_mod).await;
        self.hints.resource_packs =
            count(self.content_dir(ContentType::ResourcePack), is_pack).await;
        self.hints.shaders = count(self.content_dir(ContentType::Shader), is_pack).await;
        self.hints.worlds = count(self.game_dir.join("saves"), is_world).await;
        if let Some(shared) = &self.layout.shared_dir {
            self.hints.worlds += count(shared.join("saves"), is_world).await;
        }

        // Lunar copies options into every profile whenever one starts, so
        // the file says nothing about the profile it sits in
        // Lunar's and the Minecraft Launcher's share one folder, whose
        // options say nothing about which of them was played
        let shared = matches!(
            self.launcher,
            ExternalLauncher::Lunar | ExternalLauncher::MinecraftLauncher
        );
        if self.hints.last_played.is_none() && !shared {
            let options = self.game_dir.join("options.txt");
            self.hints.last_played = modified_secs(&options).await;
        }
    }
}

pub(crate) async fn modified_secs(path: &Path) -> Option<i64> {
    let modified = tokio::fs::metadata(path).await.ok()?.modified().ok()?;
    let secs = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    i64::try_from(secs).ok()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalDetection {
    pub launcher: ExternalLauncher,
    pub root: PathBuf,
    pub instances: Vec<ExternalInstance>,
    #[serde(default)]
    pub problem: Option<String>,
}

impl ExternalDetection {
    /// For launchers whose instances the player names
    pub(super) fn by_name(
        launcher: ExternalLauncher,
        root: &Path,
        mut instances: Vec<ExternalInstance>,
    ) -> Self {
        instances.sort_by_key(|instance| instance.name.to_lowercase());
        Self::found(launcher, root, instances)
    }

    pub(super) fn by_last_played(
        launcher: ExternalLauncher,
        root: &Path,
        mut instances: Vec<ExternalInstance>,
    ) -> Self {
        instances.sort_by_key(|instance| std::cmp::Reverse(instance.hints.last_played));
        Self::found(launcher, root, instances)
    }

    fn found(launcher: ExternalLauncher, root: &Path, instances: Vec<ExternalInstance>) -> Self {
        tracing::info!(
            instances = instances.len(),
            "detected {}",
            launcher.display_name()
        );
        Self {
            launcher,
            root: root.to_path_buf(),
            instances,
            problem: None,
        }
    }

    fn unreadable(launcher: ExternalLauncher, root: PathBuf, err: &LauncherError) -> Self {
        Self {
            launcher,
            root,
            instances: Vec::new(),
            problem: Some(err.to_string()),
        }
    }

    /// Whether `other` is this same install, so one picked by hand is not
    /// listed a second time next to its detected self. Several launchers
    /// can be picked by more than one of their folders (`Instances` inside
    /// CurseForge's, `.minecraft` inside PCL's), so holding nothing but
    /// profiles already listed here counts too
    pub fn covers(&self, other: &Self) -> bool {
        self.launcher == other.launcher
            && (same_folder(&self.root, &other.root)
                || (!other.instances.is_empty() && other.instances.iter().all(|i| self.lists(i))))
    }

    fn lists(&self, instance: &ExternalInstance) -> bool {
        self.launcher == instance.launcher
            && self.instances.iter().any(|ours| {
                ours.id == instance.id && same_folder(&ours.game_dir, &instance.game_dir)
            })
    }
}

/// Every install found on this machine, each launcher at most once per root
///
/// A launcher that cannot be read is logged and skipped so one corrupt
/// install never hides the others
#[tracing::instrument]
pub async fn detect_all() -> Vec<ExternalDetection> {
    let mut found = Vec::new();

    for (launcher, root) in prism::default_roots() {
        if found.iter().any(|d: &ExternalDetection| d.root == root) {
            continue;
        }
        match prism::detect_at(launcher, &root).await {
            Ok(Some(detection)) if !detection.instances.is_empty() => found.push(detection),
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(root = %root.display(), error = %err, "could not read {} install", launcher.display_name());
                found.push(ExternalDetection::unreadable(launcher, root, &err));
            }
        }
    }

    if let Some(root) = modrinth_app::default_root() {
        let detected = modrinth_app::detect_at(&root).await;
        push_detection(&mut found, ExternalLauncher::ModrinthApp, root, detected);
    }

    if let Some(root) = minecraft_launcher::default_root() {
        let detected = minecraft_launcher::detect_at(&root).await;
        push_detection(
            &mut found,
            ExternalLauncher::MinecraftLauncher,
            root,
            detected,
        );
    }

    for root in lunar::default_roots() {
        if found.iter().any(|d| same_folder(&d.root, &root)) {
            continue;
        }
        let detected = lunar::detect_at(&root).await;
        push_detection(&mut found, ExternalLauncher::Lunar, root, detected);
    }

    if let Some(root) = dawn::default_root() {
        let detected = dawn::detect_at(&root).await;
        push_detection(&mut found, ExternalLauncher::Dawn, root, detected);
    }

    macro_rules! detect {
        ($launcher:ident, $roots:path, $detect:path) => {
            for root in $roots() {
                if found.iter().any(|d| {
                    d.launcher == ExternalLauncher::$launcher && same_folder(&d.root, &root)
                }) {
                    continue;
                }
                let detected = $detect(&root).await;
                push_detection(&mut found, ExternalLauncher::$launcher, root, detected);
            }
        };
    }

    detect!(Badlion, badlion::default_root, badlion::detect_at);
    detect!(Feather, feather::default_root, feather::detect_at);
    detect!(CurseForge, curseforge::default_roots, curseforge::detect_at);
    detect!(AtLauncher, atlauncher::default_roots, atlauncher::detect_at);
    detect!(GdLauncher, gdlauncher::default_root, gdlauncher::detect_at);
    detect!(
        GdLauncherLegacy,
        gdlauncher::default_legacy_root,
        gdlauncher::detect_legacy_at
    );
    detect!(FtbApp, ftb_app::default_roots, ftb_app::detect_at);
    detect!(Technic, technic::default_root, technic::detect_at);
    detect!(LabyMod, labymod::default_roots, labymod::detect_at);
    detect!(NoRisk, norisk::default_root, norisk::detect_at);
    detect!(Xmcl, xmcl::default_root, xmcl::detect_at);
    detect!(Polymerium, polymerium::default_roots, polymerium::detect_at);
    detect!(Crystal, crystal::default_roots, crystal::detect_at);
    detect!(TLauncher, tlauncher::default_root, tlauncher::detect_at);
    detect!(
        LegacyLauncher,
        tlauncher::default_legacy_roots,
        tlauncher::detect_legacy_at
    );
    detect!(SkLauncher, sklauncher::default_roots, sklauncher::detect_at);
    detect!(Hmcl, hmcl::default_roots, hmcl::detect_at);
    detect!(Pcl, pcl::default_roots, pcl::detect_at);
    drop_borrowed_profiles(&mut found);

    for detection in &mut found {
        for instance in &mut detection.instances {
            instance.fill_hints().await;
        }
        art::fill(detection).await;
    }

    found
}

/// SKLauncher 3 writes its profiles into the Minecraft Launcher's
/// `launcher_profiles.json`; unless that launcher was signed in to there as
/// well, those profiles are SKLauncher's and listed once, under it
fn drop_borrowed_profiles(found: &mut Vec<ExternalDetection>) {
    let borrowed: Vec<PathBuf> = found
        .iter()
        .filter(|d| d.launcher == ExternalLauncher::SkLauncher)
        .filter_map(|d| d.root.parent().map(Path::to_path_buf))
        .collect();
    found.retain(|d| {
        d.launcher != ExternalLauncher::MinecraftLauncher
            || !borrowed.iter().any(|mc| same_folder(mc, &d.root))
            || mojang_signed_in(&d.root)
    });
}

/// The Minecraft Launcher leaves its account files behind once used
fn mojang_signed_in(game_dir: &Path) -> bool {
    std::fs::read_dir(game_dir).is_ok_and(|mut entries| {
        entries.any(|entry| {
            entry.is_ok_and(|e| {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                name.starts_with("launcher_accounts")
                    || name.starts_with("launcher_msa_credentials")
            })
        })
    })
}

fn push_detection(
    found: &mut Vec<ExternalDetection>,
    launcher: ExternalLauncher,
    root: PathBuf,
    detected: LauncherResult<Option<ExternalDetection>>,
) {
    match detected {
        Ok(Some(mut detection)) => {
            // HMCL's own list and the regular `.minecraft` can both name the
            // same profiles
            detection
                .instances
                .retain(|instance| !found.iter().any(|d| d.lists(instance)));
            if !detection.instances.is_empty() {
                found.push(detection);
            }
        }
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(root = %root.display(), error = %err, "could not read {} install", launcher.display_name());
            found.push(ExternalDetection::unreadable(launcher, root, &err));
        }
    }
}

/// For portable installs the user points at by hand
#[tracing::instrument]
pub async fn detect_folder(root: PathBuf) -> LauncherResult<Option<ExternalDetection>> {
    let mut detection = if modrinth_app::looks_like_root(&root) {
        modrinth_app::detect_at(&root).await?
    } else if let Some(launcher) = prism::looks_like_root(&root) {
        prism::detect_at(launcher, &root).await?
    } else if lunar::looks_like_root(&root) {
        lunar::detect_at(&root).await?
    } else if dawn::looks_like_root(&root) {
        dawn::detect_at(&root).await?
    } else if badlion::looks_like_root(&root) {
        badlion::detect_at(&root).await?
    } else if feather::looks_like_root(&root) {
        feather::detect_at(&root).await?
    } else if gdlauncher::looks_like_root(&root) {
        gdlauncher::detect_at(&root).await?
    } else if atlauncher::looks_like_root(&root) {
        atlauncher::detect_at(&root).await?
    } else if ftb_app::looks_like_root(&root) {
        ftb_app::detect_at(&root).await?
    } else if technic::looks_like_root(&root) {
        technic::detect_at(&root).await?
    } else if curseforge::looks_like_root(&root) {
        curseforge::detect_at(&root).await?
    } else if gdlauncher::looks_like_legacy_root(&root) {
        gdlauncher::detect_legacy_at(&root).await?
    } else if norisk::looks_like_root(&root) {
        norisk::detect_at(&root).await?
    } else if xmcl::looks_like_root(&root) {
        xmcl::detect_at(&root).await?
    } else if labymod::looks_like_root(&root)
        && let Some(detection) = labymod::detect_at(&root).await?
    {
        Some(detection)
    } else if polymerium::looks_like_root(&root) {
        polymerium::detect_at(&root).await?
    } else if crystal::looks_like_root(&root) {
        crystal::detect_at(&root).await?
    } else if tlauncher::looks_like_root(&root) {
        tlauncher::detect_at(&root).await?
    } else if tlauncher::looks_like_legacy_root(&root) {
        tlauncher::detect_legacy_at(&root).await?
    } else if sklauncher::looks_like_root(&root) {
        sklauncher::detect_at(&root).await?
    } else if pojav::looks_like_root(&root) {
        pojav::detect_at(&root).await?
    } else if pcl::looks_like_bakaxl_root(&root) {
        pcl::detect_bakaxl_at(&root).await?
    } else if hmcl::looks_like_root(&root) {
        hmcl::detect_at(&root).await?
    } else if pcl::looks_like_root(&root) {
        pcl::detect_at(&root).await?
    } else if minecraft_launcher::looks_like_root(&root) {
        minecraft_launcher::detect_at(&root).await?
    } else {
        None
    };
    if let Some(detection) = &mut detection {
        for instance in &mut detection.instances {
            instance.fill_hints().await;
        }
        art::fill(detection).await;
    }
    Ok(detection)
}

/// Whether two paths are the same folder however they are spelled (case,
/// separators, a trailing slash, links)
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

impl ExternalInstance {
    pub(super) fn blank(
        launcher: ExternalLauncher,
        id: impl Into<String>,
        name: impl Into<String>,
        game_dir: PathBuf,
        mc_version: impl Into<String>,
    ) -> Self {
        Self {
            launcher,
            id: id.into(),
            name: name.into(),
            game_dir,
            mc_version: mc_version.into(),
            loader: GameLoader::Vanilla,
            loader_version: None,
            icon: None,
            notes: None,
            groups: Vec::new(),
            played_secs: 0,
            settings: ExternalSettings::default(),
            linked_pack: None,
            unsupported_loader: None,
            skipped_parts: Vec::new(),
            layout: GameLayout::default(),
            hints: ImportHints::default(),
        }
    }

    /// Takes the loader as the launcher spells it, or marks it unsupported
    pub(super) fn set_loader(&mut self, kind: &str, version: Option<&str>) {
        match loader_named(kind) {
            Some(GameLoader::Vanilla) => self.loader = GameLoader::Vanilla,
            Some(loader) => {
                self.loader = loader;
                self.loader_version = version.map(|v| strip_mc_prefix(v, &self.mc_version));
            }
            None => self.unsupported_loader = Some(kind.to_string()),
        }
    }
}

/// A JSON file, read leniently: .NET writers put a byte-order mark first
pub(super) async fn read_json_file(path: &Path) -> Option<serde_json::Value> {
    let text = polyio::read_to_string(path).await.ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

pub(super) fn json_id(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(id) if !id.trim().is_empty() => Some(id.trim().to_string()),
        serde_json::Value::Number(id) => Some(id.to_string()).filter(|id| id != "0"),
        _ => None,
    }
}

/// Text that says something, trimmed
pub(super) fn json_text(value: &serde_json::Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

pub(super) fn json_path(value: &serde_json::Value) -> Option<PathBuf> {
    json_text(value).map(|path| tidy_path(&path))
}

/// Megabytes for the game, unless too few for it to start
pub(super) fn json_memory(value: &serde_json::Value) -> Option<u32> {
    let mb = u32::try_from(value.as_u64()?).ok()?;
    (mb >= 512).then_some(mb)
}

/// A point in time as launchers record it, in Unix seconds: epoch
/// milliseconds or seconds, RFC 3339, or a .NET timestamp without a zone.
/// Placeholders for "never" (`0`, `0001-01-01T00:00:00`) read as `None`
pub(super) fn parse_time(value: &serde_json::Value) -> Option<i64> {
    let secs = match value {
        serde_json::Value::Number(n) => {
            let n = n.as_i64()?;
            // Anything past the year 5138 in seconds is milliseconds
            if n > 100_000_000_000 { n / 1000 } else { n }
        }
        serde_json::Value::String(text) => {
            let text = text.trim();
            chrono::DateTime::parse_from_rfc3339(text)
                .map(|at| at.timestamp())
                .or_else(|_| {
                    chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                        .map(|at| at.and_utc().timestamp())
                })
                .ok()?
        }
        _ => return None,
    };
    // Before 2009 no launcher here existed; it is a placeholder
    (secs > 1_230_000_000).then_some(secs)
}

pub(super) fn loader_named(name: &str) -> Option<GameLoader> {
    match name.trim().to_ascii_lowercase().as_str() {
        "forge" | "minecraftforge" => Some(GameLoader::Forge),
        "neoforge" | "neoforged" => Some(GameLoader::NeoForge),
        "fabric" | "fabricloader" | "fabric-loader" => Some(GameLoader::Fabric),
        "quilt" | "quiltloader" | "quilt-loader" => Some(GameLoader::Quilt),
        "vanilla" | "minecraft" | "" => Some(GameLoader::Vanilla),
        _ => None,
    }
}

/// `1.20.1-47.3.0` written where only `47.3.0` belongs
pub(super) fn strip_mc_prefix(version: &str, mc_version: &str) -> String {
    version
        .strip_prefix(&format!("{mc_version}-"))
        .unwrap_or(version)
        .to_string()
}

pub(super) async fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return found;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.is_dir() {
            found.push(path);
        }
    }
    found.sort();
    found
}

pub(super) async fn json_in_subfolders(
    dir: &Path,
    file: &str,
) -> Vec<(PathBuf, serde_json::Value)> {
    let mut found = Vec::new();
    for dir in subfolders(dir).await {
        if let Some(json) = read_json_file(&dir.join(file)).await {
            found.push((dir, json));
        }
    }
    found
}

/// What clients leave in a `.minecraft` they share with other launchers;
/// none of it is the player's game, whichever launcher is being imported
const CLIENT_LEFTOVERS: &[&str] = &[
    "feather",
    "feather-mods",
    "feather-versions",
    "BLClient-*",
    "badlion_settings.json",
    "labymod-neo",
    "sklauncher",
    ".ichor",
    "optionsLC.txt",
    "GPUCache",
];

/// Whether the whole drive `dir` is on is missing. Windows loses the drive's
/// root; elsewhere the folders drives are mounted in are what is left
pub(super) fn drive_gone(dir: &Path) -> bool {
    dir.is_absolute()
        && match dir.ancestors().find(|ancestor| ancestor.exists()) {
            Some(nearest) => !cfg!(windows) && nearest != dir && holds_drives(nearest),
            None => true,
        }
}

/// A folder a launcher was told to use: there, or on a drive that isn't. One
/// on a missing drive is kept, so the import asks for the drive instead of
/// reading some other folder
pub(super) fn there_or_unplugged(dir: &Path) -> bool {
    dir.is_dir() || drive_gone(dir) || broken_link(dir)
}

/// Whether `dir`, or a folder around it, is a link to something that isn't
/// there, as when it leads to a drive that was unplugged
pub(super) fn broken_link(dir: &Path) -> bool {
    dir.ancestors()
        .any(|part| part.is_symlink() && !part.exists())
}

fn holds_drives(dir: &Path) -> bool {
    let parts: Vec<_> = dir
        .iter()
        .skip(1)
        .map(|part| part.to_string_lossy())
        .collect();
    let parts: Vec<&str> = parts.iter().map(AsRef::as_ref).collect();
    matches!(
        parts[..],
        [] | ["Volumes" | "mnt" | "media"] | ["media", _] | ["run", "media"] | ["run", "media", _]
    )
}

pub(super) async fn has_jars(dir: &Path) -> bool {
    let Ok(mut entries) = polyio::read_dir(dir).await else {
        return false;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".jar") || name.ends_with(".jar.disabled") {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn home_relative(path: &str) -> Option<PathBuf> {
    directories::BaseDirs::new().map(|dirs| dirs.home_dir().join(path))
}

/// A path a launcher wrote by hand (`C:\Users\me\AppData\Roaming/.minecraft`,
/// a trailing slash) in the platform's own spelling
pub(super) fn tidy_path(path: &str) -> PathBuf {
    Path::new(path.trim()).components().collect()
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives_are_mounted_where_macos_and_linux_put_them() {
        for dir in ["/", "/Volumes", "/mnt", "/media/sam", "/run/media/sam"] {
            assert!(holds_drives(Path::new(dir)), "{dir}");
        }
        for dir in ["/home/sam", "/Volumes/Games", "/run/media/sam/Games"] {
            assert!(!holds_drives(Path::new(dir)), "{dir}");
        }
    }

    #[test]
    fn every_launcher_is_a_client_or_a_launcher() {
        let clients = [
            ExternalLauncher::Lunar,
            ExternalLauncher::Dawn,
            ExternalLauncher::Feather,
            ExternalLauncher::Badlion,
            ExternalLauncher::LabyMod,
            ExternalLauncher::NoRisk,
        ];
        for launcher in ExternalLauncher::ALL {
            let expected = if clients.contains(launcher) {
                SourceKind::Client
            } else {
                SourceKind::Launcher
            };
            assert_eq!(launcher.kind(), expected, "{}", launcher.display_name());
        }
        // The edge cases the import screens were designed around
        for launcher in [
            ExternalLauncher::MinecraftLauncher,
            ExternalLauncher::TLauncher,
            ExternalLauncher::LegacyLauncher,
            ExternalLauncher::SkLauncher,
            ExternalLauncher::Prism,
            ExternalLauncher::ModrinthApp,
            ExternalLauncher::Hmcl,
            ExternalLauncher::Pcl,
            ExternalLauncher::BakaXl,
            ExternalLauncher::Pojav,
            ExternalLauncher::Crystal,
        ] {
            assert_eq!(launcher.kind(), SourceKind::Launcher);
        }
        assert_eq!(ExternalLauncher::Badlion.kind(), SourceKind::Client);
        assert_eq!(
            ExternalLauncher::ALL.len(),
            27,
            "a new launcher needs a class"
        );
    }

    #[test]
    fn a_profile_found_through_two_folders_is_listed_once() {
        let detection = |launcher, root: &str, ids: &[&str]| ExternalDetection {
            launcher,
            root: root.into(),
            instances: ids
                .iter()
                .map(|id| ExternalInstance::blank(launcher, *id, *id, "mc".into(), "1.21.1"))
                .collect(),
            problem: None,
        };
        let hmcl = ExternalLauncher::Hmcl;
        let mut found = Vec::new();
        let mut push = |detection: ExternalDetection| {
            push_detection(
                &mut found,
                detection.launcher,
                detection.root.clone(),
                Ok(Some(detection)),
            );
        };
        push(detection(hmcl, "config", &["a", "b"]));
        push(detection(hmcl, "mc", &["a", "b"]));
        push(detection(hmcl, "more", &["b", "c"]));
        // Another launcher running the same folder keeps its own
        push(detection(ExternalLauncher::Pcl, "mc", &["a"]));
        let ids: Vec<Vec<&str>> = found
            .iter()
            .map(|d| d.instances.iter().map(|i| i.id.as_str()).collect())
            .collect();
        assert_eq!(ids, [vec!["a", "b"], vec!["c"], vec!["a"]]);
        assert!(!detection(hmcl, "mc", &["a"]).covers(&detection(
            ExternalLauncher::Pcl,
            "mc",
            &["a"]
        )));
    }

    #[tokio::test]
    async fn the_same_folder_matches_however_it_is_spelled() {
        let a = polyio::tempdir().await.unwrap();
        let b = polyio::tempdir().await.unwrap();
        let root = a.dir_path();
        polyio::create_dir(root.join("sub")).await.unwrap();

        assert!(same_folder(root, &root.join(".")));
        assert!(same_folder(root, &root.join("sub").join("..")));
        #[cfg(windows)]
        assert!(same_folder(
            root,
            Path::new(&root.to_string_lossy().to_uppercase())
        ));
        assert!(!same_folder(root, b.dir_path()));
    }
}
