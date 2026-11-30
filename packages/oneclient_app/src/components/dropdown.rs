use freya::{animation::*, prelude::*};

use crate::components::{Icon, IconType, ScrollArea, TooltipPlacement, use_tooltip_anchor};
use crate::hooks::use_overlay_claim_when;
use crate::theme::{colors, glass, rounded, rounded_px, text_size};
use crate::ui::{border_all_color, window_logical_size};

const OPTION_HEIGHT: f32 = 28.;
const OPTION_SPACING: f32 = 2.;
const MAX_VISIBLE_OPTIONS: usize = 8;
/// Triggers shorter than this (inline pickers in dense rows) get a tighter inset and smaller text
const COMPACT_BELOW: f32 = 30.;

#[derive(Clone, PartialEq)]
pub struct Dropdown {
    selected: String,
    options: Vec<String>,
    on_select: Option<EventHandler<usize>>,
    leading: Option<Element>,
    width: Size,
    height: Size,
    solid_menu: bool,
    checked: Option<Vec<bool>>,
    tooltip: Option<Box<str>>,
    key: DiffKey,
}

impl Dropdown {
    pub fn new(selected: impl Into<String>, options: Vec<String>) -> Self {
        Self {
            selected: selected.into(),
            options,
            on_select: None,
            leading: None,
            width: Size::px(72.),
            height: Size::px(24.),
            solid_menu: false,
            checked: None,
            tooltip: None,
            key: DiffKey::None,
        }
    }

    #[allow(dead_code)]
    pub fn width(mut self, width: impl Into<Size>) -> Self {
        self.width = width.into();
        self
    }

    #[allow(dead_code)]
    pub fn height(mut self, height: impl Into<Size>) -> Self {
        self.height = height.into();
        self
    }

    /// Every dropdown is outlined now; kept so existing call sites read the same
    pub fn outlined(self) -> Self {
        self
    }

    pub(crate) fn solid_menu(mut self) -> Self {
        self.solid_menu = true;
        self
    }

    pub fn checked(mut self, checked: Vec<bool>) -> Self {
        self.checked = Some(checked);
        self
    }

    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_element());
        self
    }

    pub fn on_select(mut self, handler: impl Into<EventHandler<usize>>) -> Self {
        self.on_select = Some(handler.into());
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<Box<str>>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
}

