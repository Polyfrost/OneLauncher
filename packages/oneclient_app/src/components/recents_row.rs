use std::time::{Duration, Instant};

use freya::animation::*;
use freya::prelude::*;
use freya::query::QueryStateData;
use freya::router::RouterContext;
use oneclient_core::clusters::Cluster;

use freya::elements::image::{AspectRatio, ImageCover, ImageHandle, image};

use super::cluster_menu::{
    InstanceOverviewButton, InstanceOverviewSurface, use_instance_menu_trigger,
};
use super::dynamic_art::use_art_bytes;
use super::local_image::decode;
use crate::components::{
    ART_PREVIEW_EDGE, ClusterContextMenu, ClusterMenuTarget, DynamicArt, Icon, IconType,
    LocalImage, use_home_stack,
};
use crate::hooks::{use_active_cluster_id, use_clusters};
use crate::motion::use_animations_enabled;
use crate::routes::Route;
use crate::theme;
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all, border_all_color};
use crate::utils::{builtin_oneclient_title, sort_clusters_for_home};

const ROW_HEIGHT_PX: f32 = 208.0;
const CARD_GAP_PX: f32 = 24.0;
const MORE_TILE_WIDTH_PX: f32 = 96.0;
const MIN_CARD_WIDTH_PX: f32 = 280.0;
const MAX_CARD_WIDTH_PX: f32 = 480.0;
const CARD_MS: u64 = 460;
const STAGGER_MS: u64 = 85;
const CARD_RISE_PX: f32 = 48.0;
const INTRO_ITEMS: usize = 6;
const MODPACK_ICON_PX: f32 = 72.0;
const MODPACK_ICON_EDGE: u32 = 192;
const MODPACK_BLUR: f32 = 4.0;
const MODPACK_TINT: Color = Color::from_argb(40, 21, 28, 34);
const MODPACK_TITLE_LEFT: f32 = 10.5;
const MARQUEE_DELAY: Duration = Duration::from_millis(200);
const MARQUEE_HOLD: Duration = Duration::from_millis(700);
const MARQUEE_FRAME: Duration = Duration::from_millis(16);
const MARQUEE_SPEED_PX_PER_SEC: f32 = 60.0;
const MARQUEE_TRACK_PX: f32 = 4096.0;

#[derive(PartialEq)]
pub struct RecentsRow;

impl Component for RecentsRow {
    fn render(&self) -> impl IntoElement {
        let clusters_query = use_clusters();
        let root_size = Platform::get().current_window().root_size;

        // The intro animates every frame. Sort only when the query changes.
        let recent = use_memo(move || {
            let reader = clusters_query.read();
            let state = reader.state();
            // Cluster equality only compares IDs. A refresh can change names or restore art.
            let refreshed = match &*state {
                QueryStateData::Settled {
                    settlement_instant, ..
                } => Some(*settlement_instant),
                _ => None,
            };
            let sorted = sort_clusters_for_home(state.ok().cloned().unwrap_or_default());
            (sorted, refreshed)
        });
        let (sorted, refreshed) = &*recent.read();
        let slots =
            recent_card_slots_for_width(root_size.read().width - theme::HOME_PADDING_PX * 2.);

        // Budget off cluster count not slot count an offset-only change makes the layout
        // engine reuse a card's cached area freezing survivors at pre-resize widths
        let items = intro_items(sorted.len());

        // The instance shown above keeps a card, even when newer ones fill the row
        let active = *use_active_cluster_id().read();
        let mut display = sorted.iter().take(slots).collect::<Vec<_>>();
        if let Some(chosen) = sorted.iter().skip(slots).find(|c| Some(c.id) == active)
            && let Some(last) = display.last_mut()
        {
            *last = chosen;
        }

        let intro = use_animation_with_dependencies(&items, |conf, items| {
            conf.on_creation(OnCreation::Run);
            conf.on_change(OnChange::Rerun);
            AnimNum::new(0., 1.)
                .time(intro_ms(*items).max(1))
                .function(Function::Linear)
        });
        let progress = intro.get().value();

        rect()
            .width(Size::fill())
            .height(Size::px(ROW_HEIGHT_PX))
            .content(Content::Flex)
            .horizontal()
            .spacing(CARD_GAP_PX)
            .children(display.iter().enumerate().map(|(index, cluster)| {
                ClusterCard {
                    cluster: (*cluster).clone(),
                    refreshed: *refreshed,
                    index,
                    items,
                    progress,
                    key: DiffKey::None,
                }
                .key(cluster.id)
                .into_element()
            }))
            .child(OtherVersionsTile {
                index: items.saturating_sub(1),
                items,
                progress,
            })
    }
}

