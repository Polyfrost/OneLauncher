//! Bring instances over from the launchers and clients already on this PC
//!
//! One step of onboarding, made of short screens that each ask one thing:
//! 1. where the player is coming from (or "Find your launcher"),
//! 2. for that source, which instances come along. A client's own versions
//!    (Lunar 1.8.9) are already set to become OneClient's own; anything can
//!    be switched between a new instance and a main version on its card,
//! 3. what comes along with them, from worlds to replays, as found,
//! 4. whether there is another launcher to bring over, which loops back
//!    to 2 for it.
//!
//! Back always undoes exactly one screen. Nothing is copied until setup
//! finishes; the summary turns the plan into imports

mod another;
mod bring;
mod card;
mod frame;
mod instances;
mod known_issues;
mod other_files;
pub(crate) mod plan;
mod poster;
mod source;
pub(crate) mod sources;

use std::collections::{HashMap, HashSet};

use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::clusters::features::FeatureSupport;
use oneclient_core::{ExternalDetection, ExternalInstance, ImportBadModCheck, ImportSurvey, Part};

use crate::components::IconType;
use crate::hooks::{
    ClusterBundles, external_launchers, feature_support, import_survey, onboarding_bundles_items,
    use_external_launchers, use_import_feature_support, use_import_survey, use_launcher,
    use_onboarding_bundles, use_onboarding_selection,
};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::view::onboarding::{
    StageSlide, onboarding_dense, use_onboarding_flow, use_step_direction,
};

use frame::{BodyFit, crumbs, note_line, stage_frame};
pub(crate) use frame::{FadedScroll, SCROLL_GUTTER, STAGE_MAX_WIDTH, import_nav, side_padding};
use freya::prelude::ScrollController;
use plan::{ImportKey, ImportPlan, SourcePlan, Stage};
use source::{Starter, more_page, source_grid};
use sources::{import_key, install_name, source_id};

pub(crate) use bring::part_label;
pub(crate) use plan::{PlannedImport, left_out_by_source, planned_imports};
pub(crate) use sources::{import_sources, onboarding_sources};

/// Everything the screens draw from, gathered once per render
#[derive(Clone)]
pub(crate) struct ImportCtx {
    pub(crate) sources: Vec<ExternalDetection>,
    pub(crate) items: std::sync::Arc<[ClusterBundles]>,
    pub(crate) plan: State<ImportPlan>,
    pub(crate) direction: State<Option<f32>>,
    pub(crate) menu: State<Option<ImportKey>>,
    pub(crate) toast: State<Option<Toast>>,
    pub(crate) search: State<String>,
    pub(crate) show_unsupported: State<bool>,
    /// Prism groups folded away by name
    pub(crate) collapsed: State<Vec<String>>,
    /// "Choose what comes along" opened on the current source
    pub(crate) folder_error: State<Option<String>>,
    pub(crate) extra: State<Vec<ExternalDetection>>,
    /// The instance grid's scroll, so "2 modpacks selected" can show them
    pub(crate) scroll: ScrollController,
    /// Where the grid's content and its modpacks group start, in the
    /// window, as last laid out. Only ever read when pressed, so laying out
    /// never re-renders the screen
    pub(crate) anchors: State<(f32, Option<f32>)>,
    pub(crate) support: HashMap<ImportKey, FeatureSupport>,
    /// What the current source's picks hold, counted
    pub(crate) counts: Option<ImportSurvey>,
    /// The same, measured
    pub(crate) sizes: Option<ImportSurvey>,
    /// Known issues in the mods that would come along; `None` while checking
    pub(crate) known_issues: Option<ImportBadModCheck>,
    /// "These mods are known to cause issues" is showing
    pub(crate) asking: State<bool>,
    pub(crate) names: std::sync::Arc<[(ImportKey, String)]>,
    /// OneClient's versions and the scan are in
    pub(crate) ready: bool,
}

impl ImportCtx {
    pub(crate) fn name_of(&self, key: &str) -> Option<String> {
        self.names
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, name)| name.clone())
    }

    pub(crate) fn starter(&self) -> Starter {
        Starter {
            plan: self.plan,
            direction: self.direction,
            items: self.items.clone(),
            ready: self.ready,
            folder_error: self.folder_error,
            search: self.search,
            menu: self.menu,
            show_unsupported: self.show_unsupported,
        }
    }

    pub(crate) fn detection(&self, id: &str) -> Option<&ExternalDetection> {
        self.sources.iter().find(|d| source_id(d) == id)
    }

    /// What copying the parts left on takes, once measured
    pub(crate) fn bytes_to_copy(&self, source: &SourcePlan) -> Option<u64> {
        Some(bring::copy_bytes(self.sizes.as_ref()?, source))
    }
}

