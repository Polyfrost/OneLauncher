use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use oneclient_db::DbPool;
use oneclient_db::dao::game_session as session_dao;
use oneclient_db::models::NewGameSession;
use tokio::sync::Mutex;

use crate::state::LauncherState;
use oneclient_content::packages::{ContentType, PackageStore};
use oneclient_java::JavaRuntime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerJoin {
    pub host: String,
    pub port: Option<u16>,
    pub confirmed: bool,
}

/// The session row's `started_at` which is its primary key
pub(crate) type SessionId = String;

pub(crate) fn parse_server_join(line: &str) -> Option<ServerJoin> {
    const JOINED: &str = "Joined multiplayer server ";
    const CONNECTING: &str = "Connecting to ";
    if line.contains("[CHAT]") {
        return None;
    }
    let (rest, confirmed) = line
        .split_once(JOINED)
        .map(|(_, rest)| (rest.trim(), true))
        .or_else(|| {
            line.split_once(CONNECTING)
                .map(|(_, rest)| (rest.trim(), false))
        })?;
    if rest.is_empty() {
        return None;
    }

    let (host, port) = match rest.split_once(", ") {
        Some((host, port)) => {
            let port = port
                .split_whitespace()
                .next()
                .and_then(|p| p.parse::<u16>().ok());
            (host.trim(), port)
        }
        None => (rest, None),
    };

    let host = host.trim();
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return None;
    }

    Some(ServerJoin {
        host: host.to_string(),
        port,
        confirmed,
    })
}

#[derive(Clone)]
pub(crate) struct SessionRecorder {
    session_started_at: String,
    db: DbPool,
    open_server: Arc<Mutex<Option<String>>>,
    confirmed_joins: Arc<AtomicBool>,
}

