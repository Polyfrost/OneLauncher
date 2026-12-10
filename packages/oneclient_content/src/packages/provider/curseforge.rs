use std::collections::HashMap;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Deserialize;
use url::Url;

use super::PackageProvider;
use super::http::fetch_json;
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::PackageError;
use crate::packages::dependencies::base_game_version;
use crate::packages::file_identity::FileIdentity;
use crate::packages::types::{
    DependencyKind, GalleryImage, InstalledPackage, PackageBody, Page, ProjectDetail,
    ProjectMember, ProjectSummary, ReleaseType, SearchFilters, VersionDependency, VersionDetail,
    VersionFile, VersionLookup, VersionSummary,
};
use oneclient_common::constants::{CURSEFORGE_API_URL, CURSEFORGE_GAME_ID};
use oneclient_common::domain::{ContentType, GameLoader, ProviderId};

pub struct CurseForgeProvider;

#[derive(Deserialize)]
struct CfCategory {
    id: u32,
    name: String,
}

async fn fetch_categories(class_id: u32, ctx: &ContentCtx) -> ContentResult<Vec<CfCategory>> {
    let mut url = Url::parse(&api_url("/categories"))?;
    url.query_pairs_mut()
        .append_pair("gameId", &CURSEFORGE_GAME_ID.to_string())
        .append_pair("classId", &class_id.to_string());
    let response: CfData<Vec<CfCategory>> =
        fetch_json(&ctx.net, Method::GET, url.as_str(), None).await?;
    Ok(response.data)
}

/// CurseForge only looks projects up by number, a slug is unique per class so it goes through search
async fn find_by_slug(slug: &str, ctx: &ContentCtx) -> ContentResult<ProjectDetail> {
    let mut url = Url::parse(&api_url("/mods/search"))?;
    url.query_pairs_mut()
        .append_pair("gameId", &CURSEFORGE_GAME_ID.to_string())
        .append_pair("slug", slug);
    let response: CfPaged<Vec<CfMod>> =
        fetch_json(&ctx.net, Method::GET, url.as_str(), None).await?;
    let mut found = response.data;
    match found.len() {
        0 => Err(PackageError::NotFound(slug.to_string()).into()),
        1 => Ok(found.remove(0).into_detail()),
        _ => Err(PackageError::AmbiguousSlug(
            slug.to_string(),
            found
                .into_iter()
                .map(|m| {
                    format!(
                        "cf:{} {} ({})",
                        m.id,
                        m.name,
                        cf_class_to_type(m.class_id).modrinth_type()
                    )
                })
                .collect::<Vec<_>>()
                .join(", "),
        )
        .into()),
    }
}

#[inline(always)]
fn api_url(path: &str) -> String {
    format!("{CURSEFORGE_API_URL}{path}")
}

#[async_trait::async_trait]
impl PackageProvider for CurseForgeProvider {
    fn id(&self) -> ProviderId {
        ProviderId::CurseForge
    }

