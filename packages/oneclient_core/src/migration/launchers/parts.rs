//! What a `.minecraft` holds, split into the kinds of things the import
//! screens offer. One table ([`Part::paths`]) drives both what the survey
//! counts and what the import copies, so the two never disagree

use std::path::{Path, PathBuf};

use oneclient_common::domain::ContentType;

use super::ExternalInstance;

/// One kind of thing a game folder holds
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    Worlds,
    /// Xaero's, JourneyMap's and VoxelMap's maps and waypoints
    MapData,
    /// Bobby's, Voxy's and Distant Horizons' caches of far-away chunks
    FarTerrain,
    Servers,
    /// `options.txt` (keybinds, video, sound) and the OptiFine and shader
    /// options next to it
    Settings,
    ResourcePacks,
    Shaders,
    Screenshots,
    /// ReplayMod's and Flashback's recordings
    Replays,
    /// Litematica, Create, WorldEdit and Axiom builds
    Schematics,
    /// Only for an instance that becomes its own; OneClient's versions
    /// bring their own
    Mods,
    /// `config` and the script folders packs keep next to it; only for an
    /// instance that becomes its own
    ModSettings,
    /// The client's HUD layout and mod settings, handed to the game when
    /// the instance goes into one of OneClient's versions
    ClientSettings,
    /// Everything else in the game folder; only for an instance that
    /// becomes its own
    Other,
}

impl Part {
    /// In the order the import screens list them
    pub const ALL: [Self; 14] = [
        Self::Worlds,
        Self::MapData,
        Self::Servers,
        Self::Settings,
        Self::ResourcePacks,
        Self::Shaders,
        Self::Mods,
        Self::ModSettings,
        Self::Screenshots,
        Self::Replays,
        Self::Schematics,
        Self::FarTerrain,
        Self::ClientSettings,
        Self::Other,
    ];

    fn bit(self) -> u16 {
        1 << (self as u16)
    }

    /// Paths relative to the game folder this part is made of. A path with
    /// a `/` sits inside a folder another part (or the package store) owns
    /// and is copied on its own
    pub fn paths(self) -> &'static [&'static str] {
        match self {
            Self::Worlds => &["saves"],
            Self::MapData => &[
                "xaero",
                "XaeroWorldMap",
                "XaeroWaypoints",
                "journeymap",
                "voxelmap",
                "wwaypoints",
                "wworldmap",
                // VoxelMap before 1.13 kept its waypoints next to the mods
                "mods/mamiyaotaru",
                "mods/VoxelMods",
            ],
            Self::FarTerrain => &[".bobby", ".voxy", "Distant_Horizons_server_data"],
            Self::Servers => &["servers.dat", "servers.dat_old"],
            Self::Settings => &["options.txt", "optionsof.txt", "optionsshaders.txt"],
            Self::Screenshots => &["screenshots"],
            Self::Replays => &["replay_recordings", "replay_videos", "flashback/replays"],
            Self::Schematics => &[
                "schematics",
                "config/worldedit/schematics",
                "axiom/blueprints",
            ],
            Self::ModSettings => &["config", "defaultconfigs", "kubejs", "scripts"],
            // Read through the package store, or not game files at all
            Self::ResourcePacks
            | Self::Shaders
            | Self::Mods
            | Self::ClientSettings
            | Self::Other => &[],
        }
    }

    /// The package-store content this part brings
    pub fn content_type(self) -> Option<ContentType> {
        match self {
            Self::ResourcePacks => Some(ContentType::ResourcePack),
            Self::Shaders => Some(ContentType::Shader),
            Self::Mods => Some(ContentType::Mod),
            _ => None,
        }
    }

    /// Whether this part can go into one of OneClient's own versions: mods,
    /// their settings and unknown files would fight the version's own
    pub fn fits_main(self) -> bool {
        !matches!(self, Self::Mods | Self::ModSettings | Self::Other)
    }

    /// Whether this part only means something in a main version
    pub fn main_only(self) -> bool {
        self == Self::ClientSettings
    }

    /// The part a game-folder path belongs to, by its most specific match
    pub fn owning(relative: &str) -> Option<Self> {
        let relative = relative.replace('\\', "/").to_ascii_lowercase();
        let mut best: Option<(usize, Self)> = None;
        for part in Self::ALL {
            for path in part.paths() {
                let path_lc = path.to_ascii_lowercase();
                let hit = relative == path_lc || relative.starts_with(&format!("{path_lc}/"));
                if hit && best.is_none_or(|(len, _)| path.len() > len) {
                    best = Some((path.len(), part));
                }
            }
        }
        best.map(|(_, part)| part)
    }

    /// Where this part lives for one instance, existing or not. Store
    /// content is its content folder; [`Part::Other`] lists the game folder
    /// (and the folder it shares) for whatever no part claims
    pub fn locations(self, instance: &ExternalInstance) -> Vec<PathBuf> {
        if let Some(content_type) = self.content_type() {
            return vec![instance.content_dir(content_type)];
        }
        match self {
            Self::ClientSettings => instance.layout.settings_dir.iter().cloned().collect(),
            Self::Other => other_entries(instance),
            part => {
                let mut found: Vec<PathBuf> = part
                    .paths()
                    .iter()
                    .map(|path| instance.game_dir.join(path))
                    .collect();
                if let Some(shared) = &instance.layout.shared_dir
                    && part.reads_shared()
                {
                    found.extend(part.paths().iter().map(|path| shared.join(path)));
                }
                if part == Self::Settings {
                    found.extend(
                        instance
                            .layout
                            .fallback_files
                            .iter()
                            .map(|(source, _)| source.clone()),
                    );
                }
                if part == Self::FarTerrain {
                    for saves in Self::Worlds.locations(instance) {
                        found.extend(world_terrain(&saves));
                    }
                }
                found
            }
        }
    }

    /// Whether copying this part reads the shared folder at all
    pub(super) fn needs_shared(self) -> bool {
        self == Self::Other || self.reads_shared()
    }

    /// Parts a shared folder (Lunar's `.minecraft`, a Dawn sync group)
    /// supplies; its content folders belong to every profile at once
    fn reads_shared(self) -> bool {
        self.content_type().is_none() && !matches!(self, Self::ClientSettings | Self::Other)
    }
}

