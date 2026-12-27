//! Backdrop optics for floating PolyGlass surfaces.
use freya::prelude::*;
use skia_safe::canvas::SaveLayerRec;
use skia_safe::runtime_effect::RuntimeShaderBuilder;
use skia_safe::{
    Color4f, ImageFilter, Paint, Rect as SkRect, RuntimeEffect, TileMode, image_filters,
};
use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
};

use super::Theme;
mod hover;
mod pill;
pub use pill::{PillTrack, use_pill_track, use_vertical_pill_track};

const BEVEL_WIDTH: f32 = 19.;
const REFRACTION: f32 = 1.8;
const DISPERSION: f32 = 0.065;
const BACKDROP_BLUR: f32 = 0.8;
/// Radius that reads as a capsule on any single-line control and as a soft rectangle on
/// anything taller, so PolyGlass controls share the bar's shape without turning into ovals.
const CONTROL_RADIUS: f32 = 18.;
const NAV_LIGHT_TINT_ALPHA: u8 = 105;
const NAV_BLUR: f32 = 1.1;

#[derive(Clone, Copy, PartialEq)]
enum GlassSurface {
    Panel {
        light: bool,
        blur: f32,
        navigation_backing: bool,
    },
    /// `lift` is 0 at rest and 1 while the lens is held: a held lens clears and bends more.
    Selector {
        light: bool,
        lift: f32,
        finger: Option<(f32, f32)>,
    },
}

const FILTER_CACHE_CAPACITY: usize = 48;

#[derive(Clone, Copy, PartialEq)]
struct FilterKey {
    size: (f32, f32),
    radius: f32,
    tint: Color,
    surface: GlassSurface,
}

impl FilterKey {
    fn new(w: f32, h: f32, radius: f32, tint: Color, surface: GlassSurface) -> Self {
        let quarter_px = |value: f32| (value * 4.).round() * 0.25;
        let size = (quarter_px(w), quarter_px(h));
        let surface = match surface {
            GlassSurface::Selector {
                light,
                lift,
                finger,
            } => GlassSurface::Selector {
                light,
                lift: (lift.clamp(0., 1.) * 64.).round() / 64.,
                finger: finger.map(|(x, y)| ((x * 2.).round() * 0.5, (y * 2.).round() * 0.5)),
            },
            panel => panel,
        };
        Self {
            size,
            radius: quarter_px(radius).min(size.0.min(size.1) * 0.5),
            tint,
            surface,
        }
    }
}

thread_local! {
    static LENS: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
    static FILTERS: RefCell<VecDeque<(FilterKey, Option<ImageFilter>)>> = const {
        RefCell::new(VecDeque::new())
    };
}

fn cached_filter(key: FilterKey) -> Option<ImageFilter> {
    FILTERS.with_borrow_mut(|filters| {
        if let Some(index) = filters.iter().position(|(cached, _)| *cached == key) {
            let entry = filters.remove(index).unwrap();
            let filter = entry.1.clone();
            filters.push_front(entry);
            return filter;
        }

        let (w, h) = key.size;
        let filter = lens(w, h, key.radius, Color4f::from(key.tint), key.surface);
        if filters.len() == FILTER_CACHE_CAPACITY {
            filters.pop_back();
        }
        filters.push_front((key, filter.clone()));
        filter
    })
}

/// Corners for buttons, fields and menu triggers: the capsule in PolyGlass, and the theme's
/// own `fallback` radius everywhere else.
pub fn control_radius(fallback: f32) -> CornerRadius {
    if super::colors::active_theme().liquid_glass {
        CornerRadius::new_all(CONTROL_RADIUS)
    } else {
        super::rounded(fallback)
    }
}

/// Recessed well a selector lens slides in. It carries no outline of its own, so the lens
/// contour is the only edge drawn inside it.
pub fn track_fill() -> Color {
    if super::colors::is_light() {
        super::colors::component_bg().with_a(130)
    } else {
        super::colors::ghost_overlay_hover()
    }
}