impl SessionRecorder {
    #[tracing::instrument(
        skip(state, java),
        fields(cluster_id, ram_allocated_mb),
        level = "debug"
    )]
    pub(crate) async fn start(
        state: &Arc<LauncherState>,
        cluster_id: i64,
        ram_allocated_mb: u32,
        java: &JavaRuntime,
    ) -> Option<Self> {
        let mods_enabled = count_enabled_mods(state, cluster_id).await;

        let java_vendor = java.vendor.to_string();
        let started_at = chrono::Utc::now().to_rfc3339();
        let new = NewGameSession {
            cluster_id,
            started_at: &started_at,
            ram_allocated_mb: i64::from(ram_allocated_mb),
            mods_enabled: mods_enabled as i64,
            java_vendor: Some(java_vendor.as_str()),
            java_version: Some(java.version.as_str()),
        };

        let session = match session_dao::insert_session(&state.services.db, &new).await {
            Ok(row) => row,
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "failed to record game session");
                return None;
            }
        };

        Some(Self {
            session_started_at: session.started_at,
            db: state.services.db.clone(),
            open_server: Arc::new(Mutex::new(None)),
            confirmed_joins: Arc::default(),
        })
    }

    /// Re-attaches to a row left open by a previous launcher run so a game that
    /// outlived the launcher is closed out in the same session
    pub(crate) fn resume(
        db: DbPool,
        session_started_at: SessionId,
        open_server: Option<String>,
    ) -> Self {
        Self {
            session_started_at,
            db,
            open_server: Arc::new(Mutex::new(open_server)),
            confirmed_joins: Arc::default(),
        }
    }

    /// Playtime is measured against this so it agrees with the session span
    /// analytics reads back out of the row
    pub(crate) fn started_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        chrono::DateTime::parse_from_rfc3339(&self.session_started_at)
            .ok()
            .map(|at| at.with_timezone(&chrono::Utc))
    }

    /// Without this a launcher restart cannot tell a live game from one that
    /// exited unobserved
    #[tracing::instrument(skip(self), level = "debug")]
    pub(crate) async fn record_process(&self, pid: u32, pid_started_at: Option<u64>) {
        if let Err(err) = session_dao::set_session_process(
            &self.db,
            &self.session_started_at,
            Some(i64::from(pid)),
            pid_started_at.map(|t| t as i64),
        )
        .await
        {
            tracing::warn!(pid, error = %err, "failed to record session process");
        }
    }

    pub(crate) async fn observe(&self, line: &str) {
        if let Some(join) = parse_server_join(line) {
            self.open(join).await;
        } else if super::log_replay::is_leave_marker(line) {
            self.close_open().await;
        }
    }

    async fn open(&self, join: ServerJoin) {
        let mut open = self.open_server.lock().await;
        if !join.confirmed {
            if self.confirmed_joins.load(Ordering::Relaxed) {
                return;
            }
        } else if !self.confirmed_joins.swap(true, Ordering::Relaxed) {
            match session_dao::delete_session_servers(&self.db, &self.session_started_at).await {
                Ok(_) => *open = None,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to clear unconfirmed server joins");
                }
            }
        }

        if let Some(prev) = open.take()
            && let Err(err) = session_dao::finish_server(&self.db, &prev).await
        {
            tracing::warn!(error = %err, "failed to close previous server row");
        }

        let port = join.port.map(i64::from);
        match session_dao::insert_server_join(&self.db, &self.session_started_at, &join.host, port)
            .await
        {
            Ok(joined_at) => *open = Some(joined_at),
            Err(err) => tracing::warn!(error = %err, "failed to record server join"),
        }
    }

    async fn close_open(&self) {
        if let Some(prev) = self.open_server.lock().await.take()
            && let Err(err) = session_dao::finish_server(&self.db, &prev).await
        {
            tracing::warn!(error = %err, "failed to close server row");
        }
    }

    /// The time is explicit because an exit is not always observed as it happens
    /// one recovered from a log ended in the past
    #[tracing::instrument(skip(self), fields(exit_code), level = "debug")]
    pub(crate) async fn finish_at(self, ended_at: &str, exit_code: Option<i64>) {
        if let Some(open) = self.open_server.lock().await.take()
            && let Err(err) = session_dao::finish_server_at(&self.db, &open, ended_at).await
        {
            tracing::warn!(error = %err, "failed to close open server on exit");
        }

        if let Err(err) =
            session_dao::finish_session_at(&self.db, &self.session_started_at, ended_at, exit_code)
                .await
        {
            tracing::warn!(session = %self.session_started_at, error = %err, "failed to finish game session");
        }
    }
}