/// The picked instances of a source, for measuring: all of them, and those
/// that come over as instances of their own (the only ones mods, mod
/// settings and other files are copied from)
fn picked_instances(
    plan: &ImportPlan,
    detection: Option<&ExternalDetection>,
) -> (Vec<ExternalInstance>, Vec<ExternalInstance>) {
    let Some(detection) = detection else {
        return (Vec::new(), Vec::new());
    };
    let Some(source) = plan.source(&source_id(detection)) else {
        return (Vec::new(), Vec::new());
    };
    let picked = |own_only: bool| -> Vec<ExternalInstance> {
        detection
            .instances
            .iter()
            .filter(|i| {
                source
                    .picks
                    .get(&import_key(i))
                    .is_some_and(|p| p.selected && (!own_only || p.main.is_none()))
            })
            .cloned()
            .collect()
    };
    (picked(false), picked(true))
}

/// Where the step goes when it is left
#[derive(Clone)]
pub(crate) struct Leave {
    pub(crate) back: EventHandler<()>,
    /// With whether a client's own features were picked
    pub(crate) forward: EventHandler<bool>,
}

#[derive(PartialEq)]
pub struct OnboardingImport;

impl Component for OnboardingImport {
    fn render(&self) -> impl IntoElement {
        let query = use_external_launchers();
        let bundles_query = use_onboarding_bundles();
        let selection = use_onboarding_selection();
        let flow = use_onboarding_flow();
        let entry_direction = use_step_direction();
        let plan = selection.import_plan;
        let extra = selection.import_extra;
        let mut importing_client = selection.importing_client;
        // Re-renders when the bundle catalog syncs, so the feature check
        // below runs again against the new catalog, as Settings' does
        let _launcher = use_launcher();
        let revision = crate::launcher::state().map_or(0, |state| state.bundles.catalog_revision());

        let found = external_launchers(&query);
        let scanned = found.is_some();
        let sources = onboarding_sources(found, &extra.read());
        let items = onboarding_bundles_items(&bundles_query).unwrap_or_default();

        let screen = plan.read().screen();
        let current = screen
            .source
            .as_ref()
            .and_then(|id| sources.iter().find(|d| source_id(d) == *id))
            .cloned();
        let (picked, own) = picked_instances(&plan.read(), current.as_ref());
        let measuring = matches!(screen.stage, Stage::Instances | Stage::Bring);
        let when = |list: &Vec<ExternalInstance>| {
            if measuring { list.clone() } else { Vec::new() }
        };
        // Mods, mod settings and other files only ever come from the
        // instances that stay instances, so they are measured on those alone
        let counts_query = use_import_survey(when(&picked), false);
        let sizes_query = use_import_survey(when(&picked), true);
        let own_counts_query = use_import_survey(when(&own), false);
        let own_sizes_query = use_import_survey(when(&own), true);
        let eligible = |all: Option<ImportSurvey>, own_survey: Option<ImportSurvey>| {
            let all = all?;
            if own.is_empty() {
                return Some(bring::eligible_survey(&all, None));
            }
            Some(bring::eligible_survey(&all, Some(&own_survey?)))
        };
        let counts = eligible(
            import_survey(&counts_query),
            import_survey(&own_counts_query),
        );
        let sizes = eligible(import_survey(&sizes_query), import_survey(&own_sizes_query));
        let all_instances: Vec<ExternalInstance> = current
            .as_ref()
            .map(|d| d.instances.clone())
            .unwrap_or_default();
        let support_query = use_import_feature_support(&all_instances, revision);
        let support: HashMap<ImportKey, FeatureSupport> = all_instances
            .iter()
            .filter_map(|i| feature_support(&support_query, i).map(|s| (import_key(i), s)))
            .collect();

        let known_issues = known_issues::use_known_issues(if screen.stage == Stage::Bring {
            own.clone()
        } else {
            Vec::new()
        });

        let ui = use_import_ui();
        let ctx = ImportCtx {
            names: sources
                .iter()
                .flat_map(|d| &d.instances)
                .map(|i| (import_key(i), i.name.clone()))
                .collect(),
            sources,
            ready: scanned && !items.is_empty(),
            items: items.into(),
            plan,
            direction: ui.direction,
            menu: ui.menu,
            toast: ui.toast,
            search: ui.search,
            show_unsupported: ui.show_unsupported,
            collapsed: ui.collapsed,
            folder_error: ui.folder_error,
            extra,
            scroll: ui.scroll,
            anchors: ui.anchors,
            support,
            counts,
            sizes: sizes.clone(),
            known_issues,
            asking: ui.asking,
        };

        // Distant terrain over a gigabyte starts left out (it fills in
        // again) unless the player decided about it on its own tile
        let far = sizes
            .as_ref()
            .and_then(|s| s.get(Part::FarTerrain))
            .and_then(|f| f.bytes);
        let current_id = screen.source.clone();
        use_side_effect_with_deps(&(current_id, far), move |(id, far)| {
            let Some(id) = id.clone() else {
                return;
            };
            if far.is_none() {
                return;
            }
            let mut plan = plan;
            let mut plan = plan.write();
            if let Some(source) = plan.source_mut(&id) {
                source.settle_terrain(*far);
            }
        });

        // A moved version is said for a few seconds, with a way back
        let shown_toast = ui.toast.read().clone();
        let mut toast = ui.toast;
        use_side_effect_with_deps(&shown_toast, move |shown| {
            if let Some(shown) = shown.clone() {
                spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                    if toast.peek().as_ref() == Some(&shown) {
                        toast.set(None);
                    }
                });
            }
        });

        let leave_back_route = if flow.migration {
            Route::OnboardingMigration {}
        } else {
            Route::OnboardingAccount {}
        };
        let leave = Leave {
            back: EventHandler::new(move |()| {
                let _ = RouterContext::get().replace(leave_back_route.clone());
            }),
            forward: EventHandler::new(move |client: bool| {
                // Coming from a client, OneClient's client-style bundle is
                // the closest match to what the player had
                importing_client.set(client);
                let _ = RouterContext::get().replace(Route::OnboardingBundlePicker {});
            }),
        };

        import_screen(&ctx, entry_direction, scanned, leave)
    }
}

