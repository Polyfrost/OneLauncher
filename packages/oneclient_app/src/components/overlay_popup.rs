use std::cell::RefCell;

use freya::{
    animation::{AnimNum, Ease, OnCreation, use_animation},
    prelude::*,
};

use crate::hooks::{use_enclosing_overlays, use_overlay_claim};
use crate::theme::{colors, rounded};

const SCRIM_ALPHA: f32 = 90.;
const SCRIM_MIN_ALPHA: u8 = 1;
const PANEL_RADIUS_PX: f32 = 14.;
const PANEL_SLIDE_PX: f32 = 8.;

/// Overlay level of a top level popup. Its scrim sits two levels below it.
pub const OVERLAY_BASE_LEVEL: u8 = 12;

/// Freya maps a level to `(level.max(1) as i16) * (i16::MAX / 16)`, which
/// saturates above 16 so every higher level collides with 16.
pub const OVERLAY_MAX_LEVEL: u8 = 16;

thread_local! {
    static OPEN_LEVELS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OPEN_POPUPS: RefCell<Vec<ScopeId>> = const { RefCell::new(Vec::new()) };
}

/// True while no open overlay sits above `level`. Freya dispatches
/// `on_global_key_down` to every listener, so a handler that should only answer
/// for the topmost overlay has to gate itself on this.
pub fn overlay_is_topmost(level: u8) -> bool {
    OPEN_LEVELS.with_borrow(|open| open.iter().all(|&other| other <= level))
}

/// Entry progress of a panel inside an [`OverlayPopup`], for [`popup_surface`].
pub fn use_popup_intro() -> f32 {
    let intro = use_animation(|conf| {
        conf.on_creation(OnCreation::Run);
        AnimNum::new(0., 1.).time(200).ease(Ease::Out)
    });
    intro.read().value()
}

/// Chrome shared by the panels anchored inside an [`OverlayPopup`]. The caller
/// owns the size, padding and children.
pub fn popup_surface(progress: f32) -> Rect {
    rect()
        .vertical()
        .opacity(progress)
        .margin(Gaps::new((1. - progress) * -PANEL_SLIDE_PX, 0., 0., 0.))
        .background(colors::page_elevated().with_a(220))
        .backdrop_blur(12.)
        .corner_radius(rounded(PANEL_RADIUS_PX))
        .border(
            Border::new()
                .fill(colors::component_border())
                .width(1.)
                .alignment(BorderAlignment::Inner),
        )
        .shadow(Shadow::from((
            0.,
            8.,
            32.,
            0.,
            Color::from_argb(120, 0, 0, 0),
        )))
}

pub fn use_open_level(level: u8) {
    use_hook(move || OPEN_LEVELS.with_borrow_mut(|open| open.push(level)));
    use_drop(move || {
        OPEN_LEVELS.with_borrow_mut(|open| {
            if let Some(pos) = open.iter().rposition(|&other| other == level) {
                open.remove(pos);
            }
        });
    });
}

#[derive(PartialEq)]
pub struct OverlayPopup {
    children: Vec<Element>,
    on_close: Option<EventHandler<()>>,
    on_key_down: Option<EventHandler<Event<KeyboardEventData>>>,
    a11y_label: Option<String>,
    position: Position,
    backdrop: bool,
    overlay_level: u8,
    dismiss_when_covered: bool,
    key: DiffKey,
}

impl Default for OverlayPopup {
    fn default() -> Self {
        Self::new()
    }
}

