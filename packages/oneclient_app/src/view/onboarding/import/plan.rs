//! What the player has decided on the import screens, kept apart from how
//! they are drawn so every rule here can be tested on its own: which
//! instances come along from each source, which of them become one of
//! OneClient's own versions, which get OneClient's features, what comes
//! along with them, and the screens walked so far (for Back)

use std::collections::{HashMap, HashSet};

use oneclient_common::domain::GameLoader;
use oneclient_core::clusters::features::{BundleSelection, FeatureSupport};
use oneclient_core::{
    ExternalDetection, ExternalInstance, ExternalLauncher, ImportSurvey, Part, PartSet, SourceKind,
};

use super::sources::{import_key, merge_target, source_id};
use crate::hooks::ClusterBundles;

pub(crate) const RECENT_SECS: i64 = 180 * 86_400;
pub(crate) const RECENT_PACK_SECS: i64 = 30 * 86_400;
/// Distant terrain over this size starts left out: it fills in again
pub(crate) const LARGE_TERRAIN_BYTES: u64 = 1 << 30;

pub(crate) type ImportKey = String;
pub(crate) type SourceId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Stage {
    Source,
    More,
    Instances,
    Bring,
    Another,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Screen {
    pub(crate) stage: Stage,
    pub(crate) source: Option<SourceId>,
    /// Which time the source was opened. Every screen of one walk through
    /// it (its instances, what comes along, "Any other launchers?") shares
    /// the visit, and the visit remembers the screen it was opened from.
    /// `0` on the first pages, which belong to no visit
    pub(crate) visit: u32,
}

impl Screen {
    pub(crate) fn new(stage: Stage, source: Option<SourceId>) -> Self {
        Self {
            stage,
            source,
            visit: 0,
        }
    }

    pub(crate) fn then(&self, stage: Stage) -> Self {
        Self {
            stage,
            source: self.source.clone(),
            visit: self.visit,
        }
    }

    pub(crate) fn key(&self) -> String {
        format!(
            "{:?}:{}",
            self.stage,
            self.source.as_deref().unwrap_or_default()
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct InstancePick {
    pub(crate) selected: bool,
    pub(crate) main: Option<i64>,
    /// The OneClient version it goes into by itself when ticked while nobody
    /// has that version yet; gone once the player picks a place for it
    pub(crate) fits: Option<i64>,
    pub(crate) features: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MainUndo {
    source: SourceId,
    key: ImportKey,
    was: InstancePick,
    main: i64,
    pub(crate) other: ImportKey,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SourcePlan {
    pub(crate) id: SourceId,
    pub(crate) launcher: ExternalLauncher,
    pub(crate) picks: HashMap<ImportKey, InstancePick>,
    pub(crate) parts: PartSet,
    /// Single "Other files" left out, by lowercase name; only means
    /// something while the part itself is on
    pub(crate) left_files: HashSet<String>,
    pub(crate) skip_mods: HashSet<String>,
    /// Set once the player decides about distant terrain, on its own tile or
    /// with "Everything we found": only then does its size stop setting the
    /// default. Other tiles never count
    pub(crate) terrain_touched: bool,
    pub(crate) done: bool,
    pub(crate) sizes: Option<ImportSurvey>,
    pub(crate) huds: HashSet<ImportKey>,
    /// What "What should come along?" found and offered, once it was left;
    /// `None` until then, when every part counts
    pub(crate) found: Option<PartSet>,
}

impl SourcePlan {
    pub(crate) fn selected(&self) -> impl Iterator<Item = (&ImportKey, &InstancePick)> {
        self.picks.iter().filter(|(_, pick)| pick.selected)
    }

    pub(crate) fn selected_count(&self) -> usize {
        self.selected().count()
    }

    fn filled(&self, except: &str) -> HashMap<i64, ImportKey> {
        let mut claims = self.claims(except);
        claims.retain(|_, key| self.fills_version(key));
        claims
    }

    fn claims(&self, except: &str) -> HashMap<i64, ImportKey> {
        self.selected()
            .filter(|(key, _)| *key != except)
            .filter_map(|(key, pick)| Some((pick.main?, key.clone())))
            .collect()
    }

    /// Whether an instance going into one of OneClient's versions brings
    /// anything there. When not it is no import at all, and neither holds the
    /// version nor loses it
    fn fills_version(&self, key: &str) -> bool {
        let found = self.found.unwrap_or_else(PartSet::all);
        let on = |parts: PartSet| parts.iter().any(|p| found.contains(p));
        // A HUD is only listed as found when nothing else is (see
        // `carried_parts`), but comes along either way
        let hud =
            self.huds.contains(key) && self.parts.contains(Part::ClientSettings) && on(self.parts);
        hud || on(self.parts.for_destination(true))
    }

    /// What was found holds for the picks it was looked up for: once they
    /// change, every part counts again until the list is left anew
    fn forget_survey(&mut self) {
        self.found = None;
        self.sizes = None;
    }

    pub(crate) fn left_out(&self) -> Vec<Part> {
        let found = self.found.unwrap_or_else(PartSet::all);
        Part::ALL
            .into_iter()
            .filter(|p| found.contains(*p) && !self.parts.contains(*p))
            .collect()
    }

    pub(crate) fn brings_other(&self, name: &str) -> bool {
        self.parts.contains(Part::Other) && !self.left_files.contains(&name.to_ascii_lowercase())
    }

    pub(crate) fn leaves_some_other(&self) -> bool {
        let found = self.found.unwrap_or_else(PartSet::all);
        let left_here = match self.sizes.as_ref().and_then(|s| s.get(Part::Other)) {
            Some(other) => other
                .largest
                .iter()
                .any(|(name, _)| self.left_files.contains(&name.to_ascii_lowercase())),
            None => !self.left_files.is_empty(),
        };
        found.contains(Part::Other) && self.parts.contains(Part::Other) && left_here
    }

    /// Ticks or unticks one of the "Other files", `all` being every name
    /// found. With none left on the part itself is off
    pub(crate) fn set_other(&mut self, name: &str, all: &[String], on: bool) {
        let mut left = std::mem::take(&mut self.left_files);
        if !self.parts.contains(Part::Other) {
            left.extend(all.iter().map(|other| other.to_ascii_lowercase()));
        }
        if on {
            left.remove(&name.to_ascii_lowercase());
        } else {
            left.insert(name.to_ascii_lowercase());
        }
        let any = all
            .iter()
            .any(|name| !left.contains(&name.to_ascii_lowercase()));
        self.parts.set(Part::Other, any);
        self.left_files = left;
    }

    pub(crate) fn toggle_other(&mut self, all: &[String]) {
        let whole =
            self.parts.contains(Part::Other) && all.iter().all(|name| self.brings_other(name));
        self.parts.set(Part::Other, !whole);
        self.left_files.clear();
    }

    /// Distant terrain over a gigabyte starts left out (it fills in again),
    /// until the player decides about it themselves. Measured again for other
    /// picks, it follows the new size
    pub(crate) fn settle_terrain(&mut self, bytes: Option<u64>) {
        if !self.terrain_touched
            && let Some(bytes) = bytes
        {
            self.parts
                .set(Part::FarTerrain, bytes <= LARGE_TERRAIN_BYTES);
        }
    }

    /// Whether going on still waits to hear how big distant terrain is: it
    /// was found and can come, the player has not decided about it, and it
    /// is not measured yet
    pub(crate) fn terrain_pending(&self, found: bool, applies: bool, measured: bool) -> bool {
        found && applies && !self.terrain_touched && !measured
    }

    /// Every pick goes into one of OneClient's versions and none of what
    /// was found is left on for them: nothing at all would be copied
    pub(crate) fn copies_nothing(&self) -> bool {
        if self.selected_count() == 0 || self.selected().any(|(_, p)| p.main.is_none()) {
            return false;
        }
        let found = self.found.unwrap_or_else(PartSet::all);
        !self
            .parts
            .for_destination(true)
            .iter()
            .any(|p| found.contains(p))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportPlan {
    pub(crate) first: Option<SourceId>,
    pub(crate) sources: Vec<SourcePlan>,
    pub(crate) history: Vec<Screen>,
    pub(crate) openers: Vec<(u32, Screen)>,
}

impl ImportPlan {
    pub(crate) fn screen(&self) -> Screen {
        self.history
            .last()
            .cloned()
            .unwrap_or_else(|| Screen::new(Stage::Source, None))
    }

    pub(crate) fn go(&mut self, screen: Screen) {
        if self.history.is_empty() {
            self.history.push(Screen::new(Stage::Source, None));
        }
        if self.history.last() != Some(&screen) {
            self.history.push(screen);
        }
    }

    /// One screen back; `false` on the first page, where Back leaves the step
    pub(crate) fn back(&mut self) -> bool {
        if self.history.len() <= 1 {
            return false;
        }
        self.history.pop().inspect(|left| self.settle_left(left));
        true
    }

    /// Back to exactly `screen`, when it is still behind the current one;
    /// nothing happens otherwise
    pub(crate) fn back_to_screen(&mut self, screen: &Screen) -> bool {
        let behind = self.history.len().saturating_sub(1);
        match self.history[..behind].iter().rposition(|s| s == screen) {
            Some(at) => {
                let left = self.screen();
                self.history.truncate(at + 1);
                self.settle_left(&left);
                true
            }
            None => false,
        }
    }

    /// A finished launcher's changes count however its screens are left
    fn settle_left(&mut self, screen: &Screen) {
        if let Some(source) = screen
            .source
            .as_deref()
            .filter(|id| self.source(id).is_some_and(|s| s.done))
        {
            self.settle_claims(source);
        }
    }

    /// Opens `source`'s screens from the current screen: a new visit, whose
    /// first crumb leads back to exactly here whatever later visits do
    pub(crate) fn begin_visit(&mut self, source: &str) {
        let here = self.screen();
        let visit = self.openers.iter().map(|(v, _)| *v).max().unwrap_or(0) + 1;
        self.openers.push((visit, here));
        self.go(Screen {
            stage: Stage::Instances,
            source: Some(source.to_string()),
            visit,
        });
    }

    pub(crate) fn reopen(&mut self, source: &str) {
        self.begin_visit(source);
    }

    /// Leaves a finished source out after all ("×" on the screen listing
    /// what is coming): its picks are forgotten, its screens leave Back's
    /// path, and it is offered again as if never opened. The first source's
    /// place goes to the next one still coming; with none left the step
    /// starts over from the first page
    pub(crate) fn remove_source(&mut self, id: &str) {
        let here = self.screen();
        self.sources.retain(|s| s.id != id);
        let Some(next) = self.sources.iter().find(|s| s.done).map(|s| s.id.clone()) else {
            *self = ImportPlan::default();
            return;
        };
        if self.first.as_deref() == Some(id) {
            self.first = Some(next.clone());
        }
        self.history.retain(|s| s.source.as_deref() != Some(id));
        // The screen showing stays, now under a source that is still coming
        if here.source.as_deref() == Some(id) {
            self.history.push(Screen {
                source: Some(next),
                ..here
            });
        }
        self.history.dedup();
        if self.history.is_empty() {
            self.history.push(Screen::new(Stage::Source, None));
        }
    }

    pub(crate) fn opener(&self, visit: u32) -> Option<&Screen> {
        self.openers
            .iter()
            .find(|(v, _)| *v == visit)
            .map(|(_, screen)| screen)
    }

    pub(crate) fn source(&self, id: &str) -> Option<&SourcePlan> {
        self.sources.iter().find(|s| s.id == id)
    }

    pub(crate) fn source_mut(&mut self, id: &str) -> Option<&mut SourcePlan> {
        self.sources.iter_mut().find(|s| s.id == id)
    }

    /// OneClient versions the finished launchers' picks go into. One only
    /// looked into, or that brings nothing, never holds a version
    pub(crate) fn finished_claims(&self) -> HashMap<i64, ImportKey> {
        self.sources
            .iter()
            .filter(|s| s.done)
            .flat_map(|s| s.filled(""))
            .collect()
    }

    /// Who has each OneClient version while choosing for `key` of `source`:
    /// that launcher's other picks, then the finished launchers'
    pub(crate) fn claims(&self, source: &str, key: &str) -> HashMap<i64, ImportKey> {
        let mut claims = self.finished_claims();
        claims.retain(|_, holder| holder != key);
        if let Some(source) = self.source(source) {
            claims.extend(source.claims(key));
        }
        claims
    }

    pub(crate) fn open_source(
        &mut self,
        detection: &ExternalDetection,
        items: &[ClusterBundles],
        now: i64,
    ) -> SourceId {
        let id = source_id(detection);
        let claimed: HashSet<i64> = self.finished_claims().into_keys().collect();
        match self.source_mut(&id) {
            None => {
                let plan = default_source_plan(detection, items, &claimed, now);
                self.sources.push(plan);
            }
            // Left unfinished before: versions another launcher was finished
            // with since are no longer its to take
            Some(plan) if !plan.done => {
                for pick in plan.picks.values_mut() {
                    pick.main = pick.main.filter(|main| !claimed.contains(main));
                }
            }
            Some(_) => {}
        }
        id
    }

    /// The first page's answer. Sources the player only looked into and
    /// never finished are forgotten; finished ones stay
    pub(crate) fn choose_first(&mut self, first: Option<SourceId>) {
        self.sources
            .retain(|s| s.done || Some(&s.id) == first.as_ref());
        self.first = first;
    }

    pub(crate) fn start_fresh(&mut self) {
        self.choose_first(None);
    }

    /// Ticks or unticks an instance. The first one ticked for a OneClient
    /// version goes into it; one whose version someone else has becomes an
    /// instance of its own instead
    pub(crate) fn set_selected(&mut self, source: &str, key: &str, on: bool) {
        let taken = self.claims(source, key);
        let Some(plan) = self.source_mut(source) else {
            return;
        };
        let Some(pick) = plan.picks.get_mut(key) else {
            return;
        };
        let added = on && !pick.selected;
        pick.selected = on;
        if added && pick.main.is_some_and(|main| taken.contains_key(&main)) {
            pick.main = None;
        }
        if added && pick.main.is_none() {
            pick.main = pick.fits.filter(|main| !taken.contains_key(main));
        }
        plan.sizes = None;
        if added {
            plan.forget_survey();
        }
    }

    pub(crate) fn set_all(&mut self, source: &str, keys: &[ImportKey], on: bool) {
        for key in keys {
            self.set_selected(source, key, on);
        }
    }

    /// Where an instance goes. Taking a version moves it away from whoever
    /// had it, who becomes an instance of their own: at once within the
    /// source, and in another source once this one is finished, so one only
    /// looked into changes nothing. Returns what Undo needs when it did
    pub(crate) fn set_main(
        &mut self,
        source: &str,
        key: &str,
        main: Option<i64>,
    ) -> Option<MainUndo> {
        let now = self.source(source)?.picks.get(key)?;
        if now.selected && now.main == main {
            return None;
        }
        let displaced = main.and_then(|main| {
            let other = self.claims(source, key).remove(&main)?;
            Some((main, other))
        });
        let plan = self.source_mut(source)?;
        let was = *plan.picks.get(key)?;
        plan.forget_survey();
        if let Some(main) = main {
            for (other, pick) in &mut plan.picks {
                if other != key && pick.selected && pick.main == Some(main) {
                    pick.main = None;
                }
            }
        }
        if let Some(pick) = plan.picks.get_mut(key) {
            pick.main = main;
            pick.fits = None;
            pick.selected = true;
        }
        if plan.done {
            self.settle_claims(source);
        }
        displaced.map(|(main, other)| MainUndo {
            source: source.to_string(),
            key: key.to_string(),
            was,
            main,
            other,
        })
    }

    /// Takes the versions a finished source's picks go into away from every
    /// other source, unless it brings nothing into them
    pub(crate) fn settle_claims(&mut self, source: &str) {
        let Some(plan) = self.source(source) else {
            return;
        };
        let taken: HashSet<i64> = plan.filled("").into_keys().collect();
        for plan in self.sources.iter_mut().filter(|s| s.id != source) {
            for (main, key) in plan.filled("") {
                if taken.contains(&main)
                    && let Some(pick) = plan.picks.get_mut(&key)
                {
                    pick.main = None;
                }
            }
        }
    }

    /// Takes back one [`Self::set_main`], leaving every other choice made
    /// since alone
    pub(crate) fn undo_main(&mut self, undo: &MainUndo) {
        let Some(plan) = self.source_mut(&undo.source) else {
            return;
        };
        plan.forget_survey();
        let taken = plan.claims(&undo.key);
        if let Some(pick) = plan.picks.get_mut(&undo.key) {
            pick.main = undo.was.main.filter(|main| !taken.contains_key(main));
            pick.fits = undo.was.fits;
            pick.selected &= undo.was.selected;
        }
        // Within the launcher only its own picks stand in the way; another
        // launcher's are settled once this one is finished
        let taken = if plan.picks.contains_key(&undo.other) {
            plan.claims(&undo.other)
        } else {
            self.claims(&undo.source, &undo.other)
        };
        if taken.contains_key(&undo.main) {
            return;
        }
        for plan in &mut self.sources {
            if let Some(pick) = plan.picks.get_mut(&undo.other) {
                pick.main = Some(undo.main);
            }
        }
    }

    pub(crate) fn set_features(&mut self, source: &str, key: &str, on: bool) {
        if let Some(pick) = self.source_mut(source).and_then(|s| s.picks.get_mut(key)) {
            pick.features = on;
        }
    }

    /// Whether any picked instance runs a client's own features, as a main
    /// version or with OneClient's features on: those players get the
    /// client-style bundles offered first
    pub(crate) fn any_client_picked(&self, detections: &[ExternalDetection]) -> bool {
        self.finished().any(|source| {
            source.selected().any(|(key, pick)| {
                // A main version that brings nothing is no import at all
                let imported = match pick.main {
                    Some(_) => source.fills_version(key),
                    None => pick.features,
                };
                imported
                    && find_instance(detections, &source.id, key).is_some_and(|instance| {
                        instance.launcher.kind() == SourceKind::Client
                            && instance.hints.client_profile
                    })
            })
        })
    }

    /// The sources that count: the first one and those added after it,
    /// none when starting fresh
    pub(crate) fn finished(&self) -> impl Iterator<Item = &SourcePlan> {
        let fresh = self.first.is_none();
        self.sources.iter().filter(move |s| !fresh && s.done)
    }
}

pub(crate) fn find_instance<'a>(
    detections: &'a [ExternalDetection],
    source: &str,
    key: &str,
) -> Option<&'a ExternalInstance> {
    detections
        .iter()
        .find(|d| source_id(d) == source)?
        .instances
        .iter()
        .find(|i| import_key(i) == key)
}

pub(crate) fn importable(instance: &ExternalInstance) -> bool {
    instance.unsupported_loader.is_none()
}

fn played_within(instance: &ExternalInstance, secs: i64, now: i64) -> bool {
    instance
        .hints
        .last_played
        .is_some_and(|at| now - at <= secs)
}

/// The OneClient version an instance can be the main one of: its own, or
/// the newest of its family; never for one that cannot come along or has
/// not been downloaded
pub(crate) fn main_target<'a>(
    instance: &ExternalInstance,
    items: &'a [ClusterBundles],
) -> Option<&'a ClusterBundles> {
    if !importable(instance) || instance.hints.not_installed {
        return None;
    }
    merge_target(instance, items)
}

/// The OneClient version an instance goes into without being asked: a
/// client's own version into the closest one, anything else only into exactly
/// its version. Never a modpack, whose mods would stay behind, nor a Forge
/// or NeoForge profile (Technic and FTB packs carry no link to tell)
fn fitting_version(instance: &ExternalInstance, items: &[ClusterBundles]) -> Option<i64> {
    let client = instance.launcher.kind() == SourceKind::Client;
    if instance.linked_pack.is_some() || (client && !instance.hints.client_profile) {
        return None;
    }
    if !client
        && (matches!(
            instance.launcher,
            ExternalLauncher::Technic | ExternalLauncher::FtbApp
        ) || !matches!(instance.loader, GameLoader::Vanilla | GameLoader::Fabric))
    {
        return None;
    }
    main_target(instance, items)
        .filter(|cb| client || cb.cluster.mc_version == instance.mc_version)
        .map(|cb| cb.cluster.id)
}

pub(crate) fn default_source_plan(
    detection: &ExternalDetection,
    items: &[ClusterBundles],
    claimed: &HashSet<i64>,
    now: i64,
) -> SourcePlan {
    let client = detection.launcher.kind() == SourceKind::Client;
    let usable = |i: &ExternalInstance| importable(i) && !i.hints.not_installed;

    let mut selected: HashSet<ImportKey> = HashSet::new();
    for instance in &detection.instances {
        if !usable(instance) {
            continue;
        }
        let wanted = if client {
            // A client's own versions are picked below, where each version
            // gets its most recent one
            !instance.hints.client_profile && played_within(instance, RECENT_PACK_SECS, now)
        } else {
            played_within(instance, RECENT_SECS, now)
        };
        if wanted {
            selected.insert(import_key(instance));
        }
    }

    // A client's own versions: the most recently played one per OneClient
    // version comes along
    let mut winners: HashMap<i64, &ExternalInstance> = HashMap::new();
    for instance in &detection.instances {
        if !client || !instance.hints.client_profile || !played_within(instance, RECENT_SECS, now) {
            continue;
        }
        let Some(target) = main_target(instance, items) else {
            continue;
        };
        let id = target.cluster.id;
        let newer = winners.get(&id).is_none_or(|known| {
            instance.hints.last_played.unwrap_or(0) > known.hints.last_played.unwrap_or(0)
        });
        if newer {
            winners.insert(id, instance);
        }
    }
    selected.extend(winners.values().map(|instance| import_key(instance)));

    if selected.is_empty() {
        if client {
            // Keep the first card on ties, especially when no play history is available.
            if let Some(latest) = detection
                .instances
                .iter()
                .filter(|i| usable(i))
                .min_by_key(|i| std::cmp::Reverse(i.hints.last_played))
            {
                selected.insert(import_key(latest));
            }
        } else {
            // One never played that runs from the same folder as a played
            // one would bring that folder's files a second time
            let repeats = |i: &ExternalInstance| {
                i.hints.last_played.is_none()
                    && detection.instances.iter().any(|other| {
                        other.game_dir == i.game_dir && other.hints.last_played.is_some()
                    })
            };
            selected.extend(
                detection
                    .instances
                    .iter()
                    .filter(|i| usable(i) && !repeats(i))
                    .map(import_key),
            );
        }
    }

    // Each OneClient version goes to the most recently played pick that fits
    // it, unless an earlier source already has it. The rest come over as
    // instances of their own
    let mut coming: Vec<&ExternalInstance> = detection
        .instances
        .iter()
        .filter(|i| selected.contains(&import_key(i)))
        .collect();
    coming.sort_by_key(|i| std::cmp::Reverse(i.hints.last_played));
    let mut taken = claimed.clone();
    let mains: HashMap<ImportKey, i64> = coming
        .into_iter()
        .filter_map(|i| {
            let id = fitting_version(i, items)?;
            taken.insert(id).then(|| (import_key(i), id))
        })
        .collect();

    let picks = detection
        .instances
        .iter()
        .map(|instance| {
            let key = import_key(instance);
            let main = mains.get(&key).copied();
            let pick = InstancePick {
                selected: selected.contains(&key) && importable(instance),
                main,
                fits: fitting_version(instance, items),
                features: true,
            };
            (key, pick)
        })
        .collect();

    SourcePlan {
        id: source_id(detection),
        launcher: detection.launcher,
        picks,
        parts: PartSet::all(),
        left_files: HashSet::new(),
        skip_mods: HashSet::new(),
        terrain_touched: false,
        done: false,
        sizes: None,
        huds: detection
            .instances
            .iter()
            .filter(|i| i.layout.settings_dir.is_some())
            .map(import_key)
            .collect(),
        found: None,
    }
}

pub(crate) fn features_possible(support: Option<&FeatureSupport>) -> bool {
    matches!(
        support,
        None | Some(
            FeatureSupport::Supported
                | FeatureSupport::SupportedWithLoaderSwitch(_)
                | FeatureSupport::Unknown
        )
    )
}

/// Whether the features are known to be there for this support, rather
/// than only not ruled out
pub(crate) fn features_confirmed(support: Option<&FeatureSupport>) -> bool {
    matches!(
        support,
        Some(FeatureSupport::Supported | FeatureSupport::SupportedWithLoaderSwitch(_))
    )
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedImport<'a> {
    pub(crate) source: SourceId,
    pub(crate) instance: &'a ExternalInstance,
    pub(crate) into: Option<&'a ClusterBundles>,
    pub(crate) parts: PartSet,
    pub(crate) leave_out: Vec<String>,
    pub(crate) skip: HashSet<String>,
    pub(crate) features: Option<BundleSelection>,
    /// The features were asked for and are known to be available; when
    /// asked for but not confirmed, only setup will tell
    pub(crate) features_confirmed: bool,
}

/// Every picked instance with where it goes and what comes along. New
/// instances first, then the main versions oldest-played first, so the
/// most recently played settings are the ones left in place. One instance
/// per client and destination hands over its HUD settings, the last one
pub(crate) fn planned_imports<'a>(
    plan: &ImportPlan,
    detections: &'a [ExternalDetection],
    items: &'a [ClusterBundles],
    support: &dyn Fn(&ExternalInstance) -> Option<FeatureSupport>,
) -> Vec<PlannedImport<'a>> {
    let mut planned: Vec<PlannedImport<'a>> = Vec::new();
    for source in plan.finished() {
        let Some(detection) = detections.iter().find(|d| source_id(d) == source.id) else {
            continue;
        };
        for instance in &detection.instances {
            let Some(pick) = source.picks.get(&import_key(instance)) else {
                continue;
            };
            if !pick.selected || !importable(instance) {
                continue;
            }
            let into = pick
                .main
                .and_then(|id| items.iter().find(|cb| cb.cluster.id == id));
            let mut parts = source.parts.for_destination(into.is_some());
            // Into a OneClient version with nothing found to copy is no
            // import at all. A played one whose folder is gone still goes in,
            // so the player hears which folder is missing
            let gone = instance.hints.last_played.is_some() && !instance.game_dir.exists();
            if into.is_some() && !gone && !source.fills_version(&import_key(instance)) {
                continue;
            }
            let found = source.found.unwrap_or_else(PartSet::all);
            // Everything listed was turned off: what wasn't listed stays too.
            // Otherwise it comes, so nothing is left behind without a word
            if found != PartSet::none() && !source.parts.iter().any(|p| found.contains(p)) {
                parts = PartSet::none();
            }
            let support = support(instance);
            let requested = into.is_none() && pick.features && features_possible(support.as_ref());
            planned.push(PlannedImport {
                source: source.id.clone(),
                instance,
                into,
                parts,
                leave_out: source.left_files.iter().cloned().collect(),
                skip: source.skip_mods.clone(),
                features: requested.then_some(BundleSelection::Defaults),
                features_confirmed: requested && features_confirmed(support.as_ref()),
            });
        }
    }
    planned.sort_by_key(|p| (p.into.is_some(), p.instance.hints.last_played));

    let mut handed = std::collections::HashSet::new();
    for job in planned.iter_mut().rev() {
        if !job.parts.contains(Part::ClientSettings) {
            continue;
        }
        let Some(dir) = &job.instance.layout.settings_dir else {
            job.parts.remove(Part::ClientSettings);
            continue;
        };
        if let Some(target) = job.into
            && let Ok(game) = target.cluster.game_dir()
            && !handed.insert((job.instance.launcher, dir, game))
        {
            job.parts.remove(Part::ClientSettings);
        }
    }
    planned
}

/// What the player left behind, per source that left anything, for the
/// summary: only parts that were found and offered
pub(crate) fn left_out_by_source(plan: &ImportPlan) -> Vec<(SourceId, Vec<Part>)> {
    plan.finished()
        .filter(|s| s.selected_count() > 0 && !s.copies_nothing())
        .map(|s| (s.id.clone(), s.left_out()))
        .filter(|(_, parts)| !parts.is_empty())
        .collect()
}
