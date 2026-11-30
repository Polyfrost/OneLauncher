mod checker;
mod curseforge;
mod duplicates;
mod install;
mod mrpack;
mod remove;
mod screen;
mod settings;
mod share;
mod unlisted;
mod update;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::bundles::BundleFile;
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::PackageError;
use crate::packages::types::ExternalFile;
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};

pub use update::{
    ModpackRelease, ModpackUpdateStatus, check_modpack_update, cluster_modpack, identify_modpack,
    latest_modpack_version,
};

pub use share::{
    ClusterShare, PackCarryover, SHARE_ENTRY, SHARE_EXTENSION, SHARE_FORMAT, ShareContent,
    ShareExportReport, ShareExtras, ShareIcon, ShareScope, SharedBundleChoice, SharedDownload,
    SharedFile, SharedFileSource, SharedJava, SharedModpack, SharedOverride, SharedPlaytime,
    SharedSession, collect_share_content,
    ShareFingerprints, icon_entry, install_shared_content, read_cluster_share, read_share_extras,
    read_share_icon, replace_share_settings, share_fingerprints, share_path, trusted_download,
    write_share_archive,
};

pub use settings::{
    MAX_SETTING_FILE_BYTES, MAX_SETTING_FILES, MAX_SETTINGS_BYTES, SettingFile, SettingsScan,
    collect_settings, is_setting_path,
};

pub use install::{
    ModpackInstallReport, find_blocked_downloads, import_blocked_files, install_modpack,
    store_modpack_archive,
};
pub use duplicates::recheck_duplicates;
pub(crate) use remove::{hand_to_wanting_pack, imported_wants};
pub use remove::{
    remove_modpack_files, remove_tracked_packages, restore_disabled, retrack_file,
};
pub use screen::{FlaggedPackFile, bundled_mods, screen_modpack};
pub use unlisted::{UnlistedMod, UnlistedReport, find_unlisted_mods};

pub const MODPACK_BUNDLE_NAME: &str = "modpack";
const IMPORTED_PREFIX: &str = "modpack:";
const FILE_BUNDLE_PREFIX: &str = "modpack:file:";

#[must_use]
pub fn imported_bundle_name(release: Option<(ProviderId, &str)>, pack_name: &str) -> String {
    match release {
        Some((provider, project_id)) => {
            format!("{IMPORTED_PREFIX}{}:{project_id}", provider.dir_name())
        }
        None => format!("{FILE_BUNDLE_PREFIX}{}", slug(pack_name)),
    }
}

#[must_use]
pub fn is_imported_bundle(bundle_name: &str) -> bool {
    bundle_name.starts_with(IMPORTED_PREFIX)
}

#[must_use]
pub fn is_file_bundle(bundle_name: &str) -> bool {
    bundle_name.starts_with(FILE_BUNDLE_PREFIX)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WantedFile {
    pub sha1: String,
    pub package_id: String,
    pub version_id: String,
}

#[must_use]
pub fn shares_game_dir(cluster: &oneclient_db::models::ClusterRow) -> bool {
    !cluster.is_isolated() && !oneclient_common::paths::cluster_uses_dedicated_dir(&cluster.folder_name)
}

#[must_use]
pub fn shared_lock_key(bundle_name: &str, cluster_id: i64) -> String {
    format!("{bundle_name}@{cluster_id}")
}

pub(crate) fn lock_key(cluster: &oneclient_db::models::ClusterRow, bundle_name: &str) -> String {
    if shares_game_dir(cluster) {
        shared_lock_key(bundle_name, cluster.id)
    } else {
        bundle_name.to_string()
    }
}

#[must_use]
pub fn manifest_wanted(manifest: &ModpackManifest) -> Vec<WantedFile> {
    let mut wanted: Vec<WantedFile> = manifest
        .contents
        .files
        .iter()
        .map(|file| WantedFile {
            sha1: file_sha1(file).to_string(),
            package_id: file.kind.package_id(),
            version_id: file.kind.bundle_version_id(),
        })
        .collect();
    wanted.extend(manifest.contents.blocked.iter().map(|file| WantedFile {
        sha1: file.sha1.clone(),
        package_id: file.project_id.clone(),
        version_id: file.version_id.clone(),
    }));
    wanted
}

#[must_use]
pub fn separate_bundle_name(bundle_name: &str, taken: &HashSet<&str>) -> String {
    (2..)
        .map(|n| format!("{bundle_name}-{n}"))
        .find(|candidate| !taken.contains(candidate.as_str()))
        .unwrap_or_else(|| bundle_name.to_string())
}

#[must_use]
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    crate::bundles::compare_version_like(candidate, current).is_gt()
}

fn slug(text: &str) -> String {
    let slug = text
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "pack".to_string()
    } else {
        slug
    }
}

