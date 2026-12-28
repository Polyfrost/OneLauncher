use super::{
    page::{Selection, Shared, WardrobeData, perform_then, pet_thumbnail},
    parts::{BACK_YAW, CAPE_ZOOM, CapeSource, CoverThumb, FRONT_YAW, LookThumb},
};
use crate::components::{
    Button, ColorPicker, ContextMenu, Icon, IconType, OVERLAY_MAX_LEVEL, OverlayPopup, ScrollArea,
    Segment, SegmentedControl, TooltipPlacement,
    skin_editor::{FlatCanvas, Gear, Pixel, Preview, Stroke, WHOLE, face_at, is_outer},
    toggle_controlled,
};
use crate::hooks::{
    loaded_image, use_cached_image, use_overlay_claim_when, use_player_skin,
    wardrobe::{WardrobeAction, active_skin},
};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use bytes::Bytes;
use freya::animation::{AnimNum, Ease, Function, use_animation_transition};
use freya::elements::image::{AspectRatio, ImageHandle, image};
use freya::engine::prelude::{SkData, SkImage};
use freya::prelude::*;
use image::{Rgba, RgbaImage};
use oneclient_polyplus::api::{CosmeticType, SkinModel};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io::Cursor,
    rc::Rc,
};

const TILE: f32 = 44.;
const GAP: f32 = 6.;
const OPTION_WIDTH: f32 = 200.;
const DRAWER_WIDTH: f32 = 7. * TILE + 6. * GAP + 24.;
const SPLITTER: f32 = 12.;
const MIN_MODEL: f32 = 4. * SEGMENT_WIDTH + 8. + 16. + 8.;
const RAIL_GUTTER: f32 = TILE + 16.;
const MIN_FLAT: f32 = 400.;
const WIDE_DOCK: f32 = 600.;
const SWATCHES: usize = 3;
const LOUPE_REACH: i32 = 4;
const LOUPE_CELL: f32 = 12.;
const SEGMENT_WIDTH: f32 = 80.;
const CAPE_TILE: (f32, f32) = (60., 80.);
const COSMETIC_TILE: f32 = 60.;

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Pencil,
    Eraser,
    Fill,
    Pick,
}

impl Tool {
    const ALL: [(Self, &str); 4] = [
        (Self::Pencil, "D"),
        (Self::Eraser, "E"),
        (Self::Fill, "B"),
        (Self::Pick, "I"),
    ];
}

#[derive(Clone, PartialEq)]
enum Base {
    Current,
    Blank,
    Saved(i32),
}

#[derive(Clone, Copy, PartialEq)]
enum Drawer {
    Armor(usize),
    Back,
    Cosmetics,
}

const MATERIALS: [&str; 8] = [
    "leather",
    "chainmail",
    "iron",
    "gold",
    "copper",
    "diamond",
    "netherite",
    "turtle_scute",
];

const PIECES: [&str; 4] = ["helmet", "chestplate", "leggings", "boots"];

const PATTERNS: [&str; 18] = [
    "sentry",
    "dune",
    "coast",
    "wild",
    "ward",
    "eye",
    "vex",
    "tide",
    "snout",
    "rib",
    "spire",
    "wayfinder",
    "shaper",
    "silence",
    "raiser",
    "host",
    "flow",
    "bolt",
];

const TRIM_COLORS: [(&str, &str); 11] = [
    ("quartz", "quartz"),
    ("iron", "iron_ingot"),
    ("netherite", "netherite_ingot"),
    ("redstone", "redstone"),
    ("copper", "copper_ingot"),
    ("gold", "gold_ingot"),
    ("emerald", "emerald"),
    ("diamond", "diamond"),
    ("lapis", "lapis_lazuli"),
    ("amethyst", "amethyst_shard"),
    ("resin", "resin_brick"),
];

fn material_item(material: &str, slot: usize) -> String {
    match material {
        "turtle_scute" => "turtle_helmet".into(),
        "gold" => format!("golden_{}", PIECES[slot]),
        _ => format!("{material}_{}", PIECES[slot]),
    }
}

fn item_names() -> HashSet<String> {
    let mut names: HashSet<String> = MATERIALS
        .iter()
        .flat_map(|material| (0..4).map(move |slot| material_item(material, slot)))
        .collect();
    names.extend(PATTERNS.map(|pattern| format!("{pattern}_armor_trim_smithing_template")));
    names.extend(TRIM_COLORS.map(|(_, item)| item.to_owned()));
    names.extend((0..4).map(|slot| format!("{}_overlay", material_item("leather", slot))));
    names.insert("elytra".into());
    names
}

fn leather(image: &mut RgbaImage) {
    for pixel in image.pixels_mut() {
        for (channel, tint) in pixel.0.iter_mut().zip([0xA0, 0x65, 0x40]) {
            *channel = (u16::from(*channel) * tint / 255) as u8;
        }
    }
}

fn capitalized(name: &str) -> String {
    let mut label = name.replace('_', " ");
    label[..1].make_ascii_uppercase();
    label
}

#[derive(Clone, Default)]
struct Snapshot {
    pixels: RgbaImage,
    paper: RgbaImage,
    slim: bool,
    name: String,
    base: Option<Base>,
}

#[derive(Default)]
struct Draft {
    now: Snapshot,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    previous: Option<Pixel>,
    started: bool,
    clean: Option<(RgbaImage, bool)>,
}

fn png(image: &RgbaImage) -> Bytes {
    let mut buffer = Cursor::new(Vec::new());
    image
        .write_to(&mut buffer, image::ImageFormat::Png)
        .expect("PNG in memory");
    buffer.into_inner().into()
}

fn skin_pixels(bytes: &Bytes) -> Option<RgbaImage> {
    let pixels = image::load_from_memory(bytes).ok()?.into_rgba8();
    (pixels.dimensions() == (64, 64)).then_some(pixels)
}

impl Draft {
    fn commit(&mut self) {
        if self.undo.len() == 100 {
            self.undo.remove(0);
        }
        self.undo.push(self.now.clone());
        self.redo.clear();
    }

    fn replace(&mut self, mut next: Snapshot) {
        if !self.now.pixels.is_empty() {
            self.commit();
        }
        next.paper = next.pixels.clone();
        self.now = next;
        self.previous = None;
        self.started = false;
        self.mark_clean();
    }

    fn mark_clean(&mut self) {
        self.clean = Some((self.now.pixels.clone(), self.now.slim));
    }

    fn edited(&self) -> bool {
        self.clean
            .as_ref()
            .is_some_and(|(pixels, slim)| *pixels != self.now.pixels || *slim != self.now.slim)
    }

    fn set_slim(&mut self, slim: bool) {
        if self.now.slim != slim {
            self.commit();
            self.now.slim = slim;
        }
    }

    fn history(&mut self, redo: bool) {
        let (source, destination) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(snapshot) = source.pop() {
            destination.push(std::mem::replace(&mut self.now, snapshot));
        }
        self.previous = None;
        self.started = false;
    }

    fn paint(&mut self, stroke: Stroke, tool: Tool, color: Color) -> Option<Color> {
        let point = match stroke {
            Stroke::Begin(point) => {
                self.started = false;
                self.previous = None;
                point
            }
            Stroke::Move(point) => point,
            Stroke::Hover(_) => return None,
            Stroke::End => {
                self.previous = None;
                self.started = false;
                return None;
            }
        };
        let previous = std::mem::replace(&mut self.previous, point);
        let point = point?;
        let slim = self.now.slim;
        let old = self.now.pixels[(point.column, point.row)];
        if tool == Tool::Pick {
            return Some(Color::from_rgb(old[0], old[1], old[2]));
        }
        let erase = tool == Tool::Eraser;
        let ink = Rgba([color.r(), color.g(), color.b(), 255]);
        let ink_at = |paper: &RgbaImage, column: u32, row: u32| {
            if erase {
                paper
                    .get_pixel_checked(column, row)
                    .copied()
                    .unwrap_or(Rgba([0; 4]))
            } else {
                ink
            }
        };
        if !self.started {
            if old == ink_at(&self.now.paper, point.column, point.row) {
                return None;
            }
            self.commit();
            self.started = true;
        }
        let Snapshot { pixels, paper, .. } = &mut self.now;
        if tool == Tool::Fill {
            if old == ink {
                return None;
            }
            let [left, top, right, bottom] = if point.face == WHOLE {
                face_at(point.column, point.row, slim)?
            } else {
                point.face
            };
            let mut pending = vec![(point.column, point.row)];
            while let Some((column, row)) = pending.pop() {
                if !(left..right).contains(&column)
                    || !(top..bottom).contains(&row)
                    || pixels[(column, row)] != old
                {
                    continue;
                }
                pixels[(column, row)] = ink;
                pending.extend([
                    (column.wrapping_sub(1), row),
                    (column + 1, row),
                    (column, row.wrapping_sub(1)),
                    (column, row + 1),
                ]);
            }
        } else {
            let start = previous
                .filter(|last| last.face == point.face)
                .unwrap_or(point);
            let steps = start
                .column
                .abs_diff(point.column)
                .max(start.row.abs_diff(point.row))
                .max(1);
            for step in 0..=steps {
                let interpolate =
                    |from: u32, to: u32| (from * (steps - step) + to * step + steps / 2) / steps;
                let (column, row) = (
                    interpolate(start.column, point.column),
                    interpolate(start.row, point.row),
                );
                if face_at(column, row, slim).is_some() {
                    pixels[(column, row)] = ink_at(paper, column, row);
                }
            }
        }
        None
    }
}