impl OverlayPopup {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
            on_close: None,
            on_key_down: None,
            a11y_label: None,
            position: Position::new_global().top(0.).left(0.),
            backdrop: true,
            overlay_level: OVERLAY_BASE_LEVEL,
            dismiss_when_covered: false,
            key: DiffKey::None,
        }
    }

    pub fn position(mut self, position: Position) -> Self {
        self.position = position;
        self
    }

    pub fn overlay_level(mut self, level: u8) -> Self {
        debug_assert!(
            (1..=OVERLAY_MAX_LEVEL).contains(&level),
            "overlay levels above {OVERLAY_MAX_LEVEL} saturate onto {OVERLAY_MAX_LEVEL}"
        );
        self.overlay_level = level;
        self
    }

    pub fn backdrop(mut self, backdrop: bool) -> Self {
        self.backdrop = backdrop;
        self
    }

    pub fn on_close(mut self, on_close: impl Into<EventHandler<()>>) -> Self {
        self.on_close = Some(on_close.into());
        self
    }

    pub fn on_key_down(
        mut self,
        handler: impl Into<EventHandler<Event<KeyboardEventData>>>,
    ) -> Self {
        self.on_key_down = Some(handler.into());
        self
    }

    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Hide and close this popup when another popup is open
    pub fn dismiss_when_covered(mut self) -> Self {
        self.dismiss_when_covered = true;
        self
    }
}

impl ChildrenExt for OverlayPopup {
    fn children_mut(&mut self) -> &mut Vec<Element> {
        &mut self.children
    }
}

impl KeyExt for OverlayPopup {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for OverlayPopup {
    fn render(&self) -> impl IntoElement {
        use_overlay_claim();

        let a11y_id = use_a11y();
        let scrim_close = self.on_close.clone();
        let key_close = self.on_close.clone();
        let level = self.overlay_level;

        use_open_level(level);

        let owner = use_hook(current_scope_id);
        use_hook(move || OPEN_POPUPS.with_borrow_mut(|open| open.push(owner)));
        use_drop(move || OPEN_POPUPS.with_borrow_mut(|open| open.retain(|&other| other != owner)));
        // Includes this popup
        let enclosing = use_enclosing_overlays();
        let covered = self.dismiss_when_covered
            && OPEN_POPUPS.with_borrow(|open| open.iter().any(|&other| !enclosing.contains(other)));
        let dismissed = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(false)));
        if covered
            && !dismissed.replace(true)
            && let Some(on_close) = self.on_close.clone()
        {
            spawn(async move { on_close.call(()) });
        }

        let fade = use_animation(|conf| {
            conf.on_creation(OnCreation::Run);
            AnimNum::new(0., 1.).time(180).ease(Ease::Out)
        });

        if covered {
            return rect();
        }

        let scrim_alpha = if self.backdrop { SCRIM_ALPHA } else { 0. };
        let alpha = ((fade.read().value() * scrim_alpha) as u8).max(SCRIM_MIN_ALPHA);

        rect()
            .layer(Layer::Overlay)
            .position(Position::new_global().top(0.).left(0.))
            .width(Size::window_percent(100.))
            .height(Size::window_percent(100.))
            .child(
                rect()
                    .position(Position::new_global().top(0.).left(0.))
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .layer(Layer::OverlayLevel(self.overlay_level.saturating_sub(2)))
                    .background(Color::from_argb(alpha, 0, 0, 0))
                    .on_all_press(move |e: Event<PressEventData>| {
                        e.stop_propagation();
                        if let Some(on_close) = scrim_close.as_ref() {
                            on_close.call(());
                        }
                    }),
            )
            .child(
                rect()
                    .position(self.position.clone())
                    .a11y_id(a11y_id)
                    .a11y_focusable(true)
                    .a11y_auto_focus(true)
                    .a11y_role(AccessibilityRole::Dialog)
                    .a11y_builder(|node| node.set_modal())
                    .map(self.a11y_label.clone(), |rect, label| rect.a11y_alt(label))
                    .map(self.on_key_down.clone(), |rect, handler| {
                        rect.on_key_down(move |event| handler.call(event))
                    })
                    .layer(Layer::OverlayLevel(self.overlay_level))
                    .on_pointer_press(|e: Event<PointerEventData>| e.stop_propagation())
                    .on_global_key_down(move |e: Event<KeyboardEventData>| {
                        if e.key == Key::Named(NamedKey::Escape)
                            && overlay_is_topmost(level)
                            && let Some(on_close) = key_close.as_ref()
                        {
                            on_close.call(());
                        }
                    })
                    .children(self.children.clone()),
            )
    }
}
