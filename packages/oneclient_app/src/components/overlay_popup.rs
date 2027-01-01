use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use freya::{
    animation::{AnimNum, Ease, Function, OnChange, OnCreation, use_animation_with_dependencies},
    prelude::*,
};

use crate::hooks::use_popup_claim_when;
use crate::theme::{colors, rounded};

const SCRIM_ALPHA: f32 = 90.;
const SCRIM_MIN_ALPHA: u8 = 1;
const PANEL_RADIUS_PX: f32 = 14.;
const POPOVER_SHIFT: f32 = -8.;
const DRAG_PX: f64 = 5.;
// Keep a complete dialog below the next peer, including its deepest controls.
const DIALOG_LAYER_BAND: i16 = 128;
const OVERLAY_LEVEL_GAP: i16 = i16::MAX / 16;

/// Overlay level of a top level popup.
pub const OVERLAY_BASE_LEVEL: u8 = 12;

/// Freya maps a level to `(level.max(1) as i16) * (i16::MAX / 16)`, which
/// saturates above 16 so every higher level collides with 16.
pub const OVERLAY_MAX_LEVEL: u8 = 16;

#[derive(Clone, Copy)]
struct OpenLevel {
    window: u64,
    id: u64,
    level: u8,
    scope: EscapeScope,
}

#[derive(Clone, Copy, PartialEq)]
enum EscapeScope {
    Independent,
    Dialog(AccessibilityId, AccessibilityId),
    Transient(Option<AccessibilityId>),
}

#[derive(Clone, Copy)]
struct ContainingDialog(State<Option<AccessibilityId>>);

