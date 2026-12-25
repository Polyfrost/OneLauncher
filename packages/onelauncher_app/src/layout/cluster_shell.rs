use freya::prelude::*;
use freya::router::*;
use oneclient_common::parse_mc_version;
use oneclient_content::packages::ContentType;

use crate::components::{Button, Icon, IconType, ScrollArea, ToolButton};
use crate::hooks::{
    cluster_content_items, query_is_loading, use_bisect, use_cluster, use_cluster_content,
    use_dispatch, use_game_snapshot, use_launcher, use_version_metadata,
};
use crate::i18n::t;
use crate::routes::Route;
use crate::theme::{colors, text_size};
use crate::view::app::ExportInstanceModal;
use crate::view::app::cluster::is_litematica;
use crate::view::app::{launch_button_state, launch_syncing, use_shared_dir_taken};

const HEADER_HEIGHT: f32 = 40.;
const PAGE_LIST_WIDTH: f32 = 160.;
const BAR_SPACING: f32 = 8.;
/// Launch button height; the icon buttons beside it are squares of the same size
const ACTION_HEIGHT: f32 = 32.;
const ACTION_ICON_SIZE: f32 = 16.;

#[derive(PartialEq, Clone, Copy)]
pub enum ClusterViewShellTab {
    Overview,
    Logs,
    GameLog,
    Screenshots,
    Mods,
    Shaders,
    Textures,
    Worlds,
    DataPacks,
    Litematica,
    Settings,
}

impl ClusterViewShellTab {
    fn label(&self) -> &'static str {
        match self {
            Self::Overview => t("oneclient.layout.cluster.tab.overview"),
            Self::Logs => t("oneclient.layout.cluster.tab.logs"),
            Self::GameLog => t("oneclient.layout.cluster.tab.live_log"),
            Self::Screenshots => t("oneclient.layout.cluster.tab.screenshots"),
            Self::Mods => t("oneclient.layout.cluster.tab.mods"),
            Self::Shaders => t("oneclient.layout.cluster.tab.shaders"),
            Self::Textures => t("oneclient.layout.cluster.tab.textures"),
            Self::Worlds => t("oneclient.layout.cluster.tab.worlds"),
            Self::DataPacks => t("oneclient.layout.cluster.tab.data_packs"),
            Self::Litematica => t("oneclient.layout.cluster.tab.litematica"),
            Self::Settings => t("oneclient.layout.cluster.tab.settings"),
        }
    }

    fn icon(&self) -> IconType {
        match self {
            Self::Overview => IconType::InfoCircle,
            Self::Logs | Self::GameLog => IconType::Terminal,
            Self::Screenshots => IconType::Eye,
            Self::Mods => IconType::CodeSnippet02,
            Self::Shaders => IconType::PaintPour,
            Self::Textures => IconType::Colors,
            Self::Worlds => IconType::Globe01,
            Self::DataPacks => IconType::Folder,
            Self::Litematica => IconType::DotsGrid,
            Self::Settings => IconType::Settings01,
        }
    }

    fn route(&self, cluster_id: i64) -> Option<Route> {
        match self {
            Self::Overview => Some(Route::ClusterOverview { cluster_id }),
            Self::Logs => Some(Route::ClusterLogs { cluster_id }),
            Self::GameLog => Some(Route::ProcessLogs { cluster_id }),
            Self::Screenshots => Some(Route::ClusterScreenshots { cluster_id }),
            Self::Mods => Some(Route::ClusterMods { cluster_id }),
            Self::Shaders => Some(Route::ClusterShaders { cluster_id }),
            Self::Textures => Some(Route::ClusterTextures { cluster_id }),
            Self::Worlds => Some(Route::ClusterWorlds { cluster_id }),
            Self::DataPacks => Some(Route::ClusterDataPacks { cluster_id }),
            Self::Litematica => Some(Route::ClusterLitematica { cluster_id }),
            Self::Settings => Some(Route::ClusterSettings { cluster_id }),
        }
    }
}

const SIDE_PADDING: f32 = 12.;

pub fn cluster_content() -> Rect {
    rect().vertical().width(Size::fill()).height(Size::fill())
}

fn route_cluster(route: &Route) -> Option<(i64, ClusterViewShellTab)> {
    Some(match route {
        Route::ClusterOverview { cluster_id } => (*cluster_id, ClusterViewShellTab::Overview),
        Route::ClusterLogs { cluster_id } => (*cluster_id, ClusterViewShellTab::Logs),
        Route::ProcessLogs { cluster_id } => (*cluster_id, ClusterViewShellTab::GameLog),
        Route::ClusterScreenshots { cluster_id } => (*cluster_id, ClusterViewShellTab::Screenshots),
        Route::ClusterMods { cluster_id } => (*cluster_id, ClusterViewShellTab::Mods),
        Route::ClusterShaders { cluster_id } => (*cluster_id, ClusterViewShellTab::Shaders),
        Route::ClusterTextures { cluster_id } => (*cluster_id, ClusterViewShellTab::Textures),
        Route::ClusterWorlds { cluster_id } => (*cluster_id, ClusterViewShellTab::Worlds),
        Route::ClusterDataPacks { cluster_id } => (*cluster_id, ClusterViewShellTab::DataPacks),
        Route::ClusterLitematica { cluster_id } => (*cluster_id, ClusterViewShellTab::Litematica),
        Route::ClusterSettings { cluster_id } => (*cluster_id, ClusterViewShellTab::Settings),
        _ => return None,
    })
}