/// Content sits on the already-diffused page art. A translucent face and a single
/// directional hairline give it depth without a separate backdrop filter per row.
pub fn content(rect: Rect, fill: Color, radius: f32) -> Rect {
    use skia_safe::{PaintStyle, gradient};
    let light = super::colors::is_light();
    let fill = Paint::new(
        Color4f::from(fill.with_a(if light { 164 } else { 152 })),
        None,
    );
    let stops = [
        Color4f::from(Color::WHITE.with_a(if light { 175 } else { 68 })),
        Color4f::from(Color::WHITE.with_a(if light { 38 } else { 8 })),
        Color4f::from(Color::BLACK.with_a(if light { 36 } else { 58 })),
    ];
    let mut rim = Paint::default();
    rim.set_anti_alias(true)
        .set_style(PaintStyle::Stroke)
        .set_stroke_width(1.);
    let mut cached_size = (0., 0.);
    rect.corner_radius(CornerRadius::new_all(radius))
        .background(RenderCallback::new(move |ctx: &mut FillRenderContext| {
            let RenderTarget::Background { canvas, .. } = &ctx.target else {
                return;
            };
            let (w, h) = (ctx.size.width, ctx.size.height);
            if w <= 1. || h <= 1. {
                return;
            }
            if cached_size != (w, h) {
                let ramp = gradient::Gradient::new(
                    gradient::Colors::new(&stops, Some(&[0., 0.45, 1.]), TileMode::Clamp, None),
                    gradient::Interpolation::default(),
                );
                rim.set_shader(gradient::shaders::linear_gradient(
                    ((w * 0.25, 0.), (w * 0.75, h)),
                    &ramp,
                    None,
                ));
                cached_size = (w, h);
            }
            canvas.draw_round_rect(SkRect::from_wh(w, h), radius, radius, &fill);
            let edge = SkRect::from_ltrb(0.5, 0.5, w - 0.5, h - 0.5);
            canvas.draw_round_rect(edge, radius - 0.5, radius - 0.5, &rim);
        }))
}

/// A control lying on a picture. Dark in both PolyGlass looks, since the picture decides what reads
/// on it, so its icons stay white.
pub fn on_media(rect: Rect, radius: f32) -> Rect {
    content(rect, Color::from_rgb(38, 41, 50), radius)
}

pub fn panel(rect: Rect, theme: &Theme, radius: f32, tint: Color) -> Rect {
    panel_with_blur(rect, theme, radius, tint, BACKDROP_BLUR)
}

/// Blur under the large workspace dialogs
const WORKSPACE_BLUR: f32 = 8.;
/// Blur under small dialogs and menus
const POPUP_BLUR: f32 = 8.;

/// Diffuse the page behind large dialogs so background text cannot compete with their controls.
pub fn workspace_panel(rect: Rect, theme: &Theme, radius: f32, tint: Color) -> Rect {
    panel_with_blur(rect, theme, radius, tint, WORKSPACE_BLUR)
}

/// Dense glass for small dialogs and menus where fine text sits over busy artwork.
pub fn popup_panel(rect: Rect, radius: f32, fallback: Color) -> Rect {
    let theme = super::colors::active_theme();
    if theme.liquid_glass {
        let tint =
            super::colors::page_elevated().with_a(if theme.colors.light { 226 } else { 212 });
        panel_with_blur(rect, &theme, super::rounded_px(radius), tint, POPUP_BLUR)
    } else {
        rect.corner_radius(super::rounded(radius))
            .background(fallback)
    }
}

pub fn navigation_panel(rect: Rect, theme: &Theme, radius: f32) -> Rect {
    if !theme.colors.light {
        return panel_with_blur(
            rect,
            theme,
            radius,
            super::colors::page().with_a(108),
            NAV_BLUR,
        );
    }
    render_panel(
        rect,
        theme,
        radius,
        Color::WHITE.with_a(NAV_LIGHT_TINT_ALPHA),
        GlassSurface::Panel {
            light: true,
            blur: NAV_BLUR,
            navigation_backing: true,
        },
    )
}

fn panel_with_blur(rect: Rect, theme: &Theme, radius: f32, tint: Color, blur: f32) -> Rect {
    render_panel(
        rect,
        theme,
        radius,
        tint,
        GlassSurface::Panel {
            light: theme.colors.light,
            blur,
            navigation_backing: false,
        },
    )
}

