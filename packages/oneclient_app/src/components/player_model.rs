use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use freya::engine::prelude::{SkData, SkImage, SkRect};
use freya::prelude::*;
use oneclient_polyplus::api;
use oneclient_polyplus::colors::{AURA_SLOT, Palette};
use plusrenderer::animation::Loop;
use plusrenderer::build::Buffers;
use plusrenderer::effects::{
    CORNER_FLOATS, QUAD_BLEND, QUAD_COLOR, QUAD_CORNERS, QUAD_FLOATS, QUAD_TEXTURE, View,
};
use plusrenderer::pet::Archetype;
use plusrenderer::scene::{
    FrameError, FrameSections, NEUTRAL_SIGNALS, PREVIEW_WEARER, WEARER_INPUT_EXTRA,
};
use plusrenderer::signals::SIGNAL_COUNT;
use plusrenderer::{Affine, Arms, BodySlot, Camera, Scene, bundle};
use skia_safe::vertices::VertexMode;
use skia_safe::{
    AlphaType, BlendMode, Canvas, ColorType, Data, FilterMode, ImageInfo, Matrix, MipmapMode,
    Paint, Point, RuntimeEffect, SamplingOptions, Surface, TileMode, Vertices, images, surfaces,
};

use super::cosmetic_bundle::{CosmeticBundle, EngineAsset, Pixels};
use super::skin_editor::{FaceHit, Gear, Preview, Stroke};
use crate::hooks::use_player_skin;

const PLAYER: usize = 0;
const CAPE: usize = 1;
const COSMETIC_FRAME_SECONDS: f32 = 0.2;
const FIRST_COSMETIC: usize = 2;
const CAM_DIST: f32 = 52.;
/// How far the scroll wheel may pull the camera out or push it in
const WHEEL_ZOOM_RANGE: (f32, f32) = (0.7, 3.0);
const WHEEL_ZOOM_SPEED: f32 = 0.002;
const MODEL_CENTER_Y: f32 = 16.;
const DRAG_SENSITIVITY: f32 = 0.01;
const PITCH_LIMIT: f32 = 1.3;
// Every animated frame repaints the whole window, so cosmetics animate slower than the display.
const ANIMATION_FRAME: Duration = Duration::from_millis(33);
const EMOTE_PAUSE: f32 = 1.;
/// The field of view `Scene::build` projects with
const FOV_Y_DEG: f32 = 45.;
const PIXELS_PER_BLOCK: f32 = 16.;
/// Where the game floats a name, and how big its pixels are, in model units
const NAME_Y: f32 = 39.;
const NAME_PIXEL: f32 = 0.43;
/// Moves the camera back and up so a worn nameplate fits above the head
const NAMEPLATE_FRAMING: (f32, f32) = (1.15, 2.);
const SOLO_MARGIN: f32 = 1.1;
/// When a still shows an emote, unless it ends sooner
const STILL_SECONDS: f32 = 1.;
const MAX_EFFECT_QUADS: usize = 4096;

#[derive(PartialEq, Clone)]
pub struct PlayerModel {
    editor: Option<Preview>,
    uuid: String,
    width: Size,
    height: Size,
    yaw: f32,
    pitch: f32,
    skin: Option<(Bytes, bool)>,
    cape: Option<Bytes>,
    cape_glow: Option<Bytes>,
    cosmetics: Vec<(api::BodySlot, CosmeticBundle)>,
    emote: Option<CosmeticBundle>,
    particle_color: Option<i32>,
    zoom: f32,
    focus_y: f32,
    draggable: bool,
    solo: bool,
}

impl PlayerModel {
    pub fn new(uuid: impl Into<String>) -> Self {
        Self {
            editor: None,
            uuid: uuid.into(),
            width: Size::fill(),
            height: Size::fill(),
            yaw: 0.5,
            pitch: -0.1,
            skin: None,
            cape: None,
            cape_glow: None,
            cosmetics: Vec::new(),
            emote: None,
            particle_color: None,
            zoom: 1.0,
            focus_y: 0.0,
            draggable: true,
            solo: false,
        }
    }

    pub(crate) fn editor(mut self, editor: Option<Preview>) -> Self {
        self.editor = editor;
        self
    }

    pub fn skin(mut self, skin: Option<(Bytes, bool)>) -> Self {
        self.skin = skin;
        self
    }

    pub fn zoom(mut self, zoom: f32) -> Self {
        self.zoom = zoom;
        self
    }

    pub fn draggable(mut self, draggable: bool) -> Self {
        self.draggable = draggable;
        self
    }

    /// Draws the cosmetics alone, framed to fit
    pub fn solo(mut self, solo: bool) -> Self {
        self.solo = solo;
        self
    }

    pub fn focus_y(mut self, focus_y: f32) -> Self {
        self.focus_y = focus_y;
        self
    }

    pub fn cape(mut self, cape: Option<Bytes>) -> Self {
        self.cape = cape;
        self
    }

    pub fn cape_glow(mut self, glow: Option<Bytes>) -> Self {
        self.cape_glow = glow;
        self
    }

    pub fn cosmetics(mut self, cosmetics: Vec<(api::BodySlot, CosmeticBundle)>) -> Self {
        self.cosmetics = cosmetics;
        self
    }

    pub fn emote(mut self, emote: Option<CosmeticBundle>) -> Self {
        self.emote = emote;
        self
    }

    pub fn particle_color(mut self, particle_color: Option<i32>) -> Self {
        self.particle_color = particle_color;
        self
    }

    pub fn width(mut self, width: Size) -> Self {
        self.width = width;
        self
    }

    pub fn height(mut self, height: Size) -> Self {
        self.height = height;
        self
    }

    pub fn yaw(mut self, yaw: f32) -> Self {
        self.yaw = yaw;
        self
    }

    #[allow(dead_code)]
    pub fn pitch(mut self, pitch: f32) -> Self {
        self.pitch = pitch;
        self
    }
}

#[derive(PartialEq)]
struct Look {
    gear: Option<Gear>,
    skin: Bytes,
    slim: bool,
    cape: Option<Bytes>,
    cape_glow: Option<Bytes>,
    cosmetics: Vec<(api::BodySlot, CosmeticBundle)>,
    emote: Option<CosmeticBundle>,
    solo: bool,
}

#[derive(PartialEq, Clone, Copy)]
struct Frame {
    yaw: f32,
    pitch: f32,
    distance: f32,
    target_y: f32,
    seconds: f32,
    size: (f32, f32),
    scale: f32,
    tint: Option<u32>,
}