#[derive(PartialEq)]
pub(super) struct Editor {
    pub data: WardrobeData,
    pub selection: Option<Selection>,
    pub shared: Shared,
}

#[derive(Clone, Copy)]
struct Session {
    owner: State<Option<uuid::Uuid>>,
    draft: State<Draft>,
    equipment: State<Equipment>,
    tool: State<Option<Tool>>,
    color: State<Color>,
    recent: State<Vec<Color>>,
    outer: State<bool>,
    raised: State<bool>,
    split: State<f32>,
    assets: State<Option<Rc<Assets>>>,
}

impl Session {
    fn get() -> Self {
        GlobalContexts::get().get_context_or_insert(|| Self {
            owner: State::create_global(None),
            draft: State::create_global(Draft::default()),
            equipment: State::create_global(Equipment::default()),
            tool: State::create_global(None),
            color: State::create_global(colors::fg_primary()),
            recent: State::create_global(Vec::new()),
            outer: State::create_global(false),
            raised: State::create_global(true),
            split: State::create_global(0.45),
            assets: State::create_global(None),
        })
    }

    fn claim(mut self, account: uuid::Uuid) {
        let owner = *self.owner.peek();
        if owner == Some(account) {
            return;
        }
        if owner.is_some() {
            self.draft.set(Draft::default());
            self.equipment.set(Equipment::default());
            self.recent.set(Vec::new());
        }
        self.owner.set(Some(account));
    }
}

fn note(text: impl Into<String>) -> Element {
    label()
        .text(text.into())
        .font_size(text_size(13.))
        .color(colors::fg_secondary())
        .into_element()
}

fn switch(state: State<bool>, first: &'static str, second: &'static str) -> SegmentedControl<bool> {
    SegmentedControl::new(state)
        .height(34.)
        .equal_width(SEGMENT_WIDTH)
        .segment(Segment::new(false).label(first))
        .segment(Segment::new(true).label(second))
}

fn reveal(visible: bool) -> f32 {
    let motion = use_animation_transition(visible, |previous, show| {
        AnimNum::new(u8::from(previous) as f32, u8::from(show) as f32)
            .time(210)
            .function(Function::Expo)
            .ease(Ease::Out)
    });
    motion.read().value()
}

fn item(handle: Option<ImageHandle>, fallback: IconType) -> Element {
    match handle {
        Some(handle) => image(handle)
            .width(Size::px(32.))
            .height(Size::px(32.))
            .sampling_mode(SamplingMode::Nearest)
            .aspect_ratio(AspectRatio::None)
            .into_element(),
        None => Icon::new(fallback).size(20.).into_element(),
    }
}

fn tile(content: Element, selected: bool, tooltip: &str) -> Button {
    let button = Button::new()
        .icon()
        .width(Size::px(TILE))
        .height(Size::px(TILE))
        .tooltip(tooltip)
        .child(content);
    if selected {
        button.primary()
    } else {
        button.secondary()
    }
}

fn loupe(pixels: &RgbaImage, (column, row): (u32, u32), (x, y): (f32, f32)) -> Element {
    let cell = |column: i32, row: i32| {
        u32::try_from(column)
            .ok()
            .zip(u32::try_from(row).ok())
            .and_then(|(column, row)| pixels.get_pixel_checked(column, row))
            .filter(|pixel| pixel[3] != 0)
            .map_or(colors::page_elevated(), |pixel| {
                Color::from_rgb(pixel[0], pixel[1], pixel[2])
            })
    };
    let mut grid = rect().vertical();
    for dy in -LOUPE_REACH..=LOUPE_REACH {
        let mut line = rect().horizontal();
        for dx in -LOUPE_REACH..=LOUPE_REACH {
            let fill = cell(column as i32 + dx, row as i32 + dy);
            let mut square = rect()
                .width(Size::px(LOUPE_CELL))
                .height(Size::px(LOUPE_CELL))
                .background(fill);
            if dx == 0 && dy == 0 {
                square = square.border(border_all_color(2., colors::on_color(fill)));
            }
            line = line.child(square);
        }
        grid = grid.child(line);
    }
    let side = LOUPE_CELL * (2 * LOUPE_REACH + 1) as f32;
    let picked = cell(column as i32, row as i32);
    rect()
        .layer(Layer::OverlayLevel(OVERLAY_MAX_LEVEL))
        .position(Position::new_global().left(x + 18.).top(y + 18.))
        .interactive(false)
        .vertical()
        .cross_align(Alignment::Center)
        .spacing(6.)
        .child(
            rect()
                .padding(Gaps::new_all(2.))
                .corner_radius(rounded(side / 2. + 2.))
                .background(colors::fg_secondary())
                .shadow(Shadow::from((
                    0.,
                    6.,
                    18.,
                    0.,
                    Color::from_argb(110, 0, 0, 0),
                )))
                .child(
                    rect()
                        .corner_radius(rounded(side / 2.))
                        .overflow(Overflow::Clip)
                        .child(grid),
                ),
        )
        .child(
            rect()
                .padding(Gaps::new_symmetric(3., 8.))
                .corner_radius(rounded(6.))
                .background(colors::card())
                .border(border_all_color(1., colors::component_border()))
                .child(
                    label()
                        .text(colors::format_hex(picked))
                        .font_size(text_size(12.))
                        .color(colors::fg_primary()),
                ),
        )
        .into_element()
}

fn heading(text: impl Into<String>) -> Element {
    rect()
        .padding(Gaps::new(6., 0., 0., 0.))
        .child(note(text))
        .into_element()
}

fn option(text: &str, on: bool, enabled: bool, on_toggle: EventHandler<()>) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(8.)
        .padding(Gaps::new_symmetric(2., 0.))
        .opacity(if enabled { 1. } else { 0.5 })
        .child(
            label()
                .text(text.to_string())
                .font_size(text_size(13.))
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .width(Size::flex(1.))
                .color(colors::fg_primary()),
        )
        .child(toggle_controlled(on, on_toggle).disabled(!enabled))
        .into_element()
}

fn grid() -> Rect {
    rect()
        .horizontal()
        .width(Size::fill())
        .spacing(GAP)
        .content(Content::wrap_spacing(GAP))
}

fn untitled(data: &WardrobeData) -> String {
    (1..)
        .map(|number: u32| tf("oneclient.editor.untitled", &[&number]))
        .find(|name| {
            data.skins
                .iter()
                .flat_map(|list| &list.skins)
                .all(|skin| &skin.name != name)
        })
        .unwrap_or_default()
}

const SOURCE_ROW: f32 = 32.;
const SOURCE_ROWS: usize = 6;

#[derive(Clone, PartialEq)]
struct Source {
    base: Base,
    label: String,
    url: Option<String>,
}

#[derive(Clone, PartialEq)]
struct SourceMenu {
    selected: Base,
    starts: Vec<Source>,
    saved: Vec<Source>,
    on_pick: EventHandler<Base>,
}