    #[tracing::instrument(level = "debug", skip(self, filters, ctx))]
    async fn search(
        &self,
        filters: &SearchFilters,
        ctx: &ContentCtx,
    ) -> ContentResult<Page<ProjectSummary>> {
        tracing::debug!(query = ?filters.query, "searching curseforge");
        let mut url = Url::parse(&api_url("/mods/search"))?;
        let class_id = filters
            .content_type
            .map(cf_class_id)
            .unwrap_or(CfClass::Mod as u32);

        let category_ids: Vec<u32> = match filters.categories.as_deref() {
            Some(names) if !names.is_empty() && names.len() <= 10 => {
                fetch_categories(class_id, ctx)
                    .await?
                    .into_iter()
                    .filter(|c| names.contains(&c.name))
                    .map(|c| c.id)
                    .collect()
            }
            _ => Vec::new(),
        };

        {
            let mut params = url.query_pairs_mut();
            params.append_pair("gameId", &CURSEFORGE_GAME_ID.to_string());
            params.append_pair("classId", &class_id.to_string());
            params.append_pair(
                "pageSize",
                &filters
                    .limit
                    .unwrap_or(super::super::types::DEFAULT_PAGE_SIZE)
                    .to_string(),
            );
            params.append_pair("index", &filters.offset.unwrap_or(0).to_string());
            params.append_pair(
                "sortField",
                &filters
                    .sort
                    .unwrap_or_default()
                    .curseforge_sort_field()
                    .to_string(),
            );
            params.append_pair("sortOrder", "desc");
            let query = filters.normalized_query();
            if !query.is_empty() {
                params.append_pair("searchFilter", &query);
            }
            if let Some(v) = filters.game_versions.as_ref().and_then(|v| v.first()) {
                params.append_pair("gameVersion", v);
            }
            if let Some(loader) = filters
                .loaders
                .as_ref()
                .and_then(|l| l.first())
                .and_then(|l| cf_loader_type(*l))
            {
                params.append_pair("modLoaderType", &loader.to_string());
            }
            if !category_ids.is_empty() {
                params.append_pair(
                    "categoryIds",
                    &serde_json::to_string(&category_ids).unwrap_or_default(),
                );
            }
        }

        let response: CfPaged<Vec<CfMod>> =
            fetch_json(&ctx.net, Method::GET, url.as_str(), None).await?;

        Ok(Page {
            offset: response.pagination.index,
            limit: response.pagination.page_size,
            total: response.pagination.total_count,
            items: response
                .data
                .into_iter()
                .map(ProjectSummary::from)
                .collect(),
        })
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    async fn get_project(
        &self,
        project_id: &str,
        ctx: &ContentCtx,
    ) -> ContentResult<ProjectDetail> {
        if project_id.is_empty() {
            return Err(PackageError::NotFound(String::new()).into());
        }
        if !project_id.bytes().all(|b| b.is_ascii_digit()) {
            return find_by_slug(project_id, ctx).await;
        }
        let response: CfData<CfMod> = fetch_json(
            &ctx.net,
            Method::GET,
            &api_url(&format!("/mods/{project_id}")),
            None,
        )
        .await?;
        Ok(response.data.into_detail())
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    async fn get_project_with_body(
        &self,
        project_id: &str,
        ctx: &ContentCtx,
    ) -> ContentResult<ProjectDetail> {
        let mut detail = self.get_project(project_id, ctx).await?;
        detail.body = fetch_body(project_id, &detail, ctx).await;
        Ok(detail)
    }

    #[tracing::instrument(level = "debug", skip(self, project_ids, ctx))]
    async fn get_projects(
        &self,
        project_ids: &[String],
        ctx: &ContentCtx,
    ) -> ContentResult<Vec<ProjectDetail>> {
        let mod_ids: Vec<u32> = project_ids.iter().filter_map(|s| s.parse().ok()).collect();
        let body = serde_json::json!({ "modIds": mod_ids });
        let response: CfData<Vec<CfMod>> =
            fetch_json(&ctx.net, Method::POST, &api_url("/mods"), Some(body)).await?;
        Ok(response.data.into_iter().map(CfMod::into_detail).collect())
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    async fn list_versions(
        &self,
        project_id: &str,
        game_version: Option<&str>,
        loader: Option<GameLoader>,
        offset: usize,
        limit: usize,
        ctx: &ContentCtx,
    ) -> ContentResult<Page<VersionSummary>> {
        let mut url = Url::parse(&api_url(&format!("/mods/{project_id}/files")))?;
        {
            let mut params = url.query_pairs_mut();
            params.append_pair("pageSize", &limit.min(MAX_PAGE_SIZE).to_string());
            if let Some(v) = game_version {
                params.append_pair("gameVersion", v);
            }
            if let Some(t) = loader.and_then(cf_loader_type) {
                params.append_pair("modLoaderType", &t.to_string());
            }
        }
        let (files, total) = read_files(offset, limit, |index| {
            let mut page_url = url.clone();
            page_url
                .query_pairs_mut()
                .append_pair("index", &index.to_string());
            fetch_json::<CfPaged<Vec<CfFile>>>(&ctx.net, Method::GET, page_url, None)
        })
        .await?;
        let items = files.into_iter().map(VersionSummary::from).collect();

        Ok(Page {
            offset,
            limit,
            total,
            items,
        })
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    async fn list_categories(
        &self,
        content_type: ContentType,
        ctx: &ContentCtx,
    ) -> ContentResult<Vec<String>> {
        Ok(fetch_categories(cf_class_id(content_type), ctx)
            .await?
            .into_iter()
            .map(|c| c.name)
            .collect())
    }

    #[tracing::instrument(level = "debug", skip(self, ctx))]
    async fn get_version(
        &self,
        project_id: &str,
        version_id: &str,
        ctx: &ContentCtx,
    ) -> ContentResult<VersionDetail> {
        let response: CfData<CfFile> = fetch_json(
            &ctx.net,
            Method::GET,
            &api_url(&format!("/mods/{project_id}/files/{version_id}")),
            None,
        )
        .await?;
        Ok(response.data.into())
    }

    #[tracing::instrument(level = "debug", skip(self, version_ids, ctx))]
    async fn get_versions(
        &self,
        version_ids: &[String],
        ctx: &ContentCtx,
    ) -> ContentResult<Vec<VersionDetail>> {
        let file_ids: Vec<u32> = version_ids.iter().filter_map(|s| s.parse().ok()).collect();
        let body = serde_json::json!({ "fileIds": file_ids });
        let response: CfData<Vec<CfFile>> =
            fetch_json(&ctx.net, Method::POST, &api_url("/mods/files"), Some(body)).await?;
        Ok(response.data.into_iter().map(Into::into).collect())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn lookup_versions(
        &self,
        identities: &[FileIdentity],
        ctx: &ContentCtx,
    ) -> ContentResult<VersionLookup> {
        let mut out = HashMap::new();

        let with_fingerprint: Vec<(&FileIdentity, u32)> = identities
            .iter()
            .filter_map(|id| id.cf_fingerprint.map(|fp| (id, fp)))
            .collect();

        if with_fingerprint.is_empty() {
            return Ok(out);
        }

        let nums: Vec<u32> = with_fingerprint.iter().map(|(_, fp)| *fp).collect();
        let body = serde_json::json!({ "fingerprints": nums });

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Response {
            exact_matches: Vec<FingerprintMatch>,
        }
        #[derive(Deserialize)]
        struct FingerprintMatch {
            file: CfFile,
        }

        let response: CfData<Response> = fetch_json(
            &ctx.net,
            Method::POST,
            &api_url(&format!("/fingerprints/{CURSEFORGE_GAME_ID}")),
            Some(body),
        )
        .await?;

        for m in response.data.exact_matches {
            let version: VersionDetail = m.file.clone().into();
            let file_sha1 = version
                .files
                .first()
                .map(|f| polyio::normalize_hash(&f.sha1));

            let fp = m.file.file_fingerprint;

            for (identity, expected_fp) in &with_fingerprint {
                if is_same_file(file_sha1.as_deref(), fp, &identity.sha1, *expected_fp) {
                    out.insert(identity.sha1.clone(), version.clone());
                }
            }
        }

        Ok(out)
    }

    #[tracing::instrument(level = "debug", skip(self, packages, ctx))]
    async fn latest_for_game_version(
        &self,
        packages: &[InstalledPackage],
        mc_version: &str,
        loader: GameLoader,
        ctx: &ContentCtx,
    ) -> ContentResult<HashMap<String, VersionDetail>> {
        let mod_ids: Vec<u32> = packages
            .iter()
            .filter_map(|package| package.project_id.parse().ok())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        if mod_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let response: CfData<Vec<CfModFiles>> = fetch_json(
            &ctx.net,
            Method::POST,
            &api_url("/mods"),
            Some(serde_json::json!({ "modIds": mod_ids })),
        )
        .await?;
        let indexes: HashMap<String, Vec<CfFileIndex>> = response
            .data
            .into_iter()
            .map(|entry| (entry.id.to_string(), entry.latest_files_indexes))
            .collect();

        let mut picks: Vec<(String, u32)> = Vec::new();
        for package in packages {
            let Some(files) = indexes.get(&package.project_id) else {
                continue;
            };
            if let Some(file_id) = pick_file_index(files, package.content_type, mc_version, loader)
            {
                picks.push((package.hash.clone(), file_id));
            }
        }
        if picks.is_empty() {
            return Ok(HashMap::new());
        }

        let file_ids: Vec<String> = picks
            .iter()
            .map(|(_, file_id)| file_id.to_string())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        let versions: HashMap<String, VersionDetail> = self
            .get_versions(&file_ids, ctx)
            .await?
            .into_iter()
            .map(|version| (version.version_id.clone(), version))
            .collect();

        Ok(picks
            .into_iter()
            .filter_map(|(hash, file_id)| {
                versions
                    .get(&file_id.to_string())
                    .map(|version| (hash, version.clone()))
            })
            .collect())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfModFiles {
    id: u32,
    #[serde(default)]
    latest_files_indexes: Vec<CfFileIndex>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfFileIndex {
    game_version: String,
    file_id: u32,
    release_type: u8,
    #[serde(default)]
    mod_loader: Option<u8>,
}

fn pick_file_index(
    files: &[CfFileIndex],
    content_type: ContentType,
    mc_version: &str,
    loader: GameLoader,
) -> Option<u32> {
    let wanted = base_game_version(mc_version);
    let loader_fits = |index: &CfFileIndex| {
        if content_type != ContentType::Mod || !loader.is_modded() {
            return true;
        }
        index
            .mod_loader
            .and_then(|raw| cf_loader_to_game(CfLoader::from(raw)))
            .is_some_and(|other| loader.compatible_with(other))
    };

    let fitting: Vec<&CfFileIndex> = files
        .iter()
        .filter(|index| base_game_version(&index.game_version) == wanted)
        .filter(|index| loader_fits(index))
        .collect();

    fitting
        .iter()
        .filter(|index| index.release_type == 1)
        .map(|index| index.file_id)
        .max()
        .or_else(|| fitting.iter().map(|index| index.file_id).max())
}

#[derive(Deserialize)]
struct CfData<T> {
    data: T,
}

#[derive(Deserialize)]
struct CfPaged<T> {
    data: T,
    pagination: CfPagination,
}

#[tracing::instrument(level = "debug", skip(detail, ctx))]
async fn fetch_body(project_id: &str, detail: &ProjectDetail, ctx: &ContentCtx) -> PackageBody {
    let fallback = || {
        detail
            .web_url()
            .map(PackageBody::Url)
            .unwrap_or_else(|| PackageBody::Raw(String::new()))
    };

    let response: Result<CfData<String>, _> = fetch_json(
        &ctx.net,
        Method::GET,
        &api_url(&format!("/mods/{project_id}/description")),
        None,
    )
    .await;

    match response {
        Ok(response) => match html_to_markdown(&response.data) {
            Some(markdown) => PackageBody::raw(markdown),
            None => fallback(),
        },
        Err(err) => {
            tracing::warn!(project_id, %err, "failed to fetch curseforge description");
            fallback()
        }
    }
}

fn html_to_markdown(html: &str) -> Option<String> {
    let markdown = htmd::convert(html).ok()?;
    let markdown = markdown.trim();

    (!markdown.is_empty()).then(|| absolutize_links(markdown))
}

fn absolutize_links(markdown: &str) -> String {
    markdown
        .replace(
            "](/linkout?remoteUrl=",
            "](https://www.curseforge.com/linkout?remoteUrl=",
        )
        .replace("](/", "](https://www.curseforge.com/")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfPagination {
    index: usize,
    page_size: usize,
    total_count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfMod {
    id: u32,
    name: String,
    slug: String,
    summary: String,
    download_count: u64,
    date_created: DateTime<Utc>,
    date_modified: DateTime<Utc>,
    #[serde(default)]
    logo: Option<CfLogo>,
    #[serde(default)]
    authors: Vec<CfAuthor>,
    #[serde(default)]
    links: Option<CfLinks>,
    #[serde(default)]
    screenshots: Vec<CfScreenshot>,
    class_id: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfScreenshot {
    url: String,
    #[serde(default)]
    thumbnail_url: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfLogo {
    #[serde(default)]
    thumbnail_url: Option<String>,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
struct CfAuthor {
    name: String,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfLinks {
    #[serde(default)]
    website_url: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    issues_url: Option<String>,
    #[serde(default)]
    wiki_url: Option<String>,
}

fn cf_links(links: &CfLinks) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (label, url) in [
        ("Website", &links.website_url),
        ("Source", &links.source_url),
        ("Issues", &links.issues_url),
        ("Wiki", &links.wiki_url),
    ] {
        if let Some(url) = url.as_ref().filter(|u| !u.is_empty()) {
            out.push((label.to_string(), url.clone()));
        }
    }
    out
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfFile {
    id: u32,
    mod_id: u32,
    display_name: String,
    file_name: String,
    release_type: u8,
    file_date: DateTime<Utc>,
    download_count: u64,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    mod_loaders: Vec<CfLoader>,
    #[serde(default)]
    hashes: Vec<CfHash>,
    file_fingerprint: u32,
    #[serde(default)]
    download_url: Option<String>,
    file_length: u64,
    #[serde(default)]
    dependencies: Vec<CfDependency>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfDependency {
    mod_id: u32,
    relation_type: u8,
}

impl From<CfDependency> for VersionDependency {
    fn from(d: CfDependency) -> Self {
        Self {
            project_id: Some(d.mod_id.to_string()),
            version_id: None,
            // CF relationType 1 embedded 2 optional 3 required 4 tool 5 incompatible 6 include
            kind: match d.relation_type {
                3 => DependencyKind::Required,
                5 => DependencyKind::Incompatible,
                1 | 6 => DependencyKind::Embedded,
                _ => DependencyKind::Optional,
            },
        }
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(from = "u8")]
enum CfLoader {
    Forge = 1,
    Cauldron = 2,
    #[allow(dead_code)]
    LiteLoader = 3,
    Fabric = 4,
    Quilt = 5,
    NeoForge = 6,
}

#[derive(Clone, Deserialize)]
struct CfHash {
    value: String,
    #[serde(rename = "algo")]
    algorithm: u8,
}

#[derive(Deserialize)]
#[serde(from = "u32")]
enum CfClass {
    Mod = 6,
    ResourcePack = 12,
    DataPack = 6945,
    Shader = 6552,
    Modpack = 4471,
}

impl From<CfMod> for ProjectSummary {
    fn from(m: CfMod) -> Self {
        Self {
            id: m.id.to_string(),
            slug: m.slug,
            provider: ProviderId::CurseForge,
            content_type: cf_class_to_type(m.class_id),
            name: m.name,
            summary: m.summary,
            author: m
                .authors
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_default(),
            icon_url: m
                .logo
                .and_then(|l| l.thumbnail_url.or(l.url))
                .filter(|s| !s.is_empty()),
            banner_url: m
                .screenshots
                .into_iter()
                .next()
                .map(|s| s.thumbnail_url.filter(|t| !t.is_empty()).unwrap_or(s.url))
                .filter(|s| !s.is_empty()),
            downloads: m.download_count,
            created: m.date_created,
            updated: m.date_modified,
            loaders: Vec::new(),
            game_versions: Vec::new(),
        }
    }
}

impl CfMod {
    fn into_detail(self) -> ProjectDetail {
        ProjectDetail {
            id: self.id.to_string(),
            slug: self.slug,
            provider: ProviderId::CurseForge,
            content_type: cf_class_to_type(self.class_id),
            name: self.name.clone(),
            summary: self.summary,
            author: self
                .authors
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_default(),
            members: self
                .authors
                .iter()
                .map(|a| ProjectMember {
                    name: a.name.clone(),
                    role: "Author".to_string(),
                    url: a.url.clone(),
                    avatar_url: None,
                })
                .collect(),
            gallery: self
                .screenshots
                .into_iter()
                .map(|s| GalleryImage {
                    url: s.url,
                    thumbnail_url: s.thumbnail_url.filter(|t| !t.is_empty()),
                    title: s.title.filter(|t| !t.is_empty()),
                    featured: false,
                })
                .collect(),
            license: None,
            links: self.links.as_ref().map(cf_links).unwrap_or_default(),
            body: PackageBody::Raw(String::new()),
            version_ids: Vec::new(),
            game_versions: Vec::new(),
            loaders: Vec::new(),
            icon_url: self
                .logo
                .and_then(|l| l.thumbnail_url.or(l.url))
                .filter(|s| !s.is_empty()),
            created: self.date_created,
            updated: self.date_modified,
            downloads: self.download_count,
        }
    }
}

fn loader_from_name(name: &str) -> Option<GameLoader> {
    match name.trim().to_ascii_lowercase().as_str() {
        "forge" => Some(GameLoader::Forge),
        "neoforge" => Some(GameLoader::NeoForge),
        "fabric" => Some(GameLoader::Fabric),
        "quilt" => Some(GameLoader::Quilt),
        _ => None,
    }
}

fn split_loaders(
    game_versions: Vec<String>,
    mod_loaders: &[CfLoader],
) -> (Vec<String>, Vec<GameLoader>) {
    let mut loaders: Vec<GameLoader> = mod_loaders
        .iter()
        .filter_map(|l| cf_loader_to_game(*l))
        .collect();
    let mut versions = Vec::with_capacity(game_versions.len());
    for version in game_versions {
        match loader_from_name(&version) {
            Some(loader) => {
                if !loaders.contains(&loader) {
                    loaders.push(loader);
                }
            }
            None => versions.push(version),
        }
    }
    loaders.sort_by_key(|loader| *loader as u8);
    (versions, loaders)
}

impl From<CfFile> for VersionSummary {
    fn from(f: CfFile) -> Self {
        let (game_versions, loaders) = split_loaders(f.game_versions, &f.mod_loaders);
        VersionSummary {
            version_id: f.id.to_string(),
            project_id: f.mod_id.to_string(),
            name: f.display_name,
            version_number: f.file_name,
            published: f.file_date,
            release_type: match f.release_type {
                2 => ReleaseType::Beta,
                3 => ReleaseType::Alpha,
                _ => ReleaseType::Release,
            },
            game_versions,
            loaders,
            downloads: f.download_count,
            file_size: f.file_length,
            dependencies: f.dependencies.into_iter().map(Into::into).collect(),
            blocked: f.download_url.is_none(),
        }
    }
}

impl From<CfFile> for VersionDetail {
    fn from(f: CfFile) -> Self {
        let (game_versions, loaders) = split_loaders(f.game_versions, &f.mod_loaders);
        let sha1 = f
            .hashes
            .iter()
            .find(|h| h.algorithm == 1)
            .map(|h| h.value.clone())
            .unwrap_or_default();

        VersionDetail {
            version_id: f.id.to_string(),
            project_id: f.mod_id.to_string(),
            name: f.display_name,
            version_number: f.file_name.clone(),
            changelog: None,
            game_versions,
            loaders,
            published: f.file_date,
            downloads: f.download_count,
            files: vec![VersionFile {
                sha1,
                url: f.download_url.unwrap_or_default(),
                file_name: f.file_name,
                primary: true,
                size: f.file_length,
                fingerprint: Some(f.file_fingerprint.to_string()),
            }],
            dependencies: f.dependencies.into_iter().map(Into::into).collect(),
        }
    }
}

fn is_same_file(
    file_sha1: Option<&str>,
    file_fingerprint: u32,
    sha1: &str,
    fingerprint: u32,
) -> bool {
    match file_sha1.filter(|file_sha1| !file_sha1.is_empty()) {
        Some(file_sha1) => file_sha1 == sha1,
        None => file_fingerprint == fingerprint,
    }
}

fn cf_class_id(t: ContentType) -> u32 {
    match t {
        ContentType::Mod => 6,
        ContentType::ResourcePack => 12,
        ContentType::DataPack => 6945,
        ContentType::Shader => 6552,
        ContentType::Modpack => 4471,
        ContentType::World => 6,
    }
}

fn cf_class_to_type(class_id: u32) -> ContentType {
    match CfClass::from(class_id) {
        CfClass::ResourcePack => ContentType::ResourcePack,
        CfClass::DataPack => ContentType::DataPack,
        CfClass::Shader => ContentType::Shader,
        CfClass::Modpack => ContentType::Modpack,
        CfClass::Mod => ContentType::Mod,
    }
}

impl From<u8> for CfLoader {
    fn from(value: u8) -> Self {
        match value {
            1 => Self::Forge,
            2 => Self::Cauldron,
            3 => Self::LiteLoader,
            4 => Self::Fabric,
            5 => Self::Quilt,
            6 => Self::NeoForge,
            _ => Self::Cauldron,
        }
    }
}

impl From<u32> for CfClass {
    fn from(value: u32) -> Self {
        match value {
            6 => Self::Mod,
            12 => Self::ResourcePack,
            6945 => Self::DataPack,
            6552 => Self::Shader,
            4471 => Self::Modpack,
            _ => Self::Mod,
        }
    }
}

fn cf_loader_to_game(loader: CfLoader) -> Option<GameLoader> {
    match loader {
        CfLoader::Forge => Some(GameLoader::Forge),
        CfLoader::Fabric => Some(GameLoader::Fabric),
        CfLoader::Quilt => Some(GameLoader::Quilt),
        CfLoader::NeoForge => Some(GameLoader::NeoForge),
        _ => None,
    }
}

fn cf_loader_type(loader: GameLoader) -> Option<u8> {
    match loader {
        GameLoader::Forge => Some(1),
        GameLoader::Fabric => Some(4),
        GameLoader::Quilt => Some(5),
        GameLoader::NeoForge => Some(6),
        _ => None,
    }
}

const MAX_PAGE_SIZE: usize = 50;
const MAX_RESULT_WINDOW: usize = 10_000;

async fn read_files<T, E, F>(
    offset: usize,
    limit: usize,
    mut fetch: impl FnMut(usize) -> F,
) -> Result<(Vec<T>, usize), E>
where
    F: Future<Output = Result<CfPaged<Vec<T>>, E>>,
{
    let page_size = limit.min(MAX_PAGE_SIZE);
    let mut files: Vec<T> = Vec::new();
    let mut index = offset;
    let total = loop {
        let page = fetch(index).await?;
        let total = page.pagination.total_count.min(MAX_RESULT_WINDOW);
        let received = page.data.len();
        index += received;
        files.extend(page.data);
        if received == 0
            || index >= total
            || files.len() >= limit
            || index + page_size > MAX_RESULT_WINDOW
        {
            break total;
        }
    };
    files.truncate(limit);
    Ok((files, total))
}

#[cfg(test)]
mod tests {

    use super::*;

    async fn read(
        offset: usize,
        limit: usize,
        total_count: usize,
        fails_at: Option<usize>,
    ) -> (Result<(Vec<usize>, usize), String>, Vec<usize>) {
        let page_size = limit.min(MAX_PAGE_SIZE);
        let mut requested = Vec::new();
        let result = read_files(offset, limit, |index| {
            requested.push(index);
            std::future::ready(if fails_at == Some(index) {
                Err("timed out".to_string())
            } else {
                Ok(CfPaged {
                    data: (index..total_count.min(index + page_size)).collect(),
                    pagination: CfPagination {
                        index,
                        page_size,
                        total_count,
                    },
                })
            })
        })
        .await;
        (result, requested)
    }

    #[tokio::test]
    async fn file_lists_read_the_pages_the_caller_asked_for() {
        let (all, requested) = read(0, usize::MAX, 120, None).await;
        assert_eq!(all, Ok(((0..120).collect(), 120)));
        assert_eq!(requested, [0, 50, 100]);

        let (page, requested) = read(60, 20, 120, None).await;
        assert_eq!(page, Ok(((60..80).collect(), 120)));
        assert_eq!(requested, [60]);

        let (window, requested) = read(0, 75, 120, None).await;
        assert_eq!(window, Ok(((0..75).collect(), 120)));
        assert_eq!(requested, [0, 50]);

        let (empty, _) = read(0, 20, 0, None).await;
        assert_eq!(empty, Ok((Vec::new(), 0)));

        let (capped, requested) = read(0, usize::MAX, 20_000, None).await;
        assert_eq!(capped, Ok(((0..10_000).collect(), 10_000)));
        assert_eq!(requested.last(), Some(&9_950));
    }

    #[tokio::test]
    async fn a_failed_page_fails_the_whole_list() {
        let (later, _) = read(0, usize::MAX, 120, Some(100)).await;
        assert!(later.is_err());

        let (failed, _) = read(0, usize::MAX, 120, Some(0)).await;
        assert!(failed.is_err());
    }

    #[test]
    fn a_fingerprint_match_needs_the_sha1_to_agree() {
        assert!(is_same_file(Some("aaa"), 7, "aaa", 7));
        assert!(is_same_file(Some("aaa"), 1, "aaa", 7));
        assert!(!is_same_file(Some("bbb"), 7, "aaa", 7));
        assert!(is_same_file(Some(""), 7, "aaa", 7));
        assert!(is_same_file(None, 7, "aaa", 7));
        assert!(!is_same_file(None, 1, "aaa", 7));
    }

    /// relationType is a bare number
    /// a mismap quietly turns required libraries into optional ones
    #[test]
    fn loader_names_in_game_versions_become_loaders() {
        let raw = serde_json::json!({
            "id": 1,
            "modId": 2,
            "displayName": "Pack",
            "fileName": "pack.zip",
            "releaseType": 1,
            "fileDate": "2025-01-01T00:00:00Z",
            "downloadCount": 10,
            "gameVersions": ["1.20.1", "Forge", "NeoForge", "Client"],
            "hashes": [],
            "fileFingerprint": 123,
            "fileLength": 100
        });

        let version: VersionSummary = serde_json::from_value::<CfFile>(raw)
            .expect("curseforge file")
            .into();

        assert_eq!(version.game_versions, ["1.20.1", "Client"]);
        assert_eq!(version.loaders, [GameLoader::Forge, GameLoader::NeoForge]);
    }

    #[test]
    fn loaders_come_out_in_the_same_order_whatever_the_response_order() {
        let (_, forward) = split_loaders(
            vec!["1.20.1".into(), "Forge".into(), "NeoForge".into()],
            &[],
        );
        let (_, backward) = split_loaders(
            vec!["NeoForge".into(), "1.20.1".into(), "Forge".into()],
            &[],
        );
        assert_eq!(forward, backward);
    }

    #[test]
    fn file_carries_its_dependencies() {
        let raw = serde_json::json!({
            "id": 1,
            "modId": 2,
            "displayName": "Sodium",
            "fileName": "sodium.jar",
            "releaseType": 1,
            "fileDate": "2025-01-01T00:00:00Z",
            "downloadCount": 10,
            "gameVersions": ["1.21.4"],
            "modLoaders": [],
            "hashes": [],
            "fileFingerprint": 123,
            "downloadUrl": "https://example.invalid/sodium.jar",
            "fileLength": 100,
            "dependencies": [
                {"modId": 10, "relationType": 3},
                {"modId": 11, "relationType": 2},
                {"modId": 12, "relationType": 5},
                {"modId": 13, "relationType": 1}
            ]
        });

        let version: VersionDetail = serde_json::from_value::<CfFile>(raw)
            .expect("curseforge file")
            .into();

        assert_eq!(
            version.dependencies[0],
            VersionDependency {
                project_id: Some("10".into()),
                version_id: None,
                kind: DependencyKind::Required,
            }
        );
        assert_eq!(version.dependencies[1].kind, DependencyKind::Optional);
        assert_eq!(version.dependencies[2].kind, DependencyKind::Incompatible);
        assert_eq!(version.dependencies[3].kind, DependencyKind::Embedded);
    }

    #[test]
    fn a_distribution_blocked_file_still_parses() {
        let raw = serde_json::json!({
            "id": 1,
            "modId": 2,
            "displayName": "Blocked",
            "fileName": "blocked.jar",
            "releaseType": 1,
            "fileDate": "2025-01-01T00:00:00Z",
            "downloadCount": 10,
            "fileFingerprint": 123,
            "downloadUrl": null,
            "fileLength": 100
        });

        let file = serde_json::from_value::<CfFile>(raw).expect("curseforge file");
        assert!(VersionSummary::from(file.clone()).blocked);

        let version: VersionDetail = file.into();
        assert_eq!(version.files[0].url, "");
    }
}