#[derive(PartialEq)]
pub struct ClusterShell;

impl Component for ClusterShell {
    fn render(&self) -> impl IntoElement {
        let route = use_route::<Route>();
        let (cluster_id, active_tab) =
            route_cluster(&route).unwrap_or((0, ClusterViewShellTab::Overview));

        let dispatch = use_dispatch();
        let game = use_game_snapshot();
        let launcher = use_launcher();
        let cluster = use_cluster(cluster_id);
        let syncing = launch_syncing(&launcher, cluster.as_ref().is_none_or(|c| c.uses_bundles()));
        let (shared_dir_taken, folder_in_use_tooltip) = use_shared_dir_taken(cluster_id);

        let show_game_log = game.is_active(cluster_id);
        let show_datapacks = cluster
            .as_ref()
            .is_none_or(|c| crate::view::app::cluster::supports_datapacks(&c.mc_version));
        let show_mod_tabs = cluster.as_ref().is_none_or(|c| !c.lacks_mod_loader());
        let mods_query = use_cluster_content(cluster_id, ContentType::Mod);
        let show_litematica = is_litematica(&cluster_content_items(&mods_query));
        let launch_state = launch_button_state(&game, cluster_id, syncing, shared_dir_taken);
        let bisecting = use_bisect(cluster_id).is_some();
        let mut question_hidden = use_state(|| false);
        let mut sharing = use_state(|| false);
        let open_game_output = use_state(|| false);
        use_hook(move || {
            provide_root_context(crate::view::app::cluster::OpenGameOutput(open_game_output))
        });
        use_side_effect_with_deps(&(cluster_id, show_game_log), move |_: &(i64, bool)| {
            question_hidden.set(false)
        });

        let hidden_tab = (!show_litematica
            && !query_is_loading(&mods_query)
            && active_tab == ClusterViewShellTab::Litematica)
            || !show_mod_tabs
                && matches!(
                    active_tab,
                    ClusterViewShellTab::Mods | ClusterViewShellTab::Shaders
                );
        use_side_effect_with_deps(
            &hidden_tab.then_some(cluster_id),
            move |redirect: &Option<i64>| {
                if let Some(cluster_id) = *redirect {
                    super::replace_route(Route::ClusterOverview { cluster_id });
                }
            },
        );

        // Queried unconditionally the shell can mount before the cluster list settles
        // and a conditional hook would change this component's hook count mid-life
        let parsed = cluster
            .as_ref()
            .and_then(|c| parse_mc_version(&c.mc_version));
        let metadata = use_version_metadata(
            parsed.as_ref().map(|p| p.major),
            parsed.and_then(|p| p.key()),
            cluster.as_ref().map(|c| c.mc_loader),
        );

        let header = cluster.as_ref().map(|cluster| {
            let loader_version = format!("{} {}", cluster.mc_loader, cluster.mc_version);
            let description = cluster.description.clone().filter(|d| !d.trim().is_empty());
            let title = if cluster.has_own_name() {
                cluster.name.clone()
            } else {
                loader_version.clone()
            };
            let subtitle = if cluster.user_created {
                description.unwrap_or(loader_version)
            } else {
                description
                    .or_else(|| metadata.and_then(|m| m.long_description))
                    .unwrap_or_else(|| cluster.name.clone())
            };
            cluster_header(
                title,
                subtitle,
                cluster_id,
                dispatch,
                launch_state,
                folder_in_use_tooltip,
                game.is_running(cluster_id),
                // The instance's own folder, like the Versions page row button -
                // game_dir() would open the shared group dir for shared clusters
                cluster.dir().ok(),
                sharing,
            )
            .into_element()
        });

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .overflow(Overflow::Clip)
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new(
                        BAR_SPACING,
                        SIDE_PADDING,
                        BAR_SPACING,
                        SIDE_PADDING,
                    ))
                    .spacing(BAR_SPACING)
                    .maybe_child(header)
                    .maybe_child(bisecting.then(|| {
                        crate::view::app::cluster::BisectBanner {
                            cluster_id,
                            question_hidden,
                        }
                        .into_element()
                    })),
            )
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .content(Content::Flex)
                    .child(page_list(
                        active_tab,
                        cluster_id,
                        show_game_log,
                        show_datapacks,
                        show_mod_tabs,
                        show_litematica,
                    ))
                    .child(
                        rect()
                            .width(Size::flex(1.0))
                            .height(Size::fill())
                            .overflow(Overflow::Clip)
                            .padding(Gaps::new(0., SIDE_PADDING, SIDE_PADDING, SIDE_PADDING))
                            .child(AnimatedRouter::<Route>::new(ClusterContentOutlet)),
                    ),
            )
            .maybe_child(bisecting.then(|| {
                crate::view::app::cluster::BisectQuestion {
                    cluster_id,
                    hidden: question_hidden,
                }
                .into_element()
            }))
            .maybe_child(cluster.as_ref().filter(|_| *sharing.read()).map(|cluster| {
                ExportInstanceModal::new(cluster_id, cluster.name.clone(), move |()| {
                    sharing.set(false)
                })
                .into_element()
            }))
    }
}

