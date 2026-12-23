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

/// Played within this long counts as "still played" for the defaults
pub(crate) const RECENT_SECS: i64 = 180 * 86_400;
/// A client's modpacks come along by default only when played this lately
pub(crate) const RECENT_PACK_SECS: i64 = 30 * 86_400;
/// Distant terrain over this size starts left out: it fills in again
pub(crate) const LARGE_TERRAIN_BYTES: u64 = 1 << 30;

pub(crate) type ImportKey = String;
/// `launcher|root`, one per install
pub(crate) type SourceId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Stage {
    /// "Where are you coming from?"
    Source,
    /// "Find your launcher": the less common launchers and a folder picker
    More,
    /// "Which instances would you like to bring over?"
    Instances,
    /// "What should come along?"
    Bring,
    /// "Any other launchers to bring over?"
    Another,
}

/// One screen of the step: a stage, and the source it is about
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Screen {
    pub(crate) stage: Stage,
    /// The source the loop is on; for `Another`, the one just finished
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

    /// Another screen of the same visit
    pub(crate) fn then(&self, stage: Stage) -> Self {
        Self {
            stage,
            source: self.source.clone(),
            visit: self.visit,
        }
    }

    /// Remounts (and so replays the entrance) per stage and source
    pub(crate) fn key(&self) -> String {
        format!(
            "{:?}:{}",
            self.stage,
            self.source.as_deref().unwrap_or_default()
        )
    }
}

/// What happens to one instance
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct InstancePick {
    pub(crate) selected: bool,
    /// Goes into this OneClient version instead of becoming an instance
    pub(crate) main: Option<i64>,
    /// The OneClient version it goes into by itself when ticked while nobody
    /// has that version yet; gone once the player picks a place for it
    pub(crate) fits: Option<i64>,
    /// OneClient's features on top, for an instance of its own
    pub(crate) features: bool,
}

