use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use freya::prelude::*;
use oneclient_cluster::logs::parse_level;
use oneclient_core::{LogKind, LogLevel};

use crate::components::LogViewer;
use crate::hooks::{
    invalidate_logs_queries, try_cluster_logs, use_cluster, use_cluster_logs, use_game_snapshot,
    use_log_action, use_upload_log,
};
use crate::i18n::t;
use crate::layout::cluster_content;
use crate::theme::{colors, text_size};
use crate::view::app::cluster::logs::{
    Confirm, LevelFilter, ThreadDumpButton, confirm_overlay, viewer_controls,
};

use super::cluster_not_found;

#[derive(PartialEq)]
pub struct ProcessLogs {
    pub cluster_id: i64,
}

impl Component for ProcessLogs {
    fn render(&self) -> impl IntoElement {
        let logs_query = use_cluster_logs(self.cluster_id);
        let upload = use_upload_log();
        let action = use_log_action();

        let mut search = use_state(String::new);
        let mut level = use_state(|| LevelFilter::All);
        let mut confirm = use_state(|| None::<Confirm>);
        let mut dump_path = use_state(|| None::<PathBuf>);
        use_forget_dump_on_close(confirm, dump_path);
        let search_id = use_a11y();
        let filter = use_hook(|| Rc::new(RefCell::new(LiveLogFilter::new())));

        let game = use_game_snapshot();
        let Some(_cluster) = use_cluster(self.cluster_id) else {
            return cluster_not_found();
        };

        let active = game.stage(self.cluster_id).is_some();
        let running = game.is_running(self.cluster_id);

        let output_path = try_cluster_logs(&logs_query)
            .unwrap_or_default()
            .into_iter()
            .find(|file| matches!(file.kind, LogKind::Game { .. }))
            .map(|file| file.path);

        let body = if active {
            let lines = game.logs_for(self.cluster_id);
            let has_log = !lines.is_empty();
            let (visible, numbers) =
                filter
                    .borrow_mut()
                    .update(&lines, &search.read(), *level.read());
            let on_jump = numbers.is_some().then(|| {
                EventHandler::from(move |()| {
                    search.set(String::new());
                    level.set(LevelFilter::All);
                })
            });

            let dump_button = running.then(|| {
                ThreadDumpButton::button(
                    self.cluster_id,
                    EventHandler::new(move |(path, too_long)| {
                        spawn(async move {
                            invalidate_logs_queries().await;
                        });
                        dump_path.set(Some(path));
                        confirm.set(Some(if too_long {
                            Confirm::UploadTooLong
                        } else {
                            Confirm::Upload
                        }));
                    }),
                )
            });

            LogViewer::new(t("oneclient.cluster.process_logs.title"), visible)
                .numbers(numbers)
                .on_jump(on_jump)
                .streaming(true)
                .actions(viewer_controls(
                    search,
                    level,
                    confirm,
                    has_log,
                    output_path.clone().filter(|_| has_log),
                    search_id,
                    dump_button,
                ))
                .into_element()
        } else {
            *filter.borrow_mut() = LiveLogFilter::new();
            not_running()
        };

        cluster_content()
            .child(body)
            .maybe_child(
                (*confirm.read())
                    .zip(dump_path.read().clone().or(output_path))
                    .map(|(kind, path)| confirm_overlay(kind, confirm, action, upload, path)),
            )
            .into_element()
    }
}

/// Original line numbers of the visible lines, `None` when unfiltered
type Numbers = Option<Arc<Vec<usize>>>;

fn use_forget_dump_on_close(
    confirm: State<Option<Confirm>>,
    mut dump_path: State<Option<PathBuf>>,
) {
    use_side_effect(move || {
        if confirm.read().is_none() && dump_path.peek().is_some() {
            dump_path.set(None);
        }
    });
}

struct LiveLogFilter {
    search: String,
    level: LevelFilter,
    processed: usize,
    last_line: Option<Arc<str>>,
    carried: LogLevel,
    visible: Arc<Vec<Arc<str>>>,
    numbers: Arc<Vec<usize>>,
}

impl LiveLogFilter {
    fn new() -> Self {
        Self {
            search: String::new(),
            level: LevelFilter::All,
            processed: 0,
            last_line: None,
            carried: LogLevel::Unknown,
            visible: Arc::default(),
            numbers: Arc::default(),
        }
    }

    fn update(
        &mut self,
        lines: &Arc<Vec<Arc<str>>>,
        search: &str,
        level: LevelFilter,
    ) -> (Arc<Vec<Arc<str>>>, Numbers) {
        let wanted = level.to_level();
        if search.trim().is_empty() && wanted.is_none() {
            if self.processed != 0 {
                *self = Self::new();
            }
            return (lines.clone(), None);
        }

        // A live log only appends and trims its front. A new session replaces the buffer.
        let seen = self.last_line.as_ref().map(|last| {
            lines[..self.processed.min(lines.len())]
                .iter()
                .rposition(|line| Arc::ptr_eq(line, last))
        });
        let replaced = matches!(seen, Some(None));
        if let Some(Some(last)) = seen {
            self.drop_front(self.processed - 1 - last);
        }
        if replaced || search != self.search || level != self.level {
            *self = Self::new();
            self.search = search.to_owned();
            self.level = level;
        }

        let needle = (!search.trim().is_empty()).then(|| search.to_lowercase());
        for (index, line) in lines.iter().enumerate().skip(self.processed) {
            if let Some(wanted) = wanted {
                self.carried = parse_level(line).unwrap_or(self.carried);
                if wanted != self.carried {
                    continue;
                }
            }
            if needle
                .as_ref()
                .is_some_and(|needle| !line.to_lowercase().contains(needle))
            {
                continue;
            }
            Arc::make_mut(&mut self.visible).push(line.clone());
            Arc::make_mut(&mut self.numbers).push(index + 1);
        }

        self.processed = lines.len();
        self.last_line = lines.last().cloned();
        (self.visible.clone(), Some(self.numbers.clone()))
    }

