//! Remote images behind the shared image cache a tile and the opened view ask for the same url at two different sizes

use super::*;

use oneclient_content::packages::types::GalleryImage;

use crate::components::screenshot_viewer as viewer;
use crate::components::{Icon, IconType, OverlayPopup, Pressable};
use crate::hooks::{loaded_image, query_error, query_is_busy, use_cached_image};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{ImageFallbackExt, border_all_color, flow_grid, grid_columns_for_width};

const MAX_COL_W: f32 = 400.;
const GRID_GAP: f32 = 16.;
const TILE_PREVIEW_H: f32 = 168.;

/// Downscale ceilings for the image cache full-size tiles made the grid slow to fill
const TILE_EDGE: u32 = 640;
const FULL_EDGE: u32 = 2048;

pub(super) fn gallery_panel(images: Vec<GalleryImage>) -> impl IntoElement {
    Gallery { images }
}

#[derive(PartialEq)]
struct Gallery {
    images: Vec<GalleryImage>,
}

impl Component for Gallery {
    fn render(&self) -> impl IntoElement {
        let grid_width = use_state(|| 0f32);
        let mut viewing = use_state(|| None::<usize>);

        let tiles: Vec<Element> = self
            .images
            .iter()
            .enumerate()
            .map(|(idx, image)| {
                let key = image.url.clone();
                GalleryTile {
                    image: image.clone(),
                    idx,
                    on_open: (move |()| viewing.set(Some(idx))).into(),
                    key: DiffKey::None,
                }
                .key(key)
                .into_element()
            })
            .collect();

        let cols = grid_columns_for_width(*grid_width.read(), MAX_COL_W, GRID_GAP);
        let images = self.images.clone();

        rect()
            .width(Size::fill())
            .child(flow_grid(tiles, cols, grid_width, GRID_GAP))
            .maybe_child((*viewing.read()).map(|start| {
                GalleryViewer {
                    images: images.clone(),
                    start,
                    on_close: (move |()| viewing.set(None)).into(),
                }
                .into_element()
            }))
    }
}

#[derive(PartialEq)]
struct GalleryTile {
    image: GalleryImage,
    idx: usize,
    on_open: EventHandler<()>,
    key: DiffKey,
}

impl KeyExt for GalleryTile {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for GalleryTile {
    fn render(&self) -> impl IntoElement {
        let thumbnail_query = use_cached_image(self.image.thumbnail_url.clone(), TILE_EDGE);
        let thumbnail = loaded_image(self.image.thumbnail_url.as_deref(), &thumbnail_query);
        let query = use_cached_image(Some(self.image.url.clone()), TILE_EDGE);
        let loaded = loaded_image(Some(&self.image.url), &query);

        let mut hovered = use_state(|| false);
        let on_open = self.on_open.clone();

        let preview = rect()
            .width(Size::fill())
            .height(Size::px(TILE_PREVIEW_H))
            .center()
            .overflow(Overflow::Clip)
            .background(colors::component_bg())
            .maybe_child(thumbnail.map(|(url, bytes)| {
                ImageViewer::new((url, bytes))
                    .width(Size::fill())
                    .height(Size::fill())
                    .aspect_ratio(AspectRatio::Max)
                    .image_cover(ImageCover::Center)
                    .fallback(broken_image(32., colors::fg_secondary()))
                    .into_element()
            }))
            .maybe_child(loaded.map(|(url, bytes)| {
                ImageViewer::new((url, bytes))
                    .position(Position::new_absolute().top(0.).left(0.))
                    .width(Size::percent(100.))
                    .height(Size::percent(100.))
                    .aspect_ratio(AspectRatio::Max)
                    .image_cover(ImageCover::Center)
                    .loading_placeholder(rect().into_element())
                    .fallback(broken_image(32., colors::fg_secondary()))
                    .into_element()
            }));

        let tile = rect()
            .vertical()
            .width(Size::flex(1.0))
            .max_width(Size::px(MAX_COL_W))
            .corner_radius(rounded(10.))
            .overflow(Overflow::Clip)
            .background(colors::page_elevated())
            .border(
                border_all_color(
                    1.,
                    if *hovered.read() {
                        colors::component_border_hover()
                    } else {
                        colors::component_border()
                    },
                )
                .alignment(BorderAlignment::Inner),
            )
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovered.set(true))
            .on_pointer_leave(move |_| hovered.set(false))
            .on_press(move |_| on_open.call(()))
            .child(preview)
            .maybe(self.image.title.is_some(), |el| {
                el.child(
                    rect()
                        .width(Size::fill())
                        .padding(Gaps::new_all(10.))
                        .child(
                            label()
                                .text(self.image.title.clone().unwrap_or_default())
                                .font_size(text_size(12.))
                                .max_lines(2)
                                .color(colors::fg_secondary()),
                        ),
                )
            })
            .a11y_alt(image_name(&self.image, self.idx));
        Pressable::new(tile).over_content(10.)
    }
}

#[derive(PartialEq)]
struct GalleryViewer {
    images: Vec<GalleryImage>,
    start: usize,
    on_close: EventHandler<()>,
}

