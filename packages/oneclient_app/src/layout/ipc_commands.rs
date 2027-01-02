use std::cell::Cell;

use freya::prelude::*;
use freya::router::*;

use crate::hooks::use_dispatch;
use crate::platform;
use crate::routes::Route;
use crate::theme;
use oneclient_cli::ipc::{self, Incoming, IpcCommand};

thread_local! {
    /// The open main window's router, `None` while it's closed to the background
    static ROUTER: Cell<Option<RouterContext>> = const { Cell::new(None) };
    /// Logs asked for while the window was closed, opened once it's back
    static PENDING_LOGS: Cell<Option<i64>> = const { Cell::new(None) };
}

/// The open window's router, `None` while the launcher is closed to the background
pub fn window_router() -> Option<RouterContext> {
    ROUTER.get()
}

pub fn use_ipc_commands() {
    let dispatch = use_dispatch();

    use_hook(move || {
        let router = RouterContext::get();
        ROUTER.set(Some(router));
        if let Some(cluster_id) = PENDING_LOGS.take() {
            let _ = router.push(Route::ProcessLogs { cluster_id });
        }

        // The inbox is taken once, the loop is global so the tray and second launches
        // still reach a launcher whose window was closed to the background
        let Some(mut inbox) = ipc::take_inbox() else {
            return;
        };

        spawn_global(async move {
            while let Some(incoming) = inbox.recv().await {
                let command = match incoming {
                    Incoming::Window(command) => command,
                    Incoming::Run(command, out) => {
                        if oneclient_core::relocate::in_progress() {
                            out.fail(
                                "OneClient is moving its data folder, try again once it finishes",
                            );
                            continue;
                        }
                        tokio::spawn(async move {
                            match crate::launcher::state() {
                                Ok(state) => {
                                    let pending =
                                        oneclient_common::paths::data_dir().ok().and_then(|dir| {
                                            oneclient_core::relocate::restart_pending(&state, dir)
                                        });
                                    if let Some(reason) = pending {
                                        out.fail(reason);
                                        return;
                                    }
                                    oneclient_cli::run(
                                        oneclient_cli::Host::Gui,
                                        state,
                                        command,
                                        out,
                                    )
                                    .await;
                                }
                                Err(_) => {
                                    out.fail("OneClient is still starting, try again in a moment")
                                }
                            }
                        });
                        continue;
                    }
                };
                match command {
                    IpcCommand::Focus => platform::focus_window(),
                    IpcCommand::Launch(folder) => {
                        platform::focus_window();
                        if let Some(folder) = oneclient_protocol::launch_folder(&folder) {
                            dispatch.request_launch_by_folder(folder);
                        }
                    }
                    IpcCommand::ImportShare(code) => {
                        platform::focus_window();
                        dispatch.request_share_import(code);
                    }
                    IpcCommand::Theme(id) => {
                        if theme::is_known(&id) {
                            dispatch.edit_settings(|settings| settings.theme = id);
                        }
                    }
                    IpcCommand::Logs => {
                        platform::focus_window();
                        let running = dispatch.station().peek().game.running_clusters().min();
                        if let Some(cluster_id) = running {
                            match ROUTER.get() {
                                Some(router) => crate::routes::push_from_global_task(
                                    &router,
                                    &Route::ProcessLogs { cluster_id },
                                ),
                                None => PENDING_LOGS.set(Some(cluster_id)),
                            }
                        }
                    }
                    IpcCommand::Stop => {
                        let running: Vec<i64> =
                            dispatch.station().peek().game.running_clusters().collect();
                        for cluster_id in running {
                            dispatch.kill_cluster(cluster_id);
                        }
                    }
                    IpcCommand::Refresh => {
                        dispatch.reload_settings();
                        dispatch.resume_imports();
                        spawn_global(crate::hooks::invalidate_after_cli());
                        let cloud = dispatch.clone();
                        spawn_global(async move { cloud.refresh_cloud_sync().await });
                    }
                    IpcCommand::CheckUpdate => {
                        if let Ok(state) = crate::launcher::state() {
                            crate::updater::spawn_update_check(
                                false,
                                state.services.events.clone(),
                            );
                        }
                    }
                    IpcCommand::DeclineTerms => dispatch.decline_tos(),
                    IpcCommand::Close => platform::close(),
                    IpcCommand::Quit => platform::quit(),
                }
            }
        });
    });

    use_drop(|| ROUTER.set(None));
}