impl Component for SourceMenu {
    fn render(&self) -> impl IntoElement {
        let mut open = use_state(|| false);
        let mut hovering = use_state(|| false);
        let is_open = open();
        use_overlay_claim_when(is_open);
        let chosen = self
            .starts
            .iter()
            .chain(&self.saved)
            .find(|source| source.base == self.selected)
            .unwrap_or(&self.starts[0])
            .clone();
        let row = |source: &Source| {
            let on_pick = self.on_pick.clone();
            let base = source.base.clone();
            SourceRow {
                source: source.clone(),
                checked: source.base == self.selected,
                on_press: EventHandler::new(move |()| {
                    on_pick.call(base.clone());
                    open.set(false);
                }),
            }
            .into_element()
        };
        let heading = |key: &'static str| {
            label()
                .text(t(key))
                .font_size(text_size(11.))
                .color(colors::fg_secondary())
                .margin(Gaps::new(6., 8., 2., 8.))
        };
        let visible = self.saved.len().min(SOURCE_ROWS) as f32;
        rect()
            .width(Size::px(220.))
            .on_global_key_down(move |event: Event<KeyboardEventData>| {
                if event.key == Key::Named(NamedKey::Escape) {
                    open.set_if_modified(false);
                }
            })
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(34.))
                    .horizontal()
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .spacing(8.)
                    .padding(Gaps::new_symmetric(0., 12.))
                    .corner_radius(rounded(8.))
                    .border(border_all_color(1., colors::component_border()))
                    .background(if hovering() || is_open {
                        colors::ghost_overlay_hover()
                    } else {
                        colors::ghost_overlay()
                    })
                    .on_pointer_enter(move |_| hovering.set(true))
                    .on_pointer_leave(move |_| hovering.set(false))
                    .on_global_pointer_up(move |_| open.set_if_modified(false))
                    .on_press(move |event: Event<PressEventData>| {
                        event.prevent_default();
                        event.stop_propagation();
                        open.toggle();
                    })
                    .child(SkinFace {
                        url: chosen.url.clone(),
                        size: 20.,
                    })
                    .child(
                        label()
                            .text(chosen.label)
                            .width(Size::flex(1.))
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .font_size(text_size(13.))
                            .color(colors::fg_primary()),
                    )
                    .child(
                        Icon::new(IconType::ChevronDown)
                            .size(14.)
                            .color(colors::fg_secondary()),
                    ),
            )
            .maybe_child(is_open.then(|| {
                rect().width(Size::px(0.)).height(Size::px(0.)).child(
                    rect()
                        .layer(Layer::Overlay)
                        .width(Size::px(220.))
                        .margin(Gaps::new(6., 0., 0., 0.))
                        .padding(Gaps::new_all(4.))
                        .spacing(2.)
                        .corner_radius(rounded(10.))
                        .border(border_all_color(1., colors::component_border()))
                        .background(colors::page_elevated())
                        .shadow(Shadow::from((
                            0.,
                            8.,
                            24.,
                            0.,
                            Color::from_argb(90, 0, 0, 0),
                        )))
                        .child(heading("oneclient.editor.start_from"))
                        .children(self.starts.iter().map(row))
                        .maybe_child(
                            (!self.saved.is_empty())
                                .then(|| heading("oneclient.editor.saved_list").into_element()),
                        )
                        .maybe_child((!self.saved.is_empty()).then(|| {
                            ScrollArea::new()
                                .height(Size::px(visible * SOURCE_ROW + (visible - 1.) * 2.))
                                .spacing(2.)
                                .children(self.saved.iter().map(row))
                                .into_element()
                        })),
                )
            }))
    }
}

#[derive(Clone, PartialEq)]
struct SourceRow {
    source: Source,
    checked: bool,
    on_press: EventHandler<()>,
}

impl Component for SourceRow {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let on_press = self.on_press.clone();
        rect()
            .width(Size::fill())
            .height(Size::px(SOURCE_ROW))
            .horizontal()
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(8.)
            .padding(Gaps::new_symmetric(0., 8.))
            .corner_radius(rounded(6.))
            .background(if hovering() {
                colors::ghost_overlay_hover()
            } else {
                Color::TRANSPARENT
            })
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| on_press.call(()))
            .child(SkinFace {
                url: self.source.url.clone(),
                size: 20.,
            })
            .child(
                label()
                    .text(self.source.label.clone())
                    .width(Size::flex(1.))
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .font_size(text_size(13.))
                    .color(colors::fg_primary()),
            )
            .maybe_child(self.checked.then(|| {
                Icon::new(IconType::Check)
                    .size(14.)
                    .color(colors::brand())
                    .into_element()
            }))
    }
}

#[derive(Clone, PartialEq)]
struct SkinFace {
    url: Option<String>,
    size: f32,
}

impl Component for SkinFace {
    fn render(&self) -> impl IntoElement {
        let query = use_cached_image(self.url.clone(), 0);
        let mut cache = use_state(|| None::<(String, ImageHandle)>);
        let cached = cache
            .read()
            .clone()
            .filter(|(url, _)| Some(url) == self.url.as_ref());
        let face = cached.map(|(_, face)| face).or_else(|| {
            let (url, bytes) = loaded_image(self.url.as_deref(), &query)?;
            let face = face_image(&bytes)?;
            cache.set(Some((url, face.clone())));
            Some(face)
        });
        let radius = rounded(4.);
        rect()
            .width(Size::px(self.size))
            .height(Size::px(self.size))
            .corner_radius(radius)
            .maybe(face.is_none(), |el| {
                el.background(colors::ghost_overlay_hover())
                    .border(border_all_color(1., colors::component_border()))
            })
            .maybe_child(face.map(|face| {
                image(face)
                    .width(Size::px(self.size))
                    .height(Size::px(self.size))
                    .aspect_ratio(AspectRatio::None)
                    .sampling_mode(SamplingMode::Nearest)
                    .corner_radius(radius)
            }))
    }
}

fn face_image(bytes: &Bytes) -> Option<ImageHandle> {
    let skin = image::load_from_memory(bytes).ok()?.into_rgba8();
    if skin.width() < 48 || skin.height() < 16 {
        return None;
    }
    let mut face = image::imageops::crop_imm(&skin, 8, 8, 8, 8).to_image();
    let hat = image::imageops::crop_imm(&skin, 40, 8, 8, 8).to_image();
    image::imageops::overlay(&mut face, &hat, 0, 0);
    handle(png(&face))
}

fn handle(bytes: Bytes) -> Option<ImageHandle> {
    let image = SkImage::from_encoded(unsafe { SkData::new_bytes(&bytes) })?;
    Some(ImageHandle::new(image, bytes))
}

fn discard_prompt(
    name: String,
    mut pending: State<Option<Base>>,
    mut wanted: State<Option<Base>>,
) -> Element {
    let template = t("oneclient.editor.unsaved_body");
    let body = template.replace("%s", &name);
    OverlayPopup::new()
        .on_close(move |_| pending.set(None))
        .child(
            rect()
                .width(Size::window_percent(100.))
                .height(Size::window_percent(100.))
                .center()
                .child(
                    rect()
                        .vertical()
                        .width(Size::px(400.))
                        .max_width(Size::window_percent(90.))
                        .spacing(14.)
                        .padding(Gaps::new_all(20.))
                        .corner_radius(rounded(14.))
                        .background(colors::card())
                        .border(border_all_color(1., colors::component_border()))
                        .child(
                            label()
                                .text(t("oneclient.editor.unsaved"))
                                .font_size(text_size(16.))
                                .font_weight(FontWeight::SEMI_BOLD)
                                .color(colors::fg_primary()),
                        )
                        .child(
                            label()
                                .text(body)
                                .font_size(text_size(12.))
                                .width(Size::fill())
                                .color(colors::fg_secondary()),
                        )
                        .child(
                            rect()
                                .horizontal()
                                .width(Size::fill())
                                .main_align(Alignment::End)
                                .spacing(8.)
                                .child(
                                    Button::new()
                                        .secondary()
                                        .text(t("oneclient.editor.keep_editing"))
                                        .on_press(move |_| pending.set(None)),
                                )
                                .child(
                                    Button::new()
                                        .danger()
                                        .text(t("oneclient.editor.discard"))
                                        .on_press(move |_| {
                                            wanted.set(pending.peek().clone());
                                            pending.set(None);
                                        }),
                                ),
                        ),
                ),
        )
        .into_element()
}

fn divider(vertical: bool) -> Rect {
    let line = rect().background(colors::component_border());
    if vertical {
        line.width(Size::px(1.)).height(Size::px(24.))
    } else {
        line.width(Size::px(28.)).height(Size::px(1.))
    }
}

