use super::player_model::{decode, uv_to_screen};
use super::{Button, Icon, IconType};
use crate::i18n::t;
use crate::theme::{colors, rounded};
use crate::ui::border_all_color;
use bytes::Bytes;
use freya::prelude::*;
use plusrenderer::{
    Arms, BodySlot, Scene,
    build::Buffers,
    ir::{Face, FaceUv},
    player,
};
use skia_safe::{FilterMode, Image, Matrix, MipmapMode, Paint, PaintStyle, Rect, SamplingOptions};
use std::sync::LazyLock;

pub const WHOLE: [u32; 4] = [0, 0, 64, 64];

#[derive(Clone, PartialEq)]
pub struct Preview {
    pub skin: (Bytes, bool),
    pub gear: Gear,
    pub outer: bool,
    pub hover: Option<(u32, u32)>,
    pub stroke: Option<EventHandler<Stroke>>,
}

#[derive(Clone, Default, PartialEq)]
pub struct Gear {
    pub armor: [Option<Bytes>; 4],
    pub wings: Option<Bytes>,
    pub elytra: bool,
    pub raised: bool,
    pub wave: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pixel {
    pub column: u32,
    pub row: u32,
    pub face: [u32; 4],
}

pub enum Stroke {
    Begin(Option<Pixel>),
    Move(Option<Pixel>),
    Hover(Option<Pixel>),
    End,
}

pub struct FaceHit {
    forward: Matrix,
    inverse: Matrix,
    bounds: [u32; 4],
    region: [u32; 4],
    raised: bool,
    offset: f32,
}

struct Layout {
    faces: Vec<[u32; 4]>,
    owner: Vec<Option<u16>>,
}

static LAYOUTS: LazyLock<[Layout; 2]> = LazyLock::new(|| {
    [Arms::Wide, Arms::Slim].map(|arms| {
        let mut faces = Vec::new();
        for cube in player::model(arms)
            .bones
            .iter()
            .flat_map(|bone| &bone.cubes)
        {
            for region in cube.faces.iter().flatten() {
                let [left, top] = region.uv;
                let [width, height] = region.size;
                let face = [
                    left.min(left + width),
                    top.min(top + height),
                    left.max(left + width),
                    top.max(top + height),
                ]
                .map(|edge| edge.round().clamp(0., 64.) as u32);
                if face[2] > face[0] && face[3] > face[1] && !faces.contains(&face) {
                    faces.push(face);
                }
            }
        }
        let mut owner = vec![None; 64 * 64];
        for (index, [left, top, right, bottom]) in faces.iter().copied().enumerate() {
            for row in top..bottom {
                for column in left..right {
                    owner[(row * 64 + column) as usize].get_or_insert(index as u16);
                }
            }
        }
        Layout { faces, owner }
    })
});

pub fn face_at(column: u32, row: u32, slim: bool) -> Option<[u32; 4]> {
    let layout = &LAYOUTS[usize::from(slim)];
    let index = (*layout.owner.get((row * 64 + column) as usize)?)?;
    Some(layout.faces[index as usize])
}

pub fn is_outer(column: u32, row: u32) -> bool {
    match row {
        0..16 => column >= 32,
        16..32 => false,
        32..48 => true,
        _ => !(16..48).contains(&column),
    }
}

impl FaceHit {
    pub fn collect(buffers: &Buffers, offset: f32, raised: Option<usize>, slim: bool) -> Vec<Self> {
        let mut faces = Vec::new();
        for run in buffers
            .runs
            .iter()
            .filter(|run| run.texture == 0 || Some(run.texture as usize) == raised)
        {
            let lifted = run.texture != 0;
            let indices = &buffers.indices[run.start as usize..(run.start + run.count) as usize];
            for triangles in indices
                .as_chunks::<3>()
                .0
                .chunk_by(|left, right| left[0] == right[0])
            {
                let Some((forward, inverse)) = uv_to_screen(buffers, triangles[0])
                    .and_then(|matrix| Some((matrix, matrix.invert()?)))
                else {
                    continue;
                };
                let mut bounds = [64, 64, 0, 0];
                for index in triangles.as_flattened() {
                    for axis in 0..2 {
                        let value = (buffers.uvs[*index as usize * 2 + axis] * 64.).round() as u32;
                        bounds[axis] = bounds[axis].min(value);
                        bounds[axis + 2] = bounds[axis + 2].max(value);
                    }
                }
                let region = face_at(bounds[0], bounds[1], slim).unwrap_or(bounds);
                faces.push(Self {
                    forward,
                    inverse,
                    bounds,
                    region,
                    raised: lifted,
                    offset,
                });
            }
        }
        faces
    }
    pub fn outline(faces: &[Self], column: u32, row: u32) -> Option<Vec<(f32, f32)>> {
        let pixel = [column, row, column + 1, row + 1];
        let mut sides: Vec<&Self> = faces
            .iter()
            .filter(|face| face.raised && face.bounds == pixel)
            .collect();
        if sides.is_empty() {
            sides.extend(faces.iter().rev().find(|face| {
                let [left, top, right, bottom] = face.bounds;
                (left..right).contains(&column) && (top..bottom).contains(&row)
            }));
        }
        let (x, y) = (column as f32, row as f32);
        let outer = is_outer(column, row);
        let mut seen = false;
        let mut corners = Vec::new();
        for face in sides {
            let screen = |u: f32, v: f32| {
                let point = face.forward.map_point((u / 64., v / 64.));
                (point.x, point.y + face.offset)
            };
            let center = screen(x + 0.5, y + 0.5);
            seen |= Self::pick(faces, center.0, center.1, outer)
                .is_some_and(|hit| (hit.column, hit.row) == (column, row));
            corners.extend([
                screen(x, y),
                screen(x + 1., y),
                screen(x + 1., y + 1.),
                screen(x, y + 1.),
            ]);
        }
        seen.then(|| hull(corners))
    }

