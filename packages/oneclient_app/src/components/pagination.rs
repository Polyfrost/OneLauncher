use freya::prelude::*;

use crate::components::{Button, Icon, IconType, TooltipPlacement};
use crate::i18n::t;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

fn page_window(current: usize, total: usize, window: usize) -> (usize, usize) {
    if total <= window {
        return (0, total);
    }
    let end = (current + window / 2 + 1).min(total);
    let start = end.saturating_sub(window);
    (start, end)
}

const BUTTON: f32 = 32.;
const ELLIPSIS_W: f32 = 20.;
const GAP: f32 = 6.;

/// Wide enough for the digits, a four digit page used to be cut off by the square button
fn number_width(page: usize) -> f32 {
    let digits = (page + 1).to_string().len() as f32;
    (18. + digits * text_size(12.) * 0.62).max(BUTTON)
}

/// The room all buttons take for `current`, gaps included
pub fn pager_width(current: usize, total_pages: usize, window: usize) -> f32 {
    let last = total_pages.saturating_sub(1);
    let (start, end) = page_window(current.min(last), total_pages, window);
    let mut widths = vec![BUTTON; 4];
    widths.extend((start..end).map(number_width));
    if start > 0 {
        widths.push(number_width(0));
    }
    if start > 1 {
        widths.push(ELLIPSIS_W);
    }
    if end < total_pages {
        widths.push(number_width(last));
    }
    if end < last {
        widths.push(ELLIPSIS_W);
    }
    widths.iter().sum::<f32>() + (widths.len() - 1) as f32 * GAP
}

/// Round under the glass theme so the pager matches the capsule controls around it
fn button_radius() -> CornerRadius {
    if colors::active_theme().liquid_glass {
        CornerRadius::new_all(BUTTON / 2.)
    } else {
        rounded(8.)
    }
}

#[derive(PartialEq)]
pub struct Pagination {
    page: State<usize>,
    total_pages: usize,
    window: usize,
    enabled: bool,
}

impl Pagination {
    pub fn new(page: State<usize>, total_pages: usize) -> Self {
        Self {
            page,
            total_pages,
            window: 5,
            enabled: true,
        }
    }

    #[allow(dead_code)]
    pub fn window(mut self, window: usize) -> Self {
        self.window = window.max(1);
        self
    }

    /// Greys out controls without unmounting the pager
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl Component for Pagination {
    fn render(&self) -> impl IntoElement {
        let page = self.page;
        let total_pages = self.total_pages;
        let interactive = self.enabled;
        let last = total_pages.saturating_sub(1);
        // A stale page past the end would otherwise highlight nothing and leave Next enabled
        let current = (*page.read()).min(last);

        let icon_btn =
            move |target: usize, available: bool, icon: IconType, tooltip: &'static str| {
                let mut page = page;
                let enabled = available && interactive;
                Button::new()
                    .secondary()
                    .icon()
                    .corner_radius(button_radius())
                    .enabled(enabled)
                    .tooltip(tooltip)
                    .tooltip_placement(TooltipPlacement::Top)
                    .on_press(move |_| page.set(target))
                    .child(Icon::new(icon).size(14.).color(if enabled {
                        colors::fg_primary()
                    } else {
                        colors::fg_secondary().with_a(90)
                    }))
                    .into_element()
            };

        let num_btn = move |target: usize| {
            let mut page = page;
            let is_current = target == current;

            let width = number_width(target);

            if is_current {
                return rect()
                    .center()
                    .width(Size::px(width))
                    .height(Size::px(BUTTON))
                    .corner_radius(button_radius())
                    .background(colors::component_bg_pressed())
                    .border(border_all_color(1., colors::brand()))
                    .child(
                        label()
                            .text(format!("{}", target + 1))
                            .font_size(text_size(12.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1)
                            .color(colors::fg_primary()),
                    )
                    .into_element();
            }

            Button::new()
                .secondary()
                .width(Size::px(width))
                .height(Size::px(BUTTON))
                .padding(Gaps::new_all(0.))
                .corner_radius(button_radius())
                .enabled(interactive)
                .on_press(move |_| page.set(target))
                .child(
                    label()
                        .text(format!("{}", target + 1))
                        .font_size(text_size(12.))
                        .font_weight(FontWeight::NORMAL)
                        .max_lines(1)
                        .color(colors::fg_secondary()),
                )
                .into_element()
        };

        let ellipsis = || {
            rect()
                .center()
                .width(Size::px(ELLIPSIS_W))
                .height(Size::px(BUTTON))
                .child(
                    label()
                        .text("...")
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary()),
                )
                .into_element()
        };

        let (start, end) = page_window(current, total_pages, self.window);

        let mut row = rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(BUTTON))
            .main_align(Alignment::Center)
            .cross_align(Alignment::Center)
            .spacing(GAP)
            .child(icon_btn(
                0,
                current > 0,
                IconType::ChevronsLeft,
                t("oneclient.components.pagination.first"),
            ))
            .child(icon_btn(
                current.saturating_sub(1),
                current > 0,
                IconType::ArrowLeft,
                t("oneclient.components.pagination.previous"),
            ));

        if start > 0 {
            row = row.child(num_btn(0));
            if start > 1 {
                row = row.child(ellipsis());
            }
        }

        for p in start..end {
            row = row.child(num_btn(p));
        }

        if end < total_pages {
            if end < last {
                row = row.child(ellipsis());
            }
            row = row.child(num_btn(last));
        }

        row.child(icon_btn(
            current + 1,
            current < last,
            IconType::ArrowRight,
            t("oneclient.components.pagination.next"),
        ))
        .child(icon_btn(
            last,
            current < last,
            IconType::ChevronsRight,
            t("oneclient.components.pagination.last"),
        ))
    }
}
