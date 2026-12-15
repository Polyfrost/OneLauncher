use std::path::PathBuf;
use std::sync::Arc;

use freya::prelude::*;
use freya::query::UseQuery;
use oneclient_common::search::SearchQuery;
use oneclient_core::{LogFileInfo, LogKind, LogLevel, LogTrim};

use crate::components::upload_mclogs::UploadToMclogs;
use crate::components::{
    Button, Icon, IconType, LogViewer, OVERLAY_BASE_LEVEL, OVERLAY_MAX_LEVEL, OverlayPopup,
    ScrollArea, Segment, SegmentedControl, TextInput, use_transient_escape,
};
use crate::hooks::{
    ClusterLogsQuery, LogAction, UploadLogKeys, UseLogAction, UseUploadLog,
    invalidate_logs_queries, try_cluster_logs, try_log_content, use_cluster_logs, use_dispatch,
    use_game_snapshot, use_log_action, use_log_content, use_overlay_claim_when, use_upload_log,
};
use crate::i18n::{t, tf};
use crate::launcher::off_ui;
use crate::layout::cluster_content;
use crate::theme::{colors, rounded, text_size};
use crate::ui;
use crate::utils::format_size;

use super::cluster_not_found;
use crate::hooks::use_cluster;
const PICKER_ROW_H: f32 = 44.;
const PICKER_ROW_SPACING: f32 = 2.;
const PICKER_LIST_MAX_H: f32 = 300.;
const LOG_ACTION_SIZE: f32 = 36.;
const COMPACT_FILE_TOOLBAR_WIDTH: f32 = 880.;
const COMPACT_VIEWER_TOOLBAR_WIDTH: f32 = 660.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelFilter {
    All,
    Error,
    Warn,
    Info,
    Debug,
}

impl LevelFilter {
    pub fn to_level(self) -> Option<LogLevel> {
        match self {
            Self::All => None,
            Self::Error => Some(LogLevel::Error),
            Self::Warn => Some(LogLevel::Warn),
            Self::Info => Some(LogLevel::Info),
            Self::Debug => Some(LogLevel::Debug),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => t("oneclient.cluster.package_manager.tab.all"),
            Self::Error => t("oneclient.cluster.logs.level.error"),
            Self::Warn => t("oneclient.cluster.logs.level.warn"),
            Self::Info => t("oneclient.cluster.logs.level.info"),
            Self::Debug => t("oneclient.cluster.logs.level.debug"),
        }
    }
}

#[derive(Clone, Copy)]
pub struct OpenGameOutput(pub State<bool>);

#[derive(Clone, Copy, PartialEq)]
pub enum Confirm {
    Clear,
    Upload,
    UploadTooLong,
}

/// A crash report buried among thirty rotated `.log.gz` files is one nobody finds
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Logs,
    CrashReports,
}

impl Category {
    fn accepts(self, kind: LogKind) -> bool {
        kind.is_crash_report() == matches!(self, Self::CrashReports)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Logs => t("oneclient.cluster.logs.category.logs"),
            Self::CrashReports => t("oneclient.cluster.logs.category.crash_reports"),
        }
    }

    fn empty_label(self) -> &'static str {
        match self {
            Self::Logs => t("oneclient.cluster.logs.category.logs.empty"),
            Self::CrashReports => t("oneclient.cluster.logs.category.crash_reports.empty"),
        }
    }

    fn empty_note(self) -> &'static str {
        match self {
            Self::Logs => t("oneclient.cluster.logs.category.logs.empty_note"),
            Self::CrashReports => t("oneclient.cluster.logs.category.crash_reports.empty_note"),
        }
    }
}

fn kind_badge(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Game { .. } => t("oneclient.cluster.process_logs.title"),
        LogKind::Minecraft => "Minecraft",
        LogKind::CrashReport => t("oneclient.cluster.logs.kind.crash_report"),
        LogKind::Other => t("oneclient.cluster.logs.kind.other"),
    }
}

#[derive(PartialEq)]
pub struct ClusterLogs {
    pub cluster_id: i64,
}

impl Component for ClusterLogs {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster_id;

