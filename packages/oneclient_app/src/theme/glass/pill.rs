use std::{cell::RefCell, time::Instant};

use freya::{prelude::*, torin::geometry::Area};

use super::{GlassSurface, render_panel};

#[derive(Clone, Copy, Default, PartialEq)]
struct Slot {
    start: f32,
    end: f32,
    cross_start: f32,
    cross_end: f32,
}

impl Slot {
    fn at(area: Area, vertical: bool) -> Self {
        let (start, cross_start) = axis_coords(vertical, area.min_x(), area.min_y());
        let (end, cross_end) = axis_coords(vertical, area.max_x(), area.max_y());
        Self {
            start,
            end,
            cross_start,
            cross_end,
        }
    }

    fn relative_to(self, (along, cross): (f32, f32)) -> Self {
        Self {
            start: self.start - along,
            end: self.end - along,
            cross_start: self.cross_start - cross,
            cross_end: self.cross_end - cross,
        }
    }

    fn matches(self, other: Self) -> bool {
        const TOLERANCE: f32 = 0.25;
        (self.end > self.start) == (other.end > other.start)
            && (self.start - other.start).abs() <= TOLERANCE
            && (self.end - other.end).abs() <= TOLERANCE
            && (self.cross_start - other.cross_start).abs() <= TOLERANCE
            && (self.cross_end - other.cross_end).abs() <= TOLERANCE
    }

    fn center(self) -> f32 {
        (self.start + self.end) / 2.
    }
}

struct SlotLayout {
    slots: Vec<Slot>,
    revision: u64,
}

struct Measurements {
    slots: Vec<Option<Slot>>,
    origin: Option<(f32, f32)>,
    queued: bool,
}

fn edges_at(slots: &[Slot], x: f32) -> (f32, f32) {
    if slots.len() == 1 {
        return (slots[0].start, slots[0].end);
    }
    let center = x.clamp(slots[0].center(), slots[slots.len() - 1].center());
    let index = slots
        .partition_point(|slot| slot.center() < center)
        .clamp(1, slots.len() - 1);
    let (a, b) = (slots[index - 1], slots[index]);
    let t = (center - a.center()) / (b.center() - a.center());
    (
        a.start + (b.start - a.start) * t,
        a.end + (b.end - a.end) * t,
    )
}

#[derive(Clone, Copy)]
struct Drag {
    start: f32,
    option: usize,
    delta: Option<f32>,
    pointer_cross: f32,
}

/// Measure option bounds in the lens container, with window bounds for pointer events.
#[derive(Clone, Copy, PartialEq)]
pub struct PillTrack {
    layout: State<SlotLayout>,
    measurements: State<RefCell<Measurements>>,
    vertical: bool,
    viewport: State<Option<(f32, f32)>>,
    hover: State<RefCell<Vec<super::hover::Cursor>>>,
    drag: State<Option<Drag>>,
    /// Option under a dragged lens. Changes only when the lens crosses into another option,
    /// so labels can follow the drag without re-rendering on every pointer move.
    over: State<Option<usize>>,
}

pub fn use_pill_track(count: usize) -> PillTrack {
    use_track(count, false)
}

pub fn use_vertical_pill_track(count: usize) -> PillTrack {
    use_track(count, true)
}

fn use_track(count: usize, vertical: bool) -> PillTrack {
    let mut layout = use_state(|| SlotLayout {
        slots: vec![Slot::default(); count],
        revision: 0,
    });
    let measurements = use_state(|| {
        RefCell::new(Measurements {
            slots: vec![None; count],
            origin: None,
            queued: false,
        })
    });
    let hover = use_state(|| RefCell::new(Vec::new()));
    {
        let hover = hover.peek();
        let mut hover = hover.borrow_mut();
        hover.resize_with(count, || State::create(None));
    }
    if layout.peek().slots.len() != count {
        measurements.peek().borrow_mut().slots.resize(count, None);
        let mut layout = layout.write();
        layout.slots.resize(count, Slot::default());
        layout.revision = layout.revision.wrapping_add(1);
    }
    PillTrack {
        layout,
        measurements,
        vertical,
        viewport: use_state(|| None),
        hover,
        drag: use_state(|| None),
        over: use_state(|| None),
    }
}

