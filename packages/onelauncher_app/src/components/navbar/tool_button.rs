use std::borrow::Cow;

use freya::prelude::*;

use crate::components::{Icon, IconType, TooltipPlacement, use_tooltip_anchor};
use crate::theme::{colors, rounded, text_size};

const HEIGHT_PX: f32 = 30.;
const ICON_PX: f32 = 18.;

/// A flat icon-and-text button, used by the main toolbar and the instance action list
#[derive(PartialEq, Clone)]
pub struct ToolButton {
    text: Cow<'static, str>,
    graphic: Element,
    labelled: bool,
    active: bool,
    enabled: bool,
    wide: bool,
    tooltip: Option<String>,
    on_press: Option<EventHandler<()>>,
}

impl ToolButton {
    pub fn new(icon: IconType, text: impl Into<Cow<'static, str>>) -> Self {
        Self {
            text: text.into(),
            graphic: Icon::new(icon).size(ICON_PX).into_element(),
            labelled: true,
            active: false,
            enabled: true,
            wide: false,
            tooltip: None,
            on_press: None,
        }
    }

    /// Replaces the icon, for an avatar or an icon with a badge
    pub fn graphic(mut self, graphic: impl IntoElement) -> Self {
        self.graphic = graphic.into_element();
        self
    }

    /// Without its label the text moves into a tooltip
    pub fn labelled(mut self, labelled: bool) -> Self {
        self.labelled = labelled;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Fills the parent's width, for a vertical list of actions
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    pub fn tooltip(mut self, tooltip: Option<String>) -> Self {
        self.tooltip = tooltip;
        self
    }

    pub fn on_press(mut self, on_press: impl Into<EventHandler<()>>) -> Self {
        self.on_press = Some(on_press.into());
        self
    }
}

impl Component for ToolButton {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let tooltip = self
            .tooltip
            .clone()
            .or_else(|| (!self.labelled).then(|| self.text.to_string()));
        let anchor = use_tooltip_anchor(tooltip.map(Into::into), TooltipPlacement::Bottom);

        let background = if self.active {
            colors::ghost_overlay_pressed()
        } else if self.enabled && *hovering.read() {
            colors::ghost_overlay_hover()
        } else {
            Color::TRANSPARENT
        };
        let border = if focus() == Focus::Keyboard {
            Some(colors::brand())
        } else if self.active || (self.enabled && *hovering.read()) {
            Some(colors::component_border())
        } else {
            None
        };
        let on_press = self.on_press.clone().filter(|_| self.enabled);

        anchor.attach(
            rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .height(Size::px(HEIGHT_PX))
                .width(if self.wide {
                    Size::fill()
                } else {
                    Size::auto()
                })
                .padding(Gaps::new_symmetric(0., 7.))
                .spacing(7.)
                .corner_radius(rounded(4.))
                .background(background)
                .map(border, |el, color| {
                    el.border(
                        Border::new()
                            .fill(color)
                            .width(1.)
                            .alignment(BorderAlignment::Inner),
                    )
                })
                .color(if self.enabled {
                    colors::fg_primary()
                } else {
                    colors::fg_primary_disabled()
                })
                .maybe(!self.enabled, |el| el.opacity(0.5))
                .a11y_id(a11y_id)
                .a11y_focusable(self.enabled)
                .a11y_role(AccessibilityRole::Button)
                .a11y_alt(self.text.to_string())
                .on_pointer_enter(move |_| hovering.set(true))
                .on_pointer_leave(move |_| hovering.set(false))
                .map(on_press, |el, on_press| {
                    el.on_press(move |_| on_press.call(()))
                })
                .child(self.graphic.clone())
                .maybe_child(self.labelled.then(|| {
                    label()
                        .text(self.text.clone())
                        .max_lines(1)
                        .font_size(text_size(13.))
                })),
        )
    }
}
