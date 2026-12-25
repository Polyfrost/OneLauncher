mod account;
mod bundle_picker;
mod import;
mod language;
mod location;
mod migration;
mod parallax_grid;
mod preferences;
mod selection;
mod summary;
mod terms;
#[cfg(test)]
pub(crate) mod test_support;
mod welcome;

pub(crate) use selection::{
    UNCREATED_CLUSTER, bundle_plan, bundle_taken, default_selection, is_default_bundle,
    is_default_file, pkg_key, set_archive_selected,
};

pub use account::OnboardingAccount;
pub use bundle_picker::OnboardingBundlePicker;
pub use import::OnboardingImport;
pub(crate) use import::plan::ImportPlan;
pub(crate) use import::{
    PlannedImport, import_sources, left_out_by_source, onboarding_sources, part_label,
    planned_imports,
};
pub use language::OnboardingLanguage;
pub use location::OnboardingLocation;
pub use migration::OnboardingMigration;
pub(crate) use migration::matching_new_cluster_id;
pub use preferences::OnboardingPreferences;
pub use summary::OnboardingSummary;
pub use terms::OnboardingTerms;
pub use welcome::OnboardingWelcome;

use std::sync::atomic::{AtomicUsize, Ordering};

use freya::animation::*;
use freya::prelude::*;
use freya::router::{RouterContext, use_route};

use crate::Route;
use crate::components::{Button, Icon, IconType};
use crate::hooks::{
    external_launchers, migration_detection, use_external_launchers, use_migration,
    use_onboarding_selection,
};
use crate::i18n::t;
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, entrance_motion_layer};
use oneclient_core::{ExternalLauncher, MigrationSource};

/// Which optional steps this run shows
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OnboardingFlow {
    /// OneClient's own earlier install, or a bare `.minecraft` without the
    /// Minecraft Launcher's profiles
    pub migration: bool,
    /// Profiles from other launchers to bring over
    pub imports: bool,
}

pub(crate) fn use_onboarding_flow() -> OnboardingFlow {
    let migration_query = use_migration();
    let imports_query = use_external_launchers();
    // Unknown until the scan is done; offered before, the copy could be
    // picked and then disappear again
    let minecraft = external_launchers(&imports_query).is_none_or(|found| {
        import_sources(found)
            .iter()
            .any(|source| source.launcher == ExternalLauncher::MinecraftLauncher)
    });
    // The import step lists the Minecraft Launcher's profiles itself, so the
    // plain folder copy is only the fallback
    let migration = migration_detection(&migration_query).is_some_and(|detection| {
        !detection.instances.is_empty()
            && (detection.source != MigrationSource::Vanilla || !minecraft)
    });
    // Manual folder selection is available even when the scan finds nothing.
    OnboardingFlow {
        migration,
        imports: true,
    }
}

pub fn onboarding_total(flow: OnboardingFlow, picks_location: bool) -> usize {
    7 + usize::from(flow.migration) + usize::from(flow.imports) + usize::from(picks_location)
}

pub fn onboarding_step_index(route: &Route, flow: OnboardingFlow, picks_location: bool) -> usize {
    let location = usize::from(picks_location);
    let migration = usize::from(flow.migration);
    let shift = location + migration + usize::from(flow.imports);

    match route {
        Route::OnboardingWelcome {} => 0,
        Route::OnboardingLocation {} => 1,
        Route::OnboardingTerms {} => 1 + location,
        Route::OnboardingLanguage {} => 2 + location,
        Route::OnboardingAccount {} => 3 + location,
        Route::OnboardingMigration {} => 4 + location,
        Route::OnboardingImport {} => 4 + location + migration,
        Route::OnboardingBundlePicker {} => 4 + shift,
        Route::OnboardingPreferences {} => 5 + shift,
        Route::OnboardingSummary {} => 6 + shift,
        _ => 0,
    }
}

static LAST_STEP: AtomicUsize = AtomicUsize::new(0);

const SLIDE_DISTANCE: f32 = 44.;

/// Which way the current step slides in: forward from the right, back from
/// the left. Read once when the step mounts
pub(crate) fn use_step_direction() -> f32 {
    let route = use_route::<Route>();
    let flow = use_onboarding_flow();
    let selection = use_onboarding_selection();
    let step = onboarding_step_index(&route, flow, *selection.picks_location.read());

    use_hook(|| {
        let prev = LAST_STEP.swap(step, Ordering::Relaxed);
        if step >= prev { 1.0_f32 } else { -1.0 }
    })
}