fn loose_lock_key(bundle_name: &str) -> String {
    format!("{bundle_name}:files")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModpackFormat {
    Modrinth,
    CurseForge,
}

#[derive(Debug, Clone)]
pub struct ModpackManifest {
    pub name: String,
    pub version: String,
    pub summary: Option<String>,
    pub mc_version: String,
    pub loader: GameLoader,
    pub loader_version: Option<String>,
    pub contents: ModpackContents,
    pub override_prefixes: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModpackContents {
    pub files: Vec<BundleFile>,
    pub direct: HashMap<String, ExternalFile>,
    pub optional: HashSet<String>,
    pub loose: Vec<LooseFile>,
    pub blocked: Vec<BlockedFile>,
    pub unresolved: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModpackSummary {
    pub mods: usize,
    pub resource_packs: usize,
    pub shaders: usize,
    pub other_files: usize,
    pub optional: usize,
    pub manual: usize,
    pub unresolved: usize,
    pub unverified: usize,
    pub download_bytes: u64,
}

impl ModpackManifest {
    #[must_use]
    pub fn summary(&self) -> ModpackSummary {
        let contents = &self.contents;
        let mut summary = ModpackSummary {
            other_files: contents.loose.len(),
            optional: contents.optional.len(),
            manual: contents.blocked.len(),
            unresolved: contents.unresolved.len(),
            ..ModpackSummary::default()
        };

        for file in &contents.files {
            match file.content_type() {
                ContentType::ResourcePack => summary.resource_packs += 1,
                ContentType::Shader => summary.shaders += 1,
                _ => summary.mods += 1,
            }
            summary.download_bytes += file.size;
        }
        summary.download_bytes += contents.loose.iter().map(|file| file.size).sum::<u64>();
        summary
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LooseFile {
    pub path: String,
    pub url: String,
    pub sha1: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedFile {
    pub project_id: String,
    pub version_id: String,
    pub project_name: String,
    pub file_name: String,
    pub path: String,
    pub sha1: String,
    pub size: u64,
    pub content_type: ContentType,
    pub page_url: Option<String>,
}

#[tracing::instrument(level = "debug")]
pub async fn detect_format(path: &Path) -> ContentResult<ModpackFormat> {
    if zip_entry(path, mrpack::INDEX_ENTRY).await?.is_some() {
        return Ok(ModpackFormat::Modrinth);
    }
    match zip_entry(path, curseforge::MANIFEST_ENTRY).await? {
        Some(bytes) if curseforge::is_modpack_manifest(&bytes) => Ok(ModpackFormat::CurseForge),
        _ => Err(PackageError::UnsupportedModpackFormat.into()),
    }
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn read_modpack(path: &Path, ctx: &ContentCtx) -> ContentResult<ModpackManifest> {
    if let Some(bytes) = zip_entry(path, mrpack::INDEX_ENTRY).await? {
        let mut manifest = mrpack::parse(&bytes)?;
        checker::add_checker_mods(path, &mut manifest, ctx).await;
        return Ok(manifest);
    }

    let bytes = zip_entry(path, curseforge::MANIFEST_ENTRY)
        .await?
        .ok_or(PackageError::UnsupportedModpackFormat)?;
    curseforge::resolve(&bytes, ctx).await
}

pub async fn read_modpack_header(path: &Path) -> ContentResult<(String, GameLoader)> {
    if let Some(bytes) = zip_entry(path, mrpack::INDEX_ENTRY).await? {
        let manifest = mrpack::parse(&bytes)?;
        return Ok((manifest.mc_version, manifest.loader));
    }

    let bytes = zip_entry(path, curseforge::MANIFEST_ENTRY)
        .await?
        .ok_or(PackageError::UnsupportedModpackFormat)?;
    curseforge::header(&bytes)
}

async fn zip_entry(path: &Path, entry: &str) -> ContentResult<Option<Vec<u8>>> {
    let file = tokio::fs::File::open(path).await?;
    match polyio::try_read_zip_entry_bytes(tokio::io::BufReader::new(file), entry).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(polyio::IOError::FileNotFoundInZip { .. }) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn file_sha1(file: &BundleFile) -> &str {
    match &file.kind {
        crate::bundles::BundleFileKind::Managed { sha1, .. } => sha1,
        crate::bundles::BundleFileKind::External { file, .. } => &file.sha1,
    }
}

fn file_name_of(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_lowercase()
}

fn is_reserved_windows_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" |
        "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" |
        "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    )
}

pub(crate) fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.starts_with('\\') || path.contains(':') {
        return false;
    }
    path.split(['/', '\\'])
        .all(|segment| {
            if segment.is_empty() || segment.ends_with(['.', ' ']) {
                return false;
            }
            if is_reserved_windows_name(segment.split('.').next().unwrap_or("")) {
                return false;
            }
            true
        })
}

pub(crate) fn is_safe_relative_path_with_base(path: &str, base: &std::path::Path) -> bool {
    if !is_safe_relative_path(path) {
        return false;
    }
    let full = match dunce::canonicalize(base.join(path)) {
        Ok(p) => p,
        Err(_) => return false,
    };
    let base_canonical = match dunce::canonicalize(base) {
        Ok(p) => p,
        Err(_) => return false,
    };
    full.starts_with(base_canonical)
}

fn tracked_folder(folder: &str) -> Option<ContentType> {
    match ContentType::from_folder_name(folder)? {
        content_type @ (ContentType::Mod | ContentType::ResourcePack | ContentType::Shader) => {
            Some(content_type)
        }
        _ => None,
    }
}

fn tracked_content_type(path: &str) -> Option<ContentType> {
    if path.contains('\\') || !is_safe_relative_path(path) {
        return None;
    }
    let (folder, file) = path.split_once('/')?;
    if file.is_empty() || file.contains('/') {
        return None;
    }
    tracked_folder(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traversal_and_absolute_paths_are_rejected() {
        assert!(is_safe_relative_path("mods/sodium.jar"));
        assert!(is_safe_relative_path("config/sodium/options.json"));
        assert!(!is_safe_relative_path("../mods/evil.jar"));
        assert!(!is_safe_relative_path("mods/../../evil.jar"));
        assert!(!is_safe_relative_path("/etc/passwd"));
        assert!(!is_safe_relative_path("\\Windows\\evil.dll"));
        assert!(!is_safe_relative_path("C:/Windows/evil.dll"));
        assert!(!is_safe_relative_path("mods//evil.jar"));
        assert!(!is_safe_relative_path(""));
        assert!(!is_safe_relative_path("./mods/a.jar"));
        assert!(!is_safe_relative_path(".. /evil.jar"));
        assert!(!is_safe_relative_path(".../evil.jar"));
        assert!(!is_safe_relative_path("mods/evil.jar."));
        assert!(!is_safe_relative_path("mods/evil.jar "));
        assert!(is_safe_relative_path(".minecraft/options.txt"));
    }

    #[test]
    fn imported_packs_get_their_own_bundle_name() {
        assert_eq!(
            imported_bundle_name(Some((ProviderId::Modrinth, "AANobbMI")), "Whatever"),
            "modpack:modrinth:AANobbMI"
        );
        assert_eq!(
            imported_bundle_name(None, "Better MC [FORGE] 1.20"),
            "modpack:file:better-mc-forge-1-20"
        );
        assert_eq!(imported_bundle_name(None, "✨"), "modpack:file:pack");
        assert!(is_imported_bundle("modpack:file:pack"));
        assert!(!is_imported_bundle(MODPACK_BUNDLE_NAME));
        assert_eq!(loose_lock_key(MODPACK_BUNDLE_NAME), "modpack:files");
    }

    #[test]
    fn only_top_level_content_files_are_tracked() {
        assert_eq!(tracked_content_type("mods/a.jar"), Some(ContentType::Mod));
        assert_eq!(
            tracked_content_type("resourcepacks/a.zip"),
            Some(ContentType::ResourcePack)
        );
        assert_eq!(
            tracked_content_type("shaderpacks/a.zip"),
            Some(ContentType::Shader)
        );
        assert_eq!(tracked_content_type("mods/sub/a.jar"), None);
        assert_eq!(tracked_content_type("config/a.json"), None);
        assert_eq!(tracked_content_type("datapacks/a.zip"), None);
        assert_eq!(tracked_content_type("a.jar"), None);
    }

    #[test]
    fn content_paths_that_could_leave_their_folder_are_not_tracked() {
        assert_eq!(tracked_content_type(r"mods/..\..\evil.jar"), None);
        assert_eq!(tracked_content_type(r"mods/C:\Users\evil.jar"), None);
        assert_eq!(tracked_content_type(r"mods/sub\evil.jar"), None);
        assert_eq!(tracked_content_type("mods/.."), None);
        assert_eq!(tracked_content_type("mods/C:evil.jar"), None);
        assert_eq!(tracked_content_type("../mods/evil.jar"), None);
        assert_eq!(
            tracked_content_type("mods/fine-1.0+mc.jar"),
            Some(ContentType::Mod)
        );
    }

    #[test]
    fn reserved_windows_names_are_rejected() {
        assert!(!is_safe_relative_path("mods/CON.jar"));
        assert!(!is_safe_relative_path("mods/PRN.txt"));
        assert!(!is_safe_relative_path("mods/AUX.log"));
        assert!(!is_safe_relative_path("mods/NUL.dat"));
        assert!(!is_safe_relative_path("mods/COM1.jar"));
        assert!(!is_safe_relative_path("mods/LPT1.bin"));
        assert!(!is_safe_relative_path("mods/con.jar"));
        assert!(!is_safe_relative_path("mods/prn.txt"));
        assert!(is_safe_relative_path("mods/normal.jar"));
    }

    #[test]
    fn canonicalization_blocks_traversal() {
        let base = std::path::Path::new("/tmp/base");
        assert!(is_safe_relative_path_with_base("mods/file.jar", base));
        assert!(!is_safe_relative_path_with_base("../evil.jar", base));
        assert!(!is_safe_relative_path_with_base("mods/../../evil.jar", base));
    }
}
