//! What the picked instances actually hold, part by part, for the "What
//! should come along?" screen: counts first (cheap, a few folder listings),
//! sizes after (a walk that can be called off)
//!
//! Everything is read from [`Part::locations`], the same table the import
//! copies from. Things several instances share (Lunar's one `.minecraft`)
//! are counted once; the bytes count every copy, since each destination
//! gets its own

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub use tokio_util::sync::CancellationToken;

use super::{ExternalInstance, Part};

/// One part as found in the picked instances
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartFinding {
    pub part: Part,
    /// Things found (worlds, packs, servers, ...), each once however many
    /// instances share it. For settings-like parts, the instances that
    /// have them
    pub count: usize,
    /// `false` when the part is there but could not be counted (a
    /// `servers.dat` that would not read); show it without a number
    pub counted: bool,
    /// What copying it takes, every destination counted; `None` until
    /// measured
    pub bytes: Option<u64>,
    /// How many of the instances have any of it
    pub instances: usize,
    /// For [`Part::Other`], the names of what it holds, a few at most
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportSurvey {
    /// Only parts that were found, in [`Part::ALL`] order
    pub findings: Vec<PartFinding>,
    /// Every finding's bytes, once all of them are measured
    pub total_bytes: Option<u64>,
}

impl ImportSurvey {
    pub fn get(&self, part: Part) -> Option<&PartFinding> {
        self.findings.iter().find(|f| f.part == part)
    }

    /// The parts that were found
    pub fn parts(&self) -> impl Iterator<Item = Part> + '_ {
        self.findings.iter().map(|f| f.part)
    }
}

/// How many names [`PartFinding::names`] keeps
const NAMES_SHOWN: usize = 8;
/// Folders deep enough for schematics and jars in version folders
const ITEM_DEPTH: usize = 4;
const MODS_SKIP: &[&str] = &[".index", ".connector", "dependencies"];

/// Counts only: folder listings, no sizes
pub async fn survey_counts(instances: &[ExternalInstance]) -> ImportSurvey {
    let instances = instances.to_vec();
    tokio::task::spawn_blocking(move || survey_blocking(&instances, None))
        .await
        .unwrap_or_default()
}

/// Counts and sizes; sizes stay `None` if `cancel` fires first
pub async fn survey_sizes(
    instances: &[ExternalInstance],
    cancel: CancellationToken,
) -> ImportSurvey {
    let instances = instances.to_vec();
    tokio::task::spawn_blocking(move || survey_blocking(&instances, Some(&cancel)))
        .await
        .unwrap_or_default()
}

fn survey_blocking(
    instances: &[ExternalInstance],
    cancel: Option<&CancellationToken>,
) -> ImportSurvey {
    let mut sizes = SizeCache::default();
    let mut findings = Vec::new();
    let mut measured = cancel.is_some();

    for part in Part::ALL {
        let Some(mut finding) = count_part(part, instances) else {
            continue;
        };
        if let Some(cancel) = cancel {
            finding.bytes = part_bytes(part, instances, &mut sizes, cancel);
            measured &= finding.bytes.is_some();
        }
        findings.push(finding);
    }

    let total_bytes = measured.then(|| findings.iter().filter_map(|f| f.bytes).sum());
    ImportSurvey {
        findings,
        total_bytes,
    }
}

