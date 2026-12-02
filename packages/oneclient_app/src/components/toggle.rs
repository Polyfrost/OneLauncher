use accesskit::Toggled;
use freya::{
    animation::{
        AnimColor, AnimNum, AnimatedValue, Ease, Function, OnChange, OnCreation, UseAnimation,
        use_animation,
    },
    prelude::*,
};

use crate::{
    i18n::t,
    theme::{colors, rounded, text_size},
    ui,
};

const WIDTH: f32 = 40.;
const HANDLE_SIZE: f32 = 16.;
const TIME: u64 = 180;

fn use_switch_transition<A: AnimatedValue>(
    value: State<bool>,
    mut run: impl 'static + FnMut(bool) -> A,
) -> UseAnimation<A> {
    let on = use_memo(move || *value.read());
    use_animation(move |conf| {
        conf.on_change(OnChange::Rerun);
        conf.on_creation(OnCreation::Finish);
        run(*on.read())
    })
}

pub fn toggle(value: State<bool>) -> impl IntoElement {
    let mut v = value;
    Switch {
        value,
        on_press: (move |()| v.toggle()).into(),
        disabled: false,
        focus_id: None,
        roomy: false,
        name: None,
        description: None,
    }
}

#[allow(dead_code)]
pub fn toggle_disabled(value: State<bool>) -> impl IntoElement {
    Switch {
        value,
        on_press: (|()| {}).into(),
        disabled: true,
        focus_id: None,
        roomy: false,
        name: None,
        description: None,
    }
}

pub fn toggle_controlled(on: bool, on_toggle: EventHandler<()>) -> ToggleControlled {
    ToggleControlled {
        on,
        on_toggle,
        disabled: false,
        focus_id: None,
        roomy: false,
        name: None,
        description: None,
    }
}

#[derive(PartialEq)]
pub struct ToggleControlled {
    on: bool,
    on_toggle: EventHandler<()>,
    disabled: bool,
    focus_id: Option<AccessibilityId>,
    roomy: bool,
    name: Option<String>,
    description: Option<String>,
}

impl ToggleControlled {
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Its accessibility id, for moving focus back to it
    pub fn focus_id(mut self, id: AccessibilityId) -> Self {
        self.focus_id = Some(id);
        self
    }

    /// A 32 px tall target around the 22 px track, where there is room
    pub fn roomy(mut self) -> Self {
        self.roomy = true;
        self
    }

