use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use freya::prelude::*;
use oneclient_common::Patch;
use oneclient_common::domain::{GameLoader, GraphicsBackend};
use oneclient_core::settings::ProfileUpdate;
use oneclient_core::{
    DetectedExternalTarget, DiagnosticsPhase, DiagnosticsPreflight, DiagnosticsProgress,
    DiagnosticsRunOptions, PassExecutionState, PassProgressEntry,
    apply_diagnostics_graphics_backend_fix, inspect_external_instance_folder,
    preflight_cluster_diagnostics, run_cluster_diagnostics,
};
use oneclient_diagnostics::{
    ApiComparisonScope, BenchmarkMode, BuiltInPassId, CustomPassSpec, GraphicsApiTestToggle,
    PayloadFormat, RamAllocationStatus, WarningSeverity,
};
use tokio::sync::watch;

use crate::components::{
    Button, Dropdown, Icon, IconType, OverlayPopup, ScrollArea, Segment, SegmentedControl,
    Spinner, checkbox_labeled, popup_surface, progress_track, use_popup_intro,
};
use crate::hooks::{use_dispatch, use_game_snapshot};
use crate::launcher::{self, off_ui};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, divider};
use crate::view::app::settings::settings_row;

const MODAL_WIDTH: f32 = 620.;
const MODAL_MAX_HEIGHT_PCT: f32 = 86.;
const MODAL_MAX_HEIGHT_PX: f32 = 740.;

type ActiveRunEntry = (watch::Receiver<DiagnosticsProgress>, watch::Sender<bool>);

fn active_runs() -> &'static Mutex<HashMap<i64, ActiveRunEntry>> {
    static RUNS: OnceLock<Mutex<HashMap<i64, ActiveRunEntry>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_active_run(cluster_id: i64) -> Option<ActiveRunEntry> {
    active_runs()
        .lock()
        .ok()
        .and_then(|map| map.get(&cluster_id).cloned())
}

fn set_active_run(cluster_id: i64, entry: ActiveRunEntry) {
    if let Ok(mut map) = active_runs().lock() {
        map.insert(cluster_id, entry);
    }
}

