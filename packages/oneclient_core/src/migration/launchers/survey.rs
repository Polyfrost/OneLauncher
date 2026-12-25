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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub use tokio_util::sync::CancellationToken;

use super::parts::{is_world_terrain, other_name, world_terrain};
use super::{ExternalInstance, Part};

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
    pub instances: usize,
    pub names: Vec<String>,
    /// For [`Part::Other`] once measured, all of it with its size, largest
    /// first
    pub largest: Vec<(String, u64)>,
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

    pub fn parts(&self) -> impl Iterator<Item = Part> + '_ {
        self.findings.iter().map(|f| f.part)
    }
}

/// Folders deep enough for schematics and jars in version folders
const ITEM_DEPTH: usize = 4;
const MODS_SKIP: &[&str] = &[
    ".index",
    ".connector",
    "dependencies",
    // VoxelMap's, which [`Part::MapData`] counts
    "mamiyaotaru",
    "voxelmods",
];

/// Counts only: folder listings, no sizes
pub async fn survey_counts(instances: &[ExternalInstance]) -> ImportSurvey {
    let instances = instances.to_vec();
    tokio::task::spawn_blocking(move || survey_blocking(&instances, None))
        .await
        .unwrap_or_default()
}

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
    let mut findings: Vec<PartFinding> = Part::ALL
        .into_iter()
        .filter_map(|part| count_part(part, instances))
        .collect();
    let mut measured = cancel.is_some();

    if let Some(cancel) = cancel {
        // Every folder any part copies, walked together
        let folders: Vec<PathBuf> = findings
            .iter()
            .filter(|f| walked(f.part))
            .flat_map(|f| instances.iter().flat_map(|i| f.part.locations(i)))
            .collect();
        let sizes = measure(&folders, cancel);
        for finding in &mut findings {
            finding.bytes = sizes
                .as_ref()
                .map(|sizes| part_bytes(finding.part, instances, sizes));
            measured &= finding.bytes.is_some();
            if finding.part == Part::Other
                && let Some(sizes) = &sizes
            {
                finding.largest = largest_other(instances, sizes);
            }
        }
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

fn in_a_world(location: &Path) -> bool {
    let mut last: Vec<String> = location
        .iter()
        .rev()
        .take(3)
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    last.reverse();
    is_world_terrain(&last.join("/"))
}

fn items_in(part: Part, location: &Path) -> Vec<String> {
    // Resolving every file's real path is slow on Windows: the location's
    // is resolved once and what is under it is named from there
    let real = key(location);
    let path_key = |p: &Path| {
        p.strip_prefix(location)
            .map(|rest| real.join(rest))
            .unwrap_or_else(|_| key(p))
            .to_string_lossy()
            .into_owned()
    };
    match part {
        Part::Worlds => entries(location)
            .into_iter()
            .filter(|e| e.path().join("level.dat").is_file())
            .map(|e| path_key(&e.path()))
            .collect(),
        // Kept inside a world: that world, once
        Part::FarTerrain if location.is_file() || in_a_world(location) => location
            .ancestors()
            .find(|dir| dir.parent().is_some_and(|p| p.ends_with("saves")))
            .map(|world| vec![key(world).to_string_lossy().into_owned()])
            .unwrap_or_default(),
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
                "wwaypoints" => vec![location.join("worlds")],
                "wworldmap" => entries(location).iter().map(|e| e.path()).collect(),
                ".voxy" if location.join("saves").is_dir() => vec![location.join("saves")],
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
        Part::Screenshots => files_under(location, ITEM_DEPTH, &[])
            .iter()
            .filter(|p| {
                p.extension().is_some_and(|ext| {
                    ["png", "jpg", "jpeg"]
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                })
            })
            .map(|p| path_key(p))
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
                let name = name.strip_suffix(".disabled").unwrap_or(&name);
                // The game reads a zip only right in the mods folder
                name.ends_with(".jar") || (name.ends_with(".zip") && p.parent() == Some(location))
            })
            .map(|p| path_key(&p))
            .collect(),
        Part::Other => vec![path_key(location)],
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
            // Follows links, as the import does; `depth` ends a loop
            let Ok(kind) = std::fs::metadata(entry.path()) else {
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
        largest: Vec::new(),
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
                    if part != Part::Other {
                        seen.extend(items);
                    } else if !items.is_empty() {
                        let name = other_name(instance, &location);
                        if !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                            names.push(name);
                        }
                    }
                }
                finding.instances += usize::from(has);
            }
            finding.count = seen.len() + names.len();
            names.sort_by_key(|n| n.to_ascii_lowercase());
            finding.names = names;
        }
    }

    // A folder linked to a drive that isn't plugged in holds something that
    // can't be seen: listed, so the import tries it and says what is missing
    let unplugged = instances
        .iter()
        .filter(|i| part.locations(i).iter().any(|l| super::broken_link(l)))
        .count();
    if unplugged > 0 {
        finding.counted = false;
        finding.instances = finding.instances.max(unplugged);
    }

    (finding.count > 0 || !finding.counted).then_some(finding)
}

