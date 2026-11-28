//! One instance on the "Which instances?" screen: its picture, what it is,
//! and once picked, where it goes and whether OneClient's features come
//! with it

use freya::animation::{
    AnimNum, Ease, Function, OnChange, OnCreation, use_animation, use_animation_with_dependencies,
};
use freya::prelude::*;
use oneclient_common::domain::{GameLoader, ProviderId};
use oneclient_core::clusters::features::{FeatureSupport, UnsupportedReason};
use oneclient_core::{ExternalInstance, ExternalLauncher};

use super::Toast;
use super::frame::keyboard_ring;
use super::plan::{ImportKey, ImportPlan, InstancePick, SourceId, features_possible};
use super::poster::{Poster, own_poster, series_poster};
use super::sources::{
    count_text, details_line, is_client_build, launcher_logo, loader_asset, loader_image,
    loader_pill, loader_text, played_ago,
};
use crate::components::{
    ART_PREVIEW_EDGE, DynamicArt, Icon, IconType, Spinner, TooltipPlacement, switch_a11y,
    toggle_controlled, use_tooltip_anchor,
};
use crate::hooks::{
    loaded_image, package_meta_batch, use_cached_image, use_onboarding_selection,
    use_package_meta_batch,
};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, entrance_motion_layer, window_logical_size};
use crate::view::onboarding::onboarding_dense;

pub(crate) const BANNER_H: f32 = 104.;
pub(crate) const BODY_H: f32 = 86.;
pub(crate) const FOOTER_H: f32 = 44.;
pub(crate) const DENSE_H: f32 = 62.;
pub(crate) const DENSE_FOOTER_H: f32 = 36.;
/// Lunar's version cards: its poster down the side, 3:4 as in Lunar
pub(crate) const POSTER_H: f32 = 204.;
const POSTER_W: f32 = 153.;
const AVATAR: f32 = 44.;
/// A modpack's card: its icon and words on its own art, blurred
pub(crate) const SHOWCASE_H: f32 = 100.;
/// Modrinth's library tile: the icon square across the card, text under it.
/// The row is `card width + TILE_EXTRA` tall, which keeps the icon square
pub(crate) const TILE_EXTRA: f32 = 72.;
const TILE_PAD: f32 = 12.;
/// Prism's icon view: the icon, the name under it
pub(crate) const CELL_H: f32 = 156.;
const CELL_ICON: f32 = 64.;
/// Where it goes and the features switch, one above the other, under a
/// tile or a cell
pub(crate) const STACK_FOOTER_H: f32 = 68.;

/// The Minecraft Launcher's installations: a row each
pub(crate) const ROW_H: f32 = 84.;

/// How a source's instances are drawn: the way their own launcher draws
/// them, so they are recognised at a glance
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardLook {
    /// A wide picture over the name: Lunar's modpacks, with their art
    Banner,
    /// Lunar's version poster beside the name
    Poster,
    /// Modrinth App's library tile: a big icon, the name under it
    Tile,
    /// Prism's icon view: a small icon, the name centred under it
    Cell,
    /// Dawn's (and Feather's) profile card: a banner with the profile's
    /// icon in its corner, the name, and the loader under it
    Dawn,
    /// A modpack or custom profile beside a client's versions: its icon on
    /// its own art, blurred, as Home draws modpacks
    Showcase,
    /// The Minecraft Launcher's list: the block, the name and version, and
    /// at the right what is done with it
    Row,
}

impl CardLook {
    pub(crate) fn per_row(self) -> usize {
        match self {
            Self::Banner | Self::Poster | Self::Dawn | Self::Showcase => 3,
            Self::Tile | Self::Cell => 5,
            Self::Row => 1,
        }
    }

    /// How tall a row of these cards is, for cards `card_w` wide, with its
    /// footers `open` (0 to 1) as cards in it are picked
    pub(crate) fn row_height(self, card_w: f32, open: f32) -> f32 {
        match self {
            Self::Banner | Self::Dawn => {
                row_height(false) + (row_height(true) - row_height(false)) * open
            }
            Self::Poster => POSTER_H,
            Self::Row => ROW_H,
            Self::Showcase => SHOWCASE_H + FOOTER_H * open,
            Self::Tile => card_w + TILE_EXTRA + STACK_FOOTER_H * open,
            Self::Cell => CELL_H + STACK_FOOTER_H * open,
        }
    }
}
/// Cards after this many arrive with the grid instead of one by one
const STAGGERED: usize = 12;

/// How tall a row of cards is, so every card in it lines up
pub(crate) fn row_height(any_selected: bool) -> f32 {
    if onboarding_dense() {
        DENSE_H + if any_selected { DENSE_FOOTER_H } else { 0. }
    } else {
        BANNER_H + BODY_H + if any_selected { FOOTER_H } else { 0. }
    }
}

#[derive(PartialEq)]
pub(crate) struct InstanceCard {
    pub(crate) instance: ExternalInstance,
    pub(crate) source: SourceId,
    pub(crate) key: ImportKey,
    pub(crate) pick: InstancePick,
    /// The OneClient version it can be the main one of: `(id, version)`
    pub(crate) target: Option<(i64, String)>,
    /// Who has that version now, when it is someone else
    pub(crate) claimed_by: Option<String>,
    pub(crate) support: Option<FeatureSupport>,
    pub(crate) plan: State<ImportPlan>,
    /// The card whose destination menu is open
    pub(crate) menu: State<Option<ImportKey>>,
    /// A short note under the grid
    pub(crate) toast: State<Option<Toast>>,
    /// Names by import key, for saying who lost a version
    pub(crate) names: Vec<(ImportKey, String)>,
    pub(crate) index: usize,
    /// How the source's own launcher draws it
    pub(crate) look: CardLook,
}

impl Component for InstanceCard {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let reduce_motion = *use_onboarding_selection().reduce_motion.read();
        let instance = &self.instance;
        let unsupported = instance.unsupported_loader.is_some();
        let selected = self.pick.selected && !unsupported;
        let hovered = *hovering.read() && !unsupported;
        let dense = onboarding_dense();

        let (bg, border) = if selected {
            (
                colors::brand().with_a(if hovered { 50 } else { 36 }),
                colors::brand(),
            )
        } else if hovered {
            (
                colors::component_bg_hover(),
                colors::component_border_hover(),
            )
        } else if self.look == CardLook::Cell && !dense {
            (Color::TRANSPARENT, Color::TRANSPARENT)
        } else {
            (colors::component_bg(), colors::component_border())
        };

        // One after another as the screen comes in
        let delay = self.index.min(STAGGERED) as f32 * 20.;
        let total = 220. + delay;
        let entrance = use_animation(move |conf| {
            conf.on_creation(OnCreation::Run);
            AnimNum::new(0., 1.)
                .time(total as u64)
                .function(Function::Linear)
        });
        let t_ms = entrance.get().value() * total;
        let p = ((t_ms - delay) / 220.).clamp(0., 1.);
        let p = if reduce_motion || self.index > STAGGERED {
            1.
        } else {
            1. - (1. - p).powi(3)
        };

        // In with the row as it grows, and out with it as it shrinks, so a
        // card put back fades its footer rather than dropping it
        let footer_in = use_animation_with_dependencies(&selected, |conf, on| {
            conf.on_change(OnChange::Rerun);
            conf.on_creation(OnCreation::Finish);
            let (from, to) = if *on { (0., 1.) } else { (1., 0.) };
            AnimNum::new(from, to)
                .time(160)
                .ease(Ease::Out)
                .function(Function::Cubic)
        });
        let footer_p = match (reduce_motion, selected) {
            (true, true) => 1.,
            (true, false) => 0.,
            _ => footer_in.get().value(),
        };

        let plan = self.plan;
        let source = self.source.clone();
        let key = self.key.clone();
        let mut card = rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .corner_radius(rounded(14.))
            .overflow(Overflow::Clip)
            .background(bg)
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(!unsupported)
            .a11y_role(AccessibilityRole::CheckBox);
        if unsupported {
            card = card.opacity(0.5).cursor(CursorIcon::NotAllowed);
        } else {
            card = card
                .cursor(CursorIcon::Pointer)
                .on_pointer_enter(move |_| hovering.set(true))
                .on_pointer_leave(move |_| hovering.set(false))
                .on_press(move |_| {
                    let mut plan = plan;
                    let on = !selected;
                    plan.write().set_selected(&source, &key, on);
                });
        }