fn clear_active_run(cluster_id: i64) {
    if let Ok(mut map) = active_runs().lock() {
        map.remove(&cluster_id);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct OpenDiagnostics(pub State<bool>);

#[derive(PartialEq)]
pub struct DiagnosticsSettingsRow {
    pub cluster_id: i64,
}

impl Component for DiagnosticsSettingsRow {
    fn render(&self) -> impl IntoElement {
        let game_active = use_game_snapshot().is_active(self.cluster_id);
        let open_ctx = use_hook(try_consume_context::<OpenDiagnostics>);
        let run_in_progress = get_active_run(self.cluster_id)
            .is_some_and(|(rx, _)| !rx.borrow().phase.is_terminal());

        let button = Button::new()
            .small()
            .secondary()
            .enabled(!game_active || run_in_progress)
            .on_press(move |_| {
                if let Some(mut open) = open_ctx {
                    open.0.set(true);
                }
            })
            .child(Icon::new(IconType::LineChartUp01).size(14.))
            .text(if run_in_progress {
                "View Progress"
            } else {
                "Run Performance Diagnostics"
            });

        settings_row(
            IconType::LineChartUp01,
            "Performance Diagnostics",
            "Run automated multi-pass benchmarks, audit hardware & RAM, inject benchmark world, and upload to mclo.gs.",
            button,
        )
    }
}

#[derive(PartialEq)]
pub struct DiagnosticsModal {
    pub cluster_id: i64,
    pub open: State<bool>,
}

impl Component for DiagnosticsModal {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster_id;
        let mut open = self.open;
        let intro = use_popup_intro();
        let dispatch = use_dispatch();

        let mut preflight = use_state(|| None::<Result<DiagnosticsPreflight, String>>);
        let mode = use_state(|| BenchmarkMode::Standard);
        // Selectable built-in passes when BenchmarkMode::Custom is active
        let defaults = BuiltInPassId::default_custom_selection();
        let custom_current = use_state(|| defaults.contains(&BuiltInPassId::CurrentProfile));
        let custom_external_disabled =
            use_state(|| defaults.contains(&BuiltInPassId::ExternalModsDisabled));
        let custom_safe_mode = use_state(|| defaults.contains(&BuiltInPassId::SafeMode));
        let custom_no_external =
            use_state(|| defaults.contains(&BuiltInPassId::NoExternalOnline));
        let custom_no_hud = use_state(|| defaults.contains(&BuiltInPassId::NoHud));
        let custom_no_qol = use_state(|| defaults.contains(&BuiltInPassId::NoQol));
        let custom_no_utility = use_state(|| defaults.contains(&BuiltInPassId::NoUtility));
        let custom_without_hud = use_state(|| defaults.contains(&BuiltInPassId::WithoutHud));
        let custom_without_polyplus =
            use_state(|| defaults.contains(&BuiltInPassId::WithoutPolyPlus));
        let custom_without_smartsearch =
            use_state(|| defaults.contains(&BuiltInPassId::WithoutSmartSearch));
        // Graphics API testing: false = Off (keep default), true = On (test OpenGL + Vulkan)
        let graphics_api_testing = use_state(|| false);
        // Opt-in privacy & cross-client toggles — all unchecked by default
        let audit_processes = use_state(|| false);
        let include_external_configs = use_state(|| false);
        let run_cross_client = use_state(|| false);
        let selected_external_idx = use_state(|| 0usize);
        let manual_external_targets = use_state(Vec::<DetectedExternalTarget>::new);
        let manual_browse_error = use_state(|| None::<String>);
        let mut progress = use_state(|| {
            get_active_run(cluster_id).map(|(rx, _)| rx.borrow().clone())
        });
        let mut cancel_tx = use_state(|| {
            get_active_run(cluster_id).and_then(|(rx, cancel)| {
                (!rx.borrow().phase.is_terminal()).then_some(cancel)
            })
        });
        let mut copied_again = use_state(|| false);
        let mut ram_fix_applied = use_state(|| false);
        let mut api_fix_applied = use_state(|| false);
        let mut api_fix_busy = use_state(|| false);
        let mut remediation_error = use_state(|| None::<String>);
        let mut stopping = use_state(|| false);
        let mut run_seq = use_state(|| 0u64);
        let mut preflight_seq = use_state(|| 0u64);
        let mut watcher_task = use_state(|| None::<TaskHandle>);

        let preflight_deps = (cluster_id, *preflight_seq.read());
        use_side_effect_with_deps(&preflight_deps, move |&(cid, _)| {
            preflight.set(None);
            spawn(async move {
                let res = match launcher::state() {
                    Ok(state) => off_ui(async move {
                        preflight_cluster_diagnostics(&state, cid)
                            .await
                            .map_err(|err| format!("{err:#}"))
                    })
                    .await,
                    Err(err) => Err(format!("{err:#}")),
                };
                preflight.set(Some(res));
            });
        });

        // Scope the `watch::Receiver` listener to `DiagnosticsModal` (never to an inner `Button`
        // that unmounts when switching from idle -> running!).
        let watcher_deps = (cluster_id, *run_seq.read());
        let watcher_dispatch = dispatch.clone();
        use_side_effect_with_deps(&watcher_deps, move |&(cid, _)| {
            if let Some(prev) = watcher_task.peek().as_ref() {
                prev.cancel();
            }

            let Some((mut rx, cancel)) = get_active_run(cid) else {
                watcher_task.set(None);
                return;
            };

            let snap = rx.borrow_and_update().clone();
            let already_terminal = snap.phase.is_terminal();
            progress.set(Some(snap));

            if already_terminal {
                cancel_tx.set(None);
                stopping.set(false);
                watcher_task.set(None);
                return;
            }

            cancel_tx.set(Some(cancel));
            let notify_dispatch = watcher_dispatch.clone();
            let handle = spawn(async move {
                while rx.changed().await.is_ok() {
                    let snap = rx.borrow_and_update().clone();
                    let terminal = snap.phase.is_terminal();
                    progress.set(Some(snap.clone()));
                    if terminal {
                        cancel_tx.set(None);
                        stopping.set(false);
                        if let Some(outcome) = &snap.publish_outcome
                            && outcome.copied_to_clipboard
                        {
                            notify_dispatch
                                .notify("Copied to Clipboard")
                                .body(format!("Report URL: {}", outcome.upload.url))
                                .info()
                                .icon(IconType::ClipboardCheck)
                                .toast_only()
                                .send();
                        }
                        return;
                    }
                }

                // Safety net if the background sender ever drops without emitting a terminal phase
                let still_non_terminal = progress
                    .peek()
                    .as_ref()
                    .is_some_and(|p| !p.phase.is_terminal());
                if still_non_terminal {
                    let fallback = progress.peek().clone();
                    if let Some(mut fallback) = fallback {
                        fallback.phase = DiagnosticsPhase::Cancelled;
                        fallback.status_message = "Diagnostics stopped.".to_string();
                        progress.set(Some(fallback));
                    }
                    cancel_tx.set(None);
                    stopping.set(false);
                    clear_active_run(cid);
                }
            });
            watcher_task.set(Some(handle));
        });

        let current_progress = progress.read().clone();
        let is_running = current_progress
            .as_ref()
            .is_some_and(|p| !p.phase.is_terminal());
        let is_stopping = *stopping.read();

        let start_diagnostics = move |_| {
            if is_running {
                return;
            }
            copied_again.set(false);
            ram_fix_applied.set(false);
            api_fix_applied.set(false);
            api_fix_busy.set(false);
            remediation_error.set(None);
            stopping.set(false);

            // Maximize and focus OneClient before launching automated benchmark passes
            crate::platform::maximize_and_focus_window();

            let selected_mode = *mode.read();
            let custom_states = [
                custom_current,
                custom_external_disabled,
                custom_safe_mode,
                custom_no_external,
                custom_no_hud,
                custom_no_qol,
                custom_no_utility,
                custom_without_hud,
                custom_without_polyplus,
                custom_without_smartsearch,
            ];
            let custom_passes: Vec<CustomPassSpec> = if selected_mode == BenchmarkMode::Custom {
                BuiltInPassId::all()
                    .iter()
                    .copied()
                    .zip(custom_states)
                    .filter_map(|(pass, st)| (*st.read()).then_some(CustomPassSpec::BuiltIn { pass }))
                    .collect()
            } else {
                Vec::new()
            };
            let selected_api = if *graphics_api_testing.read() {
                GraphicsApiTestToggle::ForceEnableVulkanComparison
            } else {
                GraphicsApiTestToggle::KeepDefault
            };
            let selected_audit_processes = *audit_processes.read();
            let selected_include_external = *include_external_configs.read();
            let selected_run_cross_client = *run_cross_client.read();
            let external_idx = *selected_external_idx.read();
            let manual_targets_snapshot = manual_external_targets.read().clone();
            let (cluster_name, preflight_hardware, selected_external_target) = match preflight
                .read()
                .as_ref()
                .and_then(|res| res.as_ref().ok())
            {
                Some(pre) => {
                    let combined = merge_external_targets(&pre.external_targets, &manual_targets_snapshot);
                    (
                        pre.cluster_name.clone(),
                        Some(pre.environment_audit.hardware.clone()),
                        if selected_run_cross_client {
                            combined
                                .get(external_idx)
                                .or_else(|| combined.first())
                                .cloned()
                        } else {
                            None
                        },
                    )
                }
                None => (format!("Cluster {cluster_id}"), None, None),
            };

            let state = match launcher::state() {
                Ok(state) => state,
                Err(err) => {
                    let mut failed = DiagnosticsProgress::initial(cluster_id, cluster_name);
                    failed.phase = DiagnosticsPhase::Failed;
                    failed.error = Some(format!("{err:#}"));
                    failed.status_message = "Launcher state unavailable.".to_string();
                    progress.set(Some(failed));
                    return;
                }
            };

            let initial = DiagnosticsProgress::initial(cluster_id, cluster_name.clone());
            let (tx, rx) = watch::channel(initial.clone());
            let (cancel_sender, mut cancel_receiver) = watch::channel(false);

            set_active_run(cluster_id, (rx, cancel_sender.clone()));
            cancel_tx.set(Some(cancel_sender));
            progress.set(Some(initial));

            // Spawn directly onto the multi-threaded Tokio runtime (not Freya's component-scoped
            // `spawn`, which gets cancelled when `render_idle_view`'s Button unmounts!).
            tokio::spawn(async move {
                let auth_state = state.clone();
                let auth_fut = async move {
                    let default_acc = auth_state
                        .auth
                        .default_account()
                        .await
                        .map_err(|err| format!("{err:#}"))?
                        .ok_or_else(|| {
                            "Sign in to a Minecraft account before running diagnostics.".to_string()
                        })?;
                    auth_state
                        .auth
                        .account_for_launch(default_acc.id)
                        .await
                        .map_err(|err| format!("{err:#}"))
                };

                let cancel_wait = async {
                    if *cancel_receiver.borrow() {
                        return;
                    }
                    while cancel_receiver.changed().await.is_ok() {
                        if *cancel_receiver.borrow() {
                            return;
                        }
                    }
                    std::future::pending::<()>().await;
                };

                let account_outcome = tokio::select! {
                    biased;
                    () = cancel_wait => None,
                    res = auth_fut => Some(res),
                };

                let account = match account_outcome {
                    None => {
                        let mut cancelled = DiagnosticsProgress::initial(cluster_id, cluster_name);
                        cancelled.phase = DiagnosticsPhase::Cancelled;
                        cancelled.status_message = "Diagnostics cancelled.".to_string();
                        let _ = tx.send(cancelled);
                        return;
                    }
                    Some(Ok(account)) => account,
                    Some(Err(err_msg)) => {
                        let mut failed = DiagnosticsProgress::initial(cluster_id, cluster_name);
                        failed.phase = DiagnosticsPhase::Failed;
                        failed.error = Some(err_msg.clone());
                        failed.status_message = err_msg;
                        let _ = tx.send(failed);
                        return;
                    }
                };

                let options = DiagnosticsRunOptions {
                    mode: selected_mode,
                    custom_passes,
                    api_toggle: selected_api,
                    api_scope: ApiComparisonScope::BaselineOnly,
                    payload_format: PayloadFormat::Markdown,
                    auto_upload: true,
                    copy_to_clipboard: true,
                    audit_processes_and_startup: selected_audit_processes,
                    include_external_launcher_configs: selected_include_external,
                    run_cross_client_benchmark: selected_run_cross_client,
                    selected_external_target,
                    benchmark_world_template: None,
                    preflight_hardware,
                };

                run_cluster_diagnostics(
                    state,
                    cluster_id,
                    account,
                    options,
                    tx,
                    cancel_receiver,
                )
                .await;
            });

            *run_seq.write() += 1;
        };

        let close_handler = move |()| {
            if !is_running {
                if progress
                    .peek()
                    .as_ref()
                    .is_some_and(|p| p.phase.is_terminal())
                {
                    clear_active_run(cluster_id);
                }
                open.set(false);
            }
        };

        let (body, footer): (Element, Element) = match &current_progress {
            None => render_idle_view(
                preflight.read().as_ref(),
                mode,
                [
                    custom_current,
                    custom_external_disabled,
                    custom_safe_mode,
                    custom_no_external,
                    custom_no_hud,
                    custom_no_qol,
                    custom_no_utility,
                    custom_without_hud,
                    custom_without_polyplus,
                    custom_without_smartsearch,
                ],
                graphics_api_testing,
                audit_processes,
                include_external_configs,
                run_cross_client,
                selected_external_idx,
                manual_external_targets,
                manual_browse_error,
                start_diagnostics,
                move |_| open.set(false),
            ),
            Some(p) if !p.phase.is_terminal() => render_running_view(p, is_stopping, move |_| {
                stopping.set(true);
                let current = progress.peek().clone();
                if let Some(mut snap) = current {
                    snap.status_message =
                        "Stopping diagnostics and restoring original cluster state...".to_string();
                    progress.set(Some(snap));
                }

                let sender = cancel_tx
                    .read()
                    .clone()
                    .or_else(|| get_active_run(cluster_id).map(|(_, tx)| tx));

                let delivered = sender.is_some_and(|tx| tx.send(true).is_ok());
                if !delivered {
                    let current = progress.peek().clone();
                    if let Some(mut snap) = current {
                        snap.phase = DiagnosticsPhase::Cancelled;
                        snap.status_message = "Diagnostics cancelled.".to_string();
                        progress.set(Some(snap));
                    }
                    cancel_tx.set(None);
                    stopping.set(false);
                    clear_active_run(cluster_id);
                }
            }),
            Some(p) if p.phase == DiagnosticsPhase::Completed => {
                let copy_url = p.publish_outcome.as_ref().map(|o| o.upload.url.clone());
                let open_url = copy_url.clone();
                let ram_fix_spec = p.remediation.ram_fix.clone();
                let api_fix_spec = p.remediation.graphics_backend_fix.clone();
                let ram_dispatch = dispatch.clone();
                let api_dispatch = dispatch.clone();
                let rem_ui = RemediationUiState {
                    ram_applied: *ram_fix_applied.read(),
                    api_applied: *api_fix_applied.read(),
                    api_busy: *api_fix_busy.read(),
                    error: remediation_error.read().clone(),
                };
                render_completed_view(
                    p,
                    *copied_again.read(),
                    rem_ui,
                    move |_| {
                        let Some(spec) = ram_fix_spec.clone() else {
                            return;
                        };
                        let currently_applied = *ram_fix_applied.peek();
                        let next_patch = if currently_applied {
                            spec.original_cluster_override_mb
                                .map_or(Patch::Clear, Patch::Set)
                        } else {
                            Patch::Set(spec.recommended_mb)
                        };
                        ram_dispatch.update_cluster_profile(
                            cluster_id,
                            ProfileUpdate {
                                mem_max: next_patch,
                                ..Default::default()
                            },
                        );
                        ram_fix_applied.set(!currently_applied);
                        remediation_error.set(None);
                        let body = if currently_applied {
                            format!("Restored Minecraft heap to {} MiB.", spec.current_mb)
                        } else {
                            format!(
                                "Updated cluster heap override to {} MiB.",
                                spec.recommended_mb
                            )
                        };
                        ram_dispatch
                            .notify("Cluster Memory Updated")
                            .body(body)
                            .info()
                            .toast_only()
                            .send();
                    },
                    move |_| {
                        let Some(spec) = api_fix_spec.clone() else {
                            return;
                        };
                        if *api_fix_busy.peek() {
                            return;
                        }
                        let currently_applied = *api_fix_applied.peek();
                        let target_backend = if currently_applied {
                            spec.original_backend
                        } else {
                            spec.recommended_backend
                        };
                        let game_dir = spec.game_dir.clone();
                        let notify_dispatch = api_dispatch.clone();
                        api_fix_busy.set(true);
                        remediation_error.set(None);
                        spawn(async move {
                            let res = match launcher::state() {
                                Ok(state) => off_ui(async move {
                                    apply_diagnostics_graphics_backend_fix(
                                        &state,
                                        cluster_id,
                                        target_backend,
                                    )
                                    .await
                                    .map_err(|err| format!("{err:#}"))
                                })
                                .await,
                                Err(err) => Err(format!("{err:#}")),
                            };
                            api_fix_busy.set(false);
                            match res {
                                Ok(()) => {
                                    notify_dispatch.set_graphics_backend(game_dir, target_backend);
                                    api_fix_applied.set(!currently_applied);
                                    notify_dispatch
                                        .notify("Graphics API Updated")
                                        .body(format!(
                                            "Set preferredGraphicsBackend to {target_backend}."
                                        ))
                                        .info()
                                        .toast_only()
                                        .send();
                                }
                                Err(err_msg) => {
                                    remediation_error.set(Some(err_msg));
                                }
                            }
                        });
                    },
                    move |_| {
                        if let Some(url) = copy_url.clone()
                            && freya::text_edit::Clipboard::set(url).is_ok()
                        {
                            copied_again.set(true);
                        }
                    },
                    move |_| {
                        if let Some(url) = open_url.as_deref() {
                            crate::platform::open_url(url);
                        }
                    },
                    move |_| {
                        clear_active_run(cluster_id);
                        ram_fix_applied.set(false);
                        api_fix_applied.set(false);
                        api_fix_busy.set(false);
                        remediation_error.set(None);
                        progress.set(None);
                        *preflight_seq.write() += 1;
                    },
                    move |_| {
                        clear_active_run(cluster_id);
                        open.set(false);
                    },
                )
            }
            Some(p) => render_terminal_error_view(
                p,
                move |_| {
                    clear_active_run(cluster_id);
                    progress.set(None);
                    *preflight_seq.write() += 1;
                },
                move |_| {
                    clear_active_run(cluster_id);
                    open.set(false);
                },
            ),
        };

        let header = rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(10.)
            .child(
                Icon::new(IconType::LineChartUp01)
                    .size(20.)
                    .color(colors::fg_primary()),
            )
            .child(
                rect().vertical().width(Size::flex(1.0)).child(
                    label()
                        .text("Performance Diagnostics")
                        .font_size(text_size(18.))
                        .font_weight(FontWeight::BOLD)
                        .color(colors::fg_strong()),
                ),
            )
            .child(
                Button::new()
                    .ghost()
                    .icon()
                    .enabled(!is_running)
                    .on_press(move |_| {
                        if !is_running {
                            if progress
                                .peek()
                                .as_ref()
                                .is_some_and(|p| p.phase.is_terminal())
                            {
                                clear_active_run(cluster_id);
                            }
                            open.set(false);
                        }
                    })
                    .child(
                        Icon::new(IconType::XClose)
                            .size(16.)
                            .color(colors::fg_secondary()),
                    ),
            );

        OverlayPopup::new()
            .on_close(close_handler)
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(
                        popup_surface(intro)
                            .width(Size::px(MODAL_WIDTH))
                            .max_width(Size::window_percent(92.))
                            .content(Content::Flex)
                            .height(Size::window_percent(MODAL_MAX_HEIGHT_PCT))
                            .max_height(Size::px(MODAL_MAX_HEIGHT_PX))
                            .overflow(Overflow::Clip)
                            .child(
                                rect()
                                    .width(Size::fill())
                                    .padding(Gaps::new(14., 20., 12., 20.))
                                    .child(header),
                            )
                            .child(divider())
                            .child(
                                ScrollArea::new()
                                    .width(Size::fill())
                                    .height(Size::flex(1.0))
                                    .scrollbar_gutter(true)
                                    .child(
                                        rect()
                                            .vertical()
                                            .width(Size::fill())
                                            .padding(Gaps::new(12., 20., 12., 20.))
                                            .child(body),
                                    ),
                            )
                            .child(divider())
                            .child(
                                rect()
                                    .width(Size::fill())
                                    .padding(Gaps::new(12., 20., 14., 20.))
                                    .child(footer),
                            ),
                    ),
            )
            .into_element()
    }
}