fn render_panel(
    rect: Rect,
    theme: &Theme,
    radius: f32,
    tint: Color,
    surface: GlassSurface,
) -> Rect {
    if !theme.liquid_glass {
        return rect.background(tint);
    }

    // Cache the filter across renders. Its input is the live backdrop on each draw.
    rect.corner_radius(CornerRadius::new_all(radius))
        .background(RenderCallback::new(move |ctx: &mut FillRenderContext| {
            let RenderTarget::Background { canvas, .. } = &ctx.target else {
                return;
            };
            let (w, h) = (ctx.size.width, ctx.size.height);
            if w <= 1. || h <= 1. {
                return;
            }
            let area = SkRect::from_wh(w, h);
            let radius = radius.min(w.min(h) * 0.5);
            let key = FilterKey::new(w, h, radius, tint, surface);
            let moving = matches!(
                key.surface,
                GlassSurface::Selector { lift, finger, .. } if lift > 0. || finger.is_some()
            );
            let filter = if moving {
                lens(w, h, key.radius, Color4f::from(tint), key.surface)
            } else {
                cached_filter(key)
            };
            if let Some(filter) = filter {
                let layer =
                    canvas.save_layer(&SaveLayerRec::default().bounds(&area).backdrop(&filter));
                canvas.restore_to_count(layer);
            } else {
                canvas.draw_rect(area, &Paint::new(Color4f::from(tint), None));
            }
        }))
}

fn lens(w: f32, h: f32, radius: f32, tint: Color4f, surface: GlassSurface) -> Option<ImageFilter> {
    let effect = LENS.with(|effect| {
        effect
            .get_or_init(|| {
                RuntimeEffect::make_for_shader(include_str!("liquid_glass.sksl"), None)
                    .inspect_err(|error| tracing::error!("Could not compile PolyGlass: {error}"))
                    .ok()
            })
            .clone()
    })?;
    let mut builder = RuntimeShaderBuilder::new(effect);
    let (band, refraction, dispersion, blur, finger) = match surface {
        GlassSurface::Panel { blur, .. } => (
            BEVEL_WIDTH.min(h.min(w) * 0.30),
            REFRACTION,
            DISPERSION,
            blur,
            None,
        ),
        // The bar or track already diffuses the scene. Keep small details for the moving lens.
        GlassSurface::Selector { lift, finger, .. } => (
            h.min(w) * 0.30,
            1.9 + 0.4 * lift.clamp(0., 1.),
            0.035,
            0.,
            finger,
        ),
    };
    builder.set_uniform_float("size", &[w, h]).ok()?;
    builder.set_uniform_float("radius", &[radius]).ok()?;
    builder.set_uniform_float("band", &[band]).ok()?;
    let ink = match surface {
        GlassSurface::Panel { light: true, .. } => -1.,
        GlassSurface::Panel { light: false, .. } => 1.,
        GlassSurface::Selector { .. } => 0.,
    };
    builder.set_uniform_float("ink", &[ink]).ok()?;
    let navigation_backing = matches!(
        surface,
        GlassSurface::Panel {
            navigation_backing: true,
            ..
        }
    );
    builder
        .set_uniform_float("navbarBacking", &[if navigation_backing { 1. } else { 0. }])
        .ok()?;
    // Highlight and shade strength of the one edge hairline. A white line vanishes on pale
    // surfaces, so light themes lean on the shade to keep the shape defined.
    let (contour, vibrance) = match surface {
        GlassSurface::Panel {
            navigation_backing: true,
            ..
        } => ([0.94, 0.18], 0.83),
        GlassSurface::Panel { light: true, .. } => ([0.74, 0.11], 1.42),
        GlassSurface::Panel { light: false, .. } => ([0.36, 0.], 1.14),
        GlassSurface::Selector { light: true, .. } => ([0.75, 0.14], 1.),
        GlassSurface::Selector { light: false, .. } => ([0.40, 0.], 1.),
    };
    builder.set_uniform_float("contour", &contour).ok()?;
    builder.set_uniform_float("vibrance", &[vibrance]).ok()?;
    builder
        .set_uniform_float("refraction", &[refraction])
        .ok()?;
    builder
        .set_uniform_float("dispersion", &[dispersion])
        .ok()?;
    builder
        .set_uniform_float("tint", &[tint.r, tint.g, tint.b, tint.a])
        .ok()?;
    let finger = finger.map_or([0., 0., 0.], |(x, y)| [x, y, 1.]);
    builder.set_uniform_float("finger", &finger).ok()?;
    let blur = if blur > 0. {
        image_filters::blur((blur, blur), TileMode::Clamp, None, None)
    } else {
        None
    };
    image_filters::runtime_shader_with_options(
        &builder,
        band * refraction * (1. + dispersion),
        "backdrop",
        blur,
        false,
    )
}
