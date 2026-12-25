use std::time::{Duration, Instant};

use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::clusters::Cluster;

use super::actions::InstanceActions;
use crate::components::{
    ART_PREVIEW_EDGE, Button, ClusterContextMenu, ClusterMenuTarget, DynamicArt, LocalImage,
    ScrollArea, open_menu_at,
};
use crate::hooks::{
    settled_or_loading, use_active_cluster_id, use_clusters, use_dispatch, use_game_snapshot,
    use_launcher,
};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::{colors, rounded, text_size};
use crate::ui::last_played_label;
use crate::utils::{format_duration, home_cluster, sort_clusters_for_home};
use crate::view::app::clusters::filters::{
    Filter, Sort, cluster_matches, filter_menu, loader_options, search_input, shown,
};
use crate::view::app::{
    CreateInstanceModal, launch_button_state, launch_syncing, use_shared_dir_taken,
};

const TILE_WIDTH_PX: f32 = 104.;
const TILE_HEIGHT_PX: f32 = 104.;
const TILE_ICON_PX: f32 = 48.;
const TILE_GAP_PX: f32 = 6.;
const SEARCH_WIDTH_PX: f32 = 220.;
const STATUS_HEIGHT_PX: f32 = 24.;
const DOUBLE_PRESS: Duration = Duration::from_millis(400);

#[derive(PartialEq)]
pub struct Home;

impl Component for Home {
    fn render(&self) -> impl IntoElement {
        let clusters_query = use_clusters();
        let mut active_id = use_active_cluster_id();
        let query = use_state(String::new);
        let loaders = use_state(Vec::<String>::new);
        let sort = use_state(|| Sort::RecentFirst);

        let clusters =
            sort_clusters_for_home(settled_or_loading(&clusters_query).unwrap_or_default());
        let selected = home_cluster(&clusters, *active_id.read()).cloned();

        let selected_id = selected.as_ref().map(|c| c.id);
        use_side_effect_with_deps(&selected_id, move |id| {
            active_id.set_if_modified(*id);
        });

        let needle = query.read().trim().to_lowercase();
        let picked_loaders = loaders.read().clone();
        let sort_by = *sort.read();
        let all: Vec<&Cluster> = clusters.iter().collect();
        let groups: Vec<(Filter, Vec<&Cluster>)> =
            [Filter::Custom, Filter::Modpacks, Filter::OneClient]
                .into_iter()
                .map(|group| {
                    let list = shown(&all, sort_by, |c| {
                        Filter::of(c) == group && cluster_matches(c, &picked_loaders, &needle)
                    });
                    (group, list)
                })
                .filter(|(_, list)| !list.is_empty())
                .collect();

        let loaded = settled_or_loading(&clusters_query).is_some();
        let no_matches = !clusters.is_empty() && groups.is_empty();
        let titled = groups.len() > 1;

        let grid = ScrollArea::new()
            .width(Size::fill())
            .height(Size::flex(1.0))
            .padding(Gaps::new_all(10.))
            .spacing(10.)
            .append_children((loaded && clusters.is_empty()).then(|| EmptyNote.into_element()))
            .append_children(no_matches.then(|| {
                label()
                    .text(t("oneclient.clusters.page.no_matches"))
                    .font_size(text_size(13.))
                    .color(colors::fg_secondary())
                    .into_element()
            }))
            .append_children(groups.iter().map(|(group, list)| {
                rect()
                    .key(group.label())
                    .vertical()
                    .width(Size::fill())
                    .spacing(6.)
                    .maybe_child(titled.then(|| group_header(group.label())))
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .content(Content::wrap_spacing(TILE_GAP_PX))
                            .spacing(TILE_GAP_PX)
                            .children(list.iter().map(|cluster| {
                                InstanceTile {
                                    cluster: (*cluster).clone(),
                                    selected: selected_id == Some(cluster.id),
                                    key: DiffKey::None,
                                }
                                .key(cluster.id)
                                .into_element()
                            })),
                    )
                    .into_element()
            }));

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .content(Content::Flex)
                    .child(
                        rect()
                            .vertical()
                            .width(Size::flex(1.0))
                            .height(Size::fill())
                            .content(Content::Flex)
                            .background(colors::page_elevated())
                            .maybe(!clusters.is_empty(), |el| {
                                el.child(
                                    rect()
                                        .horizontal()
                                        .width(Size::fill())
                                        .main_align(Alignment::End)
                                        .spacing(6.)
                                        .padding(Gaps::new(6., 6., 0., 6.))
                                        .child(search_input(query, Size::px(SEARCH_WIDTH_PX)))
                                        .child(filter_menu(
                                            &loader_options(&clusters),
                                            loaders,
                                            sort,
                                        )),
                                )
                            })
                            .child(grid),
                    )
                    .child(InstanceActions {
                        cluster: selected.clone(),
                    }),
            )
            .child(status_line(selected.as_ref(), &clusters))
    }
}