        // Opens and closes with its row, clipped, so while it goes it never
        // sits over the card's text
        let footer_h = if dense { DENSE_FOOTER_H } else { FOOTER_H };
        let footer = (selected || footer_p > 0.01).then(|| {
            rect()
                .width(Size::fill())
                .height(Size::px(footer_h * footer_p))
                .overflow(Overflow::Clip)
                .opacity(footer_p)
                // Leaving: seen, not used
                .interactive(selected)
                .child(self.footer(dense))
                .into_element()
        });

        // Over the art, which would hide a border of the card's own
        let outline = rect()
            .width(Size::fill())
            .height(Size::fill())
            .position(Position::new_absolute())
            .layer(Layer::Relative(18))
            .interactive(false)
            .corner_radius(rounded(14.))
            .border(border_all_color(1.5, border).alignment(BorderAlignment::Inner));
        let card = card.child(outline);

        // Its own height: a card not picked, beside one that is, has neither
        // an empty strip nor a stretched picture
        let mut width = use_state(|| 0f32);
        let own_height = if dense {
            Some(DENSE_H + DENSE_FOOTER_H * footer_p)
        } else {
            match self.look {
                CardLook::Tile if *width.read() > 0. => {
                    Some(*width.read() + TILE_EXTRA + STACK_FOOTER_H * footer_p)
                }
                CardLook::Banner | CardLook::Dawn => Some(BANNER_H + BODY_H + FOOTER_H * footer_p),
                CardLook::Showcase => Some(SHOWCASE_H + FOOTER_H * footer_p),
                _ => None,
            }
        };
        let card = card
            .map(own_height, |card, height| card.height(Size::px(height)))
            .on_sized(move |e: Event<SizedEventData>| {
                width.set_if_modified(e.area.width());
            });

        let content = if dense {
            card.child(self.dense_row(selected))
                .maybe_child(footer)
                .into_element()
        } else if self.look == CardLook::Row {
            card.child(self.row(selected, footer_p)).into_element()
        } else if self.look == CardLook::Poster {
            card.horizontal()
                .child(self.poster_art())
                .child(self.poster_side(selected, footer_p))
                .into_element()
        } else if self.look == CardLook::Showcase {
            card.child(self.showcase(selected))
                .maybe_child(footer)
                .into_element()
        } else if self.look == CardLook::Tile {
            card.child(self.tile(selected))
                .maybe_child(self.stacked_footer(selected, footer_p, true))
                .into_element()
        } else if self.look == CardLook::Cell {
            card.child(self.cell(selected))
                .child(rect().height(Size::flex(1.)))
                .maybe_child(self.stacked_footer(selected, footer_p, true))
                .into_element()
        } else {
            card.child(self.banner(selected))
                .child(self.body())
                .child(rect().height(Size::flex(1.)))
                .maybe_child(footer)
                .into_element()
        };

        rect()
            .width(Size::fill())
            .height(Size::fill())
            .child(entrance_motion_layer(0., (1. - p) * 8., p, content))
    }
}

impl InstanceCard {
    fn banner(&self, selected: bool) -> Element {
        let instance = &self.instance;
        let art = match &instance.hints.banner {
            Some(banner) => version_art(&instance.mc_version)
                .picked_cover(Some(banner.clone()))
                .into_element(),
            None => version_art(&instance.mc_version).into_element(),
        };
        let unsupported = instance.unsupported_loader.is_some();
        // Dawn puts the profile's icon in the banner's corner, so the tick
        // goes to the other one
        let dawn = self.look == CardLook::Dawn;
        let icon = Avatar {
            instance: instance.clone(),
            size: Some(40.),
            round: true,
            backdrop: false,
        };
        // Its own icon, or Dawn's logo as Dawn shows it on every profile
        let icon = dawn.then(|| {
            let picture = if icon.has_picture() {
                icon.into_element()
            } else {
                launcher_logo(instance.launcher, 40.)
            };
            rect()
                .position(Position::new_absolute().left(12.).top(10.))
                .layer(Layer::Relative(2))
                .child(picture)
                .into_element()
        });
        let tick = Position::new_absolute().top(10.);
        let tick = if dawn {
            tick.right(10.)
        } else {
            tick.left(10.)
        };

        rect()
            .width(Size::fill())
            .height(Size::px(BANNER_H))
            .child(art)
            .maybe_child(icon)
            .maybe_child((!unsupported).then(|| {
                rect()
                    .position(tick)
                    .layer(Layer::Relative(2))
                    .padding(Gaps::new_all(4.))
                    .corner_radius(rounded(8.))
                    .background(colors::page().with_a(170))
                    .child(check_box(selected))
                    .into_element()
            }))
            .maybe_child(loader_pill(instance).filter(|_| !dawn).map(|pill| {
                rect()
                    .position(Position::new_absolute().right(10.).top(10.))
                    .layer(Layer::Relative(2))
                    .child(pill)
                    .into_element()
            }))
            .into_element()
    }

    /// Lunar's poster for the version, as Lunar shows it, left whole: the
    /// tick sits beside the name, the loader of a vanilla one at its foot
    fn poster_art(&self) -> Element {
        let instance = &self.instance;
        let art = own_poster(instance)
            .map(|path| Poster { path }.into_element())
            .unwrap_or_else(|| version_art(&instance.mc_version).into_element());
        rect()
            .width(Size::px(POSTER_W))
            .height(Size::fill())
            .child(art)
            .maybe_child(loader_pill(instance).map(|pill| {
                rect()
                    .position(Position::new_absolute().left(8.).bottom(8.))
                    .layer(Layer::Relative(2))
                    .child(pill)
                    .into_element()
            }))
            .into_element()
    }

