use freya::{animation::*, prelude::*};

use crate::hooks::use_settings_snapshot;

#[derive(PartialEq)]
pub struct AnimationClockDriver;

impl Component for AnimationClockDriver {
    fn render(&self) -> impl IntoElement {
        let enabled = use_settings_snapshot().settings.animations_enabled;
        let clock = AnimationClock::get();

        use_side_effect_with_deps(&enabled, move |&enabled| {
            if enabled {
                clock.enable();
            } else {
                clock.disable();
            }
        });

        rect().into_element()
    }
}

/// Read from the setting rather than the clock so a component re-renders when the preference is
/// toggled, and so it never reads the one frame of stale speed before the driver above applies it
pub fn use_animations_enabled() -> bool {
    use_settings_snapshot().settings.animations_enabled
}

/// A sidebar selection stays within the pane's bounds throughout the transition.
pub(crate) fn use_sidebar_reveal<T: Clone + PartialEq + 'static>(
    selection: &T,
    can_reveal: impl FnOnce(&T) -> bool,
) -> f32 {
    let enabled = use_animations_enabled();
    let mut previous = use_state(|| selection.clone());
    let mut reveal = use_animation(|_| AnimNum::new(0.86, 1.).time(150).ease(Ease::Out));
    let changed = {
        let previous = previous.peek();
        (&*previous != selection).then(|| can_reveal(&previous))
    };
    if let Some(allowed) = changed {
        previous.set(selection.clone());
        if enabled && allowed {
            reveal.start();
        } else {
            reveal.finish();
        }
    } else if !enabled && *reveal.is_running().peek() {
        reveal.finish();
    }

    if enabled && *reveal.is_running().read() {
        reveal.read().value()
    } else {
        1.
    }
}

/// Slide newly selected content into place without blanking the pane or moving its chrome.
pub(crate) fn use_menu_slide<T: Clone + PartialEq + 'static>(
    selection: &T,
    offset: impl FnOnce(&T, &T) -> f32,
) -> f32 {
    let enabled = use_animations_enabled();
    let mut previous = use_state(|| selection.clone());
    let mut distance = use_state(|| 0.);
    let anim = use_animation(|_| {
        AnimNum::new(0., 1.)
            .time(240)
            .ease(Ease::Out)
            .function(Function::Cubic)
    });
    let shift = {
        let previous = previous.peek();
        (&*previous != selection).then(|| offset(&previous, selection))
    };
    if let Some(shift) = shift {
        previous.set(selection.clone());
        distance.set(if enabled { shift } else { 0. });
        if enabled && shift != 0. {
            anim.run(AnimDirection::Forward);
        }
    }
    if enabled && *distance.peek() != 0. {
        *distance.peek() * (1. - anim.read().value())
    } else {
        0.
    }
}