        let logs_query = use_cluster_logs(cluster_id);
        let upload = use_upload_log();
        let action = use_log_action();
        let mut search = use_state(String::new);
        let mut level = use_state(|| LevelFilter::All);
        let mut confirm = use_state(|| None::<Confirm>);
        let mut category = use_state(|| Category::Logs);
        let mut selected = use_state(PathBuf::new);
        let mut pane_width = use_state(|| 0.);
        let compact = pane_width() < COMPACT_FILE_TOOLBAR_WIDTH;
        let search_id = use_a11y();
        let open_game_output = use_hook(try_consume_root_context::<OpenGameOutput>);
        let running = use_game_snapshot().is_running(cluster_id);

        // Reads `category` too so switching the picker re-picks a file instead of keeping a stale selection
        use_side_effect(move || {
            let files = visible_files(&logs_query, *category.read());
            let wants_game_output = open_game_output.filter(|wanted| *wanted.0.read());

            if wants_game_output.is_some() && *category.peek() != Category::Logs {
                category.set(Category::Logs);
                return;
            }

            if let Some(OpenGameOutput(mut wanted)) = wants_game_output
                && try_cluster_logs(&logs_query).is_some()
            {
                wanted.set(false);
                if let Some(file) = files
                    .iter()
                    .find(|f| matches!(f.kind, LogKind::Game { .. }))
                {
                    selected.set(file.path.clone());
                    return;
                }
            }

            if files.is_empty() {
                if !selected.peek().as_os_str().is_empty() {
                    selected.set(PathBuf::new());
                }
                return;
            }

            let current = selected.peek().clone();
            let valid = !current.as_os_str().is_empty() && files.iter().any(|f| f.path == current);

            if !valid {
                let pick = files
                    .iter()
                    .find(|f| matches!(f.kind, LogKind::Game { .. }))
                    .or_else(|| files.iter().find(|f| f.name == "latest.log"))
                    .or_else(|| files.first());

                if let Some(file) = pick {
                    selected.set(file.path.clone());
                }
            }
        });

        let selected_path = selected.read().clone();
        let search_query = {
            let value = search.read().clone();
            (!value.trim().is_empty()).then_some(value)
        };

        let content_query = use_log_content(
            selected_path.clone(),
            level.read().to_level(),
            search_query,
            None,
        );

        let Some(cluster) = use_cluster(cluster_id) else {
            return cluster_not_found();
        };
        let folder = cluster.dir().ok().map(|d| d.join("logs"));

        let files = visible_files(&logs_query, *category.read());
        let has_log = !files.is_empty();
        let selected_info = files.iter().find(|f| f.path == selected_path).cloned();
        let upload_path = selected_info.as_ref().map(|info| info.path.clone());

        let dump_button = running.then(|| {
            ThreadDumpButton::button(
                cluster_id,
                EventHandler::new(move |(path, too_long)| {
                    spawn(async move {
                        invalidate_logs_queries().await;
                    });
                    category.set(Category::Logs);
                    selected.set(path);
                    confirm.set(Some(if too_long {
                        Confirm::UploadTooLong
                    } else {
                        Confirm::Upload
                    }));
                }),
            )
        });

        let lines = try_log_content(&content_query).unwrap_or_default();
        let viewer_lines: Arc<Vec<Arc<str>>> = Arc::new(
            lines
                .iter()
                .map(|line| Arc::<str>::from(line.text.as_str()))
                .collect(),
        );
        let viewer_numbers: Arc<Vec<usize>> =
            Arc::new(lines.iter().map(|line| line.number).collect());
        let filtered = !search.read().trim().is_empty() || *level.read() != LevelFilter::All;
        let on_jump = filtered.then(|| {
            EventHandler::from(move |()| {
                search.set(String::new());
                level.set(LevelFilter::All);
            })
        });