/// Top-level entries of the folders an instance copies from that no part
/// claims and that never come along anyway
fn other_entries(instance: &ExternalInstance) -> Vec<PathBuf> {
    let mut skip: Vec<String> = super::import::never_copied()
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    skip.extend(instance.layout.exclude.iter().cloned());
    for (_, dir) in &instance.layout.content_dirs {
        if let Ok(relative) = dir.strip_prefix(&instance.game_dir)
            && let Some(first) = relative.components().next()
        {
            skip.push(first.as_os_str().to_string_lossy().into_owned());
        }
    }
    let claimed = |name: &str| {
        Part::ALL
            .iter()
            .flat_map(|part| part.paths())
            .any(|path| path.eq_ignore_ascii_case(name))
    };

    let mut found = Vec::new();
    let mut list = |dir: &Path, extra: &[&str]| {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if claimed(&name)
                || super::import::is_left_out(&name, &skip)
                || extra.iter().any(|e| super::import::name_matches(&name, e))
            {
                continue;
            }
            if super::import::is_handoff_parent(&name) && entry.path().is_dir() {
                if let Ok(children) = std::fs::read_dir(entry.path()) {
                    found.extend(
                        children
                            .flatten()
                            .filter(|child| {
                                !super::import::is_handoff(
                                    Path::new(&name),
                                    &child.file_name().to_string_lossy(),
                                )
                            })
                            .map(|child| child.path()),
                    );
                }
            } else {
                found.push(entry.path());
            }
        }
    };
    if let Some(shared) = &instance.layout.shared_dir {
        list(shared, super::import::SHARED_EXCLUDE);
    }
    list(&instance.game_dir, &[]);
    found.sort();
    found
}