    pub fn pick(faces: &[Self], horizontal: f32, vertical: f32, outer: bool) -> Option<Pixel> {
        faces.iter().rev().find_map(|face| {
            let [left, top, right, bottom] = face.bounds;
            if is_outer(left, top) != outer {
                return None;
            }
            let point = face.inverse.map_point((horizontal, vertical - face.offset));
            let (column, row) = (point.x * 64., point.y * 64.);
            ((left as f32..right as f32).contains(&column)
                && (top as f32..bottom as f32).contains(&row))
            .then_some(Pixel {
                column: column as u32,
                row: row as u32,
                face: face.region,
            })
        })
    }
}

fn hull(mut points: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    points.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let turn = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let mut edge: Vec<(f32, f32)> = Vec::new();
    for pass in 0..2 {
        let floor = edge.len();
        for &point in points.iter() {
            while edge.len() >= floor + 2
                && turn(edge[edge.len() - 2], edge[edge.len() - 1], point) <= 0.
            {
                edge.pop();
            }
            edge.push(point);
        }
        edge.pop();
        if pass == 0 {
            points.reverse();
        }
    }
    edge
}

pub fn editor_cape(scene: &mut Scene, slot: usize, size: [u32; 2], wave: bool, armored: bool) {
    let (frames, _) = plusrenderer::bundle::cape_sheet([size[0], size[0] / 2], size, "cape.sheet");
    let mut cape = player::cape();
    let mut template = cape.bones.remove(0);
    if armored {
        template.pivot[1] += 0.85;
        template.pivot[2] -= 1.1;
        template.cubes[0].origin[1] += 0.85;
        template.cubes[0].origin[2] -= 1.1;
    }
    let segments = if wave { 8 } else { 1 };
    let height = 16. / segments as f32;
    let mut tracks = serde_json::Map::new();
    for index in 0..segments {
        let mut bone = template.clone();
        bone.name = format!("cloth{index}");
        let drop = index as f32 * height;
        bone.pivot[1] -= drop;
        if index > 0 {
            bone.parent = Some(index - 1);
            bone.parent_name = None;
            bone.rotation = [0.; 3];
        }
        let cube = &mut bone.cubes[0];
        let overlap = if index + 1 < segments { 0.15 } else { 0. };
        cube.origin[1] += 16. - height - drop - overlap;
        cube.size[1] = height + overlap;
        for face in [Face::North, Face::South, Face::East, Face::West] {
            if let Some(region) = &mut cube.faces[face.index()] {
                region.uv[1] += drop;
                region.size[1] = height;
            }
        }
        if index > 0 {
            cube.faces[Face::Up.index()] = None;
        }
        if index + 1 < segments {
            cube.faces[Face::Down.index()] = None;
        }
        let rotation = format!(
            "{} + 3 * math.sin(query.anim_time * 210 - {})",
            if index == 0 { 12 } else { 0 },
            index * 35
        );
        tracks.insert(
            bone.name.clone(),
            serde_json::json!({"rotation":[rotation,0,0]}),
        );
        cape.bones.push(bone);
    }
    scene.load_cosmetic(slot, cape, BodySlot::Cape, None, Some([64, 32 * frames]));
    if !wave {
        return;
    }
    let clip = serde_json::json!({"format_version":"1.8.0","animations":{"wave":{"loop":true,"animation_length":12,"bones":tracks}}});
    if scene.load_animation(slot, &clip.to_string()).is_ok() {
        scene.play(slot, 0.);
    }
}

impl Gear {
    pub fn load(
        &self,
        scene: &mut Scene,
        textures: &mut Vec<Option<Image>>,
        skin: &Bytes,
        slim: bool,
    ) -> Option<usize> {
        let raised = self.load_raised(scene, textures, skin, slim);
        for (slot, texture) in self.armor.iter().enumerate() {
            let Some(image) = texture.as_ref().and_then(decode) else {
                continue;
            };
            let mut model = player::model(Arms::Wide);
            model.texture_size = [64., 32.];
            let bones = &model.bones;
            model.bones = bones
                .iter()
                .filter_map(|bone| {
                    let name = bone.name.as_str();
                    let parts: &[&str] = match slot {
                        0 => &["head"],
                        1 => &["body", "leftArm", "rightArm"],
                        2 => &["body", "leftLeg", "rightLeg"],
                        _ => &["leftLeg", "rightLeg"],
                    };
                    if !parts.contains(&name) {
                        return None;
                    }
                    let mut part = bone.clone();
                    part.parent = None;
                    part.parent_name = Some(name.into());
                    part.name = format!("armor_{name}");
                    part.locators.clear();
                    let cube = &mut part.cubes[0];
                    if name.starts_with("left") {
                        let right = model.bone(&name.replace("left", "right"))?;
                        cube.faces = bones[right].cubes[0].faces;
                        cube.toggle_mirror();
                        cube.mirror = true;
                    }
                    cube.inflate = if slot == 2 { 0.5 } else { 1. };
                    Some(part)
                })
                .collect();
            scene.load_cosmetic(textures.len(), model, BodySlot::Boots, None, None);
            textures.push(Some(image));
        }
        raised
    }