fn nearest(slots: &[Option<Slot>], center: f32, viewport: Option<(f32, f32)>) -> Option<usize> {
    slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| slot.map(|slot| (index, slot)))
        .filter(|(_, slot)| {
            viewport.is_none_or(|(start, end)| {
                slot.end > slot.start && slot.end > start && slot.start < end
            })
        })
        .min_by(|(_, a), (_, b)| {
            (a.center() - center)
                .abs()
                .total_cmp(&(b.center() - center).abs())
        })
        .map(|(index, _)| index)
}

fn slots_ready(slots: &[Slot]) -> bool {
    !slots.is_empty()
        && slots.iter().all(|slot| slot.end > slot.start)
        && slots
            .windows(2)
            .all(|pair| pair[1].center() > pair[0].center())
}

impl PillTrack {
    pub fn viewport(self, rect: Rect) -> Rect {
        let mut viewport = self.viewport;
        rect.on_sized(move |event: Event<SizedEventData>| {
            let area = event.data().area;
            viewport.set_if_modified(Some((area.min_y(), area.max_y())));
        })
    }

    /// Whether `index` should look selected: the option under the lens while it is dragged,
    /// the real selection otherwise.
    pub fn highlights(self, index: usize, selected: bool) -> bool {
        (*self.over.read()).map_or(selected, |over| over == index)
    }

    pub(crate) fn indicator_ready(self) -> bool {
        slots_ready(&self.layout.read().slots)
    }

    fn measure(self, update: impl FnOnce(&mut Measurements) -> bool) {
        let measurements = self.measurements.peek();
        let mut measurements = measurements.borrow_mut();
        if !update(&mut measurements) || measurements.queued {
            return;
        }
        measurements.queued = true;

        // Freya dispatches separate size events for the origin and each option. Read the
        // final positions together so a track translation never looks like slot movement.
        spawn_in_window(async move {
            let Some(measurements) = self.measurements.try_peek() else {
                return;
            };
            let mut measurements = measurements.borrow_mut();
            measurements.queued = false;
            let Some(origin) = measurements.origin else {
                return;
            };
            let relative = |slot: &Option<Slot>| {
                slot.map_or_else(Slot::default, |slot| slot.relative_to(origin))
            };
            let mut layout = self.layout;
            let changed = layout
                .peek()
                .slots
                .iter()
                .zip(&measurements.slots)
                .any(|(old, slot)| !old.matches(relative(slot)));
            if changed {
                let mut layout = layout.write();
                for (old, slot) in layout.slots.iter_mut().zip(&measurements.slots) {
                    let slot = relative(slot);
                    if !old.matches(slot) {
                        *old = slot;
                    }
                }
                layout.revision = layout.revision.wrapping_add(1);
            }
        });
    }

    pub fn option(self, rect: Rect, index: usize, enabled: bool) -> Rect {
        let vertical = self.vertical;
        let mut drag = self.drag;
        let cursor = if enabled {
            self.hover.peek().borrow().get(index).copied()
        } else {
            None
        };
        rect.on_sized(move |event: Event<SizedEventData>| {
            self.measure(|measurements| {
                let bounds = Slot::at(event.area, vertical);
                measurements
                    .slots
                    .get_mut(index)
                    .is_some_and(|slot| slot.replace(bounds) != Some(bounds))
            });
        })
        .map(cursor, |el, mut cursor| {
            el.child(super::hover::Reflection { cursor })
                .on_pointer_move(move |event: Event<PointerEventData>| {
                    if matches!(event.data(), PointerEventData::Mouse(_)) {
                        let p = event.element_location();
                        let point = (p.x as f32, p.y as f32);
                        if cursor
                            .peek()
                            .is_none_or(|old| super::hover::cursor_moved(old, point))
                        {
                            cursor.set(Some(point));
                        }
                    }
                })
                .on_pointer_leave(move |_| cursor.set_if_modified(None))
                .on_pointer_down(move |event: Event<PointerEventData>| {
                    // Leave touch scrolling to the sidebar's scroll area.
                    if event.data().is_primary()
                        && (!vertical || matches!(event.data(), PointerEventData::Mouse(_)))
                    {
                        let point = event.global_location();
                        let (start, pointer_cross) =
                            axis_coords(vertical, point.x as f32, point.y as f32);
                        drag.set(Some(Drag {
                            start,
                            option: index,
                            delta: None,
                            pointer_cross,
                        }));
                        event.stop_propagation();
                    }
                })
        })
    }

