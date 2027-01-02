use freya::{animation::*, prelude::*};
use polyfrost_design::freya::apply_motion;
use polyfrost_design::{OsPrefs, Prefs};

use crate::hooks::use_settings_snapshot;

#[derive(Clone, Copy)]
struct SystemPrefs(State<OsPrefs>);

pub fn use_provide_system_prefs() {
    let mut prefs = use_state(OsPrefs::default);
    use_provide_root_context(move || SystemPrefs(prefs));
    use_hook(move || {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let watch = OsPrefs::watch(move |changed| {
            let _ = tx.send(changed);
        });
        spawn(async move {
            let _watch = watch;
            while let Some(changed) = rx.recv().await {
                prefs.set_if_modified(changed);
            }
        });
    });
}

pub fn use_prefs() -> Prefs {
    let system = try_consume_root_context::<SystemPrefs>()
        .map(|SystemPrefs(prefs)| *prefs.read())
        .unwrap_or_default();
    let settings = use_settings_snapshot().settings;
    Prefs {
        animations_enabled: settings.animations_enabled,
        high_contrast: settings.high_contrast,
        ..Prefs::default()
    }
    .merge_os(system)
}

pub fn use_system_reduced_motion() -> bool {
    use_prefs().reduced_motion
}

pub fn use_system_high_contrast() -> bool {
    try_consume_root_context::<SystemPrefs>()
        .is_some_and(|SystemPrefs(prefs)| prefs.read().high_contrast)
}

#[derive(PartialEq)]
pub struct AnimationClockDriver;

impl Component for AnimationClockDriver {
    fn render(&self) -> impl IntoElement {
        use_side_effect_with_deps(&use_prefs(), apply_motion);

        rect().into_element()
    }
}

/// Read from the setting rather than the clock so a component re-renders when the preference is
/// toggled, and so it never reads the one frame of stale speed before the driver above applies it
pub fn use_animations_enabled() -> bool {
    !use_prefs().motion().snaps()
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

#[cfg(test)]
mod tests {
    use freya_testing::TestingRunner;

    use super::*;

    #[test]
    fn system_reduced_motion_overrides_the_animations_setting() {
        fn app() -> impl IntoElement {
            crate::hooks::use_provide_station(crate::state::AppState::default);
            let mut seen = use_consume::<State<Option<bool>>>();
            let enabled = use_animations_enabled();
            use_side_effect_with_deps(&enabled, move |&enabled| seen.set(Some(enabled)));
            rect().child(AnimationClockDriver)
        }

        let (mut test, (mut system, seen, clock)) = TestingRunner::new(
            app,
            (300., 300.).into(),
            |runner| {
                let system = runner.provide_root_context(|| State::create(OsPrefs::default()));
                runner.provide_root_context(|| SystemPrefs(system));
                (
                    system,
                    runner.provide_root_context(|| State::create(None::<bool>)),
                    runner.run_in(AnimationClock::get),
                )
            },
            1.,
        );
        test.sync_and_update();
        assert_eq!(*seen.peek(), Some(true));

        for reduced_motion in [true, false] {
            test.run_in(|| {
                system.set(OsPrefs {
                    reduced_motion,
                    ..OsPrefs::default()
                })
            });
            test.sync_and_update();
            test.sync_and_update();
            assert_eq!(*seen.peek(), Some(!reduced_motion));
            assert_eq!(clock.speed() > AnimationClock::MAX_SPEED, reduced_motion);
        }
    }
}
