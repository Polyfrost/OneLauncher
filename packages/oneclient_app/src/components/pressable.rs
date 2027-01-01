use freya::prelude::*;

use crate::theme::{colors, rounded};
use crate::ui::border_all_color;

/// Makes a hand-built row reachable with Tab and outlines it there, the way a `Button` is. The row
/// keeps its own look, press handler and size
pub struct Pressable {
    row: Rect,
    outline: Color,
    over_radius: Option<f32>,
    enabled: bool,
    role: AccessibilityRole,
}

impl Pressable {
    pub fn new(row: Rect) -> Self {
        Self {
            row,
            outline: colors::focus_ring(),
            over_radius: None,
            enabled: true,
            role: AccessibilityRole::Button,
        }
    }

    /// For a row whose fill is the accent, where the default outline would not show
    pub fn outline(mut self, outline: Color) -> Self {
        self.outline = outline;
        self
    }

    /// Tab skips a row that can't be pressed right now
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn role(mut self, role: AccessibilityRole) -> Self {
        self.role = role;
        self
    }

    /// For a tile whose picture reaches its edges and would cover the outline
    pub fn over_content(mut self, radius: f32) -> Self {
        self.over_radius = Some(radius);
        self
    }
}

impl PartialEq for Pressable {
    fn eq(&self, _other: &Self) -> bool {
        false
    }
}

impl Component for Pressable {
    fn render(&self) -> impl IntoElement {
        let id = use_a11y();
        let focus = use_focus(id);

        self.row
            .clone()
            .a11y_id(id)
            .a11y_focusable(self.enabled)
            .a11y_role(self.role)
            .maybe(crate::layout::own_keyboard_ring(focus()), |el| {
                let ring = border_all_color(1.5, self.outline).alignment(BorderAlignment::Inner);
                match self.over_radius {
                    Some(radius) => el.child(
                        rect()
                            .position(Position::new_absolute().top(0.).left(0.))
                            .width(Size::percent(100.))
                            .height(Size::percent(100.))
                            .layer(Layer::Relative(8))
                            .interactive(false)
                            .corner_radius(rounded(radius))
                            .border(ring),
                    ),
                    None => el.border(ring),
                }
            })
    }
}