struct Nameplate {
    image: SkImage,
    /// Size and top-left corner in nameplate pixels, around the name's own origin
    bounds: SkRect,
}

#[derive(Default)]
struct Player {
    hits: Vec<FaceHit>,
    raised: Option<usize>,
    look: Option<Look>,
    scene: Scene,
    textures: Vec<Option<SkImage>>,
    cape_glow: Option<SkImage>,
    effect_textures: Vec<Option<SkImage>>,
    quads: Vec<f32>,
    nameplate: Option<Nameplate>,
    /// Center and radius of what a solo look draws
    solo: Option<([f32; 3], f32)>,
    aura: Option<usize>,
    start: Option<Instant>,
    /// When a one-shot emote plays again, and how often.
    replay: Option<(f32, f32)>,
    surface: Option<Surface>,
    frame: Option<(Frame, SkImage)>,
}

impl Player {
    // Freya repaints every visible model each frame, so draw from the last frame's image while nothing changed.
    fn paint(&mut self, canvas: &Canvas, frame: Frame) {
        let (w, h) = frame.size;
        let pixels = (
            (w * frame.scale).ceil() as i32,
            (h * frame.scale).ceil() as i32,
        );
        if self.frame.as_ref().map(|(last, _)| last) != Some(&frame) {
            self.frame = None;
            if self.surface.as_ref().map(|s| (s.width(), s.height())) != Some(pixels) {
                let info = ImageInfo::new_n32_premul(pixels, None);
                self.surface = canvas
                    .new_surface(&info, None)
                    .or_else(|| surfaces::raster(&info, None, None));
            }
            // Fit the full height, or twice the width when the box is narrow.
            let fit = h.min(w * 2.);
            let (back, up) = match self.nameplate {
                Some(_) => NAMEPLATE_FRAMING,
                None => (1., 0.),
            };
            let (distance, target) = match self.solo {
                Some((center, radius)) => {
                    let zoomed = frame.distance / CAM_DIST;
                    let narrow = (w / fit).min(1.);
                    let fits = radius / (FOV_Y_DEG.to_radians() * 0.5).sin() / narrow;
                    (fits * SOLO_MARGIN * zoomed, center)
                }
                None => (frame.distance * back, [0., frame.target_y + up, 0.]),
            };
            let camera = Camera::orbit(
                -frame.yaw.to_degrees(),
                frame.pitch.to_degrees(),
                distance,
                target,
            );
            let projection = Projection::new(&camera.view, [w, fit]);
            self.pose(frame.seconds);
            let (behind, front) = self.effect_quads(&projection);
            let Some(surface) = self.surface.as_mut() else {
                return;
            };

            let buffers = self.scene.build(&camera, [w, fit]);
            if let Some(look) = self.look.as_ref().filter(|look| look.gear.is_some()) {
                self.hits = FaceHit::collect(buffers, (h - fit) / 2., self.raised, look.slim);
            }

            let offscreen = surface.canvas();
            offscreen.clear(skia_safe::Color::TRANSPARENT);
            offscreen.save();
            offscreen.scale((frame.scale, frame.scale));
            offscreen.translate((0., (h - fit) / 2.));
            let tint = self.aura.zip(frame.tint);
            for quad in &behind {
                quad.draw(offscreen, &self.effect_textures);
            }
            let glow = self.cape_glow.as_ref().map(|glow| (CAPE, glow));
            draw(offscreen, buffers, &self.textures, tint, glow);
            for quad in &front {
                quad.draw(offscreen, &self.effect_textures);
            }
            if let Some(nameplate) = &self.nameplate {
                let (at, scale) = projection.point([0., NAME_Y, 0.]);
                let bounds = nameplate.bounds;
                let scale = (scale * NAME_PIXEL).min(w / bounds.width());
                let rect = SkRect::from_xywh(
                    at.x + bounds.left * scale,
                    at.y + bounds.top * scale,
                    bounds.width() * scale,
                    bounds.height() * scale,
                );
                offscreen.draw_image_rect(&nameplate.image, None, rect, &Paint::default());
            }
            offscreen.restore();
            self.frame = Some((frame, surface.image_snapshot()));
        }

        if let Some((_, image)) = &self.frame {
            canvas.draw_image_rect(image, None, SkRect::from_wh(w, h), &Paint::default());
        }
    }

    fn pose(&mut self, seconds: f32) {
        if self.effect_textures.is_empty() {
            self.scene.pose(seconds);
            return;
        }
        // `Scene::pose` leaves the wearer unscaled, but effects are sized in blocks.
        let sections = FrameSections {
            root: true,
            ..Default::default()
        };
        let mut input = NEUTRAL_SIGNALS.to_vec();
        // No events, full detail
        input.extend([0.; WEARER_INPUT_EXTRA - SIGNAL_COUNT]);
        input.extend(Affine::scale([1. / PIXELS_PER_BLOCK; 3]).0);
        let mut out = vec![0.; self.scene.output_layout(&sections).stride()];
        let framed = self.scene.frame_wearers_shaped(
            seconds.into(),
            &[PREVIEW_WEARER],
            &sections,
            &input,
            &Affine::IDENTITY,
            &mut out,
        );
        if let Err(err) = framed {
            tracing::warn!("effects failed to pose: {err}");
            self.scene.pose(seconds);
        }
    }

    /// The frame's particles and trails, far to near, split into those behind and before the player.
    // ponytail: no depth buffer, so a quad is wholly behind or before the body.
    fn effect_quads(&mut self, projection: &Projection) -> (Vec<EffectQuad>, Vec<EffectQuad>) {
        if self.effect_textures.is_empty() {
            return Default::default();
        }
        let view = projection.effect_view();
        let count = loop {
            match self.scene.effect_geometry(&view, &mut self.quads) {
                Ok(count) => break count,
                Err(FrameError::Output { needed, .. })
                    if self.quads.len() < needed && needed <= MAX_EFFECT_QUADS * QUAD_FLOATS =>
                {
                    self.quads.resize(needed, 0.);
                }
                Err(err) => {
                    tracing::debug!("effects failed to draw: {err:?}");
                    return Default::default();
                }
            }
        };
        let mut quads: Vec<EffectQuad> = self
            .quads
            .as_chunks::<QUAD_FLOATS>()
            .0
            .iter()
            .take(count)
            .filter_map(|quad| EffectQuad::new(quad, &view, projection))
            .collect();
        quads.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        let body = projection.depth([0., MODEL_CENTER_Y, 0.]);
        let front = quads.split_off(quads.partition_point(|quad| quad.depth > body));
        (quads, front)
    }

