#[test]
fn viewport_growth_shares_the_bottom_correction_in_both_directions() {
    for (amount, expected) in [(0., -310.), (0.5, -305.), (1., -300.)] {
        assert_eq!(
            super::transition_scroll(900., 500., 600., -310., amount),
            expected
        );
        assert_eq!(
            super::transition_scroll(900., 600., 500., -310., 1. - amount),
            expected
        );
        assert_eq!(
            super::transition_scroll(900., 500., 600., -150., amount),
            -150.
        );
    }
}

use super::*;

#[tokio::test]
async fn an_auto_hidden_scrollbar_reappears_on_motion_and_stays_visible_while_held() {
    use freya_testing::prelude::{MouseEventName, PlatformEvent, TestingRunner, WheelEventName};
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        let observed = use_consume::<Rc<Cell<f32>>>();
        let mut position = use_state(|| 0.);
        let mut held = use_state(|| false);
        observed.set(use_scrollbar_visibility(true, position(), held()));
        rect()
            .width(Size::fill())
            .height(Size::fill())
            .on_wheel(move |_: Event<WheelEventData>| position.set(25.))
            .on_pointer_down(move |_| held.set(true))
            .on_global_pointer_up(move |_| held.set(false))
    }

    let (mut runner, observed) = TestingRunner::new(
        app,
        Size2D::new(320., 240.),
        |runner| runner.provide_root_context(|| Rc::new(Cell::new(0f32))),
        1.,
    );
    runner.poll_n(Duration::ZERO, 5);
    assert_eq!(observed.get(), 0.);

    runner.send_event(PlatformEvent::Wheel {
        name: WheelEventName::Wheel,
        source: WheelSource::Line,
        phase: TouchPhase::Moved,
        scroll: (0., -53.).into(),
        cursor: (40., 40.).into(),
    });
    runner.poll_n(Duration::ZERO, 5);
    assert_eq!(observed.get(), 1.);

    let mouse = |name| PlatformEvent::Mouse {
        name,
        cursor: (40., 40.).into(),
        button: Some(MouseButton::Left),
    };
    runner.send_event(mouse(MouseEventName::MouseDown));
    runner.poll_n(Duration::ZERO, 5);
    tokio::time::sleep(SCROLLBAR_IDLE + SCROLLBAR_FADE).await;
    runner.poll_n(Duration::ZERO, 5);
    assert_eq!(observed.get(), 1.);

    runner.send_event(mouse(MouseEventName::MouseUp));
    runner.poll_n(Duration::ZERO, 5);
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        runner.poll_n(Duration::ZERO, 2);
        if observed.get() == 0. {
            break;
        }
    }
    assert_eq!(observed.get(), 0.);
}

#[test]
fn wheel_source_controls_the_units() {
    assert_eq!(normalize_wheel_delta(53., WheelSource::Line, 2.), 53.);
    assert_eq!(normalize_wheel_delta(53., WheelSource::Pixel, 2.), 13.25);
    assert_eq!(normalize_wheel_delta(53., WheelSource::Custom, 2.), 26.5);
}

#[test]
fn custom_wheel_keeps_fractions_until_direction_or_bounds_change() {
    let mut wheel = WheelRemainder::default();
    let source = WheelSource::Custom;
    assert_eq!(wheel.advance(-0.5, 400., 100., -20, source), -20);
    assert_eq!(wheel.advance(-0.5, 400., 100., -20, source), -21);
    assert_eq!(wheel.advance(-0.5, 400., 100., -21, source), -21);
    assert_eq!(wheel.advance(1.25, 400., 100., -21, source), -20);
    assert_eq!(wheel.advance(0.5, 400., 100., -20, source), -20);
    assert_eq!(wheel.advance(0.5, 400., 120., -20, source), -20);
}