fn normalize_target_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let unified = stripped.replace('\\', "/");
    if cfg!(windows) {
        unified.to_ascii_lowercase()
    } else {
        unified
    }
}

fn same_external_target(a: &DetectedExternalTarget, b: &DetectedExternalTarget) -> bool {
    if a.id == b.id {
        return true;
    }
    let same_dir = normalize_target_path(&a.game_dir) == normalize_target_path(&b.game_dir);
    let same_mods = a.mods_dir_override.as_deref().map(normalize_target_path)
        == b.mods_dir_override.as_deref().map(normalize_target_path);
    same_dir
        && same_mods
        && a.mc_version.eq_ignore_ascii_case(&b.mc_version)
        && a.loader == b.loader
}

fn merge_external_targets(
    detected: &[DetectedExternalTarget],
    manual: &[DetectedExternalTarget],
) -> Vec<DetectedExternalTarget> {
    let mut combined = detected.to_vec();
    for item in manual {
        if !combined
            .iter()
            .any(|existing| same_external_target(existing, item))
        {
            combined.push(item.clone());
        }
    }
    combined
}

#[allow(clippy::too_many_arguments)]
fn render_idle_view(
    preflight: Option<&Result<DiagnosticsPreflight, String>>,
    mode: State<BenchmarkMode>,
    custom_pass_states: [State<bool>; 10],
    graphics_api_testing: State<bool>,
    audit_processes: State<bool>,
    include_external_configs: State<bool>,
    run_cross_client: State<bool>,
    mut selected_external_idx: State<usize>,
    mut manual_external_targets: State<Vec<DetectedExternalTarget>>,
    mut manual_browse_error: State<Option<String>>,
    on_start: impl FnMut(Event<PressEventData>) + 'static,
    on_cancel: impl FnMut(Event<PressEventData>) + 'static,
) -> (Element, Element) {
    let selected_custom_count = custom_pass_states.iter().filter(|s| *s.read()).count();
    let is_custom_mode = *mode.read() == BenchmarkMode::Custom;
    let manual_list_len = manual_external_targets.read().len();
    let has_cross_client_pass = *run_cross_client.read()
        && (manual_list_len > 0
            || preflight
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|pre| !pre.external_targets.is_empty()));
    let custom_empty_blocked = is_custom_mode && selected_custom_count == 0 && !has_cross_client_pass;
    let body = match preflight {
        None => rect()
            .vertical()
            .width(Size::fill())
            .height(Size::px(220.))
            .center()
            .spacing(10.)
            .child(Spinner::new(22.))
            .child(
                label()
                    .text("Auditing hardware, RAM budget, and cluster mods...")
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary()),
            )
            .into_element(),
        Some(Err(err)) => info_card(
            "Preflight Inspection Failed",
            err.clone(),
            Some(colors::danger()),
        ),
        Some(Ok(pre)) => {
            let hw = &pre.environment_audit.hardware;
            let ram = &pre.environment_audit.ram_advice;
            let gpu_label = hw
                .gpus
                .first()
                .map_or_else(|| "Unknown GPU".to_string(), |g| format!("{} ({})", g.name, g.kind));

            let ram_color = match ram.status {
                RamAllocationStatus::Optimal => colors::success(),
                RamAllocationStatus::Excessive => colors::danger(),
                RamAllocationStatus::TooLow | RamAllocationStatus::SubOptimalHigh => {
                    colors::code_warn()
                }
                RamAllocationStatus::Unchecked => colors::fg_secondary(),
            };

            let api_hint = if hw.uses_shared_gpu_memory() {
                "Off keeps the default graphics API. On tests both OpenGL and Vulkan — enabling this adds an extra benchmark pass to the sequence (integrated shared-RAM GPU detected)."
            } else {
                "Off keeps the default graphics API. On tests both OpenGL and Vulkan — enabling this adds an extra benchmark pass to the sequence."
            };

            let manual_snap = manual_external_targets.read().clone();
            let all_external_targets = merge_external_targets(&pre.external_targets, &manual_snap);
            let external_labels: Vec<String> = all_external_targets
                .iter()
                .map(|t| t.display_label())
                .collect();
            let active_external_idx = (*selected_external_idx.read())
                .min(external_labels.len().saturating_sub(1));
            let selected_external_label = external_labels
                .get(active_external_idx)
                .cloned()
                .unwrap_or_else(|| "Select external instance".to_string());
            let show_external_picker = *run_cross_client.read();
            let fallback_mc_ver = pre.mc_version.clone();
            let fallback_loader: GameLoader = pre.loader;
            let detected_snapshot = pre.external_targets.clone();
            let browse_error = manual_browse_error.read().clone();

            rect()
                .vertical()
                .width(Size::fill())
                .spacing(10.)
                .child(
                    card_box(None)
                        .child(section_title("Pre-Launch Environment Audit"))
                        .child(kv_line("Cluster", format!("{} (MC {} · {} · {} enabled mods)", pre.cluster_name, pre.mc_version, pre.loader, pre.mod_count)))
                        .child(kv_line("CPU", hw.cpu.model.clone()))
                        .child(kv_line("GPU", gpu_label))
                        .child(kv_line(
                            "System RAM",
                            format!(
                                "{} MiB usable / {} MiB available",
                                hw.memory.total_usable_mb, hw.memory.available_mb
                            ),
                        ))
                        .child(
                            rect()
                                .horizontal()
                                .width(Size::fill())
                                .cross_align(Alignment::Center)
                                .spacing(6.)
                                .child(
                                    label()
                                        .text(format!(
                                            "Minecraft Heap: {} MiB ({}) · Recommended {} MiB · Safe Cap {} MiB",
                                            pre.configured_ram_mb,
                                            ram.status,
                                            ram.recommended_mb,
                                            ram.max_safe_mb
                                        ))
                                        .font_size(text_size(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .color(ram_color),
                                ),
                        ),
                )
                .child(
                    card_box(None)
                        .child(section_title("Benchmark Sequence Mode"))
                        .child(
                            SegmentedControl::new(mode)
                                .height(34.)
                                .segment(
                                    Segment::new(BenchmarkMode::Standard)
                                        .label("Standard (3-Pass)"),
                                )
                                .segment(
                                    Segment::new(BenchmarkMode::AdvancedDiagnostics)
                                        .label("Advanced (5-Pass)"),
                                )
                                .segment(
                                    Segment::new(BenchmarkMode::Custom).label("Custom"),
                                ),
                        )
                        .child(
                            label()
                                .text(match *mode.read() {
                                    BenchmarkMode::Standard => {
                                        "Pass 1: Current Profile -> Pass 2: External mods disabled -> Pass 3: Safe Mode (Core Performance + deps)."
                                    }
                                    BenchmarkMode::AdvancedDiagnostics => {
                                        "5-pass category isolation: Current -> No External/Online -> No HUD -> No QOL -> No Utility."
                                    }
                                    BenchmarkMode::Custom => {
                                        "Choose any subset of built-in benchmark passes to run in sequence."
                                    }
                                })
                                .font_size(text_size(11.))
                                .color(colors::fg_secondary()),
                        )
                        .maybe_child(is_custom_mode.then(|| {
                            let mut pass_list = rect()
                                .vertical()
                                .width(Size::fill())
                                .padding(Gaps::new(6., 0., 2., 0.))
                                .spacing(6.);
                            for (pass_id, state) in
                                BuiltInPassId::all().iter().copied().zip(custom_pass_states)
                            {
                                pass_list = pass_list.child(checkbox_labeled(
                                    state,
                                    format!("{} — {}", pass_id.label(), pass_id.description()),
                                ));
                            }
                            if custom_empty_blocked {
                                pass_list = pass_list.child(
                                    label()
                                        .text("Select at least one pass (or enable Cross-Client benchmark) to run.")
                                        .font_size(text_size(11.))
                                        .color(colors::code_warn()),
                                );
                            }
                            pass_list.into_element()
                        })),
                )
                .child(
                    card_box(None)
                        .child(section_title("Graphics API Testing"))
                        .child(
                            SegmentedControl::new(graphics_api_testing)
                                .height(34.)
                                .segment(Segment::new(false).label("Off (Default)"))
                                .segment(Segment::new(true).label("On (OpenGL + Vulkan)")),
                        )
                        .child(
                            label()
                                .text(api_hint)
                                .font_size(text_size(11.))
                                .color(colors::fg_secondary()),
                        ),
                )
                .child(
                    card_box(None)
                        .child(section_title("Privacy & Optional Scopes (Opt-In)"))
                        .child(checkbox_labeled(
                            audit_processes,
                            "Audit background processes, startup apps & crash logs",
                        ))
                        .child(
                            label()
                                .text("Audits background apps, Windows startup entries, and recent Windows Event Viewer GPU/OOM crash events to identify bloatware or driver resets. Only opt-in if you are comfortable sharing this information.")
                                .font_size(text_size(11.))
                                .color(colors::fg_secondary()),
                        )
                        .child(checkbox_labeled(
                            include_external_configs,
                            "Include external launcher configs",
                        ))
                        .child(
                            label()
                                .text("Scraps options.txt and culling flags to better diagnose performance differences. Turn on for a better diagnosis. Only opt-in if you are comfortable sharing this information.")
                                .font_size(text_size(11.))
                                .color(colors::fg_secondary()),
                        )
                        .child(checkbox_labeled(
                            run_cross_client,
                            "Run cross-client benchmark",
                        ))
                        .child(
                            label()
                                .text("Turn this on to also benchmark a selected instance from another client.")
                                .font_size(text_size(11.))
                                .color(colors::fg_secondary()),
                        )
                        .maybe_child(show_external_picker.then(|| {
                            let detected_for_browse = detected_snapshot.clone();
                            let on_browse_folder = move |_| {
                                let mc_ver = fallback_mc_ver.clone();
                                let loader = fallback_loader;
                                let detected_for_merge = detected_for_browse.clone();
                                manual_browse_error.set(None);
                                spawn(async move {
                                    let Some(handle) = rfd::AsyncFileDialog::new()
                                        .set_title("Select external Minecraft instance folder")
                                        .pick_folder()
                                        .await
                                    else {
                                        return;
                                    };
                                    let picked = handle.path().to_path_buf();
                                    let res = off_ui(async move {
                                        inspect_external_instance_folder(picked, mc_ver, loader)
                                            .await
                                    })
                                    .await;
                                    match res {
                                        Ok(target) => {
                                            let mut manual_list =
                                                manual_external_targets.peek().clone();
                                            if !detected_for_merge
                                                .iter()
                                                .any(|existing| same_external_target(existing, &target))
                                            {
                                                if let Some(pos) = manual_list
                                                    .iter()
                                                    .position(|t| same_external_target(t, &target))
                                                {
                                                    manual_list[pos] = target.clone();
                                                } else {
                                                    manual_list.push(target.clone());
                                                }
                                                manual_external_targets.set(manual_list.clone());
                                            }
                                            let merged = merge_external_targets(
                                                &detected_for_merge,
                                                &manual_list,
                                            );
                                            let idx = merged
                                                .iter()
                                                .position(|t| same_external_target(t, &target))
                                                .unwrap_or(0);
                                            selected_external_idx.set(idx);
                                        }
                                        Err(err_msg) => {
                                            manual_browse_error.set(Some(err_msg));
                                        }
                                    }
                                });
                            };

                            rect()
                                .vertical()
                                .width(Size::fill())
                                .spacing(6.)
                                .child(
                                    label()
                                        .text("Target external instance (runs in a temporary shadow profile using its own settings & cleans up automatically):")
                                        .font_size(text_size(11.))
                                        .color(colors::fg_secondary()),
                                )
                                .child(if external_labels.is_empty() {
                                    label()
                                        .text("No external client instances were auto-detected. Browse for an instance folder to add one manually.")
                                        .font_size(text_size(11.))
                                        .color(colors::code_warn())
                                        .into_element()
                                } else {
                                    Dropdown::new(selected_external_label, external_labels)
                                        .outlined()
                                        .width(Size::fill())
                                        .height(Size::px(30.))
                                        .on_select(move |idx| selected_external_idx.set(idx))
                                        .into_element()
                                })
                                .child(
                                    rect()
                                        .horizontal()
                                        .width(Size::fill())
                                        .cross_align(Alignment::Center)
                                        .spacing(8.)
                                        .child(
                                            Button::new()
                                                .small()
                                                .secondary()
                                                .on_press(on_browse_folder)
                                                .child(Icon::new(IconType::Folder).size(13.))
                                                .text("Browse Folder..."),
                                        )
                                        .maybe_child(browse_error.map(|err| {
                                            label()
                                                .text(err)
                                                .font_size(text_size(11.))
                                                .color(colors::danger())
                                        })),
                                )
                                .into_element()
                        })),
                )
                .child(info_card(
                    "World Injection & Auto-Load Route",
                    format!(
                        "{}. A disposable benchmark save will be injected into saves/ before launch and cleaned up automatically afterward.",
                        pre.auto_load_route.summary
                    ),
                    None,
                ))
                .child(untouched_input_warning_banner())
                .into_element()
        }
    };

    let can_start = preflight.is_some_and(Result::is_ok) && !custom_empty_blocked;
    let footer = rect()
        .horizontal()
        .width(Size::fill())
        .main_align(Alignment::End)
        .spacing(10.)
        .child(Button::new().secondary().on_press(on_cancel).text("Cancel"))
        .child(
            Button::new()
                .primary()
                .enabled(can_start)
                .on_press(on_start)
                .child(Icon::new(IconType::Play).size(14.))
                .text("Run Performance Diagnostics"),
        )
        .into_element();

    (body, footer)
}

