use std::path::PathBuf;

use freya::prelude::*;
use freya::router::{RouterContext, use_route};
use oneclient_common::paths;

use super::ToolButton;
use crate::Route;
use crate::components::{Avatar, ContextMenu, Icon, IconType, LobbyHeroChip};
use crate::hooks::{
    settled_or_loading, try_default_account, use_active_cluster_id, use_browser_type,
    use_chat_allowed, use_chat_unread, use_clusters, use_current_account, use_dispatch,
    use_notifications_snapshot,
};
use crate::i18n::t;
use crate::theme::{self, colors, rounded, text_size};
use crate::utils::default_cluster;
use crate::view::app::CreateInstanceModal;

const ICON_PX: f32 = 18.;
/// Below this width the page buttons keep only their icon
const LABELS_MIN_WIDTH_PX: f32 = 1040.;

#[derive(PartialEq)]
pub struct Navbar;

impl Component for Navbar {
    fn render(&self) -> impl IntoElement {
        let route = use_route::<Route>();
        let browse_target = browse_target();
        let window = Platform::get().current_window();
        let labels = window.root_size.read().width >= LABELS_MIN_WIDTH_PX;
        let mut creating = use_state(|| false);
        let mut folders_at = use_state(|| None::<f32>);
        let mut folders_x = use_state(|| 0f32);

        let page = |icon, text, target: Route, active: bool| {
            ToolButton::new(icon, text)
                .labelled(labels)
                .active(active)
                .on_press(move |_| {
                    if !active {
                        let _ = RouterContext::get().push(target.clone());
                    }
                })
        };

        rect()
            .width(Size::fill())
            .height(Size::px(theme::NAVBAR_HEIGHT_PX))
            .position(Position::new_absolute().top(0.).left(0.))
            .layer(Layer::OverlayLevel(2))
            .horizontal()
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .padding(Gaps::new_symmetric(0., 6.))
            .spacing(2.)
            .background(colors::component_bg())
            .border(
                Border::new()
                    .fill(colors::component_border())
                    .width(BorderWidth {
                        top: 0.,
                        right: 0.,
                        bottom: 1.,
                        left: 0.,
                    }),
            )
            .child(
                ToolButton::new(
                    IconType::Plus,
                    t("oneclient.components.navbar.add_instance"),
                )
                .on_press(move |_| creating.set(true)),
            )
            .child(
                rect()
                    .on_sized(move |event: Event<SizedEventData>| {
                        folders_x.set_if_modified(event.data().area.min_x());
                    })
                    .child(
                        ToolButton::new(IconType::Folder, t("oneclient.components.navbar.folders"))
                            .labelled(labels)
                            .on_press(move |_| folders_at.set(Some(*folders_x.peek()))),
                    ),
            )
            .child(divider())
            .child(page(
                IconType::DotsGrid,
                t("oneclient.components.navbar.instances"),
                Route::Home {},
                matches!(route, Route::Home {} | Route::Clusters {}),
            ))
            .child(
                page(
                    IconType::Globe01,
                    t("oneclient.components.navbar.browse"),
                    browse_target.clone().unwrap_or(Route::Home {}),
                    matches!(
                        route,
                        Route::Browser {
                            pick_cluster: true,
                            ..
                        }
                    ),
                )
                .enabled(browse_target.is_some()),
            )
            .child(page(
                IconType::FaceSmile,
                t("oneclient.components.navbar.wardrobe"),
                Route::Wardrobe {},
                route == Route::Wardrobe {},
            ))
            .child(page(
                IconType::BarChartSquare02,
                t("oneclient.routes.stats"),
                Route::Stats {},
                route == Route::Stats {},
            ))
            .child(page(
                IconType::Settings01,
                t("oneclient.components.navbar.settings"),
                Route::SettingsLauncher {},
                route.is_settings(),
            ))
            .child(rect().width(Size::flex(1.0)))
            .child(LobbyHeroChip)
            .child(NavbarRight { labels })
            .maybe_child(
                (*folders_at.read())
                    .map(|x| folders_menu(x, move |()| folders_at.set(None)).into_element()),
            )
            .maybe_child(
                creating.read().then(|| {
                    CreateInstanceModal::new(move |()| creating.set(false)).into_element()
                }),
            )
    }
}

