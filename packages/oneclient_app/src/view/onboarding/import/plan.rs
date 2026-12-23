//! What the player has decided on the import screens, kept apart from how
//! they are drawn so every rule here can be tested on its own: which
//! instances come along from each source, which of them become one of
//! OneClient's own versions, which get OneClient's features, what comes
//! along with them, and the screens walked so far (for Back)

use std::collections::{HashMap, HashSet};

use oneclient_core::clusters::features::{BundleSelection, FeatureSupport};
use oneclient_core::{
    ExternalDetection, ExternalInstance, ExternalLauncher, Part, PartSet, SourceKind,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InstancePick {
    pub(crate) selected: bool,
    /// Goes into this OneClient version instead of becoming an instance
    pub(crate) main: Option<i64>,
    /// OneClient's features on top, for an instance of its own
    pub(crate) features: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SourcePlan {
    pub(crate) id: SourceId,
    pub(crate) launcher: ExternalLauncher,
    /// Every instance of the source, picked or not, by import key
    pub(crate) picks: HashMap<ImportKey, InstancePick>,
    /// What comes along with every picked instance of this source
    pub(crate) parts: PartSet,
    /// Set once the player decides about distant terrain, on its own tile or
    /// with "Everything we found": only then does its size stop setting the
    /// default. Other tiles never count
    pub(crate) terrain_touched: bool,
    /// Walked to the end (or skipped with nothing picked)
    pub(crate) done: bool,
    /// The page it was picked on
    pub(crate) picked_on: Stage,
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

    /// The parts offered for this source that the player turned off
    pub(crate) fn left_out(&self) -> Vec<Part> {
        let found = self.found.unwrap_or_else(PartSet::all);
        Part::ALL
            .into_iter()
            .filter(|p| found.contains(*p) && !self.parts.contains(*p))
            .collect()
    }

    /// Distant terrain over a gigabyte starts left out (it fills in again),
    /// until the player decides about it themselves
    pub(crate) fn settle_terrain(&mut self, bytes: Option<u64>) {
        if !self.terrain_touched && bytes.is_some_and(|b| b > LARGE_TERRAIN_BYTES) {
            self.parts.remove(Part::FarTerrain);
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
    /// "Start fresh" was the answer, rather than no answer yet
    pub(crate) fresh: bool,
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
        self.history.pop();
        true
    }

    /// Back to exactly `screen`, when it is still behind the current one;
    /// nothing happens otherwise
    pub(crate) fn back_to_screen(&mut self, screen: &Screen) -> bool {
        let behind = self.history.len().saturating_sub(1);
        match self.history[..behind].iter().rposition(|s| s == screen) {
            Some(at) => {
                self.history.truncate(at + 1);
                true
            }
            None => false,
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

    /// OneClient versions already taken by a picked instance, apart from
    /// `except`
    pub(crate) fn claims(&self, except: Option<&str>) -> HashMap<i64, ImportKey> {
        let mut claims = HashMap::new();
        for source in &self.sources {
            for (key, pick) in source.selected() {
                if Some(key.as_str()) == except {
                    continue;
                }
                if let Some(main) = pick.main {
                    claims.insert(main, key.clone());
                }
            }
        }
        claims
    }

    /// Starts a source's plan with its defaults unless it has one already
    pub(crate) fn open_source(
        &mut self,
        detection: &ExternalDetection,
        items: &[ClusterBundles],
        picked_on: Stage,
        now: i64,
    ) -> SourceId {
        let id = source_id(detection);
        if self.source(&id).is_none() {
            let claimed: HashSet<i64> = self.claims(None).into_keys().collect();
            let plan = default_source_plan(detection, items, &claimed, picked_on, now);
            self.sources.push(plan);
        }
        id
    }

    /// The first page's answer. Sources the player only looked into and
    /// never finished are forgotten; finished ones stay
    pub(crate) fn choose_first(&mut self, first: Option<SourceId>) {
        self.sources
            .retain(|s| s.done || Some(&s.id) == first.as_ref());
        self.fresh = first.is_none();
        self.first = first;
    }

    /// "Start fresh": nothing comes along, and the first page remembers it
    pub(crate) fn start_fresh(&mut self) {
        self.choose_first(None);
    }

    /// Ticks or unticks an instance; a ticked one that would take a version
    /// someone else has becomes an instance of its own instead
    pub(crate) fn set_selected(&mut self, source: &str, key: &str, on: bool) {
        let taken = self.claims(Some(key));
        let Some(pick) = self.source_mut(source).and_then(|s| s.picks.get_mut(key)) else {
            return;
        };
        pick.selected = on;
        if on && pick.main.is_some_and(|main| taken.contains_key(&main)) {
            pick.main = None;
        }
    }

    /// Ticks or unticks every instance in `keys`
    pub(crate) fn set_all(&mut self, source: &str, keys: &[ImportKey], on: bool) {
        for key in keys {
            self.set_selected(source, key, on);
        }
    }

    /// Where an instance goes. Taking a version moves it away from whoever
    /// had it, who becomes an instance of their own; returns that one's key
    pub(crate) fn set_main(
        &mut self,
        source: &str,
        key: &str,
        main: Option<i64>,
    ) -> Option<ImportKey> {
        let displaced = main.and_then(|main| self.claims(Some(key)).remove(&main));
        if let Some(other) = &displaced {
            for plan in &mut self.sources {
                if let Some(pick) = plan.picks.get_mut(other) {
                    pick.main = None;
                }
            }
        }
        if let Some(pick) = self.source_mut(source).and_then(|s| s.picks.get_mut(key)) {
            pick.main = main;
            pick.selected = true;
        }
        displaced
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
                find_instance(detections, &source.id, key).is_some_and(|instance| {
                    instance.launcher.kind() == SourceKind::Client
                        && instance.hints.client_profile
                        && (pick.main.is_some() || pick.features)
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

/// What the screens start with for a source, the way someone coming from
/// it would most likely want it
pub(crate) fn default_source_plan(
    detection: &ExternalDetection,
    items: &[ClusterBundles],
    claimed: &HashSet<i64>,
    picked_on: Stage,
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

    // One main per OneClient version: the most recently played candidate
    // that no earlier source already took it with. Only a client's own
    // versions do this by themselves: a launcher's instances, vanilla ones
    // too, come over as instances of their own unless the player says
    // otherwise on the card, whatever order the sources are added in
    let mut winners: HashMap<i64, &ExternalInstance> = HashMap::new();
    for instance in &detection.instances {
        if !client || !instance.hints.client_profile || !played_within(instance, RECENT_SECS, now) {
            continue;
        }
        let Some(target) = main_target(instance, items) else {
            continue;
        };
        let id = target.cluster.id;
        if claimed.contains(&id) {
            continue;
        }
        let newer = winners.get(&id).is_none_or(|known| {
            instance.hints.last_played.unwrap_or(0) > known.hints.last_played.unwrap_or(0)
        });
        if newer {
            winners.insert(id, instance);
        }
    }
    let mains: HashMap<ImportKey, i64> = winners
        .iter()
        .map(|(id, instance)| (import_key(instance), *id))
        .collect();
    selected.extend(mains.keys().cloned());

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

    let picks = detection
        .instances
        .iter()
        .map(|instance| {
            let key = import_key(instance);
            let main = mains.get(&key).copied();
            let pick = InstancePick {
                selected: selected.contains(&key) && importable(instance),
                main,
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
        terrain_touched: false,
        done: false,
        picked_on,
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
            let parts = source.parts.for_destination(into.is_some());
            // Into a OneClient version with nothing found to copy is no
            // import at all
            let found = source.found.unwrap_or_else(PartSet::all);
            if into.is_some() && !parts.iter().any(|p| found.contains(p)) {
                continue;
            }
            let support = support(instance);
            let requested = into.is_none() && pick.features && features_possible(support.as_ref());
            planned.push(PlannedImport {
                source: source.id.clone(),
                instance,
                into,
                parts,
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
            settings: None,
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
        let plan = default_source_plan(&d, &items(), &HashSet::new(), Stage::Source, NOW);
        assert_eq!(plan.selected_count(), 1);
        assert!(pick(&plan, &d, "lunar-262").selected);
    }

    #[test]
    fn a_clients_versions_become_oneclients_own_one_per_version() {
        let d = lunar();
        let plan = default_source_plan(&d, &items(), &HashSet::new(), Stage::Source, NOW);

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
    fn a_launchers_recent_instances_come_along_as_their_own() {
        let d = prism();
        let plan = default_source_plan(&d, &items(), &HashSet::new(), Stage::Source, NOW);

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
        assert_eq!(survival.main, None);
        assert!(survival.features);
        assert!(plan.picks.values().all(|p| p.main.is_none() && p.features));

        // Nothing played lately: everything that can come, comes
        let p = ExternalLauncher::Prism;
        let stale = detection(
            p,
            vec![
                instance(p, "a", "1.21.4", false, Some(400)),
                instance(p, "b", "1.20.1", false, None),
            ],
        );
        let plan = default_source_plan(&stale, &items(), &HashSet::new(), Stage::Source, NOW);
        assert_eq!(plan.selected_count(), 2);
    }

    #[test]
    fn a_launchers_defaults_do_not_depend_on_order() {
        let l = lunar();
        let p = prism();
        let prism_first = {
            let mut plan = ImportPlan::default();
            plan.open_source(&p, &items(), Stage::Source, NOW);
            plan.open_source(&l, &items(), Stage::Another, NOW);
            plan
        };
        let lunar_first = {
            let mut plan = ImportPlan::default();
            plan.open_source(&l, &items(), Stage::Source, NOW);
            plan.open_source(&p, &items(), Stage::Another, NOW);
            plan
        };
        let id = source_id(&p);
        assert_eq!(
            prism_first.source(&id).unwrap().picks,
            lunar_first.source(&id).unwrap().picks
        );
        // Lunar gets its version either way
        assert_eq!(
            prism_first.claims(None).get(&2),
            Some(&key_of(&l, "lunar-12111"))
        );
    }

    #[test]
    fn an_earlier_sources_claim_stands() {
        let mut plan = ImportPlan::default();
        let l = lunar();
        let p = prism();
        plan.open_source(&l, &items(), Stage::Source, NOW);
        plan.open_source(&p, &items(), Stage::Another, NOW);

        let prism_plan = plan.source(&source_id(&p)).unwrap();
        let survival = pick(prism_plan, &p, "survival");
        assert!(survival.selected);
        assert_eq!(survival.main, None);

        // Taking it moves the claim and says who lost it
        let displaced = plan.set_main(&source_id(&p), &key_of(&p, "survival"), Some(2));
        assert_eq!(displaced, Some(key_of(&l, "lunar-12111")));
        let lunar_plan = plan.source(&source_id(&l)).unwrap();
        assert_eq!(pick(lunar_plan, &l, "lunar-12111").main, None);
        assert_eq!(plan.claims(None).get(&2), Some(&key_of(&p, "survival")));
    }

    #[test]
    fn ticking_an_instance_whose_version_is_taken_makes_it_its_own() {
        let mut plan = ImportPlan::default();
        let l = lunar();
        let id = plan.open_source(&l, &items(), Stage::Source, NOW);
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
            plan.claims(None).get(&2),
            Some(&key_of(&l, "lunar-12111")),
            "the version keeps its first claim"
        );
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
        let lid = plan.open_source(&l, &items(), Stage::Source, NOW);
        plan.choose_first(Some(lid.clone()));
        plan.begin_visit(&lid);
        walk_to_another(&mut plan);
        let from = plan.screen();
        // Prism, added from Lunar's "Any other launchers?"
        let pid = plan.open_source(&p, &items(), Stage::Another, NOW);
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
        let a = plan.open_source(&l, &items(), Stage::Source, NOW);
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
        let id = plan.open_source(&l, &items(), Stage::Source, NOW);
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

        // Small terrain stays on
        let mut small = default_source_plan(&l, &items(), &HashSet::new(), Stage::Source, NOW);
        small.settle_terrain(Some(LARGE_TERRAIN_BYTES / 2));
        assert!(small.parts.contains(Part::FarTerrain));

        // Decided on its own tile (or the master switch): the size no
        // longer changes it, and Next no longer waits
        let mut kept = default_source_plan(&l, &items(), &HashSet::new(), Stage::Source, NOW);
        kept.terrain_touched = true;
        assert!(!kept.terrain_pending(true, true, false));
        kept.settle_terrain(Some(3 * LARGE_TERRAIN_BYTES));
        assert!(kept.parts.contains(Part::FarTerrain));
    }

    #[test]
    fn changing_the_first_answer_forgets_unfinished_sources_only() {
        let mut plan = ImportPlan::default();
        let l = plan.open_source(&lunar(), &items(), Stage::Source, NOW);
        plan.choose_first(Some(l.clone()));
        let p = plan.open_source(&prism(), &items(), Stage::Source, NOW);
        plan.choose_first(Some(p.clone()));
        assert!(plan.source(&l).is_none());

        plan.source_mut(&p).unwrap().done = true;
        let l = plan.open_source(&lunar(), &items(), Stage::Source, NOW);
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
        let lid = plan.open_source(&l, &items, Stage::Source, NOW);
        plan.choose_first(Some(lid.clone()));
        let pid = plan.open_source(&p, &items, Stage::Another, NOW);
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
        let id = plan.open_source(&l, &items(), Stage::Source, NOW);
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
        let id = plan.open_source(&l, &items(), Stage::Source, NOW);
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

        // One part back on and it is an import again; what was never found
        // is never said to be left behind
        plan.source_mut(&id).unwrap().parts.insert(Part::Worlds);
        assert!(!plan.source(&id).unwrap().copies_nothing());
        assert_eq!(
            planned_imports(&plan, &detections, &items, &|_| None).len(),
            3
        );
        assert_eq!(
            left_out_by_source(&plan),
            vec![(id.clone(), vec![Part::Servers, Part::Screenshots])]
        );
    }

    #[test]
    fn leaving_a_launcher_out_forgets_it_and_keeps_the_screen() {
        let source = |id: &str, launcher| SourcePlan {
            id: id.to_string(),
            launcher,
            picks: HashMap::new(),
            parts: PartSet::default(),
            terrain_touched: false,
            done: true,
            picked_on: Stage::Source,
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