impl Component for Editor {
    fn render(&self) -> impl IntoElement {
        let data = &self.data;
        let shared = self.shared;
        let session = use_hook(Session::get);
        session.claim(data.account);
        let Session {
            mut draft,
            mut outer,
            raised,
            mut tool,
            mut color,
            mut recent,
            mut split,
            mut assets,
            equipment,
            ..
        } = session;
        let mut slim_choice = use_state(|| draft.peek().now.slim);
        let mut slim_seen = use_state(|| draft.peek().now.slim);
        let mut cursor = use_state(|| (0f32, 0f32));
        let mut hover_pixel = use_state(|| None::<(u32, u32)>);
        let mut menu_at = use_state(|| None::<(f32, f32)>);
        let mut anchor = use_state(|| (0., 0.));
        let mut body_width = use_state(|| 0f32);
        let mut dragging = use_state(|| None::<(f32, f32)>);
        let mut open = use_state(|| None::<Drawer>);
        let mut shown = use_state(|| Drawer::Armor(0));
        let mut drawer_size = use_state(|| (0f32, 0f32));
        let mut panel_height = use_state(|| 0f32);
        let mut rail_height = use_state(|| 0f32);
        let mut pending = use_state(|| None::<Base>);
        let mut drawer_scroll = use_scroll_controller(ScrollConfig::default);
        let mut scroll_to = use_state(|| None::<usize>);
        let marks = use_state(|| [None::<f32>; 3]);
        let encoded = use_hook(|| Rc::new(RefCell::new((RgbaImage::default(), Bytes::new()))));
        let fold = reveal(open().is_some());
        let initial = match self.selection {
            Some(Selection::Skin(id)) => Base::Saved(id),
            _ => Base::Current,
        };
        let mut wanted = use_state(move || draft.peek().now.pixels.is_empty().then_some(initial));
        let target = wanted.read().clone();
        let base = target
            .clone()
            .or_else(|| draft.peek().now.base.clone())
            .unwrap_or(Base::Current);
        let saved = match base {
            Base::Saved(id) => data.skin(id),
            _ => None,
        };
        let current = data.look.as_ref().and_then(active_skin);
        let url = saved
            .map(|skin| skin.url.clone())
            .or_else(|| current.map(|skin| skin.url.clone()));
        let query = use_cached_image(url.clone(), 0);
        let fallback = use_player_skin(data.uuid.clone());
        use_hook(move || {
            if assets.peek().is_some() {
                return;
            }
            spawn(async move {
                assets.set(Some(Rc::new(Assets::load().await)));
            });
        });
        if target == Some(Base::Blank) {
            let slim = draft.peek().now.slim;
            draft.write().replace(Snapshot {
                pixels: RgbaImage::from_fn(64, 64, |column, row| {
                    if face_at(column, row, slim).is_some() && !is_outer(column, row) {
                        image::Rgba([200, 200, 200, 255])
                    } else {
                        image::Rgba([0, 0, 0, 0])
                    }
                }),
                slim,
                name: t("oneclient.editor.blank").into(),
                base: target.clone(),
                ..Default::default()
            });
            wanted.set(None);
        } else if let Some(target) = target {
            let bytes = url.as_ref().map_or_else(
                || Some(fallback.0.clone()),
                |url| loaded_image(Some(url), &query).map(|(_, bytes)| bytes),
            );
            if let Some(bytes) = bytes {
                let slim = saved
                    .map(|skin| skin.model == SkinModel::Slim)
                    .or_else(|| current.map(|skin| skin.variant == oneclient_mc::SkinVariant::Slim))
                    .unwrap_or(fallback.1);
                let name = saved
                    .map(|skin| skin.name.clone())
                    .unwrap_or_else(|| t("oneclient.editor.current").into());
                match skin_pixels(&bytes) {
                    Some(pixels) => draft.write().replace(Snapshot {
                        pixels,
                        slim,
                        name,
                        base: Some(target),
                        ..Default::default()
                    }),
                    None => {
                        let mut status = shared.status;
                        status.set(Some(t("oneclient.editor.invalid").into()));
                    }
                }
                wanted.set(None);
            }
        }
        if draft.read().now.pixels.is_empty() {
            return note(if wanted.read().is_some() {
                t("oneclient.wardrobe.skins.loading")
            } else {
                t("oneclient.editor.invalid")
            });
        }
        let actual = draft.peek().now.slim;
        if slim_choice() != slim_seen() {
            draft.write().set_slim(slim_choice());
            slim_seen.set(slim_choice());
        } else if actual != slim_choice() {
            slim_choice.set(actual);
            slim_seen.set(actual);
        }
        let document = draft.read();
        let skin = {
            let mut cache = encoded.borrow_mut();
            if cache.0 != document.now.pixels {
                *cache = (document.now.pixels.clone(), png(&document.now.pixels));
            }
            cache.1.clone()
        };
        let slim = document.now.slim;
        if recent.read().is_empty() {
            let mut counts = HashMap::new();
            for pixel in document.now.pixels.pixels().filter(|pixel| pixel[3] != 0) {
                *counts.entry(pixel.0).or_insert(0usize) += 1;
            }
            let mut palette: Vec<_> = counts.into_iter().collect();
            palette.sort_by_key(|(rgba, count)| (std::cmp::Reverse(*count), *rgba));
            recent.set(
                palette
                    .into_iter()
                    .take(SWATCHES)
                    .map(|([red, green, blue, _], _)| Color::from_rgb(red, green, blue))
                    .collect(),
            );
        }
        let save_name = match base {
            Base::Saved(_) => None,
            _ => Some(untitled(data)),
        };
        let loaded = assets.read().clone();
        let source_menu = SourceMenu {
            selected: base.clone(),
            starts: vec![
                Source {
                    base: Base::Current,
                    label: t("oneclient.editor.current").into(),
                    url: current.map(|skin| skin.url.clone()),
                },
                Source {
                    base: Base::Blank,
                    label: t("oneclient.editor.blank").into(),
                    url: None,
                },
            ],
            saved: data
                .skins
                .iter()
                .flat_map(|list| &list.skins)
                .map(|skin| Source {
                    base: Base::Saved(skin.id),
                    label: skin.name.clone(),
                    url: Some(skin.url.clone()),
                })
                .collect(),
            on_pick: EventHandler::new(move |next: Base| {
                if draft.peek().edited() {
                    pending.set(Some(next));
                } else {
                    wanted.set(Some(next));
                }
            }),
        };

        let choices = equipment.read();
        let mut gear = Gear {
            raised: raised(),
            ..Default::default()
        };
        if let Some(assets) = loaded.as_deref() {
            gear.armor = std::array::from_fn(|slot| assets.armor(slot, &choices.pieces[slot]));
            if choices.elytra {
                gear.wings = assets.0.get("entity/equipment/wings/elytra").cloned();
                gear.elytra = gear.wings.is_some();
            }
        }
        let mut cape = choices.cape.clone().unwrap_or_else(|| data.current_cape());
        if !gear.elytra {
            gear.wave = choices.wave;
        } else if choices.bare_elytra || cape.is_none() {
            cape = None;
        } else {
            gear.wings = None;
        }
        let cosmetics = data.look_cosmetics(
            choices.worn.as_ref().unwrap_or(&data.equipped()),
            Vec::new(),
        );
        let painter = move |flat: bool| {
            EventHandler::new(move |stroke: Stroke| {
                let Some(active) = *tool.peek() else {
                    return;
                };
                if let Stroke::Hover(point) | Stroke::Begin(point) | Stroke::Move(point) = &stroke {
                    hover_pixel.set_if_modified(point.map(|point| (point.column, point.row)));
                }
                if let Stroke::Hover(_) = &stroke {
                    return;
                }
                if let Stroke::Begin(Some(point)) = &stroke {
                    if flat {
                        outer.set_if_modified(is_outer(point.column, point.row));
                    }
                    if matches!(active, Tool::Pencil | Tool::Fill) {
                        let ink = *color.peek();
                        let mut list = recent.write();
                        list.retain(|swatch| *swatch != ink);
                        list.insert(0, ink);
                        list.truncate(SWATCHES);
                    }
                }
                let picked = draft.write().paint(stroke, active, *color.peek());
                if let Some(picked) = picked {
                    color.set(picked);
                    tool.set(Some(Tool::Pencil));
                }
            })
        };
        let marked = hover_pixel().filter(|_| tool().is_some());
        let preview = Preview {
            skin: (skin.clone(), slim),
            gear,
            outer: outer(),
            hover: marked.filter(|_| open().is_none()),
            stroke: (open().is_none() && tool().is_some()).then(|| painter(false)),
        };
        let model = LookThumb {
            editor: Some(preview),
            uuid: data.uuid.clone(),
            skin: None,
            cape,
            cosmetics,
            emote: None,
            particle_color: data.particle_color(),
            yaw: if open() == Some(Drawer::Back) {
                BACK_YAW
            } else {
                FRONT_YAW
            },
            zoom: 1.,
            interactive: true,
            solo: false,
        };

        let icon = |name: &str| loaded.as_deref().and_then(|assets| assets.icon(name));
        let mut toggle = move |drawer: Drawer| {
            if open() == Some(drawer) {
                open.set(None);
            } else {
                shown.set(drawer);
                open.set(Some(drawer));
            }
        };
        let slot_titles = [
            t("oneclient.editor.helmet"),
            t("oneclient.editor.chest"),
            t("oneclient.editor.legs"),
            t("oneclient.editor.boots"),
        ];
        let rail_button = |content: Element, worn: bool, drawer: Drawer, title: &str| {
            let selected = open() == Some(drawer);
            let button = Button::new()
                .icon()
                .width(Size::px(TILE))
                .height(Size::px(TILE))
                .tooltip(title)
                .tooltip_placement(TooltipPlacement::Right)
                .child(
                    rect()
                        .opacity(if worn || selected { 1. } else { 0.45 })
                        .child(content),
                )
                .on_press(move |_| toggle(drawer));
            if selected {
                button.primary()
            } else {
                button.ghost()
            }
        };
        let rail_top = ((panel_height() - rail_height()) / 2.).max(8.).floor();
        let mut rail = rect()
            .vertical()
            .cross_align(Alignment::Center)
            .spacing(4.)
            .padding(Gaps::new_all(4.))
            .background(colors::card())
            .corner_radius(rounded(12.))
            .position(Position::new_absolute().left(8.).top(rail_top))
            .layer(Layer::Relative(5))
            .on_sized(move |event: Event<SizedEventData>| {
                rail_height.set_if_modified(event.data().area.height());
            });
        for (slot, title) in slot_titles.into_iter().enumerate() {
            let worn = choices.pieces[slot].material.as_ref();
            let shown_item = material_item(worn.map_or("iron", |material| material), slot);
            rail = rail.child(rail_button(
                item(icon(&shown_item), IconType::Square),
                worn.is_some(),
                Drawer::Armor(slot),
                title,
            ));
        }
        rail = rail
            .child(rail_button(
                item(icon("elytra"), IconType::Square),
                choices.elytra || choices.cape.as_ref().is_some_and(Option::is_some),
                Drawer::Back,
                t("oneclient.editor.back"),
            ))
            .child(divider(false))
            .child(rail_button(
                Icon::new(IconType::FaceSmile).size(20.).into_element(),
                choices.worn.is_some(),
                Drawer::Cosmetics,
                t("oneclient.editor.cosmetics"),
            ));

        let (drawer_body, widest) = choices.drawer(
            shown(),
            equipment,
            data,
            loaded.as_deref(),
            (scroll_to, marks),
        );
        let drawer_width = (widest.max(160.) + 24.).min(DRAWER_WIDTH);
        if let Some(index) = scroll_to()
            && let [Some(first), ..] = marks()
            && let Some(target) = marks()[index]
        {
            drawer_scroll.animate_from(drawer_scroll.position());
            drawer_scroll.scroll_to_y(-(target - first).round() as i32);
            scroll_to.set(None);
        }
        drop(choices);
        let drawer = (fold > 0.).then(|| {
            let (width, height) = drawer_size();
            let top = rail_top.min(panel_height() - height - 8.).max(8.);
            let reach = rail_height().max(160.);
            rect()
                .position(Position::new_absolute().left(TILE + 28.).top(top))
                .layer(Layer::Relative(5))
                .on_pointer_down(|event: Event<PointerEventData>| event.stop_propagation())
                .width(Size::px(width * fold))
                .height(Size::px(height * fold))
                .opacity(fold.min(1.))
                .overflow(Overflow::Clip)
                .corner_radius(rounded(12.))
                .child(
                    rect()
                        .width(Size::px(drawer_width))
                        .background(colors::card())
                        .corner_radius(rounded(12.))
                        .border(border_all_color(1., colors::component_border()))
                        .on_sized(move |event: Event<SizedEventData>| {
                            let area = event.data().area;
                            drawer_size.set_if_modified((area.width(), area.height()));
                        })
                        .child(
                            ScrollArea::new()
                                .scroll_controller(drawer_scroll)
                                .reset_key(match shown() {
                                    Drawer::Armor(slot) => slot as u64,
                                    Drawer::Back => 4,
                                    Drawer::Cosmetics => 5,
                                })
                                .width(Size::px(drawer_width))
                                .height(Size::px(reach))
                                .padding(Gaps::new(6., 12., 12., 12.))
                                .spacing(8.)
                                .children(drawer_body),
                        ),
                )
        });

        let available = (body_width() - SPLITTER).max(0.);
        let drawing = open().is_none();
        let model_width = if drawing {
            (available * split())
                .min(available - MIN_FLAT)
                .max(MIN_MODEL)
                .min(available)
                .round()
        } else {
            body_width()
        };
        let flat_width = available - model_width;
        let model_panel = rect()
            .vertical()
            .width(Size::px(model_width))
            .height(Size::fill())
            .content(Content::Flex)
            .spacing(8.)
            .padding(Gaps::new_all(8.))
            .background(colors::page_elevated())
            .corner_radius(rounded(12.))
            .on_sized(move |event: Event<SizedEventData>| {
                panel_height.set_if_modified(event.data().area.height());
            })
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .padding(Gaps::new(
                        0.,
                        RAIL_GUTTER * (1. - fold),
                        0.,
                        RAIL_GUTTER + (TILE + 36. + DRAWER_WIDTH - RAIL_GUTTER) * fold,
                    ))
                    .child(model),
            )
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .main_align(Alignment::Center)
                    .spacing(8.)
                    .child(switch(
                        slim_choice,
                        t("oneclient.wardrobe.skins.classic"),
                        t("oneclient.wardrobe.skins.slim"),
                    ))
                    .child(switch(
                        raised,
                        t("oneclient.editor.flat"),
                        t("oneclient.editor.raised"),
                    )),
            )
            .child(rail)
            .maybe_child(drawer);
        let splitter = rect()
            .width(Size::px(SPLITTER))
            .height(Size::fill())
            .main_align(Alignment::Center)
            .cross_align(Alignment::Center)
            .cursor(CursorIcon::ColResize)
            .child(
                rect()
                    .width(Size::px(4.))
                    .height(Size::px(40.))
                    .corner_radius(rounded(2.))
                    .background(if dragging().is_some() {
                        colors::brand()
                    } else {
                        colors::component_border()
                    }),
            )
            .on_pointer_down(move |event: Event<PointerEventData>| {
                dragging.set(Some((event.global_location().x as f32, model_width)));
            })
            .on_global_pointer_move(move |event: Event<PointerEventData>| {
                if let Some((start, width)) = *dragging.peek()
                    && available > 0.
                {
                    let moved = event.global_location().x as f32 - start;
                    split.set(((width + moved) / available).clamp(0., 1.));
                }
            })
            .on_global_pointer_up(move |_: Event<PointerEventData>| {
                if dragging.peek().is_some() {
                    dragging.set(None);
                }
            });

        let mut tools = rect().horizontal().spacing(4.);
        for ((kind, key), (glyph, title)) in Tool::ALL.into_iter().zip([
            (IconType::Pencil01, t("oneclient.editor.pencil")),
            (IconType::Eraser, t("oneclient.editor.eraser")),
            (IconType::PaintPour, t("oneclient.editor.fill")),
            (IconType::Eyedropper, t("oneclient.editor.pick")),
        ]) {
            let button = Button::new()
                .icon()
                .tooltip(format!("{title} ({key})"))
                .tooltip_placement(TooltipPlacement::Top)
                .child(Icon::new(glyph).size(19.))
                .on_press(move |_| {
                    let next = (*tool.peek() != Some(kind)).then_some(kind);
                    tool.set(next);
                });
            tools = tools.child(if tool() == Some(kind) {
                button.primary()
            } else {
                button.ghost()
            });
        }
        let mut swatches = rect().horizontal().spacing(6.);
        for swatch in recent.read().iter().copied() {
            let selected = swatch == color();
            swatches = swatches.child(
                rect()
                    .width(Size::px(22.))
                    .height(Size::px(22.))
                    .background(swatch)
                    .corner_radius(rounded(6.))
                    .border(border_all_color(
                        if selected { 2. } else { 1. },
                        if selected {
                            colors::fg_primary()
                        } else {
                            colors::component_border()
                        },
                    ))
                    .cursor(CursorIcon::Pointer)
                    .on_press(move |_| {
                        color.set(swatch);
                        if !matches!(*tool.peek(), Some(Tool::Pencil | Tool::Fill)) {
                            tool.set(Some(Tool::Pencil));
                        }
                    }),
            );
        }
        let paints = rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(10.)
            .child(tools)
            .child(divider(true))
            .child(ColorPicker::new(color(), move |value| color.set(value)).width(136.))
            .child(swatches);
        let layer = switch(
            outer,
            t("oneclient.editor.base"),
            t("oneclient.editor.outer"),
        );
        let dock = rect()
            .cross_align(Alignment::Center)
            .spacing(10.)
            .child(paints);
        let dock = if flat_width >= WIDE_DOCK {
            dock.horizontal().child(divider(true)).child(layer)
        } else {
            dock.vertical().child(layer)
        };
        let flat_panel = rect()
            .vertical()
            .width(Size::flex(1.))
            .height(Size::fill())
            .content(Content::Flex)
            .spacing(8.)
            .padding(Gaps::new_all(8.))
            .cross_align(Alignment::Center)
            .background(colors::page_elevated())
            .corner_radius(rounded(12.))
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .child(FlatCanvas {
                        skin: skin.clone(),
                        slim,
                        outer: outer(),
                        hover: marked,
                        pan: tool().is_none(),
                        stroke: painter(true),
                    }),
            )
            .child(dock);

        let account = data.account;
        let restore = current.map(|skin| {
            (
                skin.url.clone(),
                skin.variant == oneclient_mc::SkinVariant::Slim,
            )
        });
        let exported = skin.clone();
        let export = move |()| {
            let bytes = exported.clone();
            let mut status = shared.status;
            spawn(async move {
                if let Some(file) = rfd::AsyncFileDialog::new()
                    .add_filter("PNG", &["png"])
                    .set_file_name("skin.png")
                    .save_file()
                    .await
                {
                    status.set(Some(match file.write(&bytes).await {
                        Ok(()) => t("oneclient.editor.exported").to_string(),
                        Err(error) => error.to_string(),
                    }));
                }
            });
        };
        let save = move |equip: bool| {
            let bytes = skin.clone();
            let restore = restore.clone().filter(|_| !equip);
            let save_name = save_name.clone();
            move |()| {
                let (slim, name) = {
                    let document = draft.peek();
                    (
                        document.now.slim,
                        save_name
                            .clone()
                            .unwrap_or_else(|| document.now.name.clone()),
                    )
                };
                let path = std::env::temp_dir().join("oneclient-skin-editor.png");
                if let Err(error) = std::fs::write(&path, &bytes) {
                    let mut status = shared.status;
                    status.set(Some(error.to_string()));
                    return;
                }
                perform_then(
                    shared.action,
                    shared.status,
                    WardrobeAction::AddSkinFile {
                        account,
                        path,
                        slim,
                        name: Some(name),
                        restore: restore.clone(),
                    },
                    move || {
                        let mut document = draft.write();
                        document.undo.clear();
                        document.mark_clean();
                    },
                );
            }
        };
        let history = |redo: bool| {
            Button::new()
                .icon()
                .ghost()
                .tooltip(if redo {
                    t("oneclient.editor.redo")
                } else {
                    t("oneclient.editor.undo")
                })
                .child(
                    Icon::new(if redo {
                        IconType::RefreshCw01
                    } else {
                        IconType::RefreshCcw02
                    })
                    .size(16.),
                )
                .disabled(if redo {
                    document.redo.is_empty()
                } else {
                    document.undo.is_empty()
                })
                .on_press(move |_| draft.write().history(redo))
        };
        let toolbar = rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .width(Size::fill())
            .content(Content::Flex)
            .child(
                rect()
                    .horizontal()
                    .width(Size::flex(1.))
                    .spacing(4.)
                    .child(history(false))
                    .child(history(true)),
            )
            .child(source_menu.into_element())
            .child(
                rect()
                    .horizontal()
                    .width(Size::flex(1.))
                    .main_align(Alignment::End)
                    .child(
                        rect()
                            .on_sized(move |event: Event<SizedEventData>| {
                                let frame = event.data().area;
                                anchor.set_if_modified((frame.max_x(), frame.max_y() + 4.));
                            })
                            .child(
                                Button::new()
                                    .primary()
                                    .height(Size::px(34.))
                                    .text(t("oneclient.editor.save"))
                                    .on_press(move |_| menu_at.set(Some(*anchor.peek()))),
                            ),
                    ),
            )
            .maybe_child(menu_at().map(|(x, y)| {
                ContextMenu::new(x, y)
                    .open_leftwards()
                    .action(
                        IconType::Check,
                        t("oneclient.editor.save_equip"),
                        save(true),
                    )
                    .action(
                        IconType::Plus,
                        t("oneclient.editor.save_skins"),
                        save(false),
                    )
                    .action(IconType::Download01, t("oneclient.editor.export"), export)
                    .on_close(move |()| menu_at.set(None))
            }));
        rect()
            .vertical()
            .spacing(12.)
            .width(Size::fill())
            .height(Size::flex(1.))
            .content(Content::Flex)
            .on_global_key_down(move |event: Event<KeyboardEventData>| {
                if event.key == Key::Named(NamedKey::Escape) && open.peek().is_some() {
                    event.stop_propagation();
                    open.set(None);
                    return;
                }
                let Key::Character(key) = &event.key else {
                    return;
                };
                if !event
                    .modifiers
                    .intersects(Modifiers::CONTROL | Modifiers::META | Modifiers::ALT)
                {
                    if open.peek().is_some() {
                        return;
                    }
                    if let Some((kind, _)) = Tool::ALL
                        .into_iter()
                        .find(|(_, letter)| key.eq_ignore_ascii_case(letter))
                    {
                        event.stop_propagation();
                        tool.set(Some(kind));
                    } else if key.eq_ignore_ascii_case("c") && !recent.peek().is_empty() {
                        event.stop_propagation();
                        let list = recent.peek().clone();
                        let next = list
                            .iter()
                            .position(|swatch| *swatch == *color.peek())
                            .map_or(0, |index| (index + 1) % list.len());
                        color.set(list[next]);
                        if !matches!(*tool.peek(), Some(Tool::Pencil | Tool::Fill)) {
                            tool.set(Some(Tool::Pencil));
                        }
                    }
                    return;
                }
                let redo = key.eq_ignore_ascii_case("y");
                if redo || key.eq_ignore_ascii_case("z") {
                    event.stop_propagation();
                    draft
                        .write()
                        .history(redo || event.modifiers.contains(Modifiers::SHIFT));
                }
            })
            .on_global_pointer_move(move |event: Event<PointerEventData>| {
                if *tool.peek() == Some(Tool::Pick) {
                    let at = event.global_location();
                    cursor.set_if_modified((at.x as f32, at.y as f32));
                }
            })
            .child(toolbar)
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .content(Content::Flex)
                    .on_sized(move |event: Event<SizedEventData>| {
                        body_width.set_if_modified(event.data().area.width());
                    })
                    .child(model_panel)
                    .maybe_child(drawing.then_some(splitter))
                    .maybe_child(drawing.then_some(flat_panel)),
            )
            .maybe_child(
                hover_pixel()
                    .filter(|_| tool() == Some(Tool::Pick))
                    .map(|pixel| loupe(&draft.peek().now.pixels, pixel, cursor())),
            )
            .maybe_child(pending.read().is_some().then(|| {
                let name = draft.peek().now.name.clone();
                discard_prompt(name, pending, wanted)
            }))
            .into_element()
    }
}

