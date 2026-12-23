use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Args, Subcommand};
use oneclient_cluster::logs::{
    LogFileInfo, LogKind, LogLevel, ReadOptions, censor, cluster_output_log,
};
use oneclient_core::{Cluster, LauncherState};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;

use super::find_cluster;
use crate::output::{bad, bold, bytes, dim, table, warn, when};
use crate::{Level, Output};

#[derive(Debug, Clone, Subcommand, Serialize, Deserialize)]
pub enum LogsCommand {
    /// List a cluster's log files and crash reports
    #[command(visible_alias = "ls")]
    List {
        #[arg(skip)]
        cluster: String,
    },
    /// Show a log file in a pager
    Show(ShowLogArgs),
    /// Print the game output as it is written
    Follow {
        #[arg(skip)]
        cluster: String,
    },
    /// Delete a log file
    #[command(name = "rm", visible_alias = "delete")]
    Delete {
        #[arg(skip)]
        cluster: String,
        file: String,
        /// Do not ask for confirmation
        #[arg(short, long)]
        yes: bool,
    },
    /// Upload a log to mclo.gs and print the link
    Upload {
        #[arg(skip)]
        cluster: String,
        /// Log file name, the latest game output when left out
        file: Option<String>,
        /// When the log is too long, keep only its start instead of its start and end
        #[arg(long)]
        keep_start: bool,
    },
}

#[derive(Debug, Clone, Args, Serialize, Deserialize)]
pub struct ShowLogArgs {
    #[arg(skip)]
    pub cluster: String,
    /// Log file name, the latest game output when left out
    pub file: Option<String>,
    /// Only lines at this level or above
    #[arg(long, value_enum)]
    pub level: Option<Level>,
    /// Only lines containing this text
    #[arg(short, long)]
    pub grep: Option<String>,
    /// Only the last N lines
    #[arg(short = 'n', long)]
    pub tail: Option<usize>,
    /// Print straight to the terminal
    #[arg(long)]
    pub no_pager: bool,
}

const FOLLOW_BACKLOG: usize = 20;

pub(super) async fn run(
    state: &Arc<LauncherState>,
    command: LogsCommand,
    out: &Output,
) -> anyhow::Result<()> {
    match command {
        LogsCommand::List { cluster } => {
            let cluster = find_cluster(state, &cluster).await?;
            let logs = oneclient_core::list_cluster_logs(&cluster)?;
            if logs.is_empty() {
                out.line(format!("{} has no logs yet", cluster.name));
                return Ok(());
            }
            let rows: Vec<Vec<String>> = logs
                .iter()
                .map(|log| {
                    vec![
                        bold(&log.name),
                        kind_label(log),
                        bytes(log.size_bytes),
                        when(log.modified),
                    ]
                })
                .collect();
            out.line(table(&["NAME", "KIND", "SIZE", "MODIFIED"], &rows));
            Ok(())
        }
        LogsCommand::Show(args) => show(state, args, out).await,
        LogsCommand::Follow { cluster } => {
            let cluster = find_cluster(state, &cluster).await?;
            follow_from(
                cluster_output_log(&cluster)?,
                out.clone(),
                Some(FOLLOW_BACKLOG),
                CancellationToken::new(),
            )
            .await
        }
        LogsCommand::Delete { cluster, file, .. } => {
            let cluster = find_cluster(state, &cluster).await?;
            let path = pick(&cluster, Some(&file))?;
            oneclient_core::delete_log_at(&path).await?;
            out.line(format!("Deleted {}", bold(&file)));
            Ok(())
        }
        LogsCommand::Upload {
            cluster,
            file,
            keep_start,
        } => {
            let cluster = find_cluster(state, &cluster).await?;
            let path = pick(&cluster, file.as_deref())?;
            let trim = if keep_start {
                oneclient_cluster::logs::LogTrim::KeepStart
            } else {
                oneclient_cluster::logs::LogTrim::KeepStartAndEnd
            };
            let uploaded =
                oneclient_core::upload_log_at(&state.services.requester, &path, trim).await?;
            if uploaded.truncated {
                out.line(dim(if keep_start {
                    "The log was too long, only its start was uploaded"
                } else {
                    "The log was too long, its middle was cut out"
                }));
            }
            out.line(uploaded.url);
            Ok(())
        }
    }
}