#[tracing::instrument(skip(state), fields(cluster_id), level = "debug")]
async fn count_enabled_mods(state: &Arc<LauncherState>, cluster_id: i64) -> usize {
    match PackageStore::list_linked_artifacts(cluster_id, &state.services.content()).await {
        Ok(linked) => linked
            .into_iter()
            .filter(|a| a.enabled && a.content_type == ContentType::Mod)
            .count(),
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "failed to count mods for session");
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_and_port() {
        let join = parse_server_join(
            "[12:00:00] [Render thread/INFO]: Joined multiplayer server mc.hypixel.net, 25565",
        )
        .expect("should parse");
        assert_eq!(join.host, "mc.hypixel.net");
        assert_eq!(join.port, Some(25565));
        assert!(join.confirmed);
    }

    #[test]
    fn a_connect_line_is_an_unconfirmed_join() {
        let join =
            parse_server_join("[INFO]: Connecting to mc.hypixel.net, 25565").expect("should parse");
        assert_eq!(join.host, "mc.hypixel.net");
        assert_eq!(join.port, Some(25565));
        assert!(!join.confirmed);
        assert!(
            parse_server_join("[INFO]: Connecting to voice chat server: 'vc.example.com:24454'")
                .is_none()
        );
    }

    #[test]
    fn parses_ip_and_port() {
        let join = parse_server_join(
            "[Render thread/INFO]: Joined multiplayer server 192.168.1.10, 25577",
        )
        .expect("should parse");
        assert_eq!(join.host, "192.168.1.10");
        assert_eq!(join.port, Some(25577));
    }

    #[test]
    fn parses_host_without_port() {
        let join =
            parse_server_join("Joined multiplayer server play.example.com").expect("should parse");
        assert_eq!(join.host, "play.example.com");
        assert_eq!(join.port, None);
    }

    #[test]
    fn ignores_unrelated_lines() {
        assert!(parse_server_join("[Render thread/INFO]: Loading world").is_none());
        assert!(parse_server_join("Joined multiplayer server ").is_none());
    }

    #[test]
    fn ignores_chat_lines() {
        assert!(
            parse_server_join(
                "[12:00:00] [Render thread/INFO]: [CHAT] <Bob> Joined multiplayer server evil.com, 25565"
            )
            .is_none()
        );
    }

    #[test]
    fn rejects_addresses_with_spaces() {
        assert!(
            parse_server_join(
                "[INFO]: Joined multiplayer server voice chat: 'vc.example.com:24454'"
            )
            .is_none()
        );
    }

    async fn recorder(dir: &std::path::Path) -> SessionRecorder {
        let db = oneclient_db::connect(dir.join("test.db")).await.unwrap();
        let cluster = oneclient_db::dao::cluster::insert(
            &db,
            &oneclient_db::models::NewCluster {
                name: "test",
                folder_name: "test",
                mc_version: "1.21.11",
                mc_loader: 1,
                mc_loader_version: None,
                setting_profile_name: None,
                stage: 0,
                kind: 0,
                user_created: 0,
                description: None,
                tags: "[]",
                cover_path: None,
            },
        )
        .await
        .unwrap();
        let session = session_dao::insert_session(
            &db,
            &NewGameSession {
                cluster_id: cluster.id,
                started_at: &chrono::Utc::now().to_rfc3339(),
                ram_allocated_mb: 4096,
                mods_enabled: 0,
                java_vendor: None,
                java_version: None,
            },
        )
        .await
        .unwrap();
        SessionRecorder::resume(db, session.started_at, None)
    }

    async fn recorded(lines: &[&str]) -> Vec<(String, bool)> {
        const EXIT: &str = "2100-01-01T00:00:00+00:00";
        let dir = std::env::temp_dir().join(format!("oneclient-session-{}", uuid::Uuid::new_v4()));
        let recorder = recorder(&dir).await;
        let (db, id) = (recorder.db.clone(), recorder.session_started_at.clone());
        for line in lines {
            recorder.observe(line).await;
        }
        recorder.finish_at(EXIT, None).await;
        let rows = session_dao::list_session_servers(&db, &id).await.unwrap();
        db.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
        rows.into_iter()
            .map(|row| (row.address, row.disconnected_at.unwrap() != EXIT))
            .collect()
    }

    fn row(host: &str, closed_early: bool) -> (String, bool) {
        (host.to_string(), closed_early)
    }

    #[tokio::test]
    async fn a_connect_line_counts_through_renderer_reloads_until_exit() {
        let rows = recorded(&[
            "[INFO]: Connecting to a.example.com, 25565",
            "[INFO]: Stopping worker threads",
            "[INFO]: Started 2 worker threads",
        ])
        .await;
        assert_eq!(rows, [row("a.example.com", false)]);
    }

    #[tokio::test]
    async fn singleplayer_ends_a_connect_line() {
        let rows = recorded(&[
            "[INFO]: Connecting to a.example.com, 25565",
            "[INFO]: Starting integrated minecraft server version 1.21.11",
        ])
        .await;
        assert_eq!(rows, [row("a.example.com", true)]);
    }

    #[tokio::test]
    async fn a_confirmed_join_replaces_connect_lines() {
        let rows = recorded(&[
            "[INFO]: Connecting to cancelled.example.com, 25565",
            "[INFO]: Connecting to a.example.com, 25565",
            "[INFO]: Joined multiplayer server a.example.com, 25565",
            "[INFO]: Disconnected from server",
            "[INFO]: Connecting to cancelled.example.com, 25565",
            "[INFO]: Connecting to b.example.com, 25565",
            "[INFO]: Joined multiplayer server b.example.com, 25565",
        ])
        .await;
        assert_eq!(
            rows,
            [row("a.example.com", true), row("b.example.com", false)]
        );
    }
}