impl Component for GalleryViewer {
    fn render(&self) -> impl IntoElement {
        let len = self.images.len();

        let mut index = use_state({
            let start = self.start.min(len.saturating_sub(1));
            move || start
        });

        let idx = (*index.read()).min(len.saturating_sub(1));
        let query = use_cached_image(self.images.get(idx).map(|i| i.url.clone()), FULL_EDGE);

        let shown = crate::components::overlay_popup::use_popup_intro();
        crate::layout::use_lift_toasts(viewer::FOOTER_SPACE_PX, shown);

        if len == 0 {
            return rect().into_element();
        }
        let image = self.images[idx].clone();
        let loaded = loaded_image(Some(&image.url), &query);

        let close = self.on_close.clone();
        let scrim_close = self.on_close.clone();
        let backdrop_close = self.on_close.clone();

        let has_prev = idx > 0;
        let has_next = idx + 1 < len;

        let preview = rect()
            .width(Size::flex(1.0))
            .height(Size::fill())
            .center()
            .overflow(Overflow::Clip)
            .maybe_child(loaded.map(|(url, bytes)| {
                // Left to size itself, so the empty space around the picture still closes
                rect()
                    .a11y_focusable(false)
                    .on_press(|e: Event<PressEventData>| e.stop_propagation())
                    .child(
                        ImageViewer::new((url, bytes))
                            .aspect_ratio(AspectRatio::Min)
                            .fallback(broken_image(48., colors::on_media())),
                    )
                    .into_element()
            }))
            .maybe_child(query_error(&query).map(|_| broken_image(48., colors::on_media())))
            // A full-size fetch separate from the tile's cached copy a failed fetch is not loading
            .maybe_child(query_is_busy(&query).then(|| {
                label()
                    .text(t("oneclient.browser.package.gallery.loading"))
                    .font_size(text_size(13.))
                    .color(colors::on_media())
                    .into_element()
            }));

        // The same viewer as the instance screenshots: arrows beside the picture, name and Close
        // under it
        OverlayPopup::new()
            .enter_shift(0.)
            .on_close(move |_| scrim_close.call(()))
            .child(
                rect()
                    .vertical()
                    .content(Content::Flex)
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .background(Color::from_argb(
                        (viewer::BACKDROP_ALPHA * shown) as u8,
                        0,
                        0,
                        0,
                    ))
                    .opacity(shown)
                    .padding(Gaps::new(
                        viewer::TOP_PX,
                        viewer::SIDE_PX,
                        viewer::FOOTER_GAP_PX,
                        viewer::SIDE_PX,
                    ))
                    .spacing(viewer::FOOTER_GAP_PX)
                    .on_press(move |_| backdrop_close.call(()))
                    .on_global_key_down(move |e: Event<KeyboardEventData>| match &e.key {
                        Key::Named(NamedKey::ArrowLeft) if idx > 0 => index.set(idx - 1),
                        Key::Named(NamedKey::ArrowRight) if idx + 1 < len => index.set(idx + 1),
                        _ => {}
                    })
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .height(Size::flex(1.0))
                            .cross_align(Alignment::Center)
                            .content(Content::Flex)
                            .spacing(viewer::ARROW_GAP_PX)
                            .child(viewer::arrow_button(
                                IconType::ArrowLeft,
                                t("oneclient.common.previous"),
                                has_prev,
                                move |_| {
                                    if idx > 0 {
                                        index.set(idx - 1);
                                    }
                                },
                            ))
                            .child(preview)
                            .child(viewer::arrow_button(
                                IconType::ArrowRight,
                                t("oneclient.common.next"),
                                has_next,
                                move |_| {
                                    if idx + 1 < len {
                                        index.set(idx + 1);
                                    }
                                },
                            )),
                    )
                    .child(footer(&image, idx, len, move |_| close.call(()))),
            )
            .into_element()
    }
}

fn image_name(image: &GalleryImage, idx: usize) -> String {
    image
        .title
        .clone()
        .unwrap_or_else(|| tf("oneclient.browser.package.gallery.image", &[&(idx + 1)]))
}

fn broken_image(size: f32, color: Color) -> Element {
    rect()
        .center()
        .width(Size::fill())
        .height(Size::fill())
        .child(Icon::new(IconType::FileX02).size(size).color(color))
        .into_element()
}

fn footer(
    image: &GalleryImage,
    idx: usize,
    len: usize,
    on_close: impl Into<EventHandler<Event<PressEventData>>>,
) -> impl IntoElement {
    let title = image_name(image, idx);

    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(8.)
        .a11y_focusable(false)
        .on_press(|e: Event<PressEventData>| e.stop_propagation())
        .child(
            rect()
                .vertical()
                .width(Size::flex(1.0))
                .spacing(2.)
                .child(
                    label()
                        .text(title)
                        .width(Size::fill())
                        .font_size(text_size(15.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .color(colors::on_media()),
                )
                .maybe(len > 1, |el| {
                    el.child(
                        label()
                            .text(tf(
                                "oneclient.browser.package.gallery.position",
                                &[&(idx + 1), &len],
                            ))
                            .font_size(text_size(12.))
                            .color(colors::on_media().with_a(190)),
                    )
                }),
        )
        .child(
            viewer::control_surface().child(
                viewer::tool_button(
                    IconType::XClose,
                    t("oneclient.common.close"),
                    viewer::control_ink(),
                )
                .on_press(on_close),
            ),
        )
        .into_element()
}