    fn drop_front(&mut self, trimmed: usize) {
        if trimmed == 0 {
            return;
        }
        let gone = self.numbers.partition_point(|&number| number <= trimmed);
        Arc::make_mut(&mut self.visible).drain(..gone);
        let numbers = Arc::make_mut(&mut self.numbers);
        numbers.drain(..gone);
        for number in numbers {
            *number -= trimmed;
        }
        self.processed -= trimmed;
    }
}

#[cfg(test)]
mod tests {
    use freya_testing::TestingRunner;

    use super::*;

    type DumpStates = (State<Option<Confirm>>, State<Option<PathBuf>>);

    fn dump_app() -> impl IntoElement {
        let (confirm, dump_path) = use_consume::<DumpStates>();
        use_forget_dump_on_close(confirm, dump_path);
        rect()
    }

    #[test]
    fn closing_the_dialog_forgets_the_dump() {
        let (mut test, (mut confirm, dump_path)) = TestingRunner::new(
            dump_app,
            Size2D::new(100., 100.),
            |runner| {
                runner.provide_root_context(|| {
                    (
                        State::create(Some(Confirm::Upload)),
                        State::create(Some(PathBuf::from("thread-dump.log"))),
                    )
                })
            },
            1.,
        );
        test.sync_and_update();
        assert_eq!(
            test.run_in(|| dump_path.peek().clone()),
            Some(PathBuf::from("thread-dump.log"))
        );

        test.run_in(|| confirm.set(None));
        test.sync_and_update();
        assert_eq!(test.run_in(|| dump_path.peek().clone()), None);
    }

    #[test]
    fn appended_lines_inherit_the_previous_log_level() {
        let mut filter = LiveLogFilter::new();
        let mut lines = Arc::new(vec![Arc::from("[Render thread/WARN] warning")]);
        let (first, _) = filter.update(&lines, "", LevelFilter::Warn);
        Arc::make_mut(&mut lines).extend([Arc::from("continuation"), Arc::from("[INFO] ready")]);

        let (visible, numbers) = filter.update(&lines, "", LevelFilter::Warn);
        assert_eq!(first.len(), 1);
        assert_eq!(visible.len(), 2);
        assert_eq!(&*visible[1], "continuation");
        assert_eq!(*numbers.unwrap(), vec![1, 2]);
    }

    #[test]
    fn filtered_lines_keep_their_original_numbers() {
        let mut filter = LiveLogFilter::new();
        let lines = Arc::new(vec![Arc::from("[INFO] a"), Arc::from("[WARN] needle")]);
        let (_, numbers) = filter.update(&lines, "needle", LevelFilter::All);
        assert_eq!(*numbers.unwrap(), vec![2]);
    }

    #[test]
    fn a_new_log_or_filter_rebuilds_results() {
        let mut filter = LiveLogFilter::new();
        let first = Arc::new(vec![Arc::from("[WARN] First needle")]);
        assert_eq!(filter.update(&first, "NEEDLE", LevelFilter::All).0.len(), 1);

        let next = Arc::new(vec![Arc::from("[INFO] Next session")]);
        assert!(
            filter
                .update(&next, "NEEDLE", LevelFilter::All)
                .0
                .is_empty()
        );
        assert_eq!(filter.update(&next, "NEXT", LevelFilter::Info).0.len(), 1);
        assert!(Arc::ptr_eq(
            &next,
            &filter.update(&next, "", LevelFilter::All).0
        ));
    }

    #[test]
    fn a_trimmed_front_keeps_results_without_a_rebuild() {
        let mut filter = LiveLogFilter::new();
        let mut lines: Arc<Vec<Arc<str>>> = Arc::new(
            ["[WARN] needle 1", "[INFO] a", "[WARN] needle 3"]
                .map(Arc::from)
                .to_vec(),
        );
        filter.update(&lines, "needle", LevelFilter::All);

        let buffer = Arc::make_mut(&mut lines);
        buffer.push(Arc::from("[WARN] needle 4"));
        buffer.drain(..2);
        let (visible, numbers) = filter.update(&lines, "needle", LevelFilter::All);

        assert_eq!(&*visible[0], "[WARN] needle 3");
        assert_eq!(&*visible[1], "[WARN] needle 4");
        assert_eq!(*numbers.unwrap(), vec![1, 2]);
    }
}

fn not_running() -> Element {
    rect()
        .width(Size::fill())
        .height(Size::fill())
        .center()
        .child(
            label()
                .text(t("oneclient.cluster.process_logs.not_running"))
                .font_size(text_size(14.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}