    fn load_raised(
        &self,
        scene: &mut Scene,
        textures: &mut Vec<Option<Image>>,
        skin: &Bytes,
        slim: bool,
    ) -> Option<usize> {
        if !self.raised {
            return None;
        }
        let image = image::load_from_memory(skin).ok()?;
        let pixels = image.to_rgba8();
        let mut model = player::model(if slim { Arms::Slim } else { Arms::Wide });
        model.bones.retain_mut(|bone| {
            let (parent, cover) = match bone.name.as_str() {
                "hat" => ("head", 0),
                "jacket" => ("body", 1),
                "leftSleeve" => ("leftArm", 1),
                "rightSleeve" => ("rightArm", 1),
                "leftPants" => ("leftLeg", 2),
                "rightPants" => ("rightLeg", 2),
                _ => return false,
            };
            if self.armor[cover].is_some() {
                return false;
            }
            bone.parent_name = Some(parent.into());
            true
        });
        for bone in &mut model.bones {
            bone.parent = None;
            bone.name.insert_str(0, "raised_");
            let base = bone.cubes.remove(0);
            for face in Face::ALL {
                let Some(region) = base.faces[face.index()] else {
                    continue;
                };
                let [width, height] = region.size.map(f32::abs);
                let [start, across, _, down] = base.face_quad(face);
                for row in 0..height as u32 {
                    for column in 0..width as u32 {
                        let uv = std::array::from_fn(|axis| {
                            (region.uv[axis]
                                + ([column, row][axis] as f32 + 0.5) * region.size[axis].signum())
                            .floor()
                        });
                        if pixels
                            .get_pixel_checked(uv[0] as u32, uv[1] as u32)
                            .is_none_or(|pixel| pixel[3] == 0)
                        {
                            continue;
                        }
                        let mut voxel = base.clone();
                        voxel.box_uv = false;
                        voxel.inflate = 0.;
                        voxel.faces = [Some(FaceUv { uv, size: [1., 1.] }); 6];
                        for axis in 0..3 {
                            let step_x = (across[axis] - start[axis]) / width;
                            let step_y = (down[axis] - start[axis]) / height;
                            let normal = face.normal()[axis];
                            voxel.size[axis] = step_x.abs() + step_y.abs() + normal.abs() * 0.25;
                            voxel.origin[axis] = start[axis]
                                + step_x * column as f32
                                + step_y * row as f32
                                + step_x.min(0.)
                                + step_y.min(0.)
                                + normal.min(0.) * 0.25;
                        }
                        bone.cubes.push(voxel);
                    }
                }
            }
        }
        let index = textures.len();
        scene.load_cosmetic(index, model, BodySlot::Boots, None, None);
        textures.push(decode(skin));
        Some(index)
    }
}

#[derive(Clone, PartialEq)]
pub struct FlatCanvas {
    pub skin: Bytes,
    pub slim: bool,
    pub outer: bool,
    pub hover: Option<(u32, u32)>,
    pub pan: bool,
    pub stroke: EventHandler<Stroke>,
}

const MAX_TEXEL: f32 = 256.;

const WHEEL_ZOOM: f32 = 1.15;

const BUTTON_ZOOM: f32 = 1.25;

fn fit_texel(width: f32, height: f32) -> f32 {
    ((width.min(height) - 8.) / 64.).floor().max(1.)
}

fn flat_view(width: f32, height: f32, zoom: f32, pan: (f32, f32)) -> (f32, (f32, f32)) {
    let fit = fit_texel(width, height);
    let scale = (fit * zoom).round().clamp(fit, MAX_TEXEL.max(fit));
    let reach = |side: f32| (side + scale * 64.) / 2. - 32.;
    let pan = (
        pan.0.clamp(-reach(width).max(0.), reach(width).max(0.)),
        pan.1.clamp(-reach(height).max(0.), reach(height).max(0.)),
    );
    let inset = (
        ((width - scale * 64.) / 2. + pan.0).floor(),
        ((height - scale * 64.) / 2. + pan.1).floor(),
    );
    (scale, inset)
}

fn zoom_button(title: &str, glyph: IconType) -> Button {
    Button::new()
        .ghost()
        .icon()
        .width(Size::px(26.))
        .height(Size::px(26.))
        .tooltip(title)
        .child(Icon::new(glyph).size(14.))
}

impl Component for FlatCanvas {
    fn render(&self) -> impl IntoElement {
        let mut area = use_state(|| (0f32, 0f32, 0f32, 0f32));
        let mut painting = use_state(|| false);
        let mut zoom = use_state(|| 1f32);
        let mut pan = use_state(|| (0f32, 0f32));
        let mut panning = use_state(|| None::<((f64, f64), (f32, f32))>);
        let (left, top, width, height) = area();
        let (scale, inset) = flat_view(width, height, zoom(), pan());
        let pans = self.pan;
        let slim = self.slim;
        let mut zoom_to = move |factor: f32, cursor: (f32, f32)| {
            let after = (*zoom.peek() * factor).clamp(1., MAX_TEXEL);
            let texel = ((cursor.0 - inset.0) / scale, (cursor.1 - inset.1) / scale);
            let (next, centred) = flat_view(width, height, after, (0., 0.));
            zoom.set(after);
            if after <= 1. {
                pan.set((0., 0.));
                return;
            }
            pan.set((
                cursor.0 - texel.0 * next - centred.0,
                cursor.1 - texel.1 * next - centred.1,
            ));
        };
        let centre = (width / 2., height / 2.);
        let locate = move |x: f64, y: f64| {
            let column = ((x as f32 - left - inset.0) / scale).floor();
            let row = ((y as f32 - top - inset.1) / scale).floor();
            ((0. ..64.).contains(&column) && (0. ..64.).contains(&row))
                .then_some((column as u32, row as u32))
        };
        let pixel = move |x: f64, y: f64| {
            locate(x, y)
                .filter(|&(column, row)| face_at(column, row, slim).is_some())
                .map(|(column, row)| Pixel {
                    column,
                    row,
                    face: WHOLE,
                })
        };
        let image = decode(&self.skin);
        let (outer, hovered) = (self.outer, self.hover);
        let draw = RenderCallback::new(move |context: &mut FillRenderContext| {
            let RenderTarget::Background { canvas, .. } = &context.target else {
                return;
            };
            let cell = |column: u32, row: u32, columns: u32, rows: u32| {
                Rect::from_xywh(
                    inset.0 + column as f32 * scale,
                    inset.1 + row as f32 * scale,
                    columns as f32 * scale,
                    rows as f32 * scale,
                )
            };
            canvas.save();
            canvas.clip_rect(Rect::from_xywh(0., 0., width, height), None, None);
            let ink = colors::fg_primary();
            let tint = |alpha: u8| Color::from_argb(alpha, ink.r(), ink.g(), ink.b());
            let mut paint = Paint::default();
            paint.set_color(colors::page_elevated());
            canvas.draw_rect(cell(0, 0, 64, 64), &paint);
            paint.set_color(tint(14));
            for row in 0..32 {
                for column in (row % 2..32).step_by(2) {
                    canvas.draw_rect(cell(column * 2, row * 2, 2, 2), &paint);
                }
            }
            if let Some(image) = &image {
                canvas.draw_image_rect_with_sampling_options(
                    image,
                    None,
                    cell(0, 0, 64, 64),
                    SamplingOptions::new(FilterMode::Nearest, MipmapMode::None),
                    &Paint::default(),
                );
            }
            let page = colors::page();
            let shade = |column: u32, row: u32| match face_at(column, row, slim) {
                None => 225,
                Some([face_left, face_top, ..]) if is_outer(face_left, face_top) != outer => 120,
                Some(_) => 0,
            };
            for row in 0..64 {
                let mut column = 0;
                while column < 64 {
                    let (start, alpha) = (column, shade(column, row));
                    while column < 64 && shade(column, row) == alpha {
                        column += 1;
                    }
                    if alpha > 0 {
                        paint.set_color(Color::from_argb(alpha, page.r(), page.g(), page.b()));
                        canvas.draw_rect(cell(start, row, column - start, 1), &paint);
                    }
                }
            }
            paint.set_style(PaintStyle::Stroke);
            paint.set_stroke_width(1.);
            if scale >= 6. {
                paint.set_color(tint(22));
                for line in 0..=64 {
                    let at = line as f32 * scale;
                    canvas.draw_line(
                        (inset.0 + at, inset.1),
                        (inset.0 + at, inset.1 + 64. * scale),
                        &paint,
                    );
                    canvas.draw_line(
                        (inset.0, inset.1 + at),
                        (inset.0 + 64. * scale, inset.1 + at),
                        &paint,
                    );
                }
            }
            paint.set_color(tint(70));
            for [face_left, face_top, face_right, face_bottom] in &LAYOUTS[usize::from(slim)].faces
            {
                canvas.draw_rect(
                    cell(
                        *face_left,
                        *face_top,
                        face_right - face_left,
                        face_bottom - face_top,
                    ),
                    &paint,
                );
            }
            if let Some((column, row)) = hovered {
                paint.set_color(Color::WHITE);
                canvas.draw_rect(cell(column, row, 1, 1), &paint);
            }
            canvas.restore();
        });
        let stroke = self.stroke.clone();
        let moved = self.stroke.clone();
        let released = self.stroke.clone();
        let hovering = self.stroke.clone();
        let gone = self.stroke.clone();
        rect()
            .width(Size::fill())
            .height(Size::fill())
            .cursor(if panning().is_some() {
                CursorIcon::Grabbing
            } else if pans {
                CursorIcon::Grab
            } else {
                CursorIcon::Crosshair
            })
            .background(draw)
            .cross_align(Alignment::End)
            .padding(Gaps::new_all(8.))
            .on_wheel(move |event: Event<WheelEventData>| {
                event.stop_propagation();
                let step = match event.source {
                    WheelSource::Line => WHEEL_ZOOM.ln() / 53.,
                    _ => 0.006,
                };
                let at = event.global_location;
                zoom_to(
                    (event.delta_y as f32 * step).exp(),
                    (at.x as f32 - left, at.y as f32 - top),
                );
            })
            .on_global_key_down(move |event: Event<KeyboardEventData>| {
                if !event
                    .modifiers
                    .intersects(Modifiers::CONTROL | Modifiers::META)
                {
                    return;
                }
                let Key::Character(key) = &event.key else {
                    return;
                };
                let factor = match key.as_str() {
                    "=" | "+" => BUTTON_ZOOM,
                    "-" | "_" => BUTTON_ZOOM.recip(),
                    "0" => 0.,
                    _ => return,
                };
                event.stop_propagation();
                zoom_to(factor, centre);
            })
            .on_sized(move |event: Event<SizedEventData>| {
                let frame = event.area;
                area.set_if_modified((frame.min_x(), frame.min_y(), frame.width(), frame.height()));
            })
            .on_pointer_down(move |event: Event<PointerEventData>| {
                let at = event.global_location();
                let middle = event.button() == Some(MouseButton::Middle);
                if middle || pans && event.is_primary() {
                    let start = flat_view(width, height, *zoom.peek(), (0., 0.)).1;
                    panning.set(Some(((at.x, at.y), (inset.0 - start.0, inset.1 - start.1))));
                    return;
                }
                if !event.is_primary() {
                    return;
                }
                painting.set(true);
                stroke.call(Stroke::Begin(pixel(at.x, at.y)));
            })
            .on_global_pointer_move(move |event: Event<PointerEventData>| {
                let at = event.global_location();
                if let Some((start, from)) = *panning.peek() {
                    pan.set((
                        from.0 + (at.x - start.0) as f32,
                        from.1 + (at.y - start.1) as f32,
                    ));
                    return;
                }
                if *painting.peek() {
                    moved.call(Stroke::Move(pixel(at.x, at.y)));
                }
            })
            .on_pointer_move(move |event: Event<PointerEventData>| {
                let at = event.global_location();
                hovering.call(Stroke::Hover(pixel(at.x, at.y)));
            })
            .on_pointer_leave(move |_| gone.call(Stroke::Hover(None)))
            .on_global_pointer_up(move |_: Event<PointerEventData>| {
                if panning.peek().is_some() {
                    panning.set(None);
                }
                if *painting.peek() {
                    painting.set(false);
                    released.call(Stroke::End);
                }
            })
            .child(
                rect()
                    .horizontal()
                    .cross_align(Alignment::Center)
                    .padding(Gaps::new_all(3.))
                    .corner_radius(rounded(9.))
                    .background(colors::component_bg())
                    .border(border_all_color(1., colors::component_border()))
                    .on_pointer_down(|event: Event<PointerEventData>| event.stop_propagation())
                    .child(
                        zoom_button(t("oneclient.editor.zoom_out"), IconType::Minus)
                            .on_press(move |_| zoom_to(BUTTON_ZOOM.recip(), centre)),
                    )
                    .child(
                        Button::new()
                            .ghost()
                            .small()
                            .width(Size::px(56.))
                            .height(Size::px(26.))
                            .tooltip(t("oneclient.editor.zoom_reset"))
                            .text(format!(
                                "{}%",
                                (scale / fit_texel(width, height) * 100.).round()
                            ))
                            .on_press(move |_| zoom_to(0., centre)),
                    )
                    .child(
                        zoom_button(t("oneclient.editor.zoom_in"), IconType::Plus)
                            .on_press(move |_| zoom_to(BUTTON_ZOOM, centre)),
                    ),
            )
    }
}
