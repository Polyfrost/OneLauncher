use freya::prelude::*;
use freya::query::QueryStateData;
use freya::router::*;

use crate::Route;
use crate::components::Button;
use crate::components::{
    AppNavbar, CodeBlock, CrashDialog, FileDropOverlay, Icon, IconType, OverlayPopup, accept_drop,
    copy_button, use_provide_lobby,
};
use crate::i18n::{t, tf};
use crate::layout::AnimatedAppOutlet;
use oneclient_db::models::ClusterId;

use crate::components::upload_mclogs::use_mclogs_feedback;
use crate::hooks::{
    ActiveClusterState, BROWSER_COMPAT_DEFAULT, BrowserCompatState, BrowserStateStore,
    BrowserTypeState, DataPackWorldState, settled_or_loading, use_clusters, use_current_account,
    use_dispatch, use_game_snapshot, use_launcher, use_provide_active_cluster,
    use_provide_browser_compat, use_provide_browser_state, use_provide_browser_type,
    use_provide_datapack_world, use_splash, use_upload_log,
};
use crate::theme::{colors, rounded, text_size};
use oneclient_events::LaunchStage;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(PartialEq)]
pub struct AppShell;

impl Component for AppShell {
    fn render(&self) -> impl IntoElement {
        let active_cluster = use_state(|| None::<ClusterId>);
        use_provide_active_cluster(ActiveClusterState(active_cluster));
        use_provide_lobby();
        use_release_splash();

        let browser_compat = use_state(|| BROWSER_COMPAT_DEFAULT);
        use_provide_browser_compat(BrowserCompatState(browser_compat));

        let browser_state = use_state(HashMap::new);
        use_provide_browser_state(BrowserStateStore(browser_state));

        let browser_type = use_state(|| "mod".to_string());
        use_provide_browser_type(BrowserTypeState(browser_type));

        let datapack_world = use_state(HashMap::new);
        use_provide_datapack_world(DataPackWorldState(datapack_world));

        let mclogs_feedback = use_mclogs_feedback(use_upload_log());

        let dispatch = use_dispatch();
        if let Some(account) = settled_or_loading(&use_current_account()) {
            dispatch.sync_chat_owner(account.as_ref());
        }

        // `FileDrop` bubbles so anything a drop zone doesn't `stop_propagation()` lands here
        let mut drop_hovering = use_state(|| false);
        let drop_pending = use_state(Vec::<PathBuf>::new);
        let dropped_modpacks = use_state(Vec::<PathBuf>::new);

        let game = use_game_snapshot();

        let running_cluster = game
            .stages
            .iter()
            .find(|(_, s)| **s == LaunchStage::Running)
            .map(|(id, _)| *id);

        // Peeked so turning the setting back on mid-game doesn't yank the view
        let station = use_dispatch().station();
        use_side_effect_with_deps(&running_cluster, move |running| {
            let open_log = station.peek().settings.settings.open_game_log_on_launch;
            if let Some(cluster_id) = *running
                && open_log
            {
                spawn(async move {
                    let _ = RouterContext::get().push(Route::ProcessLogs { cluster_id });
                });
            }
        });

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .color(colors::fg_primary())
            .background(colors::page())
            .overflow(Overflow::Clip)
            .on_global_file_hover({
                let dispatch = dispatch.clone();
                move |_| {
                    dispatch.close_notification_center();
                    drop_hovering.set(true);
                }
            })
            .on_global_file_hover_cancelled(move |_| drop_hovering.set(false))
            .on_file_drop(move |e: Event<FileEventData>| {
                dispatch.close_notification_center();
                drop_hovering.set(false);
                accept_drop(&e.file_paths, drop_pending, dropped_modpacks);
            })
            .child(AppNavbar)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .child(AnimatedRouter::<Route>::new(AnimatedAppOutlet)),
            )
            .child(FileDropOverlay {
                hovering: drop_hovering,
                pending: drop_pending,
                modpacks: dropped_modpacks,
            })
            .maybe_child(
                game.error
                    .clone()
                    .map(|message| LaunchErrorDialog { message }.into_element()),
            )
            .maybe_child(
                game.current_crash()
                    .filter(|_| game.error.is_none())
                    .map(|crash| CrashDialog { crash }.into_element()),
            )
            .maybe_child(mclogs_feedback)
    }
}