    /// Beside the poster: the client's logo and the version's name, what it
    /// has, when it was played, and once picked where it goes
    fn poster_side(&self, selected: bool, footer_p: f32) -> Element {
        let instance = &self.instance;
        let client = instance.hints.badge.unwrap_or(instance.launcher);
        let footer = self.stacked_footer(selected, footer_p, false);
        rect()
            .vertical()
            .width(Size::flex(1.))
            .height(Size::fill())
            .content(Content::Flex)
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new(14., 14., 0., 14.))
                    .spacing(5.)
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            .spacing(8.)
                            .child(launcher_logo(client, 20.))
                            .child(
                                label()
                                    .text(instance.name.clone())
                                    .font_size(text_size(16.))
                                    .font_weight(FontWeight::BOLD)
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .width(Size::flex(1.))
                                    .color(colors::fg_primary()),
                            )
                            .maybe_child(
                                instance
                                    .unsupported_loader
                                    .is_none()
                                    .then(|| check_box(selected)),
                            ),
                    )
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .spacing(3.)
                            .padding(Gaps::new(3., 0., 0., 0.))
                            .child(detail_label(poster_details(instance)))
                            .child(detail_label(status_text(instance))),
                    ),
            )
            .child(rect().height(Size::flex(1.)))
            .maybe_child(footer)
            .into_element()
    }

    /// Where it goes over the features switch, for cards too narrow to have
    /// them side by side. `grows`: it opens with its row, clipped, rather
    /// than into room the card keeps for it
    fn stacked_footer(&self, selected: bool, footer_p: f32, grows: bool) -> Option<Element> {
        (selected || footer_p > 0.01).then(|| {
            let mut footer = rect()
                .vertical()
                .width(Size::fill())
                .opacity(footer_p)
                .interactive(selected);
            if grows {
                footer = footer
                    .height(Size::px(STACK_FOOTER_H * footer_p))
                    .overflow(Overflow::Clip);
            }
            footer
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::px(1.))
                        .background(colors::brand().with_a(60)),
                )
                .child(
                    rect()
                        .width(Size::fill())
                        .padding(Gaps::new(5., 8., 0., 6.))
                        .child(self.destination()),
                )
                .child(
                    rect()
                        .width(Size::fill())
                        .padding(Gaps::new(0., 8., 6., 14.))
                        .child(self.features()),
                )
                .into_element()
        })
    }

    /// Modrinth App's library tile: the icon square across the top, the
    /// name, "Fabric 1.21.11", and what it has and when it was played
    fn tile(&self, selected: bool) -> Element {
        let instance = &self.instance;
        let unsupported = instance.unsupported_loader.is_some();
        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::flex(1.))
            .content(Content::Flex)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .padding(Gaps::new(TILE_PAD, TILE_PAD, 0., TILE_PAD))
                    .child(
                        rect()
                            .width(Size::fill())
                            .height(Size::fill())
                            .corner_radius(rounded(12.))
                            .overflow(Overflow::Clip)
                            .border(
                                border_all_color(1., colors::component_border())
                                    .alignment(BorderAlignment::Inner),
                            )
                            .child(Avatar {
                                instance: instance.clone(),
                                size: None,
                                round: false,
                                backdrop: true,
                            })
                            .maybe_child((!unsupported).then(|| {
                                rect()
                                    .position(Position::new_absolute().left(8.).top(8.))
                                    .layer(Layer::Relative(2))
                                    .padding(Gaps::new_all(4.))
                                    .corner_radius(rounded(8.))
                                    .background(colors::page().with_a(170))
                                    .child(check_box(selected))
                                    .into_element()
                            })),
                    ),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new(10., 14., 12., 14.))
                    .spacing(4.)
                    .child(
                        label()
                            .text(instance.name.clone())
                            .font_size(text_size(14.5))
                            .font_weight(FontWeight::BOLD)
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .color(colors::fg_primary()),
                    )
                    .child(loader_line(
                        instance,
                        false,
                        colors::fg_secondary_readable(),
                    ))
                    .child(detail_label(tile_status(instance))),
            )
            .into_element()
    }

    /// Prism's icon view: the instance's icon, its name under it, centred,
    /// and "Fabric 1.21.4" under that
    fn cell(&self, selected: bool) -> Element {
        let instance = &self.instance;
        let unsupported = instance.unsupported_loader.is_some();
        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::px(CELL_H))
            .cross_align(Alignment::Center)
            .padding(Gaps::new(14., 10., 0., 10.))
            .child(Avatar {
                instance: instance.clone(),
                size: Some(CELL_ICON),
                round: false,
                backdrop: false,
            })
            .child(
                label()
                    .text(instance.name.clone())
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(2)
                    .text_overflow(TextOverflow::Ellipsis)
                    .text_align(TextAlign::Center)
                    .width(Size::fill())
                    .margin(Gaps::new(8., 0., 0., 0.))
                    .color(colors::fg_primary()),
            )
            .child(
                rect()
                    .width(Size::fill())
                    .margin(Gaps::new(3., 0., 0., 0.))
                    .main_align(Alignment::Center)
                    .horizontal()
                    .child(loader_line(instance, true, colors::fg_secondary_readable())),
            )
            .maybe_child((!unsupported).then(|| {
                rect()
                    .position(Position::new_absolute().left(8.).top(8.))
                    .layer(Layer::Relative(2))
                    .child(check_box(selected))
                    .into_element()
            }))
            .into_element()
    }

    /// The Minecraft Launcher's installation row. Where it goes and the
    /// features switch stand where the launcher has its buttons
    fn row(&self, selected: bool, controls_p: f32) -> Element {
        let instance = &self.instance;
        let quiet = colors::fg_secondary_readable();
        // The launcher says the version under the name, not in it
        let suffix = format!(" ({})", instance.mc_version);
        let name = instance
            .name
            .strip_suffix(&suffix)
            .unwrap_or(&instance.name);
        let avatar = Avatar {
            instance: instance.clone(),
            size: Some(54.),
            round: false,
            backdrop: false,
        };
        let icon = if avatar.has_picture() {
            avatar.into_element()
        } else {
            launcher_logo(instance.launcher, 54.)
        };
        let version: Element = if instance.loader == GameLoader::Vanilla {
            label()
                .text(instance.mc_version.clone())
                .font_size(text_size(12.5))
                .font_weight(FontWeight::MEDIUM)
                .max_lines(1)
                .color(quiet)
                .into_element()
        } else {
            loader_line(instance, false, quiet)
        };
        let controls = (selected || controls_p > 0.01).then(|| {
            rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(20.)
                .opacity(controls_p)
                .interactive(selected)
                .child(rect().width(Size::px(196.)).child(self.destination()))
                .child(
                    rect()
                        .width(Size::px(196.))
                        .cross_align(Alignment::End)
                        .child(self.features()),
                )
                .into_element()
        });
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(18.)
            .padding(Gaps::new_symmetric(0., 18.))
            .maybe_child(
                instance
                    .unsupported_loader
                    .is_none()
                    .then(|| check_box(selected)),
            )
            .child(icon)
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.))
                    .spacing(3.)
                    .child(
                        label()
                            .text(name.to_string())
                            .font_size(text_size(15.5))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .color(colors::fg_primary()),
                    )
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            .spacing(6.)
                            .child(version)
                            .child(detail_label(format!("· {}", tile_status(instance)))),
                    ),
            )
            .maybe_child(controls)
            .into_element()
    }

    /// The icon, name, loader and when it was played, on the pack's own art
    fn showcase(&self, selected: bool) -> Element {
        let instance = &self.instance;
        let words = colors::on_media();
        rect()
            .width(Size::fill())
            .height(Size::px(SHOWCASE_H))
            .child(PackArt {
                instance: instance.clone(),
                place: PackPlace::Behind,
            })
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .height(Size::fill())
                    .position(Position::new_absolute())
                    .layer(Layer::Relative(16))
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .spacing(14.)
                    .padding(Gaps::new_symmetric(0., 14.))
                    .child(PackArt {
                        instance: instance.clone(),
                        place: PackPlace::Icon,
                    })
                    .child(
                        rect()
                            .vertical()
                            .width(Size::flex(1.))
                            .spacing(3.)
                            .child(
                                label()
                                    .text(instance.name.clone())
                                    .font_size(text_size(15.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .width(Size::fill())
                                    .color(words),
                            )
                            .child(loader_line(instance, false, words.with_a(215)))
                            .child(
                                label()
                                    .text(pack_status(instance))
                                    .font_size(text_size(12.))
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .width(Size::fill())
                                    .color(words.with_a(190)),
                            ),
                    )
                    .maybe_child(
                        instance
                            .unsupported_loader
                            .is_none()
                            .then(|| check_box(selected)),
                    ),
            )
            .into_element()
    }

    fn destination(&self) -> Destination {
        Destination {
            instance: self.instance.clone(),
            source: self.source.clone(),
            key: self.key.clone(),
            main: self.pick.main,
            target: self.target.clone(),
            claimed_by: self.claimed_by.clone(),
            plan: self.plan,
            menu: self.menu,
            toast: self.toast,
            names: self.names.clone(),
        }
    }

    fn features(&self) -> FeaturesControl {
        FeaturesControl {
            instance: self.instance.clone(),
            source: self.source.clone(),
            key: self.key.clone(),
            main: self.pick.main.is_some(),
            on: self.pick.features,
            support: self.support.clone(),
            plan: self.plan,
        }
    }

    fn body(&self) -> Element {
        let instance = &self.instance;
        let avatar = Avatar {
            instance: instance.clone(),
            size: Some(AVATAR),
            round: true,
            backdrop: true,
        };
        let dawn = self.look == CardLook::Dawn;
        let has_avatar = avatar.has_picture() && !dawn;

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::px(BODY_H))
            .padding(Gaps::new(0., 14., 0., 14.))
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .height(Size::px(32.))
                    .content(Content::Flex)
                    .cross_align(Alignment::End)
                    .spacing(10.)
                    .maybe_child(dawn.then(|| {
                        rect()
                            .margin(Gaps::new(0., 0., 4., 0.))
                            .child(launcher_logo(instance.launcher, 18.))
                            .into_element()
                    }))
                    .maybe_child(has_avatar.then(|| {
                        // Half over the picture, ringed in the page colour
                        // The offset sits on a plain wrapper: a clip on the
                        // moved rect itself would cut off the part that moved
                        rect()
                            .width(Size::px(AVATAR))
                            .height(Size::px(AVATAR))
                            .offset_y(-18.)
                            .layer(Layer::Relative(3))
                            .child(
                                rect()
                                    .width(Size::fill())
                                    .height(Size::fill())
                                    .corner_radius(rounded(12.))
                                    .background(colors::page())
                                    .border(
                                        border_all_color(2., colors::page())
                                            .alignment(BorderAlignment::Outer),
                                    )
                                    .overflow(Overflow::Clip)
                                    .child(avatar),
                            )
                            .into_element()
                    }))
                    .child(
                        label()
                            .text(instance.name.clone())
                            .font_size(text_size(if dawn { 15.5 } else { 14.5 }))
                            .font_weight(if dawn {
                                FontWeight::BOLD
                            } else {
                                FontWeight::SEMI_BOLD
                            })
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::flex(1.))
                            .color(colors::fg_primary()),
                    ),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .spacing(3.)
                    .padding(Gaps::new(8., 0., 0., 0.))
                    .child(if dawn {
                        loader_line(instance, false, colors::fg_secondary_readable())
                    } else {
                        meta_line(instance)
                    })
                    .child(detail_label(if dawn {
                        tile_status(instance)
                    } else {
                        status_text(instance)
                    })),
            )
            .into_element()
    }

    fn dense_row(&self, selected: bool) -> Element {
        let instance = &self.instance;
        let unsupported = instance.unsupported_loader.is_some();
        let avatar = Avatar {
            instance: instance.clone(),
            size: Some(36.),
            round: true,
            backdrop: true,
        };
        // Lunar's own versions show a small copy of their poster
        let poster = own_poster(instance)
            .or_else(|| series_poster(instance).filter(|_| !avatar.has_picture()))
            .map(|path| Poster { path }.into_element());
        let (thumb_h, thumb_round) = if poster.is_some() {
            (48., 6.)
        } else {
            (36., 9.)
        };
        let thumb: Element = if let Some(poster) = poster {
            poster
        } else if avatar.has_picture() {
            avatar.into_element()
        } else {
            // Without one, as its launcher stands in for it elsewhere
            avatar.into_element()
        };
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(DENSE_H))
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(0., 12.))
            .maybe_child((!unsupported).then(|| check_box(selected)))
            .child(
                rect()
                    .width(Size::px(36.))
                    .height(Size::px(thumb_h))
                    .corner_radius(rounded(thumb_round))
                    .overflow(Overflow::Clip)
                    .child(thumb),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.))
                    .spacing(2.)
                    .child(
                        label()
                            .text(instance.name.clone())
                            .font_size(text_size(13.5))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .color(colors::fg_primary()),
                    )
                    .child(detail_label(
                        if unsupported || instance.hints.not_installed {
                            status_text(instance)
                        } else {
                            details_line(instance)
                        },
                    )),
            )
            .into_element()
    }

    fn footer(&self, dense: bool) -> Element {
        rect()
            .vertical()
            .width(Size::fill())
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(1.))
                    .background(colors::brand().with_a(60)),
            )
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .height(Size::px(if dense { DENSE_FOOTER_H } else { FOOTER_H } - 1.))
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .spacing(8.)
                    .padding(Gaps::new(0., 10., 0., 6.))
                    .child(rect().width(Size::flex(1.)).child(self.destination()))
                    .child(self.features()),
            )
            .into_element()
    }
}

