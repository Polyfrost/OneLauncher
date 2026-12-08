use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_common::search::normalize_query;
use oneclient_db::models::SeenStatus;

pub const DEFAULT_PAGE_SIZE: usize = 24;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchFilters {
    pub query: Option<String>,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
    pub content_type: Option<ContentType>,
    pub game_versions: Option<Vec<String>>,
    pub loaders: Option<Vec<GameLoader>>,
    pub categories: Option<Vec<String>>,
    pub sort: Option<SearchSort>,
    pub side: Option<SearchSide>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SearchSide {
    Client,
    Server,
    Both,
}

impl SearchSide {
    pub fn modrinth_facets(self) -> Vec<Vec<String>> {
        let groups: &[&[&str]] = match self {
            Self::Client => &[
                &["client_side:required"],
                &["server_side:optional", "server_side:unsupported"],
            ],
            Self::Server => &[
                &["server_side:required"],
                &["client_side:optional", "client_side:unsupported"],
            ],
            Self::Both => &[&["client_side:required"], &["server_side:required"]],
        };
        groups
            .iter()
            .map(|group| group.iter().map(|f| (*f).to_string()).collect())
            .collect()
    }
}

impl SearchFilters {
    /// Providers rank the raw string so " sodium " and "sodium" score differently
    #[must_use]
    pub fn normalized_query(&self) -> String {
        self.query
            .as_deref()
            .map(normalize_query)
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SearchSort {
    #[default]
    Relevance,
    Downloads,
    Newest,
    Updated,
}

impl SearchSort {
    pub fn modrinth_index(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Downloads => "downloads",
            Self::Newest => "newest",
            Self::Updated => "updated",
        }
    }

    pub fn curseforge_sort_field(self) -> u32 {
        match self {
            Self::Relevance => 1,
            Self::Downloads => 6,
            Self::Newest => 11,
            Self::Updated => 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page<T> {
    pub offset: usize,
    pub limit: usize,
    pub total: usize,
    pub items: Vec<T>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub id: String,
    pub slug: String,
    pub provider: ProviderId,
    pub content_type: ContentType,
    pub name: String,
    pub summary: String,
    pub author: String,
    pub icon_url: Option<String>,
    #[serde(default)]
    pub banner_url: Option<String>,
    pub downloads: u64,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub loaders: Vec<GameLoader>,
    pub game_versions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PackageBody {
    Url(String),
    Raw(String),
}

impl PackageBody {
    pub fn raw(markdown: impl AsRef<str>) -> Self {
        Self::Raw(crate::packages::markdown::normalize_markdown(
            markdown.as_ref(),
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectMember {
    pub name: String,
    pub role: String,
    pub url: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryImage {
    pub url: String,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
    pub title: Option<String>,
    #[serde(default)]
    pub featured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDetail {
    pub id: String,
    pub slug: String,
    pub provider: ProviderId,
    pub content_type: ContentType,
    pub name: String,
    pub summary: String,
    pub author: String,
    pub members: Vec<ProjectMember>,
    pub gallery: Vec<GalleryImage>,
    pub body: PackageBody,
    pub license: Option<String>,
    pub links: Vec<(String, String)>,
    pub version_ids: Vec<String>,
    pub game_versions: Vec<String>,
    pub loaders: Vec<GameLoader>,
    pub icon_url: Option<String>,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub downloads: u64,
}

impl ProjectDetail {
    /// Modrinth doesn't hand a url out so it's rebuilt from the slug CurseForge lists it as "Website"
    pub fn web_url(&self) -> Option<String> {
        match self.provider {
            ProviderId::Modrinth => Some(format!(
                "{}{}/{}",
                ProviderId::Modrinth.website(),
                self.content_type.modrinth_type(),
                self.slug
            )),
            ProviderId::CurseForge => self
                .links
                .iter()
                .find(|(label, _)| label == "Website")
                .map(|(_, url)| url.clone()),
            ProviderId::Local => None,
        }
    }
}

/// Where a version's changelog is shown on its provider
/// Modrinth resolves ids alone CurseForge needs the project page from [`ProjectDetail::web_url`]
pub fn version_web_url(
    provider: ProviderId,
    project_id: &str,
    version_id: &str,
    project_url: Option<&str>,
) -> Option<String> {
    match provider {
        ProviderId::Modrinth => Some(format!(
            "{}project/{project_id}/version/{version_id}",
            ProviderId::Modrinth.website()
        )),
        ProviderId::CurseForge => project_url
            .filter(|url| !url.is_empty())
            .map(|url| format!("{}/files/{version_id}", url.trim_end_matches('/'))),
        ProviderId::Local => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionSummary {
    pub version_id: String,
    pub project_id: String,
    pub name: String,
    pub version_number: String,
    pub published: DateTime<Utc>,
    pub release_type: ReleaseType,
    pub game_versions: Vec<String>,
    pub loaders: Vec<GameLoader>,
    pub downloads: u64,
    pub file_size: u64,
    #[serde(default)]
    pub dependencies: Vec<VersionDependency>,
    #[serde(default)]
    pub blocked: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseType {
    #[default]
    Release,
    Beta,
    Alpha,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionDetail {
    pub version_id: String,
    pub project_id: String,
    pub name: String,
    pub version_number: String,
    pub changelog: Option<String>,
    pub game_versions: Vec<String>,
    pub loaders: Vec<GameLoader>,
    pub published: DateTime<Utc>,
    pub downloads: u64,
    pub files: Vec<VersionFile>,
    /// Only [`DependencyKind::Required`] entries are pulled in automatically
    #[serde(default)]
    pub dependencies: Vec<VersionDependency>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DependencyKind {
    Required,
    Optional,
    Incompatible,
    Embedded,
}

impl DependencyKind {
    /// How the kind is stored in `provider_release_dependencies`. Spelled out
    /// rather than a discriminant so the table stays readable and a reordering
    /// of the enum cannot silently reinterpret every stored row.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::Incompatible => "incompatible",
            Self::Embedded => "embedded",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "required" => Some(Self::Required),
            "optional" => Some(Self::Optional),
            "incompatible" => Some(Self::Incompatible),
            "embedded" => Some(Self::Embedded),
            _ => None,
        }
    }
}

/// At least one id is set Modrinth may pin a version CurseForge only names the project
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionDependency {
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub kind: DependencyKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionFile {
    pub sha1: String,
    pub url: String,
    pub file_name: String,
    pub primary: bool,
    pub size: u64,
    pub fingerprint: Option<String>,
}

impl VersionDetail {
    pub fn primary_file(&self) -> Option<&VersionFile> {
        self.files.iter().find(|f| f.primary).or(self.files.first())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalFile {
    pub name: String,
    pub url: String,
    pub sha1: String,
    pub size: u64,
    pub content_type: ContentType,
}

#[derive(Debug, Clone)]
pub struct CachedArtifact {
    pub hash: String,
    pub content_type: ContentType,
    pub path: std::path::PathBuf,
    pub file_name: String,
    pub size_bytes: Option<u64>,
    pub release: Option<ProviderReleaseInfo>,
}

#[derive(Debug, Clone)]
pub struct ProviderReleaseInfo {
    pub provider: ProviderId,
    pub project_id: String,
    pub version_id: String,
    pub display_name: String,
    pub display_version: String,
    pub mc_versions: Vec<String>,
    pub loaders: Vec<GameLoader>,
}

pub type VersionLookup = HashMap<String, VersionDetail>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackage {
    pub hash: String,
    pub project_id: String,
    pub content_type: ContentType,
}
pub type ProviderVersionLookup = HashMap<String, (ProviderId, VersionDetail)>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkedArtifactInfo {
    pub hash: String,
    pub cluster_file_name: String,
    pub enabled: bool,
    pub content_type: ContentType,
    pub file_name: String,
    pub size_bytes: Option<u64>,
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub display_name: Option<String>,
    pub display_version: Option<String>,
    pub provider: Option<ProviderId>,
    /// Provider publish time RFC 3339
    pub published_at: Option<String>,
    #[serde(default)]
    pub targets: Vec<GameTarget>,
    /// When the file was added to the cluster RFC 3339
    pub added_at: Option<String>,
    /// Drives the new/updated badge in the package manager
    pub seen_status: SeenStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameTarget {
    #[serde(default)]
    pub mc_versions: Vec<String>,
    #[serde(default)]
    pub mc_loaders: Vec<GameLoader>,
}

impl GameTarget {
    pub(crate) fn is_known(&self) -> bool {
        !self.mc_versions.is_empty() || !self.mc_loaders.is_empty()
    }

    pub(crate) fn fits(&self, mc_version: &str, loader: GameLoader) -> bool {
        crate::packages::dependencies::supports_game_version(&self.mc_versions, mc_version)
            && (self.mc_loaders.is_empty()
                || self.mc_loaders.iter().any(|l| loader.compatible_with(*l)))
    }

    pub(crate) fn surely_fits(&self, mc_version: &str, loader: GameLoader) -> bool {
        !self.mc_versions.is_empty() && !self.mc_loaders.is_empty() && self.fits(mc_version, loader)
    }
}

impl LinkedArtifactInfo {
    #[must_use]
    pub fn fits_game(&self, mc_version: &str, loader: GameLoader) -> bool {
        self.content_type != ContentType::Mod
            || self.game_unknown()
            || self
                .targets
                .iter()
                .filter(|t| t.is_known())
                .any(|t| t.fits(mc_version, loader))
    }

    #[must_use]
    pub fn game_unknown(&self) -> bool {
        self.content_type == ContentType::Mod && !self.targets.iter().any(GameTarget::is_known)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked_for(
        content_type: ContentType,
        versions: &[&str],
        loaders: &[GameLoader],
    ) -> LinkedArtifactInfo {
        LinkedArtifactInfo {
            hash: "a".into(),
            cluster_file_name: "a.jar".into(),
            enabled: true,
            content_type,
            file_name: "a.jar".into(),
            size_bytes: None,
            project_id: Some("sodium".into()),
            version_id: Some("v1".into()),
            display_name: None,
            display_version: None,
            provider: Some(ProviderId::Modrinth),
            published_at: None,
            targets: vec![GameTarget {
                mc_versions: versions.iter().map(|v| (*v).to_string()).collect(),
                mc_loaders: loaders.to_vec(),
            }],
            added_at: None,
            seen_status: SeenStatus::Seen,
        }
    }

    #[test]
    fn a_mod_for_another_game_version_does_not_fit() {
        let info = linked_for(ContentType::Mod, &["1.21.4"], &[GameLoader::Fabric]);
        assert!(!info.fits_game("1.21.1", GameLoader::Fabric));
        assert!(info.fits_game("1.21.4", GameLoader::Fabric));
    }

    #[test]
    fn a_mod_for_another_loader_does_not_fit() {
        let info = linked_for(ContentType::Mod, &["1.21.1"], &[GameLoader::NeoForge]);
        assert!(!info.fits_game("1.21.1", GameLoader::Fabric));
    }

    #[test]
    fn a_modded_loader_build_does_not_fit_vanilla() {
        let info = linked_for(ContentType::Mod, &["1.21.1"], &[GameLoader::Fabric]);
        assert!(!info.fits_game("1.21.1", GameLoader::Vanilla));
    }

    #[test]
    fn a_fabric_mod_fits_quilt() {
        let info = linked_for(ContentType::Mod, &["1.21.1"], &[GameLoader::Fabric]);
        assert!(info.fits_game("1.21.1", GameLoader::Quilt));
    }

    #[test]
    fn version_and_loader_must_come_from_the_same_release() {
        let mut info = linked_for(ContentType::Mod, &["1.20.1"], &[GameLoader::Fabric]);
        info.targets.push(GameTarget {
            mc_versions: vec!["1.21.1".into()],
            mc_loaders: vec![GameLoader::NeoForge],
        });
        assert!(!info.fits_game("1.21.1", GameLoader::Fabric));
        assert!(info.fits_game("1.21.1", GameLoader::NeoForge));
    }

    #[test]
    fn a_release_without_targets_does_not_hide_a_known_one() {
        let mut info = linked_for(ContentType::Mod, &["1.20.1"], &[GameLoader::Fabric]);
        info.targets.push(GameTarget::default());
        assert!(!info.game_unknown());
        assert!(!info.fits_game("1.21.1", GameLoader::Fabric));
    }

    #[test]
    fn unknown_targets_and_non_mods_always_fit() {
        assert!(linked_for(ContentType::Mod, &[], &[]).fits_game("1.21.1", GameLoader::Fabric));
        assert!(
            linked_for(ContentType::ResourcePack, &["1.20.1"], &[])
                .fits_game("1.21.1", GameLoader::Fabric)
        );
    }

    #[test]
    fn modrinth_version_page_needs_only_ids() {
        assert_eq!(
            version_web_url(ProviderId::Modrinth, "AANobbMI", "NM9w06Kr", None).as_deref(),
            Some("https://modrinth.com/project/AANobbMI/version/NM9w06Kr")
        );
    }

    #[test]
    fn curseforge_version_page_hangs_off_the_project_page() {
        let page = "https://www.curseforge.com/minecraft/mc-mods/jei/";
        assert_eq!(
            version_web_url(ProviderId::CurseForge, "238222", "5101366", Some(page)).as_deref(),
            Some("https://www.curseforge.com/minecraft/mc-mods/jei/files/5101366")
        );
        assert_eq!(
            version_web_url(ProviderId::CurseForge, "238222", "5101366", None),
            None
        );
    }

    #[test]
    fn client_side_filter_excludes_mods_that_need_the_server() {
        assert_eq!(
            SearchSide::Client.modrinth_facets(),
            vec![
                vec!["client_side:required".to_string()],
                vec![
                    "server_side:optional".to_string(),
                    "server_side:unsupported".to_string()
                ],
            ]
        );
        assert_eq!(
            SearchSide::Both.modrinth_facets(),
            vec![
                vec!["client_side:required".to_string()],
                vec!["server_side:required".to_string()],
            ]
        );
    }
}