#[derive(PartialEq)]
struct LaunchErrorDialog {
    message: String,
}

impl Component for LaunchErrorDialog {
    fn render(&self) -> impl IntoElement {
        let dispatch = crate::hooks::use_dispatch();
        let close = dispatch.clone();
        let outside_close = dispatch.clone();
        let copy_dispatch = dispatch.clone();
        OverlayPopup::new()
            .on_close(move |_| close.dismiss_game_error())
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .on_press(move |_| outside_close.dismiss_game_error())
                    .child(
                        rect()
                            .vertical()
                            .width(Size::px(560.))
                            .background(colors::page_elevated())
                            .corner_radius(rounded(16.))
                            .padding(Gaps::new_all(24.))
                            .spacing(16.)
                            .border(crate::ui::border_all_color(1., colors::component_border()))
                            .on_press(|e: Event<PressEventData>| e.stop_propagation())
                            .child(
                                rect()
                                    .horizontal()
                                    .cross_align(Alignment::Center)
                                    .spacing(10.)
                                    .child(
                                        Icon::new(IconType::AlertTriangle)
                                            .size(20.)
                                            .color(colors::danger()),
                                    )
                                    .child(
                                        label()
                                            .text(t("oneclient.layout.game_error.title"))
                                            .font_size(text_size(18.))
                                            .font_weight(FontWeight::SEMI_BOLD)
                                            .color(colors::fg_primary()),
                                    ),
                            )
                            .child(
                                label()
                                    .text(t("oneclient.layout.game_error.description"))
                                    .font_size(text_size(13.))
                                    .color(colors::fg_secondary()),
                            )
                            .child(
                                CodeBlock::new(self.message.clone())
                                    .background(colors::page())
                                    .height(260.),
                            )
                            .child(
                                rect()
                                    .horizontal()
                                    .width(Size::fill())
                                    .main_align(Alignment::End)
                                    .spacing(10.)
                                    .child(copy_button(
                                        self.message.clone(),
                                        t("oneclient.layout.game_error.copied"),
                                        copy_dispatch,
                                    ))
                                    .child(
                                        Button::new()
                                            .primary()
                                            .on_press(move |_| dispatch.dismiss_game_error())
                                            .text(t("oneclient.common.close")),
                                    ),
                            ),
                    ),
            )
    }
}

/// Lifts the startup curtain once the instance list has something to show
fn use_release_splash() {
    let clusters_query = use_clusters();
    let launcher = use_launcher();
    let splash = use_splash();

    let clusters_settled = matches!(
        &*clusters_query.read().state(),
        QueryStateData::Settled { .. }
    );
    let home_ready = clusters_settled && !launcher.fetching;
    use_side_effect_with_deps(&home_ready, move |&ready| {
        if ready {
            let mut flag = splash.home_ready;
            flag.set_if_modified(true);
        }
    });
}

pub(crate) fn navigate_back(at_home: bool) {
    let router = RouterContext::get();
    if router.can_go_back() {
        router.go_back();
    } else if !at_home {
        let _ = router.push(Route::Home {});
    }
}

pub(crate) fn back_button(destination: &str) -> impl IntoElement {
    Button::new()
        .ghost()
        .small()
        .on_press(|_| {
            // Only rendered off home so the history-empty fallback is reachable
            navigate_back(false);
        })
        .margin(Gaps::new(6., 0., 0., 8.))
        .child(Icon::new(IconType::ArrowLeft).size(12.))
        .text(tf("oneclient.layout.back_to", &[&destination]))
}