fn folders_menu(x: f32, on_close: impl Into<EventHandler<()>>) -> ContextMenu {
    let on_close = on_close.into();
    let folders: [(&'static str, Option<PathBuf>); 6] = [
        (
            t("oneclient.components.navbar.folders.data"),
            paths::data_dir().ok().map(PathBuf::from),
        ),
        (
            t("oneclient.components.navbar.folders.instances"),
            paths::clusters_dir().ok(),
        ),
        (
            t("oneclient.components.navbar.folders.shared"),
            paths::shared_minecraft_dir().ok(),
        ),
        (
            t("oneclient.components.navbar.folders.java"),
            paths::java_dir().ok(),
        ),
        (
            t("oneclient.components.navbar.folders.themes"),
            paths::themes_dir().ok(),
        ),
        (
            t("oneclient.components.navbar.folders.logs"),
            paths::logs_dir().ok(),
        ),
    ];

    folders
        .into_iter()
        .filter_map(|(text, folder)| Some((text, folder?)))
        .fold(
            ContextMenu::new(x, theme::NAVBAR_HEIGHT_PX).on_close(on_close.clone()),
            |menu, (text, folder)| {
                let on_close = on_close.clone();
                menu.action(IconType::Folder, text, move |()| {
                    on_close.call(());
                    crate::platform::open_path(&folder.to_string_lossy());
                })
            },
        )
}

fn divider() -> Rect {
    rect()
        .width(Size::px(1.))
        .height(Size::px(22.))
        .margin(Gaps::new_symmetric(0., 4.))
        .background(colors::component_border())
}

/// The active instance, then the most recently played one. Browsing needs one to pick versions for
fn browse_target() -> Option<Route> {
    let clusters = settled_or_loading(&use_clusters()).unwrap_or_default();
    let active = *use_active_cluster_id().read();
    let package_type = use_browser_type().read().clone();

    default_cluster(clusters, active).map(|cluster| Route::Browser {
        cluster_id: cluster.id,
        package_type: crate::view::app::browser::browsable_type(&package_type, &cluster),
        pick_cluster: true,
    })
}

#[derive(PartialEq)]
struct NavbarRight {
    labels: bool,
}

impl Component for NavbarRight {
    fn render(&self) -> impl IntoElement {
        let current_account = use_current_account();
        let dispatch = use_dispatch();
        let unread = use_notifications_snapshot().unread_count();
        let unread_chats = use_chat_unread();
        let chat_allowed = use_chat_allowed();

        let has_account = settled_or_loading(&current_account)
            .is_none_or(|account| account.is_some_and(|account| account.is_microsoft()));
        let account = try_default_account(&current_account);
        let account_name = account.as_ref().map_or_else(
            || t("oneclient.components.navbar.no_account").to_string(),
            |account| account.username.clone(),
        );
        let account_uuid = account
            .map(|account| account.id)
            .unwrap_or_else(uuid::Uuid::nil)
            .to_string();

        let social_dispatch = dispatch.clone();
        let toggle_social = move |_| {
            if crate::view::chat::is_chat_window_open() {
                crate::view::chat::open_chat_window();
            } else {
                social_dispatch.toggle_social();
            }
        };
        let notif_dispatch = dispatch.clone();

        rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(2.)
            .maybe_child(chat_allowed.then(|| {
                ToolButton::new(IconType::Users01, t("oneclient.components.navbar.social"))
                    .labelled(self.labels)
                    .enabled(has_account)
                    .graphic(social_icon(unread_chats))
                    .on_press(toggle_social)
            }))
            .child(
                ToolButton::new(
                    IconType::Bell01,
                    t("oneclient.components.navbar.notifications"),
                )
                .labelled(false)
                .graphic(notification_bell(unread))
                .on_press(move |_| notif_dispatch.toggle_notification_center()),
            )
            .child(divider())
            .child(
                ToolButton::new(IconType::Users01, account_name)
                    .graphic(Avatar::new(account_uuid).size(ICON_PX + 2.))
                    .on_press(move |_| dispatch.toggle_control_center()),
            )
    }
}

fn social_icon(unread: bool) -> impl IntoElement {
    rect()
        .width(Size::px(ICON_PX))
        .height(Size::px(ICON_PX))
        .child(Icon::new(IconType::Users01).size(ICON_PX))
        .maybe_child(unread.then(|| {
            rect()
                .position(Position::new_absolute().top(-2.).right(-2.))
                .width(Size::px(8.))
                .height(Size::px(8.))
                .corner_radius(theme::rounded(4.))
                .background(theme::colors::brand())
                .layer(Layer::Relative(3))
                .into_element()
        }))
}

fn notification_bell(unread: usize) -> impl IntoElement {
    rect()
        .width(Size::px(ICON_PX))
        .height(Size::px(ICON_PX))
        .child(Icon::new(IconType::Bell01).size(ICON_PX))
        .maybe_child((unread > 0).then(|| {
            rect()
                .position(Position::new_absolute().top(-4.).right(-4.))
                .width(Size::px(16.))
                .height(Size::px(16.))
                .corner_radius(rounded(8.))
                .background(theme::colors::danger())
                .layer(Layer::Relative(3))
                .center()
                .child(
                    label()
                        .text(if unread > 9 {
                            "9+".to_string()
                        } else {
                            unread.to_string()
                        })
                        .font_size(text_size(10.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(theme::colors::fg_primary()),
                )
                .into_element()
        }))
}
