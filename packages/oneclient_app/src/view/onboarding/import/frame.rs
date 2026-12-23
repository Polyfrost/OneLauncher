//! What every screen of the step shares: the column it sits in, the
//! breadcrumb for the source being brought over, and Back/Next

use freya::prelude::*;
use oneclient_core::ExternalLauncher;

use super::plan::{ImportPlan, Screen, Stage};
use super::sources::launcher_logo;
use crate::components::{Button, Icon, IconType, ScrollArea};
use crate::i18n::t;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::onboarding::onboarding_dense;

/// Wide windows keep the step in a comfortable column instead of
/// stretching cards across the screen
pub(crate) const STAGE_MAX_WIDTH: f32 = 1080.;
/// Keeps a scrollbar off the cards; Next lines up with the cards' edge
pub(crate) const SCROLL_GUTTER: f32 = 16.;

/// How a screen's body sits in the column. Every screen starts right under
/// its heading, so the heading never jumps between screens
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyFit {
    /// Scrolls as one when it is taller than the window
    Scroll,
    /// Fills the height; the body scrolls itself
    Fill,
}

pub(crate) fn side_padding() -> f32 {
    if onboarding_dense() { 28. } else { 48. }
}

/// Heading, body and an optional note in one column, capped in width
pub(crate) fn stage_frame(
    key: String,
    crumbs: Option<Element>,
    title: &str,
    subtitle: &str,
    body: Element,
    note: Option<Element>,
    fit: BodyFit,
) -> Element {
    let body = match fit {
        BodyFit::Scroll => FadedScroll {
            content: rect()
                .width(Size::fill())
                .padding(Gaps::new(2., SCROLL_GUTTER, 12., 0.))
                .child(body)
                .into_element(),
        }
        .into_element(),
        BodyFit::Fill => body,
    };
    let dense = onboarding_dense();
    let side = side_padding();

    let column = rect()
        .vertical()
        .width(Size::fill())
        .max_width(Size::px(STAGE_MAX_WIDTH))
        .height(Size::fill())
        .content(Content::Flex)
        .spacing(if dense { 14. } else { 20. })
        .maybe_child(crumbs)
        .child(heading(title, subtitle))
        .child(
            // Keyed so it keeps its scroll when the breadcrumb above it
            // comes or goes with the window's size
            rect()
                .key("body")
                .vertical()
                .width(Size::fill())
                .height(Size::flex(1.0))
                .child(body),
        )
        .maybe_child(note.map(|note| {
            rect()
                .width(Size::fill())
                .padding(Gaps::new(0., SCROLL_GUTTER, 0., 0.))
                .child(note)
                .into_element()
        }));

    rect()
        .key(key)
        .horizontal()
        .width(Size::fill())
        .height(Size::fill())
        .main_align(Alignment::Center)
        .padding(if dense {
            Gaps::new(16., side, 8., side)
        } else {
            Gaps::new(32., side, 12., side)
        })
        .child(column)
        .into_element()
}

/// A scrolling body whose lower edge fades out while there is more below,
/// so a cut-off row reads as "keep going"
#[derive(PartialEq)]
pub(crate) struct FadedScroll {
    pub(crate) content: Element,
}

impl Component for FadedScroll {
    fn render(&self) -> impl IntoElement {
        faded_scroll(self.content.clone(), None)
    }
}

/// A [`FadedScroll`] the screen can move itself, to show a group further
/// down. It starts at the top whenever it appears
#[derive(PartialEq)]
pub(crate) struct JumpScroll {
    pub(crate) content: Element,
    pub(crate) controller: ScrollController,
}

impl Component for JumpScroll {
    fn render(&self) -> impl IntoElement {
        let mut controller = self.controller;
        use_hook(move || {
            controller.scroll_to_y(0);
        });
        faded_scroll(self.content.clone(), Some(controller))
    }
}

fn faded_scroll(content: Element, controller: Option<ScrollController>) -> Rect {
    let mut more = use_state(|| false);
    let page = colors::page();
    let scroll = ScrollArea::new()
        .width(Size::fill())
        .height(Size::fill())
        .on_ctx(move |ctx| more.set_if_modified(!ctx.at_bottom))
        .child(content);
    let scroll = match controller {
        Some(controller) => scroll.scroll_controller(controller),
        None => scroll,
    };
    rect()
        .width(Size::fill())
        .height(Size::fill())
        .child(scroll)
        .child(BottomFade {
            visible: more,
            page,
        })
}