fn render_running_view(
    p: &DiagnosticsProgress,
    is_stopping: bool,
    on_stop: impl FnMut(Event<PressEventData>) + 'static,
) -> (Element, Element) {
    let pct_text = format!("{:.0}%", p.progress_pct.clamp(0.0, 100.0));
    let pass_badge = if p.total_passes > 0 && p.current_pass_index > 0 {
        format!("Pass {}/{}", p.current_pass_index, p.total_passes)
    } else {
        phase_label(p.phase).to_string()
    };

    let mut passes_col = rect().vertical().width(Size::fill()).spacing(8.);
    for entry in &p.pass_statuses {
        passes_col = passes_col.child(pass_row(entry));
    }
    if let Some(plan) = &p.plan {
        for skipped in &plan.skipped_pass_notes {
            passes_col = passes_col.child(
                label()
                    .text(skipped.clone())
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary()),
            );
        }
    }

    let body = rect()
        .vertical()
        .width(Size::fill())
        .spacing(14.)
        .child(untouched_input_warning_banner())
        .child(
            card_box(Some(colors::brand().with_a(120)))
                .child(
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .content(Content::Flex)
                        .cross_align(Alignment::Center)
                        .spacing(10.)
                        .child(Spinner::new(18.))
                        .child(
                            rect().vertical().width(Size::flex(1.0)).child(
                                label()
                                    .text(pass_badge)
                                    .font_size(text_size(14.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .color(colors::fg_strong()),
                            ),
                        )
                        .child(
                            label()
                                .text(pct_text)
                                .font_size(text_size(13.))
                                .font_weight(FontWeight::BOLD)
                                .color(colors::brand()),
                        ),
                )
                .child(progress_track(
                    p.progress_pct,
                    8.,
                    colors::brand(),
                    colors::component_bg(),
                ))
                .child(
                    label()
                        .text(p.status_message.clone())
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary()),
                ),
        )
        .maybe_child(
            p.world_source.as_ref().map(|source| {
                info_card("Benchmark World Injected", source.to_string(), None)
            }),
        )
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(6.)
                .child(section_title("Execution Sequence"))
                .child(passes_col),
        )
        .into_element();

    let footer = rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(10.)
        .child(
            rect().vertical().width(Size::flex(1.0)).child(
                label()
                    .text("Original mods & saves will be restored automatically.")
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary()),
            ),
        )
        .child(
            Button::new()
                .danger()
                .enabled(!is_stopping)
                .on_press(on_stop)
                .child(Icon::new(IconType::Square).size(13.))
                .text(if is_stopping {
                    "Stopping & Restoring..."
                } else {
                    "Stop & Restore"
                }),
        )
        .into_element();

    (body, footer)
}