/// The real path where it can be had, so shared folders compare equal
fn key(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn entries(dir: &Path) -> Vec<std::fs::DirEntry> {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default()
}

fn lower_name(entry: &std::fs::DirEntry) -> String {
    entry.file_name().to_string_lossy().to_ascii_lowercase()
}

fn has_entries(path: &Path) -> bool {
    if path.is_file() {
        return true;
    }
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
}

/// The things one location of a part holds, as keys to count once each
fn items_in(part: Part, location: &Path) -> Vec<String> {
    let path_key = |p: &Path| key(p).to_string_lossy().into_owned();
    match part {
        Part::Worlds => entries(location)
            .into_iter()
            .filter(|e| e.path().join("level.dat").is_file())
            .map(|e| path_key(&e.path()))
            .collect(),
        // One per world or server, whichever map mod drew it
        Part::MapData | Part::FarTerrain => {
            let name = location
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let inner: Vec<PathBuf> = match name.as_str() {
                "xaero" => vec![location.join("world-map"), location.join("minimap")],
                "journeymap" => vec![location.join("data/sp"), location.join("data/mp")],
                "voxelmap" => vec![location.join("cache")],
                "mamiyaotaru" => vec![location.join("voxelmap")],
                _ => vec![location.to_path_buf()],
            };
            inner
                .iter()
                .flat_map(|dir| entries(dir))
                .filter(|e| !lower_name(e).ends_with(".txt"))
                .map(|e| format!("{part:?}:{}", lower_name(&e)))
                .collect()
        }
        Part::ResourcePacks => entries(location)
            .into_iter()
            .filter(|e| {
                let name = lower_name(e);
                name.ends_with(".zip")
                    || name.ends_with(".zip.disabled")
                    || e.path().join("pack.mcmeta").is_file()
            })
            .map(|e| path_key(&e.path()))
            .collect(),
        Part::Shaders => entries(location)
            .into_iter()
            .filter(|e| {
                let name = lower_name(e);
                name.ends_with(".zip") || name.ends_with(".zip.disabled") || e.path().is_dir()
            })
            .map(|e| path_key(&e.path()))
            .collect(),
        Part::Screenshots => entries(location)
            .into_iter()
            .filter(|e| {
                let name = lower_name(e);
                name.ends_with(".png") || name.ends_with(".jpg") || name.ends_with(".jpeg")
            })
            .map(|e| path_key(&e.path()))
            .collect(),
        Part::Replays => entries(location)
            .into_iter()
            .filter(|e| !lower_name(e).ends_with(".tmp"))
            .filter(|e| !lower_name(e).starts_with('.'))
            .filter(|e| {
                // ReplayMod keeps half-written recordings in `<name>.mcpr.cache`
                let name = lower_name(e);
                !name.ends_with(".cache") && !name.ends_with(".mcpr_tmp")
            })
            .map(|e| path_key(&e.path()))
            .collect(),
        Part::Schematics => files_under(location, ITEM_DEPTH, &[])
            .iter()
            .map(|p| path_key(p))
            .collect(),
        Part::Mods => files_under(location, ITEM_DEPTH, MODS_SKIP)
            .into_iter()
            .filter(|p| {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                name.ends_with(".jar") || name.ends_with(".jar.disabled")
            })
            .map(|p| path_key(&p))
            .collect(),
        Part::Other => vec![path_key(location)],
        // Counted per instance, not per thing
        Part::Servers | Part::Settings | Part::ModSettings | Part::ClientSettings => Vec::new(),
    }
}

fn files_under(root: &Path, depth: usize, skip: &[&str]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, level)) = pending.pop() {
        for entry in entries(&dir) {
            let name = lower_name(&entry);
            if skip.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if level < depth {
                    pending.push((entry.path(), level + 1));
                }
            } else if kind.is_file() {
                found.push(entry.path());
            }
        }
    }
    found
}