#[derive(Default)]
struct Assets(HashMap<String, Bytes>);

impl Assets {
    async fn load() -> Self {
        let Ok(directory) = oneclient_common::paths::versions_dir() else {
            return Self::default();
        };
        let Ok(mut entries) = tokio::fs::read_dir(directory).await else {
            return Self::default();
        };
        let mut jars = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry
                .path()
                .join(format!("{}.jar", entry.file_name().to_string_lossy()));
            if let Ok(metadata) = tokio::fs::metadata(&path).await {
                jars.push((metadata.modified().ok(), path));
            }
        }
        jars.sort();
        for (_, path) in jars.into_iter().rev() {
            let assets = Self::from_jar(path).await;
            if assets.0.contains_key("entity/equipment/humanoid/diamond") {
                return assets;
            }
        }
        Self::default()
    }

    async fn from_jar(path: std::path::PathBuf) -> Self {
        const ROOT: &str = "assets/minecraft/textures/";
        let items = item_names();
        let Ok(mut archive) = polyio::ZipEntryCursor::open(path, move |name| {
            name.strip_prefix(ROOT).is_some_and(|name| {
                let Some(name) = name.strip_suffix(".png") else {
                    return false;
                };
                name.strip_prefix("item/")
                    .is_some_and(|item| items.contains(item))
                    || [
                        "entity/equipment/humanoid",
                        "entity/equipment/wings/elytra",
                        "trims/entity/humanoid",
                        "trims/color_palettes/",
                        "palettes/trim",
                    ]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            })
        })
        .await
        else {
            return Self::default();
        };
        let names: Vec<_> = archive.names().cloned().collect();
        let mut assets = Self::default();
        for name in names {
            if archive
                .uncompressed_size(&name)
                .is_some_and(|size| size <= 262144)
                && let Ok(bytes) = archive.read(&name).await
            {
                assets
                    .0
                    .insert(name[ROOT.len()..name.len() - 4].to_owned(), bytes.into());
            }
        }
        assets
    }

    fn icon(&self, name: &str) -> Option<ImageHandle> {
        let key = format!("item/{name}");
        handle(if name.starts_with("leather_") {
            png(&self.dyed(&key)?)
        } else {
            self.0.get(&key)?.clone()
        })
    }

    fn dyed(&self, key: &str) -> Option<RgbaImage> {
        let mut base = self.image(key)?;
        leather(&mut base);
        if let Some(overlay) = self.image(&format!("{key}_overlay")) {
            image::imageops::overlay(&mut base, &overlay, 0, 0);
        }
        Some(base)
    }

    fn image(&self, key: &str) -> Option<RgbaImage> {
        Some(image::load_from_memory(self.0.get(key)?).ok()?.into_rgba8())
    }

    fn armor(&self, slot: usize, piece: &Piece) -> Option<Bytes> {
        let material = piece.material.as_ref()?;
        let layer = if slot == 2 {
            "humanoid_leggings"
        } else {
            "humanoid"
        };
        let key = format!("entity/equipment/{layer}/{material}");
        let mut base = if material == "leather" {
            self.dyed(&key)?
        } else {
            self.image(&key)?
        };
        if let Some(pattern) = &piece.trim
            && let Some(mut trim) = self.image(&format!("trims/entity/{layer}/{pattern}"))
        {
            let shade = if &piece.color == material {
                format!("{material}_darker")
            } else {
                piece.color.clone()
            };
            let original = self
                .image("palettes/trim_base")
                .or_else(|| self.image("trims/color_palettes/trim_palette"))?;
            let target = self
                .image(&format!("palettes/trim/{shade}"))
                .or_else(|| self.image(&format!("trims/color_palettes/{shade}")))?;
            let palette: HashMap<_, _> = original
                .pixels()
                .copied()
                .zip(target.pixels().copied())
                .collect();
            for pixel in trim.pixels_mut() {
                if let Some(color) = palette.get(pixel) {
                    *pixel = *color;
                }
            }
            image::imageops::overlay(&mut base, &trim, 0, 0);
        }
        Some(png(&base))
    }
}