/// What one of [`Part::Other`]'s locations is called on the import screens
/// and in [`ImportChoices::leave_out`](super::ImportChoices::leave_out): its
/// path inside the game folder it came from
pub(super) fn other_name(instance: &ExternalInstance, location: &Path) -> String {
    std::iter::once(&instance.game_dir)
        .chain(&instance.layout.shared_dir)
        .find_map(|root| location.strip_prefix(root).ok())
        .unwrap_or(location)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Which [`Part`]s come along; every one unless the player says otherwise
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PartSet(u16);

impl Default for PartSet {
    fn default() -> Self {
        Self::all()
    }
}

impl FromIterator<Part> for PartSet {
    fn from_iter<T: IntoIterator<Item = Part>>(iter: T) -> Self {
        let mut set = Self::none();
        for part in iter {
            set.insert(part);
        }
        set
    }
}

impl PartSet {
    pub fn all() -> Self {
        Part::ALL.into_iter().collect()
    }

    pub fn none() -> Self {
        Self(0)
    }

    pub fn contains(self, part: Part) -> bool {
        self.0 & part.bit() != 0
    }

    pub fn insert(&mut self, part: Part) {
        self.0 |= part.bit();
    }

    pub fn remove(&mut self, part: Part) {
        self.0 &= !part.bit();
    }

    pub fn set(&mut self, part: Part, on: bool) {
        if on {
            self.insert(part);
        } else {
            self.remove(part);
        }
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = Part> {
        Part::ALL
            .into_iter()
            .filter(move |part| self.contains(*part))
    }

    /// What actually goes where the instance is headed: a main version
    /// never takes mods, their settings or unknown files, and only a main
    /// version takes the client's HUD settings
    #[must_use]
    pub fn for_destination(self, main: bool) -> Self {
        self.iter()
            .filter(|part| {
                if main {
                    part.fits_main()
                } else {
                    !part.main_only()
                }
            })
            .collect()
    }

    /// Whether store content of this kind comes along
    pub fn wants(self, content_type: ContentType) -> bool {
        match content_type {
            ContentType::Mod => self.contains(Part::Mods),
            ContentType::ResourcePack => self.contains(Part::ResourcePacks),
            ContentType::Shader => self.contains(Part::Shaders),
            ContentType::DataPack => self.contains(Part::Worlds),
            _ => true,
        }
    }

    /// How the game folder is copied for this set
    pub(super) fn copy_plan(self) -> CopyPlan {
        let mut plan = CopyPlan {
            allow: (!self.contains(Part::Other)).then(Vec::new),
            ..CopyPlan::default()
        };
        for part in Part::ALL {
            let wanted = self.contains(part);
            for path in part.paths() {
                match (wanted, path.contains('/')) {
                    (true, false) => {
                        if let Some(allow) = &mut plan.allow {
                            allow.push(path);
                        }
                    }
                    (true, true) => plan.nested.push(path),
                    (false, false) => plan.exclude.push(path),
                    (false, true) => plan.skip.push(path),
                }
            }
        }
        if !self.contains(Part::FarTerrain) {
            plan.skip.push(WORLD_TERRAIN);
        }
        plan
    }
}

/// Distant Horizons keeps a single-player world's far terrain inside the
/// world, once per dimension; its database and the files beside it start so
pub(super) const WORLD_TERRAIN: &str = "DistantHorizons.sqlite";

/// Voxy keeps a single-player world's in this folder of the world; what it
/// saves for servers is in `.voxy`
const VOXY_WORLD: &str = "voxy";

/// Whether `relative`, a path in the game folder, is a world's far terrain
pub(super) fn is_world_terrain(relative: &str) -> bool {
    let parts: Vec<&str> = relative.split('/').collect();
    match parts[..] {
        [saves, _, folder] if folder.eq_ignore_ascii_case(VOXY_WORLD) => {
            saves.eq_ignore_ascii_case("saves")
        }
        ["saves", .., name] => name.starts_with(WORLD_TERRAIN),
        _ => false,
    }
}

/// The far terrain inside the worlds of a `saves` folder
pub(super) fn world_terrain(saves: &Path) -> Vec<PathBuf> {
    let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    let voxy = entries(saves)
        .map(|world| world.path().join(VOXY_WORLD))
        .filter(|dir| dir.is_dir());
    entries(saves)
        .flat_map(|world| {
            let world = world.path();
            let dimensions = entries(&world.join("dimensions"))
                .flat_map(|namespace| entries(&namespace.path()))
                .map(|dimension| dimension.path());
            [world.clone(), world.join("DIM-1"), world.join("DIM1")]
                .into_iter()
                .chain(dimensions)
        })
        .flat_map(|dimension| entries(&dimension.join("data")))
        .filter(|file| {
            let name = file.file_name();
            name.to_string_lossy().starts_with(WORLD_TERRAIN)
        })
        .map(|file| file.path())
        .chain(voxy)
        .collect()
}

/// What `copy_game` lays down, worked out from a [`PartSet`]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct CopyPlan {
    /// When set, only these top-level names are copied
    pub(super) allow: Option<Vec<&'static str>>,
    /// Top-level names left behind
    pub(super) exclude: Vec<&'static str>,
    /// Paths inside other folders that come along on their own
    pub(super) nested: Vec<&'static str>,
    /// Paths inside copied folders that stay behind
    pub(super) skip: Vec<&'static str>,
    /// Single "Other files" the player left out, as [`other_name`] has them
    pub(super) leave_out: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_is_listed_once_and_the_default_is_everything() {
        let mut seen = std::collections::HashSet::new();
        for part in Part::ALL {
            assert!(seen.insert(part), "{part:?} listed twice");
        }
        assert_eq!(PartSet::default(), PartSet::all());
        assert!(Part::ALL.iter().all(|p| PartSet::all().contains(*p)));
        assert!(PartSet::none().is_empty());
    }

    #[test]
    fn a_main_version_never_takes_mods_their_settings_or_unknown_files() {
        let main = PartSet::all().for_destination(true);
        for part in [Part::Mods, Part::ModSettings, Part::Other] {
            assert!(!main.contains(part), "{part:?} went into a main version");
        }
        assert!(
            main.contains(Part::MapData),
            "map data comes into main versions"
        );
        assert!(main.contains(Part::ClientSettings));

        let own = PartSet::all().for_destination(false);
        assert!(own.contains(Part::Mods));
        assert!(!own.contains(Part::ClientSettings));
    }

    #[test]
    fn store_content_follows_its_part() {
        let mut parts = PartSet::all();
        parts.remove(Part::Shaders);
        parts.remove(Part::Worlds);
        assert!(parts.wants(ContentType::ResourcePack));
        assert!(!parts.wants(ContentType::Shader));
        assert!(!parts.wants(ContentType::DataPack));
        assert!(parts.wants(ContentType::Mod));
    }

    #[test]
    fn only_a_worlds_own_far_terrain_is_far_terrain() {
        for path in [
            "saves/Home/data/DistantHorizons.sqlite-wal",
            "saves/Home/voxy",
        ] {
            assert!(is_world_terrain(path), "{path}");
        }
        for path in ["saves/voxy", "saves/Home/datapacks/voxy", "config/a/voxy"] {
            assert!(!is_world_terrain(path), "{path}");
        }
        assert_eq!(Part::owning(".voxy/saves/a"), Some(Part::FarTerrain));
        for path in ["wwaypoints/worlds/a", "wworldmap/surface-cache-v5"] {
            assert_eq!(Part::owning(path), Some(Part::MapData));
        }
    }

    #[test]
    fn nested_paths_belong_to_the_most_specific_part() {
        assert_eq!(Part::owning("config/foo.json"), Some(Part::ModSettings));
        assert_eq!(
            Part::owning("config/worldedit/schematics/house.schem"),
            Some(Part::Schematics)
        );
        assert_eq!(Part::owning("mods/mamiyaotaru/x"), Some(Part::MapData));
        assert_eq!(Part::owning("flashback/replays/a.zip"), Some(Part::Replays));
        assert_eq!(Part::owning("xaero/world-map"), Some(Part::MapData));
        assert_eq!(Part::owning("XAERO"), Some(Part::MapData));
        assert_eq!(Part::owning("journeymapx"), None);
    }

    #[test]
    fn the_copy_plan_lists_what_stays_and_what_comes() {
        let main = PartSet::all().for_destination(true).copy_plan();
        let allow = main.allow.expect("a main version copies by allow-list");
        for name in [
            "saves",
            "xaero",
            "journeymap",
            "replay_recordings",
            "schematics",
        ] {
            assert!(allow.contains(&name), "{name} should come along");
        }
        assert!(!allow.contains(&"config"));
        assert!(main.nested.contains(&"mods/mamiyaotaru"));
        assert!(main.nested.contains(&"config/worldedit/schematics"));

        let mut own = PartSet::all();
        own.remove(Part::Screenshots);
        own.remove(Part::Replays);
        let plan = own.copy_plan();
        assert!(plan.allow.is_none(), "everything else comes along");
        assert!(plan.exclude.contains(&"screenshots"));
        assert!(plan.skip.contains(&"flashback/replays"));
    }
}