fn count_part(part: Part, instances: &[ExternalInstance]) -> Option<PartFinding> {
    let mut finding = PartFinding {
        part,
        count: 0,
        counted: true,
        bytes: None,
        instances: 0,
        names: Vec::new(),
    };

    match part {
        Part::Servers => {
            let mut addresses: HashSet<String> = HashSet::new();
            let mut files: HashSet<PathBuf> = HashSet::new();
            for instance in instances {
                let mut has = false;
                for location in part.locations(instance) {
                    // The backup the game keeps holds the same list
                    if !location.is_file() || location.extension().is_some_and(|e| e != "dat") {
                        continue;
                    }
                    has = true;
                    if !files.insert(key(&location)) {
                        continue;
                    }
                    match std::fs::read(&location)
                        .ok()
                        .and_then(|bytes| super::nbt_peek::server_addresses(&bytes))
                    {
                        Some(found) => addresses
                            .extend(found.into_iter().map(|ip| ip.trim().to_ascii_lowercase())),
                        None => finding.counted = false,
                    }
                }
                finding.instances += usize::from(has);
            }
            finding.count = addresses.len();
            if finding.count == 0 && finding.counted {
                return None;
            }
        }
        Part::Settings | Part::ModSettings => {
            for instance in instances {
                if part.locations(instance).iter().any(|l| has_entries(l)) {
                    finding.instances += 1;
                }
            }
            finding.count = finding.instances;
        }
        Part::ClientSettings => {
            let mut dirs: HashSet<PathBuf> = HashSet::new();
            for instance in instances {
                let found: Vec<PathBuf> = part
                    .locations(instance)
                    .into_iter()
                    .filter(|dir| dir.is_dir())
                    .collect();
                finding.instances += usize::from(!found.is_empty());
                dirs.extend(found.iter().map(|dir| key(dir)));
            }
            finding.count = dirs.len();
        }
        _ => {
            let mut seen: HashSet<String> = HashSet::new();
            let mut names: Vec<String> = Vec::new();
            for instance in instances {
                let mut has = false;
                for location in part.locations(instance) {
                    let items = items_in(part, &location);
                    has |= !items.is_empty();
                    for item in items {
                        if seen.insert(item) && part == Part::Other {
                            let name = location
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            if !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                                names.push(name);
                            }
                        }
                    }
                }
                finding.instances += usize::from(has);
            }
            finding.count = seen.len();
            names.sort_by_key(|n| n.to_ascii_lowercase());
            names.truncate(NAMES_SHOWN);
            finding.names = names;
        }
    }

    (finding.count > 0 || !finding.counted).then_some(finding)
}

#[derive(Default)]
struct SizeCache(HashMap<PathBuf, u64>);

impl SizeCache {
    /// `None` once `cancel` fires
    fn size(&mut self, path: &Path, cancel: &CancellationToken) -> Option<u64> {
        let real = key(path);
        if let Some(size) = self.0.get(&real) {
            return Some(*size);
        }
        let size = walk_size(path, cancel)?;
        self.0.insert(real, size);
        Some(size)
    }
}

