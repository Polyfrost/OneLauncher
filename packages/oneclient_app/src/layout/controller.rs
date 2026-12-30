use freya::prelude::*;
use polyfrost_design::focus_ring;
use polyfrost_design::freya::FocusRing;
use polyfrost_design::freya::controller::{
    ButtonPrompt, ControllerDriver, FallbackRing, use_controller_active,
};
use polyfrost_design::{ControllerButton, Prefs};

use crate::components::OVERLAY_MAX_LEVEL;
use crate::hooks::use_settings_snapshot;
use crate::i18n::t;
use crate::motion::use_prefs;
use crate::theme::{colors, rounded, rounded_px};
use crate::ui::border_all_color;

#[derive(PartialEq)]
pub struct ControllerSupport;

impl Component for ControllerSupport {
    fn render(&self) -> impl IntoElement {
        let enabled = use_settings_snapshot().settings.controller_navigation;
        ControllerDriver::new().enabled(enabled)
    }
}

pub fn shared_focus_ring() -> bool {
    use_controller_active() || colors::high_contrast()
}

pub fn own_keyboard_ring(focus: Focus) -> bool {
    focus == Focus::Keyboard && !shared_focus_ring()
}

pub fn own_focus_ring(focus: Focus) -> bool {
    focus == Focus::Pointer || own_keyboard_ring(focus)
}

#[derive(PartialEq)]
pub struct SharedFocusRing;

impl Component for SharedFocusRing {
    fn render(&self) -> impl IntoElement {
        let prefs = use_prefs();
        rect().maybe_child(
            shared_focus_ring().then(|| FallbackRing::new(ring(&prefs)).radius(rounded_px(6.))),
        )
    }
}

fn ring(prefs: &Prefs) -> FocusRing {
    FocusRing {
        spec: focus_ring(prefs, prefs.high_contrast),
        color: colors::Hex(colors::focus_ring()).into(),
        gap_color: colors::Hex(colors::page()).into(),
    }
}

#[derive(PartialEq)]
pub struct ControllerPrompts;

impl Component for ControllerPrompts {
    fn render(&self) -> impl IntoElement {
        if !use_controller_active() {
            return rect().into_element();
        }
        let palette = colors::prompt_palette();
        rect()
            .position(Position::new_absolute().top(0.).left(0.))
            .layer(Layer::OverlayLevel(OVERLAY_MAX_LEVEL))
            .interactive(false)
            .width(Size::fill())
            .height(Size::fill())
            .main_align(Alignment::End)
            .cross_align(Alignment::Center)
            .padding(12.)
            .child(
                rect()
                    .horizontal()
                    .spacing(14.)
                    .padding(Gaps::new_symmetric(6., 10.))
                    .corner_radius(rounded(10.))
                    .background(colors::page_elevated())
                    .border(border_all_color(1., colors::component_border()))
                    .child(ButtonPrompt::confirm(palette).label(t("oneclient.controller.select")))
                    .child(ButtonPrompt::cancel(palette).label(t("oneclient.controller.back")))
                    .child(
                        ButtonPrompt::new(ControllerButton::West, palette)
                            .label(t("oneclient.controller.options")),
                    ),
            )
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;

    use freya_core::elements::label::LabelElement;
    use freya_testing::TestingRunner;
    use polyfrost_design::ControllerFamily;
    use polyfrost_design::controller::input::Device;
    use polyfrost_design::freya::controller::ControllerContext;

    use super::*;

    #[test]
    fn prompts_show_only_while_a_controller_is_in_use() {
        fn app() -> impl IntoElement {
            crate::hooks::use_provide_station(crate::state::AppState::default);
            rect()
                .expanded()
                .background(colors::page())
                .color(colors::fg_primary())
                .child(ControllerSupport)
                .child(ControllerPrompts)
        }

        let select_top = |test: &TestingRunner| {
            test.find(|node, element| {
                (element as &dyn Any)
                    .downcast_ref::<LabelElement>()
                    .filter(|label| label.text == t("oneclient.controller.select"))
                    .map(|_| node.layout().area.min_y())
            })
        };

        let (mut test, ()) = TestingRunner::new(app, (600., 400.).into(), |_| {}, 1.);
        test.sync_and_update();
        assert_eq!(select_top(&test), None);

        test.run_in(|| {
            let mut context = ControllerContext::get();
            context.device.set(Some(Device {
                family: Some(ControllerFamily::PlayStation),
                kind: None,
            }));
            context.active.set(true);
        });
        test.sync_and_update();
        test.sync_and_update();
        assert!(select_top(&test).is_some_and(|top| top > 340.));

        test.run_in(|| ControllerContext::get().active.set(false));
        test.sync_and_update();
        assert_eq!(select_top(&test), None);
    }

    #[test]
    fn a_focused_row_gets_one_outline_with_or_without_a_controller() {
        fn app() -> impl IntoElement {
            crate::hooks::use_provide_station(crate::state::AppState::default);
            rect()
                .expanded()
                .child(ControllerSupport)
                .child(SharedFocusRing)
                .child(crate::components::Pressable::new(
                    rect().width(Size::px(120.)).height(Size::px(40.)),
                ))
        }

        let outlined = |test: &TestingRunner| {
            test.find_many(|node, element| {
                Rect::try_downcast(element)
                    .filter(|rect| !rect.style.borders.is_empty())
                    .map(|_| node.layout().area.width())
            })
        };

        let (mut test, ()) = TestingRunner::new(app, (600., 400.).into(), |_| {}, 1.);
        test.sync_and_update();
        test.run_in(|| {
            let mut window = Platform::get().current_window();
            window.navigation_mode.set(NavigationMode::Keyboard);
            window.send(UserEvent::FocusAccessibilityNode(
                AccessibilityFocusStrategy::Forward(AccessibilityFocusMovement::OutsideGroup),
            ));
        });
        test.poll_n(std::time::Duration::ZERO, 3);
        assert_eq!(outlined(&test), vec![120.]);

        test.run_in(|| {
            let mut context = ControllerContext::get();
            context.device.set(Some(Device {
                family: Some(ControllerFamily::Xbox),
                kind: None,
            }));
            context.active.set(true);
        });
        test.poll_n(std::time::Duration::ZERO, 3);
        assert_eq!(outlined(&test), vec![120.]);
        assert!(test.run_in(shared_focus_ring));
        assert!(!test.run_in(|| own_focus_ring(Focus::Keyboard)));
        assert!(test.run_in(|| own_focus_ring(Focus::Pointer)));
    }
}