        if !running && try_cluster_logs(&logs_query).is_some_and(|files| files.is_empty()) {
            use super::folder_list::{folder_button, toolbar_secondary};
            use super::package_manager::{empty_hint, empty_shell, empty_title};
            return cluster_content()
                .child(
                    empty_shell(IconType::Terminal)
                        .child(empty_title(category.read().empty_label()))
                        .child(empty_hint(category.read().empty_note()))
                        .child(rect().height(Size::px(8.)))
                        .child(
                            rect()
                                .horizontal()
                                .spacing(8.)
                                .maybe_child(folder.map(|folder| {
                                    folder_button(folder, t("oneclient.layout.cluster.logs_folder"))
                                }))
                                .child(
                                    toolbar_secondary(
                                        IconType::RefreshCw01,
                                        t("oneclient.common.refresh"),
                                    )
                                    .on_press(move |_| {
                                        spawn(async {
                                            invalidate_logs_queries().await;
                                        });
                                    }),
                                ),
                        ),
                )
                .into_element();
        }

        let body = rect()
            .vertical()
            .content(Content::Flex)
            .width(Size::fill())
            .height(Size::fill())
            .spacing(12.)
            .on_sized(move |event: Event<SizedEventData>| {
                pane_width.set_if_modified(event.area.width());
            })
            .child(top_bar(
                files,
                selected_info.clone(),
                folder,
                selected,
                confirm,
                category,
                dump_button,
                compact,
            ))
            .child(
                rect().width(Size::fill()).height(Size::flex(1.0)).child(
                    LogViewer::new("", viewer_lines)
                        .numbers(viewer_numbers)
                        .on_jump(on_jump)
                        .header(viewer_header(
                            search,
                            level,
                            confirm,
                            has_log,
                            upload_path,
                            search_id,
                        )),
                ),
            );

        cluster_content()
            .child(body.into_element())
            .maybe_child((*confirm.read()).map(move |kind| {
                confirm_overlay(kind, confirm, action, upload, selected_path.clone())
            }))
            .into_element()
    }
}

#[derive(PartialEq)]
pub struct ThreadDumpButton {
    cluster_id: i64,
    on_dump: EventHandler<(PathBuf, bool)>,
}

impl ThreadDumpButton {
    pub fn button(cluster_id: i64, on_dump: EventHandler<(PathBuf, bool)>) -> Element {
        ThreadDumpButton { cluster_id, on_dump }.into_element()
    }
}

impl Component for ThreadDumpButton {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster_id;
        let on_dump = self.on_dump.clone();
        let dispatch = use_dispatch();
        let mut dumping = use_state(|| false);
        let current_cluster = use_reactive(&cluster_id);

        Button::new()
            .secondary()
            .enabled(!dumping())
            .tooltip(t("oneclient.cluster.logs.thread_dump.tooltip"))
            .on_press(move |_| {
                let dispatch = dispatch.clone();
                let on_dump = on_dump.clone();
                dumping.set(true);
                spawn(async move {
                    let result = off_ui(async move {
                        let state = crate::launcher::state()?;
                        let path = oneclient_core::game::thread_dump(&state, cluster_id).await?;
                        let too_long = oneclient_core::log_exceeds_upload_limit(&path)
                            .await
                            .unwrap_or_default();
                        Ok::<_, oneclient_core::LauncherError>((path, too_long))
                    })
                    .await;
                    dumping.set(false);
                    match result {
                        Ok(_) if *current_cluster.peek() != cluster_id => {}
                        Ok((path, too_long)) => on_dump.call((path, too_long)),
                        Err(err) => dispatch
                            .notify(t("oneclient.cluster.logs.thread_dump.failed"))
                            .body(err.to_string())
                            .error()
                            .send(),
                    }
                });
            })
            .child(Icon::new(IconType::Terminal).size(15.))
            .text(t("oneclient.cluster.logs.thread_dump"))
    }
}

pub fn visible_files(query: &UseQuery<ClusterLogsQuery>, category: Category) -> Vec<LogFileInfo> {
    try_cluster_logs(query)
        .unwrap_or_default()
        .into_iter()
        .filter(|file| category.accepts(file.kind))
        .collect()
}