fn kind_label(log: &LogFileInfo) -> String {
    match log.kind {
        LogKind::Game { .. } => "game output".to_string(),
        LogKind::Minecraft => "minecraft".to_string(),
        LogKind::CrashReport => bad("crash report"),
        LogKind::Other => dim("other"),
    }
}

fn pick(cluster: &Cluster, name: Option<&str>) -> anyhow::Result<PathBuf> {
    let logs = oneclient_core::list_cluster_logs(cluster)?;
    match name {
        Some(name) => find_log(&logs, name)
            .map(|log| log.path.clone())
            .with_context(|| format!("{} has no log named {name}", cluster.name)),
        None => {
            let output = cluster_output_log(cluster)?;
            if output.is_file() {
                return Ok(output);
            }
            logs.into_iter()
                .next()
                .map(|log| log.path)
                .with_context(|| format!("{} has no logs yet", cluster.name))
        }
    }
}

fn find_log<'a>(logs: &'a [LogFileInfo], name: &str) -> Option<&'a LogFileInfo> {
    logs.iter()
        .find(|log| log.name == name || log.path.ends_with(name))
}

async fn show(state: &Arc<LauncherState>, args: ShowLogArgs, out: &Output) -> anyhow::Result<()> {
    let cluster = find_cluster(state, &args.cluster).await?;
    let path = pick(&cluster, args.file.as_deref())?;
    let options = ReadOptions {
        level_filter: None,
        search: args.grep,
        max_lines: args.tail.filter(|_| args.level.is_none()),
    };

    let minimum = args.level.map(|level| severity(level.into()));
    let mut lines = oneclient_core::read_log_at(&path, &options).await?;
    if let Some(minimum) = minimum {
        lines.retain(|line| severity(line.level) >= minimum);
    }
    if let Some(tail) = args.tail {
        lines.drain(..lines.len().saturating_sub(tail));
    }
    let text = lines
        .into_iter()
        .map(|line| match line.level {
            LogLevel::Error | LogLevel::Fatal => bad(&line.text),
            LogLevel::Warn => warn(&line.text),
            LogLevel::Debug | LogLevel::Trace => dim(&line.text),
            _ => line.text,
        })
        .collect::<Vec<_>>()
        .join("\n");

    if args.no_pager {
        out.line(text);
    } else {
        out.page(text);
    }
    Ok(())
}

fn severity(level: LogLevel) -> u8 {
    match level {
        LogLevel::Unknown => 0,
        LogLevel::Trace => 1,
        LogLevel::Debug => 2,
        LogLevel::Info => 3,
        LogLevel::Warn => 4,
        LogLevel::Error => 5,
        LogLevel::Fatal => 6,
    }
}

const BACKLOG_BYTES: u64 = 64 * 1024;

fn tail_lines(chunk: &[u8], cut: bool, lines: usize) -> Vec<String> {
    let text = String::from_utf8_lossy(chunk);
    let mut all: Vec<&str> = text.lines().collect();
    if cut && !all.is_empty() {
        all.remove(0);
    }
    let skip = all.len().saturating_sub(lines);
    all[skip..].iter().map(|line| (*line).to_string()).collect()
}

const FOLLOW_CHUNK: u64 = 256 * 1024;

fn take_lines(buffer: &mut Vec<u8>) -> Vec<String> {
    let Some(end) = buffer.iter().rposition(|&byte| byte == b'\n') else {
        return Vec::new();
    };
    let rest = buffer.split_off(end + 1);
    let complete = std::mem::replace(buffer, rest);
    complete[..end]
        .split(|&byte| byte == b'\n')
        .map(|line| {
            String::from_utf8_lossy(line)
                .trim_end_matches('\r')
                .to_string()
        })
        .collect()
}

pub(super) async fn follow(
    cluster: Cluster,
    out: Output,
    finished: CancellationToken,
) -> anyhow::Result<()> {
    follow_from(cluster_output_log(&cluster)?, out, None, finished).await
}