#[derive(PartialEq)]
struct BottomFade {
    visible: State<bool>,
    page: Color,
}

impl Component for BottomFade {
    fn render(&self) -> impl IntoElement {
        if !*self.visible.read() {
            return rect()
                .position(Position::new_absolute().left(0.).bottom(0.))
                .width(Size::px(0.))
                .height(Size::px(0.))
                .interactive(false)
                .into_element();
        }
        rect()
            .position(Position::new_absolute().left(0.).bottom(0.))
            // Over everything in the cards, which stack up to 18 deep; under
            // the scrollbar
            .layer(Layer::Relative(60))
            .interactive(false)
            .width(Size::fill())
            .height(Size::px(28.))
            .padding(Gaps::new(0., SCROLL_GUTTER, 0., 0.))
            .child(
                rect().width(Size::fill()).height(Size::fill()).background(
                    LinearGradient::new()
                        .angle(0.0)
                        .stop((self.page.with_a(0), 0.))
                        .stop((self.page, 100.)),
                ),
            )
            .into_element()
    }
}

/// The title's size: the step's usual size when the title fits on one line
/// of the column, smaller (down to a floor) when it names a long source,
/// so "over?" never sits alone on a second line
fn title_size(title: &str, base: f32, floor: f32) -> f32 {
    let window = Platform::get().current_window().root_size.read().width;
    let column = (window - 2. * side_padding()).min(STAGE_MAX_WIDTH) - SCROLL_GUTTER;
    // The heading face averages a little over half an em per character
    let fits = column / (title.chars().count().max(1) as f32 * 0.535);
    fits.clamp(floor, base)
}

fn heading(title: &str, subtitle: &str) -> Element {
    let dense = onboarding_dense();
    let size = if dense {
        title_size(title, 24., 20.)
    } else {
        title_size(title, 36., 28.)
    };
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(if dense { 4. } else { 8. })
        .padding(Gaps::new(0., SCROLL_GUTTER, 0., 0.))
        .child(
            label()
                .text(title.to_string())
                .font_size(text_size(size))
                .font_weight(FontWeight::BOLD)
                .max_lines(2)
                .text_overflow(TextOverflow::Ellipsis)
                .width(Size::fill())
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(subtitle.to_string())
                .font_size(text_size(if dense { 13. } else { 16. }))
                .max_lines(2)
                .text_overflow(TextOverflow::Ellipsis)
                .width(Size::fill())
                .color(colors::fg_secondary_readable()),
        )
        .into_element()
}

/// Where keyboard focus is, on anything pickable in the step: the
/// launcher's strong foreground, 2 px, inside the element's own edge so a
/// scroll area never clips it
pub(crate) fn focus_ring() -> Border {
    border_all_color(2., colors::fg_strong()).alignment(BorderAlignment::Inner)
}

/// The ring when `focus` came from the keyboard; pointer focus shows none
pub(crate) fn keyboard_ring(focus: Focus) -> Option<Border> {
    (focus == Focus::Keyboard).then(focus_ring)
}

/// A quiet line under the body: an icon and a sentence
pub(crate) fn note_line(icon: IconType, text: String, accent: Option<Color>) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(8.)
        .child(
            Icon::new(icon)
                .size(14.)
                .color(accent.unwrap_or_else(colors::fg_secondary_readable)),
        )
        .child(
            label()
                .text(text)
                .font_size(text_size(12.5))
                .width(Size::flex(1.))
                .color(accent.unwrap_or_else(colors::fg_secondary_readable)),
        )
        .into_element()
}

