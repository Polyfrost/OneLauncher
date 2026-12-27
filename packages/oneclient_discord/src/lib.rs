use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use discord_rich_presence::activity::{Activity, Assets, Button, Timestamps};
use discord_rich_presence::error::Error;
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

use oneclient_common::constants::DISCORD_CLIENT_ID;

#[cfg(all(test, unix))]
mod reconnect_tests;

const RECONNECT_BACKOFF: Duration = Duration::from_secs(60);

const IDLE_POLL: Duration = Duration::from_secs(3600);

const LIVENESS_POLL: Duration = Duration::from_secs(60);

const LARGE_IMAGE: &str = "oneclient";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcStrings {
    pub idle_details: String,
    pub playing_details: String,
    pub idle_state: String,
    pub website_button: String,
}

/// Shown until the app pushes its locale
impl Default for RpcStrings {
    fn default() -> Self {
        Self {
            idle_details: "Idle".into(),
            playing_details: "Playing Minecraft".into(),
            idle_state: "In the launcher".into(),
            website_button: "Website".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Presence {
    #[default]
    Idle,
    Playing {
        cluster: String,
        mc_version: String,
    },
}

enum Command {
    SetPresence(Presence),
    SetStrings(RpcStrings),
    SetEnabled(bool),
    Shutdown,
}

#[derive(Clone)]
pub struct DiscordRpc {
    tx: Sender<Command>,
}

impl DiscordRpc {
    pub fn spawn(enabled: bool, on_access_denied: impl FnOnce() + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();

        std::thread::Builder::new()
            .name("discord-rpc".to_owned())
            .spawn(move || Worker::new(enabled, Box::new(on_access_denied)).run(&rx))
            .expect("failed to spawn the Discord RPC thread");

        Self { tx }
    }

    pub fn set_presence(&self, presence: Presence) {
        self.send(Command::SetPresence(presence));
    }

    pub fn set_strings(&self, strings: RpcStrings) {
        self.send(Command::SetStrings(strings));
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.send(Command::SetEnabled(enabled));
    }

    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
    }

    fn send(&self, command: Command) {
        if self.tx.send(command).is_err() {
            tracing::debug!("Discord RPC worker is gone; dropping command");
        }
    }
}

struct Worker {
    client: DiscordIpcClient,
    enabled: bool,
    connected: bool,
    ever_connected: bool,
    presence: Presence,
    strings: RpcStrings,
    presence_since: i64,
    next_attempt: Instant,
    on_access_denied: Option<Box<dyn FnOnce() + Send>>,
}

impl Worker {
    fn new(enabled: bool, on_access_denied: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            client: DiscordIpcClient::new(DISCORD_CLIENT_ID),
            enabled,
            connected: false,
            ever_connected: false,
            presence: Presence::Idle,
            strings: RpcStrings::default(),
            presence_since: chrono::Utc::now().timestamp(),
            next_attempt: Instant::now(),
            on_access_denied: Some(on_access_denied),
        }
    }

    fn run(mut self, rx: &mpsc::Receiver<Command>) {
        self.publish();

        loop {
            match rx.recv_timeout(self.poll_interval()) {
                Ok(Command::SetPresence(presence)) => self.set_presence(presence),
                Ok(Command::SetStrings(strings)) => self.set_strings(strings),
                Ok(Command::SetEnabled(enabled)) => self.set_enabled(enabled),
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => self.publish(),
            }
        }

        self.disconnect();
    }

    fn poll_interval(&self) -> Duration {
        if !self.enabled {
            return IDLE_POLL;
        }
        if self.connected {
            return LIVENESS_POLL;
        }

        self.next_attempt
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(100))
    }

    fn set_presence(&mut self, presence: Presence) {
        if self.presence == presence {
            return;
        }

        self.presence = presence;
        self.presence_since = chrono::Utc::now().timestamp();
        self.publish();
    }

    fn set_strings(&mut self, strings: RpcStrings) {
        if self.strings == strings {
            return;
        }

        self.strings = strings;
        self.publish();
    }

    fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }

        self.enabled = enabled;

        if enabled {
            self.next_attempt = Instant::now();
            self.publish();
        } else {
            self.disconnect();
        }
    }

    fn publish(&mut self) {
        if !self.enabled || !self.ensure_connected() {
            return;
        }

        let details = match &self.presence {
            Presence::Idle => self.strings.idle_details.as_str(),
            Presence::Playing { .. } => self.strings.playing_details.as_str(),
        };
        let state = match &self.presence {
            Presence::Idle => self.strings.idle_state.clone(),
            Presence::Playing {
                cluster,
                mc_version,
            } => format!("{cluster} ({mc_version})"),
        };

        let activity = Activity::new()
            .details(details)
            .state(&state)
            .timestamps(Timestamps::new().start(self.presence_since))
            .assets(
                Assets::new()
                    .large_image(LARGE_IMAGE)
                    .large_text("OneClient"),
            )
            .buttons(vec![Button::new(
                self.strings.website_button.as_str(),
                "https://polyfrost.org/",
            )]);

        if let Err(err) = self.client.set_activity(activity) {
            tracing::warn!("Discord RPC set_activity failed: {err}");
            self.connected = false;
        }
    }

    fn ensure_connected(&mut self) -> bool {
        if self.connected {
            return true;
        }

        if Instant::now() < self.next_attempt {
            return false;
        }
        self.next_attempt = Instant::now() + RECONNECT_BACKOFF;

        let result = if self.ever_connected {
            self.client.reconnect()
        } else {
            self.client.connect()
        };

        match result {
            Ok(()) => {
                tracing::info!("Discord RPC connected");
                self.connected = true;
                self.ever_connected = true;
                true
            }
            Err(err) => {
                tracing::debug!("Discord RPC connect failed (is Discord running?): {err}");
                if matches!(err, Error::IPCConnectionFailed)
                    && let Some(on_access_denied) = self
                        .on_access_denied
                        .take_if(|_| own_discord_refuses_access())
                {
                    tracing::warn!(
                        "Discord RPC pipe refused access, Discord is probably running as administrator"
                    );
                    on_access_denied();
                }
                false
            }
        }
    }

    fn disconnect(&mut self) {
        if !self.connected {
            return;
        }

        let _ = self.client.clear_activity();
        let _ = self.client.close();
        self.connected = false;
    }
}

#[cfg(windows)]
fn own_discord_refuses_access() -> bool {
    use std::os::windows::fs::OpenOptionsExt;

    (0..10).any(|i| {
        std::fs::OpenOptions::new()
            .access_mode(0x3)
            .open(format!(r"\\?\pipe\discord-ipc-{i}"))
            .is_err_and(|err| err.kind() == std::io::ErrorKind::PermissionDenied)
    }) && discord_runs_in_own_session()
}

/// Every signed-in account shares the pipe names, so the refusal can come from someone else's Discord
#[cfg(windows)]
fn discord_runs_in_own_session() -> bool {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let Some(own_session) = sysinfo::get_current_pid()
        .ok()
        .and_then(|pid| system.process(pid))
        .and_then(sysinfo::Process::session_id)
    else {
        return false;
    };

    system.processes().values().any(|process| {
        [
            "Discord.exe",
            "DiscordPTB.exe",
            "DiscordCanary.exe",
            "DiscordDevelopment.exe",
        ]
        .iter()
        .any(|name| process.name().eq_ignore_ascii_case(name))
            && process.session_id() == Some(own_session)
    })
}

#[cfg(not(windows))]
fn own_discord_refuses_access() -> bool {
    false
}
