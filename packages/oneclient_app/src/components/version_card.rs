use freya::prelude::*;
use oneclient_core::clusters::Cluster;

use crate::components::cluster_menu::{
    InstanceOverviewButton, InstanceOverviewSurface, use_instance_menu_trigger,
};
use crate::components::{ART_PREVIEW_EDGE, ClusterContextMenu, ClusterMenuTarget, DynamicArt};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::utils::{GridSelection, ReleaseLine, line_art_key, line_title};

/// Height used when the caller does not size the card from its column width
const DEFAULT_HEIGHT_PX: f32 = 150.;
const COVER_RADIUS_PX: f32 = 14.;
/// Narrow covers lean towards 3:2 so the art keeps some height, wide ones go 16:9
const NARROW_COVER_WIDTH_PX: f32 = 200.;
const WIDE_COVER_WIDTH_PX: f32 = 300.;
const NARROW_COVER_ASPECT: f32 = 3. / 2.;
const WIDE_COVER_ASPECT: f32 = 16. / 9.;

pub struct VersionCard {
    pub key: GridSelection,
    pub art: DynamicArt,
    pub title: String,
    pub caption: String,
    pub count: usize,
    play_id: i64,
    /// The instance Play starts, which a group title does not say
    play_name: String,
    show_play: bool,
    uses_bundles: bool,
    pub selected: bool,
    pub height: f32,
    pub on_press: EventHandler<Event<PressEventData>>,
    pub menu: Option<ClusterMenuTarget>,
}

impl VersionCard {
    pub fn menu(mut self, target: Option<ClusterMenuTarget>) -> Self {
        self.menu = target;
        self
    }

    pub fn selection_only(mut self, cluster: &Cluster) -> Self {
        self.show_play = false;
        self.title = cluster.display_name();
        // A built-in instance is named after its version, so only other names need it here
        self.caption = [cluster.mc_version.clone(), cluster.mc_loader.to_string()]
            .into_iter()
            .filter(|word| !name_says(&self.title, word))
            .collect::<Vec<_>>()
            .join(" ");
        self
    }

    /// Total height of the artwork tile
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// Cover width / height for a card of the given width
    pub fn cover_aspect(card_width: f32) -> f32 {
        let t = ((card_width - NARROW_COVER_WIDTH_PX)
            / (WIDE_COVER_WIDTH_PX - NARROW_COVER_WIDTH_PX))
            .clamp(0., 1.);
        NARROW_COVER_ASPECT + (WIDE_COVER_ASPECT - NARROW_COVER_ASPECT) * t
    }

    /// Height of the full-bleed illustration at this width
    pub fn height_for_width(card_width: f32) -> f32 {
        let width = card_width.max(1.);
        (width / Self::cover_aspect(width)).round()
    }

    pub(super) fn instance_caption(cluster: &Cluster) -> String {
        let kind = if cluster.linked_modpack_hash.is_some() {
            t("oneclient.clusters.page.type.modpack").to_string()
        } else {
            cluster.mc_loader.to_string()
        };
        if name_says(&cluster.name, &cluster.mc_version) {
            kind
        } else {
            format!("{} {kind}", cluster.mc_version)
        }
    }

    pub fn new(
        line: ReleaseLine,
        clusters: &[Cluster],
        target: &Cluster,
        selected: bool,
        on_press: impl Into<EventHandler<Event<PressEventData>>>,
    ) -> Self {
        Self {
            key: GridSelection::Line(line),
            art: DynamicArt::for_version(line.major, line_art_key(line, clusters), None)
                .max_edge(ART_PREVIEW_EDGE),
            title: line_title(line, clusters),
            caption: "OneClient".into(),
            count: clusters.len(),
            play_id: target.id,
            play_name: target.display_name(),
            show_play: true,
            uses_bundles: target.uses_bundles(),
            selected,
            height: DEFAULT_HEIGHT_PX,
            on_press: on_press.into(),
            menu: None,
        }
    }

    pub fn for_instance(
        cluster: &Cluster,
        selected: bool,
        on_press: impl Into<EventHandler<Event<PressEventData>>>,
    ) -> Self {
        Self {
            key: GridSelection::Instance(cluster.id),
            art: DynamicArt::for_cluster(cluster).max_edge(ART_PREVIEW_EDGE),
            title: cluster.name.clone(),
            caption: Self::instance_caption(cluster),
            count: 1,
            play_id: cluster.id,
            play_name: cluster.display_name(),
            show_play: true,
            uses_bundles: cluster.uses_bundles(),
            selected,
            height: DEFAULT_HEIGHT_PX,
            on_press: on_press.into(),
            menu: None,
        }
    }
}

/// Whole words only: neither `1.21.1` nor `1.21-rc1` says `1.21`, nor does NeoForge say Forge
fn name_says(name: &str, word: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-'))
        .any(|part| part.trim_matches(['.', '-']).eq_ignore_ascii_case(word))
}

impl PartialEq for VersionCard {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.art == other.art
            && self.title == other.title
            && self.caption == other.caption
            && self.count == other.count
            && self.play_id == other.play_id
            && self.play_name == other.play_name
            && self.show_play == other.show_play
            && self.uses_bundles == other.uses_bundles
            && self.selected == other.selected
            && self.height == other.height
            && self.menu == other.menu
    }
}