fn version_art(version: &str) -> DynamicArt {
    match oneclient_common::parse_mc_version(version) {
        Some(parsed) => DynamicArt::for_version(parsed.major, parsed.key(), None),
        None => DynamicArt::fallback(),
    }
    .max_edge(ART_PREVIEW_EDGE)
}

/// The last line of a modpack's card, short enough to never be cut off
fn pack_status(instance: &ExternalInstance) -> String {
    if instance.hints.not_installed && instance.unsupported_loader.is_none() {
        return t("oneclient.onboarding.import.card.not_downloaded").to_string();
    }
    tile_status(instance)
}

/// Where a modpack's picture is drawn on its card
#[derive(Clone, Copy, PartialEq)]
enum PackPlace {
    /// Across the card, blurred and dimmed
    Behind,
    /// Beside the name
    Icon,
}

/// A modpack's own picture. Beside the name: its icon, else its art, else
/// the version's poster. Behind it: the same, its art first
#[derive(PartialEq)]
struct PackArt {
    instance: ExternalInstance,
    place: PackPlace,
}

impl Component for PackArt {
    fn render(&self) -> impl IntoElement {
        let instance = &self.instance;
        let art = use_hook({
            let path = instance.hints.banner.clone();
            move || {
                let path = path?;
                let bytes = std::fs::read(&path).ok()?;
                Some((path.display().to_string(), bytes::Bytes::from(bytes)))
            }
        });
        let art = art.map(|(key, bytes)| {
            ImageViewer::new((key, bytes))
                .width(Size::fill())
                .height(Size::fill())
                .aspect_ratio(AspectRatio::Max)
                .image_cover(ImageCover::Center)
                .into_element()
        });
        let avatar = Avatar {
            instance: instance.clone(),
            size: None,
            round: false,
            backdrop: true,
        };
        let icon = avatar.has_picture().then(|| avatar.into_element());
        let poster = || {
            series_poster(instance)
                .map(|path| Poster { path }.into_element())
                .unwrap_or_else(|| version_art(&instance.mc_version).into_element())
        };
        match self.place {
            PackPlace::Icon => rect()
                .width(Size::px(64.))
                .height(Size::px(64.))
                .corner_radius(rounded(14.))
                .overflow(Overflow::Clip)
                .child(icon.or(art).unwrap_or_else(poster)),
            PackPlace::Behind => rect()
                .width(Size::fill())
                .height(Size::fill())
                .position(Position::new_absolute())
                .overflow(Overflow::Clip)
                .background(colors::page_elevated())
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::fill())
                        .position(Position::new_absolute())
                        .overflow(Overflow::Clip)
                        .layer(Layer::Relative(1))
                        // An icon still to be fetched is no backdrop
                        .child(
                            art.or(icon.filter(|_| instance.icon.is_some()))
                                .unwrap_or_else(poster),
                        ),
                )
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::fill())
                        .position(Position::new_absolute())
                        .overflow(Overflow::Clip)
                        // Above the picture however deep it is nested
                        .layer(Layer::Relative(12))
                        .backdrop_blur(26.)
                        .background(Color::from_af32rgb(0.62, 11, 16, 19)),
                ),
        }
    }
}

/// "Fabric 1.21.11" with the loader's mark, as Modrinth and Prism say it
fn loader_line(instance: &ExternalInstance, small: bool, color: Color) -> Element {
    // Dawn names the loader its profiles run; elsewhere a client's own
    // build is named after the client and has no loader mark
    let (text, asset) = match instance.hints.shown_loader {
        Some(GameLoader::Vanilla) => (
            t("oneclient.onboarding.import.vanilla").to_string(),
            loader_asset(GameLoader::Vanilla),
        ),
        Some(loader) => (loader.to_string(), loader_asset(loader)),
        None if is_client_build(instance) => (loader_text(instance), None),
        None => (loader_text(instance), loader_asset(instance.loader)),
    };
    let mark = asset.and_then(loader_image);
    let text = format!("{text} {}", instance.mc_version);
    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(5.)
        .maybe_child(mark)
        .child(
            label()
                .text(text)
                .font_size(text_size(if small { 11.5 } else { 12.5 }))
                .font_weight(FontWeight::MEDIUM)
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .color(color),
        )
        .into_element()
}

/// `32 mods · played 70d ago`
fn tile_status(instance: &ExternalInstance) -> String {
    let status = status_text(instance);
    if instance.unsupported_loader.is_some() || instance.hints.mods == 0 {
        return status;
    }
    let mods = count_text(
        instance.hints.mods,
        "oneclient.onboarding.import.mods.one",
        "oneclient.onboarding.import.mods.other",
    );
    format!("{mods} · {status}")
}