/// Back and the step's way onward, whose words change with the screen. It
/// sits under the column, its right edge on the cards' right edge. A screen
/// whose choices are the way onward has no Next
pub(crate) fn import_nav(
    leading: Option<Element>,
    next: Option<(bool, String)>,
    on_back: impl FnMut() + 'static,
    on_next: impl FnMut() + 'static,
) -> Element {
    let mut on_back = on_back;
    let mut on_next = on_next;
    let dense = onboarding_dense();
    let side = side_padding();
    rect()
        .horizontal()
        .width(Size::fill())
        .main_align(Alignment::Center)
        .padding(if dense {
            Gaps::new(4., side, 20., side)
        } else {
            Gaps::new(4., side, 32., side)
        })
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .max_width(Size::px(STAGE_MAX_WIDTH))
                .content(Content::Flex)
                .cross_align(Alignment::Center)
                .spacing(12.)
                .padding(Gaps::new(0., SCROLL_GUTTER, 0., 0.))
                // The compact breadcrumb of small windows, at the row's start
                .child(rect().width(Size::flex(1.)).maybe_child(leading))
                .child(
                    Button::new()
                        .secondary()
                        .width(Size::px(128.))
                        .on_press(move |_| on_back())
                        .text(t("oneclient.common.back")),
                )
                .maybe_child(next.map(|(enabled, label)| {
                    Button::new()
                        .primary()
                        // Without the icon and padding: 140 in all for "Next", like the other steps
                        .min_width(Size::px(90.))
                        .enabled(enabled)
                        .on_press(move |_| on_next())
                        .text(label)
                        .child(Icon::new(IconType::ArrowRight).size(16.))
                        .into_element()
                })),
        )
        .into_element()
}

/// Where the player is with the source being brought over: the source,
/// then its three screens. Screens already seen can be gone back to: each
/// one exactly as this visit left it, the source's own crumb to the screen
/// this visit was opened from. `compact` keeps only the current step's
/// words, for the Back/Next row of small windows
pub(crate) fn crumbs(
    launcher: ExternalLauncher,
    name: String,
    here: &Screen,
    opener: Option<Screen>,
    plan: State<ImportPlan>,
    direction: State<Option<f32>>,
    compact: bool,
) -> Element {
    let steps: [(Option<Screen>, String); 4] = [
        (opener, name),
        (
            Some(here.then(Stage::Instances)),
            t("oneclient.onboarding.import.steps.instances").to_string(),
        ),
        (
            Some(here.then(Stage::Bring)),
            t("oneclient.onboarding.import.steps.bring").to_string(),
        ),
        (
            Some(here.then(Stage::Another)),
            t("oneclient.onboarding.import.steps.more").to_string(),
        ),
    ];
    let at = match here.stage {
        Stage::Instances => 1,
        Stage::Bring => 2,
        Stage::Another => 3,
        Stage::Source | Stage::More => 0,
    };

    let mut row = rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .content(Content::wrap_spacing(6.))
        .spacing(if compact { 2. } else { 4. });
    for (i, (target, text)) in steps.into_iter().enumerate() {
        if i > 0 {
            row = row.child(
                rect().center().height(Size::px(26.)).child(
                    Icon::new(IconType::ChevronRight)
                        .size(if compact { 12. } else { 14. })
                        .color(colors::fg_secondary()),
                ),
            );
        }
        let here = i == at;
        row = row.child(Crumb {
            index: i,
            // Small windows name only the step the player is on; the rest
            // keep their names for assistive technology
            show_text: !compact || here,
            text,
            logo: (i == 0).then_some(launcher),
            done: i < at,
            here,
            target,
            plan,
            direction,
        });
    }
    row.into_element()
}

#[derive(PartialEq)]
struct Crumb {
    index: usize,
    show_text: bool,
    text: String,
    /// The source's own crumb shows its logo instead of a number
    logo: Option<ExternalLauncher>,
    done: bool,
    here: bool,
    /// The exact screen it goes back to
    target: Option<Screen>,
    plan: State<ImportPlan>,
    direction: State<Option<f32>>,
}

impl Component for Crumb {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let (done, here) = (self.done, self.here);

