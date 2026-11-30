use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use oneclient_common::domain::{ContentType, ProviderId};
use oneclient_content::packages::{
    DependencyKind, DependencyResolution, FileIdentity, InstalledPackage, PackageStore, ProjectDetail,
    ReleaseType, ResolvedDependency, VersionDetail, VersionSummary, curseforge_fingerprint,
    modrinth_client_only, modrinth_plugin_versions, store::artifact_absolute_path, version_web_url,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::LocalServer;
use crate::state::LauncherState;
use crate::{LauncherError, LauncherResult};

/// A jar in the server's mods folder with what its own metadata says about it
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerMod {
    pub file_name: String,
    pub size: u64,
    pub enabled: bool,
    pub name: Option<String>,
    pub version: Option<String>,
    pub authors: Vec<String>,
    pub description: Option<String>,
    pub icon: Option<Vec<u8>>,
    pub source: Option<ModSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModSource {
    pub provider: ProviderId,
    pub project_id: String,
    pub version_id: String,
    pub version_number: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualDownload {
    pub name: String,
    pub version: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallNotes {
    pub manual: Vec<ManualDownload>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationNotes {
    pub disabled: Vec<String>,
    pub unchecked: Vec<String>,
    pub manual: Vec<ManualDownload>,
    pub missing: Vec<String>,
}

const SOURCES_FILE: &str = "oneclient-mods.json";

const DISABLED: &str = ".disabled";
const META_FILES: [&str; 7] = [
    "fabric.mod.json",
    "quilt.mod.json",
    "META-INF/neoforge.mods.toml",
    "META-INF/mods.toml",
    "mcmod.info",
    "paper-plugin.yml",
    "plugin.yml",
];

pub async fn list_mods(dir: &Path, folder: &str) -> Vec<ServerMod> {
    let mut out = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(dir.join(folder)).await else {
        return out;
    };
    let sources = read_sources(dir).await;
    let mut present = HashSet::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let file_name = entry.file_name().to_string_lossy().to_string();
        let enabled = file_name.ends_with(".jar");
        if !enabled && !file_name.ends_with(&format!(".jar{DISABLED}")) {
            continue;
        }
        let meta = entry.metadata().await.ok();
        let size = meta.as_ref().map_or(0, std::fs::Metadata::len);
        let modified = meta.and_then(|m| m.modified().ok());
        let path = entry.path();
        let cached = META_CACHE
            .lock()
            .unwrap()
            .get(&path)
            .filter(|(s, m, _)| *s == size && *m == modified)
            .map(|(_, _, found)| found.clone());
        let mut found = match cached {
            Some(found) => found,
            None => {
                let found = read_meta(&path).await;
                META_CACHE
                    .lock()
                    .unwrap()
                    .insert(path.clone(), (size, modified, found.clone()));
                found
            }
        };
        present.insert(path);
        found.source = sources.get(file_name.trim_end_matches(DISABLED)).cloned();
        found.file_name = file_name;
        found.size = size;
        found.enabled = enabled;
        out.push(found);
    }
    let mods = dir.join(folder);
    META_CACHE
        .lock()
        .unwrap()
        .retain(|path, _| path.parent() != Some(mods.as_path()) || present.contains(path));
    out
}

type CachedMeta = (u64, Option<std::time::SystemTime>, ServerMod);

static META_CACHE: LazyLock<Mutex<HashMap<PathBuf, CachedMeta>>> = LazyLock::new(Default::default);

async fn read_meta(jar: &Path) -> ServerMod {
    let Some(mut meta) = read_parsed(jar).await else {
        return ServerMod::default();
    };
    if let Some(icon_path) = meta.icon_path.take() {
        meta.found.icon = polyio::read_zip_file_entries(jar, |name| name == icon_path)
            .await
            .ok()
            .and_then(|mut e| e.pop())
            .map(|(_, bytes)| bytes);
    }
    meta.found
}

pub(super) async fn mod_meta(jar: &Path) -> ModMeta {
    read_parsed(jar).await.map(|p| p.meta).unwrap_or_default()
}

async fn read_parsed(jar: &Path) -> Option<Parsed> {
    let has_data = std::sync::atomic::AtomicBool::new(false);
    let entries = polyio::read_zip_file_entries(jar, |name| {
        if name
            .strip_prefix("data/")
            .is_some_and(|rest| rest.contains('/') && !rest.ends_with('/'))
        {
            has_data.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        META_FILES.contains(&name)
    })
    .await
    .ok()?;
    let mut parsed = META_FILES
        .iter()
        .filter_map(|wanted| entries.iter().find(|(name, _)| name == wanted))
        .map(|(file, bytes)| parse_meta(file, bytes));
    let mut first = parsed.next()?;
    for other in parsed {
        first.meta.ids.extend(other.meta.ids);
        first.meta.depends.extend(other.meta.depends);
        first.meta.client_only |= other.meta.client_only;
    }
    first.meta.has_data = has_data.into_inner();
    Some(first)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ModMeta {
    pub(super) ids: Vec<String>,
    pub(super) client_only: bool,
    pub(super) depends: Vec<String>,
    pub(super) has_data: bool,
}

#[derive(Default)]
pub(super) struct Parsed {
    pub(super) found: ServerMod,
    pub(super) icon_path: Option<String>,
    pub(super) meta: ModMeta,
}

pub(super) fn parse_meta(file: &str, bytes: &[u8]) -> Parsed {
    if file.ends_with(".toml") {
        return parse_mods_toml(&String::from_utf8_lossy(bytes));
    }
    if file.ends_with(".yml") {
        return parse_plugin_yml(&String::from_utf8_lossy(bytes));
    }
    if file == "mcmod.info" {
        return parse_mcmod(bytes);
    }
    let json: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let quilt = file == "quilt.mod.json";
    let (meta, loader) = if quilt {
        (
            json.pointer("/quilt_loader/metadata"),
            json.get("quilt_loader"),
        )
    } else {
        (Some(&json), Some(&json))
    };
    let text = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty())
    };

    let authors = if quilt {
        meta.and_then(|m| m.get("contributors"))
            .and_then(Value::as_object)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    } else {
        json.get("authors")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|a| {
                        a.as_str()
                            .or_else(|| a.get("name")?.as_str())
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let icon_path = meta
        .and_then(|m| m.get("icon"))
        .and_then(|icon| match icon {
            Value::String(path) => Some(path.clone()),
            Value::Object(sizes) => sizes
                .iter()
                .max_by_key(|(size, _)| size.parse::<u32>().unwrap_or(0))
                .and_then(|(_, path)| path.as_str().map(str::to_string)),
            _ => None,
        });
    let mut ids: Vec<String> = loader
        .and_then(|l| l.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .into_iter()
        .collect();
    ids.extend(id_list(loader.and_then(|l| l.get("provides"))));
    let environment = if quilt {
        json.pointer("/minecraft/environment")
    } else {
        json.get("environment")
    };

    Parsed {
        found: ServerMod {
            name: text(meta.and_then(|m| m.get("name"))),
            version: text(if quilt {
                json.pointer("/quilt_loader/version")
            } else {
                json.get("version")
            }),
            authors,
            description: text(meta.and_then(|m| m.get("description"))),
            ..ServerMod::default()
        },
        icon_path: icon_path.map(|p| p.trim_start_matches('/').to_string()),
        meta: ModMeta {
            ids,
            client_only: environment.and_then(Value::as_str) == Some("client"),
            depends: id_list(loader.and_then(|l| l.get("depends"))),
            has_data: false,
        },
    }
}

fn id_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item.get("id").and_then(Value::as_str))
                    .map(str::to_string)
            })
            .collect(),
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

fn parse_mods_toml(text: &str) -> Parsed {
    let Ok(doc) = text.parse::<toml::Table>() else {
        return Parsed::default();
    };
    let mods = doc.get("mods").and_then(toml::Value::as_array);
    let first = mods.and_then(|mods| mods.first());
    let value = |key: &str| {
        first
            .and_then(|m| m.get(key))
            .and_then(toml::Value::as_str)
            .and_then(usable_text)
    };
    let authors = match first.and_then(|m| m.get("authors")) {
        Some(toml::Value::Array(list)) => list
            .iter()
            .filter_map(toml::Value::as_str)
            .filter_map(usable_text)
            .collect(),
        other => other
            .and_then(toml::Value::as_str)
            .and_then(usable_text)
            .into_iter()
            .collect(),
    };
    let icon_path = value("logoFile").or_else(|| {
        doc.get("logoFile")
            .and_then(toml::Value::as_str)
            .and_then(usable_text)
    });
    let ids = mods
        .map(|mods| {
            mods.iter()
                .filter_map(|m| m.get("modId")?.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let depends = doc
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .map(|deps| {
            deps.values()
                .filter_map(toml::Value::as_array)
                .flatten()
                .filter(|dep| {
                    let text = |key: &str| dep.get(key).and_then(toml::Value::as_str);
                    let required = dep
                        .get("mandatory")
                        .and_then(toml::Value::as_bool)
                        .unwrap_or(false)
                        || text("type").is_some_and(|t| t.eq_ignore_ascii_case("required"));
                    required && !text("side").is_some_and(|s| s.eq_ignore_ascii_case("client"))
                })
                .filter_map(|dep| dep.get("modId")?.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Parsed {
        found: ServerMod {
            name: value("displayName"),
            version: value("version"),
            authors,
            description: value("description"),
            ..ServerMod::default()
        },
        icon_path: icon_path.map(|p| p.trim_start_matches('/').to_string()),
        meta: ModMeta {
            ids,
            client_only: doc
                .get("clientSideOnly")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
            depends,
            has_data: false,
        },
    }
}

fn usable_text(value: &str) -> Option<String> {
    let value = value.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    (!value.is_empty() && !value.contains("${")).then(|| value.to_string())
}

fn parse_mcmod(bytes: &[u8]) -> Parsed {
    let text = String::from_utf8_lossy(bytes);
    let json: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default();
    let mods = json.get("modList").unwrap_or(&json).as_array();
    let first = mods.and_then(|mods| mods.first());
    let ids = mods
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("modid").and_then(Value::as_str))
        .filter_map(usable_text)
        .filter(|id| id != "examplemod")
        .collect();
    let text = |key: &str| {
        first
            .and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .and_then(usable_text)
    };
    let authors = first
        .and_then(|m| m.get("authorList").or_else(|| m.get("authors")))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter_map(usable_text)
                .collect()
        })
        .unwrap_or_default();
    Parsed {
        found: ServerMod {
            name: text("name"),
            version: text("version"),
            authors,
            description: text("description"),
            ..ServerMod::default()
        },
        icon_path: text("logoFile").map(|p| p.trim_start_matches('/').to_string()),
        meta: ModMeta {
            ids,
            ..ModMeta::default()
        },
    }
}

fn parse_plugin_yml(text: &str) -> Parsed {
    let value = |key: &str| {
        text.lines().find_map(|line| {
            let rest = line.strip_prefix(key)?.strip_prefix(':')?.trim();
            (!rest.starts_with(['[', '|', '>'])).then(|| usable_text(rest))?
        })
    };
    let mut authors: Vec<String> = value("author").into_iter().collect();
    let mut lines = text.lines();
    if let Some(rest) = lines.find_map(|line| line.strip_prefix("authors:")) {
        let rest = rest.trim();
        if rest.starts_with('[') {
            authors.extend(
                rest.trim_matches(['[', ']'])
                    .split(',')
                    .filter_map(usable_text),
            );
        } else {
            authors.extend(
                lines
                    .map(str::trim_start)
                    .take_while(|line| line.starts_with("- "))
                    .filter_map(|line| usable_text(&line[2..])),
            );
        }
    }
    Parsed {
        found: ServerMod {
            name: value("name"),
            version: value("version"),
            authors,
            description: value("description"),
            ..ServerMod::default()
        },
        icon_path: None,
        meta: ModMeta {
            ids: value("name").into_iter().collect(),
            ..ModMeta::default()
        },
    }
}

async fn read_sources(dir: &Path) -> HashMap<String, ModSource> {
    tokio::fs::read(dir.join(SOURCES_FILE))
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub async fn record_sources(
    dir: &Path,
    folder: &str,
    added: impl IntoIterator<Item = (String, ModSource)>,
) -> LauncherResult<()> {
    let mut sources = read_sources(dir).await;
    sources.extend(added);
    let mut present = HashSet::new();
    if let Ok(mut entries) = tokio::fs::read_dir(dir.join(folder)).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            present.insert(name.trim_end_matches(DISABLED).to_string());
        }
    }
    sources.retain(|file, _| present.contains(file));
    write_sources(dir, &sources).await
}

async fn write_sources(dir: &Path, sources: &HashMap<String, ModSource>) -> LauncherResult<()> {
    let target = dir.join(SOURCES_FILE);
    let tmp = target.with_extension("json.tmp");
    tokio::fs::write(&tmp, serde_json::to_vec_pretty(sources)?).await?;
    tokio::fs::rename(&tmp, &target).await?;
    Ok(())
}

type FileKey = (PathBuf, u64, Option<std::time::SystemTime>);

static UNKNOWN: LazyLock<Mutex<HashSet<FileKey>>> = LazyLock::new(Default::default);

#[derive(Debug)]
pub struct FoundSource {
    file: String,
    key: FileKey,
    source: ModSource,
}

async fn file_key(path: PathBuf) -> FileKey {
    let meta = tokio::fs::metadata(&path).await.ok();
    (
        path,
        meta.as_ref().map_or(0, std::fs::Metadata::len),
        meta.and_then(|m| m.modified().ok()),
    )
}

async fn identify_mods(state: &LauncherState, dir: &Path, folder: &str) -> LauncherResult<bool> {
    let found = find_sources(state, dir, folder).await?;
    record_found(dir, folder, found).await
}

pub async fn record_found(
    dir: &Path,
    folder: &str,
    found: Vec<FoundSource>,
) -> LauncherResult<bool> {
    let known = read_sources(dir).await;
    let mut unchanged = Vec::new();
    for FoundSource { file, key, source } in found {
        if !known.contains_key(&file) && file_key(key.0.clone()).await == key {
            unchanged.push((file, source));
        }
    }
    let any = !unchanged.is_empty();
    if any {
        record_sources(dir, folder, unchanged).await?;
    }
    Ok(any)
}

pub async fn find_sources(
    state: &LauncherState,
    dir: &Path,
    folder: &str,
) -> LauncherResult<Vec<FoundSource>> {
    let sources = read_sources(dir).await;
    let mut pending = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(dir.join(folder)).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            let base = name.trim_end_matches(DISABLED).to_string();
            let key = file_key(entry.path()).await;
            if base.ends_with(".jar")
                && !sources.contains_key(&base)
                && !UNKNOWN.lock().unwrap().contains(&key)
            {
                pending.push((base, key));
            }
        }
    }
    if pending.is_empty() {
        return Ok(Vec::new());
    }

    let ctx = state.services.content();
    let mut found = Vec::new();
    let mut identities = Vec::new();
    for (base, key) in pending {
        let read = key.0.clone();
        let identity = tokio::task::spawn_blocking(move || {
            std::fs::read(&read).map(|bytes| FileIdentity {
                sha1: polyio::normalize_hash(&polyio::sha1_bytes(&bytes)),
                cf_fingerprint: Some(curseforge_fingerprint(&bytes)),
            })
        })
        .await
        .map_err(std::io::Error::other)??;
        match oneclient_db::dao::artifact::get_release_by_hash(&ctx.db, &identity.sha1).await? {
            Some(row) => found.push(FoundSource {
                file: base,
                key,
                source: ModSource {
                    provider: ProviderId::from_repr(row.provider as u8)
                        .unwrap_or(ProviderId::Modrinth),
                    project_id: row.project_id,
                    version_id: row.version_id,
                    version_number: row.display_version,
                },
            }),
            None => identities.push((base, key, identity)),
        }
    }

    let lookup: Vec<FileIdentity> = identities.iter().map(|(_, _, i)| i.clone()).collect();
    let (matched, complete) = state
        .services
        .packages
        .lookup_versions_checked(&lookup, &ctx)
        .await?;
    for (base, key, identity) in identities {
        match matched.get(&identity.sha1) {
            Some((provider, version)) => found.push(FoundSource {
                file: base,
                key,
                source: ModSource {
                    provider: *provider,
                    project_id: version.project_id.clone(),
                    version_id: version.version_id.clone(),
                    version_number: version.version_number.clone(),
                },
            }),
            None if complete => {
                UNKNOWN.lock().unwrap().insert(key);
            }
            None => {}
        }
    }

    Ok(found)
}

pub async fn add_mods(
    state: &LauncherState,
    server: &LocalServer,
    picked: Vec<PathBuf>,
) -> LauncherResult<()> {
    let dir = server.dir()?;
    let folder = server.content_folder();
    let mut copied = Vec::new();
    let result = copy_mods(&dir, folder, &picked, &mut copied).await;
    if let Err(err) = identify_mods(state, &dir, folder).await {
        tracing::warn!(%err, "could not identify the added mods");
    }
    let dropped = drop_replaced(&dir, folder, &copied).await;
    result.and(dropped)
}

async fn copy_mods(
    dir: &Path,
    folder: &str,
    picked: &[PathBuf],
    copied: &mut Vec<String>,
) -> LauncherResult<()> {
    let mods = dir.join(folder);
    tokio::fs::create_dir_all(&mods).await?;
    for source in picked {
        let Some(name) = source.file_name() else {
            continue;
        };
        let target = mods.join(name);
        if let (Ok(from), Ok(to)) = (
            tokio::fs::canonicalize(source).await,
            tokio::fs::canonicalize(&target).await,
        ) && from == to
        {
            continue;
        }
        let name = name.to_string_lossy().to_string();
        let mut sources = read_sources(dir).await;
        if sources.remove(&name).is_some() {
            write_sources(dir, &sources).await?;
        }
        copy_jar(source, &target).await?;
        let disabled = mods.join(format!("{name}{DISABLED}"));
        copied.push(name);
        remove_if_present(&disabled).await?;
    }
    Ok(())
}

async fn drop_replaced(dir: &Path, folder: &str, added: &[String]) -> LauncherResult<()> {
    let mods = dir.join(folder);
    let sources = read_sources(dir).await;
    for name in added {
        let Some(source) = sources.get(name) else {
            continue;
        };
        let ids = mod_meta(&mods.join(name)).await.ids;
        if ids.is_empty() {
            continue;
        }
        let replaced = replaced_jars(
            &mods,
            &sources,
            source.provider,
            &source.project_id,
            &ids,
            None,
        )
        .await;
        for file in replaced.iter().filter(|file| !added.contains(file)) {
            for path in [mods.join(file), mods.join(format!("{file}{DISABLED}"))] {
                remove_if_present(&path).await?;
            }
        }
    }
    Ok(())
}

pub async fn install_mod(
    state: &LauncherState,
    server: &LocalServer,
    provider_id: ProviderId,
    project_id: &str,
    version_id: &str,
    updating: Option<&str>,
) -> LauncherResult<InstallNotes> {
    let ctx = state.services.content();
    let provider = state.services.packages.get(provider_id)?;
    let project = provider.get_project(project_id, &ctx).await?;
    let mut version = provider.get_version(project_id, version_id, &ctx).await?;
    if server.plugins() {
        let builds = plugin_builds(state, provider_id, project_id, &server.mc_version).await?;
        let pick = builds
            .iter()
            .find(|v| v.version_id == version.version_id)
            .or_else(|| newest_build(&builds))
            .ok_or_else(|| {
                LauncherError::Server(format!(
                    "{} has no Paper build for {}",
                    project.name, server.mc_version
                ))
            })?;
        if pick.version_id != version.version_id {
            version = provider
                .get_version(project_id, &pick.version_id, &ctx)
                .await?;
        }
    }
    let dir = server.dir()?;
    let folder = server.content_folder();
    let mods = dir.join(folder);
    tokio::fs::create_dir_all(&mods).await?;
    if let Err(err) = identify_mods(state, &dir, folder).await {
        tracing::warn!(%err, "could not identify the server's existing mods");
    }

    let sources = read_sources(&dir).await;
    let present = list_mods(&dir, folder).await;
    let stay_disabled = updating.is_some() && all_disabled(&present, |m| from_project(m, provider_id, &version.project_id));
    let installed = enabled_projects(&present, provider_id);
    if !stay_disabled
        && !server.plugins()
        && client_only(state, provider_id, [&version])
            .await?
            .contains(&version.project_id)
    {
        return Err(LauncherError::Server(format!(
            "{} only runs on the client, a server cannot load it",
            project.name
        )));
    }
    if let Some(manual) = manual_download(state, provider_id, &project, &version).await? {
        return Ok(InstallNotes {
            manual: vec![manual],
            ..InstallNotes::default()
        });
    }
    let mut resolution = if stay_disabled {
        DependencyResolution::default()
    } else if server.plugins() {
        plugin_dependencies(state, provider_id, &version, &server.mc_version, installed).await?
    } else {
        oneclient_content::packages::resolve_required_for(
            provider_id,
            &version,
            &server.mc_version,
            server.loader,
            installed,
            &ctx,
        )
        .await?
    };

    if !server.plugins() {
        let blocked = client_only(
            state,
            provider_id,
            resolution.install.iter().map(|dep| &dep.version),
        )
        .await?;
        let (left_out, install): (Vec<_>, Vec<_>) = resolution
            .install
            .into_iter()
            .partition(|dep| blocked.contains(&dep.version.project_id));
        resolution.install = install;
        resolution
            .unresolved
            .extend(left_out.into_iter().map(|dep| dep.project.id));
    }

    let has_dependencies = !resolution.install.is_empty();
    let mut notes = InstallNotes::default();
    let mut downloaded = Vec::new();
    for (is_root, project, version) in std::iter::once((true, project, version)).chain(
        resolution
            .install
            .into_iter()
            .map(|dep| (false, dep.project, dep.version)),
    ) {
        if !is_root
            && let Some(item) = manual_download(state, provider_id, &project, &version).await?
        {
            notes.manual.push(item);
            continue;
        }
        let row =
            PackageStore::download_and_cache(provider_id, &project, &version, false, None, &ctx)
                .await?;
        let Some(file_name) = Path::new(&row.file_name)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
        else {
            continue;
        };
        let cached = artifact_absolute_path(&row.path)?;
        downloaded.push((is_root, project, version, file_name, cached));
    }

    let mut present_ids = HashSet::new();
    for (is_root, project, version, file_name, cached) in downloaded {
        let ids = mod_meta(&cached).await.ids;
        if !is_root && ids.iter().any(|id| present_ids.contains(id)) {
            tracing::info!("{} is already on the server, not adding it again", project.name);
            continue;
        }
        let replaced = replaced_jars(
            &mods,
            &sources,
            provider_id,
            &project.id,
            &ids,
            updating.filter(|_| is_root),
        )
        .await;
        let disabled = is_root
            && updating.is_some()
            && (stay_disabled || all_disabled(&present, |m| is_one_of(m, &replaced)));
        let target = if disabled {
            format!("{file_name}{DISABLED}")
        } else {
            file_name.clone()
        };
        place_jar(&cached, &mods, &target, replaced.iter().map(String::as_str)).await?;
        if is_root && has_dependencies {
            present_ids = enabled_ids(&mods).await;
        }
        present_ids.extend(ids);
        let source = ModSource {
            provider: provider_id,
            project_id: project.id,
            version_id: version.version_id,
            version_number: version.version_number,
        };
        record_sources(&dir, folder, [(file_name, source)]).await?;
    }
    if !resolution.unresolved.is_empty() {
        let mut found: HashSet<String> = enabled_ids(&mods)
            .await
            .iter()
            .map(|id| id.to_lowercase())
            .collect();
        found.extend(
            list_mods(&dir, folder)
                .await
                .into_iter()
                .filter(|m| m.enabled)
                .filter_map(|m| m.name)
                .map(|name| name.to_lowercase()),
        );
        let mut wanted = Vec::new();
        for label in resolution.unresolved {
            wanted.push(match provider.get_project(&label, &ctx).await {
                Ok(project) => (project.slug, project.name),
                Err(_) => (label.clone(), label),
            });
        }
        notes.missing = unmet(wanted, &found);
    }
    Ok(notes)
}

fn enabled_projects(mods: &[ServerMod], provider: ProviderId) -> HashSet<String> {
    mods.iter()
        .filter(|m| m.enabled)
        .filter_map(|m| m.source.as_ref())
        .filter(|s| s.provider == provider)
        .map(|s| s.project_id.clone())
        .collect()
}

fn unmet(wanted: Vec<(String, String)>, found: &HashSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    for (slug, name) in wanted {
        let met = found.contains(&slug.to_lowercase()) || found.contains(&name.to_lowercase());
        if !met && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

async fn place_jar(
    cached: &Path,
    mods: &Path,
    target: &str,
    replaced: impl Iterator<Item = &str>,
) -> std::io::Result<()> {
    let mut keep_new = tokio::fs::try_exists(mods.join(target)).await?;
    copy_jar(cached, &mods.join(target)).await?;
    for file in replaced {
        for name in [file.to_string(), format!("{file}{DISABLED}")] {
            if name == target {
                continue;
            }
            let old = mods.join(name);
            let present = tokio::fs::try_exists(&old).await.unwrap_or(false);
            if let Err(err) = remove_if_present(&old).await {
                if !keep_new {
                    let _ = remove_if_present(&mods.join(target)).await;
                }
                return Err(err);
            }
            keep_new |= present;
        }
    }
    Ok(())
}

async fn copy_jar(source: &Path, target: &Path) -> std::io::Result<()> {
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let copied = async {
        tokio::fs::copy(source, &tmp).await?;
        tokio::fs::rename(&tmp, target).await
    }
    .await;
    if copied.is_err() {
        let _ = remove_if_present(&tmp).await;
    }
    copied
}

async fn replaced_jars(
    mods: &Path,
    sources: &HashMap<String, ModSource>,
    provider: ProviderId,
    project_id: &str,
    ids: &[String],
    updating: Option<&str>,
) -> Vec<String> {
    let updating = updating.map(|file| file.trim_end_matches(DISABLED));
    let mut out = Vec::new();
    for (file, old) in sources {
        if old.provider != provider || old.project_id != project_id {
            continue;
        }
        let mut old_ids = mod_meta(&mods.join(file)).await.ids;
        old_ids.extend(mod_meta(&mods.join(format!("{file}{DISABLED}"))).await.ids);
        let same = match updating {
            Some(updating) if ids.is_empty() => file == updating,
            _ if ids.is_empty() => old_ids.is_empty(),
            _ => old_ids.iter().any(|id| ids.contains(id)),
        };
        if same {
            out.push(file.clone());
        }
    }
    if out.is_empty()
        && let Some(updating) = updating
        && sources
            .get(updating)
            .is_some_and(|s| s.provider == provider && s.project_id == project_id)
    {
        out.push(updating.to_string());
    }
    out
}

fn all_disabled(mods: &[ServerMod], matches: impl Fn(&ServerMod) -> bool) -> bool {
    let mut copies = mods.iter().filter(|m| matches(m)).peekable();
    copies.peek().is_some() && copies.all(|m| !m.enabled)
}

fn is_one_of(item: &ServerMod, files: &[String]) -> bool {
    let name = item.file_name.trim_end_matches(DISABLED);
    files.iter().any(|f| f == name)
}

fn from_project(item: &ServerMod, provider: ProviderId, project_id: &str) -> bool {
    item.source
        .as_ref()
        .is_some_and(|s| s.provider == provider && s.project_id == project_id)
}

async fn enabled_ids(mods: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Ok(mut entries) = tokio::fs::read_dir(mods).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".jar") {
                out.extend(mod_meta(&entry.path()).await.ids);
            }
        }
    }
    out
}

async fn manual_download(
    state: &LauncherState,
    provider: ProviderId,
    project: &ProjectDetail,
    version: &VersionDetail,
) -> LauncherResult<Option<ManualDownload>> {
    if let Some(file) = version.primary_file() {
        if !file.url.is_empty() {
            return Ok(None);
        }
        let sha1 = polyio::normalize_hash(&file.sha1);
        if !sha1.is_empty() && super::install::stored_file(state, &sha1).await?.is_some() {
            return Ok(None);
        }
    }
    let page = project.web_url();
    Ok(Some(ManualDownload {
        name: project.name.clone(),
        version: version.version_number.clone(),
        url: version_web_url(
            provider,
            &version.project_id,
            &version.version_id,
            page.as_deref(),
        ),
    }))
}

async fn client_only<'a>(
    state: &LauncherState,
    provider_id: ProviderId,
    versions: impl IntoIterator<Item = &'a VersionDetail>,
) -> LauncherResult<HashSet<String>> {
    match provider_id {
        ProviderId::Modrinth => {
            let ids: Vec<String> = versions.into_iter().map(|v| v.project_id.clone()).collect();
            if ids.is_empty() {
                return Ok(HashSet::new());
            }
            Ok(modrinth_client_only(&ids, &state.services.content()).await?)
        }
        ProviderId::CurseForge | ProviderId::Local | ProviderId::Hangar => Ok(HashSet::new()),
    }
}

pub async fn plugin_builds(
    state: &LauncherState,
    provider: ProviderId,
    project_id: &str,
    mc_version: &str,
) -> LauncherResult<Vec<VersionSummary>> {
    let ctx = state.services.content();
    if provider == ProviderId::Modrinth {
        return Ok(modrinth_plugin_versions(project_id, mc_version, &ctx).await?);
    }
    Ok(state
        .services
        .packages
        .get(provider)?
        .list_versions(project_id, Some(mc_version), None, 0, 50, &ctx)
        .await?
        .items)
}

const MAX_PLUGIN_DEPENDENCIES: usize = 20;

enum Wanted {
    Project(String),
    Version(String),
    Name(String),
}

fn required(version: &VersionDetail) -> Vec<Wanted> {
    version
        .dependencies
        .iter()
        .filter(|d| d.kind == DependencyKind::Required)
        .filter_map(|d| {
            let project = d.project_id.clone().map(Wanted::Project);
            project
                .or_else(|| d.version_id.clone().map(Wanted::Version))
                .or_else(|| d.name.clone().map(Wanted::Name))
        })
        .collect()
}

async fn plugin_dependencies(
    state: &LauncherState,
    provider_id: ProviderId,
    root: &VersionDetail,
    mc_version: &str,
    mut seen: HashSet<String>,
) -> LauncherResult<DependencyResolution> {
    let mut out = DependencyResolution::default();
    let provider = state.services.packages.get(provider_id)?;
    let ctx = state.services.content();
    seen.insert(root.project_id.clone());
    let mut queue: std::collections::VecDeque<Wanted> = required(root).into();
    while let Some(wanted) = queue.pop_front() {
        let (project_id, pinned) = match wanted {
            Wanted::Project(id) => (id, None),
            Wanted::Version(id) => match provider.get_version("", &id, &ctx).await {
                Ok(version) => (version.project_id, Some(id)),
                Err(_) => {
                    out.unresolved.push(id);
                    continue;
                }
            },
            Wanted::Name(name) => {
                out.unresolved.push(name);
                continue;
            }
        };
        if !seen.insert(project_id.clone()) {
            continue;
        }
        if out.install.len() >= MAX_PLUGIN_DEPENDENCIES {
            out.unresolved.push(project_id);
            continue;
        }
        let pick = plugin_builds(state, provider_id, &project_id, mc_version)
            .await
            .ok()
            .and_then(|builds| {
                builds
                    .iter()
                    .find(|b| pinned.as_ref() == Some(&b.version_id))
                    .or_else(|| newest_build(&builds))
                    .map(|b| b.version_id.clone())
            });
        let found = match pick {
            Some(version_id) => tokio::join!(
                provider.get_project(&project_id, &ctx),
                provider.get_version(&project_id, &version_id, &ctx)
            ),
            None => {
                out.unresolved.push(project_id);
                continue;
            }
        };
        let (Ok(project), Ok(version)) = found else {
            out.unresolved.push(project_id);
            continue;
        };
        queue.extend(required(&version));
        out.install.push(ResolvedDependency { project, version });
    }
    if !out.unresolved.is_empty() {
        tracing::warn!(missing = ?out.unresolved, "some plugin dependencies have no build for this server");
    }
    Ok(out)
}

fn newest_build(builds: &[VersionSummary]) -> Option<&VersionSummary> {
    builds
        .iter()
        .filter(|v| matches!(v.release_type, ReleaseType::Release))
        .max_by_key(|v| v.published)
        .or_else(|| builds.iter().max_by_key(|v| v.published))
}

fn newer_build(
    builds: &[VersionSummary],
    installed: Option<chrono::DateTime<chrono::Utc>>,
) -> Option<&VersionSummary> {
    newest_build(builds).filter(|b| installed.is_none_or(|at| b.published > at))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModUpdate {
    pub file_name: String,
    pub provider: ProviderId,
    pub project_id: String,
    pub version_id: String,
    pub version_number: String,
}

pub async fn check_mod_updates(
    state: &LauncherState,
    server: &LocalServer,
) -> LauncherResult<Vec<ModUpdate>> {
    Ok(newest_for_version(state, server, false)
        .await?
        .into_iter()
        .filter_map(|(file_name, source, newest)| {
            let (version_id, version_number) = newest?;
            (version_id != source.version_id).then_some(ModUpdate {
                file_name,
                provider: source.provider,
                project_id: source.project_id,
                version_id,
                version_number,
            })
        })
        .collect())
}

async fn sourced_mods(
    server: &LocalServer,
    enabled_only: bool,
) -> LauncherResult<Vec<(String, ModSource)>> {
    let dir = server.dir()?;
    Ok(list_mods(&dir, server.content_folder())
        .await
        .into_iter()
        .filter(|m| m.enabled || !enabled_only)
        .filter_map(|m| Some((m.file_name, m.source?)))
        .collect())
}

type Newest = (String, ModSource, Option<(String, String)>);

async fn newest_for_version(
    state: &LauncherState,
    server: &LocalServer,
    enabled_only: bool,
) -> LauncherResult<Vec<Newest>> {
    let dir = server.dir()?;
    let folder = server.content_folder();
    let ctx = state.services.content();
    let mut out = Vec::new();
    if server.plugins() {
        for (file_name, source) in sourced_mods(server, enabled_only).await? {
            let builds = match plugin_builds(state, source.provider, &source.project_id, &server.mc_version).await {
                Ok(builds) => builds,
                Err(err) => {
                    tracing::warn!(%err, "could not look up builds for {file_name}");
                    continue;
                }
            };
            let listed = builds
                .iter()
                .find(|b| b.version_id == source.version_id)
                .map(|b| b.published);
            let installed = match listed {
                None if !enabled_only => match state.services.packages.get(source.provider) {
                    Ok(provider) => provider
                        .get_version(&source.project_id, &source.version_id, &ctx)
                        .await
                        .ok()
                        .map(|v| v.published),
                    Err(_) => None,
                },
                listed => listed,
            };
            let newest = match newer_build(&builds, installed) {
                Some(build) => Some((build.version_id.clone(), build.version_number.clone())),
                None => installed
                    .map(|_| (source.version_id.clone(), source.version_number.clone())),
            };
            out.push((file_name, source, newest));
        }
        return Ok(out);
    }
    let mut by_provider: HashMap<ProviderId, Vec<(String, InstalledPackage, ModSource)>> =
        HashMap::new();
    for (file_name, source) in sourced_mods(server, enabled_only).await? {
        let Ok(hash) = polyio::sha1_file(dir.join(folder).join(&file_name)).await else {
            continue;
        };
        by_provider.entry(source.provider).or_default().push((
            file_name,
            InstalledPackage {
                hash: polyio::normalize_hash(&hash),
                project_id: source.project_id.clone(),
                content_type: ContentType::Mod,
            },
            source,
        ));
    }
    for (provider_id, mods) in by_provider {
        let Ok(provider) = state.services.packages.get(provider_id) else {
            continue;
        };
        let packages: Vec<InstalledPackage> = mods.iter().map(|(_, p, _)| p.clone()).collect();
        let latest = match provider
            .latest_for_game_version(&packages, &server.mc_version, server.loader, &ctx)
            .await
        {
            Ok(latest) => latest,
            Err(err) => {
                tracing::warn!(%err, "could not look up newer versions on {provider_id}");
                continue;
            }
        };
        for (file_name, package, source) in mods {
            let newest = latest
                .get(&package.hash)
                .map(|v| (v.version_id.clone(), v.version_number.clone()));
            out.push((file_name, source, newest));
        }
    }
    Ok(out)
}

pub async fn migrate_mods(
    state: &LauncherState,
    server: &LocalServer,
) -> LauncherResult<MigrationNotes> {
    let mut notes = MigrationNotes::default();
    if !server.takes_content() {
        return Ok(notes);
    }
    let dir = server.dir()?;
    let folder = server.content_folder();
    if let Err(err) = identify_mods(state, &dir, folder).await {
        tracing::warn!(%err, "could not identify the server's existing mods");
    }
    let mut found = newest_for_version(state, server, true).await?;
    notes.unchecked = unchecked(
        &list_mods(&dir, folder).await,
        &found.iter().map(|(file, ..)| file.as_str()).collect(),
    );
    found.sort_by_key(|(_, _, newest)| newest.is_some());
    for (file_name, source, newest) in found {
        let keep = match newest {
            Some((version_id, _)) if version_id == source.version_id => true,
            Some((version_id, _)) => {
                match install_mod(
                    state,
                    server,
                    source.provider,
                    &source.project_id,
                    &version_id,
                    Some(&file_name),
                )
                .await
                {
                    Ok(left) => {
                        for item in left.manual {
                            if !notes.manual.contains(&item) {
                                notes.manual.push(item);
                            }
                        }
                        for name in left.missing {
                            if !notes.missing.contains(&name) {
                                notes.missing.push(name);
                            }
                        }
                        !sourced_mods(server, true)
                            .await?
                            .iter()
                            .any(|(file, s)| *file == file_name && *s == source)
                    }
                    Err(err) => {
                        tracing::warn!(%err, "could not move {file_name} to the new version");
                        false
                    }
                }
            }
            None => false,
        };
        if keep {
            continue;
        }
        match set_mod_enabled(&dir, folder, &file_name, false).await {
            Ok(()) => notes.disabled.push(file_name),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(notes)
}

fn unchecked(mods: &[ServerMod], checked: &HashSet<&str>) -> Vec<String> {
    mods.iter()
        .filter(|m| m.enabled && !checked.contains(m.file_name.as_str()))
        .map(|m| m.file_name.clone())
        .collect()
}

async fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Renames the jar so the loader skips it, or picks it up again
pub async fn set_mod_enabled(
    dir: &Path,
    folder: &str,
    file_name: &str,
    enabled: bool,
) -> std::io::Result<()> {
    let mods = dir.join(folder);
    let base = file_name.trim_end_matches(DISABLED);
    let (from, to) = if enabled {
        (format!("{base}{DISABLED}"), base.to_string())
    } else {
        (base.to_string(), format!("{base}{DISABLED}"))
    };
    tokio::fs::rename(mods.join(from), mods.join(to)).await
}

#[cfg(test)]
mod tests {
    use super::{
        FoundSource, ModSource, all_disabled, copy_mods, drop_replaced, enabled_ids, file_key,
        from_project, list_mods, parse_meta, read_sources, record_found, record_sources,
    };
    use oneclient_common::domain::ProviderId;

    async fn write_jar(path: &std::path::Path, meta: &str) {
        let out = tokio::fs::File::create(path).await.unwrap();
        let mut zip = async_zip::tokio::write::ZipFileWriter::with_tokio(out);
        let entry = async_zip::ZipEntryBuilder::new(
            "fabric.mod.json".into(),
            async_zip::Compression::Stored,
        );
        zip.write_entry_whole(entry, meta.as_bytes()).await.unwrap();
        let mut out = zip.close().await.unwrap().into_inner();
        tokio::io::AsyncWriteExt::flush(&mut out).await.unwrap();
    }

    #[tokio::test]
    async fn added_jars_replace_the_older_build_and_nothing_else() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let mods = dir.join("mods");
        polyio::create_dir_all(&mods).await.unwrap();
        polyio::create_dir_all(dir.join("downloads")).await.unwrap();
        let foo = r#"{"id":"foo"}"#;
        write_jar(&mods.join("foo-1.jar"), foo).await;
        write_jar(&mods.join("foo-chat.jar"), r#"{"id":"foochat"}"#).await;
        write_jar(&mods.join("same.jar"), r#"{"id":"same"}"#).await;
        write_jar(&dir.join("downloads/foo-2.jar"), foo).await;
        write_jar(&dir.join("downloads/same.jar"), r#"{"id":"same"}"#).await;
        let source = |id: &str| ModSource {
            provider: ProviderId::CurseForge,
            project_id: id.into(),
            version_id: "v".into(),
            version_number: "1.0".into(),
        };
        let old = ["foo-1.jar", "foo-chat.jar"].map(|f| (f.to_string(), source("foo")));
        record_sources(dir, "mods", old).await.unwrap();
        record_sources(dir, "mods", [("same.jar".to_string(), source("same"))])
            .await
            .unwrap();

        let itself = [mods.join("foo-1.jar")];
        let mut added = Vec::new();
        copy_mods(dir, "mods", &itself, &mut added).await.unwrap();
        assert!(added.is_empty());
        assert!(tokio::fs::metadata(&itself[0]).await.unwrap().len() > 0);

        let picked =
            ["foo-2.jar", "same.jar", "missing.jar"].map(|f| dir.join("downloads").join(f));
        assert!(copy_mods(dir, "mods", &picked, &mut added).await.is_err());
        assert_eq!(added, ["foo-2.jar", "same.jar"]);
        assert!(!read_sources(dir).await.contains_key("same.jar"));

        let key = file_key(mods.join("foo-2.jar")).await;
        let found = |size| FoundSource {
            file: "foo-2.jar".into(),
            key: (key.0.clone(), size, key.2),
            source: source("foo"),
        };
        assert!(!record_found(dir, "mods", vec![found(key.1 + 1)]).await.unwrap());
        assert!(record_found(dir, "mods", vec![found(key.1)]).await.unwrap());
        drop_replaced(dir, "mods", &added).await.unwrap();
        assert!(!mods.join("foo-1.jar").exists());
        for kept in ["foo-2.jar", "foo-chat.jar", "same.jar"] {
            assert!(mods.join(kept).exists());
        }
    }

    #[tokio::test]
    async fn sources_follow_disabled_jars_and_drop_deleted_ones() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        polyio::create_dir_all(dir.join("mods")).await.unwrap();
        polyio::write(dir.join("mods/a.jar.disabled"), b"a")
            .await
            .unwrap();
        let source = |id: &str| ModSource {
            provider: ProviderId::Modrinth,
            project_id: id.into(),
            version_id: "v".into(),
            version_number: "1.0".into(),
        };
        record_sources(
            dir,
            "mods",
            [
                ("a.jar".into(), source("a")),
                ("gone.jar".into(), source("g")),
            ],
        )
        .await
        .unwrap();

        let mods = list_mods(dir, "mods").await;
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].source, Some(source("a")));
        let saved = tokio::fs::read_to_string(dir.join(super::SOURCES_FILE))
            .await
            .unwrap();
        assert!(!saved.contains("gone.jar"));
    }

    #[tokio::test]
    async fn placing_a_jar_drops_the_old_files_and_never_the_new_one() {
        for (target, old) in [
            ("a-2.jar", "a-1.jar"),
            ("a-2.jar.disabled", "a-1.jar.disabled"),
            ("a-1.jar", "a-1.jar"),
            ("a-1.jar.disabled", "a-1.jar.disabled"),
            ("a-1.jar", "a-1.jar.disabled"),
        ] {
            let tmp = polyio::tempdir().await.expect("dir");
            let mods = tmp.dir_path().join("mods");
            polyio::create_dir_all(&mods).await.unwrap();
            let cached = tmp.dir_path().join("cached.jar");
            tokio::fs::write(&cached, b"new").await.unwrap();
            tokio::fs::write(mods.join(old), b"old").await.unwrap();
            tokio::fs::write(mods.join("other.jar"), b"other").await.unwrap();
            super::place_jar(&cached, &mods, target, ["a-1.jar"].into_iter())
                .await
                .unwrap();
            assert_eq!(tokio::fs::read(mods.join(target)).await.unwrap(), b"new");
            assert!(mods.join("other.jar").exists());
            assert_eq!(std::fs::read_dir(&mods).unwrap().count(), 2, "{target}");
        }
    }

    #[tokio::test]
    async fn updates_replace_only_the_same_mod_of_a_project() {
        let tmp = polyio::tempdir().await.expect("dir");
        let mods = tmp.dir_path().join("mods");
        polyio::create_dir_all(&mods).await.unwrap();
        write_jar(&mods.join("foo-1.jar.disabled"), r#"{"id":"foo"}"#).await;
        write_jar(&mods.join("foo-chat.jar"), r#"{"id":"foochat"}"#).await;
        write_jar(&mods.join("plain.jar"), "{}").await;
        let sources = ["foo-1.jar", "foo-chat.jar", "plain.jar"]
            .map(|file| {
                let source = ModSource {
                    provider: ProviderId::CurseForge,
                    project_id: "foo".into(),
                    version_id: "v".into(),
                    version_number: "1.0".into(),
                };
                (file.to_string(), source)
            })
            .into();
        let provider = ProviderId::CurseForge;
        let ids = ["foo".to_string()];
        let listed = list_mods(tmp.dir_path(), "mods").await;
        for updating in [None, Some("foo-1.jar.disabled"), Some("foo-chat.jar")] {
            let found =
                super::replaced_jars(&mods, &sources, provider, "foo", &ids, updating).await;
            assert_eq!(found, ["foo-1.jar"]);
            assert!(super::all_disabled(&listed, |m| super::is_one_of(m, &found)));
        }
        assert!(!super::all_disabled(&listed, |m| super::is_one_of(m, &["foo-chat.jar".into()])));
        assert!(!super::all_disabled(&listed, |m| super::is_one_of(m, &[])));
        let renamed = ["bar".to_string()];
        for (project, updating, expected) in [
            ("foo", Some("foo-1.jar.disabled"), &["foo-1.jar"][..]),
            ("foo", Some("plain.jar"), &["plain.jar"]),
            ("foo", Some("unknown.jar"), &[]),
            ("other", Some("foo-1.jar"), &[]),
            ("foo", None, &[]),
        ] {
            let found =
                super::replaced_jars(&mods, &sources, provider, project, &renamed, updating).await;
            assert_eq!(found, expected);
        }
        for (updating, expected) in [
            (None, "plain.jar"),
            (Some("foo-1.jar.disabled"), "foo-1.jar"),
        ] {
            let found = super::replaced_jars(&mods, &sources, provider, "foo", &[], updating).await;
            assert_eq!(found, [expected]);
        }
    }

    #[tokio::test]
    async fn a_failed_cleanup_keeps_a_working_jar() {
        for (existing, kept) in [
            (Some("foo.jar"), true),
            (Some("foo-1.jar"), true),
            (None, false),
        ] {
            let tmp = polyio::tempdir().await.expect("dir");
            let mods = tmp.dir_path().join("mods");
            polyio::create_dir_all(mods.join("stuck.jar")).await.unwrap();
            let cached = tmp.dir_path().join("cached.jar");
            tokio::fs::write(&cached, b"new").await.unwrap();
            if let Some(name) = existing {
                tokio::fs::write(mods.join(name), b"old").await.unwrap();
            }
            let replaced = ["foo-1.jar", "stuck.jar"].into_iter();
            assert!(super::place_jar(&cached, &mods, "foo.jar", replaced).await.is_err());
            assert_eq!(mods.join("foo.jar").exists(), kept);
        }

        let tmp = polyio::tempdir().await.expect("dir");
        let target = tmp.dir_path().join("foo.jar");
        tokio::fs::write(&target, b"old").await.unwrap();
        let missing = tmp.dir_path().join("missing.jar");
        assert!(super::copy_jar(&missing, &target).await.is_err());
        assert_eq!(tokio::fs::read(&target).await.unwrap(), b"old");
    }

    #[tokio::test]
    async fn updates_know_disabled_mods_and_ids_come_from_enabled_jars() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        polyio::create_dir_all(dir.join("mods")).await.unwrap();
        for (file, meta) in [
            ("a.jar.disabled", r#"{"id":"aaa"}"#),
            ("b.jar", r#"{"id":"bbb","provides":["ccc"]}"#),
        ] {
            write_jar(&dir.join("mods").join(file), meta).await;
        }
        let source = |id: &str| ModSource {
            provider: ProviderId::Modrinth,
            project_id: id.into(),
            version_id: "v".into(),
            version_number: "1.0".into(),
        };
        record_sources(
            dir,
            "mods",
            [("a.jar".into(), source("a")), ("b.jar".into(), source("b"))],
        )
        .await
        .unwrap();

        let mods = list_mods(dir, "mods").await;
        assert!(all_disabled(&mods, |m| from_project(m, ProviderId::Modrinth, "a")));
        assert!(!all_disabled(&mods, |m| from_project(m, ProviderId::CurseForge, "a")));
        assert!(!all_disabled(&mods, |m| from_project(m, ProviderId::Modrinth, "b")));
        assert!(!all_disabled(&mods, |m| from_project(m, ProviderId::Modrinth, "new")));
        assert_eq!(
            super::enabled_projects(&mods, ProviderId::Modrinth),
            ["b".to_string()].into()
        );
        assert!(super::enabled_projects(&mods, ProviderId::CurseForge).is_empty());
        assert_eq!(super::unchecked(&mods, &[].into()), ["b.jar"]);
        assert!(super::unchecked(&mods, &["b.jar"].into()).is_empty());
        let ids = enabled_ids(&dir.join("mods")).await;
        assert_eq!(ids, ["bbb".to_string(), "ccc".to_string()].into());

        assert_eq!(parse_meta("plugin.yml", b"name: Vault\n").meta.ids, ["Vault"]);
        let old_forge = br#"[{"modid":"one"},{"modid":"examplemod"}]"#;
        assert_eq!(parse_meta("mcmod.info", old_forge).meta.ids, ["one"]);
    }

    #[test]
    fn every_required_dependency_is_kept_and_only_unmet_ones_are_reported() {
        use oneclient_content::packages::{DependencyKind, VersionDependency, VersionDetail};
        let dep = |project: Option<&str>, version: Option<&str>, name: Option<&str>, kind| {
            VersionDependency {
                project_id: project.map(Into::into),
                version_id: version.map(Into::into),
                kind,
                name: name.map(Into::into),
            }
        };
        let root = VersionDetail {
            version_id: "v".into(),
            project_id: "root".into(),
            name: String::new(),
            version_number: String::new(),
            changelog: None,
            dependencies: vec![
                dep(Some("p"), Some("pin"), None, DependencyKind::Required),
                dep(None, Some("pin"), None, DependencyKind::Required),
                dep(None, None, Some("External"), DependencyKind::Required),
                dep(Some("extra"), None, None, DependencyKind::Optional),
            ],
            game_versions: Vec::new(),
            loaders: Vec::new(),
            published: chrono::Utc::now(),
            downloads: 0,
            files: Vec::new(),
        };
        use super::Wanted::{Name, Project, Version};
        match super::required(&root).as_slice() {
            [Project(p), Version(v), Name(n)] => {
                assert_eq!([p.as_str(), v, n], ["p", "pin", "External"]);
            }
            _ => panic!("a required dependency was dropped"),
        }

        let pair = |slug: &str, name: &str| (slug.to_string(), name.to_string());
        let wanted = vec![
            pair("fabric-api", "Fabric API"),
            pair("External", "External"),
            pair("cloth-config", "Cloth Config API"),
            pair("gone", "Gone"),
            pair("gone", "Gone"),
        ];
        let found = ["fabric-api", "external", "cloth config api"].map(String::from);
        assert_eq!(super::unmet(wanted, &found.into()), ["Gone"]);
    }

    #[test]
    fn newest_plugin_build_prefers_releases() {
        use oneclient_content::packages::{ReleaseType, VersionSummary};
        let build = |id: &str, day: u32, release_type| VersionSummary {
            version_id: id.into(),
            project_id: "p".into(),
            name: id.into(),
            version_number: id.into(),
            published: chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 1, day, 0, 0, 0)
                .unwrap(),
            release_type,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            downloads: 0,
            file_size: 0,
            dependencies: Vec::new(),
            blocked: false,
        };
        let builds = [
            build("old", 1, ReleaseType::Release),
            build("new", 5, ReleaseType::Release),
            build("beta", 9, ReleaseType::Beta),
        ];
        assert_eq!(
            super::newest_build(&builds).map(|v| v.version_id.as_str()),
            Some("new")
        );
        let offered = |at: usize| {
            super::newer_build(&builds, Some(builds[at].published)).map(|v| v.version_id.as_str())
        };
        assert_eq!(offered(0), Some("new"));
        assert_eq!(offered(1), None);
        assert_eq!(offered(2), None);
        assert_eq!(
            super::newest_build(&builds[2..]).map(|v| v.version_id.as_str()),
            Some("beta")
        );
        assert!(super::newest_build(&[]).is_none());
    }

    #[test]
    fn reads_old_forge_mcmod_info_in_both_layouts() {
        let flat = parse_meta(
            "mcmod.info",
            "\u{feff}[{\"modid\":\"journeymap\",\"name\":\"JourneyMap\",\"version\":\"5.7.1\",\"description\":\"Maps\",\"authorList\":[\"techbrew\",\"mysticdrew\"],\"logoFile\":\"/assets/jm/logo.png\"}]".as_bytes(),
        );
        assert_eq!(flat.found.name.as_deref(), Some("JourneyMap"));
        assert_eq!(flat.found.authors, ["techbrew", "mysticdrew"]);
        assert_eq!(flat.icon_path.as_deref(), Some("assets/jm/logo.png"));

        let wrapped = parse_meta(
            "mcmod.info",
            br#"{"modListVersion":2,"modList":[{"modid":"x","name":"Thing","version":"${version}"}]}"#,
        );
        assert_eq!(wrapped.found.name.as_deref(), Some("Thing"));
        assert_eq!(wrapped.found.version, None);
    }

    #[test]
    fn reads_bukkit_plugin_yml() {
        let listed = parse_meta(
            "plugin.yml",
            b"name: LuckPerms\nversion: '5.4.102'\nmain: me.lucko.Main\nauthor: Luck\ndescription: \"Permissions\"\ncommands:\n  lp:\n    description: nested\n",
        );
        assert_eq!(listed.found.name.as_deref(), Some("LuckPerms"));
        assert_eq!(listed.found.version.as_deref(), Some("5.4.102"));
        assert_eq!(listed.found.description.as_deref(), Some("Permissions"));
        assert_eq!(listed.found.authors, ["Luck"]);

        let inline = parse_meta("plugin.yml", b"name: A\nauthors: [x, 'y']\n");
        assert_eq!(inline.found.authors, ["x", "y"]);
        let block = parse_meta(
            "plugin.yml",
            b"name: A\nauthors:\n  - x\n  - y\nversion: 1\n",
        );
        assert_eq!(block.found.authors, ["x", "y"]);
    }

    #[test]
    fn reads_fabric_and_forge_metadata() {
        let fabric = parse_meta(
            "fabric.mod.json",
            br#"{"id":"lithium","name":"Lithium","version":"0.15.0","authors":["jellysquid3",{"name":"2No2Name"}],"icon":{"16":"a.png","128":"assets/lithium/icon.png"}}"#,
        );
        assert_eq!(fabric.found.name.as_deref(), Some("Lithium"));
        assert_eq!(fabric.found.version.as_deref(), Some("0.15.0"));
        assert_eq!(fabric.found.authors, ["jellysquid3", "2No2Name"]);
        assert_eq!(fabric.icon_path.as_deref(), Some("assets/lithium/icon.png"));

        let forge = parse_meta(
            "META-INF/mods.toml",
            b"modLoader=\"javafml\"\nlogoFile=\"logo.png\"\n[[mods]]\nmodId=\"jei\"\nversion=\"${file.jarVersion}\"\ndisplayName=\"Just Enough Items\"\nauthors=\"mezz\"\n",
        );
        assert_eq!(forge.found.name.as_deref(), Some("Just Enough Items"));
        assert_eq!(forge.found.version, None);
        assert_eq!(forge.found.authors, ["mezz"]);
        assert_eq!(forge.icon_path.as_deref(), Some("logo.png"));
    }
}