struct RemediationUiState {
    ram_applied: bool,
    api_applied: bool,
    api_busy: bool,
    error: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn render_completed_view(
    p: &DiagnosticsProgress,
    copied_again: bool,
    rem_ui: RemediationUiState,
    on_toggle_ram_fix: impl FnMut(Event<PressEventData>) + 'static,
    on_toggle_api_fix: impl FnMut(Event<PressEventData>) + 'static,
    on_copy: impl FnMut(Event<PressEventData>) + 'static,
    on_open_url: impl FnMut(Event<PressEventData>) + 'static,
    on_reconfigure: impl FnMut(Event<PressEventData>) + 'static,
    on_done: impl FnMut(Event<PressEventData>) + 'static,
) -> (Element, Element) {
    let outcome = p.publish_outcome.as_ref();
    let url = outcome
        .map(|o| o.upload.url.clone())
        .unwrap_or_else(|| "Local report generated".to_string());
    let copied = copied_again || outcome.is_some_and(|o| o.copied_to_clipboard);

    let banner_title = if copied {
        "Copied to Clipboard"
    } else {
        "Uploaded to mclo.gs"
    };

    let banner_subtitle = if copied {
        "Diagnostic report uploaded to mclo.gs and the share URL is in your clipboard for Support Ops."
    } else {
        outcome
            .and_then(|o| o.clipboard_error.as_deref())
            .unwrap_or("Diagnostic report uploaded successfully.")
    };

    let mut passes_col = rect().vertical().width(Size::fill()).spacing(8.);
    for entry in &p.pass_statuses {
        passes_col = passes_col.child(pass_row(entry));
    }
    if let Some(plan) = &p.plan {
        for skipped in &plan.skipped_pass_notes {
            passes_col = passes_col.child(
                label()
                    .text(skipped.clone())
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary()),
            );
        }
    }