/// `26.2 · 14 mods · 32 worlds`: the client is in the logo and name beside
fn poster_details(instance: &ExternalInstance) -> String {
    let hints = &instance.hints;
    let mut parts = vec![instance.mc_version.clone()];
    if hints.mods > 0 {
        parts.push(count_text(
            hints.mods,
            "oneclient.onboarding.import.mods.one",
            "oneclient.onboarding.import.mods.other",
        ));
    }
    if hints.worlds > 0 {
        parts.push(count_text(
            hints.worlds,
            "oneclient.onboarding.import.worlds.one",
            "oneclient.onboarding.import.worlds.other",
        ));
    }
    parts.join(" · ")
}

/// What it is: version, loader or client, mods and worlds; a Lunar-run
/// Badlion or vanilla profile leads with that client's logo
fn meta_line(instance: &ExternalInstance) -> Element {
    let badge = instance
        .hints
        .badge
        .filter(|b| *b != instance.launcher && *b != ExternalLauncher::MinecraftLauncher);
    rect()
        .horizontal()
        .width(Size::fill())
        .cross_align(Alignment::Center)
        .content(Content::Flex)
        .spacing(5.)
        .maybe_child(badge.map(|b| launcher_logo(b, 14.)))
        .child(detail_label(details_line(instance)))
        .into_element()
}

/// The last line: when it was played, or why it can't come
pub(crate) fn status_text(instance: &ExternalInstance) -> String {
    match &instance.unsupported_loader {
        Some(loader) => tf("oneclient.onboarding.import.unsupported", &[&loader]),
        None if instance.hints.not_installed => {
            t("oneclient.onboarding.import.card.not_installed").to_string()
        }
        None => played_ago(instance.hints.last_played)
            .unwrap_or_else(|| t("oneclient.onboarding.import.card.never_played").to_string()),
    }
}

pub(crate) fn detail_label(text: String) -> Element {
    label()
        .text(text)
        .font_size(text_size(12.))
        .max_lines(1)
        .text_overflow(TextOverflow::Ellipsis)
        .width(Size::flex(1.))
        .color(colors::fg_secondary_readable())
        .into_element()
}

pub(crate) fn check_box(checked: bool) -> Element {
    // An empty box is the only sign it can be ticked: a firm outline
    let (bg, border) = if checked {
        (colors::brand(), colors::brand())
    } else {
        (colors::component_bg(), colors::control_outline())
    };
    rect()
        .center()
        .width(Size::px(18.))
        .height(Size::px(18.))
        .corner_radius(rounded(5.))
        .background(bg)
        .border(border_all_color(1.5, border))
        .maybe_child(checked.then(|| {
            Icon::new(IconType::Check)
                .size(12.)
                .color(colors::on_brand())
                .into_element()
        }))
        .into_element()
}

/// A three-way check: everything, some, nothing
pub(crate) fn tri_check(all: bool, some: bool) -> Element {
    if all || !some {
        return check_box(all);
    }
    rect()
        .center()
        .width(Size::px(18.))
        .height(Size::px(18.))
        .corner_radius(rounded(5.))
        .background(colors::brand())
        .border(border_all_color(1.5, colors::brand()))
        .child(
            rect()
                .width(Size::px(8.))
                .height(Size::px(2.))
                .corner_radius(rounded(1.))
                .background(colors::on_brand()),
        )
        .into_element()
}

/// The instance's own picture: its icon from the other launcher, one of the
/// launcher's built-in icons, or its modpack's icon online
#[derive(PartialEq)]
struct Avatar {
    instance: ExternalInstance,
    /// `None` fills its box
    size: Option<f32>,
    /// Rounded and on a backing, as an avatar; else drawn as it is
    round: bool,
    /// Without a picture, a cube on a dark tile as Modrinth shows it, rather
    /// than nothing
    backdrop: bool,
}

impl Avatar {
    fn remote_project(&self) -> Option<String> {
        if self.instance.icon.is_some() {
            return None;
        }
        self.instance
            .linked_pack
            .as_ref()
            .filter(|pack| pack.provider == ProviderId::Modrinth)
            .map(|pack| pack.project_id.clone())
    }

    fn has_picture(&self) -> bool {
        self.instance.icon.is_some()
            || self.instance.hints.drawn_icon.is_some()
            || self.remote_project().is_some()
    }
}

impl Component for Avatar {
    fn render(&self) -> impl IntoElement {
        let project = self.remote_project();
        let meta =
            use_package_meta_batch(ProviderId::Modrinth, project.clone().into_iter().collect());
        let url = project.as_ref().and_then(|id| {
            package_meta_batch(&meta)
                .get(id)
                .and_then(|meta| meta.icon_url.clone())
        });
        let icon_query = use_cached_image(url.clone(), 256);
        let local = use_hook({
            let icon = self.instance.icon.clone();
            let icon = icon.or_else(|| self.instance.hints.drawn_icon.clone());
            move || {
                icon.and_then(|path| {
                    let bytes = std::fs::read(&path).ok()?;
                    let small = image_edge(&bytes).is_some_and(|edge| edge <= 64);
                    Some((path.display().to_string(), bytes::Bytes::from(bytes), small))
                })
            }
        });

        let picture: Element = match (&local, loaded_image(url.as_deref(), &icon_query)) {
            // Prism's newer icons
            (Some((key, bytes, _)), _) if key.ends_with(".svg") => {
                SvgViewer::new((key.clone(), bytes.clone()))
                    .width(Size::fill())
                    .height(Size::fill())
                    .into_element()
            }
            (Some((key, bytes, small)), _) => ImageViewer::new((key.clone(), bytes.clone()))
                .width(Size::fill())
                .height(Size::fill())
                .aspect_ratio(AspectRatio::Max)
                .image_cover(ImageCover::Center)
                // Prism's pixel icons stay crisp
                .sampling_mode(if *small {
                    SamplingMode::Nearest
                } else {
                    SamplingMode::default()
                })
                .into_element(),
            (None, Some((key, bytes))) => ImageViewer::new((key, bytes))
                .width(Size::fill())
                .height(Size::fill())
                .aspect_ratio(AspectRatio::Max)
                .image_cover(ImageCover::Center)
                .into_element(),
            (None, None) if self.backdrop => rect()
                .center()
                .width(Size::fill())
                .height(Size::fill())
                .background(Color::from_rgb(0x26, 0x33, 0x38))
                .child(
                    if self.instance.launcher == ExternalLauncher::ModrinthApp
                        || self.remote_project().is_some()
                    {
                        Icon::new(IconType::Cube01)
                            .size(self.size.map_or(56., |s| s * 0.5))
                            .color(Color::from_rgb(0x8d, 0x9a, 0x9f))
                            .into_element()
                    } else {
                        let logo = self.instance.hints.badge;
                        launcher_logo(
                            logo.unwrap_or(self.instance.launcher),
                            self.size.map_or(84., |s| s * 0.7),
                        )
                    },
                )
                .into_element(),
            // Nothing behind it: the launcher's logo, as it is
            (None, None) => {
                let logo = self.instance.hints.badge;
                launcher_logo(
                    logo.unwrap_or(self.instance.launcher),
                    self.size.unwrap_or(44.),
                )
            }
        };
        let mut frame = match self.size {
            Some(size) => rect().width(Size::px(size)).height(Size::px(size)),
            None => rect().width(Size::fill()).height(Size::fill()),
        };
        if self.round {
            let size = self.size.unwrap_or(44.);
            frame = frame
                .corner_radius(rounded(size * 0.27))
                .overflow(Overflow::Clip)
                .background(colors::page_elevated());
        }
        frame.child(picture)
    }
}

/// The width of a PNG, read from its header
fn image_edge(bytes: &[u8]) -> Option<u32> {
    let header = bytes.get(16..20)?;
    bytes
        .starts_with(b"\x89PNG")
        .then(|| u32::from_be_bytes([header[0], header[1], header[2], header[3]]))
}

/// "New instance ▾" or "Into OneClient 1.8.9 ▾", and its menu. Every
/// picked card has one, so the choice is never a dead label
#[derive(PartialEq)]
struct Destination {
    instance: ExternalInstance,
    source: SourceId,
    key: ImportKey,
    main: Option<i64>,
    target: Option<(i64, String)>,
    claimed_by: Option<String>,
    plan: State<ImportPlan>,
    menu: State<Option<ImportKey>>,
    toast: State<Option<Toast>>,
    names: Vec<(ImportKey, String)>,
}

