use freya::prelude::*;

use super::overlay_popup::{EscapeOwner, use_transient_escape};
use crate::components::{
    Button, Icon, IconType, OVERLAY_BASE_LEVEL, OVERLAY_MAX_LEVEL, ScrollArea,
};
use crate::hooks::use_overlay_claim_when;
use crate::i18n::t;
use crate::theme::{colors, rounded, text_size};
use crate::ui::window_logical_size;

const PANEL_W: f32 = 212.;
const PANEL_INSET: f32 = 8.;
const PANEL_GAP: f32 = 6.;
const BUTTON_W: f32 = 34.;

#[derive(Clone, PartialEq)]
pub struct FilterOption {
    text: String,
    selected: bool,
    on_press: EventHandler<()>,
}

impl FilterOption {
    pub fn new(
        text: impl Into<String>,
        selected: bool,
        on_press: impl Into<EventHandler<()>>,
    ) -> Self {
        Self {
            text: text.into(),
            selected,
            on_press: on_press.into(),
        }
    }
}

#[derive(Clone, PartialEq)]
struct FilterSection {
    title: &'static str,
    options: Vec<FilterOption>,
}

#[derive(PartialEq)]
pub struct FilterMenu {
    active: bool,
    sections: Vec<FilterSection>,
}

impl FilterMenu {
    pub fn new(active: bool) -> Self {
        Self {
            active,
            sections: Vec::new(),
        }
    }

    pub fn section(
        mut self,
        title: &'static str,
        options: impl IntoIterator<Item = FilterOption>,
    ) -> Self {
        self.sections.push(FilterSection {
            title,
            options: options.into_iter().collect(),
        });
        self
    }
}

impl Component for FilterMenu {
    fn render(&self) -> impl IntoElement {
        let mut open = use_state(|| false);
        let mut anchor = use_state(|| None::<Area>);
        let requested_open = open();
        let (visible, escape) = use_transient_escape(OVERLAY_MAX_LEVEL, requested_open);
        use_overlay_claim_when(visible);
        if requested_open && !visible {
            open.set(false);
        }

        let icon_color = if self.active {
            colors::brand()
        } else {
            colors::fg_secondary()
        };

        rect()
            .width(Size::px(BUTTON_W))
            .on_sized(move |event: Event<SizedEventData>| anchor.set_if_modified(Some(event.area)))
            .child(
                Button::new()
                    .secondary()
                    .icon()
                    .tooltip(t("oneclient.components.filter_menu.tooltip"))
                    .width(Size::px(BUTTON_W))
                    .height(Size::px(34.))
                    .on_press(move |e: Event<PressEventData>| {
                        e.stop_propagation();
                        open.toggle();
                    })
                    .child(Icon::new(IconType::Sliders04).size(16.).color(icon_color)),
            )
            .maybe_child(
                (*anchor.read())
                    .filter(|_| visible)
                    .map(|anchor| FilterPanel {
                        sections: self.sections.clone(),
                        on_close: (move |()| open.set(false)).into(),
                        escape,
                        anchor,
                    }),
            )
    }
}

#[derive(PartialEq)]
struct FilterPanel {
    sections: Vec<FilterSection>,
    on_close: EventHandler<()>,
    escape: EscapeOwner,
    anchor: Area,
}

