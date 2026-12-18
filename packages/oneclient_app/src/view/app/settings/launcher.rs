use std::path::{Path, PathBuf};

use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::relocate::RelocationPlan;
use oneclient_core::settings::{LaunchBehaviour, LauncherSettings, data_dir};
use oneclient_core::storage::format_bytes;

use super::{resettable, section_header, settings_page, settings_row};
use crate::Route;
use crate::ads::Regulation;
use crate::components::{
    Button, Dropdown, Icon, IconType, OverlayPopup, onedrive_warning, open_folder_button, toggle,
    toggle_controlled,
};
use crate::hooks::{
    Actions, DiscardLeftoversKeys, mutation_error, mutation_is_running, try_leftovers,
    use_cloud_sync, use_discard_leftovers, use_dispatch, use_launcher, use_leftovers,
    use_settings_snapshot,
};
use crate::i18n::{t, tf};
use crate::layout::{SearchItem, replace_route};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, note, path_block};

#[derive(PartialEq)]
pub struct SettingsLauncher;

impl Component for SettingsLauncher {
    fn render(&self) -> impl IntoElement {
        let settings = use_settings_snapshot().settings;
        let defaults = LauncherSettings::default();
        let dispatch = use_dispatch();
        let ads_dispatch = dispatch.clone();

        let discord_rpc = use_state({
            let v = settings.discord_enabled;
            move || v
        });

        let crash_reporting = use_state({
            let v = settings.crash_reporting;
            move || v
        });

        let start_maximized = use_state({
            let v = settings.start_maximized;
            move || v
        });

        let run_in_background = use_state({
            let v = settings.run_in_background;
            move || v
        });

        let show_tray_icon = use_state({
            let v = settings.show_tray_icon;
            move || v
        });

        let launch_behaviour = use_state({
            let v = settings.launch_behaviour;
            move || v
        });

        let open_game_log = use_state({
            let v = settings.open_game_log_on_launch;
            move || v
        });

        let synced_any = !use_cloud_sync().statuses.is_empty();
        let cloud_sync = use_state({
            let v = settings.cloud_sync.unwrap_or(synced_any);
            move || v
        });

        let mut cloud_first = use_state(|| true);
        let cloud_dispatch = dispatch.clone();
        use_side_effect(move || {
            let on = *cloud_sync.read();
            if *cloud_first.peek() {
                cloud_first.set(false);
                return;
            }
            cloud_dispatch.edit_settings(|next| next.cloud_sync = Some(on));
            if on {
                cloud_dispatch.sync_everything_now();
            }
        });

        let mut first = use_state(|| true);
        use_side_effect(move || {
            let discord = *discord_rpc.read();
            let crash = *crash_reporting.read();
            let maximized = *start_maximized.read();
            let background = *run_in_background.read();
            let tray = *show_tray_icon.read();
            let behaviour = *launch_behaviour.read();
            let game_log = *open_game_log.read();
            if *first.peek() {
                first.set(false);
                return;
            }
            dispatch.edit_settings(|next| {
                next.discord_enabled = discord;
                next.crash_reporting = crash;
                next.start_maximized = maximized;
                next.run_in_background = background;
                next.show_tray_icon = tray;
                next.launch_behaviour = behaviour;
                next.open_game_log_on_launch = game_log;
            });
        });

        // The only way back for someone who declined during onboarding
        let consent_summary = if settings.declined_tos {
            t("oneclient.settings.launcher.terms.declined")
        } else {
            t("oneclient.settings.launcher.terms.accepted")
        };
        let review_terms = Button::new()
            .secondary()
            .small()
            .on_press(|_| {
                let _ = RouterContext::get().replace(Route::OnboardingTerms {});
            })
            .text(t("oneclient.settings.launcher.terms.review"));

        let regulation = crate::ads::use_ad_status().regulation;
        let choices_title = if regulation == Regulation::Gpp {
            t("oneclient.settings.launcher.privacy_choices.us_title")
        } else {
            t("oneclient.settings.launcher.privacy_choices.title")
        };
        let choices_summary = if regulation == Regulation::None {
            t("oneclient.settings.launcher.privacy_choices.unavailable")
        } else {
            t("oneclient.settings.launcher.privacy_choices.description")
        };
        let privacy_choices = Button::new()
            .secondary()
            .small()
            .on_press(|_| crate::ads::open_privacy_choices())
            .text(t("oneclient.settings.launcher.privacy_choices.open"));
        let accepted_ads = settings.accepted_ads;
        let ads_toggle = toggle_controlled(
            accepted_ads,
            (move |()| {
                ads_dispatch.edit_settings(|next| next.accepted_ads = !accepted_ads);
            })
            .into(),
        )
        .disabled(settings.accepted_tos_version == 0);

        settings_page()
            .child(section_header(t(
                "oneclient.settings.launcher.section.general",
            )))
            .child(settings_row(
                IconType::Link03,
                t("oneclient.settings.launcher.discord_rpc.title"),
                t("oneclient.settings.launcher.discord_rpc.description"),
                resettable(toggle(discord_rpc), discord_rpc, defaults.discord_enabled),
            ))
            .child(settings_row(
                IconType::DownloadCloud02,
                t("oneclient.settings.launcher.cloud_sync.title"),
                t("oneclient.settings.launcher.cloud_sync.description"),
                resettable(
                    toggle(cloud_sync),
                    cloud_sync,
                    defaults.cloud_sync.unwrap_or(false),
                ),
            ))
            .child(settings_row(
                IconType::AlertTriangle,
                t("oneclient.settings.launcher.crash_reporting.title"),
                t("oneclient.settings.launcher.crash_reporting.description"),
                resettable(
                    toggle(crash_reporting),
                    crash_reporting,
                    defaults.crash_reporting,
                ),
            ))
            .child(settings_row(
                IconType::Maximize01,
                t("oneclient.settings.launcher.start_maximized.title"),
                t("oneclient.settings.launcher.start_maximized.description"),
                resettable(
                    toggle(start_maximized),
                    start_maximized,
                    defaults.start_maximized,
                ),
            ))
            .child(settings_row(
                IconType::File02,
                t("oneclient.settings.launcher.terms.title"),
                consent_summary,
                review_terms,
            ))
            .maybe_child(cfg!(windows).then(|| {
                settings_row(
                    IconType::Eye,
                    t("oneclient.settings.launcher.ads.title"),
                    t("oneclient.settings.launcher.ads.description"),
                    ads_toggle,
                )
            }))
            .maybe_child(cfg!(windows).then(|| {
                settings_row(
                    IconType::Eye,
                    choices_title,
                    choices_summary,
                    privacy_choices,
                )
            }))
            .child(section_header(t(
                "oneclient.settings.launcher.section.system",
            )))
            .child(settings_row(
                IconType::Eye,
                t("oneclient.settings.launcher.launch_behaviour.title"),
                t("oneclient.settings.launcher.launch_behaviour.description"),
                resettable(
                    launch_behaviour_field(launch_behaviour),
                    launch_behaviour,
                    defaults.launch_behaviour,
                ),
            ))
            .child(settings_row(
                IconType::Terminal,
                t("oneclient.settings.launcher.open_game_log.title"),
                t("oneclient.settings.launcher.open_game_log.description"),
                resettable(
                    toggle(open_game_log),
                    open_game_log,
                    defaults.open_game_log_on_launch,
                ),
            ))
            .child(settings_row(
                IconType::Moon01,
                t("oneclient.settings.launcher.close_behaviour.title"),
                t("oneclient.settings.launcher.close_behaviour.description"),
                resettable(
                    close_behaviour_field(run_in_background),
                    run_in_background,
                    defaults.run_in_background,
                ),
            ))
            .child(settings_row(
                IconType::LayoutTop,
                t("oneclient.settings.launcher.tray_icon.title"),
                t("oneclient.settings.launcher.tray_icon.description"),
                resettable(
                    toggle(show_tray_icon),
                    show_tray_icon,
                    defaults.show_tray_icon,
                ),
            ))
            .child(section_header(t(
                "oneclient.settings.launcher.section.folders",
            )))
            .child(DataFolder.into_element())
            .into_element()
    }
}

