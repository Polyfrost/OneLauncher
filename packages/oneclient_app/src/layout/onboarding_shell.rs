use std::collections::HashSet;

use freya::prelude::*;
use freya::router::{Outlet, use_route};

use crate::Route;
use crate::components::OnboardingNavbar;
use crate::hooks::{
    OnboardingSelectionState, onboarding_bundles_items, use_launcher, use_onboarding_bundles,
    use_provide_onboarding_selection, use_settings_snapshot,
};
use crate::i18n::t;
use crate::theme::{colors, text_size};
use crate::view::onboarding::{
    default_selection, onboarding_dense, onboarding_step_index, onboarding_total,
    use_onboarding_flow,
};

#[derive(PartialEq)]
pub struct OnboardingShell;

impl Component for OnboardingShell {
    fn render(&self) -> impl IntoElement {
        let mut selected = use_state(HashSet::new);
        let user_touched = use_state(|| false);
        let importing_client = use_state(|| false);
        let migrated_categories = use_state(|| None::<Vec<String>>);
        let language = use_state(|| "English".to_string());
        let reduce_motion = use_state(|| false);
        let import_folder = use_state(|| None::<String>);
        let import_dedicated = use_state(|| false);
        // Starting fresh is the default; importing is something the player picks
        let import_plan = use_state(crate::view::onboarding::ImportPlan::default);
        let import_extra = use_state(Vec::<oneclient_core::ExternalDetection>::new);
        let picks_location = use_state({
            let fresh = use_launcher().needs_location;
            move || fresh
        });
        let route = use_route::<Route>();
        let chrome_opacity = use_state({
            let welcome = matches!(route, Route::OnboardingWelcome {});
            move || if welcome { 0. } else { 1. }
        });
        use_provide_onboarding_selection(OnboardingSelectionState {
            selected,
            user_touched,
            importing_client,
            migrated_categories,
            language,
            reduce_motion,
            import_folder,
            import_dedicated,
            import_plan,
            import_extra,
            picks_location,
            chrome_opacity,
        });

        // Starts the scans of other launchers on Welcome so the steps that
        // depend on them are settled by the time they come up
        let flow = use_onboarding_flow();

        let choosing_location = *picks_location.read();
        let step_index = onboarding_step_index(&route, flow, choosing_location);

        let onboarded = use_settings_snapshot().settings.seen_onboarding;
        let reconsent = onboarded && matches!(&route, Route::OnboardingTerms {});

        let bundles = use_onboarding_bundles();

        use_side_effect(move || {
            if *user_touched.peek() {
                return;
            }
            let Some(items) = onboarding_bundles_items(&bundles) else {
                return;
            };
            let mut categories = migrated_categories.read().clone();
            if *importing_client.read() {
                let wanted = categories.get_or_insert_with(Vec::new);
                if !wanted.iter().any(|c| c.eq_ignore_ascii_case("PvP")) {
                    wanted.push("PvP".to_string());
                }
            }
            let defaults = default_selection(&items, categories.as_deref());
            if *selected.peek() != defaults {
                selected.set(defaults);
            }
        });

        let chrome = *chrome_opacity.read();
        // Compact import pages put the step indicators in the bottom row.
        let compact_import = matches!(route, Route::OnboardingImport {}) && onboarding_dense();

        rect()
            .background(colors::page())
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .color(colors::fg_primary())
            .overflow(Overflow::Clip)
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .height(Size::fill())
                    .content(Content::Flex)
                    .layer(Layer::Relative(30))
                    .maybe_child((!reconsent).then(|| {
                        rect()
                            .width(Size::fill())
                            .opacity(chrome)
                            .child(progress_bar(
                                step_index,
                                onboarding_total(flow, choosing_location),
                            ))
                            .into_element()
                    }))
                    .child(
                        rect()
                            .width(Size::fill())
                            .opacity(chrome)
                            .child(OnboardingNavbar),
                    )
                    .child(
                        rect()
                            .width(Size::fill())
                            .height(Size::flex(1.0))
                            .overflow(Overflow::Clip)
                            .child(Outlet::<Route>::new())
                            .child(copyright(chrome, compact_import)),
                    ),
            )
    }
}

fn progress_bar(step_index: usize, total: usize) -> impl IntoElement {
    let filled = ((step_index + 1) as f32 / total as f32) * 100.;

    rect()
        .width(Size::fill())
        .height(Size::px(3.))
        .background(colors::ghost_overlay_hover())
        .child(
            rect()
                .width(Size::percent(filled))
                .height(Size::fill())
                .background(colors::brand()),
        )
}

fn copyright(opacity: f32, compact_import: bool) -> impl IntoElement {
    rect()
        .position(
            Position::new_absolute()
                .bottom(if compact_import { 5. } else { 16. })
                .left(24.),
        )
        .interactive(false)
        .opacity(opacity)
        .child(
            label()
                .text(t("oneclient.layout.onboarding.copyright"))
                .font_size(text_size(11.))
                .color(colors::fg_secondary()),
        )
}