#[test]
fn immediate_scroll_interrupts_a_line_wheel_from_its_live_position() {
    use freya_testing::prelude::{PlatformEvent, TestingRunner, WheelEventName};
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        let measurement = use_consume::<Rc<Cell<f32>>>();
        ScrollArea::new()
            .height(Size::px(120.))
            .show_scrollbar(false)
            .child(rect().width(Size::fill()).height(Size::px(600.)))
            .on_ctx(move |ctx| measurement.set(ctx.corrected_y))
    }

    for (source, raw_delta) in [(WheelSource::Pixel, -106.), (WheelSource::Custom, -53.)] {
        let (mut runner, measurement) = TestingRunner::new(
            app,
            Size2D::new(600., 440.),
            |runner| runner.provide_root_context(|| Rc::new(Cell::new(0f32))),
            1.,
        );
        let event = |source, y| PlatformEvent::Wheel {
            name: WheelEventName::Wheel,
            source,
            phase: TouchPhase::Moved,
            scroll: (0., y).into(),
            cursor: (20., 20.).into(),
        };
        runner.poll_n(std::time::Duration::ZERO, 5);
        runner.send_event(event(WheelSource::Line, -53.));
        runner.sync_and_update();
        let live = measurement.get();
        assert_eq!(live, 0.);

        runner.send_event(event(source, raw_delta));
        runner.sync_and_update();
        assert_eq!(measurement.get(), -53.);
    }
}

#[test]
fn fractional_wheel_input_is_owned_by_the_list() {
    use freya_testing::prelude::{PlatformEvent, TestingRunner, WheelEventName};
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        let measurement = use_consume::<Rc<Cell<f32>>>();
        let pass_all = use_state(|| false);
        let inner_wheel_at = use_state(|| None);
        let coast_at = use_state(|| None);
        use_hook(|| {
            provide_context(WheelEdgeChain {
                pass_all,
                inner_wheel_at,
                coast_at,
            })
        });
        rect()
            .width(Size::fill())
            .height(Size::fill())
            .on_wheel(|_: Event<WheelEventData>| panic!("fractional wheel escaped the list"))
            .child(
                ScrollArea::new()
                    .height(Size::px(120.))
                    .show_scrollbar(false)
                    .child(rect().width(Size::fill()).height(Size::px(600.)))
                    .on_ctx(move |ctx| measurement.set(ctx.corrected_y)),
            )
    }
    let (mut runner, measurement) = TestingRunner::new(
        app,
        Size2D::new(600., 440.),
        |runner| runner.provide_root_context(|| Rc::new(Cell::new(0f32))),
        2.,
    );
    runner.poll_n(std::time::Duration::ZERO, 5);
    for _ in 0..4 {
        runner.send_event(PlatformEvent::Wheel {
            name: WheelEventName::Wheel,
            source: WheelSource::Pixel,
            phase: TouchPhase::Moved,
            scroll: (0., -1.).into(),
            cursor: (80., 80.).into(),
        });
        runner.sync_and_update();
    }
    assert_eq!(measurement.get(), -1.);
}

#[test]
fn accessibility_scroll_reaches_the_real_target_at_hidpi() {
    use accesskit::{Action, ActionRequest, TreeId};
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        let (measurement, id) = use_consume::<(Rc<Cell<f32>>, AccessibilityId)>();
        ScrollArea::new()
            .height(Size::px(120.))
            .show_scrollbar(false)
            .child(rect().width(Size::fill()).height(Size::px(400.)))
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(40.))
                    .a11y_id(id)
                    .a11y_focusable(true),
            )
            .child(rect().width(Size::fill()).height(Size::px(300.)))
            .on_ctx(move |ctx| measurement.set(ctx.corrected_y))
    }
    let (mut runner, (measurement, id)) = freya_testing::TestingRunner::new(
        app,
        Size2D::new(600., 440.),
        |runner| runner.provide_root_context(|| (Rc::new(Cell::new(0f32)), AccessibilityId(987))),
        2.,
    );
    runner.poll_n(std::time::Duration::ZERO, 5);
    assert!(runner.send_accessibility_action(ActionRequest {
        action: Action::ScrollIntoView,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    }));
    runner.poll_n(std::time::Duration::ZERO, 5);
    assert_eq!(measurement.get(), -400.);
}

#[test]
fn middle_scroll_uses_a_dead_zone_and_caps_speed() {
    let frame = Duration::from_millis(16);
    assert_eq!(autoscroll_step(8., frame), 0.);
    assert_eq!(autoscroll_step(-6., frame), 0.);
    assert!(autoscroll_step(20., frame) < 0.);
    assert!(autoscroll_step(-20., frame) > 0.);
    assert!((autoscroll_step(5000., frame) + 42.).abs() < 0.001);
}

