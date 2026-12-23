use freya::prelude::*;
use freya::router::RouterContext;

use crate::components::{ART_PREVIEW_EDGE, Button, DynamicArt, Icon, IconType};
use crate::hooks::ClusterBundles;
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::onboarding::import::{FadedScroll, SCROLL_GUTTER};
use crate::view::onboarding::{
    DETAILS_PAD_RIGHT, onboarding_compact, onboarding_illustration, onboarding_slide, step_heading,
};

/// The review column's widest, and its right edge's distance from the
/// window on wide windows; Back/Finish line up with it
const COLUMN_MAX: f32 = 760. + 24. + COLUMN_RIGHT;
const COLUMN_RIGHT: f32 = DETAILS_PAD_RIGHT - GUTTER;
/// Keeps the scrollbar off the cards
const GUTTER: f32 = SCROLL_GUTTER;

pub(super) struct SummaryView<'a> {
    pub items: &'a [ClusterBundles],
    pub selected: &'a std::collections::HashSet<String>,
    pub language: &'a str,
    pub theme: String,
    pub reduce_motion: bool,
    pub parallax: bool,
    pub account_name: String,
    pub migration: Option<(String, String, String)>,
    /// `(profile, destination)` for every profile coming from another launcher
    pub imports: Vec<(String, String)>,
    pub ready: bool,
    /// A run is in flight both buttons stay down until it settles
    pub finishing: bool,
    pub failure: Option<String>,
}

pub(super) fn summary_view(
    view: SummaryView<'_>,
    on_finish: impl FnMut(Event<PressEventData>) + 'static,
    on_continue: impl FnMut(Event<PressEventData>) + 'static,
) -> impl IntoElement {
    let SummaryView {
        items,
        selected,
        language,
        theme,
        reduce_motion,
        parallax,
        account_name,
        migration,
        imports,
        ready,
        finishing,
        failure,
    } = view;

    let version_rows: Vec<Element> = items
        .iter()
        .map(|cb| {
            let prefix = format!("{}|", cb.cluster.id);
            let count = selected.iter().filter(|k| k.starts_with(&prefix)).count();
            summary_line(
                &cb.cluster.mc_version,
                &if count == 1 {
                    tf("oneclient.onboarding.summary.packages.count.one", &[&count])
                } else {
                    tf(
                        "oneclient.onboarding.summary.packages.count.other",
                        &[&count],
                    )
                },
            )
        })
        .collect();

    let migration_section: Option<Element> = match migration {
        Some((source, folder, target)) => {
            let mut rows = vec![
                summary_line(t("oneclient.onboarding.summary.migration.from"), &source),
                summary_line(t("oneclient.onboarding.summary.migration.files"), &folder),
            ];
            if !target.is_empty() {
                rows.push(summary_line(
                    t("oneclient.onboarding.summary.migration.destination"),
                    &target,
                ));
            }
            Some(
                summary_section(
                    t("oneclient.onboarding.summary.migration.title"),
                    None,
                    rows,
                )
                .into_element(),
            )
        }
        None => None,
    };

    // Absent sections take no room, so every gap between sections is the same
    let imports_section: Option<Element> = (!imports.is_empty()).then(|| {
        summary_section(
            t("oneclient.onboarding.summary.imports.title"),
            Some(t("oneclient.onboarding.summary.imports.note")),
            imports
                .iter()
                .map(|(name, destination)| import_line(name, destination))
                .collect(),
        )
        .into_element()
    });

    let failed = failure.is_some();
    // Narrow windows give the review the whole width; what is being brought
    // over is the part worth checking, so it comes first whenever there is any
    let compact = onboarding_compact();
    let imports_first = !imports.is_empty();
    let general = summary_section(
        t("oneclient.onboarding.summary.general.title"),
        None,
        vec![
            summary_line(t("oneclient.onboarding.summary.general.language"), language),
            summary_line(
                t("oneclient.onboarding.summary.general.account"),
                &account_name,
            ),
        ],
    )
    .into_element();
    let (first, second) = if imports_first {
        (imports_section, Some(general))
    } else {
        (Some(general), imports_section)
    };

    // A gutter keeps the scrollbar off the cards
    let review = rect()
        .vertical()
        .width(Size::fill())
        .spacing(20.)
        .padding(Gaps::new(0., GUTTER, 12., 0.))
        .maybe_child(first)
        .maybe_child(migration_section)
        .maybe_child(second)
        .child(summary_section(
            t("oneclient.onboarding.summary.accessibility.title"),
            None,
            vec![
                summary_line(
                    t("oneclient.onboarding.summary.accessibility.theme"),
                    &theme,
                ),
                summary_line(
                    t("oneclient.onboarding.summary.accessibility.animations"),
                    if reduce_motion {
                        t("oneclient.common.off")
                    } else {
                        t("oneclient.common.on")
                    },
                ),
                summary_line(
                    t("oneclient.onboarding.summary.accessibility.parallax"),
                    if parallax {
                        t("oneclient.common.on")
                    } else {
                        t("oneclient.common.off")
                    },
                ),
            ],
        ))
        .child(summary_section(
            t("oneclient.onboarding.summary.packages.title"),
            Some(t("oneclient.onboarding.summary.packages.note")),
            if version_rows.is_empty() {
                vec![summary_line(
                    t("oneclient.onboarding.summary.packages.empty"),
                    "",
                )]
            } else {
                version_rows
            },
        ))
        .into_element();

    let content = rect()
        .vertical()
        .width(Size::fill())
        .height(Size::flex(1.0))
        .content(Content::Flex)
        .spacing(if compact { 14. } else { 20. })
        .child(step_heading(
            t("oneclient.onboarding.summary.title"),
            t("oneclient.onboarding.summary.subtitle"),
        ))
        .child(
            // Fades at the bottom while there is more below, so a cut-off
            // list reads as "keep going"
            rect()
                .width(Size::fill())
                .height(Size::flex(1.0))
                .child(FadedScroll { content: review }),
        )
        .maybe_child(failure.map(|reason| failure_notice(&reason)));

    let page = if compact {
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::fill())
            .main_align(Alignment::Center)
            .padding(Gaps::new(16., 28., 12., 28.))
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .max_width(Size::px(760.))
                    .height(Size::fill())
                    .content(Content::Flex)
                    .child(content),
            )
    } else {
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
                    .child(onboarding_illustration(IconType::OnboardingComplete)),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .max_width(Size::px(COLUMN_MAX))
                    .height(Size::fill())
                    .content(Content::Flex)
                    .padding(Gaps::new(48., COLUMN_RIGHT, 24., 24.))
                    .child(content),
            )
    };

    let back = if failed {
        Button::new()
            .secondary()
            .width(Size::px(180.))
            .enabled(ready && !finishing)
            .on_press(on_continue)
            .text(t("oneclient.onboarding.summary.continue_anyway"))
            .into_element()
    } else {
        Button::new()
            .secondary()
            .width(Size::px(128.))
            .enabled(!finishing)
            .on_press(move |_| {
                let _ = RouterContext::get().replace(Route::OnboardingPreferences {});
            })
            .text(t("oneclient.common.back"))
            .into_element()
    };
    let buttons = rect()
        .horizontal()
        .width(Size::fill())
        .main_align(Alignment::End)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .child(back)
        .child(
            Button::new()
                .primary()
                .width(Size::px(160.))
                .enabled(ready && !finishing)
                .on_press(on_finish)
                .text(if failed {
                    t("oneclient.common.try_again")
                } else {
                    t("oneclient.onboarding.summary.finish")
                })
                .child(Icon::new(IconType::Check).size(16.)),
        );
    // Finish ends where the review's cards end, on any window
    let footer = if compact {
        rect()
            .horizontal()
            .width(Size::fill())
            .main_align(Alignment::Center)
            .padding(Gaps::new(0., 28. + GUTTER, 20., 28.))
            .child(
                rect()
                    .width(Size::fill())
                    .max_width(Size::px(760. - GUTTER))
                    .child(buttons),
            )
    } else {
        rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .child(rect().width(Size::flex(1.0)))
            .child(
                rect()
                    .width(Size::flex(1.0))
                    .max_width(Size::px(COLUMN_MAX))
                    .padding(Gaps::new(0., COLUMN_RIGHT + GUTTER, 32., 24.))
                    .child(buttons),
            )
    };

    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::fill())
        .content(Content::Flex)
        .child(onboarding_slide(page))
        .child(footer)
        .child(prefetch_art(items))
}