impl KeyExt for Dropdown {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for Dropdown {
    fn render(&self) -> impl IntoElement {
        let mut open = use_state(|| false);
        let mut hovering = use_state(|| false);

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let tooltip = use_tooltip_anchor(self.tooltip.clone(), TooltipPlacement::Top);

        let mut button_area = use_state(|| None::<Area>);
        let mut list_area = use_state(|| None::<Area>);

        let selected = self.selected.clone();
        let leading = self.leading.clone();
        let options = self.options.clone();
        let on_select = self.on_select.clone();
        let compact = matches!(&self.height, Size::Pixels(height) if height.get() < COMPACT_BELOW);
        let checked = self.checked.clone();
        let multi = checked.is_some();
        let requested_open = open();
        let (is_open, escape) =
            super::overlay_popup::use_transient_escape(super::OVERLAY_MAX_LEVEL, requested_open);

        use_overlay_claim_when(is_open);
        if requested_open && !is_open {
            open.set(false);
        }

        let intro = use_animation(|_| {
            AnimNum::new(0., 1.)
                .time(180)
                .ease(Ease::Out)
                .function(Function::Cubic)
        });
        use_side_effect_with_deps(&is_open, move |&open| {
            if open {
                intro.run(AnimDirection::Forward);
            }
        });
        let slide = if super::overlay_popup::popup_animations_enabled() {
            -6. * (1. - intro.read().value())
        } else {
            0.
        };

        if !is_open && list_area().is_some() {
            let _ = list_area.take();
        }

        // One style everywhere: an outlined control on the component fill, label on the left
        let trigger_bg = if hovering() {
            colors::component_bg_hover()
        } else {
            colors::component_bg()
        };
        let trigger_border = if focus().is_focused() {
            colors::brand()
        } else if hovering() {
            colors::component_border_hover()
        } else {
            colors::component_border()
        };

        let visible = options.len().min(MAX_VISIBLE_OPTIONS);
        let list_h =
            visible as f32 * OPTION_HEIGHT + visible.saturating_sub(1) as f32 * OPTION_SPACING;

        let menu_height = list_h + 8.;
        let top = button_area().map_or(4., |button| {
            let space_below = window_logical_size().height - button.max_y();
            if menu_height + 4. > space_below && menu_height + 4. <= button.min_y() {
                -(button.height() + menu_height + 4.)
            } else {
                4.
            }
        });

        let list_width = button_area()
            .map(|b| Size::px(b.width()))
            .unwrap_or_else(|| self.width.clone());

        let on_global_pointer_up = move |e: Event<PointerEventData>| {
            let loc = e.global_location();
            let inside =
                list_area().is_some_and(|area| area.contains((loc.x as f32, loc.y as f32).into()));
            if !(multi && inside) {
                open.set_if_modified(false);
            }
        };

        rect()
            .width(self.width.clone())
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if e.key == Key::Named(NamedKey::Escape) && *open.peek() && escape.is_topmost() {
                    open.set(false);
                    a11y_id.request_focus();
                }
            })
            // Measured on a wrapper: the tooltip needs the trigger's own on_sized for its anchor
            .child(
                rect()
                    .width(Size::fill())
                    .on_sized(move |e: Event<SizedEventData>| {
                        button_area.set_if_modified(Some(e.area));
                    })
                    .child(
                        tooltip
                            .attach(rect())
                            .width(Size::fill())
                            .height(self.height.clone())
                            .horizontal()
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            .spacing(6.)
                            .padding(Gaps::new_symmetric(0., if compact { 8. } else { 12. }))
                            .corner_radius(glass::control_radius(if compact { 6. } else { 8. }))
                            .background(trigger_bg)
                            .border(
                                border_all_color(1., trigger_border)
                                    .alignment(BorderAlignment::Inner),
                            )
                            .a11y_id(a11y_id)
                            .a11y_focusable(true)
                            .a11y_role(AccessibilityRole::Button)
                            .on_pointer_over(move |_| hovering.set(true))
                            .on_pointer_out(move |_| hovering.set(false))
                            .on_global_pointer_up(on_global_pointer_up)
                            .on_press(move |e: Event<PressEventData>| {
                                e.prevent_default();
                                e.stop_propagation();
                                open.toggle();
                            })
                            .maybe_child(leading)
                            .child(
                                label()
                                    .text(selected)
                                    .width(Size::flex(1.))
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .font_size(text_size(if compact { 12. } else { 13. }))
                                    .color(colors::fg_primary()),
                            )
                            .child(
                                Icon::new(IconType::ChevronDown)
                                    .size(14.)
                                    .color(colors::fg_secondary()),
                            ),
                    ),
            )
            .maybe_child(is_open.then(|| {
                rect().width(Size::px(0.)).height(Size::px(0.)).child(
                    rect()
                        .layer(Layer::Overlay)
                        .width(list_width)
                        .position(Position::new_absolute().top(top + slide).left(0.))
                        .content(Content::Fit)
                        .on_sized(move |e: Event<SizedEventData>| {
                            list_area.set_if_modified(Some(e.area));
                        })
                        .child(
                            menu_surface(self.solid_menu)
                                .width(Size::fill())
                                .padding(4.)
                                .overflow(Overflow::Clip)
                                .child(
                                    ScrollArea::new()
                                        .height(Size::px(list_h))
                                        .spacing(OPTION_SPACING)
                                        .children(options.into_iter().enumerate().map(
                                            |(idx, option)| {
                                                let on_select = on_select.clone();
                                                let checked = checked
                                                    .as_ref()
                                                    .map(|c| c.get(idx).copied().unwrap_or(false));
                                                DropdownOption::new(option, checked, move |_| {
                                                    if let Some(handler) = &on_select {
                                                        handler.call(idx);
                                                    }
                                                    if !multi {
                                                        open.set(false);
                                                    }
                                                })
                                                .into_element()
                                            },
                                        )),
                                ),
                        ),
                )
            }))
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

/// The open list. PolyGlass floats it as real glass over the page, tinted densely enough
/// that 12px option text stays readable on any backdrop; other themes keep the solid card.
fn menu_surface(solid: bool) -> Rect {
    let theme = colors::active_theme();
    if theme.liquid_glass && !solid {
        let tint = colors::page_elevated().with_a(if theme.colors.light { 222 } else { 208 });
        glass::panel(rect(), &theme, rounded_px(10.), tint)
    } else {
        rect()
            .corner_radius(rounded(8.))
            .border(border_all_color(1., colors::component_border()))
            .background(colors::page_elevated().with_a(255))
    }
}

struct DropdownOption {
    text: String,
    checked: Option<bool>,
    on_press: EventHandler<Event<PressEventData>>,
}

impl DropdownOption {
    pub fn new(
        text: impl Into<String>,
        checked: Option<bool>,
        on_press: impl Into<EventHandler<Event<PressEventData>>>,
    ) -> Self {
        Self {
            text: text.into(),
            checked,
            on_press: on_press.into(),
        }
    }
}

impl PartialEq for DropdownOption {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.checked == other.checked
    }
}

