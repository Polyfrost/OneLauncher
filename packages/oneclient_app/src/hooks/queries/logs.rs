use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use freya::prelude::use_drop;
use freya::query::{
    Mutation, MutationCapability, QueriesStorage, Query, QueryCapability, UseMutation, UseQuery,
    use_mutation, use_query,
};
use oneclient_core::{
    LauncherError, LogFileInfo, LogLevel, LogTrim, MclogsUploadResponse, ReadOptions,
};
use tokio::sync::Mutex;

use crate::launcher::{off_ui, off_ui_blocking};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterLogsKeys {
    pub cluster_id: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClusterLogsQuery;

impl QueryCapability for ClusterLogsQuery {
    type Ok = Vec<LogFileInfo>;
    type Err = LauncherError;
    type Keys = ClusterLogsKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let cluster = state.clusters.get(keys.cluster_id).await?;
        Ok(off_ui_blocking(move || oneclient_core::list_cluster_logs(&cluster)).await?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LogContentKeys {
    pub path: PathBuf,
    pub level: Option<LogLevel>,
    pub search: Option<String>,
}

type LogLines = Vec<(LogLevel, Arc<str>)>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogContent {
    pub lines: Arc<Vec<Arc<str>>>,
    pub numbers: Arc<Vec<usize>>,
}

#[derive(PartialEq, Eq)]
struct LogVersion {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

static LAST_READ: Mutex<Option<(LogVersion, Arc<LogLines>)>> = Mutex::const_new(None);

async fn read_lines(path: PathBuf) -> Result<Arc<LogLines>, LauncherError> {
    let mut last_read = LAST_READ.lock().await;
    let version = tokio::fs::metadata(&path)
        .await
        .ok()
        .map(|meta| LogVersion {
            path: path.clone(),
            size: meta.len(),
            modified: meta.modified().ok(),
        });
    if let Some((last, lines)) = &*last_read
        && version.as_ref() == Some(last)
    {
        return Ok(lines.clone());
    }
    *last_read = None;
    let lines: Arc<LogLines> = Arc::new(
        oneclient_core::read_log_at(&path, &ReadOptions::default())
            .await?
            .into_iter()
            .map(|line| (line.level, line.text.into()))
            .collect(),
    );
    *last_read = version.map(|version| (version, lines.clone()));
    Ok(lines)
}

pub fn use_forget_log_on_close() {
    use_drop(|| {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async { *LAST_READ.lock().await = None });
        }
    });
}

fn filter_lines(
    source: &LogLines,
    level: Option<LogLevel>,
    search: Option<&str>,
) -> LogContent {
    let needle = search.map(str::to_lowercase);
    let (numbers, lines): (Vec<_>, Vec<_>) = source
        .iter()
        .enumerate()
        .filter(|(_, (line_level, _))| level.is_none_or(|level| level == *line_level))
        .filter(|(_, (_, text))| {
            needle
                .as_ref()
                .is_none_or(|needle| text.to_lowercase().contains(needle))
        })
        .map(|(index, (_, text))| (index + 1, text.clone()))
        .unzip();
    LogContent {
        lines: Arc::new(lines),
        numbers: Arc::new(numbers),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LogContentQuery;

impl QueryCapability for LogContentQuery {
    type Ok = LogContent;
    type Err = LauncherError;
    type Keys = LogContentKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        if keys.path.as_os_str().is_empty() {
            return Ok(LogContent::default());
        }
        let LogContentKeys {
            path,
            level,
            search,
        } = keys.clone();
        off_ui(async move {
            let source = read_lines(path).await?;
            Ok(filter_lines(&source, level, search.as_deref()))
        })
        .await
    }
}

pub fn use_cluster_logs(cluster_id: i64) -> UseQuery<ClusterLogsQuery> {
    use_query(Query::new(ClusterLogsKeys { cluster_id }, ClusterLogsQuery))
}

pub fn use_log_content(
    path: PathBuf,
    level: Option<LogLevel>,
    search: Option<String>,
) -> UseQuery<LogContentQuery> {
    let query = Query::new(
        LogContentKeys {
            path,
            level,
            search,
        },
        LogContentQuery,
    );
    use_query(query.clean_time(Duration::ZERO))
}

pub fn try_cluster_logs(query: &UseQuery<ClusterLogsQuery>) -> Option<Vec<LogFileInfo>> {
    super::state::settled_or_loading(query)
}

pub fn try_log_content(query: &UseQuery<LogContentQuery>) -> Option<LogContent> {
    super::state::settled_or_loading(query)
}

pub async fn invalidate_logs_queries() {
    QueriesStorage::<ClusterLogsQuery>::invalidate_all().await;
    QueriesStorage::<LogContentQuery>::invalidate_all().await;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UploadLogKeys {
    pub path: PathBuf,
    pub trim: LogTrim,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UploadLogMutation;

impl MutationCapability for UploadLogMutation {
    type Ok = MclogsUploadResponse;
    type Err = LauncherError;
    type Keys = UploadLogKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let path = keys.path.clone();
        let trim = keys.trim;
        Ok(off_ui(async move {
            oneclient_core::upload_log_at(&state.services.requester, &path, trim).await
        })
        .await?)
    }
}

pub type UseUploadLog = UseMutation<UploadLogMutation>;

pub fn use_upload_log() -> UseUploadLog {
    use_mutation(Mutation::new(UploadLogMutation))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LogAction {
    Delete { path: PathBuf },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LogActionMutation;

impl MutationCapability for LogActionMutation {
    type Ok = ();
    type Err = LauncherError;
    type Keys = LogAction;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        match keys {
            LogAction::Delete { path } => Ok(oneclient_core::delete_log_at(path).await?),
        }
    }

    async fn on_settled(&self, _keys: &Self::Keys, result: &Result<Self::Ok, Self::Err>) {
        super::mutations::notify_failure(result);
        if result.is_ok() {
            invalidate_logs_queries().await;
        }
    }
}

pub type UseLogAction = UseMutation<LogActionMutation>;

pub fn use_log_action() -> UseLogAction {
    use_mutation(Mutation::new(LogActionMutation))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_logs_keep_their_line_numbers() {
        let source = vec![
            (LogLevel::Info, Arc::from("ready")),
            (LogLevel::Warn, Arc::from("First needle")),
            (LogLevel::Warn, Arc::from("other")),
            (LogLevel::Info, Arc::from("second NEEDLE")),
        ];
        let numbers = |level, search| (*filter_lines(&source, level, search).numbers).clone();

        assert_eq!(numbers(None, None), [1, 2, 3, 4]);
        assert_eq!(numbers(Some(LogLevel::Warn), None), [2, 3]);
        assert_eq!(numbers(None, Some("Needle")), [2, 4]);
        assert_eq!(numbers(Some(LogLevel::Warn), Some("needle")), [2]);
    }
}