/// A version that moved from one instance to another, for Undo
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct MainUndo {
    source: SourceId,
    key: ImportKey,
    /// The instance that took the version, as it was
    was: InstancePick,
    main: i64,
    /// Who had the version
    pub(crate) other: ImportKey,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SourcePlan {
    pub(crate) id: SourceId,
    pub(crate) launcher: ExternalLauncher,
    /// Every instance of the source, picked or not, by import key
    pub(crate) picks: HashMap<ImportKey, InstancePick>,
    /// What comes along with every picked instance of this source
    pub(crate) parts: PartSet,
    /// Single "Other files" left out, by lowercase name; only means
    /// something while the part itself is on
    pub(crate) left_files: HashSet<String>,
    /// Mods with known issues the player agreed to leave behind, by hash
    pub(crate) skip_mods: HashSet<String>,
    /// Set once the player decides about distant terrain, on its own tile or
    /// with "Everything we found": only then does its size stop setting the
    /// default. Other tiles never count
    pub(crate) terrain_touched: bool,
    /// Walked to the end (or skipped with nothing picked)
    pub(crate) done: bool,
    /// How big what was found is, once measured
    pub(crate) sizes: Option<ImportSurvey>,
    /// The instances with HUD settings to hand over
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

    /// The OneClient versions its picks fill, apart from `except`
    fn filled(&self, except: &str) -> HashMap<i64, ImportKey> {
        let mut claims = self.claims(except);
        claims.retain(|_, key| self.fills_version(key));
        claims
    }

    /// The OneClient versions its picks go into, apart from `except`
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

    /// The parts offered for this source that the player turned off
    pub(crate) fn left_out(&self) -> Vec<Part> {
        let found = self.found.unwrap_or_else(PartSet::all);
        Part::ALL
            .into_iter()
            .filter(|p| found.contains(*p) && !self.parts.contains(*p))
            .collect()
    }

    /// Whether this one of the "Other files" comes along
    pub(crate) fn brings_other(&self, name: &str) -> bool {
        self.parts.contains(Part::Other) && !self.left_files.contains(&name.to_ascii_lowercase())
    }

    /// "Other files" comes along without some of what it holds
    pub(crate) fn leaves_some_other(&self) -> bool {
        let found = self.found.unwrap_or_else(PartSet::all);
        // Names remembered for instances not picked now don't count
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
        // Names of instances not picked right now keep their choice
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

    /// The part's own box: ticks everything, unless everything is already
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
    /// The source picked on the first page; `None` is "Start fresh"
    pub(crate) first: Option<SourceId>,
    /// Every source the player went into, in the order they did
    pub(crate) sources: Vec<SourcePlan>,
    /// The screens walked so far; the last one is showing
    pub(crate) history: Vec<Screen>,
    /// The screen each visit was opened from, by visit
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

    /// Opens `source` again from the current screen ("Edit" on the screen
    /// listing what is coming)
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

    /// The screen a visit was opened from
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

    /// Starts a source's plan with its defaults unless it has one already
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

    /// "Start fresh": nothing comes along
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
        // One fewer has nothing new to find
        plan.sizes = None;
        if added {
            plan.forget_survey();
        }
    }

    /// Ticks or unticks every instance in `keys`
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
            // Unticked since, it stays that way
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

/// Whether an instance can come along at all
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

/// What the screens start with for a source, the way someone coming from
/// it would most likely want it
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

/// Whether the features switch can be on for this support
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

/// One import the summary hands to the background importer
#[derive(Debug, Clone)]
pub(crate) struct PlannedImport<'a> {
    /// The install it comes from
    pub(crate) source: SourceId,
    pub(crate) instance: &'a ExternalInstance,
    pub(crate) into: Option<&'a ClusterBundles>,
    pub(crate) parts: PartSet,
    /// Single "Other files" left out
    pub(crate) leave_out: Vec<String>,
    /// Mods left out, by hash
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
            // import at all
            if into.is_some() && !source.fills_version(&import_key(instance)) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::onboarding::test_support::cluster;
    use oneclient_common::domain::GameLoader;
    use std::path::PathBuf;

    const NOW: i64 = 2_000_000_000;
    const DAY: i64 = 86_400;

    fn instance(
        launcher: ExternalLauncher,
        id: &str,
        version: &str,
        client: bool,
        days_ago: Option<i64>,
    ) -> ExternalInstance {
        ExternalInstance {
            launcher,
            id: id.to_string(),
            name: id.to_string(),
            game_dir: PathBuf::from(format!("{}/{id}", launcher.id())),
            mc_version: version.to_string(),
            loader: if client {
                GameLoader::Vanilla
            } else {
                GameLoader::Fabric
            },
            loader_version: None,
            icon: None,
            notes: None,
            groups: Vec::new(),
            played_secs: 0,
            settings: Default::default(),
            linked_pack: None,
            unsupported_loader: None,
            skipped_parts: Vec::new(),
            layout: Default::default(),
            hints: oneclient_core::ImportHints {
                client_profile: client,
                last_played: days_ago.map(|d| NOW - d * DAY),
                ..Default::default()
            },
        }
    }

    fn item(id: i64, version: &str) -> ClusterBundles {
        let mut c = cluster(id);
        c.mc_version = version.to_string();
        ClusterBundles {
            cluster: c,
            archives: Vec::new(),
        }
    }

    fn detection(
        launcher: ExternalLauncher,
        instances: Vec<ExternalInstance>,
    ) -> ExternalDetection {
        ExternalDetection {
            launcher,
            root: PathBuf::from(launcher.id()),
            instances,
            problem: None,
        }
    }

    fn items() -> Vec<ClusterBundles> {
        vec![item(1, "1.8.9"), item(2, "1.21.11"), item(3, "26.2")]
    }

    fn lunar() -> ExternalDetection {
        let l = ExternalLauncher::Lunar;
        let mut badlion = instance(l, "badlion-189", "1.8.9", true, Some(40));
        badlion.hints.badge = Some(ExternalLauncher::Badlion);
        let mut wynn = instance(l, "wynncraft", "1.21.11", false, None);
        wynn.hints.not_installed = true;
        let mut unsupported = instance(l, "liteloader", "1.12.2", false, Some(2));
        unsupported.unsupported_loader = Some("LiteLoader".into());
        detection(
            l,
            vec![
                instance(l, "lunar-262", "26.2", true, Some(1)),
                instance(l, "lunar-189", "1.8.9", true, Some(3)),
                instance(l, "lunar-12111", "1.21.11", true, Some(5)),
                instance(l, "vanilla-12111", "1.21.11", true, Some(90)),
                badlion,
                instance(l, "hoplite", "1.21.11", false, Some(10)),
                instance(l, "event", "1.21.11", false, Some(120)),
                wynn,
                unsupported,
            ],
        )
    }

    fn prism() -> ExternalDetection {
        let p = ExternalLauncher::Prism;
        let mut forge = instance(p, "atm9", "1.20.1", false, Some(14));
        forge.loader = GameLoader::Forge;
        detection(
            p,
            vec![
                instance(p, "fabulously-optimized", "1.21.4", false, Some(3)),
                forge,
                instance(p, "old-test", "1.20.4", false, Some(270)),
                instance(p, "survival", "1.21.11", true, Some(1)),
            ],
        )
    }

    fn key_of(d: &ExternalDetection, id: &str) -> ImportKey {
        import_key(d.instances.iter().find(|i| i.id == id).unwrap())
    }

    fn pick(plan: &SourcePlan, d: &ExternalDetection, id: &str) -> InstancePick {
        plan.picks[&key_of(d, id)]
    }

    #[test]
    fn client_without_play_history_defaults_to_the_first_available_card() {
        let mut d = lunar();
        for instance in &mut d.instances {
            instance.hints.last_played = None;
        }
        let plan = default_source_plan(&d, &items(), &HashSet::new(), NOW);
        assert_eq!(plan.selected_count(), 1);
        assert!(pick(&plan, &d, "lunar-262").selected);
    }

    #[test]
    fn a_clients_versions_become_oneclients_own_one_per_version() {
        let d = lunar();
        let plan = default_source_plan(&d, &items(), &HashSet::new(), NOW);

        assert_eq!(pick(&plan, &d, "lunar-262").main, Some(3));
        assert_eq!(pick(&plan, &d, "lunar-189").main, Some(1));
        assert_eq!(pick(&plan, &d, "lunar-12111").main, Some(2));
        for id in ["lunar-262", "lunar-189", "lunar-12111"] {
            assert!(pick(&plan, &d, id).selected, "{id}");
        }
        // Lost their version to a more recently played one
        for id in ["vanilla-12111", "badlion-189"] {
            let p = pick(&plan, &d, id);
            assert!(!p.selected && p.main.is_none(), "{id}");
            assert!(
                p.features,
                "a built-in on its own gets OneClient's features"
            );
        }
        // Modpacks: only recent ones, never ones not downloaded
        assert!(pick(&plan, &d, "hoplite").selected);
        assert!(pick(&plan, &d, "hoplite").features);
        assert!(!pick(&plan, &d, "event").selected);
        assert!(!pick(&plan, &d, "wynncraft").selected);
        assert!(!pick(&plan, &d, "liteloader").selected);
    }

    #[test]
    fn a_launchers_recent_instances_come_along_and_fill_matching_versions() {
        let d = prism();
        let plan = default_source_plan(&d, &items(), &HashSet::new(), NOW);

        assert!(pick(&plan, &d, "fabulously-optimized").selected);
        assert!(pick(&plan, &d, "atm9").selected);
        assert!(
            !pick(&plan, &d, "old-test").selected,
            "not played in months"
        );
        assert_eq!(pick(&plan, &d, "fabulously-optimized").main, None);
        assert!(pick(&plan, &d, "fabulously-optimized").features);
        let survival = pick(&plan, &d, "survival");
        assert!(survival.selected);
        assert_eq!(survival.main, Some(2), "1.21.11 becomes OneClient's own");
        assert!(plan.picks.values().all(|p| p.features));
        assert_eq!(plan.claims("").len(), 1);

        // Nothing played lately: everything that can come, comes
        let p = ExternalLauncher::Prism;
        let stale = detection(
            p,
            vec![
                instance(p, "a", "1.21.4", false, Some(400)),
                instance(p, "b", "1.20.1", false, None),
            ],
        );
        let plan = default_source_plan(&stale, &items(), &HashSet::new(), NOW);
        assert_eq!(plan.selected_count(), 2);

        // A Forge profile is most likely a pack (Technic, FTB): it stays whole
        let mut forge = instance(p, "pack", "1.21.11", false, Some(1));
        forge.loader = GameLoader::Forge;
        let d = detection(p, vec![forge]);
        let plan = default_source_plan(&d, &items(), &HashSet::new(), NOW);
        assert_eq!(pick(&plan, &d, "pack").main, None);
        // So is anything from Technic and FTB, which list only packs
        for t in [ExternalLauncher::Technic, ExternalLauncher::FtbApp] {
            let d = detection(t, vec![instance(t, "pack", "1.21.11", false, Some(1))]);
            let plan = default_source_plan(&d, &items(), &HashSet::new(), NOW);
            assert_eq!(pick(&plan, &d, "pack").main, None);
        }
    }

    #[test]
    fn the_first_launcher_finished_gets_the_version() {
        let l = lunar();
        let p = prism();
        let prism_first = {
            let mut plan = ImportPlan::default();
            for d in [&p, &l] {
                let id = plan.open_source(d, &items(), NOW);
                plan.source_mut(&id).unwrap().done = true;
            }
            plan
        };
        let lunar_first = {
            let mut plan = ImportPlan::default();
            for d in [&l, &p] {
                let id = plan.open_source(d, &items(), NOW);
                plan.source_mut(&id).unwrap().done = true;
            }
            plan
        };
        assert_eq!(
            prism_first.finished_claims().get(&2),
            Some(&key_of(&p, "survival"))
        );
        assert_eq!(
            lunar_first.finished_claims().get(&2),
            Some(&key_of(&l, "lunar-12111"))
        );
        // The other one still comes along, as an instance of its own
        let late = pick(
            prism_first.source(&source_id(&l)).unwrap(),
            &l,
            "lunar-12111",
        );
        assert!(late.selected && late.main.is_none());
        let late = pick(lunar_first.source(&source_id(&p)).unwrap(), &p, "survival");
        assert!(late.selected && late.main.is_none());
    }

    #[test]
    fn the_first_instance_ticked_for_a_version_goes_into_it() {
        let p = ExternalLauncher::Prism;
        let mut pack = instance(p, "pack", "1.21.11", false, Some(1));
        pack.linked_pack = Some(oneclient_core::LinkedPack {
            provider: oneclient_common::domain::ProviderId::Modrinth,
            project_id: "pack".into(),
            version_id: "1".into(),
        });
        let d = detection(
            p,
            vec![
                pack,
                instance(p, "a", "1.21.11", false, Some(2)),
                instance(p, "b", "1.21.11", false, Some(3)),
                instance(p, "near", "1.21.10", false, Some(1)),
            ],
        );
        let mut plan = ImportPlan::default();
        let id = plan.open_source(&d, &items(), NOW);
        let main = |plan: &ImportPlan, name: &str| pick(plan.source(&id).unwrap(), &d, name).main;
        // The most recently played one that fits; not a modpack, nor a
        // version that only comes close
        assert_eq!(main(&plan, "a"), Some(2));
        for name in ["pack", "b", "near"] {
            assert_eq!(main(&plan, name), None, "{name}");
        }

        // Starting from nothing, whichever is ticked first
        let keys: Vec<ImportKey> = d.instances.iter().map(import_key).collect();
        plan.set_all(&id, &keys, false);
        for name in ["pack", "near", "b", "a"] {
            plan.set_selected(&id, &key_of(&d, name), true);
        }
        assert_eq!(main(&plan, "b"), Some(2));
        for name in ["pack", "near", "a"] {
            assert_eq!(main(&plan, name), None, "{name}");
        }

        // Made an instance of its own by the player, it stays one
        plan.set_main(&id, &key_of(&d, "b"), None);
        plan.set_selected(&id, &key_of(&d, "b"), false);
        plan.set_selected(&id, &key_of(&d, "b"), true);
        assert_eq!(main(&plan, "b"), None);
    }

    #[test]
    fn an_earlier_sources_claim_stands() {
        let mut plan = ImportPlan::default();
        let l = lunar();
        let p = prism();
        let lid = plan.open_source(&l, &items(), NOW);
        plan.source_mut(&lid).unwrap().done = true;
        plan.open_source(&p, &items(), NOW);

        let prism_plan = plan.source(&source_id(&p)).unwrap();
        let survival = pick(prism_plan, &p, "survival");
        assert!(survival.selected);
        assert_eq!(survival.main, None);

        // Taking it says who will lose it, which only happens once this
        // source is finished
        let undo = plan
            .set_main(&source_id(&p), &key_of(&p, "survival"), Some(2))
            .unwrap();
        assert_eq!(undo.other, key_of(&l, "lunar-12111"));
        // "Select all" leaves that choice alone
        let keys: Vec<ImportKey> = p.instances.iter().map(import_key).collect();
        let mut all = plan.clone();
        all.set_all(&source_id(&p), &keys, true);
        let prism_plan = all.source(&source_id(&p)).unwrap();
        assert_eq!(pick(prism_plan, &p, "survival").main, Some(2));
        let had =
            |plan: &ImportPlan| pick(plan.source(&source_id(&l)).unwrap(), &l, "lunar-12111").main;
        assert_eq!(had(&plan), Some(2));

        // Undo takes back this move and nothing else
        let mut undone = plan.clone();
        undone.settle_claims(&source_id(&p));
        assert_eq!(had(&undone), None);
        undone.set_selected(&source_id(&l), &key_of(&l, "hoplite"), false);
        undone.undo_main(&undo);
        assert_eq!(had(&undone), Some(2));
        let prism_plan = undone.source(&source_id(&p)).unwrap();
        assert_eq!(pick(prism_plan, &p, "survival").main, None);
        let lunar_plan = undone.source(&source_id(&l)).unwrap();
        assert!(!pick(lunar_plan, &l, "hoplite").selected);

        // Left without finishing, it has nothing and Lunar still shows as the
        // holder when it is opened again
        let mut left = plan.clone();
        let pid = left.open_source(&p, &items(), NOW);
        assert_eq!(pick(left.source(&pid).unwrap(), &p, "survival").main, None);
        assert_eq!(
            left.finished_claims().get(&2),
            Some(&key_of(&l, "lunar-12111"))
        );

        // Finished with nothing at all left on, it takes nothing either
        let mut empty = plan.clone();
        let source = empty.source_mut(&pid).unwrap();
        for (key, pick) in &mut source.picks {
            pick.selected = *key == key_of(&p, "survival");
        }
        source.parts = PartSet::none();
        source.done = true;
        assert!(source.copies_nothing());
        empty.settle_claims(&pid);
        assert_eq!(had(&empty), Some(2));

        // Nor with an instance of its own beside it that brings only mods
        let mut mods = empty.clone();
        let source = mods.source_mut(&pid).unwrap();
        source.parts.insert(Part::Mods);
        source.picks.get_mut(&key_of(&p, "atm9")).unwrap().selected = true;
        assert!(!source.copies_nothing());
        mods.settle_claims(&pid);
        assert_eq!(had(&mods), Some(2));

        // And a launcher skipped that way isn't turned into an instance
        let mut skipped = plan.clone();
        skipped.source_mut(&lid).unwrap().parts = PartSet::none();
        skipped.source_mut(&pid).unwrap().done = true;
        skipped.settle_claims(&pid);
        assert_eq!(had(&skipped), Some(2));

        // Nor does unticking another of its profiles change that
        let mut fewer = skipped.clone();
        let source = fewer.source_mut(&lid).unwrap();
        source.found = Some([Part::Settings].into_iter().collect());
        source.parts = PartSet::all();
        source.parts.remove(Part::Settings);
        fewer.go(Screen::new(Stage::Another, Some(pid.clone())));
        fewer.reopen(&lid);
        fewer.source_mut(&lid).unwrap().sizes = Some(ImportSurvey::default());
        fewer.set_selected(&lid, &key_of(&l, "hoplite"), false);
        assert_eq!(fewer.source(&lid).unwrap().sizes, None);
        // Nor picking the place it already has
        let same = key_of(&l, "lunar-12111");
        assert!(fewer.set_main(&lid, &same, Some(2)).is_none());
        assert!(fewer.back());
        let survival = pick(fewer.source(&pid).unwrap(), &p, "survival");
        assert_eq!(survival.main, Some(2));

        // Until an edit turns something back on: leaving with Back counts as
        // much as Next, and only one of the two ends up in the version
        skipped.go(Screen::new(Stage::Another, Some(pid.clone())));
        skipped.reopen(&lid);
        skipped.source_mut(&lid).unwrap().parts = PartSet::all();
        assert!(skipped.back());
        assert_eq!(had(&skipped), Some(2));
        let survival = pick(skipped.source(&pid).unwrap(), &p, "survival");
        assert_eq!(survival.main, None);

        plan.source_mut(&pid).unwrap().done = true;
        plan.settle_claims(&pid);
        assert_eq!(had(&plan), None);
        assert_eq!(
            plan.finished_claims().get(&2),
            Some(&key_of(&p, "survival"))
        );
    }

    #[test]
    fn undo_gives_a_version_back_within_the_launcher() {
        let mut plan = ImportPlan::default();
        let (l, p) = (lunar(), prism());
        let lid = plan.open_source(&l, &items(), NOW);
        plan.source_mut(&lid).unwrap().done = true;
        let pid = plan.open_source(&p, &items(), NOW);
        let (a, b) = (key_of(&p, "survival"), key_of(&p, "atm9"));
        plan.set_main(&pid, &a, Some(2));
        let undo = plan.set_main(&pid, &b, Some(2)).unwrap();
        assert_eq!(undo.other, a);
        plan.undo_main(&undo);
        let picks = &plan.source(&pid).unwrap().picks;
        assert_eq!(picks[&a].main, Some(2));
        assert_eq!(picks[&b].main, None);

        // Unticked while the notice was still up, it isn't ticked again
        plan.set_selected(&pid, &b, true);
        let undo = plan.set_main(&pid, &b, Some(2)).unwrap();
        plan.set_selected(&pid, &b, false);
        plan.undo_main(&undo);
        assert!(!plan.source(&pid).unwrap().picks[&b].selected);
    }

    #[test]
    fn ticking_an_instance_whose_version_is_taken_makes_it_its_own() {
        let mut plan = ImportPlan::default();
        let l = lunar();
        let id = plan.open_source(&l, &items(), NOW);
        let vanilla = key_of(&l, "vanilla-12111");
        plan.source_mut(&id)
            .unwrap()
            .picks
            .get_mut(&vanilla)
            .unwrap()
            .main = Some(2);

        plan.set_selected(&id, &vanilla, true);
        let p = plan.source(&id).unwrap().picks[&vanilla];
        assert!(p.selected);
        assert_eq!(p.main, None);
        assert_eq!(
            plan.claims(&id, "").get(&2),
            Some(&key_of(&l, "lunar-12111")),
            "the version keeps its first claim"
        );
    }

    #[test]
    fn single_other_files_can_stay_behind() {
        let p = prism();
        let mut plan = ImportPlan::default();
        let id = plan.open_source(&p, &items(), NOW);
        plan.choose_first(Some(id.clone()));
        let all: Vec<String> = ["Essential", "maps", "usercache.json"]
            .map(String::from)
            .to_vec();
        let source = plan.source_mut(&id).unwrap();
        source.set_other("Essential", &all, false);
        assert!(source.leaves_some_other());
        assert!(!source.brings_other("essential") && source.brings_other("maps"));
        // Left out under the name the copy compares by
        let accented = ["Überblick".to_string(), "maps".to_string()];
        let mut other = source.clone();
        other.left_files.clear();
        other.parts.set(Part::Other, true);
        other.set_other("Überblick", &accented, false);
        let left: Vec<&String> = other.left_files.iter().collect();
        assert_eq!(
            left,
            ["Überblick"],
            "only ASCII letters change, as in the copy"
        );
        // An instance unpicked for now keeps what was left out of it
        other.left_files.insert("backups".into());
        other.set_other("maps", &accented, true);
        assert!(other.left_files.contains("backups"));
        // ...also through the part going off and on again
        other.set_other("maps", &accented, false);
        other.set_other("maps", &accented, true);
        assert!(other.left_files.contains("backups") && other.brings_other("maps"));
        source.skip_mods.insert("abc".into());
        source.done = true;
        let (detections, items) = (vec![p], items());
        let jobs = planned_imports(&plan, &detections, &items, &|_| None);
        assert!(!jobs.is_empty());
        for job in jobs {
            assert_eq!(job.leave_out, ["essential"]);
            assert!(job.skip.contains("abc"));
        }

        let source = plan.source_mut(&id).unwrap();
        // The box of a partly ticked row ticks all of it, then none
        source.toggle_other(&all);
        assert!(all.iter().all(|name| source.brings_other(name)));
        source.toggle_other(&all);
        assert!(!source.parts.contains(Part::Other));
        // One ticked while the part is off brings only that one
        source.set_other("maps", &all, true);
        let on: Vec<bool> = all.iter().map(|name| source.brings_other(name)).collect();
        assert_eq!(on, [false, true, false]);
        // The last one unticked turns the part off
        source.set_other("maps", &all, false);
        assert!(!source.parts.contains(Part::Other));
    }

    #[test]
    fn back_reverses_exactly_one_screen() {
        let mut plan = ImportPlan::default();
        assert_eq!(plan.screen().stage, Stage::Source);
        assert!(!plan.back(), "Back on the first page leaves the step");

        let lunar = Some("lunar|x".to_string());
        let prism = Some("prism|y".to_string());
        plan.go(Screen::new(Stage::Instances, lunar.clone()));
        plan.go(Screen::new(Stage::Bring, lunar.clone()));
        plan.go(Screen::new(Stage::Another, lunar.clone()));
        plan.go(Screen::new(Stage::Instances, prism.clone()));
        assert!(plan.back());
        assert_eq!(plan.screen(), Screen::new(Stage::Another, lunar.clone()));
        assert!(plan.back());
        assert_eq!(plan.screen(), Screen::new(Stage::Bring, lunar.clone()));

        // Edit from Another returns to Another
        plan.go(Screen::new(Stage::Another, lunar.clone()));
        plan.go(Screen::new(Stage::Instances, lunar.clone()));
        assert!(plan.back());
        assert_eq!(plan.screen().stage, Stage::Another);

        // A crumb goes straight back to its exact screen; one no longer
        // behind does nothing
        assert!(plan.back_to_screen(&Screen::new(Stage::Instances, lunar.clone())));
        assert_eq!(plan.screen(), Screen::new(Stage::Instances, lunar));
        assert!(!plan.back_to_screen(&Screen::new(Stage::Bring, prism)));
        assert!(plan.back_to_screen(&Screen::new(Stage::Source, None)));
        assert_eq!(plan.history.len(), 1);
    }

    /// Walks a visit already begun to its "Any other launchers?" screen
    fn walk_to_another(plan: &mut ImportPlan) {
        let here = plan.screen();
        plan.go(here.then(Stage::Bring));
        plan.go(here.then(Stage::Another));
    }

    #[test]
    fn a_sources_first_crumb_leads_to_the_exact_screen_it_was_opened_from() {
        let mut plan = ImportPlan::default();
        let l = lunar();
        let p = prism();
        let lid = plan.open_source(&l, &items(), NOW);
        plan.choose_first(Some(lid.clone()));
        plan.begin_visit(&lid);
        walk_to_another(&mut plan);
        let from = plan.screen();
        // Prism, added from Lunar's "Any other launchers?"
        let pid = plan.open_source(&p, &items(), NOW);
        plan.begin_visit(&pid);
        let prism_visit = plan.screen().visit;
        assert_eq!(plan.opener(prism_visit), Some(&from));
        walk_to_another(&mut plan);
        assert_eq!(
            plan.screen().visit,
            prism_visit,
            "one visit, all three screens"
        );

        // On Prism's own "Any other launchers?", its crumb is not a no-op
        assert!(plan.back_to_screen(&from));
        assert_eq!(plan.screen(), from);

        // Edit Lunar from Prism's last screen: that visit's crumb leads back
        // to it, not to the first page
        plan.begin_visit(&pid);
        walk_to_another(&mut plan);
        let edit_from = plan.screen();
        plan.reopen(&lid);
        let edit = plan.screen();
        assert_eq!(edit.stage, Stage::Instances);
        assert_eq!(edit.source.as_deref(), Some(lid.as_str()));
        assert_eq!(plan.opener(edit.visit), Some(&edit_from));
        assert!(plan.back_to_screen(&edit_from));
        assert_eq!(plan.screen(), edit_from);
        // Back still undoes one screen at a time
        plan.reopen(&lid);
        assert!(plan.back());
        assert_eq!(plan.screen(), edit_from);
    }

    #[test]
    fn an_edit_then_back_leaves_the_first_visits_crumb_where_it_was() {
        let mut plan = ImportPlan::default();
        let l = lunar();
        let a = plan.open_source(&l, &items(), NOW);
        plan.choose_first(Some(a.clone()));
        // Bring A from Source, reach Another
        plan.begin_visit(&a);
        let first = plan.screen().visit;
        walk_to_another(&mut plan);
        // Edit A from there, then Back twice
        plan.reopen(&a);
        assert_ne!(plan.screen().visit, first, "an edit is a visit of its own");
        assert!(plan.back());
        assert!(plan.back());
        let bring = plan.screen();
        assert_eq!(bring.stage, Stage::Bring);
        assert_eq!(bring.visit, first);
        // That Bring's source crumb still goes to the first page, which is
        // still behind it
        let opener = plan.opener(bring.visit).cloned().unwrap();
        assert_eq!(opener, Screen::new(Stage::Source, None));
        assert!(plan.back_to_screen(&opener));
        assert_eq!(plan.screen(), opener);
    }

    #[test]
    fn an_unrelated_tile_never_stops_the_terrain_default() {
        let l = lunar();
        let mut plan = ImportPlan::default();
        let id = plan.open_source(&l, &items(), NOW);
        let source = plan.source_mut(&id).unwrap();
        // Screenshots switched off while terrain is still being measured
        source.parts.remove(Part::Screenshots);
        assert!(
            source.terrain_pending(true, true, false),
            "Next keeps waiting for the terrain size"
        );
        source.settle_terrain(Some(3 * LARGE_TERRAIN_BYTES));
        assert!(
            !source.parts.contains(Part::FarTerrain),
            "large terrain starts off"
        );
        assert!(!source.parts.contains(Part::Screenshots));
        assert!(!source.terrain_pending(true, true, true));
        // The instance with most of it was unticked
        source.settle_terrain(Some(LARGE_TERRAIN_BYTES / 2));
        assert!(source.parts.contains(Part::FarTerrain));

        // Small terrain stays on
        let mut small = default_source_plan(&l, &items(), &HashSet::new(), NOW);
        small.settle_terrain(Some(LARGE_TERRAIN_BYTES / 2));
        assert!(small.parts.contains(Part::FarTerrain));

        // Decided on its own tile (or the master switch): the size no
        // longer changes it, and Next no longer waits
        let mut kept = default_source_plan(&l, &items(), &HashSet::new(), NOW);
        kept.terrain_touched = true;
        assert!(!kept.terrain_pending(true, true, false));
        kept.settle_terrain(Some(3 * LARGE_TERRAIN_BYTES));
        assert!(kept.parts.contains(Part::FarTerrain));
    }

    #[test]
    fn changing_the_first_answer_forgets_unfinished_sources_only() {
        let mut plan = ImportPlan::default();
        let l = plan.open_source(&lunar(), &items(), NOW);
        plan.choose_first(Some(l.clone()));
        let p = plan.open_source(&prism(), &items(), NOW);
        plan.choose_first(Some(p.clone()));
        assert!(plan.source(&l).is_none());

        plan.source_mut(&p).unwrap().done = true;
        let l = plan.open_source(&lunar(), &items(), NOW);
        plan.choose_first(Some(l));
        assert!(plan.source(&p).is_some(), "a finished source stays");
    }

    #[test]
    fn the_plan_becomes_imports_with_the_right_destination_and_parts() {
        let l = lunar();
        let mut p = prism();
        for instance in &mut p.instances {
            instance.hints.client_profile = false;
        }
        let detections = vec![l.clone(), p.clone()];
        let items = items();
        let mut plan = ImportPlan::default();
        let lid = plan.open_source(&l, &items, NOW);
        plan.choose_first(Some(lid.clone()));
        plan.source_mut(&lid).unwrap().done = true;
        let pid = plan.open_source(&p, &items, NOW);
        plan.set_features(&pid, &key_of(&p, "survival"), false);
        // Badlion 1.8.9 as an instance of its own, with features
        plan.set_selected(&lid, &key_of(&l, "badlion-189"), true);
        plan.source_mut(&lid)
            .unwrap()
            .parts
            .remove(Part::Screenshots);
        for id in [&lid, &pid] {
            plan.source_mut(id).unwrap().done = true;
        }

        let unsupported_forge = |i: &ExternalInstance| {
            (i.loader == GameLoader::Forge).then_some(FeatureSupport::Unsupported(
                oneclient_core::clusters::features::UnsupportedReason::NoBundlesForVersion,
            ))
        };
        let jobs = planned_imports(&plan, &detections, &items, &unsupported_forge);
        let job = |id: &str| jobs.iter().find(|j| j.instance.id == id).unwrap();

        assert_eq!(job("lunar-189").into.map(|c| c.cluster.id), Some(1));
        assert!(
            job("lunar-189").features.is_none(),
            "main versions have them built in"
        );
        assert!(!job("lunar-189").parts.contains(Part::Mods));
        assert!(!job("lunar-189").parts.contains(Part::Screenshots));
        assert!(job("lunar-189").parts.contains(Part::MapData));
        assert!(job("badlion-189").into.is_none());
        assert_eq!(job("badlion-189").features, Some(BundleSelection::Defaults));
        assert!(
            !job("badlion-189").features_confirmed,
            "asked for before support was known: not promised"
        );
        let switch = |i: &ExternalInstance| {
            (i.loader == GameLoader::Vanilla).then_some(FeatureSupport::SupportedWithLoaderSwitch(
                GameLoader::Fabric,
            ))
        };
        let confirmed = planned_imports(&plan, &detections, &items, &switch);
        let badlion = confirmed
            .iter()
            .find(|j| j.instance.id == "badlion-189")
            .unwrap();
        assert!(badlion.features.is_some() && badlion.features_confirmed);
        let unknown = planned_imports(&plan, &detections, &items, &|_| {
            Some(FeatureSupport::Unknown)
        });
        let badlion = unknown
            .iter()
            .find(|j| j.instance.id == "badlion-189")
            .unwrap();
        assert!(badlion.features.is_some() && !badlion.features_confirmed);
        assert!(job("badlion-189").parts.contains(Part::Mods));
        assert_eq!(job("hoplite").features, Some(BundleSelection::Defaults));
        assert!(job("atm9").features.is_none());
        assert!(job("survival").features.is_none());
        assert!(
            job("fabulously-optimized")
                .parts
                .contains(Part::Screenshots)
        );

        // New instances first, then main versions oldest-played first
        let first_main = jobs.iter().position(|j| j.into.is_some()).unwrap();
        assert!(jobs[first_main..].iter().all(|j| j.into.is_some()));
        assert_eq!(jobs.last().unwrap().instance.id, "lunar-262");

        assert_eq!(
            left_out_by_source(&plan),
            vec![(lid.clone(), vec![Part::Screenshots])]
        );

        // Starting fresh imports nothing, whatever was looked at before
        plan.choose_first(None);
        assert!(planned_imports(&plan, &detections, &items, &|_| None).is_empty());
    }

    #[test]
    fn one_instance_per_client_hands_over_its_hud() {
        let mut l = lunar();
        for instance in &mut l.instances {
            instance.layout.settings_dir = Some(PathBuf::from("lunar/settings/game"));
        }
        let detections = vec![l.clone()];
        let mut plan = ImportPlan::default();
        let id = plan.open_source(&l, &items(), NOW);
        plan.choose_first(Some(id.clone()));
        plan.source_mut(&id).unwrap().done = true;

        let items = items();
        let jobs = planned_imports(&plan, &detections, &items, &|_| None);
        let handing: Vec<&str> = jobs
            .iter()
            .filter(|j| j.parts.contains(Part::ClientSettings))
            .map(|j| j.instance.id.as_str())
            .collect();
        assert_eq!(handing, ["lunar-262"], "the most recently played, last");

        let mut dedicated = items.clone();
        dedicated[0].cluster.kind = oneclient_db::models::ClusterKind::Modded;
        let jobs = planned_imports(&plan, &detections, &dedicated, &|_| None);
        let targets: Vec<_> = jobs
            .iter()
            .filter(|job| job.parts.contains(Part::ClientSettings))
            .map(|job| job.instance.id.as_str())
            .collect();
        assert_eq!(targets, ["lunar-189", "lunar-262"]);
    }

    #[test]
    fn nothing_found_left_on_copies_nothing() {
        let l = lunar();
        let mut plan = ImportPlan::default();
        let id = plan.open_source(&l, &items(), NOW);
        plan.choose_first(Some(id.clone()));
        // Only Lunar's own versions, all into OneClient's
        plan.set_selected(&id, &key_of(&l, "hoplite"), false);
        let source = plan.source_mut(&id).unwrap();
        let mut found = PartSet::none();
        for p in [Part::Worlds, Part::Servers, Part::Mods, Part::Screenshots] {
            found.insert(p);
        }
        source.found = Some(found);
        source.parts = PartSet::none();
        source.parts.insert(Part::Mods);
        source.done = true;
        assert!(plan.source(&id).unwrap().copies_nothing());
        let detections = vec![l.clone()];
        let items = items();
        assert!(planned_imports(&plan, &detections, &items, &|_| None).is_empty());
        assert!(left_out_by_source(&plan).is_empty());

        // Beside them, an instance that comes without files brings none
        let mut beside = plan.clone();
        beside.set_selected(&id, &key_of(&l, "hoplite"), true);
        let source = beside.source_mut(&id).unwrap();
        source.found = Some(found);
        source.parts = PartSet::none();
        source.parts.insert(Part::Replays);
        let jobs = planned_imports(&beside, &detections, &items, &|_| None);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].parts, PartSet::none());
        assert!(
            !beside.any_client_picked(&detections),
            "only the pack comes, and it is no client profile"
        );

        // Packs weren't listed, so turning off all that was leaves them too
        let mut off = beside.clone();
        off.source_mut(&id).unwrap().parts.insert(Part::Shaders);
        let jobs = planned_imports(&off, &detections, &items, &|_| None);
        assert_eq!(jobs[0].parts, PartSet::none());

        // Sent to a place of its own after its list was made for one of
        // OneClient's versions, it still brings what that list had no room for
        let source = beside.source_mut(&id).unwrap();
        source.parts = PartSet::all();
        source.parts.remove(Part::Screenshots);
        let jobs = planned_imports(&beside, &detections, &items, &|_| None);
        let own = jobs.iter().find(|job| job.into.is_none()).unwrap();
        assert!(own.parts.contains(Part::ModSettings));
        assert!(!own.parts.contains(Part::Screenshots));

        // One part back on and it is an import again; what was never found
        // is never said to be left behind
        plan.source_mut(&id).unwrap().parts.insert(Part::Worlds);
        assert!(!plan.source(&id).unwrap().copies_nothing());
        assert_eq!(
            planned_imports(&plan, &detections, &items, &|_| None).len(),
            3
        );

        // Only mods found, for an instance beside them: the main versions
        // still hand their HUD over
        let mut mixed = plan.clone();
        mixed.set_selected(&id, &key_of(&l, "hoplite"), true);
        let source = mixed.source_mut(&id).unwrap();
        let mut mods = PartSet::none();
        mods.insert(Part::Mods);
        source.found = Some(mods);
        source.parts = PartSet::all();
        let mut with_hud = l.clone();
        for instance in &mut with_hud.instances {
            instance.layout.settings_dir = Some(PathBuf::from("lunar/settings/game"));
        }
        mixed.source_mut(&id).unwrap().huds = with_hud.instances.iter().map(import_key).collect();
        let detections = vec![with_hud];
        let jobs = planned_imports(&mixed, &detections, &items, &|_| None);
        assert_eq!(jobs.iter().filter(|job| job.into.is_some()).count(), 3);
        assert_eq!(
            left_out_by_source(&plan),
            vec![(id.clone(), vec![Part::Servers, Part::Screenshots])]
        );
    }

    #[test]
    fn an_edit_left_with_back_still_brings_what_it_added() {
        let p = prism();
        let mut plan = ImportPlan::default();
        let id = plan.open_source(&p, &items(), NOW);
        plan.choose_first(Some(id.clone()));
        plan.set_selected(&id, &key_of(&p, "atm9"), false);
        let source = plan.source_mut(&id).unwrap();
        source.found = Some([Part::Settings].into_iter().collect());
        source.parts.remove(Part::Settings);
        source.done = true;

        plan.go(Screen::new(Stage::Another, Some(id.clone())));
        plan.reopen(&id);
        plan.set_selected(&id, &key_of(&p, "atm9"), true);
        assert!(plan.back());

        let (detections, items) = (vec![p], items());
        let jobs = planned_imports(&plan, &detections, &items, &|_| None);
        let added = jobs.iter().find(|j| j.instance.id == "atm9").unwrap();
        assert!(added.parts.contains(Part::Worlds));
        assert!(!added.parts.contains(Part::Settings));
    }

    #[test]
    fn leaving_a_launcher_out_forgets_it_and_keeps_the_screen() {
        let source = |id: &str, launcher| SourcePlan {
            id: id.to_string(),
            launcher,
            picks: HashMap::new(),
            parts: PartSet::default(),
            left_files: HashSet::new(),
            skip_mods: HashSet::new(),
            terrain_touched: false,
            done: true,
            sizes: None,
            huds: HashSet::new(),
            found: None,
        };
        let lunar = source("lunar|C:/l", ExternalLauncher::Lunar);
        let prism = source("prism|C:/p", ExternalLauncher::Prism);
        let mut plan = ImportPlan {
            first: Some(lunar.id.clone()),
            sources: vec![lunar.clone(), prism.clone()],
            ..ImportPlan::default()
        };
        plan.go(Screen::new(Stage::Instances, Some(lunar.id.clone())));
        plan.go(Screen::new(Stage::Another, Some(lunar.id.clone())));
        plan.go(Screen::new(Stage::Instances, Some(prism.id.clone())));
        plan.go(Screen::new(Stage::Another, Some(prism.id.clone())));

        // The first one out: the next still coming takes its place, and
        // Back no longer walks into its screens
        plan.remove_source(&lunar.id);
        assert_eq!(plan.first.as_deref(), Some(prism.id.as_str()));
        assert!(plan.source(&lunar.id).is_none());
        assert_eq!(plan.screen().stage, Stage::Another);
        assert!(
            plan.history
                .iter()
                .all(|s| s.source.as_deref() != Some(lunar.id.as_str()))
        );

        // The last one out: the step starts over
        plan.remove_source(&prism.id);
        assert_eq!(plan, ImportPlan::default());
    }
}