pub(crate) fn onboarding_slide(content: impl IntoElement) -> impl IntoElement {
    let direction = use_step_direction();
    slide_in(direction, content)
}

/// When the current screen came in. A card built long after that (the window
/// was resized, a search was cleared) is simply there instead of arriving
#[derive(Clone, Copy)]
pub(crate) struct ScreenArrival(std::time::Instant);

impl ScreenArrival {
    pub(crate) fn just_now(self) -> bool {
        self.0.elapsed() < std::time::Duration::from_millis(500)
    }
}

/// The same entrance for pages inside a step (the import step's screens);
/// remount it with a new key to play it again
#[derive(PartialEq)]
pub(crate) struct StageSlide {
    pub(crate) direction: f32,
    pub(crate) content: Element,
}

impl Component for StageSlide {
    fn render(&self) -> impl IntoElement {
        let direction = use_hook(|| self.direction);
        use_hook(|| provide_context(ScreenArrival(std::time::Instant::now())));
        slide_in(direction, self.content.clone())
    }
}

fn slide_in(direction: f32, content: impl IntoElement) -> impl IntoElement {
    let reduce_motion = use_onboarding_selection().reduce_motion;

    let anim = use_animation(|conf| {
        conf.on_creation(OnCreation::Run);
        AnimNum::new(0., 1.)
            .time(320)
            .ease(Ease::Out)
            .function(Function::Cubic)
    });

    let anim_finished = *anim.has_run_yet().read() && !*anim.is_running().read();
    let motion = !*reduce_motion.read();

    use_side_effect_with_deps(&anim_finished, move |&finished| {
        if finished {
            Platform::get().current_window().request_redraw();
        }
    });

    let p = if anim_finished {
        1.0
    } else {
        anim.get().value()
    };
    let slide_x = if motion {
        direction * (1. - p) * SLIDE_DISTANCE
    } else {
        0.
    };
    let opacity = if motion && !anim_finished { p } else { 1. };

    rect()
        .width(Size::fill())
        .height(Size::flex(1.0))
        .child(entrance_motion_layer(slide_x, 0., opacity, content))
        .into_element()
}

const COMPACT_PAGE_WIDTH: f32 = 1100.;
const SHORT_PAGE_HEIGHT: f32 = 720.;

/// Narrow windows drop the illustration column (see `onboarding_page`)
pub(crate) fn onboarding_compact() -> bool {
    Platform::get().current_window().root_size.read().width < COMPACT_PAGE_WIDTH
}

/// Narrow or short windows, where steps should tighten up to keep their choices on screen
pub(crate) fn onboarding_dense() -> bool {
    let size = *Platform::get().current_window().root_size.read();
    onboarding_needs_scroll(size.width, size.height)
}

fn onboarding_needs_scroll(width: f32, height: f32) -> bool {
    width < COMPACT_PAGE_WIDTH || height < SHORT_PAGE_HEIGHT
}

pub(crate) fn onboarding_page(
    illustration: impl IntoElement,
    content: impl IntoElement,
    nav: impl IntoElement,
) -> impl IntoElement {
    onboarding_page_capped(illustration, content, nav, None)
}

/// Space around a step beside its illustration, which its buttons line up with
const DETAILS_PAD_LEFT: f32 = 24.;
const DETAILS_PAD_RIGHT: f32 = 80.;
/// The buttons' own space at either side
const NAV_INSET: f32 = 40.;
/// Either side of a step on narrow windows: the import step's column
const COMPACT_LEFT: f32 = 28.;
const COMPACT_RIGHT: f32 = 44.;