#[expect(clippy::too_many_arguments)]
fn top_bar(
    files: Vec<LogFileInfo>,
    selected_info: Option<LogFileInfo>,
    folder: Option<PathBuf>,
    selected: State<PathBuf>,
    mut confirm: State<Option<Confirm>>,
    category: State<Category>,
    dump_button: Option<Element>,
    compact: bool,
) -> impl IntoElement {
    let has_log = !files.is_empty();
    let selected_path = selected_info.as_ref().map(|i| i.path.clone());

    let picker_label = selected_info
        .as_ref()
        .map(|i| i.name.clone())
        .unwrap_or_else(|| category.read().empty_label().to_string());

    let size_text = selected_info
        .as_ref()
        .map(|i| tf("oneclient.cluster.logs.size", &[&format_size(i.size_bytes)]))
        .unwrap_or_else(|| category.read().empty_note().to_string());

    let picker = LogPicker {
        label: picker_label,
        files,
        category,
        width: if compact {
            Size::flex(1.)
        } else {
            Size::px(260.)
        },
        on_select: (move |path: PathBuf| {
            let mut selected = selected;
            selected.set(path);
        })
        .into(),
    };
    let summary = label()
        .text(size_text)
        .font_size(text_size(11.))
        .max_lines(1)
        .text_overflow(TextOverflow::Ellipsis)
        .color(colors::fg_secondary());
    let open = log_button(
        Button::new()
            .secondary()
            .enabled(selected_path.is_some())
            .on_press(move |_| {
                if let Some(path) = &selected_path {
                    crate::platform::open_path(&path.to_string_lossy());
                }
            }),
        IconType::LinkExternal01,
        t("oneclient.cluster.logs.open"),
        compact,
    );
    let folder = folder.map(|folder| {
        log_button(
            Button::new().secondary().on_press(move |_| {
                std::fs::create_dir_all(&folder).ok();
                crate::platform::open_path(&folder.to_string_lossy());
            }),
            IconType::Folder,
            t("oneclient.layout.cluster.logs_folder"),
            compact,
        )
    });
    let refresh = log_button(
        Button::new().secondary().on_press(move |_| {
            spawn(async move {
                invalidate_logs_queries().await;
            });
        }),
        IconType::RefreshCw01,
        t("oneclient.common.refresh"),
        compact,
    );
    let clear = log_button(
        Button::new()
            .danger()
            .enabled(has_log)
            .on_press(move |_| confirm.set(Some(Confirm::Clear))),
        IconType::Trash01,
        t("oneclient.cluster.logs.clear"),
        compact,
    );
    let controls = rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .width(Size::fill())
        .content(Content::Flex)
        .spacing(8.)
        .child(picker)
        .child(open)
        .maybe_child((!compact).then(|| summary.clone()))
        .maybe_child((!compact).then(|| rect().width(Size::flex(1.))))
        .maybe_child(folder)
        .maybe_child(dump_button)
        .child(refresh)
        .child(clear);
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(4.)
        .child(controls)
        .maybe_child(compact.then_some(summary))
}

fn log_button(button: Button, icon: IconType, title: &'static str, compact: bool) -> Element {
    let button = button
        .height(Size::px(LOG_ACTION_SIZE))
        .child(Icon::new(icon).size(15.));
    if compact {
        button
            .icon()
            .width(Size::px(LOG_ACTION_SIZE))
            .alt(title)
            .tooltip(title)
            .into_element()
    } else {
        button.text(title).into_element()
    }
}

pub fn viewer_header(
    search: State<String>,
    level: State<LevelFilter>,
    confirm: State<Option<Confirm>>,
    has_log: bool,
    upload_path: Option<PathBuf>,
    search_id: AccessibilityId,
) -> impl IntoElement {
    rect()
        .vertical()
        .width(Size::fill())
        .child(viewer_controls(
            search,
            level,
            confirm,
            has_log,
            upload_path,
            search_id,
            None,
        ))
        .child(
            rect()
                .width(Size::fill())
                .height(Size::px(1.))
                .background(colors::component_border()),
        )
}

pub fn viewer_controls(
    search: State<String>,
    level: State<LevelFilter>,
    confirm: State<Option<Confirm>>,
    has_log: bool,
    upload_path: Option<PathBuf>,
    search_id: AccessibilityId,
    dump_button: Option<Element>,
) -> impl IntoElement {
    ViewerHeader {
        search,
        level,
        confirm,
        has_log,
        upload_path,
        search_id,
        dump_button,
    }
}