    pub fn events(self, rect: Rect, mut select: impl FnMut(usize) + 'static) -> Rect {
        let mut drag = self.drag;
        let mut over = self.over;
        let measurements = self.measurements;
        let viewport = self.viewport;
        let vertical = self.vertical;
        rect.on_capture_global_pointer_move(move |event: Event<PointerEventData>| {
            let Some(mut held) = *drag.peek() else {
                return;
            };
            let point = event.global_location();
            let (along, cross) = axis_coords(vertical, point.x as f32, point.y as f32);
            let delta = along - held.start;
            let lateral = (cross - held.pointer_cross).abs();
            if held.delta.is_none() && lateral > 4. && lateral > delta.abs() {
                // Not a drag along the track, but still a click if it ends on the same option
                return;
            }
            if held.delta.is_some() || delta.abs() >= 4. {
                held.delta = Some(delta);
                held.pointer_cross = cross;
                drag.set(Some(held));
                let measurements = measurements.peek();
                let slots = &measurements.borrow().slots;
                let under = slots
                    .get(held.option)
                    .copied()
                    .flatten()
                    .and_then(|start| nearest(slots, start.center() + delta, *viewport.peek()));
                if *over.peek() != under {
                    over.set(under);
                }
                event.stop_propagation();
            }
        })
        .on_capture_global_pointer_up(move |event: Event<PointerEventData>| {
            if !event.data().is_primary() {
                return;
            }
            let Some(held) = *drag.peek() else {
                return;
            };
            if vertical && held.delta.is_some() {
                event.stop_propagation();
            }
            drag.set(None);
            if over.peek().is_some() {
                over.set(None);
            }
            let measurements = measurements.peek();
            let slots = &measurements.borrow().slots;
            let point = event.global_location();
            let (along, cross) = axis_coords(vertical, point.x as f32, point.y as f32);
            let Some(start) = slots.get(held.option).copied().flatten() else {
                return;
            };
            let cross_size = start.cross_end - start.cross_start;
            let tolerance = if vertical { 0. } else { cross_size / 2. };
            if cross < start.cross_start - tolerance || cross > start.cross_end + tolerance {
                return;
            }
            let viewport = *viewport.peek();
            if viewport.is_some_and(|(top, bottom)| along < top || along > bottom) {
                return;
            }
            // With one option every release is nearest to it, so it has to end on it
            if held.delta.is_some() && slots.len() > 1 {
                if let Some(index) = nearest(slots, start.center() + along - held.start, viewport) {
                    select(index);
                }
            } else if (start.start..=start.end).contains(&along) {
                select(held.option);
            }
        })
    }

    pub fn indicator(self, active: Option<usize>) -> Element {
        PillIndicator {
            track: self,
            active,
            snap_on_layout_change: false,
            opacity: 1.,
        }
        .into_element()
    }

    pub(crate) fn indicator_following_layout(self, active: Option<usize>, opacity: f32) -> Element {
        PillIndicator {
            track: self,
            active,
            snap_on_layout_change: true,
            opacity,
        }
        .into_element()
    }
}

fn axis_coords(vertical: bool, x: f32, y: f32) -> (f32, f32) {
    if vertical { (y, x) } else { (x, y) }
}

// Subscribe to pointer and spring frames inside the lens. The containing page can be
// expensive (Browse results and theme previews) and does not change as the lens moves.
#[derive(PartialEq)]
struct PillIndicator {
    track: PillTrack,
    active: Option<usize>,
    snap_on_layout_change: bool,
    opacity: f32,
}

