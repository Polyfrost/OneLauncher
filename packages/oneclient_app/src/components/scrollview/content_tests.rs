use super::*;

#[test]
fn scrolling_does_not_rerender_static_children_with_event_handlers() {
    use freya_testing::prelude::{PlatformEvent, TestingRunner, WheelEventName};

    #[derive(PartialEq)]
    struct TrackedRow {
        version: u32,
        on_press: EventHandler<()>,
    }

    impl Component for TrackedRow {
        fn render(&self) -> impl IntoElement {
            let (renders, observed_version, _) =
                use_consume::<(Rc<Cell<usize>>, Rc<Cell<u32>>, Rc<Cell<f32>>)>();
            renders.set(renders.get() + 1);
            observed_version.set(self.version);
            let on_press = self.on_press.clone();
            rect()
                .width(Size::fill())
                .height(Size::px(600.))
                .on_press(move |_| on_press.call(()))
        }
    }

    fn app() -> impl IntoElement {
        let (_, _, offset) = use_consume::<(Rc<Cell<usize>>, Rc<Cell<u32>>, Rc<Cell<f32>>)>();
        let version = use_consume::<State<u32>>();
        ScrollArea::new()
            .height(Size::px(120.))
            .on_ctx(move |ctx| offset.set(ctx.corrected_y))
            .child(TrackedRow {
                version: *version.read(),
                on_press: EventHandler::new(|()| {}),
            })
    }

    let (mut runner, ((renders, observed_version, offset), mut version)) = TestingRunner::new(
        app,
        Size2D::new(400., 240.),
        |runner| {
            let probes = runner.provide_root_context(|| {
                (
                    Rc::new(Cell::new(0usize)),
                    Rc::new(Cell::new(0u32)),
                    Rc::new(Cell::new(0f32)),
                )
            });
            let version = runner.provide_root_context(|| State::create(0u32));
            (probes, version)
        },
        1.,
    );
    runner.poll_n(Duration::ZERO, 5);
    let initial_renders = renders.get();
    assert!(initial_renders >= 1);
    assert_eq!(observed_version.get(), 0);

    let wheel = |source, delta_y| PlatformEvent::Wheel {
        name: WheelEventName::Wheel,
        source,
        phase: TouchPhase::Moved,
        scroll: (0., delta_y).into(),
        cursor: (100., 60.).into(),
    };
    runner.send_event(wheel(WheelSource::Line, -159.));
    for _ in 0..40 {
        runner.poll_n(Duration::from_millis(16), 1);
        if (offset.get() - (-159.)).abs() < 0.01 {
            break;
        }
    }
    assert_eq!(offset.get(), -159.);
    assert_eq!(renders.get(), initial_renders);

    runner.send_event(wheel(WheelSource::Pixel, -106.));
    runner.sync_and_update();
    assert_eq!(offset.get(), -212.);
    assert_eq!(renders.get(), initial_renders);

    runner.run_in(|| version.set(1));
    runner.sync_and_update();
    assert_eq!(renders.get(), initial_renders + 1);
    assert_eq!(observed_version.get(), 1);
}