#[derive(Clone, PartialEq)]
struct ViewerHeader {
    search: State<String>,
    level: State<LevelFilter>,
    confirm: State<Option<Confirm>>,
    has_log: bool,
    upload_path: Option<PathBuf>,
    search_id: AccessibilityId,
    dump_button: Option<Element>,
}

impl Component for ViewerHeader {
    fn render(&self) -> impl IntoElement {
        let Self {
            search,
            level,
            confirm,
            has_log,
            upload_path,
            search_id,
            dump_button,
        } = self.clone();
        let mut width = use_state(|| 0.);
        let compact = width() < COMPACT_VIEWER_TOOLBAR_WIDTH;
        let search_input = {
            let base = TextInput::new(search)
                .search()
                .clearable()
                .a11y_id(search_id)
                .enabled(has_log)
                .leading(
                    Icon::new(IconType::SearchMd)
                        .size(15.)
                        .color(colors::fg_secondary())
                        .into_element(),
                );
            if has_log {
                base.placeholder(t("oneclient.cluster.logs.search"))
            } else {
                base
            }
        };

        let filters = SegmentedControl::new(level)
            .no_tint()
            .disabled(!has_log)
            .segments(
                [
                    LevelFilter::All,
                    LevelFilter::Error,
                    LevelFilter::Warn,
                    LevelFilter::Info,
                    LevelFilter::Debug,
                ]
                .into_iter()
                .map(|filter| Segment::new(filter).label(filter.label())),
            )
            .into_element();
        let row = rect()
            .horizontal()
            .width(Size::fill())
            .cross_align(Alignment::Center)
            .content(Content::Flex)
            .spacing(10.)
            .child(rect().width(Size::flex(1.0)).child(search_input))
            .maybe_child((!compact).then(|| filters.clone()))
            .maybe_child(dump_button)
            .child(UploadToMclogs::new(upload_path, confirm));

        rect()
            .vertical()
            .width(Size::fill())
            .on_sized(move |event: Event<SizedEventData>| {
                width.set_if_modified(event.area.width());
            })
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new_symmetric(8., 12.))
                    .spacing(6.)
                    .child(row)
                    .maybe_child(compact.then_some(filters)),
            )
    }
}

#[cfg(test)]
mod toolbar_tests {
    use super::*;
    use freya_testing::TestingRunner;
    use std::time::Duration;

    #[test]
    fn escape_closes_the_log_picker_before_its_workspace() {
        fn app() -> impl IntoElement {
            crate::hooks::use_provide_station(|| {
                let mut app = crate::state::AppState::default();
                app.settings.settings.animations_enabled = false;
                app
            });
            crate::hooks::use_provide_overlay_claims();
            let mut open = use_consume::<State<bool>>();
            let category = use_state(|| Category::Logs);
            rect().maybe_child(open().then(|| {
                OverlayPopup::new()
                    .overlay_level(7)
                    .on_close(move |()| open.set(false))
                    .child(LogPicker {
                        label: "Latest log".into(),
                        files: Vec::new(),
                        category,
                        width: Size::px(280.),
                        on_select: (|_: PathBuf| {}).into(),
                    })
            }))
        }

        let (mut runner, open) = TestingRunner::new(
            app,
            (460., 480.).into(),
            |runner| runner.provide_root_context(|| State::create(true)),
            1.,
        );
        runner.poll_n(Duration::ZERO, 5);
        runner.click_cursor((32., 14.));
        runner.run_in(|| assert!(!crate::components::overlay_is_topmost(7)));
        runner.press_key(Key::Named(NamedKey::Escape));
        runner.poll_n(Duration::ZERO, 3);
        runner.run_in(|| {
            assert!(*open.peek());
            assert!(crate::components::overlay_is_topmost(7));
        });
        runner.press_key(Key::Named(NamedKey::Escape));
        runner.poll_n(Duration::ZERO, 3);
        runner.run_in(|| assert!(!*open.peek()));
    }