    let body = rect()
        .vertical()
        .width(Size::fill())
        .spacing(14.)
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .padding(Gaps::new_all(14.))
                .spacing(8.)
                .corner_radius(rounded(12.))
                .background(colors::success().with_a(28))
                .border(border_all_color(1., colors::success().with_a(150)))
                .child(
                    rect()
                        .horizontal()
                        .cross_align(Alignment::Center)
                        .spacing(8.)
                        .child(
                            Icon::new(IconType::ClipboardCheck)
                                .size(18.)
                                .color(colors::success()),
                        )
                        .child(
                            label()
                                .text(banner_title)
                                .font_size(text_size(14.))
                                .font_weight(FontWeight::BOLD)
                                .color(colors::fg_strong()),
                        ),
                )
                .child(
                    label()
                        .text(banner_subtitle.to_string())
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary()),
                )
                .child(
                    rect()
                        .width(Size::fill())
                        .padding(Gaps::new_symmetric(8., 12.))
                        .corner_radius(rounded(8.))
                        .background(colors::page())
                        .border(border_all_color(1., colors::component_border()))
                        .child(
                            label()
                                .text(url)
                                .font_size(text_size(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .color(colors::fg_primary()),
                        ),
                ),
        )
        .maybe_child((!p.bottleneck_insights.is_empty()).then(|| {
            let mut summary_col = card_box(None).child(section_title("Automated Diagnosis Summary"));
            for insight in &p.bottleneck_insights {
                let tone = match insight.severity {
                    WarningSeverity::Critical => colors::danger(),
                    WarningSeverity::Warning => colors::code_warn(),
                    WarningSeverity::Info => colors::brand(),
                };
                summary_col = summary_col.child(
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .cross_align(Alignment::Start)
                        .spacing(8.)
                        .child(
                            label()
                                .text(format!("[{}]", insight.severity))
                                .font_size(text_size(11.))
                                .font_weight(FontWeight::BOLD)
                                .color(tone),
                        )
                        .child(
                            rect().vertical().width(Size::flex(1.0)).child(
                                label()
                                    .text(insight.summary.clone())
                                    .font_size(text_size(12.))
                                    .color(colors::fg_primary()),
                            ),
                        ),
                );
            }
            summary_col.into_element()
        }))
        .maybe_child(p.remediation.has_any().then(|| {
            let mut fix_card = card_box(Some(colors::brand().with_a(110)))
                .child(section_title("Recommended Quick Fixes (Opt-In)"));

            if let Some(ram_fix) = &p.remediation.ram_fix {
                let ram_btn_text = if rem_ui.ram_applied {
                    format!("Undo ({} MiB)", ram_fix.current_mb)
                } else {
                    format!("Set to {} MiB", ram_fix.recommended_mb)
                };
                let ram_btn = if rem_ui.ram_applied {
                    Button::new()
                        .small()
                        .secondary()
                        .on_press(on_toggle_ram_fix)
                        .text(ram_btn_text)
                } else {
                    Button::new()
                        .small()
                        .primary()
                        .on_press(on_toggle_ram_fix)
                        .text(ram_btn_text)
                };
                let subtitle = if rem_ui.ram_applied {
                    format!(
                        "Applied: cluster heap override set to {} MiB.",
                        ram_fix.recommended_mb
                    )
                } else {
                    ram_fix.reason.clone()
                };
                fix_card = fix_card.child(
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .content(Content::Flex)
                        .cross_align(Alignment::Center)
                        .spacing(10.)
                        .child(
                            rect()
                                .vertical()
                                .width(Size::flex(1.0))
                                .spacing(2.)
                                .child(
                                    label()
                                        .text(format!(
                                            "Minecraft Heap: {} MiB -> {} MiB",
                                            ram_fix.current_mb, ram_fix.recommended_mb
                                        ))
                                        .font_size(text_size(12.))
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .color(colors::fg_primary()),
                                )
                                .child(
                                    label()
                                        .text(subtitle)
                                        .font_size(text_size(11.))
                                        .color(if rem_ui.ram_applied {
                                            colors::success()
                                        } else {
                                            colors::fg_secondary()
                                        }),
                                ),
                        )
                        .child(ram_btn),
                );
            }

            if let Some(api_fix) = &p.remediation.graphics_backend_fix {
                let api_btn_text = if rem_ui.api_busy {
                    "Applying...".to_string()
                } else if rem_ui.api_applied {
                    format!("Undo ({})", api_fix.original_backend)
                } else {
                    format!("Switch to {}", api_fix.recommended_backend)
                };
                let api_btn = if rem_ui.api_applied {
                    Button::new()
                        .small()
                        .secondary()
                        .enabled(!rem_ui.api_busy)
                        .on_press(on_toggle_api_fix)
                        .text(api_btn_text)
                } else {
                    Button::new()
                        .small()
                        .primary()
                        .enabled(!rem_ui.api_busy)
                        .on_press(on_toggle_api_fix)
                        .text(api_btn_text)
                };
                let subtitle = if rem_ui.api_applied {
                    format!(
                        "Applied: preferredGraphicsBackend set to {}.",
                        api_fix.recommended_backend
                    )
                } else {
                    format!(
                        "{} averaged {:.1} FPS vs {:.1} FPS (+{:.0}%) in native A/B testing.",
                        api_fix.recommended_backend,
                        api_fix.winner_avg_fps,
                        api_fix.baseline_avg_fps,
                        api_fix.gain_pct
                    )
                };
                fix_card = fix_card.child(
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .content(Content::Flex)
                        .cross_align(Alignment::Center)
                        .spacing(10.)
                        .child(
                            rect()
                                .vertical()
                                .width(Size::flex(1.0))
                                .spacing(2.)
                                .child(
                                    label()
                                        .text(format!(
                                            "Graphics API: {} -> {}",
                                            api_fix.original_backend, api_fix.recommended_backend
                                        ))
                                        .font_size(text_size(12.))
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .color(colors::fg_primary()),
                                )
                                .child(
                                    label()
                                        .text(subtitle)
                                        .font_size(text_size(11.))
                                        .color(if rem_ui.api_applied {
                                            colors::success()
                                        } else {
                                            colors::fg_secondary()
                                        }),
                                ),
                        )
                        .child(api_btn),
                );
            }

            if let Some(err) = &rem_ui.error {
                fix_card = fix_card.child(
                    label()
                        .text(err.clone())
                        .font_size(text_size(11.))
                        .color(colors::danger()),
                );
            }

            fix_card.into_element()
        }))
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(6.)
                .child(section_title("Completed Passes"))
                .child(passes_col),
        )
        .into_element();

    let has_url = outcome.is_some();
    let footer = rect()
        .horizontal()
        .width(Size::fill())
        .main_align(Alignment::End)
        .spacing(10.)
        .maybe(has_url, |el| {
            el.child(
                Button::new()
                    .secondary()
                    .on_press(on_copy)
                    .child(Icon::new(IconType::Copy01).size(14.))
                    .text(if copied_again { "Copied!" } else { "Copy URL" }),
            )
            .child(
                Button::new()
                    .secondary()
                    .on_press(on_open_url)
                    .child(Icon::new(IconType::LinkExternal01).size(14.))
                    .text("Open"),
            )
        })
        .child(
            Button::new()
                .secondary()
                .on_press(on_reconfigure)
                .text("Configure Again"),
        )
        .child(Button::new().primary().on_press(on_done).text("Done"))
        .into_element();

    (body, footer)
}