/// A step whose column, buttons included, is at most `max` wide beside the illustration
pub(crate) fn onboarding_page_capped(
    illustration: impl IntoElement,
    content: impl IntoElement,
    nav: impl IntoElement,
    max: Option<f32>,
) -> impl IntoElement {
    // Below this width the illustration would squeeze the step into a sliver, so it drops out
    // and the step takes the whole width, scrolling if it is still too tall
    let size = *Platform::get().current_window().root_size.read();
    let compact = onboarding_compact();
    let scrollable = onboarding_needs_scroll(size.width, size.height);

    let body = if compact {
        ScrollView::new()
            .width(Size::fill())
            .height(Size::fill())
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new(16., COMPACT_RIGHT, 20., COMPACT_LEFT))
                    .child(content),
            )
            .into_element()
    } else {
        let content = rect()
            .vertical()
            .width(Size::fill())
            .padding(Gaps::new(48., DETAILS_PAD_RIGHT, 40., DETAILS_PAD_LEFT))
            .child(
                rect()
                    .width(Size::fill())
                    .maybe(max.is_some(), |el| {
                        el.max_width(Size::px(max.unwrap_or_default()))
                    })
                    .child(content),
            );
        let details = if scrollable {
            ScrollView::new()
                .width(Size::flex(1.0))
                .height(Size::fill())
                .child(content)
                .into_element()
        } else {
            rect()
                .width(Size::flex(1.0))
                .height(Size::fill())
                .vertical()
                .main_align(Alignment::Center)
                .child(content)
                .into_element()
        };
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .child(
                rect()
                    .width(Size::flex(1.0))
                    .height(Size::fill())
                    .center()
                    .padding(Gaps::new_all(48.))
                    .child(illustration),
            )
            .child(details)
            .into_element()
    };

    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::fill())
        .content(Content::Flex)
        .child(onboarding_slide(body))
        // Marks where scrolled content ends so it doesn't look cut off under the buttons
        .maybe_child(scrollable.then(|| {
            rect()
                .width(Size::fill())
                .height(Size::px(1.))
                .margin(Gaps::new(0., 0., 16., 0.))
                .background(colors::component_border())
                .into_element()
        }))
        .child(if compact {
            nav.into_element()
        } else {
            // Under the step's own column, so Next ends where the step does
            rect()
                .horizontal()
                .width(Size::fill())
                .content(Content::Flex)
                .child(rect().width(Size::flex(1.0)))
                .child(
                    rect()
                        .width(Size::flex(1.0))
                        // The buttons bring their own inset
                        .padding(Gaps::new(0., DETAILS_PAD_RIGHT - NAV_INSET, 0., 0.))
                        .child(
                            rect()
                                .width(Size::fill())
                                .maybe(max.is_some(), |el| {
                                    el.max_width(Size::px(
                                        DETAILS_PAD_LEFT + max.unwrap_or_default() + NAV_INSET,
                                    ))
                                })
                                .child(nav),
                        ),
                )
                .into_element()
        })
        .into_element()
}

pub(crate) fn onboarding_illustration(icon: IconType) -> impl IntoElement {
    Icon::new(icon).size(240.).color(colors::fg_strong())
}

/// Around a step's buttons, the same on every step so they stay put from one to the next
pub(crate) fn nav_padding() -> Gaps {
    Gaps::new(
        0.,
        if onboarding_compact() {
            COMPACT_RIGHT
        } else {
            NAV_INSET
        },
        if onboarding_dense() { 20. } else { 32. },
        NAV_INSET,
    )
}

pub(crate) fn onboarding_nav(
    back: Option<Route>,
    next: Route,
    next_enabled: bool,
) -> impl IntoElement {
    onboarding_nav_action(back, t("oneclient.common.next"), next_enabled, move |()| {
        let _ = RouterContext::get().replace(next.clone());
    })
}

pub(crate) fn onboarding_nav_action(
    back: Option<Route>,
    next_label: &str,
    next_enabled: bool,
    on_next: impl FnMut(()) + 'static,
) -> impl IntoElement {
    let mut on_next = on_next;

    rect()
        .horizontal()
        .width(Size::fill())
        .main_align(Alignment::End)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .padding(nav_padding())
        .maybe_child(back.map(|route| {
            Button::new()
                .secondary()
                .width(Size::px(128.))
                .on_press(move |_| {
                    let _ = RouterContext::get().replace(route.clone());
                })
                .text(t("oneclient.common.back"))
                .into_element()
        }))
        .child(
            Button::new()
                .primary()
                .width(Size::px(140.))
                .enabled(next_enabled)
                .on_press(move |_| on_next(()))
                .text(next_label.to_string())
                .child(Icon::new(IconType::ArrowRight).size(16.)),
        )
        .into_element()
}

pub(crate) fn choice_row(
    title: &str,
    subtitle: &str,
    active: bool,
    on_press: impl FnMut(()) + 'static,
) -> Element {
    choice_row_sized(
        title,
        subtitle,
        active,
        Size::auto(),
        colors::fg_primary(),
        on_press,
    )
}