/// What sits under the grid and must stay clear of the menu: the tally
/// and Back/Next
fn bottom_reserve() -> f32 {
    if onboarding_dense() { 104. } else { 128. }
}

impl Component for Destination {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let mut trigger_area = use_state(|| None::<Area>);
        let mut list_area = use_state(|| None::<Area>);
        let trigger_id = use_a11y();
        let trigger_focus = use_focus(trigger_id);
        let option_ids = [use_a11y(), use_a11y()];
        // Opened from the keyboard: focus goes into the menu
        let mut by_keyboard = use_state(|| false);
        let mut menu = self.menu;
        let open = menu.read().as_deref() == Some(self.key.as_str());
        if !open && list_area.peek().is_some() {
            list_area.set(None);
        }
        let current = match (&self.target, self.main) {
            (Some((_, version)), Some(_)) => {
                tf("oneclient.onboarding.import.card.into", &[version])
            }
            _ => t("oneclient.onboarding.import.card.new_instance").to_string(),
        };
        let key = self.key.clone();
        let sized_key = self.key.clone();
        let mut close_key = self.menu;
        let (_, _, main_possible) = self.main_option();

        // Below the card when it fits above the tally and Back/Next, else
        // above it; never past the window's sides
        let (offset_x, offset_y) = match (*trigger_area.read(), *list_area.read()) {
            (Some(trigger), Some(list)) => {
                let window = window_logical_size();
                let below = window.height - bottom_reserve() - trigger.max_y();
                let above = trigger.min_y() - 8.;
                let up =
                    list.height() + 4. > below && (list.height() + 4. <= above || above > below);
                let y = if up {
                    -(trigger.height() + list.height() + 8.)
                } else {
                    0.
                };
                let x = (window.width - 12. - (trigger.min_x() + list.width())).min(0.);
                (x, y)
            }
            _ => (0., 0.),
        };

        let trigger = rect()
            .horizontal()
            .height(Size::px(28.))
            .max_width(Size::fill())
            .cross_align(Alignment::Center)
            .spacing(4.)
            .padding(Gaps::new_symmetric(0., 8.))
            .corner_radius(rounded(7.))
            .background(if *hovering.read() || open {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(trigger_focus()))
            .a11y_id(trigger_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_sized(move |e: Event<SizedEventData>| {
                // The card scrolled while its menu was open: the menu
                // closes rather than float away from it
                let moved = trigger_area
                    .peek()
                    .is_some_and(|was: Area| (was.min_y() - e.area.min_y()).abs() > 0.5);
                trigger_area.set_if_modified(Some(e.area));
                if moved && menu.peek().as_deref() == Some(sized_key.as_str()) {
                    menu.set(None);
                }
            })
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |e: Event<PressEventData>| {
                e.stop_propagation();
                let now = menu.peek().as_deref() == Some(key.as_str());
                by_keyboard.set(matches!(&*e, PressEventData::Keyboard(_)));
                menu.set(if now { None } else { Some(key.clone()) });
            })
            .child(
                label()
                    .text(current)
                    .font_size(text_size(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .color(colors::fg_primary()),
            )
            .child(
                Icon::new(IconType::ChevronDown)
                    .size(14.)
                    .color(colors::fg_secondary_readable()),
            );

        rect()
            .width(Size::fill())
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if !open {
                    return;
                }
                match &e.key {
                    Key::Named(NamedKey::Escape) => {
                        close_key.set(None);
                        trigger_id.request_focus();
                    }
                    // Up and down move between the two choices; one that
                    // can't be picked is skipped
                    Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp) => {
                        let at = option_ids.iter().position(|id| id.is_focused());
                        let next = match at {
                            Some(0) if main_possible => 1,
                            Some(_) => 0,
                            None => 0,
                        };
                        option_ids[next].request_focus();
                    }
                    _ => {}
                }
            })
            .child(trigger)
            .maybe_child(open.then(|| {
                self.menu_list(
                    offset_x,
                    offset_y,
                    list_area,
                    trigger_id,
                    option_ids,
                    *by_keyboard.read(),
                )
            }))
    }
}

impl Destination {
    /// The second option's words: what using it as a main version does, or
    /// why it can't be one
    fn main_option(&self) -> (String, String, bool) {
        let Some((_, version)) = self.target.clone() else {
            let reason = if self.instance.hints.not_installed {
                t("oneclient.onboarding.import.card.main_not_installed").to_string()
            } else {
                tf(
                    "oneclient.onboarding.import.card.main_none",
                    &[&self.instance.mc_version],
                )
            };
            return (
                t("oneclient.onboarding.import.card.use_as_any").to_string(),
                reason,
                false,
            );
        };
        let mut notes: Vec<String> = Vec::new();
        match &self.claimed_by {
            Some(other) => {
                notes.push(tf(
                    "oneclient.onboarding.import.card.main_note",
                    &[&version],
                ));
                notes.push(tf("oneclient.onboarding.import.card.main_taken", &[other]));
            }
            None => notes.push(tf(
                "oneclient.onboarding.import.card.main_note",
                &[&version],
            )),
        }
        let mods = self.instance.hints.mods;
        if mods > 0 {
            notes.push(tf("oneclient.onboarding.import.card.main_mods", &[&mods]));
        }
        if self.instance.mc_version != version {
            notes.push(tf(
                "oneclient.onboarding.import.card.main_newer",
                &[&version],
            ));
        }
        (
            tf("oneclient.onboarding.import.card.use_as", &[&version]),
            notes.join(" "),
            true,
        )
    }

    fn menu_list(
        &self,
        offset_x: f32,
        offset_y: f32,
        mut list_area: State<Option<Area>>,
        trigger_id: AccessibilityId,
        option_ids: [AccessibilityId; 2],
        by_keyboard: bool,
    ) -> Element {
        let target = self.target.as_ref().map(|(id, _)| *id);
        let (main_label, main_note, main_possible) = self.main_option();
        let is_main = self.main.is_some() && self.main == target;

        let choose = |main: Option<i64>| {
            let mut plan = self.plan;
            let mut menu = self.menu;
            let mut toast = self.toast;
            let source = self.source.clone();
            let key = self.key.clone();
            let names = self.names.clone();
            move |e: Event<PressEventData>| {
                e.stop_propagation();
                let before = plan.peek().clone();
                let displaced = plan.write().set_main(&source, &key, main);
                if let Some(other) = displaced
                    && let Some((_, name)) = names.iter().find(|(k, _)| *k == other)
                {
                    toast.set(Some(Toast {
                        text: tf("oneclient.onboarding.import.card.now_separate", &[name]),
                        undo: before,
                    }));
                }
                menu.set(None);
                trigger_id.request_focus();
            }
        };
        let mut close = self.menu;

        rect()
            .width(Size::px(0.))
            .height(Size::px(0.))
            .child(
                rect()
                    .layer(Layer::Overlay)
                    .position(Position::new_global().top(0.).left(0.))
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .on_press(move |e: Event<PressEventData>| {
                        e.stop_propagation();
                        close.set(None);
                    }),
            )
            .child(
                // The offset goes on a plain layer around the panel, as the
                // shared dropdown does, so the panel moves as one piece
                rect()
                    .layer(Layer::Overlay)
                    .width(Size::px(310.))
                    .margin(Gaps::new(4., 0., 0., 0.))
                    .offset_x(offset_x)
                    .offset_y(offset_y)
                    .content(Content::Fit)
                    .on_sized(move |e: Event<SizedEventData>| {
                        list_area.set_if_modified(Some(e.area));
                    })
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .padding(Gaps::new_all(4.))
                            .corner_radius(rounded(10.))
                            .border(border_all_color(1., colors::component_border_hover()))
                            .background(colors::page_elevated())
                            .shadow(Shadow::from((
                                0.,
                                6.,
                                18.,
                                0.,
                                Color::from_argb(70, 0, 0, 0),
                            )))
                            .spacing(2.)
                            .child(MenuOption {
                                text: t("oneclient.onboarding.import.card.new_instance")
                                    .to_string(),
                                note: Some(
                                    if self.instance.hints.mods > 0 {
                                        t("oneclient.onboarding.import.card.new_note")
                                    } else {
                                        t("oneclient.onboarding.import.card.new_note_plain")
                                    }
                                    .to_string(),
                                ),
                                on: self.main.is_none(),
                                disabled: false,
                                a11y_id: option_ids[0],
                                auto_focus: by_keyboard && !is_main,
                                on_press: EventHandler::new(choose(None)),
                            })
                            .child(MenuOption {
                                text: main_label,
                                note: Some(main_note),
                                on: is_main,
                                disabled: !main_possible,
                                a11y_id: option_ids[1],
                                auto_focus: by_keyboard && is_main,
                                on_press: EventHandler::new(choose(target)),
                            }),
                    ),
            )
            .into_element()
    }
}