    /// The moment a still of the emote is taken at
    fn still_seconds(&self) -> f32 {
        if self.look.as_ref().is_none_or(|look| look.emote.is_none()) {
            return 0.;
        }
        let ends = self.replay.map(|(period, _)| (period - EMOTE_PAUSE) / 2.);
        ends.map_or(STILL_SECONDS, |middle| middle.min(STILL_SECONDS))
    }

    fn seconds(&self) -> f32 {
        self.start.map_or(0., |start| start.elapsed().as_secs_f32())
    }

    /// Plays a finished one-shot emote again, returning whether it did.
    fn replay_emote(&mut self, now: f32) -> bool {
        let Some((at, period)) = self.replay.filter(|(at, _)| now >= *at) else {
            return false;
        };
        self.scene.play(PLAYER, at.into());
        self.replay = Some((at + period, period));
        true
    }

    fn load(&mut self, look: Look) {
        let mut scene = Scene::default();
        let mut textures = vec![decode(&look.skin), None];
        let mut cape_glow = None;

        scene.load_player(PLAYER, if look.slim { Arms::Slim } else { Arms::Wide });
        self.replay = None;
        self.aura = None;
        self.nameplate = None;
        if let Some(json) = look
            .emote
            .as_ref()
            .and_then(|emote| utf8(emote.animation.as_deref()?))
        {
            match scene.load_animation(PLAYER, json) {
                Ok(()) => scene.play(PLAYER, 0.),
                Err(err) => tracing::warn!("emote failed to load: {err}"),
            }
            let animation = plusrenderer::animation::parse(json, &mut Default::default())
                .ok()
                .and_then(|animations| animations.into_iter().next());
            if let Some(animation) = animation.filter(|a| a.loop_mode == Loop::Once) {
                let period = animation.length + EMOTE_PAUSE;
                self.replay = Some((period, period));
            }
        }

        if let Some(cape) = look.cape.as_ref().and_then(decode) {
            let [w, h] = [cape.width() as u32, cape.height() as u32];
            let (frames, frame_seconds) = bundle::cape_sheet([w, w / 2], [w, h], "cape.sheet");
            let mut step = 1;
            if let Some(gear) = look
                .gear
                .as_ref()
                .filter(|gear| gear.elytra || gear.wave || gear.armor[1].is_some())
            {
                step = (COSMETIC_FRAME_SECONDS / frame_seconds).round().max(1.) as u32;
                let kept = frames.div_ceil(step);
                let size = [w, h / frames * kept];
                if gear.elytra {
                    let wings = plusrenderer::player::elytra();
                    scene.load_cosmetic(CAPE, wings, BodySlot::Cape, None, Some(size));
                } else {
                    super::skin_editor::editor_cape(
                        &mut scene,
                        CAPE,
                        size,
                        gear.wave,
                        gear.armor[1].is_some(),
                    );
                }
            } else {
                scene.load_cape(CAPE, frames, frame_seconds);
            }
            textures[CAPE] = every_nth_frame(&cape, frames, step);
            cape_glow = look
                .cape_glow
                .as_ref()
                .and_then(decode)
                .and_then(|glow| glow_sheet(&glow, [w, h], frames))
                .and_then(|glow| every_nth_frame(&glow, frames, step));
        }

        for (index, (slot, cosmetic)) in look.cosmetics.iter().enumerate() {
            let index = FIRST_COSMETIC + index;
            if let Some(engine) = &cosmetic.engine {
                let colors = &cosmetic.colors;
                if !look.solo && roaming_pet(engine) {
                    continue;
                }
                self.load_engine(&mut scene, &mut textures, index, *slot, engine, colors);
                continue;
            }
            let Some(body) = body_slot(*slot) else {
                continue;
            };
            let Some(geometry) = cosmetic.geometry.as_deref().and_then(utf8) else {
                continue;
            };
            let pet = cosmetic
                .pet
                .as_deref()
                .and_then(|json| serde_json::from_slice::<serde_json::Value>(json).ok());
            // Flying and walking pets roam beside the player in game; only shoulder pets attach.
            let roams = pet.as_ref().is_some_and(|pet| {
                !pet["archetype"]
                    .as_str()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("shoulder"))
            });
            if roams && !look.solo {
                continue;
            }
            let model = match plusrenderer::bedrock::parse_one(geometry) {
                Ok(model) => model,
                Err(err) => {
                    tracing::warn!("cosmetic geometry failed to parse: {err}");
                    continue;
                }
            };

            let texture = cosmetic.texture.as_ref().and_then(decode);
            let size = texture
                .as_ref()
                .map(|image| [image.width() as u32, image.height() as u32]);
            let anchor = pet.as_ref().and_then(|pet| pet["anchor"].as_str());
            scene.load_cosmetic(index, model, body, anchor, size);
            if body == BodySlot::Aura {
                self.aura = Some(index);
            }
            if let Some(scale) = pet.as_ref().and_then(|pet| pet["scale"].as_f64()) {
                scene.set_scale(index, scale as f32);
            }
            if let Some(json) = cosmetic.animation.as_deref().and_then(utf8)
                && load_animation(&mut scene, index, json, &cosmetic.controllers)
            {
                scene.play(index, 0.);
            }

            textures.resize(index + 1, None);
            textures[index] = texture;
        }

        self.raised = look.gear.as_ref().and_then(|gear| {
            textures.resize(FIRST_COSMETIC + look.cosmetics.len(), None);
            gear.load(&mut scene, &mut textures, &look.skin, look.slim)
        });
        let emote = look.emote.as_ref();
        if let Some(engine) = emote.and_then(|emote| emote.engine.as_deref())
            && let EngineAsset::Cosmetic { asset, .. } = engine
        {
            let props = FIRST_COSMETIC + look.cosmetics.len();
            match scene.load_emote(PLAYER, Some(props), asset.clone()) {
                Ok(()) => {
                    scene.play(PLAYER, 0.);
                    textures.resize(props + 1, None);
                    textures[props] = engine
                        .texture(&Palette::new())
                        .as_ref()
                        .and_then(Pixels::image);
                    let main = asset
                        .main
                        .and_then(|main| asset.animations.get(main as usize));
                    if let Some(main) = main.filter(|main| main.loop_mode == Loop::Once) {
                        let period = main.length + EMOTE_PAUSE;
                        self.replay = Some((period, period));
                    }
                }
                Err(err) => tracing::warn!("emote failed to load: {err:?}"),
            }
        }