fn render_terminal_error_view(
    p: &DiagnosticsProgress,
    on_back: impl FnMut(Event<PressEventData>) + 'static,
    on_close: impl FnMut(Event<PressEventData>) + 'static,
) -> (Element, Element) {
    let title = if p.phase == DiagnosticsPhase::Cancelled {
        "Diagnostics Cancelled"
    } else {
        "Diagnostics Stopped"
    };
    let tone = if p.phase == DiagnosticsPhase::Cancelled {
        colors::code_warn()
    } else {
        colors::danger()
    };

    let body = rect()
        .vertical()
        .width(Size::fill())
        .spacing(12.)
        .child(info_card(title, p.status_message.clone(), Some(tone)))
        .into_element();

    let footer = rect()
        .horizontal()
        .width(Size::fill())
        .main_align(Alignment::End)
        .spacing(10.)
        .child(
            Button::new()
                .secondary()
                .on_press(on_back)
                .text("Configure Again"),
        )
        .child(Button::new().primary().on_press(on_close).text("Close"))
        .into_element();

    (body, footer)
}

fn pass_row(entry: &PassProgressEntry) -> Element {
    let (status_label, status_color) = match entry.state {
        PassExecutionState::Pending => ("Pending", colors::fg_secondary()),
        PassExecutionState::Preparing => ("Swapping Mods", colors::brand()),
        PassExecutionState::Running => ("Running", colors::brand()),
        PassExecutionState::Completed => ("Completed", colors::success()),
        PassExecutionState::Failed => ("Failed", colors::danger()),
        PassExecutionState::Skipped => ("Skipped", colors::code_warn()),
    };

    let backend_text = match entry.graphics_backend {
        GraphicsBackend::Default => "Default",
        GraphicsBackend::OpenGl => "OpenGL",
        GraphicsBackend::Vulkan => "Vulkan",
    };

    let heading = if entry.label.starts_with("Pass ") {
        entry.label.clone()
    } else {
        format!("{}. {}", entry.index, entry.label)
    };

    let mut parts = vec![
        backend_text.to_string(),
        format!(
            "{} active / {} off",
            entry.enabled_mod_count, entry.disabled_mod_count
        ),
    ];
    match (entry.avg_fps, entry.one_percent_low_fps) {
        (Some(avg), Some(low)) => parts.push(format!("{avg:.1} FPS (1% Low {low:.1})")),
        (Some(avg), None) => parts.push(format!("{avg:.1} FPS")),
        (None, _) => {}
    }
    if let Some(secs) = entry.duration_secs {
        parts.push(format!("{secs}s"));
    }
    if let Some(ref url) = entry.spark_url {
        parts.push(url.clone());
    }
    if let Some(ref log_url) = entry.log_url {
        parts.push(format!("Log: {log_url}"));
    }
    if matches!(
        entry.state,
        PassExecutionState::Failed | PassExecutionState::Skipped
    ) && let Some(ref note) = entry.note
        && !note.trim().is_empty()
    {
        parts.push(note.clone());
    }
    let detail = parts.join(" · ");

    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(10.)
        .padding(Gaps::new_symmetric(10., 12.))
        .corner_radius(rounded(10.))
        .background(colors::page())
        .border(border_all_color(1., colors::component_border()))
        .child(
            rect()
                .vertical()
                .width(Size::flex(1.0))
                .spacing(2.)
                .child(
                    label()
                        .text(heading)
                        .font_size(text_size(12.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(detail)
                        .font_size(text_size(11.))
                        .color(colors::fg_secondary()),
                ),
        )
        .child(
            label()
                .text(status_label)
                .font_size(text_size(11.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(status_color),
        )
        .into_element()
}

fn phase_label(phase: DiagnosticsPhase) -> &'static str {
    match phase {
        DiagnosticsPhase::AuditingEnvironment => "Auditing Environment",
        DiagnosticsPhase::PreparingWorld => "Injecting Benchmark World",
        DiagnosticsPhase::PreparingPass => "Swapping Mods",
        DiagnosticsPhase::LaunchingPass => "Launching Minecraft",
        DiagnosticsPhase::WaitingForGameExit => "Waiting for Exit",
        DiagnosticsPhase::RestoringCluster => "Restoring Cluster",
        DiagnosticsPhase::UploadingReport => "Uploading Report",
        DiagnosticsPhase::Completed => "Completed",
        DiagnosticsPhase::Cancelled => "Cancelled",
        DiagnosticsPhase::Failed => "Failed",
    }
}

fn card_box(border_override: Option<Color>) -> Rect {
    rect()
        .vertical()
        .width(Size::fill())
        .padding(Gaps::new_all(12.))
        .spacing(6.)
        .corner_radius(rounded(12.))
        .background(colors::component_bg())
        .border(border_all_color(
            1.,
            border_override.unwrap_or_else(colors::component_border),
        ))
}

fn untouched_input_warning_banner() -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(8.)
        .padding(Gaps::new_symmetric(10., 12.))
        .corner_radius(rounded(10.))
        .background(colors::code_warn().with_a(28))
        .border(border_all_color(1., colors::code_warn().with_a(160)))
        .child(
            rect().vertical().width(Size::flex(1.0)).child(
                label()
                    .text("! Please leave your mouse and keyboard untouched during the benchmark for best results. !")
                    .font_size(text_size(12.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .color(colors::code_warn()),
            ),
        )
        .into_element()
}

fn info_card(title: &str, body: String, accent: Option<Color>) -> Element {
    card_box(accent.map(|c| c.with_a(140)))
        .child(section_title(title))
        .child(
            label()
                .text(body)
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

fn section_title(title: &str) -> Element {
    label()
        .text(title.to_string())
        .font_size(text_size(13.))
        .font_weight(FontWeight::SEMI_BOLD)
        .color(colors::fg_strong())
        .into_element()
}

fn kv_line(key: &str, value: String) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .spacing(6.)
        .child(
            label()
                .text(format!("{key}:"))
                .font_size(text_size(12.))
                .font_weight(FontWeight::MEDIUM)
                .color(colors::fg_secondary()),
        )
        .child(
            rect().vertical().width(Size::flex(1.0)).child(
                label()
                    .text(value)
                    .font_size(text_size(12.))
                    .color(colors::fg_primary()),
            ),
        )
        .into_element()
}