    #[test]
    fn compact_log_filters_leave_the_search_and_upload_row() {
        for (width, compact) in [(480., true), (800., false)] {
            let (mut test, ()) = TestingRunner::new(
                || {
                    viewer_header(
                        use_state(String::new),
                        use_state(|| LevelFilter::All),
                        use_state(|| None),
                        true,
                        Some(PathBuf::from("example.log")),
                        use_a11y(),
                    )
                },
                (width, 180.).into(),
                |_| (),
                1.,
            );
            test.poll_n(Duration::ZERO, 5);
            let area = |name| {
                test.find(|node, element| {
                    let mut access = element.accessibility().builder.clone();
                    element.finish_accessibility(&mut access);
                    (access.value() == Some(name)).then(|| node.layout().area)
                })
                .unwrap()
            };
            let upload = area(t("oneclient.components.upload_mclogs.upload"));
            let warnings = area(LevelFilter::Warn.label());
            assert!(upload.max_x() <= width);
            assert!(warnings.max_x() <= width);
            if compact {
                assert!(warnings.min_y() > upload.max_y());
            } else {
                assert!(warnings.max_y() > upload.min_y());
                assert!(warnings.max_x() < upload.min_x());
            }
        }
    }
}

#[derive(PartialEq)]
struct LogPicker {
    label: String,
    files: Vec<LogFileInfo>,
    /// Owned by the page it filters `files` by this so both must see the same value
    category: State<Category>,
    width: Size,
    on_select: EventHandler<PathBuf>,
}

impl Component for LogPicker {
    fn render(&self) -> impl IntoElement {
        let mut open = use_state(|| false);
        let filter = use_state(String::new);
        let mut trigger_bottom = use_state(|| None::<f32>);

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);

        let category = self.category;
        let label_text = self.label.clone();
        // Stays usable with an empty list the category selector lives inside the panel
        let requested_open = open();
        let (is_open, escape) = use_transient_escape(OVERLAY_MAX_LEVEL, requested_open);

        use_overlay_claim_when(is_open);
        if requested_open && !is_open {
            open.set(false);
        }