struct Piece {
    material: Option<String>,
    trim: Option<String>,
    color: String,
}
impl Default for Piece {
    fn default() -> Self {
        Self {
            material: None,
            trim: None,
            color: "gold".into(),
        }
    }
}

#[derive(Default)]
struct Equipment {
    pieces: [Piece; 4],
    cape: Option<Option<CapeSource>>,
    elytra: bool,
    bare_elytra: bool,
    wave: bool,
    worn: Option<HashMap<oneclient_polyplus::api::BodySlot, i32>>,
}

impl Equipment {
    fn drawer(
        &self,
        drawer: Drawer,
        mut state: State<Self>,
        data: &WardrobeData,
        assets: Option<&Assets>,
        (mut scroll_to, mut marks): (State<Option<usize>>, State<[Option<f32>; 3]>),
    ) -> (Vec<Element>, f32) {
        let mut sections = Vec::new();
        let mut widest = 0f32;
        let mut fit = |count: usize, tile: f32| {
            let across = ((DRAWER_WIDTH - 24. + GAP) / (tile + GAP)).floor().max(1.) as usize;
            widest = widest.max(count.min(across) as f32 * (tile + GAP) - GAP);
        };
        let mark = |index: usize, text: String| {
            rect()
                .on_sized(move |event: Event<SizedEventData>| {
                    let mut marks = marks;
                    let top = Some(event.data().area.min_y());
                    if marks.peek()[index] != top {
                        marks.write()[index] = top;
                    }
                })
                .child(heading(text))
                .into_element()
        };
        let icon = |name: &str| assets.and_then(|assets| assets.icon(name));
        let none = |selected: bool| {
            tile(
                Icon::new(IconType::X).size(18.).into_element(),
                selected,
                t("oneclient.editor.none"),
            )
        };
        match drawer {
            Drawer::Armor(slot) => {
                let Some(assets) = assets.filter(|assets| !assets.0.is_empty()) else {
                    sections.push(note(t("oneclient.editor.missing")));
                    return (sections, DRAWER_WIDTH - 24.);
                };
                let layer = if slot == 2 {
                    "humanoid_leggings"
                } else {
                    "humanoid"
                };
                let piece = &self.pieces[slot];
                let mut materials =
                    grid().child(none(piece.material.is_none()).on_press(move |_| {
                        state.write().pieces[slot].material = None;
                    }));
                for material in MATERIALS {
                    if material == "turtle_scute" && slot != 0
                        || !assets
                            .0
                            .contains_key(&format!("entity/equipment/{layer}/{material}"))
                    {
                        continue;
                    }
                    let item = material_item(material, slot);
                    materials = materials.child(
                        tile(
                            self::item(icon(&item), IconType::Square),
                            piece.material.as_deref() == Some(material),
                            &capitalized(&item),
                        )
                        .on_press(move |_| {
                            let mut gear = state.write();
                            if gear.pieces[slot].material.is_none() {
                                scroll_to.set(Some(1));
                                marks.write()[1] = None;
                            }
                            gear.pieces[slot].material = Some(material.into());
                            if slot == 1 {
                                gear.elytra = false;
                            }
                        }),
                    );
                }
                fit(materials.children_mut().len(), TILE);
                sections.push(mark(0, t("oneclient.editor.material").into()));
                sections.push(materials.into_element());
                if piece.material.is_none() {
                    return (sections, widest);
                }
                let mut patterns = grid().child(none(piece.trim.is_none()).on_press(move |_| {
                    state.write().pieces[slot].trim = None;
                }));
                for pattern in PATTERNS {
                    if !assets
                        .0
                        .contains_key(&format!("trims/entity/{layer}/{pattern}"))
                    {
                        continue;
                    }
                    patterns = patterns.child(
                        tile(
                            item(
                                icon(&format!("{pattern}_armor_trim_smithing_template")),
                                IconType::Brush01,
                            ),
                            piece.trim.as_deref() == Some(pattern),
                            &capitalized(pattern),
                        )
                        .on_press(move |_| {
                            let mut gear = state.write();
                            if gear.pieces[slot].trim.is_none() {
                                scroll_to.set(Some(2));
                                marks.write()[2] = None;
                            }
                            gear.pieces[slot].trim = Some(pattern.into());
                        }),
                    );
                }
                fit(patterns.children_mut().len(), TILE);
                sections.push(mark(1, t("oneclient.editor.trim").into()));
                sections.push(patterns.into_element());
                if piece.trim.is_none() {
                    return (sections, widest);
                }
                let mut shades = grid();
                for (shade, ingredient) in TRIM_COLORS {
                    shades = shades.child(
                        tile(
                            item(icon(ingredient), IconType::Colors),
                            piece.color == shade,
                            &capitalized(shade),
                        )
                        .on_press(move |_| state.write().pieces[slot].color = shade.into()),
                    );
                }
                fit(shades.children_mut().len(), TILE);
                sections.push(mark(2, t("oneclient.editor.trim_color").into()));
                sections.push(shades.into_element());
            }
            Drawer::Back => {
                let elytra = assets
                    .is_some_and(|assets| assets.0.contains_key("entity/equipment/wings/elytra"));
                let worn = self.cape.clone().unwrap_or_else(|| data.current_cape());
                let mut picks =
                    grid().child(none(worn.is_none() && !self.elytra).on_press(move |_| {
                        let mut gear = state.write();
                        gear.cape = Some(None);
                        gear.elytra = false;
                    }));
                if elytra {
                    picks = picks.child(
                        tile(
                            item(icon("elytra"), IconType::Square),
                            self.elytra,
                            "Elytra",
                        )
                        .on_press(move |_| {
                            let mut gear = state.write();
                            gear.elytra = true;
                            gear.pieces[1].material = None;
                        }),
                    );
                }
                fit(picks.children_mut().len(), TILE);
                sections.push(heading(t("oneclient.editor.back")));
                sections.push(picks.into_element());
                let mut backs = Vec::new();
                for cape in data.look.iter().flat_map(|look| &look.capes) {
                    backs.push((cape.alias.clone(), CapeSource::Mojang(cape.url.clone())));
                }
                for group in data
                    .plus
                    .iter()
                    .flat_map(|plus| &plus.cosmetics)
                    .filter(|group| group.kind == CosmeticType::Cape)
                {
                    if let Some(keys) = data
                        .selected_variant(group)
                        .and_then(|variant| data.bundle_keys(variant))
                    {
                        backs.push((group.name.clone(), CapeSource::Plus(keys)));
                    }
                }
                backs.sort_by_key(|(name, _)| name.to_lowercase());
                let mut capes = grid();
                for (name, cape) in backs {
                    let shown = Some(cape.clone());
                    let selected = !self.elytra && worn == shown;
                    let button = Button::new()
                        .icon()
                        .width(Size::px(CAPE_TILE.0))
                        .height(Size::px(CAPE_TILE.1))
                        .padding(Gaps::new_all(4.))
                        .tooltip(name)
                        .child(LookThumb {
                            editor: None,
                            solo: false,
                            uuid: data.uuid.clone(),
                            skin: None,
                            cape: shown,
                            cosmetics: Vec::new(),
                            emote: None,
                            particle_color: None,
                            yaw: BACK_YAW,
                            zoom: CAPE_ZOOM,
                            interactive: false,
                        })
                        .on_press(move |_| {
                            let mut gear = state.write();
                            gear.cape = Some(Some(cape.clone()));
                            gear.elytra = false;
                        });
                    capes = capes.child(if selected {
                        button.primary()
                    } else {
                        button.secondary()
                    });
                }
                fit(capes.children_mut().len(), CAPE_TILE.0);
                sections.push(capes.into_element());
                if worn.is_some() {
                    widest = widest.max(OPTION_WIDTH);
                    sections.push(option(
                        t("oneclient.editor.wave"),
                        self.wave,
                        !self.elytra,
                        EventHandler::new(move |()| {
                            let mut gear = state.write();
                            gear.wave = !gear.wave;
                        }),
                    ));
                    sections.push(option(
                        t("oneclient.editor.elytra_cape"),
                        !self.bare_elytra,
                        self.elytra,
                        EventHandler::new(move |()| {
                            let mut gear = state.write();
                            gear.bare_elytra = !gear.bare_elytra;
                        }),
                    ));
                }
            }
            Drawer::Cosmetics => {
                let equipped = self.worn.clone().unwrap_or_else(|| data.equipped());
                for (kind, title) in super::page::categories() {
                    if kind == CosmeticType::Cape {
                        continue;
                    }
                    let mut names = vec![t("oneclient.editor.none").to_string()];
                    let mut picks = vec![Vec::new()];
                    let mut covers = vec![Icon::new(IconType::X).size(18.).into_element()];
                    let mut groups: Vec<_> = data
                        .plus
                        .iter()
                        .flat_map(|plus| &plus.cosmetics)
                        .filter(|group| group.kind == kind)
                        .collect();
                    groups.sort_by_key(|group| group.name.to_lowercase());
                    for group in groups {
                        names.push(group.name.clone());
                        picks.push(data.resolved_pick(group));
                        covers.push(if kind == CosmeticType::Pet {
                            pet_thumbnail(data, data.pick_bundles(group), false)
                        } else {
                            CoverThumb {
                                url: data
                                    .selected_variant(group)
                                    .and_then(|variant| data.variant_cover(variant)),
                            }
                            .into_element()
                        });
                    }
                    if picks.len() == 1 {
                        continue;
                    }
                    let current = picks
                        .iter()
                        .position(|pick| {
                            pick.iter().any(|(slot, id)| equipped.get(slot) == Some(id))
                        })
                        .unwrap_or(0);
                    let picks = Rc::new(picks);
                    let mut tiles = grid();
                    for (index, (name, cover)) in names.into_iter().zip(covers).enumerate() {
                        let picks = picks.clone();
                        let initial = data.equipped();
                        let button = Button::new()
                            .icon()
                            .width(Size::px(COSMETIC_TILE))
                            .height(Size::px(COSMETIC_TILE))
                            .padding(Gaps::new_all(4.))
                            .tooltip(name)
                            .child(cover);
                        let button = if index == current {
                            button.primary()
                        } else {
                            button.secondary()
                        };
                        tiles = tiles.child(button.on_press(move |_| {
                            let mut gear = state.write();
                            let worn = gear.worn.get_or_insert_with(|| initial.clone());
                            for (slot, _) in picks.iter().flatten() {
                                worn.remove(slot);
                            }
                            worn.extend(picks[index].iter().copied());
                        }));
                    }
                    fit(tiles.children_mut().len(), COSMETIC_TILE);
                    sections.push(heading(title));
                    sections.push(tiles.into_element());
                }
                if sections.is_empty() {
                    sections.push(note(t("oneclient.editor.no_cosmetics")));
                    widest = DRAWER_WIDTH - 24.;
                }
            }
        }
        (sections, widest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::skin_editor::{FaceHit, Gear, editor_cape};
    use plusrenderer::{Arms, Camera, Scene};

    #[test]
    fn stroke_history_and_png() {
        let mut draft = Draft {
            now: Snapshot {
                pixels: RgbaImage::new(64, 64),
                ..Default::default()
            },
            ..Default::default()
        };
        let target = |column| {
            Some(Pixel {
                column,
                row: 8,
                face: [8, 8, 16, 16],
            })
        };
        let ink = Color::from_rgb(38, 90, 230);
        for stroke in [
            Stroke::Begin(target(8)),
            Stroke::Move(target(15)),
            Stroke::End,
        ] {
            draft.paint(stroke, Tool::Pencil, ink);
        }
        assert_eq!(draft.undo.len(), 1);
        assert_eq!(draft.now.pixels[(11, 8)][3], 255);
        draft.history(false);
        assert_eq!(draft.now.pixels[(11, 8)][3], 0);
        draft.history(true);
        draft.paint(Stroke::Begin(target(11)), Tool::Eraser, ink);
        assert_eq!(draft.now.pixels[(11, 8)][3], 0);
        assert_eq!(draft.now.pixels[(10, 8)][3], 255);
        assert_eq!(
            skin_pixels(&png(&draft.now.pixels)).unwrap(),
            draft.now.pixels
        );
        draft.paint(Stroke::Begin(target(9)), Tool::Pick, ink);
        assert_eq!(
            draft.paint(Stroke::Begin(target(9)), Tool::Pick, ink),
            Some(ink)
        );
        draft.paint(Stroke::Begin(target(9)), Tool::Eraser, ink);
        assert_eq!(draft.now.pixels[(9, 8)][3], 0);
        let paper = RgbaImage::from_pixel(64, 64, Rgba([200, 200, 200, 255]));
        draft.replace(Snapshot {
            pixels: paper.clone(),
            ..Default::default()
        });
        draft.paint(Stroke::Begin(target(9)), Tool::Pencil, ink);
        assert!(draft.edited());
        draft.paint(Stroke::Begin(target(9)), Tool::Eraser, ink);
        assert_eq!(draft.now.pixels, paper, "eraser restores the paper");
        assert!(!draft.edited());
        let undo = draft.undo.len();
        draft.set_slim(true);
        draft.history(false);
        assert!(!draft.now.slim);
        assert_eq!(draft.undo.len(), undo);
    }

    #[test]
    fn projected_faces_and_cape_motion() {
        let camera = Camera::orbit(0., 0., 52., [0., 16., 0.]);
        for arms in [Arms::Slim, Arms::Wide] {
            let mut scene = Scene::default();
            scene.load_player(0, arms);
            editor_cape(&mut scene, 1, [64, 32], true, false);
            scene.pose(0.);
            let buffers = scene.build(&camera, [400., 400.]);
            let positions = buffers.positions.clone();
            let faces = FaceHit::collect(buffers, 0., None, arms == Arms::Slim);
            let base = FaceHit::pick(&faces, 200., 90., false).unwrap();
            let outer = FaceHit::pick(&faces, 200., 90., true).unwrap();
            assert_eq!(base.face, [8, 8, 16, 16]);
            assert_eq!(outer.face, [40, 8, 48, 16]);
            assert!(FaceHit::pick(&faces, 20., 20., true).is_none());
            assert!(scene.is_animating());
            scene.pose(0.4);
            assert_ne!(positions, scene.build(&camera, [400., 400.]).positions);
        }
    }

    #[test]
    fn raised_layer_hits() {
        let mut pixels = skin_pixels(&crate::AppAssets::get_bytes("steve.png").unwrap()).unwrap();
        for column in 40..48 {
            for row in 8..16 {
                pixels[(column, row)] = Rgba([200, 160, 60, 255]);
            }
        }
        let mut scene = Scene::default();
        scene.load_player(0, Arms::Wide);
        let mut textures = vec![None, None];
        let gear = Gear {
            raised: true,
            ..Default::default()
        };
        let raised = gear.load(&mut scene, &mut textures, &png(&pixels), false);
        scene.pose(0.);
        let camera = Camera::orbit(20., 0., 52., [0., 16., 0.]);
        let buffers = scene.build(&camera, [400., 400.]);
        let flat = FaceHit::collect(buffers, 0., None, false);
        let lifted = FaceHit::collect(buffers, 0., raised, false);
        let hit = FaceHit::pick(&lifted, 200., 90., true).unwrap();
        assert_eq!(hit.face, [40, 8, 48, 16]);
        let block = FaceHit::outline(&lifted, hit.column, hit.row).unwrap();
        assert!(block.len() > 4, "outline wraps the raised block");
        assert_ne!(Some(block), FaceHit::outline(&flat, hit.column, hit.row));
    }

    #[tokio::test]
    #[ignore]
    async fn installed_armor() {
        let assets = Assets::from_jar(std::env::var_os("EDITOR_GAME_JAR").unwrap().into()).await;
        let mut piece = Piece {
            material: Some("diamond".into()),
            ..Default::default()
        };
        for name in item_names() {
            assert!(assets.icon(&name).is_some(), "{name}");
        }
        assert!(
            assets
                .0
                .contains_key("entity/equipment/humanoid/turtle_scute")
        );
        let plain = assets.armor(2, &piece).unwrap();
        piece.trim = Some("tide".into());
        let trimmed = assets.armor(2, &piece).unwrap();
        assert_ne!(plain, trimmed);
        let gear = Gear {
            armor: std::array::from_fn(|slot| {
                (slot != 2).then(|| assets.armor(slot, &piece)).flatten()
            }),
            raised: true,
            ..Default::default()
        };
        let mut scene = Scene::default();
        scene.load_player(0, Arms::Wide);
        scene.load_elytra(1, 1, 0.1);
        let skin = png(&RgbaImage::from_pixel(64, 64, Rgba([255; 4])));
        gear.load(&mut scene, &mut vec![None, None], &skin, false);
        scene.pose(0.);
        let camera = Camera::orbit(35., 0., 52., [0., 16., 0.]);
        let buffers = scene.build(&camera, [400., 400.]);
        for texture in 1..=5 {
            assert!(
                buffers.runs.iter().any(|run| run.texture == texture),
                "missing {texture}"
            );
        }
    }
}