/// What "Other files" holds, what takes the most room first: each name
/// once, every instance's copy of it counted, as each is copied
fn largest_other(
    instances: &[ExternalInstance],
    sizes: &HashMap<PathBuf, u64>,
) -> Vec<(String, u64)> {
    let mut by_name: Vec<(String, u64)> = Vec::new();
    for (instance, location) in instances
        .iter()
        .flat_map(|i| Part::Other.locations(i).into_iter().map(move |l| (i, l)))
    {
        let name = other_name(instance, &location);
        let size = own_size(Part::Other, &location, instance, sizes);
        match by_name
            .iter_mut()
            .find(|(n, _)| n.eq_ignore_ascii_case(&name))
        {
            Some((_, total)) => *total = total.saturating_add(size),
            None => by_name.push((name, size)),
        }
    }
    by_name.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    by_name
}

fn walked(part: Part) -> bool {
    !matches!(part, Part::Mods | Part::ClientSettings)
}

/// How long a folder's size is trusted. Only other launchers' folders are
/// measured, and they don't change while the player is in onboarding;
/// going Back and Next, or picking one more instance, walks only what is
/// new
const SIZE_FRESH: Duration = Duration::from_secs(10 * 60);

static SIZES: LazyLock<Mutex<HashMap<PathBuf, (Instant, u64)>>> = LazyLock::new(Default::default);

/// One walk at a time: the screen measures every pick and the ones that
/// stay instances at once, and the second finds the first's sizes kept
static WALKING: Mutex<()> = Mutex::new(());

fn measure(folders: &[PathBuf], cancel: &CancellationToken) -> Option<HashMap<PathBuf, u64>> {
    let _walking = WALKING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut known: HashMap<PathBuf, u64> = HashMap::new();
    let mut wanted: Vec<PathBuf> = Vec::new();
    {
        let kept = SIZES.lock().unwrap_or_else(PoisonError::into_inner);
        for folder in folders {
            let real = folder.clone();
            if known.contains_key(&real) || wanted.contains(&real) {
                continue;
            }
            match kept.get(&real) {
                Some((at, size)) if at.elapsed() < SIZE_FRESH => {
                    known.insert(real, *size);
                }
                _ => wanted.push(real),
            }
        }
    }
    let walked = walk_sizes(&wanted, cancel)?;
    let now = Instant::now();
    let mut kept = SIZES.lock().unwrap_or_else(PoisonError::into_inner);
    for (real, size) in wanted.into_iter().zip(walked) {
        kept.insert(real.clone(), (now, size));
        known.insert(real, size);
    }
    Some(known)
}

struct Walk {
    pending: Vec<(PathBuf, usize)>,
    /// Workers reading a folder now, which may add more
    busy: usize,
    /// The real folders a link led to, per root, so a link back up the
    /// tree is not walked again and again
    linked: HashSet<(usize, PathBuf)>,
}

