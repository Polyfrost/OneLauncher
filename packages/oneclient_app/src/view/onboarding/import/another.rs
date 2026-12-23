//! "Any other launchers to bring over?": what is already coming, and the
//! other installs on this PC

use freya::prelude::*;
use oneclient_core::{ExternalDetection, ExternalLauncher, Part};

use super::ImportCtx;
use super::bring::part_label;
use super::frame::keyboard_ring;
use super::plan::{Screen, SourcePlan, Stage};
use super::source::{GRID_GAP, PickCard, PickLogo, card_rows, logo_tile, many_launchers};
use super::sources::{
    install_folder, install_folder_of, instances_text, launcher_logo, newest_of, played_ago,
    source_id, with_folder,
};
use crate::components::{Button, Icon, IconType, OverlayPopup};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::onboarding::{onboarding_compact, onboarding_dense};

/// Wide enough for "Modrinth App" and "Prism Launcher", so every summary
/// starts on the same line
const NAME_COLUMN: f32 = 160.;

/// The installs not brought over yet
pub(crate) fn remaining(ctx: &ImportCtx) -> Vec<&ExternalDetection> {
    let plan = ctx.plan.read();
    ctx.sources
        .iter()
        .filter(|d| {
            d.problem.is_none()
                && plan
                    .source(&source_id(d))
                    .is_none_or(|s| !s.done || plan.first.is_none())
        })
        .collect()
}