/// A short note under the grid after a card's choice moved another card,
/// with what Undo takes back
#[derive(Clone, PartialEq)]
pub(crate) struct Toast {
    pub(crate) text: String,
    pub(crate) undo: plan::MainUndo,
}

/// The screen-local state that is not part of the plan
#[derive(Clone, Copy)]
pub(crate) struct ImportUi {
    pub(crate) direction: State<Option<f32>>,
    pub(crate) menu: State<Option<ImportKey>>,
    pub(crate) toast: State<Option<Toast>>,
    pub(crate) search: State<String>,
    pub(crate) show_unsupported: State<bool>,
    pub(crate) collapsed: State<Vec<String>>,
    pub(crate) folder_error: State<Option<String>>,
    pub(crate) scroll: ScrollController,
    pub(crate) anchors: State<(f32, Option<f32>)>,
    pub(crate) asking: State<bool>,
}

pub(crate) fn use_import_ui() -> ImportUi {
    ImportUi {
        // Screens slide like steps do: forward from the right, back from
        // the left; the first one the way the step itself came in
        direction: use_state(|| None),
        menu: use_state(|| None),
        toast: use_state(|| None),
        search: use_state(String::new),
        show_unsupported: use_state(|| false),
        collapsed: use_state(Vec::new),
        folder_error: use_state(|| None),
        scroll: freya::prelude::use_scroll_controller(Default::default),
        anchors: use_state(|| (0., None)),
        asking: use_state(|| false),
    }
}