#[test]
fn middle_scroll_travel_depends_on_elapsed_time() {
    let travel =
        |frames| frames as f32 * autoscroll_step(100., Duration::from_secs_f64(1. / frames as f64));
    assert!((travel(30) - travel(144)).abs() < 0.001);
    assert_eq!(
        autoscroll_step(100., Duration::from_secs(1)),
        autoscroll_step(100., AUTOSCROLL_MAX_DT)
    );
}

#[tokio::test]
async fn holding_middle_button_scrolls_until_released() {
    use freya_testing::prelude::{MouseEventName, PlatformEvent, TestingRunner};
    use std::{cell::Cell, rc::Rc, time::Duration};

    fn app() -> impl IntoElement {
        let offset = use_consume::<Rc<Cell<f32>>>();
        ScrollArea::new()
            .height(Size::px(180.))
            .show_scrollbar(false)
            .child(rect().width(Size::fill()).height(Size::px(900.)))
            .on_ctx(move |ctx| offset.set(ctx.corrected_y))
    }

    let (mut runner, offset) = TestingRunner::new(
        app,
        Size2D::new(320., 240.),
        |runner| runner.provide_root_context(|| Rc::new(Cell::new(0f32))),
        1.,
    );
    runner.poll_n(Duration::ZERO, 5);

    let middle = |name, y| PlatformEvent::Mouse {
        name,
        cursor: (50., y).into(),
        button: Some(MouseButton::Middle),
    };
    runner.send_event(middle(MouseEventName::MouseDown, 36.));
    runner.sync_and_update();
    runner.send_event(middle(MouseEventName::MouseMove, 136.));
    runner.sync_and_update();

    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        runner.poll_n(Duration::ZERO, 3);
    }
    let moved = offset.get();
    assert!(moved < -15., "scroll position while held: {moved}");

    // A button release may arrive with coordinates outside the window under capture.
    runner.send_event(middle(MouseEventName::MouseUp, 260.));
    runner.sync_and_update();
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        runner.poll_n(Duration::ZERO, 3);
    }
    assert_eq!(offset.get(), moved);
}

#[test]
fn flat_list_only_builds_rows_entering_the_visible_range() {
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        let built = use_consume::<Rc<Cell<usize>>>();
        ScrollArea::new().lazy(1000, 50., 0., move |index| {
            built.set(built.get() + 1);
            label().text(index.to_string()).into_element()
        })
    }

    let (mut runner, built) = freya_testing::TestingRunner::new(
        app,
        Size2D::new(320., 240.),
        |runner| runner.provide_root_context(|| Rc::new(Cell::new(0usize))),
        1.,
    );
    runner.poll_n(Duration::ZERO, 5);
    let initial = built.get();
    assert!(initial < 30);
    runner.scroll((60., 80.), (0., -200.));
    runner.poll(Duration::from_millis(16), Duration::from_millis(250));
    assert!(built.get() > initial);
    assert!(built.get() < initial + 9);
}

#[test]
fn section_items_reuse_overlapping_rows_as_the_viewport_moves() {
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        use_hook(|| {
            let rendered = Rc::new(Cell::new(0));
            let count = rendered.clone();
            let area = ScrollArea::new().lazy_sections(
                vec![LazySection {
                    header: false,
                    count: 50,
                }],
                100.,
                0.,
                300.,
                2,
                20.,
                move |_| {
                    count.set(count.get() + 1);
                    rect().into_element()
                },
                |_| rect().into_element(),
            );
            let build = area.builder.unwrap();
            let mut ctx = ScrollAreaCtx {
                corrected_x: 0.,
                corrected_y: 0.,
                target_y: 0.,
                viewport_w: 320.,
                viewport_h: 250.,
                at_bottom: false,
                viewport_top: use_state(|| 0.),
                viewport_left: use_state(|| 0.),
            };
            build(ctx);
            let initial = rendered.get();
            assert_eq!(initial, 6);
            ctx.corrected_y = -10.;
            build(ctx);
            assert_eq!(rendered.get(), initial);
            ctx.corrected_y = -100.;
            build(ctx);
            assert_eq!(rendered.get(), initial + 1);
            ctx.corrected_y = -1400.;
            build(ctx);
            assert_eq!(rendered.get(), initial + 10);
            ctx.corrected_y = 0.;
            build(ctx);
            assert_eq!(rendered.get(), initial + 16);
        });
        rect()
    }

    let (mut runner, ()) =
        freya_testing::TestingRunner::new(app, Size2D::new(320., 240.), |_| (), 1.);
    runner.sync_and_update();
}