fn failure_notice(reason: &str) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(4.)
        .padding(Gaps::new_all(14.))
        .corner_radius(rounded(12.))
        .background(colors::danger().with_a(26))
        .border(border_all_color(1., colors::danger().with_a(128)))
        .child(
            label()
                .text(t("oneclient.onboarding.summary.failure.title"))
                .font_size(text_size(14.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(tf(
                    "oneclient.onboarding.summary.failure.description",
                    &[&reason.trim_end_matches('.')],
                ))
                .font_size(text_size(11.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

fn prefetch_art(items: &[ClusterBundles]) -> impl IntoElement {
    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(1.))
        .overflow(Overflow::Clip)
        .opacity(0.)
        .interactive(false)
        .children(items.iter().map(|cb| {
            rect()
                .width(Size::px(1.))
                .height(Size::px(1.))
                .child(DynamicArt::for_cluster(&cb.cluster).max_edge(ART_PREVIEW_EDGE))
                .into_element()
        }))
        .into_element()
}

fn summary_section(title: &str, note: Option<&str>, rows: Vec<Element>) -> impl IntoElement {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(8.)
        .child(
            label()
                .text(title.to_string())
                .font_size(text_size(13.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(colors::fg_primary()),
        )
        .maybe_child(note.map(|text| {
            label()
                .text(text.to_string())
                .font_size(text_size(12.5))
                .color(colors::fg_secondary_readable())
                .into_element()
        }))
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(2.)
                .corner_radius(rounded(12.))
                .background(colors::page_elevated())
                .border(border_all_color(1., colors::component_border()))
                .padding(Gaps::new_symmetric(6., 4.))
                .children(rows),
        )
        .into_element()
}

/// One import: tighter than the other rows, since there can be many and
/// they are the part worth checking before Finish
fn import_line(label_text: &str, value: &str) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .padding(Gaps::new_symmetric(7., 12.))
        .child(
            label()
                .text(label_text.to_string())
                .font_size(text_size(13.5))
                .width(Size::flex(1.0))
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(value.to_string())
                .font_size(text_size(13.5))
                .font_weight(FontWeight::MEDIUM)
                .max_width(Size::percent(68.))
                .text_align(TextAlign::End)
                .color(colors::fg_primary()),
        )
        .into_element()
}

/// A name and its value; long values wrap rather than push the name away
fn summary_line(label_text: &str, value: &str) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .padding(Gaps::new_symmetric(10., 12.))
        .child(
            label()
                .text(label_text.to_string())
                .font_size(text_size(14.))
                .width(Size::flex(1.0))
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(value.to_string())
                .font_size(text_size(14.))
                .font_weight(FontWeight::MEDIUM)
                .max_width(Size::percent(55.))
                .text_align(TextAlign::End)
                .color(colors::fg_primary()),
        )
        .into_element()
}
