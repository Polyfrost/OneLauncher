//! "These mods are known to cause issues", asked when going on with mods
//! that would come along

use std::collections::HashSet;

use freya::prelude::*;
use freya::query::{Query, QueryCapability, use_query};
use oneclient_core::{ExternalInstance, ImportBadModCheck, LauncherError, Part};

use super::ImportCtx;
use super::another::FocusOnOpen;
use super::plan::SourcePlan;
use crate::components::{Button, Icon, IconType, OverlayPopup};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Check;

impl QueryCapability for Check {
    type Ok = ImportBadModCheck;
    type Err = LauncherError;
    type Keys = Vec<ExternalInstance>;

    async fn run(&self, instances: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let mut result = ImportBadModCheck {
            complete: true,
            ..ImportBadModCheck::default()
        };
        if instances.is_empty() {
            return Ok(result);
        }
        let state = crate::launcher::state()?;
        let instances = instances.clone();
        Ok(crate::launcher::off_ui(async move {
            for instance in instances {
                let check = oneclient_core::check_import_bad_mods(&state, &instance).await;
                result.names.extend(check.names);
                result.hashes.extend(check.hashes);
                result.complete &= check.complete;
            }
            result.names.sort();
            result.names.dedup();
            result
        })
        .await)
    }
}

/// The known issues in `instances`' mods; `None` while checking. A check
/// that failed found nothing, and setup goes on as if there were none
pub(super) fn use_known_issues(instances: Vec<ExternalInstance>) -> Option<ImportBadModCheck> {
    let query = use_query(Query::new(instances, Check));
    if crate::hooks::query_error(&query).is_some() {
        return Some(ImportBadModCheck::default());
    }
    let reader = query.read();
    let state = reader.state();
    state.ok().cloned()
}

/// Whether going on from what comes along has to ask about mods first: some
/// with known issues would come, or it is not known yet
pub(super) fn must_ask(ctx: &ImportCtx, source: &SourcePlan) -> bool {
    source.parts.contains(Part::Mods)
        && source.selected().any(|(_, pick)| pick.main.is_none())
        && ctx
            .counts
            .as_ref()
            .is_some_and(|counts| counts.get(Part::Mods).is_some())
        && ctx
            .known_issues
            .as_ref()
            .is_none_or(|check| !check.names.is_empty())
}

#[derive(PartialEq)]
pub(super) struct KnownIssues {
    pub(super) check: Option<ImportBadModCheck>,
    /// Goes on, leaving the files with these hashes behind
    pub(super) on_continue: EventHandler<HashSet<String>>,
    pub(super) on_close: EventHandler<()>,
}

impl Component for KnownIssues {
    fn render(&self) -> impl IntoElement {
        let main_id = use_a11y();
        // Checked while this was open, and nothing to ask about after all
        let clean = self
            .check
            .as_ref()
            .is_some_and(|check| check.names.is_empty());
        let go = self.on_continue.clone();
        use_side_effect_with_deps(&clean, move |clean| {
            if *clean {
                go.call(HashSet::new());
            }
        });

        let names = self
            .check
            .as_ref()
            .map(|check| check.names.clone())
            .unwrap_or_default();
        let hashes = self
            .check
            .as_ref()
            .map(|check| check.hashes.clone())
            .unwrap_or_default();
        let checking = names.is_empty();
        let one = names.len() == 1;
        let (title, body, stay) = match (checking, one) {
            (true, _) => (
                t("oneclient.onboarding.import.mods.checking.title"),
                t("oneclient.onboarding.import.mods.checking.body"),
                t("oneclient.onboarding.import.mods.checking.skip"),
            ),
            (false, true) => (
                t("oneclient.onboarding.import.mods.issues.title.one"),
                t("oneclient.onboarding.import.mods.issues.body.one"),
                t("oneclient.onboarding.import.mods.issues.keep.one"),
            ),
            (false, false) => (
                t("oneclient.onboarding.import.mods.issues.title.other"),
                t("oneclient.onboarding.import.mods.issues.body.other"),
                t("oneclient.onboarding.import.mods.issues.keep.other"),
            ),
        };
        let go_on = if one {
            t("oneclient.onboarding.import.mods.issues.remove.one").to_string()
        } else {
            tf(
                "oneclient.onboarding.import.mods.issues.remove.other",
                &[&names.len()],
            )
        };
        let (keep, remove) = (self.on_continue.clone(), self.on_continue.clone());
        let on_close = self.on_close.clone();

        let list = (!checking).then(|| {
            rect()
                .width(Size::fill())
                .padding(Gaps::new_symmetric(6., 14.))
                .corner_radius(rounded(10.))
                .background(colors::component_bg())
                .child(
                    ScrollView::new()
                        .width(Size::fill())
                        .height(Size::px((names.len() as f32 * NAME_HEIGHT).min(NAMES_MAX)))
                        .child(
                            rect()
                                .vertical()
                                .width(Size::fill())
                                .children(names.iter().map(|name| name_row(name))),
                        ),
                )
        });
        let heading = rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .maybe_child((!checking).then(|| {
                Icon::new(IconType::AlertTriangle)
                    .size(20.)
                    .color(colors::code_warn())
            }))
            .child(
                label()
                    .text(title)
                    .font_size(text_size(18.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .width(Size::flex(1.))
                    .color(colors::fg_primary()),
            );
        let mut stay_button = Button::new()
            .secondary()
            .min_height(Size::px(36.))
            .on_press(move |_| keep.call(HashSet::new()))
            .text(stay);
        if checking {
            stay_button = stay_button.a11y_id(main_id);
        }
        let buttons = rect()
            .horizontal()
            .width(Size::fill())
            .main_align(Alignment::End)
            .spacing(8.)
            .child(FocusOnOpen { id: main_id })
            .child(stay_button)
            .maybe_child((!checking).then(|| {
                Button::new()
                    .primary()
                    .min_height(Size::px(36.))
                    .a11y_id(main_id)
                    .on_press(move |_| remove.call(hashes.clone()))
                    .text(go_on)
            }));

        OverlayPopup::new()
            .on_close(move |()| on_close.call(()))
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(
                        rect()
                            .vertical()
                            .width(Size::px(460.))
                            .max_width(Size::window_percent(92.))
                            .spacing(16.)
                            .padding(Gaps::new_all(20.))
                            .corner_radius(rounded(16.))
                            .background(colors::page_elevated())
                            .border(border_all_color(1., colors::component_border()))
                            .child(heading)
                            .child(
                                label()
                                    .text(body)
                                    .font_size(text_size(13.))
                                    .width(Size::fill())
                                    .color(colors::fg_secondary_readable()),
                            )
                            .maybe_child(list)
                            .child(buttons),
                    ),
            )
    }
}

const NAME_HEIGHT: f32 = 30.;
/// Past this the names scroll
const NAMES_MAX: f32 = NAME_HEIGHT * 6.5;

fn name_row(name: &str) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(NAME_HEIGHT))
        .cross_align(Alignment::Center)
        .spacing(10.)
        .child(
            Icon::new(IconType::Cube01)
                .size(15.)
                .color(colors::fg_secondary_readable()),
        )
        .child(
            label()
                .text(name.to_string())
                .font_size(text_size(13.))
                .font_weight(FontWeight::MEDIUM)
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .color(colors::fg_primary()),
        )
        .into_element()
}