        self.effect_textures = (0..scene.effect_texture_count())
            .map(|id| {
                let (slot, path) = scene.effect_texture(id)?;
                let worn = match slot {
                    PLAYER => look.emote.as_ref()?,
                    _ => &look.cosmetics.get(slot.checked_sub(FIRST_COSMETIC)?)?.1,
                };
                worn.engine.as_deref()?.effect_texture(path)?.image()
            })
            .collect();
        self.solo = None;
        if look.solo {
            // Hidden rather than unloaded, since cosmetics hang off its bones
            scene.set_visible(PLAYER, false);
            scene.pose(0.);
            self.solo = bounds(&scene.build_mesh(&Affine::IDENTITY).positions);
        }
        self.scene = scene;
        self.textures = textures;
        self.cape_glow = cape_glow;
        self.start = Some(Instant::now());
        self.frame = None;
        self.look = Some(look);
    }
}

impl Player {
    fn load_engine(
        &mut self,
        scene: &mut Scene,
        textures: &mut Vec<Option<SkImage>>,
        index: usize,
        slot: api::BodySlot,
        engine: &EngineAsset,
        colors: &Palette,
    ) {
        match engine {
            EngineAsset::Nameplate { .. } => {
                self.nameplate = engine.nameplate(colors).and_then(|plate| {
                    Some(Nameplate {
                        bounds: SkRect::from_xywh(
                            plate.origin.0,
                            plate.origin.1,
                            plate.image.width as f32 * plate.pixel,
                            plate.image.height as f32 * plate.pixel,
                        ),
                        image: plate.image.image()?,
                    })
                });
            }
            EngineAsset::Cosmetic {
                asset, colorway, ..
            } => {
                if let Err(err) = scene.load_asset(index, asset.clone()) {
                    tracing::warn!("cosmetic failed to load: {err:?}");
                    return;
                }
                scene.play(index, 0.);
                if let Some(pet) = &asset.pet {
                    scene.set_scale(index, pet.scale);
                }
                // Auras without a palette slot for it are tinted whole.
                if slot == api::BodySlot::Aura && asset.palette.slot(AURA_SLOT).is_none() {
                    self.aura = Some(index);
                }
                // ponytail: the scene paints every effect alike, so the last one's colors win.
                let custom = engine.custom(colors);
                if (colorway.is_some() || !custom.is_empty()) && !asset.effects.is_empty() {
                    scene.set_effect_colors(PREVIEW_WEARER, *colorway, &custom);
                }
                textures.resize(index + 1, None);
                textures[index] = engine.texture(colors).as_ref().and_then(Pixels::image);
            }
        }
    }
}

/// The center and radius around `x, y, z` triples
fn bounds(positions: &[f32]) -> Option<([f32; 3], f32)> {
    let (points, _) = positions.as_chunks::<3>();
    let first = *points.first()?;
    let (min, max) = points.iter().fold((first, first), |(min, max), p| {
        (
            std::array::from_fn(|i| min[i].min(p[i])),
            std::array::from_fn(|i| max[i].max(p[i])),
        )
    });
    let center = std::array::from_fn(|i| (min[i] + max[i]) / 2.);
    let radius = (0..3)
        .map(|i| (max[i] - min[i]).powi(2))
        .sum::<f32>()
        .sqrt()
        / 2.;
    (radius > 0.).then_some((center, radius))
}

/// Flying and walking pets roam beside the player in game; only shoulder pets attach.
fn roaming_pet(engine: &EngineAsset) -> bool {
    matches!(engine, EngineAsset::Cosmetic { asset, .. }
        if asset.pet.as_ref().is_some_and(|pet| pet.archetype != Archetype::Shoulder))
}

fn load_animation(
    scene: &mut Scene,
    index: usize,
    json: &str,
    controllers: &[(String, Bytes)],
) -> bool {
    let files: Vec<(&str, &[u8])> = controllers
        .iter()
        .map(|(name, data)| (name.as_str(), &data[..]))
        .collect();
    scene.load_controllers(index, json, &files, &[]).is_ok()
        || scene.load_animation(index, json).is_ok()
}