async fn follow_from(
    path: PathBuf,
    out: Output,
    backlog: Option<usize>,
    finished: CancellationToken,
) -> anyhow::Result<()> {
    let mut position = 0u64;

    if let Some(lines) = backlog
        && let Ok(mut file) = tokio::fs::File::open(&path).await
        && let Ok(meta) = file.metadata().await
    {
        let start = meta.len().saturating_sub(BACKLOG_BYTES);
        file.seek(SeekFrom::Start(start)).await?;
        let mut chunk = Vec::new();
        (&mut file)
            .take(meta.len() - start)
            .read_to_end(&mut chunk)
            .await?;
        position = start + chunk.len() as u64;
        for line in tail_lines(&chunk, start > 0, lines) {
            out.line(censor(&line));
        }
    }

    crate::ipc::allow_handover();
    let mut partial = Vec::new();
    while !out.is_closed() && !crate::ipc::winding_down() {
        let last_pass = finished.is_cancelled();
        let mut behind = false;
        if let Ok(mut file) = tokio::fs::File::open(&path).await {
            let len = file.metadata().await.map(|meta| meta.len()).unwrap_or(0);
            if len < position {
                position = 0;
                partial.clear();
            }
            if len > position {
                file.seek(SeekFrom::Start(position)).await?;
                let before = partial.len();
                file.take(FOLLOW_CHUNK).read_to_end(&mut partial).await?;
                let read = (partial.len() - before) as u64;
                position += read;
                behind = read > 0 && position < len;

                for line in take_lines(&mut partial) {
                    out.stream_line(censor(&line)).await;
                }
            }
        }
        if behind {
            continue;
        }
        if last_pass {
            if !partial.is_empty() {
                out.stream_line(censor(&String::from_utf8_lossy(&partial)))
                    .await;
            }
            break;
        }
        tokio::select! {
            () = finished.cancelled() => {}
            () = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(name: &str, path: &str) -> LogFileInfo {
        LogFileInfo {
            name: name.into(),
            kind: LogKind::Minecraft,
            size_bytes: 0,
            modified: chrono::DateTime::UNIX_EPOCH,
            path: PathBuf::from(path),
        }
    }

    #[test]
    fn find_log_matches_name_or_path_suffix() {
        let logs = vec![
            log("latest.log", "c/logs/latest.log"),
            log("crash-1.txt", "c/crash-reports/crash-1.txt"),
        ];
        assert_eq!(
            find_log(&logs, "crash-1.txt").unwrap().path,
            PathBuf::from("c/crash-reports/crash-1.txt")
        );
        assert_eq!(
            find_log(&logs, "logs/latest.log").unwrap().name,
            "latest.log"
        );
        assert!(find_log(&logs, "test.log").is_none());
        assert!(find_log(&logs, "atest.log").is_none());
    }

    #[tokio::test]
    async fn a_finished_follow_prints_everything_and_waits_for_a_slow_reader() {
        let path = std::env::temp_dir().join(format!("oneclient-follow-{}", std::process::id()));
        let mut text: String = (0..40_000).map(|n| format!("line {n}\r\n")).collect();
        text.push_str("no newline");
        std::fs::write(&path, text).unwrap();

        let (out, mut replies) = Output::channel();
        let finished = CancellationToken::new();
        finished.cancel();
        let follow = tokio::spawn(follow_from(path.clone(), out, None, finished));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!follow.is_finished());

        let mut lines = Vec::new();
        while let Some(crate::Reply::Out(line)) = replies.recv().await {
            lines.push(line);
        }
        follow.await.unwrap().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(lines.len(), 40_001);
        assert_eq!(lines[39_999], "line 39999");
        assert_eq!(lines[40_000], "no newline");
    }

    #[test]
    fn tail_lines_skips_cut_line_and_survives_bad_bytes() {
        let chunk = b"half line\nfirst\nsecond caf\xe9\nthird\n";
        assert_eq!(
            tail_lines(chunk, true, 2),
            vec!["second caf\u{FFFD}".to_string(), "third".to_string()]
        );
        assert_eq!(tail_lines(chunk, false, 10).len(), 4);
        assert_eq!(tail_lines(chunk, true, 10)[0], "first");
    }
}
