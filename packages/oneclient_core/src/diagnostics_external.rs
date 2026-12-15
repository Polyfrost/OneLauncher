use std::collections::HashSet;
use std::path::{Path, PathBuf};

use directories::BaseDirs;
use oneclient_common::domain::GameLoader;
use serde_json::Value;

use crate::diagnostics_runner::DetectedExternalTarget;
use crate::migration::launchers::detect_all as detect_builtin_launchers;

/// Detects external Minecraft client instances across Prism/PolyMC/MultiMC, Modrinth App,
/// Pandora Launcher, Lunar Client, NoRisk Client, CurseForge, ATLauncher, GDLauncher,
/// Feather Client, Badlion Client, and Official `.minecraft` profiles.
pub async fn detect_all_external_targets(
    cluster_mc_version: &str,
    cluster_loader: GameLoader,
) -> Vec<DetectedExternalTarget> {
    let mut targets = Vec::new();
    let mut seen_keys: HashSet<(String, String, String, GameLoader)> = HashSet::new();

    // 1. Run builtin launcher detector (Prism / PolyMC / MultiMC / Modrinth) concurrently with
    //    additional external client filesystem scanning.
    let (detections, extra) = tokio::join!(
        detect_builtin_launchers(),
        tokio::task::spawn_blocking(scan_additional_clients_sync)
    );

    let mut builtin_mods_dirs = Vec::new();
    let mut builtin_entries = Vec::new();
    for detection in detections {
        let launcher_name = detection.launcher.display_name().to_string();
        for inst in detection.instances {
            if inst.unsupported_loader.is_some() {
                continue;
            }
            builtin_mods_dirs.push(inst.game_dir.join("mods"));
            builtin_entries.push((launcher_name.clone(), inst));
        }
    }

    let builtin_counts = if builtin_mods_dirs.is_empty() {
        Vec::new()
    } else {
        tokio::task::spawn_blocking(move || {
            builtin_mods_dirs
                .into_iter()
                .map(|dir| count_top_level_jars(&dir))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default()
    };

    for ((launcher_name, inst), mod_count) in builtin_entries.into_iter().zip(
        builtin_counts
            .into_iter()
            .chain(std::iter::repeat(0usize)),
    ) {
        push_unique_target(
            &mut targets,
            &mut seen_keys,
            DetectedExternalTarget {
                launcher_name,
                id: inst.id,
                name: inst.name,
                mc_version: inst.mc_version,
                loader: inst.loader,
                loader_version: inst.loader_version,
                game_dir: inst.game_dir,
                mods_dir_override: None,
                java_path: inst.settings.java_path,
                mem_max: inst.settings.mem_max,
                jvm_args: inst.settings.jvm_args,
                env: inst.settings.env,
                resolution: inst.settings.resolution,
                mod_count,
            },
        );
    }

    // 2. Append additional client detectors
    for target in extra.unwrap_or_default() {
        push_unique_target(&mut targets, &mut seen_keys, target);
    }

    sort_targets_for_cluster(&mut targets, cluster_mc_version, cluster_loader);
    targets
}

/// Inspects a user-picked directory (any supported launcher instance folder, portable launcher root,
/// or generic `.minecraft` / `mods/` folder) and builds a `DetectedExternalTarget`.
pub async fn inspect_external_instance_folder(
    folder: PathBuf,
    fallback_mc_version: String,
    fallback_loader: GameLoader,
) -> Result<DetectedExternalTarget, String> {
    if !folder.exists() || !folder.is_dir() {
        return Err("Selected path is not an existing directory.".to_string());
    }

    if let Ok(Some(detection)) = crate::migration::launchers::detect_folder(folder.clone()).await
        && let Some(inst) = detection
            .instances
            .into_iter()
            .find(|i| i.unsupported_loader.is_none())
    {
        let mods_dir = inst.game_dir.join("mods");
        let mod_count = tokio::task::spawn_blocking(move || count_top_level_jars(&mods_dir))
            .await
            .unwrap_or(0);
        return Ok(DetectedExternalTarget {
            launcher_name: detection.launcher.display_name().to_string(),
            id: inst.id,
            name: inst.name,
            mc_version: inst.mc_version,
            loader: inst.loader,
            loader_version: inst.loader_version,
            game_dir: inst.game_dir,
            mods_dir_override: None,
            java_path: inst.settings.java_path,
            mem_max: inst.settings.mem_max,
            jvm_args: inst.settings.jvm_args,
            env: inst.settings.env,
            resolution: inst.settings.resolution,
            mod_count,
        });
    }

    tokio::task::spawn_blocking(move || {
        inspect_manual_folder_sync(&folder, &fallback_mc_version, fallback_loader)
    })
    .await
    .map_err(|err| format!("Failed to inspect folder: {err}"))?
}

fn push_unique_target(
    targets: &mut Vec<DetectedExternalTarget>,
    seen_keys: &mut HashSet<(String, String, String, GameLoader)>,
    target: DetectedExternalTarget,
) {
    let key = (
        normalize_path_key(&target.game_dir),
        target
            .mods_dir_override
            .as_deref()
            .map(normalize_path_key)
            .unwrap_or_default(),
        target.mc_version.to_ascii_lowercase(),
        target.loader,
    );
    if seen_keys.insert(key) {
        targets.push(target);
    }
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let unified = stripped.replace('\\', "/");
    if cfg!(windows) {
        unified.to_ascii_lowercase()
    } else {
        unified
    }
}

fn sort_targets_for_cluster(
    targets: &mut [DetectedExternalTarget],
    cluster_mc_version: &str,
    cluster_loader: GameLoader,
) {
    let cluster_major = cluster_mc_version.split('.').next().unwrap_or("");
    targets.sort_by(|a, b| {
        let score = |t: &DetectedExternalTarget| -> (u8, usize, String) {
            let exact = u8::from(t.mc_version == cluster_mc_version && t.loader == cluster_loader);
            let same_ver = u8::from(t.mc_version == cluster_mc_version);
            let same_major = u8::from(
                !cluster_major.is_empty() && t.mc_version.split('.').next() == Some(cluster_major),
            );
            let same_loader = u8::from(t.loader == cluster_loader);
            let tier = exact * 8 + same_ver * 4 + same_major * 2 + same_loader;
            (tier, t.mod_count, t.name.to_ascii_lowercase())
        };
        let sa = score(a);
        let sb = score(b);
        sb.0.cmp(&sa.0)
            .then_with(|| sb.1.cmp(&sa.1))
            .then_with(|| sa.2.cmp(&sb.2))
    });
}

fn scan_additional_clients_sync() -> Vec<DetectedExternalTarget> {
    let mut out = Vec::new();
    let appdata = env_dir("APPDATA");
    let local_appdata = env_dir("LOCALAPPDATA");
    let user_profile = env_dir("USERPROFILE");
    let home = BaseDirs::new().map(|d| d.home_dir().to_path_buf());

    // Pandora Launcher
    for root in pandora_roots(appdata.as_deref(), home.as_deref()) {
        out.extend(scan_pandora_instances(&root));
    }

    // Lunar Client (modern & legacy)
    for root in lunar_roots(appdata.as_deref(), home.as_deref()) {
        out.extend(scan_lunar_root(&root, appdata.as_deref(), home.as_deref()));
    }

    // NoRisk Client
    for root in norisk_roots(appdata.as_deref(), local_appdata.as_deref(), home.as_deref()) {
        out.extend(scan_norisk_root(&root));
    }

    // CurseForge App
    for root in curseforge_roots(user_profile.as_deref(), appdata.as_deref(), home.as_deref()) {
        out.extend(scan_curseforge_instances(&root));
    }

    // ATLauncher
    for root in atlauncher_roots(appdata.as_deref(), home.as_deref()) {
        out.extend(scan_atlauncher_instances(&root));
    }

    // GDLauncher / GDLauncher Carbon
    for root in gdlauncher_roots(appdata.as_deref(), home.as_deref()) {
        out.extend(scan_gdlauncher_instances(&root));
    }

    // Feather Client
    for root in feather_roots(appdata.as_deref(), home.as_deref()) {
        out.extend(scan_feather_root(&root, appdata.as_deref(), home.as_deref()));
    }

    // Badlion Client
    for root in badlion_roots(appdata.as_deref(), home.as_deref()) {
        out.extend(scan_badlion_root(&root, appdata.as_deref(), home.as_deref()));
    }

    // Official Minecraft Launcher (.minecraft)
    for root in official_mc_roots(appdata.as_deref(), home.as_deref()) {
        out.extend(scan_official_mc_root(&root));
    }

    out
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn default_dot_minecraft(appdata: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let candidates = [
        appdata.map(|p| p.join(".minecraft")),
        home.map(|p| p.join("AppData").join("Roaming").join(".minecraft")),
        home.map(|p| p.join(".minecraft")),
        home.map(|p| p.join("Library").join("Application Support").join("minecraft")),
    ];
    candidates.into_iter().flatten().find(|p| p.is_dir())
}

fn pandora_roots(appdata: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(a) = appdata {
        roots.push(a.join("PandoraLauncher").join("instances"));
    }
    if let Some(h) = home {
        roots.push(h.join(".local").join("share").join("PandoraLauncher").join("instances"));
        roots.push(h.join("Library").join("Application Support").join("PandoraLauncher").join("instances"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn lunar_roots(appdata: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(h) = home {
        roots.push(h.join(".lunarclient"));
    }
    if let Some(a) = appdata {
        roots.push(a.join("lunarclient"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn norisk_roots(
    appdata: Option<&Path>,
    local_appdata: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for base in [appdata, local_appdata].into_iter().flatten() {
        roots.push(base.join("NoRiskClient"));
        roots.push(base.join(".norisk"));
        roots.push(base.join("norisk"));
        roots.push(base.join("NoRiskLauncher"));
    }
    if let Some(h) = home {
        roots.push(h.join(".norisk"));
        roots.push(h.join(".local").join("share").join("NoRiskClient"));
        roots.push(h.join("Library").join("Application Support").join("NoRiskClient"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn curseforge_roots(
    user_profile: Option<&Path>,
    appdata: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for base in [user_profile, home].into_iter().flatten() {
        roots.push(base.join("curseforge").join("minecraft").join("Instances"));
        roots.push(base.join("Documents").join("curseforge").join("minecraft").join("Instances"));
    }
    if let Some(a) = appdata {
        roots.push(a.join("CurseForge").join("minecraft").join("Instances"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn atlauncher_roots(appdata: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(a) = appdata {
        roots.push(a.join("ATLauncher").join("instances"));
    }
    if let Some(h) = home {
        roots.push(h.join(".local").join("share").join("ATLauncher").join("instances"));
        roots.push(h.join("Library").join("Application Support").join("ATLauncher").join("instances"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn gdlauncher_roots(appdata: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(a) = appdata {
        roots.push(a.join("gdlauncher_next").join("instances"));
        roots.push(a.join("gdlauncher_carbon").join("data").join("instances"));
        roots.push(a.join("gdlauncher_carbon").join("instances"));
    }
    if let Some(h) = home {
        roots.push(h.join(".config").join("gdlauncher_next").join("instances"));
        roots.push(h.join("Library").join("Application Support").join("gdlauncher_next").join("instances"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn feather_roots(appdata: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(a) = appdata {
        roots.push(a.join(".feather"));
        roots.push(a.join("Feather"));
    }
    if let Some(h) = home {
        roots.push(h.join(".feather"));
        roots.push(h.join("Library").join("Application Support").join("feather"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn badlion_roots(appdata: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(a) = appdata {
        roots.push(a.join("Badlion Client"));
    }
    if let Some(h) = home {
        roots.push(h.join(".badlion"));
        roots.push(h.join("Library").join("Application Support").join("Badlion Client"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

fn official_mc_roots(appdata: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(a) = appdata {
        roots.push(a.join(".minecraft"));
    }
    if let Some(h) = home {
        roots.push(h.join(".minecraft"));
        roots.push(h.join("Library").join("Application Support").join("minecraft"));
    }
    roots.into_iter().filter(|p| p.is_dir()).collect()
}

pub(crate) fn scan_pandora_instances(instances_root: &Path) -> Vec<DetectedExternalTarget> {
    let Ok(entries) = std::fs::read_dir(instances_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        if let Some(target) = parse_pandora_instance_dir(&dir) {
            out.push(target);
        }
    }
    out
}

fn parse_pandora_instance_dir(dir: &Path) -> Option<DetectedExternalTarget> {
    let info_path = dir.join("info_v1.json");
    if !info_path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&info_path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let mc_version = json_str(&json, &["minecraft_version", "mc_version", "version"])?;
    let loader = json_str(&json, &["loader", "mod_loader"])
        .as_deref()
        .and_then(parse_loader_str)
        .unwrap_or(GameLoader::Vanilla);
    let loader_version = json_str(&json, &["loader_version"]);

    let folder_key = dir
        .file_name()
        .map_or_else(|| "pandora".to_string(), |s| s.to_string_lossy().into_owned());

    let game_dir = if dir.join(".minecraft").is_dir() {
        dir.join(".minecraft")
    } else if dir.join("mods").is_dir() || dir.join("options.txt").is_file() {
        dir.to_path_buf()
    } else {
        // Fresh unlaunched Pandora instances may not have `.minecraft` created yet.
        dir.join(".minecraft")
    };

    let name = json_str(&json, &["name"]).unwrap_or_else(|| folder_key.clone());
    let mem_max = json_u32(&json, &["memory", "max_memory", "ram_mb", "mem_max"])
        .or_else(|| json.get("memory").and_then(|m| json_u32(m, &["max", "maximum"])));
    let java_path = json_str(&json, &["java_path", "javaPath"]).map(PathBuf::from);
    let jvm_args = json_str(&json, &["jvm_args", "java_args", "jvmArgs"]);
    let mod_count = count_top_level_jars(&game_dir.join("mods"));

    Some(DetectedExternalTarget {
        launcher_name: "Pandora Launcher".to_string(),
        id: format!("pandora:{folder_key}"),
        name,
        mc_version,
        loader,
        loader_version,
        game_dir,
        mods_dir_override: None,
        java_path,
        mem_max,
        jvm_args,
        env: Vec::new(),
        resolution: None,
        mod_count,
    })
}

#[derive(Debug, Default)]
struct LunarSessionMeta {
    mc_version: Option<String>,
    loader: Option<GameLoader>,
    java_path: Option<PathBuf>,
    mem_max: Option<u32>,
}

pub(crate) fn scan_lunar_root(
    lunar_root: &Path,
    appdata: Option<&Path>,
    home: Option<&Path>,
) -> Vec<DetectedExternalTarget> {
    let mut launcher_mem: Option<u32> = None;
    let mut launcher_game_dir: Option<PathBuf> = None;

    let launcher_json_path = lunar_root.join("settings").join("launcher.json");
    if let Ok(raw) = std::fs::read_to_string(&launcher_json_path)
        && let Ok(json) = serde_json::from_str::<Value>(&raw)
        && let Some(settings) = json.get("settings")
    {
        launcher_mem = settings
            .get("allocatedMemory")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        launcher_game_dir = settings
            .get("gameDirectory")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|p| p.is_dir());
    }

    let fallback_game_dir = launcher_game_dir
        .or_else(|| default_dot_minecraft(appdata, home));

    let bundled_jres = discover_lunar_jres(&lunar_root.join("jre"));
    let profiles_dir = lunar_root.join("profiles");
    let Ok(profile_entries) = std::fs::read_dir(&profiles_dir) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in profile_entries.flatten() {
        let profile_dir = entry.path();
        if !profile_dir.is_dir() {
            continue;
        }
        let profile_folder_name = entry.file_name().to_string_lossy().into_owned();
        let session_metas = parse_lunar_sessions(&profile_dir.join("logs"));
        let mut emitted_for_profile = false;

        // Modern Lunar Client stores per-version modded jars at `profiles/<major>/mods/<loader>-<mc_ver>/`
        let mods_root = profile_dir.join("mods");
        if mods_root.is_dir()
            && let Ok(mod_subdirs) = std::fs::read_dir(&mods_root)
        {
            let mut subdirs: Vec<PathBuf> = mod_subdirs
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();

            for subdir in subdirs {
                let dir_name = subdir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let Some((loader, mc_ver)) = parse_loader_version_dir_name(&dir_name) else {
                    continue;
                };
                let matched_session = session_metas.iter().find(|s| {
                    s.mc_version.as_deref() == Some(mc_ver.as_str())
                        && s.loader.is_none_or(|l| l == loader)
                });
                let fallback_session = matched_session.or_else(|| session_metas.first());
                let java_path = fallback_session
                    .and_then(|s| s.java_path.clone())
                    .filter(|p| p.exists())
                    .or_else(|| pick_jre_for_mc(&bundled_jres, &mc_ver));
                let mem_max = fallback_session.and_then(|s| s.mem_max).or(launcher_mem);
                let game_dir = fallback_game_dir
                    .clone()
                    .unwrap_or_else(|| profile_dir.clone());
                let mod_count = count_top_level_jars(&subdir);

                out.push(DetectedExternalTarget {
                    launcher_name: "Lunar Client".to_string(),
                    id: format!("lunar:{profile_folder_name}:{dir_name}"),
                    name: format!("Lunar {mc_ver} ({loader})"),
                    mc_version: mc_ver,
                    loader,
                    loader_version: None,
                    game_dir,
                    mods_dir_override: Some(subdir),
                    java_path,
                    mem_max,
                    jvm_args: None,
                    env: Vec::new(),
                    resolution: None,
                    mod_count,
                });
                emitted_for_profile = true;
            }

            // Fallback: profile has loose jars directly under `profiles/<id>/mods/`
            let loose_count = count_top_level_jars(&mods_root);
            if !emitted_for_profile && loose_count > 0 {
                let session = session_metas.first();
                let mc_ver = session
                    .and_then(|s| s.mc_version.clone())
                    .unwrap_or_else(|| infer_mc_version_from_folder_name(&profile_folder_name));
                let loader = session.and_then(|s| s.loader).unwrap_or(GameLoader::Fabric);
                let java_path = session
                    .and_then(|s| s.java_path.clone())
                    .filter(|p| p.exists())
                    .or_else(|| pick_jre_for_mc(&bundled_jres, &mc_ver));
                let mem_max = session.and_then(|s| s.mem_max).or(launcher_mem);
                let game_dir = fallback_game_dir
                    .clone()
                    .unwrap_or_else(|| profile_dir.clone());

                out.push(DetectedExternalTarget {
                    launcher_name: "Lunar Client".to_string(),
                    id: format!("lunar:{profile_folder_name}"),
                    name: format!("Lunar {mc_ver}"),
                    mc_version: mc_ver,
                    loader,
                    loader_version: None,
                    game_dir,
                    mods_dir_override: Some(mods_root),
                    java_path,
                    mem_max,
                    jvm_args: None,
                    env: Vec::new(),
                    resolution: None,
                    mod_count: loose_count,
                });
                emitted_for_profile = true;
            }
        }

        // Session-log-only Lunar profiles (e.g. Lunar 1.8.9 without external Fabric mods)
        if !emitted_for_profile {
            for session in session_metas {
                let Some(mc_ver) = session.mc_version else {
                    continue;
                };
                let loader = session.loader.unwrap_or(GameLoader::Vanilla);
                let java_path = session
                    .java_path
                    .filter(|p| p.exists())
                    .or_else(|| pick_jre_for_mc(&bundled_jres, &mc_ver));
                let mem_max = session.mem_max.or(launcher_mem);
                let game_dir = fallback_game_dir
                    .clone()
                    .unwrap_or_else(|| profile_dir.clone());
                let empty_mods = profile_dir.join("mods");
                out.push(DetectedExternalTarget {
                    launcher_name: "Lunar Client".to_string(),
                    id: format!("lunar:{profile_folder_name}:{mc_ver}"),
                    name: format!("Lunar {mc_ver}"),
                    mc_version: mc_ver,
                    loader,
                    loader_version: None,
                    game_dir,
                    mods_dir_override: Some(empty_mods),
                    java_path,
                    mem_max,
                    jvm_args: None,
                    env: Vec::new(),
                    resolution: None,
                    mod_count: 0,
                });
            }
        }
    }

    out
}

fn discover_lunar_jres(jre_root: &Path) -> Vec<(u32, PathBuf)> {
    let mut found = Vec::new();
    let Ok(hashes) = std::fs::read_dir(jre_root) else {
        return found;
    };
    for hash_entry in hashes.flatten() {
        let hash_dir = hash_entry.path();
        if !hash_dir.is_dir() {
            continue;
        }
        let Ok(children) = std::fs::read_dir(&hash_dir) else {
            continue;
        };
        for child in children.flatten() {
            let dir = child.path();
            if !dir.is_dir() {
                continue;
            }
            let exe = java_exe_in_dir(&dir);
            if let Some(exe_path) = exe {
                let name = child.file_name().to_string_lossy().to_ascii_lowercase();
                let major = extract_jre_major(&name).unwrap_or(17);
                found.push((major, exe_path));
            }
        }
    }
    found
}

fn java_exe_in_dir(root: &Path) -> Option<PathBuf> {
    let candidates = if cfg!(windows) {
        vec![
            root.join("bin").join("javaw.exe"),
            root.join("bin").join("java.exe"),
        ]
    } else {
        vec![
            root.join("bin").join("java"),
            root.join("Contents").join("Home").join("bin").join("java"),
        ]
    };
    candidates.into_iter().find(|p| p.is_file())
}

fn extract_jre_major(name: &str) -> Option<u32> {
    for prefix in ["jre", "jdk"] {
        if let Some(pos) = name.find(prefix) {
            let rest = &name[pos + prefix.len()..];
            let digits: String = rest
                .trim_start_matches(['-', '_'])
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(v) = digits.parse::<u32>() {
                return Some(v);
            }
        }
    }
    None
}

fn pick_jre_for_mc(jres: &[(u32, PathBuf)], mc_version: &str) -> Option<PathBuf> {
    let target_major = required_java_major_guess(mc_version);
    jres.iter()
        .find(|(m, _)| *m == target_major)
        .or_else(|| jres.iter().find(|(m, _)| *m >= target_major))
        .map(|(_, p)| p.clone())
}

fn required_java_major_guess(mc_version: &str) -> u32 {
    let base = mc_version.split('-').next().unwrap_or(mc_version);
    let mut parts = base.split('.').filter_map(|p| p.parse::<u32>().ok());
    let first = parts.next().unwrap_or(1);
    let second = parts.next().unwrap_or(0);
    let third = parts.next().unwrap_or(0);
    if first >= 26 {
        return 25;
    }
    if first == 1 {
        if second >= 21 || (second == 20 && third >= 5) {
            return 21;
        }
        if second >= 17 {
            return 17;
        }
    }
    8
}

fn parse_lunar_sessions(logs_dir: &Path) -> Vec<LunarSessionMeta> {
    let Ok(entries) = std::fs::read_dir(logs_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("session-") && n.ends_with(".jsonl"))
        })
        .collect();
    // Reverse lexical order puts newest timestamped sessions first.
    files.sort();
    files.reverse();

    let mut metas = Vec::new();
    for file in files.into_iter().take(6) {
        let Ok(content) = std::fs::read_to_string(&file) else {
            continue;
        };
        let mut meta = LunarSessionMeta::default();
        for line in content.lines().take(25) {
            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(text) = obj.get("text").and_then(Value::as_str) else {
                continue;
            };
            if let Some(rest) = text.strip_prefix("[Launcher] Java: ") {
                let path_part = rest.split(" (").next().unwrap_or(rest).trim();
                if !path_part.is_empty() {
                    meta.java_path = Some(PathBuf::from(path_part));
                }
            } else if let Some(rest) = text.strip_prefix("[Launcher] Allocated memory: ") {
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                if let Ok(mb) = digits.parse::<u32>() {
                    meta.mem_max = Some(mb);
                }
            } else if let Some(rest) = text.strip_prefix("[Launcher] Profile: ") {
                // Format: "Lunar 26.4, Fabric, branch master" or "Lunar 1.8.9, branch master"
                let mut segs = rest.split(',').map(str::trim);
                if let Some(ver_seg) = segs.next() {
                    let ver = ver_seg.strip_prefix("Lunar ").unwrap_or(ver_seg).trim();
                    if !ver.is_empty() {
                        meta.mc_version = Some(ver.to_string());
                    }
                }
                if let Some(second) = segs.next()
                    && let Some(loader) = parse_loader_str(second)
                {
                    meta.loader = Some(loader);
                }
            }
        }
        if meta.mc_version.is_some() {
            metas.push(meta);
        }
    }
    metas
}

fn parse_loader_version_dir_name(dir_name: &str) -> Option<(GameLoader, String)> {
    let lower = dir_name.to_ascii_lowercase();
    for (prefix, loader) in [
        ("neoforge-", GameLoader::NeoForge),
        ("fabric-", GameLoader::Fabric),
        ("quilt-", GameLoader::Quilt),
        ("forge-", GameLoader::Forge),
        ("ornithe-", GameLoader::Ornithe),
        ("vanilla-", GameLoader::Vanilla),
    ] {
        if lower.starts_with(prefix) && dir_name.len() > prefix.len() {
            return Some((loader, dir_name[prefix.len()..].to_string()));
        }
    }
    None
}

fn infer_mc_version_from_folder_name(name: &str) -> String {
    match name {
        "1.8" => "1.8.9".to_string(),
        other => other.to_string(),
    }
}

fn scan_norisk_root(root: &Path) -> Vec<DetectedExternalTarget> {
    let mut out = Vec::new();
    for sub in ["profiles", "instances", "meta/profiles"] {
        let dir = root.join(sub);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir()
                && let Some(target) = parse_norisk_instance_dir(&p)
            {
                out.push(target);
            }
        }
    }
    out
}

fn parse_norisk_instance_dir(dir: &Path) -> Option<DetectedExternalTarget> {
    let mut json_opt: Option<Value> = None;
    for candidate in ["profile.json", "norisk_profile.json", "instance.json", "config.json"] {
        let path = dir.join(candidate);
        if path.is_file()
            && let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            json_opt = Some(val);
            break;
        }
    }
    let game_dir = if dir.join(".minecraft").is_dir() {
        dir.join(".minecraft")
    } else if dir.join("minecraft").is_dir() {
        dir.join("minecraft")
    } else {
        dir.to_path_buf()
    };
    if json_opt.is_none()
        && !game_dir.join("mods").is_dir()
        && !game_dir.join("options.txt").is_file()
    {
        return None;
    }

    let folder_key = dir
        .file_name()
        .map_or_else(|| "norisk".to_string(), |s| s.to_string_lossy().into_owned());
    let json = json_opt.unwrap_or(Value::Null);
    let name = json_str(&json, &["name", "profileName", "title"]).unwrap_or_else(|| folder_key.clone());
    let mc_version = json_str(&json, &["mcVersion", "minecraftVersion", "minecraft_version", "gameVersion"])
        .unwrap_or_else(|| infer_mc_version_from_game_dir(&game_dir).unwrap_or_else(|| "1.21.4".to_string()));
    let loader = json_str(&json, &["loader", "modLoader", "loaderType"])
        .as_deref()
        .and_then(parse_loader_str)
        .unwrap_or_else(|| infer_loader_from_game_dir(&game_dir, GameLoader::Fabric));
    let mem_max = json_u32(&json, &["allocatedMemory", "memory", "ram", "maxMemory"]);
    let java_path = json_str(&json, &["javaPath", "java_path"]).map(PathBuf::from);
    let jvm_args = json_str(&json, &["jvmArgs", "javaArgs", "customJvmArgs"]);
    let mod_count = count_top_level_jars(&game_dir.join("mods"));

    Some(DetectedExternalTarget {
        launcher_name: "NoRisk Client".to_string(),
        id: format!("norisk:{folder_key}"),
        name,
        mc_version,
        loader,
        loader_version: None,
        game_dir,
        mods_dir_override: None,
        java_path,
        mem_max,
        jvm_args,
        env: Vec::new(),
        resolution: None,
        mod_count,
    })
}

pub(crate) fn scan_curseforge_instances(instances_root: &Path) -> Vec<DetectedExternalTarget> {
    let Ok(entries) = std::fs::read_dir(instances_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if dir.is_dir()
            && let Some(target) = parse_curseforge_instance_dir(&dir)
        {
            out.push(target);
        }
    }
    out
}

fn parse_curseforge_instance_dir(dir: &Path) -> Option<DetectedExternalTarget> {
    let manifest_path = dir.join("minecraftinstance.json");
    if !manifest_path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&manifest_path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let mc_version = json_str(&json, &["gameVersion"])?;
    let folder_key = dir
        .file_name()
        .map_or_else(|| "curseforge".to_string(), |s| s.to_string_lossy().into_owned());
    let name = json_str(&json, &["name"]).unwrap_or_else(|| folder_key.clone());

    let loader_name = json
        .get("baseModLoader")
        .and_then(|b| json_str(b, &["name"]))
        .unwrap_or_default();
    let (loader, loader_version) = parse_curseforge_loader(&loader_name);
    let mem_max = json_u32(&json, &["allocatedMemory"]);
    let jvm_args = json_str(&json, &["javaArgsOverride"]);
    let mod_count = count_top_level_jars(&dir.join("mods"));

    Some(DetectedExternalTarget {
        launcher_name: "CurseForge".to_string(),
        id: format!("curseforge:{folder_key}"),
        name,
        mc_version,
        loader,
        loader_version,
        game_dir: dir.to_path_buf(),
        mods_dir_override: None,
        java_path: None,
        mem_max,
        jvm_args,
        env: Vec::new(),
        resolution: None,
        mod_count,
    })
}

fn parse_curseforge_loader(raw: &str) -> (GameLoader, Option<String>) {
    let lower = raw.to_ascii_lowercase();
    for (prefix, loader) in [
        ("neoforge-", GameLoader::NeoForge),
        ("fabric-", GameLoader::Fabric),
        ("quilt-", GameLoader::Quilt),
        ("forge-", GameLoader::Forge),
    ] {
        if lower.starts_with(prefix) {
            return (loader, Some(raw[prefix.len()..].to_string()));
        }
    }
    (GameLoader::Vanilla, None)
}

fn scan_atlauncher_instances(instances_root: &Path) -> Vec<DetectedExternalTarget> {
    let Ok(entries) = std::fs::read_dir(instances_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if dir.is_dir()
            && let Some(target) = parse_atlauncher_instance_dir(&dir)
        {
            out.push(target);
        }
    }
    out
}

fn parse_atlauncher_instance_dir(dir: &Path) -> Option<DetectedExternalTarget> {
    let cfg_path = dir.join("instance.json");
    if !cfg_path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&cfg_path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let launcher_obj = json.get("launcher")?;
    let mc_version = json_str(&json, &["id"])?;
    let folder_key = dir
        .file_name()
        .map_or_else(|| "atlauncher".to_string(), |s| s.to_string_lossy().into_owned());
    let name = json_str(launcher_obj, &["name"]).unwrap_or_else(|| folder_key.clone());

    let loader_obj = launcher_obj.get("loaderVersion");
    let loader = loader_obj
        .and_then(|l| json_str(l, &["type"]))
        .as_deref()
        .and_then(parse_loader_str)
        .unwrap_or(GameLoader::Vanilla);
    let loader_version = loader_obj.and_then(|l| json_str(l, &["version"]));
    let mem_max = json_u32(launcher_obj, &["maximumMemory"]);
    let jvm_args = json_str(launcher_obj, &["javaArguments"]);
    let java_path = json_str(launcher_obj, &["javaPath"]).map(PathBuf::from);
    let mod_count = count_top_level_jars(&dir.join("mods"));

    Some(DetectedExternalTarget {
        launcher_name: "ATLauncher".to_string(),
        id: format!("atlauncher:{folder_key}"),
        name,
        mc_version,
        loader,
        loader_version,
        game_dir: dir.to_path_buf(),
        mods_dir_override: None,
        java_path,
        mem_max,
        jvm_args,
        env: Vec::new(),
        resolution: None,
        mod_count,
    })
}

fn scan_gdlauncher_instances(instances_root: &Path) -> Vec<DetectedExternalTarget> {
    let Ok(entries) = std::fs::read_dir(instances_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if dir.is_dir()
            && let Some(target) = parse_gdlauncher_instance_dir(&dir)
        {
            out.push(target);
        }
    }
    out
}

fn parse_gdlauncher_instance_dir(dir: &Path) -> Option<DetectedExternalTarget> {
    let cfg_path = dir.join("config.json");
    if !cfg_path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&cfg_path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let loader_obj = json.get("loader")?;
    let mc_version = json_str(loader_obj, &["mcVersion", "minecraftVersion"])?;
    let loader = json_str(loader_obj, &["loaderType", "type"])
        .as_deref()
        .and_then(parse_loader_str)
        .unwrap_or(GameLoader::Vanilla);
    let loader_version = json_str(loader_obj, &["loaderVersion", "version"]);
    let folder_key = dir
        .file_name()
        .map_or_else(|| "gdlauncher".to_string(), |s| s.to_string_lossy().into_owned());
    let name = json_str(&json, &["name"]).unwrap_or_else(|| folder_key.clone());
    let mem_max = json_u32(&json, &["javaMemory", "memory"]);
    let java_path = json_str(&json, &["customJavaPath", "javaPath"]).map(PathBuf::from);
    let jvm_args = json_str(&json, &["javaArgs", "jvmArgs"]);
    let mod_count = count_top_level_jars(&dir.join("mods"));

    Some(DetectedExternalTarget {
        launcher_name: "GDLauncher".to_string(),
        id: format!("gdlauncher:{folder_key}"),
        name,
        mc_version,
        loader,
        loader_version,
        game_dir: dir.to_path_buf(),
        mods_dir_override: None,
        java_path,
        mem_max,
        jvm_args,
        env: Vec::new(),
        resolution: None,
        mod_count,
    })
}

fn scan_feather_root(
    feather_root: &Path,
    appdata: Option<&Path>,
    home: Option<&Path>,
) -> Vec<DetectedExternalTarget> {
    let user_mods_root = feather_root.join("user-mods");
    let Ok(entries) = std::fs::read_dir(&user_mods_root) else {
        return Vec::new();
    };
    let Some(dot_mc) = default_dot_minecraft(appdata, home) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let mc_version = entry.file_name().to_string_lossy().into_owned();
        let mod_count = count_top_level_jars(&dir);
        out.push(DetectedExternalTarget {
            launcher_name: "Feather Client".to_string(),
            id: format!("feather:{mc_version}"),
            name: format!("Feather {mc_version}"),
            mc_version,
            loader: GameLoader::Fabric,
            loader_version: None,
            game_dir: dot_mc.clone(),
            mods_dir_override: Some(dir),
            java_path: None,
            mem_max: None,
            jvm_args: None,
            env: Vec::new(),
            resolution: None,
            mod_count,
        });
    }
    out
}

fn scan_badlion_root(
    badlion_root: &Path,
    appdata: Option<&Path>,
    home: Option<&Path>,
) -> Vec<DetectedExternalTarget> {
    let Some(dot_mc) = default_dot_minecraft(appdata, home) else {
        return Vec::new();
    };
    if !badlion_root.join("settings.json").is_file()
        && !badlion_root.join("blclient_settings.json").is_file()
        && !badlion_root.join("profiles").is_dir()
    {
        return Vec::new();
    }
    let mods_dir = dot_mc.join("mods");
    let mod_count = count_top_level_jars(&mods_dir);
    let mc_ver = infer_mc_version_from_game_dir(&dot_mc).unwrap_or_else(|| "1.21.4".to_string());
    vec![DetectedExternalTarget {
        launcher_name: "Badlion Client".to_string(),
        id: "badlion:default".to_string(),
        name: format!("Badlion ({mc_ver})"),
        mc_version: mc_ver,
        loader: GameLoader::Vanilla,
        loader_version: None,
        game_dir: dot_mc,
        mods_dir_override: None,
        java_path: None,
        mem_max: None,
        jvm_args: None,
        env: Vec::new(),
        resolution: None,
        mod_count,
    }]
}

pub(crate) fn scan_official_mc_root(dot_mc: &Path) -> Vec<DetectedExternalTarget> {
    let profiles_path = dot_mc.join("launcher_profiles.json");
    let Ok(raw) = std::fs::read_to_string(&profiles_path) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(profiles) = json.get("profiles").and_then(Value::as_object) else {
        return Vec::new();
    };

    let shared_mod_count = count_top_level_jars(&dot_mc.join("mods"));
    let mut out = Vec::new();

    for (key, prof) in profiles {
        let ptype = prof.get("type").and_then(Value::as_str).unwrap_or("");
        let last_ver = prof.get("lastVersionId").and_then(Value::as_str).unwrap_or("");
        let raw_name = prof.get("name").and_then(Value::as_str).unwrap_or("").trim();

        // Skip generic auto-generated "latest-release"/"latest-snapshot" unless named/configured.
        if (ptype == "latest-release" || ptype == "latest-snapshot")
            && raw_name.is_empty()
            && last_ver.starts_with("latest-")
        {
            continue;
        }

        let (loader, mc_version, loader_version) =
            parse_official_version_id(last_ver, dot_mc);
        let Some(mc_version) = mc_version else {
            continue;
        };

        let name = if raw_name.is_empty() {
            format!("{} ({})", last_ver, loader)
        } else {
            raw_name.to_string()
        };
        let game_dir = prof
            .get("gameDir")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| dot_mc.to_path_buf());
        let java_path = prof
            .get("javaDir")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|p| p.exists());
        let jvm_args = prof
            .get("javaArgs")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mem_max = jvm_args.as_deref().and_then(parse_xmx_mb);
        let mod_count = if loader.is_modded() {
            if game_dir == dot_mc {
                shared_mod_count
            } else {
                count_top_level_jars(&game_dir.join("mods"))
            }
        } else {
            0
        };

        out.push(DetectedExternalTarget {
            launcher_name: "Minecraft Launcher".to_string(),
            id: format!("official:{key}"),
            name,
            mc_version,
            loader,
            loader_version,
            game_dir,
            mods_dir_override: None,
            java_path,
            mem_max,
            jvm_args,
            env: Vec::new(),
            resolution: None,
            mod_count,
        });
    }

    out
}

fn parse_official_version_id(
    last_ver: &str,
    dot_mc: &Path,
) -> (GameLoader, Option<String>, Option<String>) {
    let trimmed = last_ver.trim();
    if trimmed.is_empty() {
        return (GameLoader::Vanilla, None, None);
    }

    // 1. Check installed `versions/<id>/<id>.json` metadata (`inheritsFrom` / `mainClass`) first.
    let version_json_path = dot_mc
        .join("versions")
        .join(trimmed)
        .join(format!("{trimmed}.json"));
    if version_json_path.is_file()
        && let Ok(raw) = std::fs::read_to_string(&version_json_path)
        && let Ok(json) = serde_json::from_str::<Value>(&raw)
    {
        let parent_mc = json
            .get("inheritsFrom")
            .or_else(|| json.get("jar"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let main_class = json
            .get("mainClass")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let lower_id = trimmed.to_ascii_lowercase();
        if let Some(mc_ver) = parent_mc {
            let loader = if lower_id.contains("fabric") || main_class.contains("fabricmc") {
                GameLoader::Fabric
            } else if lower_id.contains("quilt") || main_class.contains("quiltmc") {
                GameLoader::Quilt
            } else if lower_id.contains("neoforge") || main_class.contains("neoforged") {
                GameLoader::NeoForge
            } else if lower_id.contains("forge")
                || main_class.contains("fml")
                || main_class.contains("launchwrapper")
            {
                GameLoader::Forge
            } else {
                GameLoader::Vanilla
            };
            let (_, _, lv) = parse_official_version_string(trimmed);
            return (loader, Some(mc_ver), lv);
        }
    }

    let (loader, mc_opt, lv) = parse_official_version_string(trimmed);
    if mc_opt.is_some() {
        return (loader, mc_opt, lv);
    }
    if dot_mc.join("versions").join(trimmed).is_dir() || looks_like_mc_version(trimmed) {
        return (GameLoader::Vanilla, Some(trimmed.to_string()), None);
    }
    (GameLoader::Vanilla, None, None)
}

fn parse_official_version_string(trimmed: &str) -> (GameLoader, Option<String>, Option<String>) {
    // e.g. `fabric-loader-0.16.9-1.21.4` or `fabric-loader-0.20.1-26.3`
    if let Some(rest) = trimmed.strip_prefix("fabric-loader-")
        && let Some((lv, mc)) = rest.rsplit_once('-')
    {
        return (GameLoader::Fabric, Some(mc.to_string()), Some(lv.to_string()));
    }
    // e.g. `quilt-loader-0.27.0-1.21.1`
    if let Some(rest) = trimmed.strip_prefix("quilt-loader-")
        && let Some((lv, mc)) = rest.rsplit_once('-')
    {
        return (GameLoader::Quilt, Some(mc.to_string()), Some(lv.to_string()));
    }
    // e.g. `neoforge-21.1.72` -> `1.21.1`, `neoforge-21.0.167` -> `1.21`, `neoforge-26.3.1` -> `26.3`
    if let Some(rest) = trimmed.strip_prefix("neoforge-") {
        let mut nums = rest.split('.');
        if let (Some(a), Some(b)) = (nums.next(), nums.next())
            && let Ok(first_num) = a.parse::<u32>()
        {
            let second_clean: String = b.chars().take_while(char::is_ascii_digit).collect();
            let mc = if first_num >= 26 {
                format!("{first_num}.{second_clean}")
            } else if second_clean == "0" || second_clean.is_empty() {
                format!("1.{first_num}")
            } else {
                format!("1.{first_num}.{second_clean}")
            };
            return (GameLoader::NeoForge, Some(mc), Some(rest.to_string()));
        }
    }
    // e.g. `1.20.1-forge-47.2.0` or `1.8.9-Forge11.15.1.2318-1.8.9`
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find("-forge") {
        let mc = trimmed[..pos].trim();
        let tail = trimmed[pos + "-forge".len()..].trim_start_matches('-');
        let lv = (!tail.is_empty()).then(|| tail.to_string());
        if looks_like_mc_version(mc) {
            return (GameLoader::Forge, Some(mc.to_string()), lv);
        }
    }
    (GameLoader::Vanilla, None, None)
}

fn inspect_manual_folder_sync(
    folder: &Path,
    fallback_mc_version: &str,
    fallback_loader: GameLoader,
) -> Result<DetectedExternalTarget, String> {
    if let Some(target) = parse_pandora_instance_dir(folder)
        .or_else(|| parse_curseforge_instance_dir(folder))
        .or_else(|| parse_atlauncher_instance_dir(folder))
        .or_else(|| parse_gdlauncher_instance_dir(folder))
        .or_else(|| parse_norisk_instance_dir(folder))
    {
        return Ok(target);
    }

    // Check if the user selected a Lunar profile subfolder like `.lunarclient/profiles/26`
    // or directly picked `profiles/26/mods/fabric-26.4`.
    if let Some(name) = folder.file_name().and_then(|n| n.to_str())
        && let Some((loader, mc_ver)) = parse_loader_version_dir_name(name)
        && count_top_level_jars(folder) > 0
    {
        let dot_mc = default_dot_minecraft(env_dir("APPDATA").as_deref(), BaseDirs::new().map(|d| d.home_dir().to_path_buf()).as_deref())
            .unwrap_or_else(|| folder.to_path_buf());
        return Ok(DetectedExternalTarget {
            launcher_name: "Custom Folder".to_string(),
            id: format!("manual:{}", normalize_path_key(folder)),
            name: format!("{} ({mc_ver})", name),
            mc_version: mc_ver,
            loader,
            loader_version: None,
            game_dir: dot_mc,
            mods_dir_override: Some(folder.to_path_buf()),
            java_path: None,
            mem_max: None,
            jvm_args: None,
            env: Vec::new(),
            resolution: None,
            mod_count: count_top_level_jars(folder),
        });
    }

    let game_dir = if folder.join(".minecraft").is_dir() {
        folder.join(".minecraft")
    } else if folder.join("minecraft").is_dir() {
        folder.join("minecraft")
    } else {
        folder.to_path_buf()
    };

    let has_mods_dir = game_dir.join("mods").is_dir();
    let has_options = game_dir.join("options.txt").is_file();
    let has_config = game_dir.join("config").is_dir();
    let has_saves = game_dir.join("saves").is_dir();
    let has_direct_jars = count_top_level_jars(&game_dir) > 0;

    if !has_mods_dir && !has_options && !has_config && !has_saves && !has_direct_jars {
        return Err(
            "Selected folder does not look like a Minecraft instance (no mods/, config/, options.txt, saves/, or launcher metadata found)."
                .to_string(),
        );
    }

    let mods_override = if !has_mods_dir && has_direct_jars {
        Some(game_dir.clone())
    } else {
        None
    };
    let mods_dir = mods_override.as_deref().unwrap_or(&game_dir).join("mods");
    let count_dir = if mods_override.is_some() {
        mods_override.as_deref().unwrap_or(&game_dir)
    } else {
        &mods_dir
    };
    let mod_count = count_top_level_jars(count_dir);

    let mc_version = infer_mc_version_from_game_dir(&game_dir)
        .unwrap_or_else(|| fallback_mc_version.to_string());
    let loader = infer_loader_from_game_dir(&game_dir, fallback_loader);
    let instance_name = folder
        .file_name()
        .map_or_else(|| "Custom Instance".to_string(), |s| s.to_string_lossy().into_owned());

    Ok(DetectedExternalTarget {
        launcher_name: "Custom Folder".to_string(),
        id: format!("manual:{}", normalize_path_key(folder)),
        name: instance_name,
        mc_version,
        loader,
        loader_version: None,
        game_dir,
        mods_dir_override: mods_override,
        java_path: None,
        mem_max: None,
        jvm_args: None,
        env: Vec::new(),
        resolution: None,
        mod_count,
    })
}

fn infer_mc_version_from_game_dir(game_dir: &Path) -> Option<String> {
    let latest_log = game_dir.join("logs").join("latest.log");
    if let Ok(content) = std::fs::read_to_string(&latest_log) {
        for line in content.lines().take(60) {
            if let Some(pos) = line.find("Loading Minecraft ") {
                let rest = &line[pos + "Loading Minecraft ".len()..];
                let token: String = rest
                    .chars()
                    .take_while(|c| !c.is_whitespace())
                    .collect();
                if looks_like_mc_version(&token) {
                    return Some(token);
                }
            }
        }
    }

    // Check mod JAR filename tags like `sodium-fabric-0.9.3+mc26.3.jar` or `mod-1.21.11.jar`
    let mods_dir = game_dir.join("mods");
    if let Ok(entries) = std::fs::read_dir(&mods_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".jar") {
                continue;
            }
            for token in name.trim_end_matches(".jar").split(['+', '-', '_']) {
                let ver = token.strip_prefix("mc").unwrap_or(token);
                if looks_like_mc_version(ver) && !ver.starts_with("0.") {
                    return Some(ver.to_string());
                }
            }
        }
    }

    None
}

fn infer_loader_from_game_dir(game_dir: &Path, fallback: GameLoader) -> GameLoader {
    if game_dir.join(".fabric").is_dir() {
        return GameLoader::Fabric;
    }
    let latest_log = game_dir.join("logs").join("latest.log");
    if let Ok(content) = std::fs::read_to_string(&latest_log) {
        let head: String = content.lines().take(30).collect::<Vec<_>>().join("\n");
        let lower = head.to_ascii_lowercase();
        if lower.contains("neoforge") {
            return GameLoader::NeoForge;
        }
        if lower.contains("quilt loader") {
            return GameLoader::Quilt;
        }
        if lower.contains("fabric loader") {
            return GameLoader::Fabric;
        }
        if lower.contains("minecraftforge") || lower.contains("fml") {
            return GameLoader::Forge;
        }
    }
    fallback
}

fn count_top_level_jars(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.path().is_file()
                && e.file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(".jar")
        })
        .count()
}

fn parse_loader_str(raw: &str) -> Option<GameLoader> {
    let token = raw
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '-', ' '], "");
    match token.as_str() {
        "fabric" | "fabricloader" => Some(GameLoader::Fabric),
        "quilt" | "quiltloader" => Some(GameLoader::Quilt),
        "neoforge" => Some(GameLoader::NeoForge),
        "forge" | "minecraftforge" => Some(GameLoader::Forge),
        "ornithe" => Some(GameLoader::Ornithe),
        "vanilla" | "minecraft" => Some(GameLoader::Vanilla),
        _ => None,
    }
}

fn parse_xmx_mb(jvm_args: &str) -> Option<u32> {
    for tok in jvm_args.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("-xmx") {
            if let Some(gb) = rest.strip_suffix('g')
                && let Ok(v) = gb.parse::<u32>()
            {
                return Some(v.saturating_mul(1024));
            }
            if let Some(mb) = rest.strip_suffix('m')
                && let Ok(v) = mb.parse::<u32>()
            {
                return Some(v);
            }
        }
    }
    None
}

fn looks_like_mc_version(s: &str) -> bool {
    let base = s.split('-').next().unwrap_or(s);
    let mut parts = base.split('.');
    let Some(first) = parts.next().and_then(|p| p.parse::<u32>().ok()) else {
        return false;
    };
    let Some(_second) = parts.next().and_then(|p| p.parse::<u32>().ok()) else {
        return false;
    };
    (first == 1 || first >= 26) && parts.all(|p| p.parse::<u32>().is_ok())
}

fn json_str(val: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = val.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn json_u32(val: &Value, keys: &[&str]) -> Option<u32> {
    for key in keys {
        if let Some(n) = val
            .get(*key)
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
        {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scans_pandora_lunar_curseforge_official_and_manual_folders() {
        let tmp = polyio::tempdir().await.unwrap();
        let root = tmp.dir_path();

        // 1. Pandora instance
        let pandora_inst = root.join("PandoraLauncher").join("instances").join("26.3");
        std::fs::create_dir_all(pandora_inst.join(".minecraft").join("mods")).unwrap();
        std::fs::write(
            pandora_inst.join("info_v1.json"),
            r#"{"minecraft_version":"26.3","loader":"fabric"}"#,
        )
        .unwrap();
        std::fs::write(
            pandora_inst.join(".minecraft").join("mods").join("sodium-mc26.3.jar"),
            b"jar",
        )
        .unwrap();

        let pandora_targets = scan_pandora_instances(&root.join("PandoraLauncher").join("instances"));
        assert_eq!(pandora_targets.len(), 1);
        assert_eq!(pandora_targets[0].launcher_name, "Pandora Launcher");
        assert_eq!(pandora_targets[0].mc_version, "26.3");
        assert_eq!(pandora_targets[0].loader, GameLoader::Fabric);
        assert_eq!(pandora_targets[0].mod_count, 1);

        // 2. Modern Lunar Client profile + session metadata
        let dot_mc = root.join("dot_minecraft");
        std::fs::create_dir_all(dot_mc.join("mods")).unwrap();
        let lunar_root = root.join(".lunarclient");
        std::fs::create_dir_all(lunar_root.join("settings")).unwrap();
        std::fs::write(
            lunar_root.join("settings").join("launcher.json"),
            format!(
                r#"{{"settings":{{"allocatedMemory":3072,"gameDirectory":{:?}}}}}"#,
                dot_mc
            ),
        )
        .unwrap();
        let lunar_mods = lunar_root
            .join("profiles")
            .join("26")
            .join("mods")
            .join("fabric-26.4");
        std::fs::create_dir_all(&lunar_mods).unwrap();
        std::fs::create_dir_all(lunar_mods.join("dependencies")).unwrap();
        std::fs::write(lunar_mods.join("fabric-api-0.169.2+26.4.jar"), b"jar").unwrap();
        std::fs::write(
            lunar_mods.join("dependencies").join("nested.jar"),
            b"ignored",
        )
        .unwrap();
        let lunar_logs = lunar_root.join("profiles").join("26").join("logs");
        std::fs::create_dir_all(&lunar_logs).unwrap();
        std::fs::write(
            lunar_logs.join("session-123.jsonl"),
            "{\"text\":\"[Launcher] Allocated memory: 4096 MB\"}\n{\"text\":\"[Launcher] Profile: Lunar 26.4, Fabric, branch master\"}\n",
        )
        .unwrap();

        let lunar_targets = scan_lunar_root(&lunar_root, None, None);
        assert_eq!(lunar_targets.len(), 1);
        assert_eq!(lunar_targets[0].launcher_name, "Lunar Client");
        assert_eq!(lunar_targets[0].mc_version, "26.4");
        assert_eq!(lunar_targets[0].loader, GameLoader::Fabric);
        assert_eq!(lunar_targets[0].mem_max, Some(4096));
        assert_eq!(lunar_targets[0].mod_count, 1);
        assert_eq!(lunar_targets[0].mods_dir_override.as_deref(), Some(lunar_mods.as_path()));

        // 3. CurseForge instance
        let cf_inst = root.join("CurseForge").join("Instances").join("Prominence");
        std::fs::create_dir_all(cf_inst.join("mods")).unwrap();
        std::fs::write(
            cf_inst.join("minecraftinstance.json"),
            r#"{"name":"Prominence II","gameVersion":"1.20.1","allocatedMemory":6144,"baseModLoader":{"name":"fabric-0.15.11"}}"#,
        )
        .unwrap();
        let cf_targets = scan_curseforge_instances(&root.join("CurseForge").join("Instances"));
        assert_eq!(cf_targets.len(), 1);
        assert_eq!(cf_targets[0].name, "Prominence II");
        assert_eq!(cf_targets[0].mem_max, Some(6144));
        assert_eq!(cf_targets[0].loader, GameLoader::Fabric);

        // 4. Official Launcher profile
        std::fs::write(
            dot_mc.join("launcher_profiles.json"),
            r#"{"profiles":{"fabric":{"type":"custom","name":"My Fabric 26.3","lastVersionId":"fabric-loader-0.20.1-26.3","javaArgs":"-Xmx5G -XX:+UseG1GC"}}}"#,
        )
        .unwrap();
        let official_targets = scan_official_mc_root(&dot_mc);
        assert_eq!(official_targets.len(), 1);
        assert_eq!(official_targets[0].mc_version, "26.3");
        assert_eq!(official_targets[0].loader, GameLoader::Fabric);
        assert_eq!(official_targets[0].mem_max, Some(5120));

        // 5. Manual generic folder inspection
        let manual = root.join("MyCustomPack");
        std::fs::create_dir_all(manual.join(".minecraft").join("logs")).unwrap();
        std::fs::create_dir_all(manual.join(".minecraft").join("mods")).unwrap();
        std::fs::write(
            manual.join(".minecraft").join("logs").join("latest.log"),
            "[12:00:00] [main/INFO]: Loading Minecraft 26.3 with Fabric Loader 0.20.1\n",
        )
        .unwrap();
        std::fs::write(manual.join(".minecraft").join("mods").join("lithium.jar"), b"jar").unwrap();
        let manual_target = inspect_external_instance_folder(
            manual,
            "1.21.11".to_string(),
            GameLoader::Vanilla,
        )
        .await
        .expect("manual folder inspection");
        assert_eq!(manual_target.mc_version, "26.3");
        assert_eq!(manual_target.loader, GameLoader::Fabric);
        assert_eq!(manual_target.mod_count, 1);

        // 6. Unlaunched Pandora instance & distinct folders with duplicate display name
        let pandora_unlaunched = root.join("PandoraLauncher").join("instances").join("fresh_inst");
        std::fs::create_dir_all(&pandora_unlaunched).unwrap();
        std::fs::write(
            pandora_unlaunched.join("info_v1.json"),
            r#"{"name":"DuplicateName","minecraft_version":"1.21.11","loader":"fabric"}"#,
        )
        .unwrap();
        let pandora_inst2 = root.join("PandoraLauncher").join("instances").join("other_inst");
        std::fs::create_dir_all(pandora_inst2.join(".minecraft")).unwrap();
        std::fs::write(
            pandora_inst2.join("info_v1.json"),
            r#"{"name":"DuplicateName","minecraft_version":"1.21.11","loader":"fabric"}"#,
        )
        .unwrap();
        let pandora_all = scan_pandora_instances(&root.join("PandoraLauncher").join("instances"));
        assert_eq!(pandora_all.len(), 3);
        let fresh = pandora_all
            .iter()
            .find(|t| t.id == "pandora:fresh_inst")
            .expect("unlaunched Pandora instance");
        let other = pandora_all
            .iter()
            .find(|t| t.id == "pandora:other_inst")
            .expect("second Pandora instance with same display name");
        assert_ne!(fresh.id, other.id);

        // 7. Official version ID edge cases + versions/<id>/<id>.json inheritsFrom
        let ver_dir = dot_mc.join("versions").join("custom-neoforge");
        std::fs::create_dir_all(&ver_dir).unwrap();
        std::fs::write(
            ver_dir.join("custom-neoforge.json"),
            r#"{"id":"custom-neoforge","inheritsFrom":"1.21","mainClass":"net.neoforged.fml.loading.FMLClientLaunchProvider"}"#,
        )
        .unwrap();
        assert_eq!(
            parse_official_version_id("custom-neoforge", &dot_mc),
            (GameLoader::NeoForge, Some("1.21".to_string()), None)
        );
        assert_eq!(
            parse_official_version_id("neoforge-21.0.167", &dot_mc),
            (GameLoader::NeoForge, Some("1.21".to_string()), Some("21.0.167".to_string()))
        );
        assert_eq!(
            parse_official_version_id("neoforge-26.3.1", &dot_mc),
            (GameLoader::NeoForge, Some("26.3".to_string()), Some("26.3.1".to_string()))
        );
        assert_eq!(
            parse_official_version_id("1.8.9-Forge11.15.1.2318-1.8.9", &dot_mc),
            (
                GameLoader::Forge,
                Some("1.8.9".to_string()),
                Some("11.15.1.2318-1.8.9".to_string())
            )
        );
    }
}