impl Component for PlayerModel {
    fn render(&self) -> impl IntoElement {
        let (profile_skin, profile_slim) = use_player_skin(self.uuid.clone());
        let (skin, slim) = self
            .editor
            .as_ref()
            .map(|edit| edit.skin.clone())
            .or_else(|| self.skin.clone())
            .unwrap_or((profile_skin, profile_slim));

        let player = use_hook(|| Rc::new(RefCell::new(Player::default())));
        let mut seconds = use_state(|| 0f32);

        let look = Look {
            gear: self.editor.as_ref().map(|edit| edit.gear.clone()),
            skin,
            slim,
            cape: self
                .editor
                .as_ref()
                .and_then(|edit| edit.gear.wings.clone())
                .or_else(|| self.cape.clone()),
            cape_glow: self.cape_glow.clone(),
            cosmetics: self.cosmetics.clone(),
            emote: self.emote.clone(),
            solo: self.solo,
        };
        {
            let mut player = player.borrow_mut();
            if player.look.as_ref() != Some(&look) {
                let repaint = player.look.as_ref().is_some_and(|old| {
                    (
                        &old.gear,
                        old.slim,
                        &old.cape,
                        &old.cape_glow,
                        &old.cosmetics,
                        &old.emote,
                        old.solo,
                    ) == (
                        &look.gear,
                        look.slim,
                        &look.cape,
                        &look.cape_glow,
                        &look.cosmetics,
                        &look.emote,
                        look.solo,
                    )
                });
                let start = player.start;
                player.load(look);
                if repaint {
                    player.start = start;
                } else if *seconds.peek() != 0. {
                    seconds.set(0.);
                }
            }
        }

        use_hook({
            let player = player.clone();
            let animate = self.draggable;
            move || {
                if !animate {
                    return;
                }
                spawn(async move {
                    loop {
                        tokio::time::sleep(ANIMATION_FRAME).await;
                        let mut player = player.borrow_mut();
                        let now = player.seconds();
                        if player.replay_emote(now)
                            || player.scene.is_animating()
                            || player.scene.has_effects()
                        {
                            seconds.set(now);
                        }
                    }
                });
            }
        });

        let mut yaw = use_state({
            let v = self.yaw;
            move || v
        });

        let mut pitch = use_state({
            let v = self.pitch;
            move || v
        });

        let mut drag = use_state(|| None::<(f32, f32, f32, f32)>);
        let mut wheel_zoom = use_state(|| 1f32);
        let mut zoom_focus = use_state(|| 0f32);

        let mut last_view = use_state({
            let view = (self.uuid.clone(), self.yaw.to_bits());
            move || view
        });

        let view = (self.uuid.clone(), self.yaw.to_bits());
        if *last_view.peek() != view {
            last_view.set(view);
            yaw.set(self.yaw);
            pitch.set(self.pitch);
            drag.set(None);
            wheel_zoom.set(1.);
            zoom_focus.set(0.);
        }

        let draggable = self.draggable;
        let distance = CAM_DIST / (self.zoom * *wheel_zoom.read());
        let target_y = MODEL_CENTER_Y + self.focus_y + zoom_focus();
        let zoom_player = self.editor.as_ref().map(|_| player.clone());
        let now = if draggable {
            seconds()
        } else {
            player.borrow().still_seconds()
        };
        let (cur_yaw, cur_pitch) = (yaw(), pitch());
        let tint = self.particle_color.map(|color| color as u32);
        let draw_player = player.clone();
        let marked = self.editor.as_ref().and_then(|edit| edit.hover);

        let render_cb = RenderCallback::new(move |ctx: &mut FillRenderContext| {
            let RenderTarget::Background { canvas, .. } = &ctx.target else {
                return;
            };
            let (w, h) = (ctx.size.width, ctx.size.height);
            if w <= 0.0 || h <= 0.0 {
                return;
            }

            draw_player.borrow_mut().paint(
                canvas,
                Frame {
                    yaw: cur_yaw,
                    pitch: cur_pitch,
                    distance,
                    target_y,
                    seconds: now,
                    size: (w, h),
                    scale: canvas.local_to_device_as_3x3().scale_x(),
                    tint,
                },
            );
            let Some(corners) = marked.and_then(|(column, row)| {
                FaceHit::outline(&draw_player.borrow().hits, column, row)
            }) else {
                return;
            };
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_style(skia_safe::PaintStyle::Stroke);
            paint.set_stroke_width(1.5);
            paint.set_color(skia_safe::Color::WHITE);
            for (index, from) in corners.iter().enumerate() {
                canvas.draw_line(*from, corners[(index + 1) % corners.len()], &paint);
            }
        });

        let stroke = self.editor.as_ref().and_then(|edit| edit.stroke.clone());
        let outer = self.editor.as_ref().is_some_and(|edit| edit.outer);
        let mut painting = use_state(|| None::<(f32, f32)>);
        let down = stroke.clone();
        let up = stroke.clone();
        let hover = stroke.clone();
        let leave = stroke.clone();
        let start_player = player.clone();
        let hover_player = player.clone();
        rect()
            .width(self.width.clone())
            .height(self.height.clone())
            .cursor(if stroke.is_some() {
                CursorIcon::Crosshair
            } else if draggable {
                CursorIcon::Grab
            } else {
                CursorIcon::Pointer
            })
            .background(render_cb)
            .on_pointer_down(move |e: Event<PointerEventData>| {
                if !draggable {
                    return;
                }
                let loc = e.global_location();
                if let Some(handler) = &down
                    && e.button() != Some(MouseButton::Middle)
                {
                    let local = e.element_location();
                    if !e.is_primary() {
                        return;
                    }
                    let hit = FaceHit::pick(
                        &start_player.borrow().hits,
                        local.x as f32,
                        local.y as f32,
                        outer,
                    );
                    if hit.is_some() {
                        painting.set(Some(((loc.x - local.x) as f32, (loc.y - local.y) as f32)));
                        handler.call(Stroke::Begin(hit));
                        return;
                    }
                }
                drag.set(Some((loc.x as f32, loc.y as f32, yaw(), pitch())));
            })
            .on_global_pointer_move(move |e: Event<PointerEventData>| {
                if let Some((left, top)) = *painting.peek()
                    && let Some(handler) = &stroke
                {
                    let loc = e.global_location();
                    let hit = FaceHit::pick(
                        &player.borrow().hits,
                        loc.x as f32 - left,
                        loc.y as f32 - top,
                        outer,
                    );
                    handler.call(Stroke::Move(hit));
                    return;
                }
                let Some((sx, sy, yaw0, pitch0)) = *drag.read() else {
                    return;
                };
                let loc = e.global_location();
                if loc.to_tuple() == (-1.0, -1.0) {
                    return;
                }

                let dx = loc.x as f32 - sx;
                let dy = loc.y as f32 - sy;

                yaw.set(yaw0 - dx * DRAG_SENSITIVITY);
                pitch.set((pitch0 + dy * DRAG_SENSITIVITY).clamp(-PITCH_LIMIT, PITCH_LIMIT));

                Platform::get().current_window().request_redraw();
            })
            .on_pointer_move(move |e: Event<PointerEventData>| {
                if let Some(handler) = &hover
                    && painting.peek().is_none()
                    && drag.peek().is_none()
                {
                    let local = e.element_location();
                    let hit = FaceHit::pick(
                        &hover_player.borrow().hits,
                        local.x as f32,
                        local.y as f32,
                        outer,
                    );
                    handler.call(Stroke::Hover(hit));
                }
            })
            .on_pointer_leave(move |_| {
                if let Some(handler) = &leave {
                    handler.call(Stroke::Hover(None));
                }
            })
            .on_wheel(move |e: Event<WheelEventData>| {
                if !draggable {
                    return;
                }
                e.stop_propagation();
                let factor = (e.delta_y as f32 * WHEEL_ZOOM_SPEED).exp();
                let (min, max) = WHEEL_ZOOM_RANGE;
                let next = (*wheel_zoom.peek() * factor).clamp(min, max);
                if next != *wheel_zoom.peek() {
                    if let Some(player) = &zoom_player
                        && let Some((frame, _)) = &player.borrow().frame
                    {
                        let (width, height) = frame.size;
                        let offset =
                            (height * 0.5 - e.element_location.y as f32) / height.min(width * 2.);
                        let span = 2. * frame.distance * (FOV_Y_DEG.to_radians() * 0.5).tan();
                        let shift = offset * span * (1. - *wheel_zoom.peek() / next);
                        let limit = (next - 1.).clamp(0., 1.) * 14.;
                        let focus = (*zoom_focus.peek() + shift).clamp(-limit, limit);
                        zoom_focus.set(focus);
                    }
                    wheel_zoom.set(next);
                }
            })
            // Global so a release outside the widget still ends the drag
            .on_global_pointer_up(move |_: Event<PointerEventData>| {
                if painting.peek().is_some() {
                    painting.set(None);
                    if let Some(handler) = &up {
                        handler.call(Stroke::End);
                    }
                }
                if drag.peek().is_some() {
                    drag.set(None);
                }
            })
    }
}