#[derive(PartialEq)]
struct EmptyNote;

impl Component for EmptyNote {
    fn render(&self) -> impl IntoElement {
        let mut importing = use_state(|| false);

        rect()
            .vertical()
            .spacing(10.)
            .child(
                label()
                    .text(t("oneclient.home.empty"))
                    .font_size(text_size(13.))
                    .color(colors::fg_secondary()),
            )
            .child(
                Button::new()
                    .secondary()
                    .on_press(move |_| importing.set(true))
                    .text(t("oneclient.home.import")),
            )
            .maybe_child(importing.read().then(|| {
                CreateInstanceModal::new(move |()| importing.set(false))
                    .from_launcher()
                    .into_element()
            }))
    }
}

fn group_header(title: &'static str) -> Rect {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(8.)
        .child(
            label()
                .text(title)
                .font_size(text_size(12.))
                .color(colors::fg_primary()),
        )
        .child(
            rect()
                .width(Size::flex(1.0))
                .height(Size::px(1.))
                .background(colors::component_border()),
        )
}

fn played(cluster: &Cluster) -> i64 {
    i64::try_from(cluster.overall_played.as_secs()).unwrap_or(i64::MAX)
}

fn status_line(selected: Option<&Cluster>, clusters: &[Cluster]) -> Rect {
    let left = match selected {
        None => t("oneclient.home.none_selected").to_string(),
        Some(cluster) => {
            let version = format!("Minecraft {} {}", cluster.mc_version, cluster.mc_loader);
            if cluster.last_played.is_none() {
                tf("oneclient.home.status.never", &[&version])
            } else {
                tf(
                    "oneclient.home.status",
                    &[
                        &version,
                        &last_played_label(cluster.last_played).to_lowercase(),
                        &format_duration(played(cluster)),
                    ],
                )
            }
        }
    };
    let total = clusters.iter().map(played).fold(0, i64::saturating_add);

    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(STATUS_HEIGHT_PX))
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .padding(Gaps::new_symmetric(0., 8.))
        .background(colors::component_bg())
        .border(
            Border::new()
                .fill(colors::component_border())
                .width(BorderWidth {
                    top: 1.,
                    right: 0.,
                    bottom: 0.,
                    left: 0.,
                }),
        )
        .font_size(text_size(12.))
        .child(label().text(left).width(Size::flex(1.0)).max_lines(1))
        .child(label().text(tf("oneclient.home.total", &[&format_duration(total)])))
}

/// The modpack's own icon, or the instance art cropped to a square
#[derive(PartialEq)]
pub(super) struct InstanceIcon {
    pub cluster: Cluster,
    pub size: f32,
}