#[derive(PartialEq)]
struct ClusterContentOutlet;

impl Component for ClusterContentOutlet {
    fn render(&self) -> impl IntoElement {
        let mut router = use_animated_router::<Route>();
        if matches!(&*router.peek(), AnimatedRouterContext::FromTo(_, _)) {
            router.write().settle();
        }

        Outlet::<Route>::new()
    }
}

#[expect(clippy::too_many_arguments)]
fn cluster_header(
    title: String,
    subtitle: String,
    cluster_id: i64,
    dispatch: crate::Actions,
    launch_state: (&'static str, bool),
    launch_tooltip: Option<String>,
    running: bool,
    folder: Option<std::path::PathBuf>,
    mut sharing: State<bool>,
) -> impl IntoElement {
    let (launch_label, launch_enabled) = launch_state;
    let kill_dispatch = dispatch.clone();
    rect()
        .horizontal()
        .content(Content::Flex)
        .width(Size::fill())
        .min_height(Size::px(HEADER_HEIGHT))
        .cross_align(Alignment::Center)
        .spacing(12.)
        .child(
            rect()
                .vertical()
                .width(Size::flex(1.0))
                .main_align(Alignment::Center)
                .spacing(2.)
                .child(
                    label()
                        .text(title)
                        .font_size(text_size(16.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(subtitle)
                        .font_size(text_size(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .color(colors::fg_secondary()),
                ),
        )
        .child(
            rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(10.)
                .maybe_child(folder.map(|folder| {
                    crate::components::sized_open_folder_button(folder, ACTION_ICON_SIZE)
                        .width(Size::px(ACTION_HEIGHT))
                        .height(Size::px(ACTION_HEIGHT))
                }))
                .child(
                    Button::new()
                        .secondary()
                        .icon()
                        .width(Size::px(ACTION_HEIGHT))
                        .height(Size::px(ACTION_HEIGHT))
                        .tooltip(t("oneclient.layout.cluster.share"))
                        .on_press(move |_| sharing.set(true))
                        .child(Icon::new(IconType::Share01).size(ACTION_ICON_SIZE)),
                )
                .maybe(running, |el| {
                    el.child(
                        Button::new()
                            .danger()
                            .icon()
                            .width(Size::px(ACTION_HEIGHT))
                            .height(Size::px(ACTION_HEIGHT))
                            .tooltip(t("oneclient.layout.cluster.stop_game"))
                            .on_press(move |_| kill_dispatch.kill_cluster(cluster_id))
                            .child(Icon::new(IconType::Square).size(ACTION_ICON_SIZE)),
                    )
                })
                .child(
                    Button::new()
                        .primary()
                        .height(Size::px(ACTION_HEIGHT))
                        .enabled(launch_enabled)
                        .map(launch_tooltip.filter(|_| !launch_enabled), Button::tooltip)
                        .on_press(move |_| {
                            if launch_enabled {
                                dispatch.launch_cluster(cluster_id);
                            }
                        })
                        .text(launch_label),
                ),
        )
}

fn page_list(
    active: ClusterViewShellTab,
    cluster_id: i64,
    show_game_log: bool,
    show_datapacks: bool,
    show_mod_tabs: bool,
    show_litematica: bool,
) -> impl IntoElement {
    let tabs = [
        Some(ClusterViewShellTab::Overview),
        Some(ClusterViewShellTab::Logs),
        Some(ClusterViewShellTab::Screenshots),
        show_mod_tabs.then_some(ClusterViewShellTab::Mods),
        show_mod_tabs.then_some(ClusterViewShellTab::Shaders),
        Some(ClusterViewShellTab::Textures),
        Some(ClusterViewShellTab::Worlds),
        show_datapacks.then_some(ClusterViewShellTab::DataPacks),
        show_litematica.then_some(ClusterViewShellTab::Litematica),
        Some(ClusterViewShellTab::Settings),
        show_game_log.then_some(ClusterViewShellTab::GameLog),
    ];

    ScrollArea::new()
        .width(Size::px(PAGE_LIST_WIDTH))
        .height(Size::fill())
        .padding(Gaps::new(0., 0., 8., 8.))
        .spacing(2.)
        .children(tabs.into_iter().flatten().map(|tab| {
            let route = tab.route(cluster_id);
            ToolButton::new(tab.icon(), tab.label())
                .wide()
                .active(tab == active)
                .on_press(move |_| {
                    if let Some(route) = &route {
                        let _ = RouterContext::get().push(route.clone());
                    }
                })
                .into_element()
        }))
}