impl Pixels {
    fn image(&self) -> Option<SkImage> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let info = ImageInfo::new(
            (self.width as i32, self.height as i32),
            ColorType::RGBA8888,
            AlphaType::Unpremul,
            None,
        );
        images::raster_from_data(&info, Data::new_copy(&self.rgba), info.min_row_bytes())
    }
}

/// The projection `Scene::build` uses, for what it doesn't draw
struct Projection {
    view: Affine,
    scale: f32,
    center: (f32, f32),
}

impl Projection {
    fn new(view: &Affine, [w, h]: [f32; 2]) -> Self {
        Self {
            view: *view,
            scale: h * 0.5 / (FOV_Y_DEG.to_radians() * 0.5).tan(),
            center: (w * 0.5, h * 0.5),
        }
    }

    fn depth(&self, p: [f32; 3]) -> f32 {
        -self.view.point(p)[2]
    }

    /// Where a point lands, and how many pixels a model unit covers there
    fn point(&self, p: [f32; 3]) -> (Point, f32) {
        let [x, y, z] = self.view.point(p);
        let scale = self.scale / -z;
        let at = Point::new(self.center.0 + x * scale, self.center.1 - y * scale);
        (at, scale)
    }

    fn effect_view(&self) -> View {
        let m = &self.view.0;
        // The view is a rotation and a translation, so its inverse is the transpose.
        let eye = |axis: usize| -(0..3).map(|r| m[r * 4 + axis] * m[r * 4 + 3]).sum::<f32>();
        View {
            camera: std::array::from_fn(|axis| eye(axis) / PIXELS_PER_BLOCK),
            right: [m[0], m[1], m[2]],
            up: [m[4], m[5], m[6]],
            origin_shift: [0.; 3],
        }
    }
}

struct EffectQuad {
    depth: f32,
    texture: usize,
    additive: bool,
    color: skia_safe::Color,
    corners: [Point; 4],
    uvs: [Point; 4],
}

impl EffectQuad {
    /// Reads one quad of `Scene::effect_geometry`, in blocks around the camera. None behind it.
    fn new(quad: &[f32], view: &View, projection: &Projection) -> Option<Self> {
        let mut corners = [Point::default(); 4];
        let mut uvs = [Point::default(); 4];
        let mut depth = 0.;
        for (i, corner) in quad[QUAD_CORNERS..]
            .as_chunks::<CORNER_FLOATS>()
            .0
            .iter()
            .take(4)
            .enumerate()
        {
            let p =
                std::array::from_fn(|axis| (corner[axis] + view.camera[axis]) * PIXELS_PER_BLOCK);
            let at = projection.depth(p);
            if at < 0.1 {
                return None;
            }
            depth += at / 4.;
            corners[i] = projection.point(p).0;
            uvs[i] = Point::new(corner[3], corner[4]);
        }
        let [r, g, b, a] =
            std::array::from_fn(|i| (quad[QUAD_COLOR + i].clamp(0., 1.) * 255.).round() as u8);
        Some(Self {
            depth,
            texture: quad[QUAD_TEXTURE] as usize,
            additive: quad[QUAD_BLEND] == plusrenderer::effects::geometry::BLEND_ADDITIVE,
            color: skia_safe::Color::from_argb(a, r, g, b),
            corners,
            uvs,
        })
    }

    fn draw(&self, canvas: &Canvas, textures: &[Option<SkImage>]) {
        let Some(shader) = textures
            .get(self.texture)
            .and_then(Option::as_ref)
            .and_then(|image| texture_shader(image, &Matrix::new_identity(), None))
        else {
            return;
        };
        let vertices = Vertices::new_copy(
            VertexMode::Triangles,
            &self.corners,
            &self.uvs,
            &[self.color; 4],
            Some(&[0, 1, 2, 0, 2, 3]),
        );
        let mut paint = Paint::default();
        paint.set_shader(shader);
        if self.additive {
            paint.set_blend_mode(BlendMode::Plus);
        }
        canvas.draw_vertices(&vertices, BlendMode::Modulate, &paint);
    }
}

thread_local! {
    static SMOOTH_TEXELS: Option<RuntimeEffect> = RuntimeEffect::make_for_shader(
        "uniform shader image; uniform float2 k;
        half4 main(float2 p) {
            float2 q = p - 0.5;
            return image.eval(floor(q) + clamp((fract(q) - 0.5) * k + 0.5, 0, 1) + 0.5);
        }",
        None,
    )
    .ok();
}

/// Samples an image by coordinates from 0 to 1
fn texture_shader(
    image: &SkImage,
    to_screen: &Matrix,
    pixels_per_uv: Option<[f32; 2]>,
) -> Option<skia_safe::Shader> {
    let (w, h) = (image.width() as f32, image.height() as f32);
    let local = Matrix::concat(to_screen, &Matrix::scale((1.0 / w, 1.0 / h)));
    let clamp = (TileMode::Clamp, TileMode::Clamp);
    let Some([u, v]) = pixels_per_uv else {
        let sampling = SamplingOptions::new(FilterMode::Nearest, MipmapMode::None);
        return image.to_shader(clamp, sampling, &local);
    };
    let linear = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
    let texels = image.to_shader(clamp, linear, None)?;
    let k = [(u / w).to_ne_bytes(), (v / h).to_ne_bytes()].concat();
    SMOOTH_TEXELS.with(|effect| {
        effect
            .as_ref()?
            .make_shader(Data::new_copy(&k), &[texels.into()], &local)
    })
}

fn pixels_per_uv(b: &Buffers, i: u16, to_screen: &Matrix, device: f32) -> [f32; 2] {
    let at = Point::new(b.uvs[i as usize * 2], b.uvs[i as usize * 2 + 1]);
    let step = 1. / 1024.;
    let origin = to_screen.map_point(at);
    let span = |d: Point| (to_screen.map_point(at + d) - origin).length() / step * device;
    [span(Point::new(step, 0.)), span(Point::new(0., step))]
}

pub(super) fn uv_to_screen(b: &Buffers, [i, j, k]: [u16; 3]) -> Option<Matrix> {
    let [i, j, k] = [i, j, k].map(usize::from);
    let (t, d, p) = (&b.uvs, &b.depths, &b.positions);
    #[rustfmt::skip]
    let uvs = Matrix::new_all(
        t[i * 2], t[j * 2], t[k * 2],
        t[i * 2 + 1], t[j * 2 + 1], t[k * 2 + 1],
        1.0, 1.0, 1.0,
    );
    #[rustfmt::skip]
    let screen = Matrix::new_all(
        p[i * 2] * d[i], p[j * 2] * d[j], p[k * 2] * d[k],
        p[i * 2 + 1] * d[i], p[j * 2 + 1] * d[j], p[k * 2 + 1] * d[k],
        d[i], d[j], d[k],
    );
    Some(Matrix::concat(&screen, &uvs.invert()?))
}