    /// What the switch turns on and off, for assistive technology: the
    /// words beside it on screen
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// What turning it on does, read after the name
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

impl Component for ToggleControlled {
    fn render(&self) -> impl IntoElement {
        let mut value = use_state(|| self.on);
        value.set_if_modified(self.on);
        Switch {
            value,
            on_press: self.on_toggle.clone(),
            disabled: self.disabled,
            focus_id: self.focus_id,
            roomy: self.roomy,
            name: self.name.clone(),
            description: self.description.clone(),
        }
    }
}

#[derive(PartialEq)]
struct Switch {
    value: State<bool>,
    on_press: EventHandler<()>,
    disabled: bool,
    focus_id: Option<AccessibilityId>,
    roomy: bool,
    name: Option<String>,
    description: Option<String>,
}

/// A switch's state for assistive technology: its role, whether it is on,
/// whether it can be used, and what it is called. Shared with switches drawn
/// in a state they can't leave (locked on, or busy)
pub fn switch_a11y(el: Rect, on: bool, enabled: bool, name: Option<String>) -> Rect {
    el.a11y_role(AccessibilityRole::Switch)
        .a11y_enabled(enabled)
        .a11y_builder(move |node| node.set_toggled(Toggled::from(on)))
        .map(name, |el, name| el.a11y_alt(name))
}

impl Component for Switch {
    fn render(&self) -> impl IntoElement {
        let value = self.value;
        let on_press = self.on_press.clone();
        let on = *value.read();
        let disabled = self.disabled;

        let own_id = use_a11y();
        let a11y_id = self.focus_id.unwrap_or(own_id);
        let focus = use_focus(a11y_id);

        let knob_align = if on { Alignment::End } else { Alignment::Start };

        let track_border = if focus().is_focused() && !disabled {
            colors::fg_primary()
        } else {
            colors::control_border()
        };

        let background = use_switch_transition(value, |on| {
            if on {
                AnimColor::new(colors::control_off(), colors::brand())
            } else {
                AnimColor::new(colors::brand(), colors::control_off())
            }
            .time(TIME)
            .function(Function::Expo)
            .ease(Ease::Out)
        });

        let right_offset = use_switch_transition(value, |on| {
            if on {
                AnimNum::new(WIDTH - HANDLE_SIZE - 6., 0.)
            } else {
                AnimNum::new(0., WIDTH - HANDLE_SIZE - 6.)
            }
            .time(TIME)
            .function(Function::Expo)
            .ease(Ease::Out)
        });

        let text = if on {
            t("oneclient.common.on")
        } else {
            t("oneclient.common.off")
        };

        let switch = rect()
            .horizontal()
            .cross_align(Alignment::Center)
            // A target big enough to hit, around the drawn track
            .maybe(self.roomy, |el| el.padding(Gaps::new_symmetric(5., 0.)))
            .spacing(8.)
            .a11y_id(a11y_id)
            .a11y_focusable(!disabled);
        switch_a11y(switch, on, !disabled, self.name.clone())
            .map(self.description.clone(), |el, description| {
                el.a11y_builder(move |node| node.set_description(description))
            })
            .maybe(!disabled, |el| {
                el.cursor(CursorIcon::Pointer).on_press(move |_| {
                    on_press.call(());
                })
            })
            .child(
                label()
                    .text(text)
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary_readable()),
            )
            .child(
                rect()
                    .width(Size::px(WIDTH))
                    .height(Size::px(22.))
                    .corner_radius(rounded(11.))
                    .padding(Gaps::new_all(3.))
                    .main_align(knob_align)
                    .cross_align(Alignment::Center)
                    .background(if disabled {
                        colors::component_bg_disabled()
                    } else {
                        background.read().value()
                    })
                    .border(ui::border_all_color(1., track_border))
                    .child(
                        rect()
                            .width(Size::px(HANDLE_SIZE))
                            .height(Size::px(HANDLE_SIZE))
                            .corner_radius(rounded(8.))
                            .background(if disabled {
                                colors::fg_secondary()
                            } else if on {
                                colors::on_brand_strong()
                            } else if colors::is_light() {
                                // A white knob all but vanishes on a light track
                                colors::fg_secondary()
                            } else {
                                Color::WHITE
                            })
                            .position(Position::new_absolute().right(right_offset.read().value())),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use freya_testing::prelude::*;

    use super::*;

    fn settle(app: fn() -> Element) -> TestingRunner {
        let mut test = launch_test(app);
        for _ in 0..5 {
            test.sync_and_update();
        }
        test
    }

    fn track_is(test: &TestingRunner, color: Color) -> bool {
        let fill = Fill::Color(color);
        test.find(|_, element| {
            Rect::try_downcast(element).filter(|rect| rect.style.background == fill)
        })
        .is_some()
    }

    fn mounted_on() -> Element {
        toggle_controlled(true, (|()| {}).into()).into_element()
    }

    fn mounted_off() -> Element {
        toggle_controlled(false, (|()| {}).into()).into_element()
    }

    fn rewritten_on() -> Element {
        let mut value = use_state(|| true);
        rect()
            .child(toggle(value))
            .child(
                rect()
                    .width(Size::px(50.))
                    .height(Size::px(50.))
                    .on_press(move |_| value.set(true)),
            )
            .into_element()
    }

    #[test]
    fn a_switch_mounted_on_stays_on() {
        assert!(track_is(&settle(mounted_on), colors::brand()));
    }

    #[test]
    fn a_switch_mounted_off_stays_off() {
        assert!(track_is(&settle(mounted_off), colors::control_off()));
    }

    #[test]
    fn writing_the_same_value_does_not_restart_the_animation() {
        let mut test = settle(rewritten_on);
        test.click_cursor((10., 40.));
        for _ in 0..5 {
            test.sync_and_update();
            assert!(track_is(&test, colors::brand()));
        }
    }
}