impl Component for FilterPanel {
    fn render(&self) -> impl IntoElement {
        let backdrop_close = self.on_close.clone();
        let key_close = self.on_close.clone();
        let escape = self.escape;

        let a11y_id = use_a11y();

        let progress = super::overlay_popup::use_popup_intro();

        let theme = colors::active_theme();
        let window = window_logical_size();
        let top = self.anchor.max_y() + PANEL_GAP;
        let left = (self.anchor.max_x() - PANEL_W).clamp(
            PANEL_INSET,
            (window.width - PANEL_W - PANEL_INSET).max(PANEL_INSET),
        );
        let available = (window.height - top - 3. * PANEL_INSET).max(0.);

        let panel =
            crate::theme::glass::popup_panel(rect(), 10., colors::page_elevated().with_a(230))
                .vertical()
                .width(Size::fill())
                .spacing(4.)
                .padding(Gaps::new_all(PANEL_INSET))
                .overflow(Overflow::Clip)
                .maybe(!theme.liquid_glass, |el| el.backdrop_blur(12.))
                .border(crate::ui::border_all_color(1., colors::component_border()))
                .shadow(Shadow::from((
                    0.,
                    8.,
                    32.,
                    0.,
                    Color::from_argb(120, 0, 0, 0),
                )))
                .a11y_id(a11y_id)
                .a11y_role(AccessibilityRole::Dialog)
                .on_global_key_down(move |e: Event<KeyboardEventData>| {
                    if e.key == Key::Named(NamedKey::Escape) && escape.is_topmost() {
                        key_close.call(());
                    }
                });

        let entries = self.sections.iter().flat_map(|section| {
            std::iter::once(section_label(section.title).into_element()).chain(
                section
                    .options
                    .iter()
                    .cloned()
                    .map(|option| ChoiceRow { option }.into_element()),
            )
        });
        let options = ScrollArea::new()
            .height(Size::Inner)
            .max_height(Size::px(available))
            .auto_hide_scrollbar()
            .scrollbar_gutter(true)
            .spacing(4.)
            .children(entries);

        rect()
            .height(Size::px(0.))
            .width(Size::px(0.))
            .layer(Layer::Overlay)
            .child(
                rect()
                    .layer(Layer::OverlayLevel(OVERLAY_BASE_LEVEL + 3))
                    .position(Position::new_global().top(0.).left(0.))
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .on_press(move |_| backdrop_close.call(())),
            )
            .child(
                rect()
                    .width(Size::px(PANEL_W))
                    .layer(Layer::OverlayLevel(OVERLAY_MAX_LEVEL))
                    .position(
                        Position::new_global()
                            .left(left)
                            .top(top - 10. * (1. - progress)),
                    )
                    .child(
                        panel
                            .maybe(!theme.liquid_glass, |el| el.opacity(progress))
                            .child(options),
                    ),
            )
    }
}

fn section_label(text: &'static str) -> impl IntoElement {
    label()
        .text(text)
        .font_size(text_size(10.))
        .font_weight(FontWeight::SEMI_BOLD)
        .color(colors::fg_secondary())
}

#[derive(PartialEq)]
struct ChoiceRow {
    option: FilterOption,
}

impl Component for ChoiceRow {
    fn render(&self) -> impl IntoElement {
        let selected = self.option.selected;
        let on_press = self.option.on_press.clone();

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let focused = focus().is_focused();
        let mut hovering = use_state(|| false);

        let color = if selected || hovering() {
            colors::fg_primary()
        } else {
            colors::fg_secondary()
        };

        let bg = if selected {
            colors::component_bg()
        } else if focused || hovering() {
            colors::ghost_overlay_hover()
        } else {
            Color::TRANSPARENT
        };

        rect()
            .horizontal()
            .width(Size::fill())
            .cross_align(Alignment::Center)
            .spacing(8.)
            .padding(Gaps::new_symmetric(5., 8.))
            .corner_radius(rounded(6.))
            .background(bg)
            .content(Content::Flex)
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::MenuItemRadio)
            .maybe(crate::layout::own_focus_ring(focus()), |el| {
                el.border(crate::ui::border_all_color(1., colors::brand()))
            })
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| on_press.call(()))
            .child(
                label()
                    .text(self.option.text.clone())
                    .font_size(text_size(12.))
                    .width(Size::flex(1.0))
                    .color(color),
            )
            .maybe_child(selected.then(|| {
                Icon::new(IconType::Check)
                    .size(14.)
                    .color(colors::fg_primary())
                    .into_element()
            }))
    }
}