/// The whole step for one screen: crumbs, heading, body, note, Back/Next
pub(crate) fn import_screen(
    ctx: &ImportCtx,
    entry_direction: f32,
    scanned: bool,
    leave: Leave,
) -> Element {
    let plan = ctx.plan;
    let screen = plan.read().screen();
    let current = screen
        .source
        .as_deref()
        .and_then(|id| ctx.detection(id))
        .cloned();
    let source_plan = screen
        .source
        .as_deref()
        .and_then(|id| plan.read().source(id).cloned());
    // Where the first page's Next goes: the source picked before, or the
    // one played last until the player answers
    let highlighted = source::highlighted(&ctx.sources, &plan.read());

    // Small windows keep their height for the page: the breadcrumb goes,
    // compact, into the Back/Next row instead of above the title
    let compact_crumbs = onboarding_dense();
    let crumbs_el: Option<Element> = match (screen.stage, &current, &source_plan) {
        (Stage::Instances | Stage::Bring | Stage::Another, Some(detection), Some(_)) => {
            Some(crumbs(
                detection.launcher,
                install_name(detection, &ctx.sources),
                &screen,
                plan.read().opener(screen.visit).cloned(),
                ctx.plan,
                ctx.direction,
                compact_crumbs,
            ))
        }
        _ => None,
    };
    let (top_crumbs, nav_crumbs) = if compact_crumbs {
        (None, crumbs_el)
    } else {
        (crumbs_el, None)
    };

    let reassure = || {
        note_line(
            IconType::InfoCircle,
            t("oneclient.onboarding.import.reassure").to_string(),
            None,
        )
    };

    let (title, subtitle, body, note, fit): (String, String, Element, Option<Element>, BodyFit) =
        match (screen.stage, &current, &source_plan) {
            (Stage::Instances, Some(detection), Some(source)) => {
                let name = detection.launcher.display_name();
                // Only when a pick really goes into one of OneClient's versions
                let into = source.selected().any(|(_, pick)| pick.main.is_some());
                (
                    tf("oneclient.onboarding.import.instances.title", &[&name]),
                    if into {
                        t("oneclient.onboarding.import.instances.subtitle.client").to_string()
                    } else {
                        t("oneclient.onboarding.import.instances.subtitle.launcher").to_string()
                    },
                    instances::instances_body(ctx, detection, source),
                    Some(instances::instances_note(ctx, source)),
                    BodyFit::Fill,
                )
            }
            (Stage::Bring, Some(detection), Some(source)) => {
                let n = source.selected_count();
                (
                    tf(
                        "oneclient.onboarding.import.bring.title",
                        &[&detection.launcher.display_name()],
                    ),
                    if n == 1 {
                        t("oneclient.onboarding.import.bring.subtitle.one").to_string()
                    } else {
                        tf("oneclient.onboarding.import.bring.subtitle.other", &[&n])
                    },
                    bring::bring_body(ctx, source),
                    Some(note_line(
                        IconType::InfoCircle,
                        bring::bring_note(source),
                        None,
                    )),
                    BodyFit::Fill,
                )
            }
            (Stage::Another, _, _) => {
                let left = another::remaining(ctx).len();
                (
                    t("oneclient.onboarding.import.another.title").to_string(),
                    if left == 0 {
                        t("oneclient.onboarding.import.another.subtitle.all").to_string()
                    } else {
                        t("oneclient.onboarding.import.another.subtitle").to_string()
                    },
                    another::another_body(ctx),
                    None,
                    BodyFit::Scroll,
                )
            }
            (Stage::More, _, _) => (
                t("oneclient.onboarding.import.more.title").to_string(),
                t("oneclient.onboarding.import.more.subtitle").to_string(),
                more_page(&ctx.sources, ctx.plan, ctx.extra, ctx.starter()),
                Some(reassure()),
                BodyFit::Fill,
            ),
            _ => (
                t("oneclient.onboarding.import.source.title").to_string(),
                if scanned && ctx.sources.is_empty() {
                    t("oneclient.onboarding.import.source.subtitle.none").to_string()
                } else {
                    t("oneclient.onboarding.import.source.subtitle").to_string()
                },
                source_grid(
                    &ctx.sources,
                    ctx.plan,
                    ctx.starter(),
                    highlighted.clone(),
                    scanned,
                    leave.forward.clone(),
                ),
                Some(reassure()),
                BodyFit::Scroll,
            ),
        };

    let launcher_name = current
        .as_ref()
        .map(|d| d.launcher.display_name().to_string())
        .unwrap_or_default();
    let skip = || {
        tf(
            "oneclient.onboarding.import.instances.skip",
            &[&launcher_name],
        )
    };
    let next: Option<(bool, String)> = match screen.stage {
        // Its cards are the way onward
        Stage::More => None,
        // Says exactly which install Next opens, its folder too when the
        // launcher has two
        Stage::Source => Some((
            highlighted.is_none() && scanned || ctx.ready,
            match highlighted.as_deref().and_then(|id| ctx.detection(id)) {
                Some(detection) => tf(
                    "oneclient.onboarding.import.source.continue_with",
                    &[&install_name(detection, &ctx.sources)],
                ),
                None => t("oneclient.onboarding.import.source.skip").to_string(),
            },
        )),
        Stage::Instances
            if source_plan
                .as_ref()
                .is_some_and(|s| s.selected_count() == 0) =>
        {
            Some((true, skip()))
        }
        // Going on decides what was found and whether the largest map
        // files come, so it waits for the count (and that one size)
        Stage::Bring
            if source_plan
                .as_ref()
                .is_some_and(|s| !bring::settled(ctx, s)) =>
        {
            Some((false, t("oneclient.common.next").to_string()))
        }
        Stage::Bring
            if source_plan
                .as_ref()
                .is_some_and(|s| bring::copies_nothing_now(ctx, s)) =>
        {
            Some((true, skip()))
        }
        Stage::Another => Some((
            true,
            t("oneclient.onboarding.import.another.continue").to_string(),
        )),
        _ => Some((true, t("oneclient.common.next").to_string())),
    };

    let mut direction = ctx.direction;
    let mut menu = ctx.menu;
    let mut search = ctx.search;
    let mut toast = ctx.toast;
    let back = leave.back.clone();
    let on_back = move || {
        direction.set(Some(-1.));
        menu.set(None);
        toast.set(None);
        let mut plan = plan;
        if !plan.write().back() {
            back.call(());
        }
    };
    let next_ctx = ctx.clone();
    let forward = leave.forward.clone();
    let on_next = move || {
        let ctx = &next_ctx;
        let mut plan = plan;
        menu.set(None);
        toast.set(None);
        search.set(String::new());
        let screen = plan.peek().screen();
        match screen.stage {
            Stage::Source | Stage::More => {
                let first = source::highlighted(&ctx.sources, &plan.peek());
                match first.as_deref().and_then(|id| ctx.detection(id)) {
                    // Starting fresh: nothing to bring
                    None => {
                        plan.write().start_fresh();
                        forward.call(false);
                    }
                    Some(detection) => ctx.starter().start(detection, screen.stage),
                }
            }
            Stage::Instances => {
                direction.set(Some(1.));
                let id = screen.source.clone();
                let mut plan = plan.write();
                let none = id
                    .as_deref()
                    .and_then(|id| plan.source(id))
                    .is_some_and(|s| s.selected_count() == 0);
                if none {
                    if let Some(source) = id.as_deref().and_then(|id| plan.source_mut(id)) {
                        source.done = true;
                    }
                    plan.go(screen.then(Stage::Another));
                } else {
                    plan.go(screen.then(Stage::Bring));
                }
            }
            Stage::Bring => {
                let ask = screen
                    .source
                    .as_deref()
                    .and_then(|id| plan.peek().source(id).cloned())
                    .is_some_and(|source| known_issues::must_ask(ctx, &source));
                if ask {
                    let mut asking = ctx.asking;
                    asking.set(true);
                } else {
                    finish_bring(ctx, HashSet::new());
                }
            }
            Stage::Another => {
                let client = plan.peek().any_client_picked(&ctx.sources);
                forward.call(client);
            }
        }
    };

    let popup = (screen.stage == Stage::Bring && *ctx.asking.read()).then(|| {
        let mut asking = ctx.asking;
        let ctx = ctx.clone();
        known_issues::KnownIssues {
            check: ctx.known_issues.clone(),
            on_continue: EventHandler::new(move |skip| finish_bring(&ctx, skip)),
            on_close: EventHandler::new(move |()| asking.set(false)),
        }
    });

    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::fill())
        .content(Content::Flex)
        .child(
            rect()
                .key(screen.key())
                .vertical()
                .width(Size::fill())
                .height(Size::flex(1.0))
                .content(Content::Flex)
                .child(StageSlide {
                    direction: ctx.direction.read().unwrap_or(entry_direction),
                    content: stage_frame(
                        screen.key(),
                        top_crumbs,
                        &title,
                        &subtitle,
                        body,
                        note,
                        fit,
                    ),
                }),
        )
        .child(import_nav(nav_crumbs, next, on_back, on_next))
        .maybe_child(popup)
        .into_element()
}

/// Goes on from what comes along, leaving the mods with the hashes in `skip`
/// behind
fn finish_bring(ctx: &ImportCtx, skip: HashSet<String>) {
    let (mut plan, mut direction, mut asking) = (ctx.plan, ctx.direction, ctx.asking);
    asking.set(false);
    let screen = plan.peek().screen();
    if screen.stage != Stage::Bring {
        return;
    }
    direction.set(Some(1.));
    let id = screen.source.clone();
    let far = ctx
        .sizes
        .as_ref()
        .and_then(|s| s.get(Part::FarTerrain))
        .and_then(|f| f.bytes);
    let mut plan = plan.write();
    if let Some(source) = id.as_deref().and_then(|id| plan.source_mut(id)) {
        source.skip_mods = skip;
        // The plan that is saved has the same terrain default the tile and
        // the total showed
        source.settle_terrain(far);
        source.done = true;
        source.sizes = ctx.sizes.clone();
        // What was offered, so later screens only speak of what was really
        // found
        source.found = ctx
            .counts
            .as_ref()
            .map(|survey| bring::carried_parts(survey, source).into_iter().collect());
    }
    if let Some(id) = id.as_deref() {
        plan.settle_claims(id);
    }
    plan.go(screen.then(Stage::Another));
}
