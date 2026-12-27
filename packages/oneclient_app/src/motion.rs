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

/// Return the requested travel and production easing progress.
pub(crate) fn use_sidebar_transition<T: Clone + PartialEq + 'static>(
    selection: &T,
    duration_ms: u64,
    shift: impl FnOnce(&T) -> f32,
) -> (f32, f32) {
    let enabled = use_animations_enabled();
    let mut previous = use_state(|| selection.clone());
    let mut distance = use_state(|| 0.);
    let mut reveal = use_animation(move |_| {
        AnimNum::new(0., 1.)
            .time(duration_ms)
            .ease(Ease::Out)
            .function(Function::Cubic)
    });
    let changed = {
        let previous = previous.peek();
        (&*previous != selection).then(|| shift(&previous))
    };
    if let Some(shift) = changed {
        previous.set(selection.clone());
        distance.set(shift);
        if enabled && shift != 0. {
            reveal.start();
        } else {
            reveal.finish();
        }
    } else if !enabled && *reveal.is_running().peek() {
        reveal.finish();
    }

    if enabled && *reveal.is_running().read() {
        (*distance.peek(), reveal.read().value())
    } else {
        (0., 1.)
    }
}

/// Where a page starts when its rail row is `rows` below the last one, or above when negative
pub(crate) fn rail_slide(rows: i32) -> f32 {
    28. * rows.signum() as f32
}

/// Slide newly selected content into place without blanking the pane or moving its chrome.
pub(crate) fn use_menu_slide<T: Clone + PartialEq + 'static>(
    selection: &T,
    offset: impl FnOnce(&T, &T) -> f32,
) -> f32 {
    let enabled = use_animations_enabled();
    let mut previous = use_state(|| selection.clone());
    let mut distance = use_state(|| 0.);
    let mut anim = use_animation(|_| {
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
        if enabled && shift != 0. {
            let from = if *anim.is_running().peek() {
                *distance.peek() * (1. - anim.peek().value())
            } else {
                shift
            };
            distance.set(from);
            anim.start();
        } else {
            distance.set(0.);
            anim.finish();
        }
    } else if !enabled && *anim.is_running().peek() {
        anim.finish();
    }
    if enabled && *distance.peek() != 0. {
        *distance.peek() * (1. - anim.read().value())
    } else {
        0.
    }
}