/// A part's name inside a sentence: "screenshots", but "Lunar Client HUD"
fn in_sentence(part: Part, launcher: ExternalLauncher) -> String {
    let name = part_label(part, launcher);
    if name.starts_with(launcher.display_name()) {
        return name;
    }
    let mut chars = name.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// `3 instances · all files` / `· no screenshots or replays`
pub(crate) fn summary(source: &SourcePlan) -> String {
    let n = source.selected_count();
    if n == 0 || source.copies_nothing() {
        return t("oneclient.onboarding.import.another.skipped").to_string();
    }
    let off = source.left_out();
    // Not whole parts: single files, and mods with known issues
    let some = usize::from(source.leaves_some_other()) + usize::from(!source.skip_mods.is_empty());
    let what = if off.is_empty() && some > 0 {
        t("oneclient.onboarding.import.another.some_left_out").to_string()
    } else if off.is_empty() {
        t("oneclient.onboarding.import.another.everything").to_string()
    } else if off.len() <= 2 && some == 0 {
        let names: Vec<String> = off
            .iter()
            .map(|p| in_sentence(*p, source.launcher))
            .collect();
        tf(
            "oneclient.onboarding.import.another.left_out",
            &[&names.join(&format!(
                " {} ",
                t("oneclient.onboarding.import.another.or")
            ))],
        )
    } else {
        tf(
            "oneclient.onboarding.import.another.things_left_out",
            &[&(off.len() + some)],
        )
    };
    format!("{} · {what}", instances_text(n))
}

fn section_header(text: &str) -> Element {
    label()
        .text(text.to_string())
        .font_size(text_size(14.))
        .font_weight(FontWeight::SEMI_BOLD)
        .color(colors::fg_primary())
        .into_element()
}

pub(crate) fn another_body(ctx: &ImportCtx) -> Element {
    let plan = ctx.plan.read();
    let done: Vec<SourcePlan> = plan.finished().cloned().collect();
    drop(plan);

    let rows: Vec<Element> = done
        .iter()
        .enumerate()
        .map(|(i, source)| {
            let mut plan = ctx.plan;
            let mut direction = ctx.direction;
            let starter = ctx.starter();
            let id = source.id.clone();
            let twins = done
                .iter()
                .filter(|s| s.launcher == source.launcher)
                .count()
                > 1;
            let mut removing = ctx.plan;
            let mut folder_error = ctx.folder_error;
            let remove_id = source.id.clone();
            DoneRow {
                first: i == 0,
                skipped: source.selected_count() == 0 || source.copies_nothing(),
                launcher: source.launcher,
                summary: with_folder(
                    install_folder_of(&source.id).filter(|_| twins),
                    summary(source),
                ),
                on_edit: EventHandler::new(move |()| {
                    direction.set(Some(1.));
                    starter.forget_screen_state();
                    plan.write().reopen(&id);
                }),
                last: done.len() == 1,
                on_remove: EventHandler::new(move |()| {
                    folder_error.set_if_modified(None);
                    removing.write().remove_source(&remove_id);
                }),
            }
            .into_element()
        })
        .collect();

    let left = remaining(ctx);
    let cards: Vec<PickCard> = left
        .iter()
        .map(|d| {
            let starter = ctx.starter();
            let detection = (*d).clone();
            let mut meta = instances_text(d.instances.len());
            if let Some(played) = played_ago(newest_of(d)) {
                meta = format!("{meta}  ·  {played}");
            }
            PickCard {
                logo: PickLogo::Launcher(d.launcher),
                title: d.launcher.display_name().to_string(),
                meta: with_folder(install_folder(d, &ctx.sources), meta),
                active: false,
                badge: None,
                ghost: false,
                disabled: false,
                on_press: EventHandler::new(move |()| starter.start(&detection, Stage::Another)),
            }
        })
        .collect();
    // Every other launcher OneClient reads, and a folder of one, are a
    // page of their own: the one the first screen opens
    let mut find_plan = ctx.plan;
    let mut direction = ctx.direction;
    let find = PickCard {
        logo: PickLogo::Icon(IconType::SearchMd),
        title: t("oneclient.onboarding.import.another.find.title").to_string(),
        meta: t("oneclient.onboarding.import.another.find.description").to_string(),
        active: false,
        badge: None,
        ghost: true,
        disabled: false,
        on_press: EventHandler::new(move |()| {
            direction.set(Some(1.));
            let mut plan = find_plan.write();
            let here = plan.screen();
            plan.go(Screen {
                stage: Stage::More,
                ..here
            });
        }),
    };

    let mut body = rect()
        .vertical()
        .width(Size::fill())
        .spacing(GRID_GAP)
        .maybe_child((!rows.is_empty()).then(|| {
            rect()
                .vertical()
                .width(Size::fill())
                .corner_radius(rounded(14.))
                .background(colors::component_bg())
                .border(
                    border_all_color(1., colors::component_border())
                        .alignment(BorderAlignment::Inner),
                )
                .overflow(Overflow::Clip)
                .children(rows)
                .into_element()
        }));
    let found_any = !cards.is_empty();
    if !cards.is_empty() {
        body = body
            .child(
                rect()
                    .padding(Gaps::new(10., 0., 0., 0.))
                    .child(section_header(t(
                        "oneclient.onboarding.import.another.also_here",
                    ))),
            )
            .children(card_rows(cards, many_launchers(ctx.sources.len())));
    }
    body.child(
        rect()
            .width(Size::fill())
            .height(Size::px(if onboarding_dense() { 64. } else { 72. }))
            .margin(Gaps::new(if found_any { 6. } else { 0. }, 0., 0., 0.))
            .child(find.slim()),
    )
    .into_element()
}

#[derive(PartialEq)]
struct DoneRow {
    /// Rows after the first are ruled off from the one above
    first: bool,
    /// Gone through with nothing coming
    skipped: bool,
    launcher: ExternalLauncher,
    /// Led by its folder when two installs of the launcher came along
    summary: String,
    on_edit: EventHandler<()>,
    /// The only one coming: leaving it out starts the step over
    last: bool,
    on_remove: EventHandler<()>,
}

impl Component for DoneRow {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_edit = self.on_edit.clone();
        let dense = onboarding_dense();
        let mut confirming = use_state(|| false);
        let mut x_hovering = use_state(|| false);
        let x_id = use_a11y();
        let x_focus = use_focus(x_id);
        let cancel_id = use_a11y();
        // Narrow windows put the summary under the name instead of cutting it
        let stacked = onboarding_compact();
        let mut row = rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(if dense { 56. } else { 60. }));
        if !self.first {
            row = row.border(
                Border::new()
                    .fill(colors::component_border())
                    .width(BorderWidth {
                        top: 1.,
                        right: 0.,
                        bottom: 0.,
                        left: 0.,
                    })
                    .alignment(BorderAlignment::Inner),
            );
        }
        let name = label()
            .text(self.launcher.display_name())
            .font_size(text_size(14.5))
            .font_weight(FontWeight::SEMI_BOLD)
            .max_lines(1)
            .text_overflow(TextOverflow::Ellipsis)
            .color(colors::fg_primary());
        let summary = label()
            .text(self.summary.clone())
            .font_size(text_size(12.5))
            .max_lines(1)
            .text_overflow(TextOverflow::Ellipsis)
            .width(Size::fill())
            .color(colors::fg_secondary_readable());
        let text: Element = if stacked {
            rect()
                .vertical()
                .width(Size::flex(1.))
                .spacing(2.)
                .child(name.width(Size::fill()))
                .child(summary)
                .into_element()
        } else {
            rect()
                .horizontal()
                .width(Size::flex(1.))
                .content(Content::Flex)
                .cross_align(Alignment::Center)
                .spacing(12.)
                .child(name.width(Size::px(NAME_COLUMN)))
                .child(rect().width(Size::flex(1.)).child(summary))
                .into_element()
        };
        row.content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(0., 16.))
            .child(
                rect()
                    .center()
                    .width(Size::px(20.))
                    .height(Size::px(20.))
                    .corner_radius(rounded(999.))
                    .background(if self.skipped {
                        colors::component_bg_hover()
                    } else {
                        colors::brand()
                    })
                    .child(
                        Icon::new(if self.skipped {
                            IconType::Minus
                        } else {
                            IconType::Check
                        })
                        .size(12.)
                        .color(if self.skipped {
                            colors::fg_secondary_readable()
                        } else {
                            colors::on_brand()
                        }),
                    ),
            )
            .child(logo_tile(launcher_logo(self.launcher, 22.), 34.))
            .child(text)
            .child(
                rect()
                    .padding(Gaps::new_symmetric(6., 12.))
                    .corner_radius(rounded(8.))
                    .background(if *hovering.read() {
                        colors::component_bg_hover()
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(
                        border_all_color(
                            1.,
                            if *hovering.read() {
                                colors::component_border_hover()
                            } else {
                                colors::component_border()
                            },
                        )
                        .alignment(BorderAlignment::Inner),
                    )
                    .border(keyboard_ring(focus()))
                    .a11y_id(a11y_id)
                    .a11y_focusable(true)
                    .a11y_role(AccessibilityRole::Button)
                    .cursor(CursorIcon::Pointer)
                    .on_pointer_enter(move |_| hovering.set(true))
                    .on_pointer_leave(move |_| hovering.set(false))
                    .on_press(move |_| on_edit.call(()))
                    .child(
                        label()
                            // Nothing to change on one that was skipped
                            .text(if self.skipped {
                                t("oneclient.onboarding.import.another.pick")
                            } else {
                                t("oneclient.onboarding.import.another.edit")
                            })
                            .font_size(text_size(13.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .color(colors::brand_text()),
                    ),
            )
            .child(
                // Leave it out, after a word on what that does
                rect()
                    .center()
                    .width(Size::px(30.))
                    .height(Size::px(30.))
                    .corner_radius(rounded(8.))
                    .background(if *x_hovering.read() {
                        colors::danger().with_a(28)
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(keyboard_ring(x_focus()))
                    .a11y_id(x_id)
                    .a11y_focusable(true)
                    .a11y_role(AccessibilityRole::Button)
                    .a11y_alt(tf(
                        "oneclient.onboarding.import.another.remove",
                        &[&self.launcher.display_name()],
                    ))
                    .cursor(CursorIcon::Pointer)
                    .on_pointer_enter(move |_| x_hovering.set(true))
                    .on_pointer_leave(move |_| x_hovering.set(false))
                    .on_press(move |_| confirming.set(true))
                    .child(
                        Icon::new(IconType::XClose)
                            .size(16.)
                            .color(if *x_hovering.read() {
                                colors::danger()
                            } else {
                                colors::fg_secondary_readable()
                            }),
                    ),
            )
            .maybe_child((*confirming.read()).then(|| self.confirm(confirming, x_id, cancel_id)))
    }
}

impl DoneRow {
    /// "Leave Lunar Client out?": what leaving it out does, before it does
    fn confirm(
        &self,
        mut confirming: State<bool>,
        x_id: AccessibilityId,
        cancel_id: AccessibilityId,
    ) -> Element {
        let name = self.launcher.display_name();
        let on_remove = self.on_remove.clone();
        let mut cancel = confirming;
        OverlayPopup::new()
            .on_close(move |()| {
                confirming.set(false);
                x_id.request_focus();
            })
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(
                        rect()
                            .vertical()
                            .width(Size::px(420.))
                            .max_width(Size::window_percent(92.))
                            .spacing(16.)
                            .padding(Gaps::new_all(20.))
                            .corner_radius(rounded(16.))
                            .background(colors::page_elevated())
                            .border(border_all_color(1., colors::component_border()))
                            .child(
                                rect()
                                    .horizontal()
                                    .width(Size::fill())
                                    .content(Content::Flex)
                                    .cross_align(Alignment::Center)
                                    .spacing(12.)
                                    .child(logo_tile(launcher_logo(self.launcher, 22.), 36.))
                                    .child(
                                        label()
                                            .text(tf(
                                                "oneclient.onboarding.import.another.remove.title",
                                                &[&name],
                                            ))
                                            .font_size(text_size(18.))
                                            .font_weight(FontWeight::SEMI_BOLD)
                                            .width(Size::flex(1.))
                                            .color(colors::fg_primary()),
                                    ),
                            )
                            .child(
                                label()
                                    .text(tf(
                                        if self.last {
                                            "oneclient.onboarding.import.another.remove.body_last"
                                        } else {
                                            "oneclient.onboarding.import.another.remove.body"
                                        },
                                        &[&name],
                                    ))
                                    .font_size(text_size(13.))
                                    .width(Size::fill())
                                    .color(colors::fg_secondary_readable()),
                            )
                            .child(
                                rect()
                                    .horizontal()
                                    .width(Size::fill())
                                    .main_align(Alignment::End)
                                    .spacing(8.)
                                    .child(FocusOnOpen { id: cancel_id })
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .min_height(Size::px(36.))
                                            .a11y_id(cancel_id)
                                            .on_press(move |_| {
                                                cancel.set(false);
                                                x_id.request_focus();
                                            })
                                            .text(t("oneclient.common.cancel")),
                                    )
                                    .child(
                                        Button::new()
                                            .danger()
                                            .min_height(Size::px(36.))
                                            .on_press(move |_| {
                                                confirming.set(false);
                                                on_remove.call(());
                                            })
                                            .text(t(
                                                "oneclient.onboarding.import.another.remove.confirm",
                                            )),
                                    ),
                            ),
                    ),
            )
            .into_element()
    }
}

/// Puts focus on the safe choice, Cancel, once the dialog has opened
#[derive(PartialEq)]
pub(super) struct FocusOnOpen {
    pub(super) id: AccessibilityId,
}

impl Component for FocusOnOpen {
    fn render(&self) -> impl IntoElement {
        let id = self.id;
        use_hook(move || {
            spawn(async move {
                id.request_focus();
            })
        });
        rect()
    }
}