impl Component for PillIndicator {
    fn render(&self) -> impl IntoElement {
        let theme = crate::theme::colors::active_theme();
        let animate = crate::motion::use_animations_enabled();
        let layout = self.track.layout.read();
        let slots = &layout.slots;
        let layout_revision = self.snap_on_layout_change.then_some(layout.revision);
        let active = self.active;
        let selected = slots.get(active.unwrap_or(0)).copied().unwrap_or_default();
        let cross_size = selected.cross_end - selected.cross_start;
        let held = (*self.track.drag.read()).filter(|drag| drag.option < slots.len());
        let ready = slots_ready(slots);
        let dragged = held.and_then(|held| {
            let delta = held.delta.filter(|_| ready)?;
            Some(edges_at(slots, slots[held.option].center() + delta))
        });
        let target = dragged.unwrap_or((selected.start, selected.end));
        // Pressing the lens itself lifts it at once; pressing another option only moves it.
        let raised = dragged.is_some() || held.is_some_and(|held| Some(held.option) == active);
        let (left, right, lift) = use_spring_edges(
            target,
            animate && ready,
            dragged.is_some(),
            raised,
            layout_revision,
        );
        let track = self.track;
        use_drop(move || {
            if let Some(measurements) = track.measurements.try_peek() {
                measurements.borrow_mut().origin = None;
            }
        });
        let container = rect()
            .opacity(self.opacity)
            .position(Position::new_absolute().left(0.).top(0.))
            // Keep the lens in the same paint layer after introducing the origin wrapper.
            .layer(Layer::Relative(-1))
            .width(Size::px(0.))
            .height(Size::px(0.))
            .interactive(false)
            .on_sized(move |event: Event<SizedEventData>| {
                let origin = axis_coords(track.vertical, event.area.min_x(), event.area.min_y());
                track.measure(|measurements| measurements.origin.replace(origin) != Some(origin));
            });
        if ready && self.opacity > 0. && (active.is_some() || held.is_some()) {
            let center = (left + right) * 0.5;
            // Unequal labels resize naturally along the row; only elastic strain changes height.
            let (base_start, base_end) = edges_at(slots, center);
            let resting_size = base_end - base_start;
            let size = (right - left).clamp(resting_size * 0.73, resting_size * 1.38);
            let start = (center - size * 0.5).max(slots[0].start - 2.);
            let end = (center + size * 0.5).min(slots[slots.len() - 1].end + 2.);
            let vertical = self.track.vertical;
            let cross_scale = if vertical {
                // A vertical rail is already wide, so stretch primarily along the drag.
                1. + 0.02 * lift
            } else {
                let strain = ((size / resting_size - 1.) * 0.40).clamp(-0.09, 0.13);
                (1. - strain) * (1. + 0.05 * lift)
            };
            let cross_start = selected.cross_start + cross_size * (1. - cross_scale) * 0.5;
            let (x, y) = axis_coords(vertical, start, cross_start);
            let (width, height) =
                axis_coords(vertical, (end - start).max(1.), cross_size * cross_scale);
            let origin = self.track.measurements.peek().borrow().origin;
            let finger = held.and_then(|held| {
                let (along, cross) = origin?;
                Some(axis_coords(
                    vertical,
                    held.start + held.delta? - along - start,
                    held.pointer_cross - cross - cross_start,
                ))
            });
            let light = theme.colors.light;
            let (resting, clear) = if light { (142., 78.) } else { (78., 50.) };
            let alpha = (resting + (clear - resting) * lift.clamp(0., 1.)) as u8;
            let tint = if light {
                Color::from_argb(alpha, 255, 255, 255)
            } else {
                Color::from_argb(alpha, 108, 114, 128)
            };
            container.child(render_panel(
                rect()
                    .position(Position::new_absolute().left(x).top(y))
                    .width(Size::px(width))
                    .height(Size::px(height))
                    .interactive(false),
                &theme,
                height.min(width) / 2.,
                tint,
                GlassSurface::Selector {
                    light,
                    lift,
                    finger,
                },
            ))
        } else {
            container
        }
    }
}

#[derive(Clone, Copy)]
struct Edge {
    position: f32,
    velocity: f32,
}

impl Edge {
    fn at(position: f32) -> Self {
        Self {
            position,
            velocity: 0.,
        }
    }

    fn follow(&mut self, goal: f32, omega: f32, damping: f32, dt: f32) {
        let decay = omega * damping;
        let frequency = omega * (1. - damping * damping).sqrt();
        let displacement = self.position - goal;
        let slope = (self.velocity + decay * displacement) / frequency;
        let (sin, cos) = (frequency * dt).sin_cos();
        let envelope = (-decay * dt).exp();
        let offset = displacement * cos + slope * sin;
        self.position = goal + envelope * offset;
        self.velocity =
            envelope * (frequency * (-displacement * sin + slope * cos) - decay * offset);
    }

    fn close(self, goal: f32) -> bool {
        (self.position - goal).abs() < 0.12 && self.velocity.abs() < 3.
    }
}