impl Component for DropdownOption {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);

        rect()
            .width(Size::fill())
            .height(Size::px(OPTION_HEIGHT))
            .padding(Gaps::new_symmetric(0., 8.))
            .corner_radius(rounded(6.))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .background(if hovering() || focus().is_focused() {
                colors::ghost_overlay_hover()
            } else {
                Color::TRANSPARENT
            })
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(self.on_press.clone())
            .horizontal()
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .child(
                label()
                    .text(self.text.clone())
                    .width(Size::flex(1.))
                    .font_size(text_size(12.))
                    .color(colors::fg_primary()),
            )
            .maybe_child(self.checked.map(|checked| {
                rect()
                    .width(Size::px(14.))
                    .height(Size::px(14.))
                    .maybe_child(checked.then(|| {
                        Icon::new(IconType::Check)
                            .size(14.)
                            .color(colors::brand())
                            .into_element()
                    }))
                    .into_element()
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freya_testing::TestingRunner;
    use std::time::Duration;

    fn shows(runner: &TestingRunner, text: &str) -> bool {
        runner
            .find(|_, element| {
                Label::try_downcast(element).filter(|label| label.text.as_ref() == text)
            })
            .is_some()
    }

    fn station() {
        crate::hooks::use_provide_station(|| {
            let mut app = crate::state::AppState::default();
            app.settings.settings.animations_enabled = false;
            app
        });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_tooltip_outlives_a_move_across_the_trigger() {
        fn app() -> impl IntoElement {
            station();
            crate::components::use_provide_tooltips();
            rect()
                .padding(100.)
                .child(
                    Dropdown::new("All", vec!["All".into()])
                        .width(Size::px(132.))
                        .height(Size::px(34.))
                        .tooltip("Pick one"),
                )
                .child(crate::components::TooltipHost)
        }
        let (mut runner, ()) = TestingRunner::new(app, (400., 300.).into(), |_| (), 1.);
        runner.poll_n(Duration::ZERO, 4);
        runner.move_cursor((150., 115.));
        runner.poll(Duration::from_millis(20), Duration::from_millis(900));
        assert!(shows(&runner, "Pick one"));
        runner.move_cursor((190., 120.));
        runner.poll_n(Duration::ZERO, 4);
        assert!(shows(&runner, "Pick one"));
        runner.move_cursor((350., 280.));
        runner.poll_n(Duration::ZERO, 4);
        assert!(!shows(&runner, "Pick one"));
    }
}
