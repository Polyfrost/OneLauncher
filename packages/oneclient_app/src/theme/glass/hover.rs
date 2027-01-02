use std::time::Instant;

use freya::prelude::*;
use skia_safe::{Color4f, Paint, PaintStyle, Rect as SkRect, TileMode, gradient};

pub(super) type Cursor = State<Option<(f32, f32)>>;

pub(super) fn cursor_moved((old_x, old_y): (f32, f32), (x, y): (f32, f32)) -> bool {
    (x - old_x).powi(2) + (y - old_y).powi(2) >= 0.25
}

#[derive(PartialEq)]
pub(super) struct Reflection {
    pub cursor: Cursor,
    /// The option's side padding and width, for a light that covers all of it. `None` lights only
    /// the space inside the padding
    pub cover: Option<(f32, f32)>,
    pub outline: bool,
    /// The option under a dragged lens. The lens is then the only edge, so nothing lights up here
    pub over: State<Option<usize>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Light {
    x: f32,
    y: f32,
    alpha: f32,
}

impl Light {
    fn approach(self, goal: Self, dt: f32) -> Self {
        let follow = 1. - (-24. * dt).exp();
        let fade = 1. - (-16. * dt).exp();
        Self {
            x: self.x + (goal.x - self.x) * follow,
            y: self.y + (goal.y - self.y) * follow,
            alpha: self.alpha + (goal.alpha - self.alpha) * fade,
        }
    }

    fn settled(self, goal: Self) -> bool {
        (self.x - goal.x).abs() < 0.12
            && (self.y - goal.y).abs() < 0.12
            && (self.alpha - goal.alpha).abs() < 0.005
    }
}

impl Component for Reflection {
    fn render(&self) -> impl IntoElement {
        let light_theme = crate::theme::colors::is_light();
        let animate = crate::motion::use_animations_enabled();
        let dragging = self.over.read().is_some();
        let point = (*self.cursor.read()).filter(|_| !dragging);
        let mut pose = use_state(Light::default);
        let mut target = use_state(Light::default);
        let mut running = use_state(|| false);
        let ticker = use_hook(RenderingTicker::get);
        use_side_effect_with_deps(&(point, animate), move |&(point, animate)| {
            let current = *pose.peek();
            let goal = match point {
                Some((x, y)) => Light { x, y, alpha: 1. },
                None => Light {
                    alpha: 0.,
                    ..current
                },
            };
            target.set(goal);
            if !animate || current.settled(goal) {
                pose.set_if_modified(goal);
                return;
            }
            if current.alpha == 0. {
                pose.set(Light { alpha: 0., ..goal });
            }
            if *running.peek() {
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
                    let goal = *target.peek();
                    let dt = clock.correct_elapsed_duration(now - last).as_secs_f32();
                    last = now;
                    let next = pose.peek().approach(goal, dt);
                    if next.settled(goal) {
                        pose.set_if_modified(goal);
                        break;
                    }
                    pose.set(next);
                }
                running.set(false);
            });
        });
        let light = *pose.read();
        let outline = self.outline && !dragging;
        let (left, width) = self
            .cover
            .map_or((0., Size::fill()), |(pad, width)| (-pad, Size::px(width)));
        rect()
            .interactive(false)
            .position(Position::new_absolute().left(left).top(0.))
            .width(width)
            .height(Size::fill())
            .maybe(light.alpha > 0., |el| {
                el.background(RenderCallback::new(move |ctx: &mut FillRenderContext| {
                    let RenderTarget::Background { canvas, .. } = &ctx.target else {
                        return;
                    };
                    let (w, h) = (ctx.size.width, ctx.size.height);
                    if w <= 1. || h <= 1. {
                        return;
                    }
                    // Let the reflection fade completely before the tab boundary
                    let rx = (h * 0.95).min(w * 0.41);
                    let ry = h * 0.44;
                    let x = light.x.clamp(rx, w - rx);
                    let y = light.y.clamp(ry, h - ry);
                    let color = if light_theme {
                        Color::BLACK
                    } else {
                        Color::WHITE
                    };
                    let mut tint = Color4f::from(color);
                    tint.a = light.alpha * if light_theme { 0.09 } else { 0.20 };
                    let stops = [tint, Color4f::new(tint.r, tint.g, tint.b, 0.)];
                    let ramp = gradient::Gradient::new(
                        gradient::Colors::new(&stops, None, TileMode::Clamp, None),
                        gradient::Interpolation::default(),
                    );
                    let mut paint = Paint::default();
                    paint.set_shader(gradient::shaders::radial_gradient(
                        ((0., 0.), 1.),
                        &ramp,
                        None,
                    ));
                    let saved = canvas.save();
                    canvas.translate((x, y));
                    canvas.scale((rx, ry));
                    canvas.draw_circle((0., 0.), 1., &paint);
                    canvas.restore_to_count(saved);
                    if outline {
                        let shape = SkRect::from_xywh(0.5, 0.5, w - 1., h - 1.);
                        let radius = shape.height().min(shape.width()) / 2.;
                        let ink = |alpha: f32| {
                            let mut ink = Color4f::from(color);
                            ink.a = light.alpha * alpha;
                            Paint::new(ink, None)
                        };
                        let mut fill = ink(if light_theme { 0.05 } else { 0.07 });
                        fill.set_anti_alias(true);
                        canvas.draw_round_rect(shape, radius, radius, &fill);
                        let mut ring = ink(if light_theme { 0.30 } else { 0.34 });
                        ring.set_anti_alias(true)
                            .set_style(PaintStyle::Stroke)
                            .set_stroke_width(1.);
                        canvas.draw_round_rect(shape, radius, radius, &ring);
                    }
                }))
            })
    }
}