fn containing_dialog() -> Option<AccessibilityId> {
    try_consume_context::<ContainingDialog>().and_then(|dialog| *dialog.0.read())
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct MountedDialog {
    pub(crate) active: State<Option<AccessibilityId>>,
    order_revision: State<u64>,
}

impl MountedDialog {
    pub(crate) fn new() -> Self {
        Self {
            active: State::create(None),
            order_revision: State::create(0),
        }
    }

    fn order_changed(self) {
        if let Some(mut revision) = self.order_revision.try_write_unchecked() {
            *revision = revision.wrapping_add(1);
        }
    }
}

thread_local! {
    static OPEN_LEVELS: RefCell<Vec<OpenLevel>> = const { RefCell::new(Vec::new()) };
    static NEXT_OVERLAY_ID: Cell<u64> = const { Cell::new(0) };
    /// Goes up whenever [`OPEN_LEVELS`] changes
    static LEVELS_REVISION: Cell<u64> = const { Cell::new(0) };
}

/// True while no open overlay sits above `level`. Freya dispatches
/// `on_global_key_down` to every listener, so a handler that should only answer
/// for the topmost overlay has to gate itself on this.
pub fn overlay_is_topmost(level: u8) -> bool {
    let window = Platform::get().current_window().id;
    top_escape_owner(window, try_consume_root_context::<MountedDialog>())
        .is_none_or(|entry| entry.level <= level)
}

/// Entry progress of a panel inside an [`OverlayPopup`], for [`popup_surface`].
pub fn use_popup_intro() -> f32 {
    popup_intro_progress(None)
}

fn popup_intro_progress(external: Option<f32>) -> f32 {
    let animations_enabled = popup_animations_enabled();
    let intro = use_animation_with_dependencies(&external.is_some(), |conf, &controlled| {
        if controlled {
            conf.on_change(OnChange::Finish);
        } else {
            conf.on_creation(OnCreation::Run).on_change(OnChange::Rerun);
        }
        AnimNum::new(0., 1.)
            .time(220)
            .ease(Ease::Out)
            .function(Function::Cubic)
    });
    external.unwrap_or_else(|| {
        if animations_enabled {
            intro.read().value()
        } else {
            1.
        }
    })
}

pub(super) fn popup_animations_enabled() -> bool {
    let has_settings = try_consume_context::<
        freya::radio::RadioStation<crate::state::AppState, crate::state::AppChannel>,
    >()
    .is_some();
    !has_settings || crate::motion::use_animations_enabled()
}

/// Chrome shared by the panels anchored inside an [`OverlayPopup`]. The caller
/// owns the size, padding and children.
pub fn popup_surface() -> Rect {
    let rect = rect()
        .vertical()
        .corner_radius(rounded(PANEL_RADIUS_PX))
        .shadow(Shadow::from((
            0.,
            8.,
            32.,
            0.,
            Color::from_argb(120, 0, 0, 0),
        )));
    if colors::active_theme().liquid_glass {
        crate::theme::glass::popup_panel(rect, PANEL_RADIUS_PX, colors::card())
    } else {
        rect.border(
            Border::new()
                .fill(colors::component_border())
                .width(1.)
                .alignment(BorderAlignment::Inner),
        )
        .background(colors::page_elevated().with_a(220))
        .backdrop_blur(12.)
    }
}

pub fn use_open_level(level: u8) {
    use_overlay_level_id(level, Some(EscapeScope::Independent));
}

pub(crate) fn open_levels_revision() -> u64 {
    LEVELS_REVISION.get()
}

pub(crate) fn mounted_dialogs(window: u64) -> Vec<(AccessibilityId, AccessibilityId)> {
    OPEN_LEVELS.with_borrow(|open| {
        let mut dialogs: Vec<_> = open
            .iter()
            .filter_map(|entry| match entry.scope {
                EscapeScope::Dialog(dialog, origin) if entry.window == window => {
                    Some((entry.level, dialog, origin))
                }
                _ => None,
            })
            .collect();
        // Stable sorting preserves registration order for peers on the same level.
        dialogs.sort_by_key(|&(level, _, _)| level);
        dialogs
            .into_iter()
            .map(|(_, dialog, origin)| (dialog, origin))
            .collect()
    })
}

pub(super) fn is_inside_popup() -> bool {
    containing_dialog().is_some()
}

pub(crate) fn use_transient_escape(level: u8, open: bool) -> (bool, EscapeOwner) {
    let dialog = containing_dialog();
    let top = try_consume_root_context::<MountedDialog>();
    // When a workspace opens over a retained page, remove the page's popover
    // and its input claim before the workspace starts handling input.
    let visible = open && top.is_none_or(|top| *top.active.read() == dialog);
    let owner = use_overlay_level_id(level, visible.then_some(EscapeScope::Transient(dialog)));
    (visible, owner)
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct EscapeOwner {
    window: u64,
    id: u64,
    mounted: Option<MountedDialog>,
}

impl EscapeOwner {
    pub(crate) fn is_topmost(self) -> bool {
        top_escape_owner(self.window, self.mounted).is_some_and(|entry| entry.id == self.id)
    }

    fn dialog_offset(self, level: u8) -> i16 {
        if let Some(mounted) = self.mounted {
            let _ = *mounted.order_revision.read();
        }
        OPEN_LEVELS.with_borrow(|open| {
            let peers = open.iter().rev().filter(|entry| {
                entry.window == self.window
                    && entry.level == level
                    && matches!(entry.scope, EscapeScope::Dialog(..))
            });
            let other_peers = (peers.clone().count().saturating_sub(1)).max(1) as i16;
            let above = peers.take_while(|entry| entry.id != self.id).count() as i16;
            let step =
                DIALOG_LAYER_BAND.min((OVERLAY_LEVEL_GAP - DIALOG_LAYER_BAND - 2) / other_peers);
            -DIALOG_LAYER_BAND - above * step
        })
    }
}

fn use_overlay_level_id(level: u8, scope: Option<EscapeScope>) -> EscapeOwner {
    let window = Platform::get().current_window().id;
    let mounted = try_consume_root_context::<MountedDialog>();
    let id = use_hook(|| {
        NEXT_OVERLAY_ID.with(|next| {
            let id = next.get();
            next.set(id.wrapping_add(1));
            id
        })
    });
    let held = use_hook(|| Rc::new(Cell::new(None::<(u8, EscapeScope)>)));
    let next = scope.map(|scope| (level, scope));
    if held.replace(next) != next {
        let removed_dialog = release_open_level(id);
        if let Some((level, scope)) = next {
            OPEN_LEVELS.with_borrow_mut(|open| {
                open.push(OpenLevel {
                    window,
                    id,
                    level,
                    scope,
                })
            });
            LEVELS_REVISION.set(LEVELS_REVISION.get() + 1);
        }
        if (removed_dialog || matches!(scope, Some(EscapeScope::Dialog(..))))
            && let Some(mounted) = mounted
        {
            mounted.order_changed();
        }
    }
    use_drop(move || {
        if release_open_level(id)
            && let Some(mounted) = mounted
        {
            mounted.order_changed();
        }
    });
    EscapeOwner {
        window,
        id,
        mounted,
    }
}

fn release_open_level(id: u64) -> bool {
    OPEN_LEVELS.with_borrow_mut(|open| {
        let Some(index) = open.iter().position(|entry| entry.id == id) else {
            return false;
        };
        LEVELS_REVISION.set(LEVELS_REVISION.get() + 1);
        matches!(open.remove(index).scope, EscapeScope::Dialog(..))
    })
}

fn top_escape_owner(window: u64, mounted: Option<MountedDialog>) -> Option<OpenLevel> {
    OPEN_LEVELS.with_borrow(|open| {
        let entries = open.iter().filter(|entry| entry.window == window);
        let dialog = mounted.map_or_else(
            || {
                entries
                    .clone()
                    .filter(|entry| matches!(entry.scope, EscapeScope::Dialog(..)))
                    .max_by_key(|entry| entry.level)
                    .and_then(|entry| match entry.scope {
                        EscapeScope::Dialog(id, _) => Some(id),
                        _ => None,
                    })
            },
            |mounted| *mounted.active.peek(),
        );
        entries
            .filter(|entry| match entry.scope {
                EscapeScope::Independent => true,
                EscapeScope::Dialog(id, _) => Some(id) == dialog,
                EscapeScope::Transient(parent) => parent == dialog,
            })
            .max_by_key(|entry| entry.level)
            .copied()
    })
}

#[derive(PartialEq)]
pub struct OverlayPopup {
    children: Vec<Element>,
    on_close: Option<EventHandler<()>>,
    on_escape: Option<EventHandler<()>>,
    on_key_down: Option<EventHandler<Event<KeyboardEventData>>>,
    a11y_label: Option<String>,
    position: Position,
    positioned: bool,
    page: bool,
    navbar_height: f32,
    panel_top: f32,
    backdrop: bool,
    enter_shift: f32,
    intro_progress: Option<f32>,
    overlay_level: u8,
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
            on_escape: None,
            on_key_down: None,
            a11y_label: None,
            position: Position::new_global().top(0.).left(0.),
            positioned: false,
            page: false,
            navbar_height: 0.,
            panel_top: 0.,
            backdrop: true,
            enter_shift: 16.,
            intro_progress: None,
            overlay_level: OVERLAY_BASE_LEVEL,
            key: DiffKey::None,
        }
    }

    /// Keep the workspace subtree mounted when the dialog becomes an inline page.
    pub(crate) fn page_mode(mut self, page: bool) -> Self {
        self.page = page;
        self
    }

    pub(crate) fn under_navbar(mut self, height: f32, panel_top: f32) -> Self {
        self.navbar_height = height;
        self.panel_top = panel_top.min(height);
        self
    }

    pub fn position(mut self, position: Position) -> Self {
        self.position = position;
        self.positioned = true;
        self.enter_shift = POPOVER_SHIFT;
        self
    }

    pub fn enter_shift(mut self, shift: f32) -> Self {
        self.enter_shift = shift;
        self
    }

    pub(crate) fn intro_progress(mut self, progress: Option<f32>) -> Self {
        self.intro_progress = progress;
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

    pub(crate) fn on_escape(mut self, on_escape: impl Into<EventHandler<()>>) -> Self {
        self.on_escape = Some(on_escape.into());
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
    fn render_key(&self) -> DiffKey {
        self.key.clone()
    }

    fn render(&self) -> impl IntoElement {
        use_popup_claim_when(!self.page, !self.positioned);

        let a11y_id = use_a11y();
        let window = Platform::get().current_window();
        let previous_focus = use_hook(|| *window.focused_accessibility_id.peek());
        let parent = use_hook(try_consume_context::<ContainingDialog>);
        let dialog = (!self.page).then_some(a11y_id);
        let mut current = use_state(|| dialog);
        current.set_if_modified(dialog);
        use_provide_context(|| ContainingDialog(current));
        let scrim_close = self.on_close.clone();
        let key_close = self.on_escape.clone().or_else(|| self.on_close.clone());
        let level = OPEN_LEVELS.with_borrow(|open| {
            let parent = parent
                .and_then(|parent| *parent.0.read())
                .and_then(|parent| {
                    open.iter().find(|entry| {
                        entry.window == window.id
                            && matches!(entry.scope, EscapeScope::Dialog(id, _) if id == parent)
                    })
                });
            parent.map_or(self.overlay_level, |entry| {
                self.overlay_level
                    .max((entry.level + 1).min(OVERLAY_MAX_LEVEL))
            })
        });

        let escape = use_overlay_level_id(
            level,
            dialog.map(|id| EscapeScope::Dialog(id, previous_focus)),
        );
        let offset = escape.dialog_offset(level);

        let progress = popup_intro_progress(self.intro_progress);

        if self.page {
            // Match the scrim and panel slots below. No modal focus, input claim,
            // escape handler or backdrop survives into the page presentation.
            return rect()
                .layer(Layer::OverlayLevel(1))
                .position(Position::new_global().top(0.).left(0.))
                .width(Size::px(0.))
                .height(Size::px(0.))
                .child(rect())
                .child(
                    rect()
                        .position(self.position.clone())
                        .a11y_id(a11y_id)
                        .a11y_focusable(true)
                        .a11y_role(AccessibilityRole::Region)
                        .map(self.a11y_label.clone(), |rect, label| rect.a11y_alt(label))
                        .children(self.children.clone()),
                );
        }

        let scrim_alpha = if self.backdrop {
            if colors::active_theme().liquid_glass {
                48.
            } else {
                SCRIM_ALPHA
            }
        } else {
            0.
        };
        let alpha = ((progress * scrim_alpha) as u8).max(SCRIM_MIN_ALPHA);

        // The navbar's controls sit above the scrim, so the part of it up there is its own strip.
        // That ends where the panel starts: beside a panel growing over the navbar only a
        // transparent shield keeps the controls modal, without painting over the moving panel.
        let covered = self.navbar_height > 0.;
        let close = EventHandler::new(move |()| {
            if escape.is_topmost()
                && let Some(close) = scrim_close.as_ref()
            {
                close.call(());
            }
        });
        let strip_close = close.clone();
        let strip = |top: f32, height: f32, alpha: u8| NavbarStrip {
            top,
            height,
            level,
            alpha,
            on_close: strip_close.clone(),
        };
        rect()
            .layer(Layer::OverlayLevel(if covered { 1 } else { level }))
            .position(Position::new_global().top(0.).left(0.))
            .width(Size::px(0.))
            .height(Size::px(0.))
            .child(
                rect()
                    .position(Position::new_global().top(self.panel_top).left(0.))
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .layer(Layer::Relative(offset - 1))
                    .background(Color::from_argb(alpha, 0, 0, 0))
                    .on_all_press(move |e: Event<PressEventData>| {
                        e.stop_propagation();
                        close.call(());
                    }),
            )
            .child(
                rect()
                    .position(self.position.clone())
                    .a11y_id(a11y_id)
                    .a11y_focusable(true)
                    .a11y_auto_focus(escape.mounted.is_none())
                    .a11y_role(AccessibilityRole::Dialog)
                    .a11y_builder(|node| node.set_modal())
                    .map(self.a11y_label.clone(), |rect, label| rect.a11y_alt(label))
                    .map(self.on_key_down.clone(), |rect, handler| {
                        rect.on_key_down(move |event| handler.call(event))
                    })
                    .layer(Layer::Relative(offset))
                    // The wrapper moves the surface and everything inside it together.
                    .offset_y(self.enter_shift * (1. - progress))
                    // A centered dialog can have a transparent window-sized layout wrapper.
                    // Its painted panel blocks presses, while the surrounding scrim stays clickable.
                    .maybe(self.positioned, |el| {
                        el.on_pointer_press(|e: Event<PointerEventData>| e.stop_propagation())
                    })
                    .on_global_key_down(move |e: Event<KeyboardEventData>| {
                        if e.key == Key::Named(NamedKey::Escape)
                            && escape.is_topmost()
                            && let Some(on_close) = key_close.as_ref()
                        {
                            if crate::ui::is_text_entry(
                                window.focused_accessibility_node.peek().role(),
                            ) {
                                a11y_id.request_focus();
                            } else {
                                on_close.call(());
                            }
                        }
                    })
                    .children(self.children.clone()),
            )
            .maybe_child(covered.then(|| strip(0., self.panel_top, alpha)))
            .maybe_child(
                (self.panel_top < self.navbar_height)
                    .then(|| strip(self.panel_top, self.navbar_height - self.panel_top, 0)),
            )
    }
}

#[derive(PartialEq)]
struct NavbarStrip {
    top: f32,
    height: f32,
    level: u8,
    alpha: u8,
    on_close: EventHandler<()>,
}

impl Component for NavbarStrip {
    fn render(&self) -> impl IntoElement {
        let mut pressed_at = use_state(|| None::<CursorPoint>);
        let mut dragged = use_state(|| false);
        let on_close = self.on_close.clone();

        rect()
            .position(Position::new_global().top(self.top).left(0.))
            .width(Size::window_percent(100.))
            .height(Size::px(self.height))
            .layer(Layer::OverlayLevel(self.level))
            .window_drag()
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .background(Color::from_argb(self.alpha, 0, 0, 0))
                    .on_pointer_down(move |e: Event<PointerEventData>| {
                        pressed_at.set(Some(e.global_location()));
                        dragged.set(false);
                    })
                    .on_global_pointer_move(move |e: Event<PointerEventData>| {
                        let moved = pressed_at
                            .peek()
                            .is_some_and(|start| start.distance_to(e.global_location()) > DRAG_PX);
                        if moved {
                            dragged.set_if_modified(true);
                        }
                    })
                    .on_all_press(move |_| {
                        pressed_at.set(None);
                        let was_dragged = *dragged.peek();
                        dragged.set_if_modified(false);
                        if !was_dragged {
                            on_close.call(());
                        }
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use freya_testing::TestingRunner;

    use super::*;

    #[test]
    fn dragging_the_covered_title_bar_keeps_the_popup_open() {
        let (mut test, closed) = TestingRunner::new(
            || {
                let mut closed = use_consume::<State<u32>>();
                rect().expanded().child(NavbarStrip {
                    top: 0.,
                    height: 60.,
                    level: 7,
                    alpha: 1,
                    on_close: EventHandler::new(move |()| *closed.write() += 1),
                })
            },
            (600., 400.).into(),
            |runner| runner.provide_root_context(|| State::create(0u32)),
            1.,
        );
        test.sync_and_update();

        test.press_cursor((100., 30.));
        test.move_cursor((140., 30.));
        test.release_cursor((140., 30.));
        test.sync_and_update();
        assert_eq!(*closed.peek(), 0);

        test.click_cursor((100., 30.));
        test.sync_and_update();
        assert_eq!(*closed.peek(), 1);
    }
}