fn launch_behaviour_field(mut selected: State<LaunchBehaviour>) -> impl IntoElement {
    let options: Vec<String> = LaunchBehaviour::ALL
        .iter()
        .map(|behaviour| behaviour.label().to_string())
        .collect();

    Dropdown::new(selected.read().label(), options)
        .width(Size::px(220.))
        .height(Size::px(34.))
        .on_select(move |idx: usize| {
            if let Some(behaviour) = LaunchBehaviour::ALL.get(idx).copied() {
                selected.set(behaviour);
            }
        })
}

/// Backed by `run_in_background` so existing settings files carry over unchanged
fn close_behaviour_field(mut background: State<bool>) -> impl IntoElement {
    let exit = t("oneclient.settings.launcher.close_behaviour.exit");
    let to_background = t("oneclient.settings.launcher.close_behaviour.background");
    let current = if *background.read() {
        to_background
    } else {
        exit
    };

    Dropdown::new(current, vec![exit.to_string(), to_background.to_string()])
        .width(Size::px(220.))
        .height(Size::px(34.))
        .on_select(move |idx: usize| background.set(idx == 1))
}

#[derive(PartialEq)]
struct DataFolder;

impl Component for DataFolder {
    fn render(&self) -> impl IntoElement {
        let discard = use_discard_leftovers();
        let leftovers_query = use_leftovers();
        let data_dir = use_launcher().data_dir;
        let actions = use_dispatch();

        let pending = use_state(|| None::<RelocationPlan>);
        let onedrive = use_state(|| None::<RelocationPlan>);
        let error = use_state(|| None::<String>);
        let checking = use_state(|| false);

        let checking_now = *checking.read();

        let change = Button::new()
            .secondary()
            .small()
            .disabled(checking_now)
            .on_press(move |_| browse(pending, onedrive, error, checking))
            .text(if checking_now {
                t("oneclient.settings.launcher.data_folder.checking")
            } else {
                t("oneclient.settings.launcher.data_folder.change")
            });

        let mut buttons = Vec::new();

        if !data_dir::is_default(Path::new(&data_dir)) {
            buttons.push(
                Button::new()
                    .secondary()
                    .small()
                    .disabled(checking_now)
                    .on_press(move |_| plan(pending, onedrive, error, checking, Source::Default))
                    .text(t("oneclient.common.reset")),
            );
        }

        buttons.push(change);

        let mut section = rect()
            .vertical()
            .width(Size::fill())
            .spacing(4.)
            .child(settings_row(
                IconType::Folder,
                t("oneclient.settings.launcher.data_folder.title"),
                data_dir.clone(),
                row_actions(PathBuf::from(data_dir), buttons),
            ));

        if let Some(message) = error.read().clone() {
            section = section.child(note(message, colors::danger()));
        }

        if let Some(left) = try_leftovers(&leftovers_query) {
            let clearing = mutation_is_running(&discard);

            let remove = Button::new()
                .danger()
                .small()
                .disabled(clearing)
                .on_press(move |_| {
                    discard.mutate(DiscardLeftoversKeys);
                })
                .text(if clearing {
                    t("oneclient.settings.launcher.leftovers.removing")
                } else {
                    t("oneclient.common.remove")
                });

            section = section.child(settings_row(
                IconType::Database01,
                t("oneclient.settings.launcher.leftovers.title"),
                tf(
                    "oneclient.settings.launcher.leftovers.description",
                    &[&format_bytes(left.bytes), &left.path.display()],
                ),
                row_actions(left.path, vec![remove]),
            ));
        }

        if let Some(message) = mutation_error(&discard) {
            section = section.child(note(message, colors::danger()));
        }

        if let Some(planned) = pending.read().clone() {
            section = section.child(confirm_move(planned, pending, actions));
        }

        if let Some(flagged) = onedrive.read().clone() {
            let mut dismiss = onedrive;
            let mut back = onedrive;
            let mut proceed = onedrive;
            let mut confirm = pending;
            section = section.child(onedrive_warning(
                &flagged.to,
                move |()| dismiss.set(None),
                move |()| {
                    back.set(None);
                    browse(pending, onedrive, error, checking);
                },
                move |()| confirm.set(proceed.write().take()),
            ));
        }

        section.into_element()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Picked,
    Default,
}

fn browse(
    pending: State<Option<RelocationPlan>>,
    onedrive: State<Option<RelocationPlan>>,
    error: State<Option<String>>,
    checking: State<bool>,
) {
    plan(pending, onedrive, error, checking, Source::Picked);
}

fn plan(
    mut pending: State<Option<RelocationPlan>>,
    mut onedrive: State<Option<RelocationPlan>>,
    mut error: State<Option<String>>,
    mut checking: State<bool>,
    source: Source,
) {
    if *checking.peek() {
        return;
    }

    spawn(async move {
        let picked = match source {
            Source::Picked => {
                let mut dialog = rfd::AsyncFileDialog::new()
                    .set_title(t("oneclient.settings.launcher.data_folder.picker_title"));

                if let Some(start) = oneclient_common::paths::picker_start_dir() {
                    dialog = dialog.set_directory(start);
                }

                let Some(handle) = dialog.pick_folder().await else {
                    return;
                };

                Some(handle.path().to_path_buf())
            }
            Source::Default => None,
        };

        checking.set(true);
        error.set(None);

        match crate::launcher::off_ui(async move { plan_move(picked.as_deref()).await }).await {
            Ok(planned) if data_dir::in_onedrive(&planned.to) => onedrive.set(Some(planned)),
            Ok(planned) => pending.set(Some(planned)),
            Err(message) => error.set(Some(message)),
        }

        checking.set(false);
    });
}

async fn plan_move(picked: Option<&Path>) -> Result<RelocationPlan, String> {
    let state = crate::launcher::state().map_err(|err| err.to_string())?;

    match picked {
        Some(picked) => oneclient_core::relocate::plan(&state, picked).await,
        None => oneclient_core::relocate::plan_default(&state).await,
    }
}

fn row_actions(folder: PathBuf, actions: Vec<Button>) -> impl IntoElement {
    let mut row = rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(8.)
        .child(open_folder_button(folder));

    for action in actions {
        row = row.child(action);
    }

    row
}

fn confirm_move(
    planned: RelocationPlan,
    mut pending: State<Option<RelocationPlan>>,
    actions: Actions,
) -> Element {
    let start = planned.clone();

    let free_after = planned
        .available
        .map(|available| available.saturating_sub(planned.bytes));

    let mut card = rect()
        .vertical()
        .width(Size::px(460.))
        .max_width(crate::ui::app_width_percent(90.))
        .spacing(14.)
        .padding(Gaps::new_all(20.))
        .corner_radius(rounded(14.))
        .background(colors::page_elevated())
        .border(border_all_color(1., colors::component_border()))
        .child(
            rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(10.)
                .child(Icon::new(IconType::FolderDownload).size(20.))
                .child(
                    label()
                        .text(t("oneclient.settings.launcher.move.title"))
                        .font_size(text_size(16.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                ),
        )
        .child(path_block(
            t("oneclient.settings.launcher.move.from"),
            &planned.from,
        ))
        .child(path_block(
            t("oneclient.settings.launcher.move.to"),
            &planned.to,
        ))
        .child(
            label()
                .text(match free_after {
                    Some(free) => tf(
                        "oneclient.settings.launcher.move.size_with_free",
                        &[&format_bytes(planned.bytes), &format_bytes(free)],
                    ),
                    None => tf(
                        "oneclient.settings.launcher.move.size",
                        &[&format_bytes(planned.bytes)],
                    ),
                })
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        );

    if let Some(warning) = planned.warning.clone() {
        card = card.child(note(warning, colors::code_warn()));
    }

    card = card
        .child(
            label()
                .text(t("oneclient.settings.launcher.move.explanation"))
                .font_size(text_size(12.))
                .max_lines(4)
                .color(colors::fg_secondary()),
        )
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .main_align(Alignment::End)
                .spacing(8.)
                .child(
                    Button::new()
                        .secondary()
                        .on_press(move |_| pending.set(None))
                        .text(t("oneclient.common.cancel")),
                )
                .child(
                    Button::new()
                        .primary()
                        .on_press(move |_| {
                            actions.relocate(start.clone());
                            pending.set(None);
                            replace_route(Route::Relocating {});
                        })
                        .text(t("oneclient.settings.launcher.move.confirm")),
                ),
        );

    OverlayPopup::new()
        .on_close(move |_| pending.set(None))
        .child(
            rect()
                .width(crate::ui::app_width())
                .height(Size::window_percent(100.))
                .center()
                .child(card),
        )
        .into_element()
}

inventory::submit! {
    SearchItem {
        id: "launcher.discord_rpc",
        icon: IconType::Link03,
        title: "oneclient.settings.launcher.discord_rpc.title",
        description: "oneclient.settings.launcher.discord_rpc.description",
        keywords: &["discord", "rpc", "rich presence"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.cloud_sync",
        icon: IconType::DownloadCloud02,
        title: "oneclient.settings.launcher.cloud_sync.title",
        description: "oneclient.settings.launcher.cloud_sync.description",
        keywords: &["cloud", "sync", "backup", "devices", "computers"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.folder",
        icon: IconType::Folder,
        title: "oneclient.settings.launcher.data_folder.title",
        description: "oneclient.layout.search.launcher.folder.description",
        keywords: &[
            "data dir",
            "directory",
            "folder",
            "open",
            "move",
            "change",
            "relocate",
            "location",
            "drive",
            "disk",
        ],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.crash_reporting",
        icon: IconType::AlertTriangle,
        title: "oneclient.settings.launcher.crash_reporting.title",
        description: "oneclient.settings.launcher.crash_reporting.description",
        keywords: &["crash", "report", "sentry", "telemetry", "errors"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.start_maximized",
        icon: IconType::Maximize01,
        title: "oneclient.settings.launcher.start_maximized.title",
        description: "oneclient.settings.launcher.start_maximized.description",
        keywords: &["maximized", "window", "fullscreen", "startup"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.terms",
        icon: IconType::File02,
        title: "oneclient.settings.launcher.terms.title",
        description: "oneclient.layout.search.launcher.terms.description",
        keywords: &["terms", "privacy", "tos", "policy", "consent"],
        route: Route::SettingsLauncher {},
    }
}

#[cfg(windows)]
inventory::submit! {
    SearchItem {
        id: "launcher.ads",
        icon: IconType::Eye,
        title: "oneclient.settings.launcher.ads.title",
        description: "oneclient.settings.launcher.ads.description",
        keywords: &["ads", "advertising", "consent", "privacy"],
        route: Route::SettingsLauncher {},
    }
}

#[cfg(windows)]
inventory::submit! {
    SearchItem {
        id: "launcher.privacy_choices",
        icon: IconType::Eye,
        title: "oneclient.settings.launcher.privacy_choices.title",
        description: "oneclient.settings.launcher.privacy_choices.description",
        keywords: &["privacy", "ads", "consent", "cookies", "do not sell"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.launch_behaviour",
        icon: IconType::Eye,
        title: "oneclient.settings.launcher.launch_behaviour.title",
        description: "oneclient.settings.launcher.launch_behaviour.description",
        keywords: &["while playing", "hide", "close", "minimize", "launch behaviour", "launch behavior"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.open_game_log",
        icon: IconType::Terminal,
        title: "oneclient.settings.launcher.open_game_log.title",
        description: "oneclient.settings.launcher.open_game_log.description",
        keywords: &["log", "console", "output", "game log"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.close_behaviour",
        icon: IconType::Moon01,
        title: "oneclient.settings.launcher.close_behaviour.title",
        description: "oneclient.settings.launcher.close_behaviour.description",
        keywords: &["background", "tray", "close", "exit", "quit", "minimize"],
        route: Route::SettingsLauncher {},
    }
}

inventory::submit! {
    SearchItem {
        id: "launcher.tray_icon",
        icon: IconType::LayoutTop,
        title: "oneclient.settings.launcher.tray_icon.title",
        description: "oneclient.settings.launcher.tray_icon.description",
        keywords: &["tray", "system tray", "menu bar", "icon"],
        route: Route::SettingsLauncher {},
    }
}