/// Bytes under each of `roots`, read on several threads at once: a folder
/// of worlds is thousands of small folders, each a wait on the disk. Links
/// are followed, as the import's copy follows them, each real folder once
/// per root so a loop cannot hang it
fn walk_sizes(roots: &[PathBuf], cancel: &CancellationToken) -> Option<Vec<u64>> {
    let totals: Vec<AtomicU64> = roots.iter().map(|_| AtomicU64::new(0)).collect();
    let mut walk = Walk {
        pending: Vec::new(),
        busy: 0,
        linked: HashSet::new(),
    };
    for (i, root) in roots.iter().enumerate() {
        match std::fs::metadata(root) {
            Ok(meta) if meta.is_dir() => {
                walk.linked.insert((i, key(root)));
                walk.pending.push((root.clone(), i));
            }
            Ok(meta) if meta.is_file() => {
                totals[i].store(meta.len(), Ordering::Relaxed);
            }
            _ => {}
        }
    }
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 8)
        .min(walk.pending.len().max(1));
    let walk = Mutex::new(walk);
    let more = Condvar::new();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| walk_worker(&walk, &more, &totals, cancel));
        }
    });
    (!cancel.is_cancelled()).then(|| totals.iter().map(|t| t.load(Ordering::Relaxed)).collect())
}

fn walk_worker(
    walk: &Mutex<Walk>,
    more: &Condvar,
    totals: &[AtomicU64],
    cancel: &CancellationToken,
) {
    let lock = || walk.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        let (dir, root) = {
            let mut state = lock();
            loop {
                if cancel.is_cancelled() {
                    more.notify_all();
                    return;
                }
                if let Some(next) = state.pending.pop() {
                    state.busy += 1;
                    break next;
                }
                if state.busy == 0 {
                    more.notify_all();
                    return;
                }
                state = more.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let mut found = Vec::new();
        let mut links = Vec::new();
        let mut bytes = 0u64;
        for entry in entries(&dir) {
            // On Windows this comes with the listing, without opening it
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                found.push((entry.path(), root));
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
            } else {
                match std::fs::metadata(entry.path()) {
                    Ok(target) if target.is_file() => bytes = bytes.saturating_add(target.len()),
                    Ok(target) if target.is_dir() => links.push((entry.path(), key(&entry.path()))),
                    _ => {}
                }
            }
        }
        totals[root].fetch_add(bytes, Ordering::Relaxed);
        let mut state = lock();
        for (path, real) in links {
            if state.linked.insert((root, real)) {
                found.push((path, root));
            }
        }
        state.pending.extend(found);
        state.busy -= 1;
        more.notify_all();
    }
}

/// What a part copies: every instance's folders, a folder two instances
/// share counted for each, as it is copied for each
/// The bytes under `location` that count for `part`: what another part takes
/// from inside it, as replays from Flashback's folder, is that part's
fn own_size(
    part: Part,
    location: &Path,
    instance: &ExternalInstance,
    sizes: &HashMap<PathBuf, u64>,
) -> u64 {
    let size = |path: &Path| sizes.get(path).copied().unwrap_or(0);
    let nested: u64 = if part == Part::Worlds {
        world_terrain(location).iter().map(|path| size(path)).sum()
    } else {
        [
            Some(&instance.game_dir),
            instance.layout.shared_dir.as_ref(),
        ]
        .into_iter()
        .flatten()
        .flat_map(|root| {
            Part::ALL
                .into_iter()
                .filter(|other| *other != part)
                .flat_map(|other| other.paths())
                .map(|path| root.join(path))
        })
        .filter(|path| path != location && path.starts_with(location))
        .map(|path| size(&path))
        .sum()
    };
    size(location).saturating_sub(nested)
}

fn part_bytes(part: Part, instances: &[ExternalInstance], sizes: &HashMap<PathBuf, u64>) -> u64 {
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
                _ => own_size(part, &location, instance, sizes),
            };
            total = total.saturating_add(size);
        }
    }
    total
}