#[test]
fn a_wheel_event_scrolls_virtual_sections() {
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        let offset = use_consume::<Rc<Cell<f32>>>();
        ScrollArea::new()
            .height(Size::px(180.))
            .on_ctx(move |ctx| offset.set(ctx.corrected_y))
            .lazy_sections(
                vec![LazySection {
                    header: false,
                    count: 40,
                }],
                70.,
                8.,
                120.,
                2,
                24.,
                |_| rect().into_element(),
                |_| rect().into_element(),
            )
    }

    let (mut runner, offset) = freya_testing::TestingRunner::new(
        app,
        Size2D::new(320., 240.),
        |runner| runner.provide_root_context(|| Rc::new(Cell::new(0f32))),
        1.,
    );
    runner.poll_n(std::time::Duration::ZERO, 5);
    runner.scroll((70., 100.), (0., -200.));
    runner.poll_n(std::time::Duration::ZERO, 5);
    assert!(offset.get() < 0.);
}

#[test]
fn forwarded_input_scrolls_the_list_using_its_measured_size() {
    use std::{cell::Cell, rc::Rc};

    fn app() -> impl IntoElement {
        let offset = use_consume::<Rc<Cell<f32>>>();
        let input = PageWheelInput::provide();
        rect()
            .width(Size::fill())
            .height(Size::fill())
            .vertical()
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(36.))
                    .on_press(move |_| input.forward(PrimaryList::Browse, -53., false)),
            )
            .child(
                ScrollArea::new()
                    .primary_list(PrimaryList::Browse)
                    .height(Size::px(100.))
                    .show_scrollbar(false)
                    .child(rect().height(Size::px(800.)))
                    .on_ctx(move |ctx| offset.set(ctx.corrected_y)),
            )
    }
    let (mut runner, offset) = freya_testing::TestingRunner::new(
        app,
        Size2D::new(320., 240.),
        |runner| runner.provide_root_context(|| Rc::new(Cell::new(0f32))),
        1.,
    );
    runner.poll_n(std::time::Duration::ZERO, 5);
    runner.click_cursor((16., 16.));
    runner.poll_n(std::time::Duration::ZERO, 5);
    assert_eq!(offset.get(), -53.);
}

#[test]
fn header_wheel_combines_input_only_for_the_current_page() {
    fn app() -> impl IntoElement {
        let input = PageWheelInput::provide();
        use_hook(|| {
            input.forward(PrimaryList::Browse, -53., true);
            input.forward(PrimaryList::Browse, -10., false);
            assert_eq!(input.0.peek().unwrap().delta, -63.);
            input.forward(PrimaryList::Wardrobe, 53., true);
            assert_eq!(input.0.peek().unwrap().delta, 53.);
            input.clear();
            assert!(input.0.peek().is_none());
        });
        rect()
    }
    let (mut runner, ()) =
        freya_testing::TestingRunner::new(app, Size2D::new(320., 240.), |_| (), 1.);
    runner.sync_and_update();
}

#[test]
fn being_within_the_slop_of_the_end_counts_as_the_bottom() {
    assert!(scrolled_to_bottom(1000., 300., -700.));
    assert!(scrolled_to_bottom(1000., 300., -699.));
    assert!(!scrolled_to_bottom(1000., 300., -600.));
    assert!(scrolled_to_bottom(200., 300., 0.));
}

#[test]
fn virtualized_builder_uses_the_initial_viewport_until_measured() {
    let sizes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let recorded = sizes.clone();
    let (mut runner, ()) = freya_testing::TestingRunner::new(
        move || {
            let recorded = recorded.clone();
            ScrollArea::new()
                .width(Size::px(280.))
                .height(Size::px(150.))
                .initial_viewport((300., 180.))
                .content(move |ctx| {
                    recorded.borrow_mut().push((ctx.viewport_w, ctx.viewport_h));
                    rect().height(Size::px(800.)).into_element()
                })
        },
        (400., 300.).into(),
        |_| (),
        1.,
    );
    runner.poll_n(std::time::Duration::ZERO, 4);
    let sizes = sizes.borrow();
    assert_eq!(sizes.first(), Some(&(300., 180.)));
    assert_eq!(sizes.last(), Some(&(280., 150.)));
}