pub(crate) fn choice_row_sized(
    title: &str,
    subtitle: &str,
    active: bool,
    height: Size,
    fg: Color,
    on_press: impl FnMut(()) + 'static,
) -> Element {
    let mut on_press = on_press;
    let border_color = if active {
        fg
    } else {
        colors::component_border()
    };

    rect()
        .horizontal()
        .width(Size::fill())
        .height(height)
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(10.)
        .padding(Gaps::new_symmetric(8., 12.))
        .corner_radius(rounded(8.))
        .border(border_all_color(1., border_color))
        .a11y_role(AccessibilityRole::Button)
        .cursor(CursorIcon::Pointer)
        .on_press(move |_| on_press(()))
        .child(
            rect()
                .vertical()
                .width(Size::flex(1.0))
                .spacing(2.)
                .child(
                    label()
                        .text(title.to_string())
                        .font_size(text_size(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .color(fg),
                )
                .maybe_child((!subtitle.is_empty()).then(|| {
                    label()
                        .text(subtitle.to_string())
                        .font_size(text_size(11.))
                        .color(fg)
                        .into_element()
                })),
        )
        .maybe_child(active.then(|| Icon::new(IconType::Check).size(15.).color(fg)))
        .into_element()
}

pub(crate) fn version_chip(
    text: &str,
    active: bool,
    on_press: impl FnMut(()) + 'static,
) -> Element {
    let mut on_press = on_press;
    let (bg, border, fg) = if active {
        (
            colors::brand().with_a(38),
            colors::brand(),
            colors::fg_primary(),
        )
    } else {
        (
            Color::TRANSPARENT,
            colors::component_border(),
            colors::fg_secondary(),
        )
    };

    rect()
        .horizontal()
        .height(Size::px(32.))
        .center()
        .padding(Gaps::new_symmetric(0., 14.))
        .corner_radius(rounded(999.))
        .background(bg)
        .border(border_all_color(1.5, border))
        .a11y_role(AccessibilityRole::Button)
        .cursor(CursorIcon::Pointer)
        .on_press(move |_| on_press(()))
        .child(
            label()
                .text(text.to_string())
                .font_size(text_size(13.))
                .font_weight(FontWeight::MEDIUM)
                .color(fg),
        )
        .into_element()
}

pub(crate) fn step_heading(title: &str, subtitle: &str) -> impl IntoElement {
    // The import step's heading, so steps keep their shape
    let dense = onboarding_dense();
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(if dense { 4. } else { 8. })
        .child(
            label()
                .text(title.to_string())
                .font_size(text_size(if dense { 24. } else { 36. }))
                .font_weight(FontWeight::BOLD)
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(subtitle.to_string())
                .font_size(text_size(if dense { 13. } else { 16. }))
                .color(colors::fg_secondary_readable()),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_keeps_content_scrollable_in_wide_short_windows() {
        assert!(onboarding_needs_scroll(1240., 600.));
        assert!(onboarding_needs_scroll(820., 900.));
        assert!(!onboarding_needs_scroll(1240., 900.));
    }

    fn flow(steps: OnboardingFlow, picks_location: bool) -> Vec<Route> {
        let mut routes = vec![Route::OnboardingWelcome {}];

        if picks_location {
            routes.push(Route::OnboardingLocation {});
        }

        routes.extend([
            Route::OnboardingTerms {},
            Route::OnboardingLanguage {},
            Route::OnboardingAccount {},
        ]);

        if steps.migration {
            routes.push(Route::OnboardingMigration {});
        }
        if steps.imports {
            routes.push(Route::OnboardingImport {});
        }

        routes.extend([
            Route::OnboardingBundlePicker {},
            Route::OnboardingPreferences {},
            Route::OnboardingSummary {},
        ]);

        routes
    }

    #[test]
    fn every_run_numbers_its_steps_one_after_another() {
        for migration in [false, true] {
            for imports in [false, true] {
                for picks_location in [false, true] {
                    let steps = OnboardingFlow { migration, imports };
                    let routes = flow(steps, picks_location);
                    let total = onboarding_total(steps, picks_location);

                    assert_eq!(
                        routes.len(),
                        total,
                        "the bar is drawn out of {total} but the run has {} steps \
                         ({steps:?}, folder: {picks_location})",
                        routes.len()
                    );

                    for (position, route) in routes.iter().enumerate() {
                        assert_eq!(
                            onboarding_step_index(route, steps, picks_location),
                            position,
                            "{route:?} is numbered off its place in the run \
                             ({steps:?}, folder: {picks_location})"
                        );
                    }
                }
            }
        }
    }
}