fn intro_items(clusters: usize) -> usize {
    (clusters + 1).min(INTRO_ITEMS)
}

fn intro_ms(items: usize) -> u64 {
    CARD_MS + (items.saturating_sub(1) as u64) * STAGGER_MS
}

fn stagger_eased(progress: f32, index: usize, items: usize) -> f32 {
    let elapsed = progress * intro_ms(items) as f32;
    // Items past the budget share the last slot so every one still lands on a finished 1.0
    let start = index.min(items.saturating_sub(1)) as f32 * STAGGER_MS as f32;
    let local = ((elapsed - start) / CARD_MS as f32).clamp(0., 1.);
    1.0 - (1.0 - local).powi(3)
}

struct ClusterCard {
    cluster: Cluster,
    refreshed: Option<Instant>,
    index: usize,
    items: usize,
    progress: f32,
    key: DiffKey,
}

impl KeyExt for ClusterCard {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl PartialEq for ClusterCard {
    fn eq(&self, other: &Self) -> bool {
        self.cluster.id == other.cluster.id
            && self.cluster.name == other.cluster.name
            && self.cluster.folder_name == other.cluster.folder_name
            && self.cluster.cover_path == other.cluster.cover_path
            && self.cluster.linked_modpack_hash == other.cluster.linked_modpack_hash
            && self.cluster.mc_loader == other.cluster.mc_loader
            && self.cluster.mc_version == other.cluster.mc_version
            && self.cluster.kind == other.cluster.kind
            && self.cluster.user_created == other.cluster.user_created
            && self.cluster.uses_bundles() == other.cluster.uses_bundles()
            && (self.cluster.linked_modpack_hash.is_none() || self.refreshed == other.refreshed)
            && self.index == other.index
            && self.items == other.items
            && self.progress == other.progress
    }
}

impl Component for ClusterCard {
    fn render(&self) -> impl IntoElement {
        let mut active_id = use_active_cluster_id();
        let active = *active_id.read() == Some(self.cluster.id);
        let mut hovering = use_state(|| false);
        let mut opened_by_touch = use_state(|| false);
        let menu = use_state(|| None);

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let focused = focus().is_focused();
        let hovered = *hovering.read();

        let reveal_actions = hovered || focus() == Focus::Keyboard || (active && opened_by_touch());
        let eased = stagger_eased(self.progress, self.index, self.items);
        let rise = (1.0 - eased) * CARD_RISE_PX;

        let branded_title = builtin_oneclient_title(&self.cluster);
        let branded = branded_title.is_some();
        let title = branded_title.unwrap_or_else(|| self.cluster.display_name());

        let cluster_id = self.cluster.id;
        let mut target = ClusterMenuTarget::for_cluster(&self.cluster, true);
        target.title.clone_from(&title);
        let modpack = self.cluster.linked_modpack_hash.is_some();
        let icon_source = use_reactive(&(
            self.cluster.modpack_icon_file(),
            self.cluster.linked_modpack_hash.clone(),
            self.refreshed,
        ));
        let modpack_icon =
            use_memo(move || icon_source.read().0.clone().filter(|icon| icon.is_file()));
        let on_press = move |event: Event<PressEventData>| {
            opened_by_touch.set_if_modified(matches!(event.data(), PressEventData::Touch(_)));
            *active_id.write() = Some(cluster_id);
        };
        let on_hover = move |event: Event<PointerEventData>| {
            if matches!(event.data(), PointerEventData::Mouse(_)) {
                opened_by_touch.set_if_modified(false);
                hovering.set_if_modified(true);
            }
        };

        rect()
            .key(self.cluster.id)
            .width(Size::flex(1.0))
            .max_width(Size::px(MAX_CARD_WIDTH_PX))
            .height(Size::fill())
            .offset_y(rise)
            .opacity(eased)
            .child(
                use_instance_menu_trigger(menu, true, on_press)
                    .width(Size::fill())
                    .height(Size::fill())
                    .position(Position::new_absolute())
                    .corner_radius(rounded(12.))
                    .overflow(Overflow::Clip)
                    .border(
                        if active || focused {
                            border_all_color(2., colors::brand())
                        } else if hovered {
                            border_all_color(1., colors::component_border_hover())
                        } else {
                            border_all(1.)
                        }
                        .alignment(BorderAlignment::Outer),
                    )
                    .a11y_id(a11y_id)
                    .a11y_focusable(true)
                    .a11y_role(AccessibilityRole::Button)
                    .a11y_alt(title.clone())
                    .on_pointer_over(on_hover)
                    .on_pointer_move(on_hover)
                    .on_pointer_leave(move |_| {
                        hovering.set_if_modified(false);
                    })
                    .shadow(
                        Shadow::new()
                            .blur(24.)
                            .spread(12.)
                            .x(0.)
                            .y(0.)
                            .color(Color::from_af32rgb(0.3, 0, 0, 0)),
                    )
                    .child(
                        rect()
                            .width(Size::fill())
                            .height(Size::fill())
                            .child(if modpack {
                                BlurredArt {
                                    art: DynamicArt::for_cluster(&self.cluster)
                                        .max_edge(ART_PREVIEW_EDGE),
                                }
                                .into_element()
                            } else {
                                rect()
                                    .width(Size::fill())
                                    .height(Size::fill())
                                    .position(Position::new_absolute())
                                    // ArtZoom adds two nested rects; -1 keeps the artwork strictly
                                    // below recent_card_title's gradient scrim (Layer::Relative(4)).
                                    .layer(Layer::Relative(-1))
                                    .child(super::art_zoom::ArtZoom {
                                        highlighted: hovered || focus() == Focus::Keyboard,
                                        art: DynamicArt::for_cluster(&self.cluster)
                                            .max_edge(ART_PREVIEW_EDGE)
                                            .into_element(),
                                    })
                                    .into_element()
                            })
                            .maybe_child(modpack_icon.read().clone().map(|icon| {
                                rect()
                                    .width(Size::fill())
                                    .height(Size::fill())
                                    .position(Position::new_absolute())
                                    .center()
                                    .layer(Layer::Relative(5))
                                    .child(modpack_badge(icon))
                                    .into_element()
                            }))
                            .child(recent_card_title(title.clone(), modpack, hovered, branded))
                            .child(
                                rect()
                                    .position(Position::new_absolute().right(8.).top(7.))
                                    .layer(Layer::Relative(7))
                                    .child(InstanceOverviewButton {
                                        cluster_id,
                                        surface: InstanceOverviewSurface::Artwork {
                                            reveal: reveal_actions,
                                        },
                                        name: title.clone(),
                                    }),
                            )
                            .child(
                                rect()
                                    .position(Position::new_absolute().right(8.).bottom(7.))
                                    .layer(Layer::Relative(7))
                                    .child(super::InstancePlay {
                                        cluster_id,
                                        uses_bundles: self.cluster.uses_bundles(),
                                        name: title,
                                        list: false,
                                        reveal: reveal_actions,
                                    }),
                            ),
                    ),
            )
            .child(ClusterContextMenu {
                target,
                position: menu,
                upwards: true,
            })
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

fn recent_card_title(title: String, modpack: bool, hovered: bool, branded: bool) -> Rect {
    rect()
        .width(Size::fill())
        .height(Size::fill())
        .position(Position::new_absolute().left(0.).top(0.))
        .padding(if modpack {
            Gaps::new(12., 48., 12., MODPACK_TITLE_LEFT)
        } else {
            Gaps::new(12., 48., 12., 24.)
        })
        .main_align(Alignment::End)
        .cross_align(Alignment::Start)
        .layer(Layer::Relative(4))
        .background(
            LinearGradient::new()
                .angle(0.0)
                .stop((Color::from_argb(0, 25, 25, 25), 24.519))
                .stop((
                    Color::from_af32rgb(0.75, 17, 17, 21),
                    if colors::is_light() { 85. } else { 65. },
                )),
        )
        .child(if modpack {
            MarqueeTitle {
                text: title,
                hovered,
            }
            .into_element()
        } else {
            title_label(title)
                .width(Size::fill())
                .text_overflow(TextOverflow::Ellipsis)
                .maybe(branded, |label| {
                    label
                        .font_size(text_size(if colors::active_theme().pixel_icons {
                            23.
                        } else {
                            27.
                        }))
                        .max_lines(2)
                        .text_overflow(TextOverflow::Ellipsis)
                })
                .into_element()
        })
}

fn title_label(text: String) -> Label {
    label()
        .text(text)
        .font_size(text_size(32.))
        .font_weight(FontWeight::SEMI_BOLD)
        .max_lines(1)
        .color(colors::on_media())
}

#[derive(PartialEq)]
struct MarqueeTitle {
    text: String,
    hovered: bool,
}

impl Component for MarqueeTitle {
    fn render(&self) -> impl IntoElement {
        let animations = use_animations_enabled();
        let mut box_width = use_state(|| 0f32);
        let mut text_width = use_state(|| 0f32);
        let offset = use_state(|| 0f32);
        let run = use_state(|| 0u64);

        let overflow = (*text_width.read() - *box_width.read()).max(0.);
        let deps = (self.hovered && animations, overflow);
        use_side_effect_with_deps(&deps, move |&(hovered, overflow)| {
            let mut run = run;
            let mut offset = offset;
            let current = *run.peek() + 1;
            run.set(current);

            if !hovered || overflow < 1. {
                offset.set(0.);
                return;
            }

            spawn(async move {
                let alive = move || *run.peek() == current;
                tokio::time::sleep(MARQUEE_DELAY).await;
                if !alive() {
                    return;
                }
                if !slide(offset, 0., -overflow, &alive).await {
                    return;
                }
                tokio::time::sleep(MARQUEE_HOLD).await;
                if !alive() {
                    return;
                }
                slide(offset, -overflow, 0., &alive).await;
            });
        });

        rect()
            .width(Size::fill())
            .overflow(Overflow::Clip)
            .on_sized(move |event: Event<SizedEventData>| {
                let width = event.data().area.width();
                if (width - *box_width.peek()).abs() > 0.5 {
                    box_width.set(width);
                }
            })
            .child(
                rect().width(Size::px(MARQUEE_TRACK_PX)).child(
                    rect()
                        .offset_x(*offset.read())
                        .on_sized(move |event: Event<SizedEventData>| {
                            let width = event.data().area.width();
                            if (width - *text_width.peek()).abs() > 0.5 {
                                text_width.set(width);
                            }
                        })
                        .child(title_label(self.text.clone())),
                ),
            )
    }
}

async fn slide(mut offset: State<f32>, from: f32, to: f32, alive: &impl Fn() -> bool) -> bool {
    let distance = (to - from).abs();
    let total = Duration::from_secs_f32(distance / MARQUEE_SPEED_PX_PER_SEC);
    let started = std::time::Instant::now();

    loop {
        if !alive() {
            return false;
        }
        let progress = (started.elapsed().as_secs_f32() / total.as_secs_f32().max(0.001)).min(1.);
        offset.set(from + (to - from) * progress);
        if progress >= 1. {
            return true;
        }
        tokio::time::sleep(MARQUEE_FRAME).await;
    }
}

#[derive(PartialEq)]
struct BlurredArt {
    art: DynamicArt,
}

impl Component for BlurredArt {
    fn render(&self) -> impl IntoElement {
        let (key, bytes) = use_art_bytes(&self.art);
        let mut cache = use_state(|| None::<(String, ImageHandle)>);

        let cached = cache
            .read()
            .clone()
            .filter(|(cached_key, _)| *cached_key == key)
            .map(|(_, holder)| holder);
        let holder = cached.or_else(|| {
            let holder = decode(&bytes)?;
            cache.set(Some((key.clone(), holder.clone())));
            Some(holder)
        });

        let backdrop = rect()
            .width(Size::fill())
            .height(Size::fill())
            .position(Position::new_absolute())
            .overflow(Overflow::Clip)
            .background(colors::page_elevated());

        let Some(holder) = holder else {
            return backdrop.into_element();
        };

        backdrop
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .position(Position::new_absolute())
                    .overflow(Overflow::Clip)
                    .layer(Layer::Relative(1))
                    .child(
                        image(holder)
                            .width(Size::fill())
                            .height(Size::fill())
                            .aspect_ratio(AspectRatio::Max)
                            .image_cover(ImageCover::Center),
                    ),
            )
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .position(Position::new_absolute())
                    .overflow(Overflow::Clip)
                    .layer(Layer::Relative(3))
                    .backdrop_blur(MODPACK_BLUR)
                    .background(MODPACK_TINT),
            )
            .into_element()
    }
}

fn modpack_badge(icon: std::path::PathBuf) -> Element {
    rect()
        .width(Size::px(MODPACK_ICON_PX))
        .height(Size::px(MODPACK_ICON_PX))
        .min_width(Size::px(MODPACK_ICON_PX))
        .corner_radius(rounded(14.))
        .overflow(Overflow::Clip)
        .child(LocalImage::new(icon, MODPACK_ICON_EDGE, false))
        .into_element()
}

#[derive(PartialEq)]
struct OtherVersionsTile {
    index: usize,
    items: usize,
    progress: f32,
}

impl Component for OtherVersionsTile {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let stack = use_home_stack();

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let focused = focus().is_focused();