impl Component for InstanceIcon {
    fn render(&self) -> impl IntoElement {
        let modpack_icon = self
            .cluster
            .modpack_icon_file()
            .filter(|icon| self.cluster.cover_file().is_none() && icon.is_file());

        rect()
            .width(Size::px(self.size))
            .height(Size::px(self.size))
            .corner_radius(rounded(6.))
            .overflow(Overflow::Clip)
            .child(match modpack_icon {
                Some(icon) => LocalImage::new(icon, ART_PREVIEW_EDGE, true).into_element(),
                None => DynamicArt::for_cluster(&self.cluster)
                    .max_edge(ART_PREVIEW_EDGE)
                    .into_element(),
            })
    }
}

#[derive(PartialEq)]
struct InstanceTile {
    cluster: Cluster,
    selected: bool,
    key: DiffKey,
}

impl KeyExt for InstanceTile {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for InstanceTile {
    fn render(&self) -> impl IntoElement {
        let mut active_id = use_active_cluster_id();
        let dispatch = use_dispatch();
        let game = use_game_snapshot();
        let launcher = use_launcher();
        let mut hovering = use_state(|| false);
        let mut pressed_at = use_state(|| None::<Instant>);
        let menu = use_state(|| None::<(f32, f32)>);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);

        let cluster_id = self.cluster.id;
        let (folder_taken, _) = use_shared_dir_taken(cluster_id);
        let syncing = launch_syncing(&launcher, self.cluster.uses_bundles());
        let (_, can_launch) = launch_button_state(&game, cluster_id, syncing, folder_taken);
        let running = game.is_running(cluster_id);

        let on_press = move |_| {
            active_id.set_if_modified(Some(cluster_id));
            let double = pressed_at
                .peek()
                .is_some_and(|at| at.elapsed() < DOUBLE_PRESS);
            pressed_at.set((!double).then(Instant::now));
            if !double {
                return;
            }
            if can_launch {
                dispatch.launch_cluster(cluster_id);
            } else if running {
                let _ = RouterContext::get().push(Route::ProcessLogs { cluster_id });
            }
        };
        let mut open_menu = open_menu_at(menu);

        rect()
            .vertical()
            .width(Size::px(TILE_WIDTH_PX))
            .height(Size::px(TILE_HEIGHT_PX))
            .cross_align(Alignment::Center)
            .padding(Gaps::new(6., 4., 4., 4.))
            .spacing(5.)
            .corner_radius(rounded(6.))
            .maybe(*hovering.read() && !self.selected, |el| {
                el.background(colors::ghost_overlay_hover())
            })
            .maybe(focus() == Focus::Keyboard, |el| {
                el.border(
                    Border::new()
                        .fill(colors::brand())
                        .width(1.)
                        .alignment(BorderAlignment::Inner),
                )
            })
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .a11y_alt(self.cluster.name.clone())
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(on_press)
            .on_secondary_down(move |e: Event<PressEventData>| {
                active_id.set_if_modified(Some(cluster_id));
                open_menu(e);
            })
            .child(
                rect()
                    .child(InstanceIcon {
                        cluster: self.cluster.clone(),
                        size: TILE_ICON_PX,
                    })
                    .maybe_child(running.then(|| {
                        rect()
                            .position(Position::new_absolute().bottom(0.).right(0.))
                            .layer(Layer::Relative(3))
                            .width(Size::px(12.))
                            .height(Size::px(12.))
                            .background(colors::success())
                    })),
            )
            .child(
                rect()
                    .width(Size::fill())
                    .padding(Gaps::new_symmetric(1., 4.))
                    .corner_radius(rounded(3.))
                    .maybe(self.selected, |el| el.background(colors::brand()))
                    .child(
                        label()
                            .text(self.cluster.name.clone())
                            .width(Size::fill())
                            .max_lines(2)
                            .text_align(TextAlign::Center)
                            .text_overflow(TextOverflow::Ellipsis)
                            .font_size(text_size(12.))
                            .color(if self.selected {
                                colors::on_brand()
                            } else {
                                colors::fg_primary()
                            }),
                    ),
            )
            .child(ClusterContextMenu {
                target: ClusterMenuTarget::for_cluster(&self.cluster, true),
                position: menu,
            })
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}