        rect()
            .width(self.width.clone())
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if e.key == Key::Named(NamedKey::Escape) && *open.peek() && escape.is_topmost() {
                    open.set(false);
                    a11y_id.request_focus();
                }
            })
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(36.))
                    .on_sized(move |event: Event<SizedEventData>| {
                        trigger_bottom.set_if_modified(Some(event.area.max_y()));
                    })
                    .horizontal()
                    .cross_align(Alignment::Center)
                    .content(Content::Flex)
                    .spacing(8.)
                    .padding(Gaps::new_symmetric(0., 12.))
                    .corner_radius(rounded(9.))
                    .background(colors::component_bg())
                    .a11y_id(a11y_id)
                    .a11y_focusable(true)
                    .a11y_role(AccessibilityRole::Button)
                    .border(ui::border_all_color(
                        1.,
                        if focus().is_focused() {
                            colors::brand()
                        } else {
                            colors::component_border()
                        },
                    ))
                    .cursor(CursorIcon::Pointer)
                    .on_press(move |e: Event<PressEventData>| {
                        e.stop_propagation();
                        open.toggle();
                    })
                    .child(
                        rect().width(Size::flex(1.0)).child(
                            label()
                                .text(label_text)
                                .font_size(text_size(13.))
                                .max_lines(1)
                                .text_overflow(TextOverflow::Ellipsis)
                                .color(colors::fg_primary()),
                        ),
                    )
                    .child(
                        Icon::new(IconType::ChevronDown)
                            .size(15.)
                            .color(colors::fg_secondary()),
                    ),
            )
            // Rows are built only while the panel is open: rotated logs add up to a long list
            .maybe_child(is_open.then(|| {
                let query = SearchQuery::new(&filter.read());
                let no_files = self.files.is_empty();
                let rows: Vec<Element> = self
                    .files
                    .iter()
                    .filter(|f| query.matches(&f.name) || query.matches(kind_badge(f.kind)))
                    .map(|file| {
                        let on_select = self.on_select.clone();
                        let path = file.path.clone();
                        PickerRow {
                            file: file.clone(),
                            on_press: (move |_: Event<PressEventData>| {
                                on_select.call(path.clone());
                                open.set(false);
                            })
                            .into(),
                        }
                        .into_element()
                    })
                    .collect();
                let window_height = Platform::get().current_window().root_size.read().height;
                let available_list_height = trigger_bottom().map_or(PICKER_LIST_MAX_H, |bottom| {
                    // Leave room for the category tabs, search field and the window gutter.
                    (window_height - bottom - 104.).clamp(0., PICKER_LIST_MAX_H)
                });
                let list_h = ((rows.len() as f32 * (PICKER_ROW_H + PICKER_ROW_SPACING))
                    - PICKER_ROW_SPACING)
                    .clamp(0., available_list_height);

                rect()
                    .height(Size::px(0.))
                    .width(Size::px(0.))
                    .layer(Layer::Overlay)
                    .child(
                        rect()
                            .position(Position::new_global().top(0.).left(0.))
                            .width(Size::window_percent(100.))
                            .height(Size::window_percent(100.))
                            .layer(Layer::OverlayLevel(10))
                            .on_press(move |_| open.set(false)),
                    )
                    .child(
                        rect()
                            .margin(Gaps::new(4., 0., 0., 0.))
                            .width(Size::px(320.))
                            // Room for the category selector above the search box
                            .max_height(Size::px(400.))
                            .layer(Layer::OverlayLevel(12))
                            .vertical()
                            .spacing(4.)
                            .padding(6.)
                            .corner_radius(rounded(10.))
                            .border(ui::border_all_color(1., colors::component_border()))
                            .background(colors::page_elevated())
                            .overflow(Overflow::Clip)
                            .child(
                                SegmentedControl::new(category)
                                    .no_tint()
                                    .equal_width(147.)
                                    .segments(
                                        [Category::Logs, Category::CrashReports]
                                            .into_iter()
                                            .map(|value| Segment::new(value).label(value.label())),
                                    ),
                            )
                            .child(
                                TextInput::new(filter)
                                    .search()
                                    .clearable()
                                    .auto_focus(true)
                                    .placeholder(t("oneclient.cluster.logs.picker.search"))
                                    .leading(
                                        Icon::new(IconType::SearchMd)
                                            .size(14.)
                                            .color(colors::fg_secondary())
                                            .into_element(),
                                    ),
                            )
                            .maybe_child(rows.is_empty().then(|| {
                                label()
                                    .text(if no_files {
                                        category.read().empty_note()
                                    } else {
                                        t("oneclient.cluster.logs.picker.no_matches")
                                    })
                                    .font_size(text_size(12.))
                                    .width(Size::fill())
                                    .text_align(TextAlign::Center)
                                    .padding(Gaps::new_symmetric(12., 0.))
                                    .color(colors::fg_secondary())
                                    .into_element()
                            }))
                            .child(
                                ScrollArea::new()
                                    .height(Size::px(list_h))
                                    .spacing(PICKER_ROW_SPACING)
                                    .children(rows),
                            ),
                    )
            }))
    }
}

struct PickerRow {
    file: LogFileInfo,
    on_press: EventHandler<Event<PressEventData>>,
}

impl PartialEq for PickerRow {
    fn eq(&self, other: &Self) -> bool {
        self.file.path == other.file.path
    }
}

impl Component for PickerRow {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let file = self.file.clone();

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);

        rect()
            .width(Size::fill())
            .horizontal()
            .cross_align(Alignment::Center)
            .content(Content::Flex)
            .spacing(8.)
            .padding(Gaps::new_symmetric(6., 8.))
            .corner_radius(rounded(7.))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .background(if hovering() || focus().is_focused() {
                colors::ghost_overlay_hover()
            } else {
                Color::TRANSPARENT
            })
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(self.on_press.clone())
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(1.)
                    .child(
                        label()
                            .text(file.name.clone())
                            .font_size(text_size(13.))
                            .max_lines(1)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(format!(
                                "{}  •  {}",
                                kind_badge(file.kind),
                                format_size(file.size_bytes)
                            ))
                            .font_size(text_size(10.))
                            .color(colors::fg_secondary()),
                    ),
            )
            .into_element()
    }
}

