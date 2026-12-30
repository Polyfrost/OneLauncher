use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::clusters::Cluster;

use crate::components::{ContextMenu, Icon, IconType};
use crate::hooks::{modpack_job_running, use_dispatch, use_game_snapshot, use_launcher};
use crate::i18n::t;
use crate::routes::Route;
use crate::theme::{colors, rounded};
use crate::ui::border_all_color;
use crate::view::app::{
    DeleteInstanceModal, launch_button_state, launch_syncing, use_shared_dir_taken,
};

#[derive(Clone, PartialEq)]
pub struct ClusterMenuTarget {
    pub cluster_id: i64,
    pub title: String,
    pub mod_tabs: bool,
    pub deletable: bool,
    uses_bundles: bool,
    folder: Option<std::path::PathBuf>,
}

impl ClusterMenuTarget {
    pub fn for_cluster(cluster: &Cluster, deletable: bool) -> Self {
        Self {
            cluster_id: cluster.id,
            title: cluster.display_name(),
            mod_tabs: !cluster.lacks_mod_loader(),
            deletable: deletable && cluster.user_created,
            uses_bundles: cluster.uses_bundles(),
            folder: cluster.game_dir().ok(),
        }
    }
}

pub(crate) fn cluster_menu_entries(cluster_id: i64) -> [(IconType, &'static str, Route); 7] {
    [
        (
            IconType::LayoutTop,
            t("oneclient.components.cluster_menu.overview"),
            Route::ClusterOverview { cluster_id },
        ),
        (
            IconType::File02,
            t("oneclient.components.cluster_menu.logs"),
            Route::ClusterLogs { cluster_id },
        ),
        (
            IconType::Eye,
            t("oneclient.components.cluster_menu.screenshots"),
            Route::ClusterScreenshots { cluster_id },
        ),
        (
            IconType::Cube01,
            t("oneclient.components.cluster_menu.mods"),
            Route::ClusterMods { cluster_id },
        ),
        (
            IconType::PaintPour,
            t("oneclient.components.cluster_menu.shaders"),
            Route::ClusterShaders { cluster_id },
        ),
        (
            IconType::LayersThree01,
            t("oneclient.components.cluster_menu.textures"),
            Route::ClusterTextures { cluster_id },
        ),
        (
            IconType::Settings01,
            t("oneclient.components.cluster_menu.settings"),
            Route::ClusterSettings { cluster_id },
        ),
    ]
}

pub(crate) fn shows_entry(route: &Route, mod_tabs: bool) -> bool {
    mod_tabs
        || !matches!(
            route,
            Route::ClusterMods { .. } | Route::ClusterShaders { .. }
        )
}

fn instance_actions(mut menu: ContextMenu, id: i64, mod_tabs: bool) -> ContextMenu {
    let mut content_group = false;
    for (icon, label, route) in cluster_menu_entries(id)
        .into_iter()
        .filter(|(_, _, r)| shows_entry(r, mod_tabs))
    {
        if !content_group
            && matches!(
                route,
                Route::ClusterMods { .. } | Route::ClusterTextures { .. }
            )
        {
            menu = menu.separator();
            content_group = true;
        }
        if matches!(route, Route::ClusterSettings { .. }) {
            menu = menu.separator();
        }
        menu = menu.action(icon, label, move |()| {
            let _ = RouterContext::get().push(route.clone());
        });
    }
    menu
}

pub(crate) fn open_menu_at(
    mut position: State<Option<(f32, f32)>>,
) -> impl FnMut(Event<PressEventData>) {
    move |e: Event<PressEventData>| {
        if let PressEventData::Mouse(m) = e.data() {
            position.set(Some((
                m.global_location.x as f32,
                m.global_location.y as f32,
            )));
        }
    }
}

/// The menu key and Shift+F10 anchor to the focused card or row.
pub(crate) fn use_instance_menu_trigger(
    mut menu: State<Option<(f32, f32)>>,
    has_menu: bool,
    on_press: impl Into<EventHandler<Event<PressEventData>>>,
) -> Rect {
    let mut anchor = use_state(|| (0., 0.));
    let on_press = on_press.into();
    let el = rect().on_press(on_press.clone());
    if !has_menu {
        return el;
    }
    el.on_secondary_down(open_menu_at(menu))
        .on_sized(move |e: Event<SizedEventData>| {
            anchor.set_if_modified((e.area.min_x() + 12., e.area.min_y() + 12.));
        })
        .on_key_down(move |e: Event<KeyboardEventData>| {
            if e.key == Key::Named(NamedKey::ContextMenu)
                || (e.key == Key::Named(NamedKey::F10) && e.modifiers.contains(Modifiers::SHIFT))
            {
                e.prevent_default();
                e.stop_propagation();
                menu.set(Some(*anchor.peek()));
            } else if e.is_press_event() {
                on_press.call(e.map(PressEventData::Keyboard));
            }
        })
}

pub(super) const OVERVIEW_BUTTON_PX: f32 = 32.;

#[derive(PartialEq)]
pub(crate) enum InstanceOverviewSurface {
    Artwork { reveal: bool },
    List,
}

#[derive(PartialEq)]
pub(crate) struct InstanceOverviewButton {
    pub cluster_id: i64,
    pub surface: InstanceOverviewSurface,
    pub name: String,
}

impl Component for InstanceOverviewButton {
    fn render(&self) -> impl IntoElement {
        let mut hovered = use_state(|| false);
        let id = use_a11y();
        let keyboard = use_focus(id)() == Focus::Keyboard;
        let hot = hovered() || keyboard;
        let theme = colors::active_theme();
        let cluster_id = self.cluster_id;

        let base = rect()
            .width(Size::px(OVERVIEW_BUTTON_PX))
            .height(Size::px(OVERVIEW_BUTTON_PX))
            .min_width(Size::px(OVERVIEW_BUTTON_PX))
            .center();

        let hidden = matches!(
            self.surface,
            InstanceOverviewSurface::Artwork { reveal: false }
        );
        let button = match self.surface {
            InstanceOverviewSurface::Artwork { reveal } if theme.liquid_glass => {
                if reveal || hot {
                    let tint = if theme.colors.light {
                        Color::WHITE.with_a(if hot { 174 } else { 140 })
                    } else {
                        colors::page().with_a(if hot { 152 } else { 112 })
                    };
                    crate::theme::glass::panel(base, &theme, OVERVIEW_BUTTON_PX / 2., tint)
                } else {
                    base.opacity(0.)
                }
            }
            InstanceOverviewSurface::List if theme.liquid_glass && hot => {
                let tint = if theme.colors.light {
                    Color::WHITE.with_a(128)
                } else {
                    colors::component_bg_hover().with_a(112)
                };
                crate::theme::glass::panel(base, &theme, OVERVIEW_BUTTON_PX / 2., tint)
            }
            InstanceOverviewSurface::List => base.corner_radius(rounded(8.)).background(if hot {
                colors::ghost_overlay_hover()
            } else {
                Color::TRANSPARENT
            }),
            InstanceOverviewSurface::Artwork { reveal } => {
                // Keep the artwork disclosure visible while hover transfers to the child.
                let bg = if theme.colors.light {
                    Color::from_rgb(248, 249, 251)
                } else {
                    Color::from_rgb(31, 33, 40)
                };
                let radius = rounded(7.);
                base.corner_radius(radius)
                    .background(bg.with_a(if hot { 255 } else { 236 }))
                    .border(border_all_color(1., colors::component_border_hover()))
                    .opacity(if reveal || hot { 1. } else { 0. })
            }
        };

        let tooltip = crate::components::use_tooltip_anchor(
            Some(t("oneclient.components.cluster_menu.overview").into()),
            crate::components::TooltipPlacement::Top,
        );
        rect().child(
            tooltip.attach(
                button
                    .a11y_id(id)
                    .a11y_role(AccessibilityRole::Button)
                    .a11y_focusable(true)
                    .a11y_alt(crate::i18n::tf(
                        "oneclient.components.cluster_menu.open_overview",
                        &[&self.name],
                    ))
                    .cursor(CursorIcon::Pointer)
                    .maybe(keyboard, |button| {
                        button.border(
                            border_all_color(2., colors::brand()).alignment(BorderAlignment::Inner),
                        )
                    })
                    .on_pointer_over(move |_| hovered.set_if_modified(true))
                    .on_pointer_move(move |_| hovered.set_if_modified(true))
                    // The tooltip owns pointer-leave on this rect; use pointer-out for the face.
                    .on_pointer_out(move |_| hovered.set_if_modified(false))
                    .on_press(move |e: Event<PressEventData>| {
                        // A first tap on an unrevealed action belongs to the card.
                        if hidden && matches!(e.data(), PressEventData::Touch(_)) {
                            return;
                        }
                        e.stop_propagation();
                        let _ = RouterContext::get().push(Route::ClusterOverview { cluster_id });
                    })
                    .child(
                        Icon::new(IconType::DotsVertical)
                            .size(if theme.pixel_icons { 26. } else { 18. })
                            .color(colors::fg_primary()),
                    ),
            ),
        )
    }
}

#[derive(PartialEq)]
pub struct ClusterContextMenu {
    pub target: ClusterMenuTarget,
    pub position: State<Option<(f32, f32)>>,
    pub upwards: bool,
}

impl Component for ClusterContextMenu {
    fn render(&self) -> impl IntoElement {
        let mut deleting = use_state(|| false);
        let target = self.target.clone();
        let cluster_id = target.cluster_id;
        let menu = (*self.position.read()).map(|(x, y)| OpenClusterMenu {
            x,
            y,
            target: target.clone(),
            position: self.position,
            upwards: self.upwards,
            deleting,
        });

        let modal = deleting.read().then(|| {
            DeleteInstanceModal::new(cluster_id, target.title.clone(), move |()| {
                deleting.set(false)
            })
            .stay_on_page()
            .into_element()
        });

        rect().maybe_child(menu).maybe_child(modal)
    }
}

#[derive(PartialEq)]
struct OpenClusterMenu {
    x: f32,
    y: f32,
    target: ClusterMenuTarget,
    position: State<Option<(f32, f32)>>,
    upwards: bool,
    deleting: State<bool>,
}

impl Component for OpenClusterMenu {
    fn render(&self) -> impl IntoElement {
        let target = &self.target;
        let cluster_id = target.cluster_id;
        let mut position = self.position;
        let mut deleting = self.deleting;
        let dispatch = use_dispatch();
        let game = use_game_snapshot();
        let launcher = use_launcher();
        let (dir_taken, _) = use_shared_dir_taken(cluster_id);
        let syncing = launch_syncing(&launcher, target.uses_bundles);
        let (_, can_launch) = launch_button_state(&game, cluster_id, syncing, dir_taken);
        let can_delete =
            target.deletable && !game.is_in_use(cluster_id) && !modpack_job_running(cluster_id);

        let mut context = ContextMenu::new(self.x, self.y)
            .title(target.title.clone())
            .on_close(move |()| position.set(None));
        if self.upwards {
            context = context.open_upwards();
        }
        if can_launch {
            context = context
                .action(
                    IconType::Play,
                    t("oneclient.app.launch.launch"),
                    move |()| {
                        dispatch.launch_cluster(cluster_id);
                    },
                )
                .separator();
        }
        context = instance_actions(context, cluster_id, target.mod_tabs);
        if let Some(folder) = target.folder.clone() {
            context = context.action(
                IconType::Folder,
                t("oneclient.components.button.open_folder"),
                move |()| {
                    if crate::utils::create_content_dir(&folder).is_ok() {
                        crate::platform::open_path(&folder.to_string_lossy());
                    }
                },
            );
        }
        if can_delete {
            context = context.separator().danger_action(
                IconType::Trash01,
                t("oneclient.common.delete"),
                move |()| {
                    position.set(None);
                    deleting.set(true);
                },
            );
        }
        context
    }
}