        let eased = stagger_eased(self.progress, self.index, self.items);
        let rise = (1.0 - eased) * CARD_RISE_PX;
        let theme = colors::active_theme();
        let hovered = *hovering.read();
        let tile = rect();
        let tile = if theme.liquid_glass {
            crate::theme::glass::navigation_panel(tile, &theme, crate::theme::rounded_px(12.))
        } else if theme.colors.light {
            tile.backdrop_blur(6.)
                .background(colors::component_bg().with_a(if hovered { 208 } else { 166 }))
        } else {
            tile.background(if hovered {
                colors::ghost_overlay_pressed()
            } else {
                colors::ghost_overlay_hover()
            })
            .backdrop_blur(32.)
        };

        tile.width(Size::px(MORE_TILE_WIDTH_PX))
            .height(Size::fill())
            .offset_y(rise)
            .opacity(eased)
            .corner_radius(rounded(12.))
            .border(
                if focused {
                    border_all_color(2., colors::brand())
                } else if theme.liquid_glass && hovered {
                    border_all_color(1., colors::fg_secondary())
                } else {
                    border_all(1.)
                }
                .alignment(BorderAlignment::Outer),
            )
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .a11y_alt(Route::Clusters {}.title())
            .on_pointer_enter(move |_| {
                *hovering.write() = true;
            })
            .on_pointer_leave(move |_| {
                *hovering.write() = false;
            })
            .shadow(
                Shadow::new()
                    .blur(24.)
                    .spread(12.)
                    .x(0.)
                    .y(0.)
                    .color(Color::from_af32rgb(0.3, 0, 0, 0)),
            )
            .on_press(move |_| match stack {
                // Stacked home: slide down to the versions page instead of routing away
                Some(stack) => stack.set_open(true),
                None => {
                    let _ = RouterContext::get().push(Route::Clusters {});
                }
            })
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .center()
                    .child(
                        Icon::new(IconType::DotsGrid)
                            .size(if theme.liquid_glass { 32. } else { 50. })
                            .color(if theme.colors.light {
                                colors::fg_primary()
                            } else {
                                colors::on_art()
                            }),
                    ),
            )
    }
}

/// `n` cards occupy `n` gaps (n-1 between cards one before the tile) so `n * (MIN + GAP) + MORE`
/// must fit
/// Always returns at least 1 the card carries no `min_width` and just renders narrower
fn recent_card_slots_for_width(row_width_px: f32) -> usize {
    if !row_width_px.is_finite() {
        return 1;
    }

    let available = row_width_px - MORE_TILE_WIDTH_PX;
    let slot = MIN_CARD_WIDTH_PX + CARD_GAP_PX;
    (available / slot).floor().max(1.0) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_card_changes_when_bundle_launch_guard_changes() {
        let mut cluster = crate::view::onboarding::test_support::cluster(1);
        cluster.kind = oneclient_db::models::ClusterKind::Modded;
        let card = |cluster| ClusterCard {
            cluster,
            refreshed: None,
            index: 0,
            items: 1,
            progress: 1.,
            key: DiffKey::None,
        };
        let before = card(cluster.clone());
        cluster.takes_bundles = true;
        let after = card(cluster);
        assert!(!before.eq(&after));
    }
}