fn utf8(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok()
}

pub(super) fn decode(bytes: &Bytes) -> Option<SkImage> {
    let image = SkImage::from_encoded(unsafe { SkData::new_bytes(bytes) })?;
    Some(image.make_raster_image(None, None).unwrap_or(image))
}

fn body_slot(slot: api::BodySlot) -> Option<BodySlot> {
    Some(match slot {
        api::BodySlot::Cape => BodySlot::Cape,
        api::BodySlot::Backpack => BodySlot::Backpack,
        api::BodySlot::Glasses => BodySlot::Glasses,
        api::BodySlot::Wings => BodySlot::Wings,
        api::BodySlot::LeftHand => BodySlot::LeftHand,
        api::BodySlot::RightHand => BodySlot::RightHand,
        api::BodySlot::Hat => BodySlot::Hat,
        api::BodySlot::Aura => BodySlot::Aura,
        api::BodySlot::Boots => BodySlot::Boots,
        api::BodySlot::Shoulder => BodySlot::Shoulder,
        api::BodySlot::Pet => BodySlot::Pet,
        // The renderer hangs both from the body.
        api::BodySlot::Tail => BodySlot::Backpack,
        api::BodySlot::Nameplate
        | api::BodySlot::EffectA
        | api::BodySlot::EffectB
        | api::BodySlot::Unknown => return None,
    })
}

// plusrenderer-skia's `draw`, on the Skia build Freya links (the crate pins a newer one).
fn draw(
    canvas: &Canvas,
    buffers: &Buffers,
    textures: &[Option<SkImage>],
    tint: Option<(usize, u32)>,
    glow: Option<(usize, &SkImage)>,
) {
    let points = |v: &[f32]| {
        v.as_chunks::<2>()
            .0
            .iter()
            .map(|&[x, y]| Point::new(x, y))
            .collect::<Vec<_>>()
    };
    let positions = points(&buffers.positions);
    let device = canvas.local_to_device_as_3x3().scale_x();
    let smooth = canvas.recording_context().is_some();
    let colors: Vec<skia_safe::Color> = buffers
        .colors
        .iter()
        .map(|&c| skia_safe::Color::new(c))
        .collect();

    let polygons = buffers.runs.iter().flat_map(|run| {
        let indices = &buffers.indices[run.start as usize..(run.start + run.count) as usize];
        let polygons = indices.as_chunks::<3>().0.chunk_by(|a, b| a[0] == b[0]);
        polygons.map(move |polygon| (run, polygon))
    });
    for (run, polygon) in polygons {
        let Some(Some(image)) = textures.get(run.texture as usize) else {
            continue;
        };

        let Some(to_screen) = uv_to_screen(buffers, polygon[0]) else {
            continue;
        };
        let pixels = smooth.then(|| pixels_per_uv(buffers, polygon[0][0], &to_screen, device));
        let Some(shader) = texture_shader(image, &to_screen, pixels) else {
            continue;
        };

        let indices = polygon.as_flattened();
        let (Some(&first), Some(&last)) = (indices.iter().min(), indices.iter().max()) else {
            continue;
        };
        let range = first as usize..=last as usize;
        let local: Vec<u16> = indices.iter().map(|&i| i - first).collect();
        let tinted: Vec<skia_safe::Color>;
        let run_colors = match tint {
            Some((index, tint)) if run.texture as usize == index => {
                let tint = skia_safe::Color::new(tint);
                let mul = |a: u8, b: u8| (u16::from(a) * u16::from(b) / 255) as u8;
                tinted = colors[range.clone()]
                    .iter()
                    .map(|c| {
                        skia_safe::Color::from_argb(
                            mul(c.a(), tint.a()),
                            mul(c.r(), tint.r()),
                            mul(c.g(), tint.g()),
                            mul(c.b(), tint.b()),
                        )
                    })
                    .collect();
                &tinted[..]
            }
            _ => &colors[range.clone()],
        };
        let run_positions = &positions[range.clone()];
        let vertices = Vertices::new_copy(
            VertexMode::Triangles,
            run_positions,
            run_positions,
            run_colors,
            Some(&local),
        );

        let mut paint = Paint::default();
        paint.set_shader(shader);
        canvas.draw_vertices(&vertices, BlendMode::Modulate, &paint);

        if let Some((_, image)) = glow.filter(|(index, _)| *index == run.texture as usize)
            && let Some(shader) = texture_shader(image, &to_screen, pixels)
        {
            let lit = vec![skia_safe::Color::WHITE; run_positions.len()];
            let vertices = Vertices::new_copy(
                VertexMode::Triangles,
                run_positions,
                run_positions,
                &lit,
                Some(&local),
            );
            let mut paint = Paint::default();
            paint.set_shader(shader);
            paint.set_blend_mode(BlendMode::Plus);
            canvas.draw_vertices(&vertices, BlendMode::Modulate, &paint);
        }
    }
}

fn every_nth_frame(image: &SkImage, frames: u32, step: u32) -> Option<SkImage> {
    if step == 1 || frames == 1 {
        return Some(image.clone());
    }
    let (w, frame) = (image.width(), image.height() / frames as i32);
    let kept = frames.div_ceil(step) as i32;
    let mut surface = surfaces::raster_n32_premul((w, frame * kept))?;
    let canvas = surface.canvas();
    canvas.clear(skia_safe::Color::TRANSPARENT);
    for index in 0..kept {
        let source = SkRect::from_xywh(
            0.,
            (index * step as i32 * frame) as f32,
            w as f32,
            frame as f32,
        );
        let target = SkRect::from_xywh(0., (index * frame) as f32, w as f32, frame as f32);
        canvas.draw_image_rect(
            image,
            Some((&source, skia_safe::canvas::SrcRectConstraint::Strict)),
            target,
            &Paint::default(),
        );
    }
    Some(surface.image_snapshot())
}