#[derive(PartialEq)]
struct MenuOption {
    text: String,
    note: Option<String>,
    on: bool,
    /// Shown with its reason, not pickable
    disabled: bool,
    a11y_id: AccessibilityId,
    /// Takes focus as the menu opens (from the keyboard)
    auto_focus: bool,
    on_press: EventHandler<Event<PressEventData>>,
}

impl Component for MenuOption {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let focus = use_focus(self.a11y_id);
        let on_press = self.on_press.clone();
        let disabled = self.disabled;
        let lit = (*hovering.read() || focus().is_focused()) && !disabled;
        let mut option = rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .spacing(8.)
            .padding(Gaps::new(8., 10., 8., 10.))
            .corner_radius(rounded(7.))
            .background(if lit {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(focus()).filter(|_| !disabled))
            .a11y_id(self.a11y_id)
            .a11y_focusable(!disabled)
            .a11y_auto_focus(self.auto_focus && !disabled)
            .a11y_role(AccessibilityRole::MenuItem);
        option = if disabled {
            option
                .cursor(CursorIcon::NotAllowed)
                .on_press(|e: Event<PressEventData>| e.stop_propagation())
        } else {
            option
                .cursor(CursorIcon::Pointer)
                .on_pointer_enter(move |_| hovering.set(true))
                .on_pointer_leave(move |_| hovering.set(false))
                .on_press(move |e| on_press.call(e))
        };
        option
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.))
                    .spacing(3.)
                    .child(
                        label()
                            .text(self.text.clone())
                            .font_size(text_size(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(if disabled {
                                colors::fg_primary_disabled()
                            } else {
                                colors::fg_primary()
                            }),
                    )
                    .maybe_child(self.note.clone().map(|note| {
                        label()
                            .text(note)
                            .font_size(text_size(11.5))
                            .width(Size::fill())
                            .color(colors::fg_secondary_readable())
                            .into_element()
                    })),
            )
            .child(rect().width(Size::px(16.)).child(if self.on {
                Icon::new(IconType::Check)
                    .size(15.)
                    .color(colors::brand_text())
                    .into_element()
            } else {
                rect().into_element()
            }))
    }
}

/// What the card's features control is showing
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FeaturesState {
    /// Into one of OneClient's own versions: always on
    Included,
    /// The check has not answered yet: the switch waits, keeping the
    /// player's choice as it was
    Checking,
    /// Can't have them, with why
    Unavailable,
    /// A switch the player can use; `confirmed` when the version is known
    /// to have them, rather than the check having failed to tell
    Switch { confirmed: bool },
}

/// The control's state for a card going to `main` (a OneClient version)
/// with `support` (`None` until the check answers)
pub(crate) fn features_state(main: bool, support: Option<&FeatureSupport>) -> FeaturesState {
    if main {
        return FeaturesState::Included;
    }
    match support {
        None => FeaturesState::Checking,
        Some(s) if !features_possible(Some(s)) => FeaturesState::Unavailable,
        Some(FeatureSupport::Unknown) => FeaturesState::Switch { confirmed: false },
        Some(_) => FeaturesState::Switch { confirmed: true },
    }
}

/// The whole explanation behind the card's info button: what the features
/// are, and first what turning them on changes, so a cut-off tooltip
/// never hides that part
pub(crate) fn features_explanation(
    instance: &ExternalInstance,
    state: &FeaturesState,
    support: Option<&FeatureSupport>,
) -> String {
    match state {
        FeaturesState::Included => {
            t("oneclient.onboarding.import.card.features.included_tip").to_string()
        }
        FeaturesState::Unavailable => unsupported_text(instance, support),
        FeaturesState::Checking => format!(
            "{} {}",
            t("oneclient.onboarding.import.card.features.checking"),
            t("oneclient.onboarding.import.card.features.tip")
        ),
        FeaturesState::Switch { confirmed: false } => format!(
            "{} {}",
            t("oneclient.onboarding.import.card.features.unconfirmed"),
            t("oneclient.onboarding.import.card.features.tip")
        ),
        FeaturesState::Switch { confirmed: true } => match support {
            Some(FeatureSupport::SupportedWithLoaderSwitch(loader)) => format!(
                "{} {}",
                tf(
                    "oneclient.cluster.settings.features.loader_switch",
                    &[&match loader {
                        GameLoader::Vanilla => t("oneclient.onboarding.import.vanilla").to_string(),
                        loader => loader.to_string(),
                    }],
                ),
                t("oneclient.onboarding.import.card.features.tip")
            ),
            _ => t("oneclient.onboarding.import.card.features.tip").to_string(),
        },
    }
}

/// OneClient's features for this instance: a switch; for OneClient's own
/// versions, that they are included; otherwise why it can't have them, said
/// on the card rather than only on hover. The info button beside it opens
/// the whole explanation from the keyboard too
#[derive(PartialEq)]
struct FeaturesControl {
    instance: ExternalInstance,
    source: SourceId,
    key: ImportKey,
    main: bool,
    on: bool,
    support: Option<FeatureSupport>,
    plan: State<ImportPlan>,
}