        let badge = || {
            rect()
                .center()
                .width(Size::px(18.))
                .height(Size::px(18.))
                .corner_radius(rounded(999.))
                .background(colors::brand())
                .child(
                    Icon::new(IconType::Check)
                        .size(11.)
                        .color(colors::on_brand()),
                )
                .into_element()
        };
        let mark: Element = match (self.logo, done) {
            // One picture for the source: its logo, with a small tick once
            // its screens are under way
            (Some(launcher), _) => rect()
                .width(Size::px(18.))
                .height(Size::px(18.))
                .child(launcher_logo(launcher, 18.))
                .maybe_child(done.then(|| {
                    rect()
                        .position(Position::new_absolute().right(-4.).bottom(-3.))
                        .layer(Layer::Relative(2))
                        .center()
                        .width(Size::px(11.))
                        .height(Size::px(11.))
                        .corner_radius(rounded(999.))
                        .background(colors::brand())
                        .border(border_all_color(1.5, colors::page()))
                        .child(
                            Icon::new(IconType::Check)
                                .size(7.)
                                .color(colors::on_brand()),
                        )
                        .into_element()
                }))
                .into_element(),
            (None, true) => badge(),
            (None, false) => rect()
                .center()
                .width(Size::px(18.))
                .height(Size::px(18.))
                .corner_radius(rounded(999.))
                .border(border_all_color(
                    1.5,
                    if here {
                        colors::brand()
                    } else {
                        colors::control_border()
                    },
                ))
                .child(
                    label()
                        .text(self.index.to_string())
                        .font_size(text_size(10.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(if here {
                            colors::fg_primary()
                        } else {
                            colors::fg_secondary_readable()
                        }),
                )
                .into_element(),
        };

        let mut crumb = rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(7.)
            .padding(if self.show_text {
                Gaps::new_symmetric(4., 8.)
            } else {
                Gaps::new_symmetric(4., 5.)
            })
            .corner_radius(rounded(999.))
            .background(if done && *hovering.read() {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .child(mark)
            .maybe_child(self.show_text.then(|| {
                label()
                    .text(self.text.clone())
                    .font_size(text_size(12.5))
                    .font_weight(if here {
                        FontWeight::SEMI_BOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .max_lines(1)
                    .color(if here || done {
                        colors::fg_primary()
                    } else {
                        colors::fg_secondary_readable()
                    })
                    .into_element()
            }))
            .a11y_alt(self.text.clone());
        if let Some(target) = self.target.clone().filter(|_| done) {
            let mut plan = self.plan;
            let mut direction = self.direction;
            crumb = crumb
                .a11y_id(a11y_id)
                .a11y_focusable(true)
                .a11y_role(AccessibilityRole::Button)
                .cursor(CursorIcon::Pointer)
                .on_pointer_enter(move |_| hovering.set(true))
                .on_pointer_leave(move |_| hovering.set(false))
                .on_press(move |_| {
                    let mut plan = plan.write();
                    if plan.back_to_screen(&target) {
                        direction.set(Some(-1.));
                    }
                })
                .maybe(focus() == Focus::Keyboard, |el| el.border(focus_ring()));
        }
        crumb
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use freya_testing::prelude::{PlatformEvent, TestingRunner, WheelEventName};

    use super::*;

    #[derive(PartialEq)]
    struct InteractiveCard {
        on_press: EventHandler<()>,
    }

    impl Component for InteractiveCard {
        fn render(&self) -> impl IntoElement {
            let renders = use_consume::<Rc<Cell<usize>>>();
            renders.set(renders.get() + 1);
            let on_press = self.on_press.clone();
            rect()
                .width(Size::fill())
                .height(Size::px(800.))
                .on_press(move |_| on_press.call(()))
        }
    }

    #[test]
    fn faded_scroll_does_not_rerender_children_when_crossing_bottom_fade() {
        fn app() -> impl IntoElement {
            FadedScroll {
                content: InteractiveCard {
                    on_press: EventHandler::new(|()| {}),
                }
                .into_element(),
            }
        }

        let (mut runner, renders) = TestingRunner::new(
            app,
            Size2D::new(400., 240.),
            |runner| runner.provide_root_context(|| Rc::new(Cell::new(0usize))),
            1.,
        );
        runner.poll_n(Duration::ZERO, 5);
        let initial = renders.get();
        assert!(initial >= 1);

        let has_fade = |runner: &TestingRunner| {
            runner
                .find(|node, _| {
                    let area = node.layout().area;
                    ((area.height() - 28.).abs() < 0.5 && (area.min_y() - 212.).abs() < 0.5)
                        .then_some(())
                })
                .is_some()
        };
        assert!(has_fade(&runner));

        let wheel = |delta_y| PlatformEvent::Wheel {
            name: WheelEventName::Wheel,
            source: WheelSource::Custom,
            phase: TouchPhase::Moved,
            scroll: (0., delta_y).into(),
            cursor: (100., 100.).into(),
        };
        runner.send_event(wheel(-600.));
        runner.poll_n(Duration::ZERO, 5);
        assert!(!has_fade(&runner));
        runner.send_event(wheel(300.));
        runner.poll_n(Duration::ZERO, 5);
        assert!(has_fade(&runner));
        assert_eq!(renders.get(), initial);
    }
}