pub fn confirm_overlay(
    kind: Confirm,
    mut confirm: State<Option<Confirm>>,
    action: UseLogAction,
    upload: UseUploadLog,
    path: PathBuf,
) -> impl IntoElement {
    let (title, body, confirm_label, danger) = match kind {
        Confirm::Clear => (
            t("oneclient.cluster.logs.delete.title"),
            t("oneclient.cluster.logs.delete.body").to_string(),
            t("oneclient.common.delete"),
            true,
        ),
        Confirm::Upload => (
            t("oneclient.cluster.logs.upload.title"),
            t("oneclient.cluster.logs.upload.body").to_string(),
            t("oneclient.cluster.logs.upload.confirm"),
            false,
        ),
        Confirm::UploadTooLong => (
            t("oneclient.cluster.logs.upload.too_long.title"),
            t("oneclient.cluster.logs.upload.too_long.body").to_string(),
            t("oneclient.cluster.logs.upload.too_long.keep_both"),
            false,
        ),
    };

    let keep_start = (kind == Confirm::UploadTooLong).then(|| {
        let path = path.clone();
        Button::new()
            .secondary()
            .on_press(move |_| {
                upload.mutate(UploadLogKeys {
                    path: path.clone(),
                    trim: LogTrim::KeepStart,
                });
                confirm.set(None);
            })
            .text(t("oneclient.cluster.logs.upload.too_long.keep_start"))
    });

    let run = move |_| {
        match kind {
            Confirm::Clear => action.mutate(LogAction::Delete { path: path.clone() }),
            Confirm::Upload | Confirm::UploadTooLong => upload.mutate(UploadLogKeys {
                path: path.clone(),
                trim: LogTrim::KeepStartAndEnd,
            }),
        }
        confirm.set(None);
    };

    let cancel_button = Button::new()
        .secondary()
        .on_press(move |_| confirm.set(None))
        .text(t("oneclient.common.cancel"));

    let confirm_button = if danger {
        Button::new().danger()
    } else {
        Button::new().primary()
    }
    .on_press(run)
    .text(confirm_label);

    let buttons = match keep_start {
        Some(keep_start) => rect()
            .vertical()
            .width(Size::fill())
            .spacing(8.)
            .child(confirm_button.width(Size::fill()))
            .child(keep_start.width(Size::fill()))
            .child(cancel_button.width(Size::fill())),
        None => rect()
            .horizontal()
            .width(Size::fill())
            .main_align(Alignment::End)
            .spacing(8.)
            .child(cancel_button)
            .child(confirm_button),
    };

    OverlayPopup::new()
        .overlay_level(OVERLAY_BASE_LEVEL + 3)
        .on_close(move |_| confirm.set(None))
        .child(
            rect()
                .width(Size::window_percent(100.))
                .height(Size::window_percent(100.))
                .center()
                .child(
                    rect()
                        .vertical()
                        .width(Size::px(440.))
                        .max_width(Size::window_percent(90.))
                        .spacing(14.)
                        .padding(Gaps::new_all(20.))
                        .corner_radius(rounded(14.))
                        .background(colors::card())
                        .border(ui::border_all_color(1., colors::component_border()))
                        .child(
                            rect()
                                .horizontal()
                                .cross_align(Alignment::Center)
                                .spacing(10.)
                                .child(Icon::new(IconType::AlertTriangle).size(20.).color(
                                    if danger {
                                        colors::code_error()
                                    } else {
                                        colors::code_warn()
                                    },
                                ))
                                .child(
                                    label()
                                        .text(title)
                                        .font_size(text_size(16.))
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .color(colors::fg_primary()),
                                ),
                        )
                        .child(
                            label()
                                .text(body)
                                .font_size(text_size(12.))
                                .max_lines(6)
                                .width(Size::fill())
                                .color(colors::fg_secondary()),
                        )
                        .child(buttons),
                ),
        )
        .into_element()
}