fn step_edges(pose: &mut (Edge, Edge), goal: Goal, dt: f32) {
    // Keep a click nearly rigid. A dragged leading edge can pull ahead of the trailing edge.
    let (fast, slow, damping) = if goal.holding {
        (63., 29., 0.77)
    } else {
        (34., 32., 0.96)
    };
    pose.0.follow(
        goal.edges.0,
        if goal.forward { slow } else { fast },
        damping,
        dt,
    );
    pose.1.follow(
        goal.edges.1,
        if goal.forward { fast } else { slow },
        damping,
        dt,
    );
}

#[derive(Clone, Copy)]
struct Goal {
    edges: (f32, f32),
    forward: bool,
    holding: bool,
    animate: bool,
    layout_revision: Option<u64>,
}

impl Goal {
    fn can_animate_to(self, animate: bool, layout_revision: Option<u64>) -> bool {
        animate && self.layout_revision == layout_revision
    }
}

fn level(raised: bool) -> f32 {
    if raised { 1. } else { 0. }
}

fn lift_settled(lift: Edge, goal: f32) -> bool {
    (lift.position - goal).abs() < 0.01 && lift.velocity.abs() < 0.2
}

/// The same springs follow the pointer and settle onto the selection. Retargets keep velocity.
/// The third value is the lens lift, eased between 0 (resting) and 1 (held).
fn use_spring_edges(
    target: (f32, f32),
    animate: bool,
    holding: bool,
    raised: bool,
    layout_revision: Option<u64>,
) -> (f32, f32, f32) {
    let ticker = use_hook(RenderingTicker::get);
    let mut pose = use_state(|| (Edge::at(target.0), Edge::at(target.1)));
    let mut lift = use_state(|| Edge::at(level(raised)));
    let mut lift_goal = use_state(|| level(raised));
    let mut current = use_state(|| Goal {
        edges: target,
        forward: true,
        holding,
        animate,
        layout_revision,
    });
    let mut running = use_state(|| false);

    use_side_effect_with_deps(
        &(target, holding, animate, raised, layout_revision),
        move |&(target, holding, animate, raised, layout_revision)| {
            let previous = *current.peek();
            let shift = target.0 + target.1 - previous.edges.0 - previous.edges.1;
            let forward = if shift.abs() > 0.01 {
                shift > 0.
            } else {
                previous.forward
            };
            current.set(Goal {
                edges: target,
                forward,
                holding,
                animate,
                layout_revision,
            });
            let raise = level(raised);
            if *lift_goal.peek() != raise {
                lift_goal.set(raise);
            }
            if !previous.can_animate_to(animate, layout_revision)
                || pose.peek().1.position <= pose.peek().0.position
            {
                pose.set((Edge::at(target.0), Edge::at(target.1)));
                lift.set(Edge::at(raise));
                return;
            }
            if *running.peek()
                || (pose.peek().0.close(target.0)
                    && pose.peek().1.close(target.1)
                    && lift_settled(*lift.peek(), raise))
            {
                return;
            }
            running.set(true);
            let ticker = ticker.clone();
            spawn(async move {
                let window = Platform::get().current_window();
                let clock = AnimationClock::get();
                let mut last = Instant::now();
                loop {
                    window.request_redraw();
                    ticker.tick().await;
                    let now = Instant::now();
                    let dt = clock.correct_elapsed_duration(now - last).as_secs_f32();
                    last = now;
                    let goal = *current.peek();
                    let raise = *lift_goal.peek();
                    let (start, end) = goal.edges;
                    let mut next = *pose.peek();
                    step_edges(&mut next, goal, dt);
                    let mut raised = *lift.peek();
                    raised.follow(raise, 30., 0.9, dt);
                    if !goal.animate
                        || (next.0.close(start) && next.1.close(end) && lift_settled(raised, raise))
                    {
                        pose.set((Edge::at(start), Edge::at(end)));
                        lift.set(Edge::at(raise));
                        break;
                    }
                    pose.set(next);
                    lift.set(raised);
                }
                running.set(false);
            });
        },
    );

    let (left, right) = *pose.read();
    // Fresh measurements are already in the new coordinate space. Draw them
    // immediately, before the side effect resets the spring's stored pose.
    if current.peek().can_animate_to(animate, layout_revision) && right.position > left.position {
        (left.position, right.position, lift.read().position)
    } else {
        (target.0, target.1, level(raised))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_translation_preserves_relative_slots_on_both_axes() {
        let first = Area::new((106., 207.).into(), (50., 30.).into());
        let translated = Area::new((146., 127.).into(), first.size);
        for vertical in [false, true] {
            let relative = Slot::at(first, vertical).relative_to(axis_coords(vertical, 100., 200.));
            let moved =
                Slot::at(translated, vertical).relative_to(axis_coords(vertical, 140., 120.));
            let (start, cross_start) = axis_coords(vertical, 6., 7.);
            let (end, cross_end) = axis_coords(vertical, 56., 37.);
            assert!(relative.matches(Slot {
                start,
                end,
                cross_start,
                cross_end
            }));
            assert!(relative.matches(moved));
        }
    }

    #[test]
    fn slot_tolerance_ignores_jitter_but_keeps_real_resizes() {
        let slot = Slot {
            start: 10.,
            end: 42.,
            cross_start: 5.,
            cross_end: 37.,
        };
        assert!(slot.matches(Slot {
            start: 10.25,
            cross_end: 36.8,
            ..slot
        }));
        assert!(!slot.matches(Slot { end: 42.26, ..slot }));
        assert!(!slot.matches(Slot {
            cross_start: 4.7,
            ..slot
        }));
        assert!(!Slot::default().matches(Slot {
            end: 0.2,
            ..Slot::default()
        }));
    }

    #[test]
    fn scrolling_the_padded_track_keeps_the_same_layout_revision() {
        use freya_testing::TestingRunner;
        use std::{cell::Cell, rc::Rc, time::Duration};

        let measured = Rc::new(Cell::new(None::<PillTrack>));
        let sample = measured.clone();
        let (mut runner, ()) = TestingRunner::new(
            move || {
                crate::hooks::use_provide_station(crate::state::AppState::default);
                let track = use_vertical_pill_track(2);
                sample.set(Some(track));
                let mut step = use_state(|| 0);
                let step_now = step();
                rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .on_pointer_down(move |_: Event<PointerEventData>| step.set(step_now + 1))
                    .child(
                        rect().offset_y(if step_now > 0 { -12. } else { 0. }).child(
                            rect()
                                .vertical()
                                .width(Size::px(100.))
                                .padding(10.)
                                .child(track.indicator(Some(0)))
                                .child(rect().vertical().width(Size::fill()).children((0..2).map(
                                    |index| {
                                        track
                                            .option(
                                                rect().width(Size::fill()).height(Size::px(
                                                    if step_now > 1 { 30. } else { 20. },
                                                )),
                                                index,
                                                false,
                                            )
                                            .into_element()
                                    },
                                ))),
                        ),
                    )
            },
            (220., 180.).into(),
            |_| (),
            1.,
        );
        runner.poll_n(Duration::ZERO, 8);
        let track = measured.get().unwrap();
        let snapshot = || {
            let layout = track.layout.peek();
            let origin = track.measurements.peek().borrow().origin.unwrap();
            (layout.revision, layout.slots[0], origin)
        };
        let (revision, first, origin) = snapshot();
        assert!(first.matches(Slot {
            start: 0.,
            end: 20.,
            cross_start: 0.,
            cross_end: 80.,
        }));

        runner.press_cursor((160., 120.));
        runner.release_cursor((160., 120.));
        runner.poll_n(Duration::ZERO, 8);
        let (translated_revision, translated, moved_origin) = snapshot();
        assert_eq!(translated_revision, revision);
        assert!(translated.matches(first));
        assert_eq!(moved_origin.0, origin.0 - 12.);

        runner.press_cursor((160., 120.));
        runner.release_cursor((160., 120.));
        runner.poll_n(Duration::ZERO, 8);
        let (resized_revision, resized, _) = snapshot();
        assert!(resized_revision > revision);
        assert_eq!(resized.end - resized.start, 30.);
    }

    #[test]
    fn a_small_sideways_slip_still_clicks() {
        use freya_testing::TestingRunner;
        use std::{cell::Cell, rc::Rc, time::Duration};

        let selected = Rc::new(Cell::new(None));
        let sample = selected.clone();
        let (mut runner, ()) = TestingRunner::new(
            move || {
                crate::hooks::use_provide_station(crate::state::AppState::default);
                let track = use_vertical_pill_track(2);
                let sample = sample.clone();
                track
                    .events(rect().width(Size::px(100.)), move |index| {
                        sample.set(Some(index));
                    })
                    .children((0..2).map(|index| {
                        let option = rect().width(Size::fill()).height(Size::px(20.));
                        track.option(option, index, true).into_element()
                    }))
            },
            (220., 180.).into(),
            |_| (),
            1.,
        );
        runner.poll_n(Duration::ZERO, 8);

        for (release, expected) in [((58., 31.), Some(1)), ((160., 31.), None)] {
            selected.set(None);
            runner.move_cursor((50., 30.));
            runner.press_cursor((50., 30.));
            runner.move_cursor(release);
            runner.release_cursor(release);
            runner.poll_n(Duration::ZERO, 2);
            assert_eq!(selected.get(), expected);
        }
    }

    #[test]
    fn dragging_off_a_lone_option_does_not_click_it() {
        use freya_testing::TestingRunner;
        use std::{cell::Cell, rc::Rc, time::Duration};

        let clicks = Rc::new(Cell::new(0));
        let sample = clicks.clone();
        let (mut runner, ()) = TestingRunner::new(
            move || {
                crate::hooks::use_provide_station(crate::state::AppState::default);
                let track = use_vertical_pill_track(1);
                let sample = sample.clone();
                rect().padding(Gaps::new(100., 0., 0., 0.)).child(
                    track
                        .events(rect().width(Size::px(100.)), move |_| {
                            sample.set(sample.get() + 1);
                        })
                        .child(track.option(
                            rect().width(Size::fill()).height(Size::px(30.)),
                            0,
                            true,
                        )),
                )
            },
            (220., 180.).into(),
            |_| (),
            1.,
        );
        runner.poll_n(Duration::ZERO, 8);

        for (release, expected) in [((50., 20.), 0), ((50., 125.), 1)] {
            runner.move_cursor((50., 115.));
            runner.press_cursor((50., 115.));
            runner.move_cursor(release);
            runner.release_cursor(release);
            runner.poll_n(Duration::ZERO, 2);
            assert_eq!(clicks.get(), expected);
        }
    }

    #[test]
    fn navbar_geometry_changes_snap_but_selection_changes_animate() {
        let previous = Goal {
            edges: (10., 50.),
            forward: true,
            holding: false,
            animate: true,
            layout_revision: Some(7),
        };
        assert!(previous.can_animate_to(true, Some(7)));
        assert!(!previous.can_animate_to(true, Some(8)));
        assert!(!previous.can_animate_to(false, Some(7)));
    }

    #[test]
    fn a_single_remaining_option_has_fixed_edges() {
        let slot = Slot {
            start: 10.,
            end: 50.,
            ..Slot::default()
        };
        for pointer in [-20., 30., 100.] {
            assert_eq!(edges_at(&[slot], pointer), (10., 50.));
        }
    }

    #[test]
    fn vertical_release_excludes_tabs_outside_the_scroll_view() {
        let slots = [0., 34., 68.].map(|start| {
            Some(Slot {
                start,
                end: start + 32.,
                cross_start: 20.,
                cross_end: 160.,
            })
        });
        let viewport = Some((33., 104.));

        assert_eq!(nearest(&slots, 28., viewport), Some(1));
        assert_eq!(nearest(&slots, 90., viewport), Some(2));
        assert_eq!(nearest(&slots, 28., None), Some(0));
        assert_eq!(axis_coords(true, 20., 34.), (34., 20.));
    }

    #[test]
    fn taps_stay_composed_and_drag_release_settles_from_either_direction() {
        for travel in [-180., 180.] {
            for holding in [false, true] {
                let mut pose = (Edge::at(0.), Edge::at(90.));
                let mut goal = Goal {
                    edges: (travel, travel + 90.),
                    forward: travel > 0.,
                    holding,
                    animate: true,
                    layout_revision: None,
                };
                let mut strain = 0_f32;
                for _ in 0..8 {
                    step_edges(&mut pose, goal, 1. / 120.);
                    strain = strain.max((pose.1.position - pose.0.position - 90.).abs());
                }
                if holding {
                    assert!(strain > 20.);
                } else {
                    assert!(strain < 7.);
                }
                goal.holding = false;
                for _ in 0..100 {
                    step_edges(&mut pose, goal, 1. / 120.);
                    if !holding {
                        assert!((pose.0.position * travel.signum()) <= travel.abs() + 0.1);
                    }
                }
                assert!(pose.0.close(travel) && pose.1.close(travel + 90.));
            }
        }
    }
}