/// Bytes under `path`; links are not followed, so nothing is counted twice
/// and a link loop cannot hang the walk
fn walk_size(path: &Path, cancel: &CancellationToken) -> Option<u64> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Some(0);
    };
    if !meta.is_dir() {
        return Some(if meta.is_file() { meta.len() } else { 0 });
    }
    let mut total = 0u64;
    let mut pending = vec![path.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = pending.pop() {
        for entry in entries(&dir) {
            seen += 1;
            if seen.is_multiple_of(256) && cancel.is_cancelled() {
                return None;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                pending.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    (!cancel.is_cancelled()).then_some(total)
}

fn part_bytes(
    part: Part,
    instances: &[ExternalInstance],
    sizes: &mut SizeCache,
    cancel: &CancellationToken,
) -> Option<u64> {
    let mut total = 0u64;
    for instance in instances {
        for location in part.locations(instance) {
            let size = match part {
                Part::Mods => files_under(&location, ITEM_DEPTH, MODS_SKIP)
                    .iter()
                    .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                    .sum(),
                // The handoff is a few small files, read where they sit
                Part::ClientSettings => 0,
                _ => sizes.size(&location, cancel)?,
            };
            total = total.saturating_add(size);
        }
        if cancel.is_cancelled() {
            return None;
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::launchers::{ExternalLauncher, GameLayout};
    use oneclient_common::domain::ContentType;

    fn touch(path: PathBuf) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"0123456789").unwrap();
    }

    /// Lunar's layout: one shared `.minecraft` under every profile
    fn lunar_profile(root: &Path, id: &str) -> ExternalInstance {
        let mut instance = ExternalInstance::blank(
            ExternalLauncher::Lunar,
            id,
            id,
            root.join("profiles").join(id),
            "1.8.9",
        );
        instance.layout = GameLayout {
            content_dirs: vec![(
                ContentType::Mod,
                root.join("profiles").join(id).join("mods"),
            )],
            shared_dir: Some(root.join(".minecraft")),
            ..GameLayout::default()
        };
        instance
    }

    #[test]
    fn shared_things_are_counted_once_but_copied_for_each_instance() {
        let tmp = tempfile_dir();
        let root = tmp.path();
        for i in 0..32 {
            touch(root.join(format!(".minecraft/saves/World {i}/level.dat")));
        }
        touch(root.join(".minecraft/screenshots/a.png"));
        touch(root.join(".minecraft/xaero/world-map/Multiplayer_hypixel.net/r.zip"));
        touch(root.join(".minecraft/xaero/minimap/Multiplayer_hypixel.net/w.txt"));
        touch(root.join(".minecraft/journeymap/data/mp/Hypixel/x.json"));
        touch(root.join(".minecraft/replay_recordings/match.mcpr"));
        touch(root.join(".minecraft/replay_recordings/match.mcpr.cache"));
        touch(root.join(".minecraft/servers.dat"));
        std::fs::write(
            root.join(".minecraft/servers.dat"),
            super::super::nbt_peek::tests::servers_dat(&[
                ("Hypixel", "mc.hypixel.net"),
                ("Minemen", "minemen.club"),
            ]),
        )
        .unwrap();
        touch(root.join("profiles/a/options.txt"));
        touch(root.join("profiles/a/mods/optifine.jar"));
        touch(root.join("profiles/b/mods/optifine.jar"));
        touch(root.join("profiles/c/mystery.bin"));
        touch(root.join("profiles/c/logs/latest.log"));
        touch(root.join("profiles/c/launcher_accounts.json"));

        let instances: Vec<ExternalInstance> = ["a", "b", "c"]
            .iter()
            .map(|id| lunar_profile(root, id))
            .collect();
        let survey = survey_blocking(&instances, Some(&CancellationToken::new()));

        let worlds = survey.get(Part::Worlds).unwrap();
        assert_eq!(worlds.count, 32, "shared worlds are counted once");
        assert_eq!(worlds.instances, 3);
        assert_eq!(
            worlds.bytes,
            Some(32 * 10 * 3),
            "each instance gets its own copy"
        );
        assert_eq!(survey.get(Part::Servers).unwrap().count, 2);
        assert_eq!(
            survey.get(Part::MapData).unwrap().count,
            2,
            "one per world map plus one per JourneyMap server"
        );
        assert_eq!(survey.get(Part::Replays).unwrap().count, 1);
        assert_eq!(survey.get(Part::Settings).unwrap().count, 1);
        assert_eq!(survey.get(Part::Mods).unwrap().count, 2);
        let other = survey.get(Part::Other).unwrap();
        assert_eq!(
            other.names,
            ["mystery.bin"],
            "logs and sign-ins never count"
        );
        assert!(survey.get(Part::Shaders).is_none(), "only what was found");
        assert!(survey.total_bytes.is_some());

        let counts = survey_blocking(&instances, None);
        assert!(counts.findings.iter().all(|f| f.bytes.is_none()));
        assert_eq!(counts.total_bytes, None);
    }

    #[test]
    fn an_unreadable_server_list_is_shown_without_a_number() {
        let tmp = tempfile_dir();
        let root = tmp.path();
        touch(root.join("game/servers.dat"));
        let instance = ExternalInstance::blank(
            ExternalLauncher::Prism,
            "p",
            "p",
            root.join("game"),
            "1.21.11",
        );
        let survey = survey_blocking(&[instance], None);
        let servers = survey.get(Part::Servers).unwrap();
        assert!(!servers.counted);
        assert_eq!(servers.instances, 1);
    }

    #[test]
    fn a_cancelled_walk_reports_no_sizes() {
        let tmp = tempfile_dir();
        let root = tmp.path();
        for i in 0..600 {
            touch(root.join(format!("game/saves/W/region/r.{i}.mca")));
        }
        touch(root.join("game/saves/W/level.dat"));
        let instance = ExternalInstance::blank(
            ExternalLauncher::Prism,
            "p",
            "p",
            root.join("game"),
            "1.21.11",
        );
        let cancel = CancellationToken::new();
        cancel.cancel();
        let survey = survey_blocking(&[instance], Some(&cancel));
        assert_eq!(survey.get(Part::Worlds).unwrap().count, 1);
        assert_eq!(survey.get(Part::Worlds).unwrap().bytes, None);
        assert_eq!(survey.total_bytes, None);
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tempfile_dir() -> TempDir {
        let dir = std::env::temp_dir().join(format!(
            "oneclient-survey-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}