impl Component for VersionCard {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let menu_at = use_state(|| None);

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);

        let selected = self.selected;
        let hovered = *hovering.read();
        let keyboard = focus() == Focus::Keyboard;

        // Selection is a brand ring around the whole card. Keyboard focus is a neutral ring
        // outside it, so a focused selection shows both instead of one hiding the other.
        // PolyGlass shows the page through the frame, which a filled one would cut a box out of
        let idle = if colors::active_theme().liquid_glass {
            Color::TRANSPARENT
        } else {
            colors::page()
        };
        let rim = if selected {
            colors::brand()
        } else if hovered {
            colors::component_border_hover()
        } else {
            idle
        };
        let outer = if crate::layout::own_keyboard_ring(focus()) {
            colors::fg_strong()
        } else {
            idle
        };
        use_instance_menu_trigger(menu_at, self.menu.is_some(), self.on_press.clone())
            .key(self.key)
            .vertical()
            .width(Size::fill())
            .height(Size::px(self.height))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .maybe(!self.show_play, |el| {
                el.a11y_alt(format!("{} \u{b7} {}", self.title, self.caption))
                    .cursor(CursorIcon::Pointer)
            })
            .on_pointer_over(move |_| {
                hovering.set_if_modified(true);
            })
            .on_pointer_move(move |_| hovering.set_if_modified(true))
            .on_pointer_leave(move |_| {
                hovering.set_if_modified(false);
            })
            .maybe_child(self.menu.clone().map(|target| {
                ClusterContextMenu {
                    target,
                    position: menu_at,
                    upwards: false,
                }
                .into_element()
            }))
            .child(
                rect()
                    .expanded()
                    .corner_radius(rounded(COVER_RADIUS_PX))
                    .background(outer)
                    .padding(1.)
                    .child(
                        rect()
                            .expanded()
                            .corner_radius(rounded(COVER_RADIUS_PX - 1.))
                            .background(rim)
                            .padding(2.)
                            .child(
                                rect()
                                    .expanded()
                                    .corner_radius(rounded(COVER_RADIUS_PX - 3.))
                                    .overflow(Overflow::Clip)
                                    .child(super::art_zoom::ArtZoom {
                                        highlighted: hovered || keyboard,
                                        art: self.art.clone().into_element(),
                                    })
                                    .child(artwork_caption(&self.title, &self.caption, self.count))
                                    .maybe_child(self.menu.as_ref().map(|target| {
                                        rect()
                                            .position(Position::new_absolute().right(8.).top(7.))
                                            .layer(Layer::Relative(7))
                                            .child(InstanceOverviewButton {
                                                cluster_id: target.cluster_id,
                                                surface: InstanceOverviewSurface::Artwork {
                                                    reveal: hovered || keyboard,
                                                },
                                                name: self.play_name.clone(),
                                            })
                                    }))
                                    .maybe_child(self.show_play.then(|| {
                                        rect()
                                            .position(Position::new_absolute().right(8.).bottom(7.))
                                            .layer(Layer::Relative(7))
                                            .child(super::InstancePlay {
                                                cluster_id: self.play_id,
                                                uses_bundles: self.uses_bundles,
                                                name: self.play_name.clone(),
                                                list: false,
                                                reveal: hovered || keyboard,
                                            })
                                    })),
                            ),
                    ),
            )
    }
}

const SHADE: Color = Color::from_rgb(8, 10, 14);
const CAPTION_LEFT_PX: f32 = 13.;
const CAPTION_BOTTOM_PX: f32 = 11.;
const CORNER_SHADE_PX: f32 = 200.;
const CORNER_ANGLE: f32 = 45.;
/// Share of the cover the caption's shade reaches up from the bottom edge
const SHADE_REACH: f32 = 0.62;

/// Large title with one quiet line under it. Only the art behind the words is shaded.
pub(super) fn artwork_caption(title: &str, detail: &str, count: usize) -> Rect {
    let count = (count > 1).then(|| tf("oneclient.components.version_card.instances", &[&count]));
    let detail = std::iter::once(detail)
        .chain(count.as_deref())
        .filter(|detail| !detail.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    let line = |text: String| {
        label()
            .text(text)
            .width(Size::fill())
            .max_lines(1)
            .text_overflow(TextOverflow::Ellipsis)
    };

    rect()
        .position(Position::new_absolute().left(0.).bottom(0.))
        .width(Size::fill())
        .height(Size::percent(SHADE_REACH * 100.))
        .main_align(Alignment::End)
        .padding(Gaps::new(0., 48., CAPTION_BOTTOM_PX, CAPTION_LEFT_PX))
        .spacing(1.)
        .interactive(false)
        .layer(Layer::Relative(6))
        .background(
            LinearGradient::new()
                .stop((SHADE.with_a(0), 0.))
                .stop((SHADE.with_a(112), 48.))
                .stop((SHADE.with_a(214), 100.)),
        )
        // Darkest in the corner the words sit in, so bright art stays bright beside them
        .child(
            rect()
                .position(
                    Position::new_absolute()
                        .left(-CAPTION_LEFT_PX)
                        .bottom(-CAPTION_BOTTOM_PX),
                )
                .width(Size::window_percent(100.))
                .max_width(Size::px(CORNER_SHADE_PX))
                .height(Size::px(CORNER_SHADE_PX * 0.5))
                .layer(Layer::Relative(-1))
                .background(
                    LinearGradient::new()
                        .angle(CORNER_ANGLE)
                        .stop((SHADE.with_a(0), 66.))
                        .stop((SHADE.with_a(176), 100.)),
                ),
        )
        .child(
            line(title.to_owned())
                .font_size(text_size(20.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(colors::on_media()),
        )
        .maybe_child((!detail.is_empty()).then(|| {
            line(detail)
                .font_size(text_size(12.))
                .color(colors::on_media().with_a(214))
        }))
}