fn glow_sheet(glow: &SkImage, size: [u32; 2], frames: u32) -> Option<SkImage> {
    let [w, h] = [glow.width() as u32, glow.height() as u32];
    if [w, h] == size {
        return Some(glow.clone());
    }
    if w != size[0] || h * frames != size[1] {
        return None;
    }
    let mut surface = surfaces::raster_n32_premul((size[0] as i32, size[1] as i32))?;
    let canvas = surface.canvas();
    canvas.clear(skia_safe::Color::TRANSPARENT);
    for frame in 0..frames {
        canvas.draw_image(glow, (0, (frame * h) as i32), None);
    }
    Some(surface.image_snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, data: impl Into<Bytes>) -> (String, Bytes) {
        (name.to_string(), data.into())
    }

    fn player(
        slot: api::BodySlot,
        worn: Option<CosmeticBundle>,
        emote: Option<CosmeticBundle>,
    ) -> Player {
        let mut player = Player::default();
        player.load(Look {
            gear: None,
            skin: Bytes::new(),
            slim: false,
            cape: None,
            cape_glow: None,
            cosmetics: worn.map(|bundle| (slot, bundle)).into_iter().collect(),
            emote,
            solo: false,
        });
        player
    }

    #[test]
    fn editor_gear_draws_beside_cosmetics() {
        let geometry = r#"{"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.cap","texture_width":16,"texture_height":16},
            "bones":[{"name":"cap","pivot":[0,24,0],"cubes":[{"origin":[-5,32,-5],"size":[10,2,10],"uv":[0,0]}]}]}]}"#;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let texture = Bytes::from(png.into_inner());
        let cap = CosmeticBundle::read(vec![file("cap.geo.json", geometry)], None, false).unwrap();
        let gear = super::super::skin_editor::Gear {
            armor: [Some(texture.clone()), None, None, Some(texture.clone())],
            raised: true,
            ..Default::default()
        };
        let mut player = Player::default();
        player.load(Look {
            gear: Some(gear),
            skin: texture,
            slim: false,
            cape: None,
            cape_glow: None,
            cosmetics: vec![(api::BodySlot::Hat, cap)],
            emote: None,
            solo: false,
        });
        let mesh = player.scene.build_mesh(&Affine::IDENTITY);
        for slot in FIRST_COSMETIC..FIRST_COSMETIC + 4 {
            assert!(
                mesh.runs.iter().any(|run| run.texture as usize == slot),
                "{slot}"
            );
        }
    }

    #[test]
    fn engine_emotes_move_the_player() {
        let manifest = r#"{"format":1,"kind":"emote","id":"wave","animations":["wave"]}"#;
        let clip = r#"{"format_version":"1.8.0","animations":{"wave":{"loop":true,"animation_length":2,
            "bones":{"rightArm":{"rotation":{"0.0":[0,0,0],"1.0":[-120,0,0],"2.0":[0,0,0]}}}}}}"#;
        let emote = CosmeticBundle::read(
            vec![
                file("manifest.json", manifest),
                file("animations/wave.animation.json", clip),
            ],
            None,
            false,
        )
        .unwrap();
        assert!(emote.engine.is_some());

        let mut player = player(api::BodySlot::Hat, None, Some(emote));
        let camera = Camera::orbit(0., 0., CAM_DIST, [0., MODEL_CENTER_Y, 0.]);
        let mut at = |seconds: f32| {
            player.pose(seconds);
            player.scene.build(&camera, [400., 600.]).positions.clone()
        };
        assert_ne!(at(0.), at(1.));
    }

    #[test]
    fn effects_draw_in_blocks() {
        let manifest = r#"{"format":1,"kind":"effect","id":"spark","requires":["effects","particles","events"],
            "particles":{"spark":{}},"effects":{"join":[{"particle":"spark","locator":"feet"}]}}"#;
        let particle = r#"{"format_version":"1.10.0","particle_effect":{"description":{"identifier":"a:spark",
            "basic_render_parameters":{"material":"particles_add","texture":"textures/particle/spark"}},
            "components":{"minecraft:emitter_local_space":{"position":true,"rotation":true},
            "minecraft:emitter_rate_instant":{"num_particles":1},"minecraft:emitter_lifetime_once":{"active_time":0.5},
            "minecraft:emitter_shape_point":{},"minecraft:particle_lifetime_expression":{"max_lifetime":1},
            "minecraft:particle_appearance_billboard":{"size":[0.25,0.25]}}}}"#;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let effect = CosmeticBundle::read(
            vec![
                file("manifest.json", manifest),
                file("particles/spark.json", particle),
                file("textures/particle/spark.png", png.into_inner()),
            ],
            None,
            false,
        )
        .unwrap();

        let mut player = player(api::BodySlot::EffectA, Some(effect), None);
        assert!(matches!(&player.effect_textures[..], [Some(_)]));
        player.pose(0.);
        assert!(player.scene.fire_named(PREVIEW_WEARER, "join"));
        player.pose(0.1);
        player.pose(0.2);
        let camera = Camera::orbit(0., 0., CAM_DIST, [0., MODEL_CENTER_Y, 0.]);
        let (mut quads, front) = player.effect_quads(&Projection::new(&camera.view, [600., 600.]));
        quads.extend(front);
        assert_eq!(quads.len(), 1);
        let [a, .., c] = quads[0].corners;
        // Half a block, 8 of the 43 units the view spans at this distance
        assert!(
            ((a.y - c.y).abs() - 8. / 43. * 600.).abs() < 5.,
            "{a:?} {c:?}"
        );
        // The particle sits on the feet, below the view's middle
        assert!(a.y.max(c.y) > 500., "{a:?} {c:?}");
    }

    #[test]
    fn solo_draws_a_roaming_pet_without_the_player() {
        let geometry = r#"{"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.ufo","texture_width":16,"texture_height":16},
            "bones":[{"name":"ufo","pivot":[0,0,0],"cubes":[{"origin":[-4,0,-4],"size":[8,4,8],"uv":[0,0]}]}]}]}"#;
        let pet = || {
            let files = vec![
                file("ufo.geo.json", geometry),
                file("pet.json", r#"{"archetype":"flying"}"#),
            ];
            CosmeticBundle::read(files, None, false).unwrap()
        };
        let load = |solo| {
            let mut player = Player::default();
            player.load(Look {
                gear: None,
                skin: Bytes::new(),
                slim: false,
                cape: None,
                cape_glow: None,
                cosmetics: vec![(api::BodySlot::Pet, pet())],
                emote: None,
                solo,
            });
            let mesh = player.scene.build_mesh(&Affine::IDENTITY);
            let slots: Vec<u32> = mesh.runs.iter().map(|run| run.texture).collect();
            (slots, player.solo)
        };
        let (slots, framed) = load(false);
        assert!(slots.iter().all(|slot| *slot == PLAYER as u32));
        assert_eq!(framed, None);

        let (slots, framed) = load(true);
        assert!(!slots.is_empty() && slots.iter().all(|slot| *slot != PLAYER as u32));
        let (_, radius) = framed.unwrap();
        assert!((radius - 6.).abs() < 0.01, "{radius}");
    }
}