impl Component for FeaturesControl {
    fn render(&self) -> impl IntoElement {
        let state = features_state(self.main, self.support.as_ref());
        let tip = features_explanation(&self.instance, &state, self.support.as_ref());
        // Right-aligned to the switch at the card's right edge, so it never
        // reaches past the column
        let tooltip = use_tooltip_anchor(Some(tip.clone().into()), TooltipPlacement::BottomEnd);
        // The loader change is worth a look: the button says so in the accent
        let notable = matches!(
            self.support,
            Some(FeatureSupport::SupportedWithLoaderSwitch(_))
        ) && state == (FeaturesState::Switch { confirmed: true });
        let info = InfoTip {
            text: tip.clone(),
            notable,
        };

        let area = tooltip
            .attach(rect())
            .horizontal()
            .height(Size::px(28.))
            .cross_align(Alignment::Center)
            .spacing(6.)
            .on_press(|e: Event<PressEventData>| e.stop_propagation());
        let name = t("oneclient.cluster.settings.features.title").to_string();

        let mark = || {
            Icon::new(IconType::IconLogo)
                .size(13.)
                .color(colors::brand_text())
                .into_element()
        };
        let words = |text: String, strong: bool| {
            label()
                .text(text)
                .font_size(text_size(12.5))
                .font_weight(if strong {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .max_lines(1)
                .color(if strong {
                    colors::fg_primary()
                } else {
                    colors::fg_secondary_readable()
                })
                .into_element()
        };

        match state {
            FeaturesState::Included => switch_a11y(area, true, false, Some(name))
                .child(mark())
                .child(words(
                    t("oneclient.onboarding.import.card.features.included").to_string(),
                    true,
                ))
                .child(info),
            FeaturesState::Unavailable => switch_a11y(area, false, false, Some(name))
                .child(words(
                    short_unsupported(&self.instance, self.support.as_ref()),
                    false,
                ))
                .child(info),
            // Waits, and says so, until the check answers; the saved choice
            // is left as it was
            FeaturesState::Checking => switch_a11y(area, self.on, false, Some(name))
                .child(Spinner::new(11.))
                .child(words(
                    t("oneclient.onboarding.import.card.features.checking").to_string(),
                    false,
                ))
                .child(info),
            FeaturesState::Switch { .. } => {
                let mut plan = self.plan;
                let source = self.source.clone();
                let key = self.key.clone();
                let on = self.on;
                // The mark and a short word, like "Features included", so the
                // destination beside it keeps its words
                area.child(mark())
                    .child(words(
                        t("oneclient.onboarding.import.card.features.label").to_string(),
                        true,
                    ))
                    .child(
                        toggle_controlled(
                            on,
                            EventHandler::new(move |()| {
                                plan.write().set_features(&source, &key, !on);
                            }),
                        )
                        .name(name)
                        .description(tip)
                        .roomy(),
                    )
                    .child(info)
            }
        }
    }
}

/// An "i" that opens the full explanation beside it, by pointer or by
/// keyboard, and closes with Escape or a press anywhere else
#[derive(PartialEq)]
struct InfoTip {
    text: String,
    /// Drawn in the accent: there is something specific to read
    notable: bool,
}

impl Component for InfoTip {
    fn render(&self) -> impl IntoElement {
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let mut open = use_state(|| false);
        let mut hovering = use_state(|| false);
        let mut trigger = use_state(|| None::<Area>);
        let mut panel = use_state(|| None::<Area>);
        let is_open = *open.read();
        if !is_open && panel.peek().is_some() {
            panel.set(None);
        }
        let text = self.text.clone();

        // Below the button, its right edge on the button's, or above it when
        // the window's bottom (and Back/Next) would cut it off
        let (offset_x, offset_y) = match (*trigger.read(), *panel.read()) {
            (Some(trigger), Some(panel)) => {
                let window = window_logical_size();
                let below = window.height - bottom_reserve() - trigger.max_y();
                let up = panel.height() + 6. > below && trigger.min_y() > panel.height() + 6.;
                let y = if up {
                    -(trigger.height() + panel.height() + 12.)
                } else {
                    0.
                };
                let x = -(panel.width() - trigger.width());
                let x = x.max(12. - trigger.min_x());
                (x, y)
            }
            _ => (0., 0.),
        };

        let colour = if *hovering.read() || is_open || self.notable {
            colors::brand_text()
        } else {
            colors::fg_secondary_readable()
        };
        rect()
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if *open.peek() && e.key == Key::Named(NamedKey::Escape) {
                    open.set(false);
                    a11y_id.request_focus();
                }
            })
            .child(
                rect()
                    .center()
                    .width(Size::px(22.))
                    .height(Size::px(22.))
                    .corner_radius(rounded(999.))
                    .background(if *hovering.read() || is_open {
                        colors::component_bg_hover()
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(keyboard_ring(focus()))
                    .a11y_id(a11y_id)
                    .a11y_focusable(true)
                    .a11y_role(AccessibilityRole::Button)
                    .a11y_alt(t("oneclient.onboarding.import.card.features.about"))
                    .a11y_builder({
                        let text = text.clone();
                        move |node| {
                            node.set_description(text);
                            node.set_expanded(is_open);
                        }
                    })
                    .cursor(CursorIcon::Pointer)
                    .on_sized(move |e: Event<SizedEventData>| {
                        trigger.set_if_modified(Some(e.area));
                    })
                    .on_pointer_enter(move |_| hovering.set(true))
                    .on_pointer_leave(move |_| hovering.set(false))
                    .on_press(move |e: Event<PressEventData>| {
                        e.stop_propagation();
                        open.toggle();
                    })
                    .child(Icon::new(IconType::InfoCircle).size(14.).color(colour)),
            )
            .maybe_child(is_open.then(|| {
                rect()
                    .width(Size::px(0.))
                    .height(Size::px(0.))
                    .child(
                        rect()
                            .layer(Layer::Overlay)
                            .position(Position::new_global().top(0.).left(0.))
                            .width(Size::window_percent(100.))
                            .height(Size::window_percent(100.))
                            .on_press(move |e: Event<PressEventData>| {
                                e.stop_propagation();
                                open.set(false);
                            }),
                    )
                    .child(
                        rect()
                            .layer(Layer::Overlay)
                            .width(Size::px(280.))
                            .margin(Gaps::new(6., 0., 0., 0.))
                            .offset_x(offset_x)
                            .offset_y(offset_y)
                            .on_sized(move |e: Event<SizedEventData>| {
                                panel.set_if_modified(Some(e.area));
                            })
                            .child(
                                rect()
                                    .width(Size::fill())
                                    .padding(Gaps::new_symmetric(10., 12.))
                                    .corner_radius(rounded(10.))
                                    .border(border_all_color(1., colors::component_border_hover()))
                                    .background(colors::page_elevated())
                                    .shadow(Shadow::from((
                                        0.,
                                        6.,
                                        18.,
                                        0.,
                                        Color::from_argb(70, 0, 0, 0),
                                    )))
                                    .a11y_role(AccessibilityRole::Tooltip)
                                    .child(
                                        label()
                                            .text(text.clone())
                                            .font_size(text_size(12.5))
                                            .width(Size::fill())
                                            .color(colors::fg_primary()),
                                    ),
                            ),
                    )
                    .into_element()
            }))
    }
}

/// "Features need Fabric": what the card says when it can't have them,
/// in the words of what would be needed
fn short_unsupported(instance: &ExternalInstance, support: Option<&FeatureSupport>) -> String {
    match support {
        Some(FeatureSupport::Unsupported(UnsupportedReason::WrongLoader { supported })) => tf(
            "oneclient.onboarding.import.card.features.needs",
            &[&supported.to_string()],
        ),
        _ => tf(
            "oneclient.onboarding.import.card.features.not_yet",
            &[&instance.mc_version],
        ),
    }
}

/// Why an instance can't have OneClient's features
pub(crate) fn unsupported_text(
    instance: &ExternalInstance,
    support: Option<&FeatureSupport>,
) -> String {
    let loader = match instance.loader {
        GameLoader::Vanilla => t("oneclient.onboarding.import.vanilla").to_string(),
        loader => loader.to_string(),
    };
    match support {
        Some(FeatureSupport::Unsupported(UnsupportedReason::WrongLoader { supported })) => tf(
            "oneclient.onboarding.import.card.features.wrong_loader",
            &[&loader, &instance.mc_version, &supported.to_string()],
        ),
        _ => tf(
            "oneclient.onboarding.import.card.features.unavailable",
            &[&loader, &instance.mc_version],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_features_control_waits_for_the_check_and_says_what_it_changes() {
        // No answer yet: a waiting control, never a usable switch
        assert_eq!(features_state(false, None), FeaturesState::Checking);
        assert_eq!(
            features_state(false, Some(&FeatureSupport::Supported)),
            FeaturesState::Switch { confirmed: true }
        );
        // The check failed to tell: usable, but not promised
        assert_eq!(
            features_state(false, Some(&FeatureSupport::Unknown)),
            FeaturesState::Switch { confirmed: false }
        );
        assert_eq!(
            features_state(
                false,
                Some(&FeatureSupport::Unsupported(
                    UnsupportedReason::NoBundlesForVersion
                ))
            ),
            FeaturesState::Unavailable
        );
        assert_eq!(features_state(true, None), FeaturesState::Included);

        // The loader change comes first, so no cut-off can hide it
        let instance = ExternalInstance {
            launcher: ExternalLauncher::Prism,
            id: "s".into(),
            name: "Survival".into(),
            game_dir: "s".into(),
            mc_version: "1.21.11".into(),
            loader: GameLoader::Vanilla,
            loader_version: None,
            icon: None,
            notes: None,
            groups: Vec::new(),
            played_secs: 0,
            settings: Default::default(),
            linked_pack: None,
            unsupported_loader: None,
            skipped_parts: Vec::new(),
            layout: Default::default(),
            hints: Default::default(),
        };
        let switch = FeatureSupport::SupportedWithLoaderSwitch(GameLoader::Fabric);
        let state = features_state(false, Some(&switch));
        let text = features_explanation(&instance, &state, Some(&switch));
        assert!(
            text.starts_with("Turning this on switches it to Fabric."),
            "{text}"
        );
    }
}
